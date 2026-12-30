//! Port of gt/import_folder.py: copy-first folder import (ZIP/BA2 GNRL/
//! Unreal unpack, scan-confirmed selection, workspace state files).
//!
//! ZIP reading/writing is hand-rolled to mirror CPython zipfile
//! (central-directory order, cp437 names, preserved ZipInfo fields on
//! rebuild, BadZipFile texts) instead of the zip crate, whose metadata
//! and errors differ. Deflate bytes come from flate2/miniz_oxide;
//! Python zlib output may differ byte-wise on larger inputs (see
//! report: flate2 `zlib` backend feature would close that).
//!
//! Assumed cross-group APIs (Python-mirroring):
//! - po::{export_relative(&str), export_relative_value(Option<&Value>),
//!   path_identity(&str)}
//! - adapters_base::get_adapter(&str)->GtResult<Box<dyn Adapter>>;
//!   Adapter::id()/extract(&Path)->GtResult<Vec<Unit>>
//!   (Python warnings from extract have no channel here: known gap)
//! - sniff::{detect(&str,&[u8],usize)->Option<&str>, TEXT_SUFFIXES:[&str;12]}
//! - export::write_view(&Path,&Path)->GtResult<Value>
//! - ledger::{HEADER:&str, default_ledger_path(&Path)->PathBuf}
//! - project::{extract_project_importing(&Path,&Path,&str,&str,bool)
//!   ->GtResult<ExtractResult{files,units}>,
//!   safe_read_source(&Path,&str)->GtResult<PathBuf>}
//! - scan::SCHEMA_VERSION: i64
//! - unreal::{has_footer(&Path)->GtResult<bool>,
//!   info(&Path,&Path,Instant)->GtResult<Value>,
//!   members(&Path,&Value,&Path,Instant,i64)->GtResult<Vec<String>>,
//!   get(&Path,&str,&Value,&Path,Instant,i64)->GtResult<Vec<u8>>,
//!   pack(&Path,&Path,&Value,&Path,Instant)->GtResult<()>}
//! - ba2::{list_entries(&Path)->GtResult<Vec<Ba2Entry>>,
//!   read_entry(&Path,&Ba2Entry)->GtResult<Vec<u8>>}
//! - repak::tool_root()->PathBuf (Python gt.repak._tool_root)

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::adapters_base::get_adapter;
use super::export::write_view;
use super::ledger::{HEADER, default_ledger_path};
use super::po::{export_relative, export_relative_value, path_identity};
use super::project::{extract_project_importing, safe_read_source};
use super::providers::{json_loads_py, py_get, py_get_opt, py_repr, py_truthy, py_type_name};
use super::pycompat::{JsonOpts, json_dumps, py_os_error, py_strip, resolve, sha256_hex};
use super::sniff::{TEXT_SUFFIXES, detect};
use super::types::{GtError, GtResult};

pub const PACKED: &[&str] = &[
    ".zip", ".pak", ".ba2", ".bsa", ".utoc", ".ucas", ".bundle", ".bundles", ".archive", ".pck",
    ".vpk", ".cpk", ".arc", ".7z", ".rar", ".gz", ".tar", ".unity3d", ".assets",
];

/// gt.import_folder.ImportLimits (frozen dataclass).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImportLimits {
    pub max_files: i64,
    pub max_file_bytes: i64,
    pub max_total_bytes: i64,
    pub max_seconds: f64,
}

impl Default for ImportLimits {
    fn default() -> Self {
        Self {
            max_files: 10_000,
            max_file_bytes: 256 * 1024 * 1024,
            max_total_bytes: 2 * 1024 * 1024 * 1024,
            max_seconds: 300.0,
        }
    }
}

/// Internal flow error: ImportLimit must stay distinguishable from
/// ordinary ValueError/OSError (Python except ImportLimit: raise).
#[derive(Debug)]
pub(crate) enum IErr {
    Limit(String),
    Other(GtError),
}

impl IErr {
    pub(crate) fn msg(&self) -> String {
        match self {
            IErr::Limit(s) => s.clone(),
            IErr::Other(e) => e.0.clone(),
        }
    }
    pub(crate) fn is_limit(&self) -> bool {
        matches!(self, IErr::Limit(_))
    }
}
impl From<GtError> for IErr {
    fn from(e: GtError) -> Self {
        IErr::Other(e)
    }
}
impl From<&str> for IErr {
    fn from(s: &str) -> Self {
        IErr::Other(GtError::new(s))
    }
}
impl From<String> for IErr {
    fn from(s: String) -> Self {
        IErr::Other(GtError::new(s))
    }
}

pub(crate) type IResult<T> = Result<T, IErr>;

fn io_ie(e: std::io::Error, path: &Path) -> IErr {
    IErr::Other(GtError::new(py_os_error(&e, Some(path))))
}

/// Python os.path.abspath: join cwd, normpath lexically.
pub(crate) fn abspath(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    normpath(&joined)
}

pub(crate) fn normpath(path: &Path) -> PathBuf {
    use std::path::Component::*;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            CurDir => {}
            ParentDir => {
                // pop unless at root / leading .. of relative path
                let last_is_parent = out
                    .components()
                    .last()
                    .map(|c| matches!(c, ParentDir))
                    .unwrap_or(false);
                if out.as_os_str().is_empty() || last_is_parent {
                    if !path.is_absolute() {
                        out.push("..");
                    }
                } else if out.parent().is_some() || out.components().count() > 1 {
                    out.pop();
                } else if !path.is_absolute() {
                    out.pop();
                    out.push("..");
                }
                // absolute "/.." stays "/"
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

pub(crate) fn path_str(p: &Path) -> String {
    p.display().to_string()
}

/// Python Path.suffix (last suffix; dotfiles have none), lowercased
/// by caller where Python does .suffix.lower().
pub(crate) fn suffix_of(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => name[i..].to_string(),
        _ => String::new(),
    }
}

pub(crate) fn stem_of(name: &str) -> String {
    let suffix = suffix_of(name);
    name[..name.len() - suffix.len()].to_string()
}

fn file_name_str(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// gt.import_folder._plain_components
pub(crate) fn plain_components(path: &Path) -> IResult<()> {
    let mut parts: Vec<&Path> = vec![path];
    let mut cur = path;
    while let Some(parent) = cur.parent() {
        if parent.as_os_str().is_empty() {
            break;
        }
        parts.push(parent);
        cur = parent;
    }
    for part in parts {
        if let Ok(info) = std::fs::symlink_metadata(part) {
            let linked = info.file_type().is_symlink() || is_reparse(&info);
            if linked {
                return Err(
                    format!("unsafe symlink/reparse path component: {}", path_str(part)).into(),
                );
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn is_reparse(info: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    info.file_attributes() & 0x400 != 0
}
#[cfg(not(windows))]
fn is_reparse(_info: &std::fs::Metadata) -> bool {
    false
}

/// gt.import_folder._check_spelling
pub(crate) fn check_spelling(name: &str, spellings: &mut HashMap<String, String>) -> IResult<()> {
    let parts: Vec<&str> = name.split('/').collect();
    for index in 1..=parts.len() {
        let prefix = parts[..index].join("/");
        let key = path_identity(&prefix);
        if let Some(existing) = spellings.get(&key) {
            if existing != &prefix {
                return Err(format!("path normalized/case alias: {name}").into());
            }
        }
        spellings.insert(key, prefix);
    }
    Ok(())
}

static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// tempfile.mkstemp(prefix, suffix, dir): O_EXCL, mode 0o600.
pub(crate) fn mkstemp(dir: &Path, prefix: &str, suffix: &str) -> IResult<PathBuf> {
    for _ in 0..1000 {
        let n = TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let name = format!(
            "{prefix}{:08x}{suffix}",
            (seed as u64 ^ (std::process::id() as u64) << 16 ^ n.wrapping_mul(0x9e3779b9))
                & 0xffff_ffff
        );
        let path = dir.join(name);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_ie(e, &path)),
        }
    }
    Err("No usable temporary filename found".into())
}

/// tempfile.mkdtemp(prefix, dir): mode 0o700.
pub(crate) fn mkstemp_dir(dir: &Path, prefix: &str) -> IResult<PathBuf> {
    for _ in 0..1000 {
        let n = TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let name = format!(
            "{prefix}{:08x}",
            (seed as u64 ^ (std::process::id() as u64) << 16 ^ n.wrapping_mul(0x9e3779b9))
                & 0xffff_ffff
        );
        let path = dir.join(name);
        match std::fs::create_dir(&path) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
                }
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_ie(e, &path)),
        }
    }
    Err("No usable temporary directory name found".into())
}

/// gt.po._replace_atomic, duplicated here so ImportLimit raised inside
/// the write callback keeps its type (po::replace_atomic returns
/// GtResult and would flatten it). Semantics identical: mkstemp in
/// same dir, write, preserve mode, fsync, os.replace, unlink on error.
pub(crate) fn replace_atomic(
    path: &Path,
    write: &mut dyn FnMut(&Path) -> IResult<()>,
) -> IResult<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&parent).map_err(|e| io_ie(e, &parent))?;
    let tmp = mkstemp(&parent, &format!("{}.", file_name_str(path)), ".tmp")?;
    let result = (|| -> IResult<()> {
        write(&tmp)?;
        if path.exists() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(path)
                    .map_err(|e| io_ie(e, path))?
                    .permissions()
                    .mode()
                    & 0o7777;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))
                    .map_err(|e| io_ie(e, &tmp))?;
            }
        }
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&tmp)
            .map_err(|e| io_ie(e, &tmp))?;
        f.sync_all().map_err(|e| io_ie(e, &tmp))?;
        drop(f);
        std::fs::rename(&tmp, path).map_err(|e| io_ie(e, path))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// gt.import_folder._json
pub(crate) fn json_write(path: &Path, data: &Value) -> IResult<()> {
    plain_components(path)?;
    let text = json_dumps(data, &JsonOpts::ascii_indent2()) + "\n";
    replace_atomic(path, &mut |tmp| {
        std::fs::write(tmp, text.as_bytes()).map_err(|e| io_ie(e, tmp))
    })
}

/// gt.import_folder._Budget
pub(crate) struct Budget {
    pub limits: ImportLimits,
    pub start: Instant,
    pub files: i64,
    pub bytes: i64,
}

impl Budget {
    pub fn new(limits: ImportLimits) -> GtResult<Self> {
        // Python: min(max_files, max_file_bytes, max_total_bytes,
        // max_seconds) <= 0 (mixed int/float comparison)
        if limits.max_files <= 0
            || limits.max_file_bytes <= 0
            || limits.max_total_bytes <= 0
            || limits.max_seconds <= 0.0
        {
            return Err(GtError::new("import limits must be positive"));
        }
        Ok(Self {
            limits,
            start: Instant::now(),
            files: 0,
            bytes: 0,
        })
    }

    pub fn deadline(&self) -> Instant {
        self.start + Duration::from_secs_f64(self.limits.max_seconds.max(0.0))
    }

    pub fn tick(&self) -> IResult<()> {
        if self.start.elapsed().as_secs_f64() > self.limits.max_seconds {
            return Err(IErr::Limit("max_seconds".into()));
        }
        Ok(())
    }

    pub fn reserve(&self, size: i64) -> IResult<()> {
        self.tick()?;
        if self.files >= self.limits.max_files {
            return Err(IErr::Limit("max_files".into()));
        }
        if size > self.limits.max_file_bytes {
            return Err(IErr::Limit("max_file_bytes".into()));
        }
        if self.bytes + size > self.limits.max_total_bytes {
            return Err(IErr::Limit("max_total_bytes".into()));
        }
        Ok(())
    }

    pub fn copy(&mut self, stream: &mut dyn Read, target: &Path, size: i64) -> IResult<String> {
        self.reserve(size)?;
        plain_components(target)?;
        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| io_ie(e, parent))?;
            }
        }
        let limits = self.limits;
        let start = self.start;
        let bytes_before = self.bytes;
        let mut digest = Sha256::new();
        let mut written: i64 = 0;
        replace_atomic(target, &mut |tmp| {
            let mut handle = File::create(tmp).map_err(|e| io_ie(e, tmp))?;
            loop {
                if start.elapsed().as_secs_f64() > limits.max_seconds {
                    return Err(IErr::Limit("max_seconds".into()));
                }
                let want = (1024 * 1024i64).min(limits.max_file_bytes - written + 1);
                let mut buf = vec![0u8; want.max(1) as usize];
                let n = stream
                    .read(&mut buf)
                    .map_err(|e| match e.downcast::<GtError>() {
                        // member readers carry Python error text in io::Error
                        Ok(gt) => IErr::Other(gt),
                        Err(e) => IErr::Other(GtError::new(py_os_error(&e, None))),
                    })?;
                if n == 0 {
                    break;
                }
                written += n as i64;
                if written > limits.max_file_bytes {
                    return Err(IErr::Limit("max_file_bytes".into()));
                }
                if bytes_before + written > limits.max_total_bytes {
                    return Err(IErr::Limit("max_total_bytes".into()));
                }
                if written > size {
                    return Err("source/member expanded beyond declared size".into());
                }
                digest.update(&buf[..n]);
                handle.write_all(&buf[..n]).map_err(|e| io_ie(e, tmp))?;
            }
            if written != size {
                return Err("source/member size changed or truncated".into());
            }
            Ok(())
        })?;
        self.files += 1;
        self.bytes += written;
        let mut actual = Sha256::new();
        let mut handle = File::open(target).map_err(|e| io_ie(e, target))?;
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            self.tick()?;
            let n = handle.read(&mut buf).map_err(|e| io_ie(e, target))?;
            if n == 0 {
                break;
            }
            actual.update(&buf[..n]);
        }
        if actual.finalize() != digest.clone().finalize() {
            return Err("copied bytes failed SHA256 verification".into());
        }
        Ok(format!("{:x}", digest.finalize()))
    }
}

/// Python UnicodeDecodeError text for utf-8/ascii strict decode.
pub(crate) fn decode_py(bytes: &[u8], codec: &str) -> GtResult<String> {
    if codec == "ascii" {
        if let Some(pos) = bytes.iter().position(|b| *b >= 0x80) {
            // Python reports the whole invalid span start..end
            let mut end = pos + 1;
            while end < bytes.len() && bytes[end] >= 0x80 {
                end += 1;
            }
            let span = if end - pos > 1 {
                format!("bytes in position {pos}-{end}", end = end - 1)
            } else {
                format!("byte 0x{:02x} in position {pos}", bytes[pos])
            };
            return Err(GtError::new(format!(
                "'ascii' codec can't decode {span}: ordinal not in range(128)"
            )));
        }
        return Ok(String::from_utf8_lossy(bytes).into_owned());
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok(s.to_string()),
        Err(e) => {
            let start = e.valid_up_to();
            let byte = bytes.get(start).copied().unwrap_or(0);
            let (reason, _end) = match e.error_len() {
                Some(_) => {
                    if byte >= 0x80 && byte < 0xc2 {
                        ("invalid start byte", start + 1)
                    } else {
                        ("invalid continuation byte", start + 1)
                    }
                }
                None => ("unexpected end of data", bytes.len()),
            };
            Err(GtError::new(format!(
                "'utf-8' codec can't decode byte 0x{byte:02x} in position {start}: {reason}"
            )))
        }
    }
}

/// Path.read_text(encoding=...) with Python OSError/decode texts.
/// utf-8-sig strips one BOM.
pub(crate) fn read_text_py(path: &Path, encoding: &str) -> IResult<String> {
    let bytes = std::fs::read(path).map_err(|e| io_ie(e, path))?;
    let bytes: &[u8] = if encoding == "utf-8-sig" && bytes.starts_with(b"\xef\xbb\xbf") {
        &bytes[3..]
    } else {
        &bytes
    };
    Ok(decode_py(
        bytes,
        if encoding == "ascii" {
            "ascii"
        } else {
            "utf-8"
        },
    )?)
}

/// json.loads(Path.read_text(...))
pub(crate) fn read_json_py(path: &Path, encoding: &str) -> IResult<Value> {
    let text = read_text_py(path, encoding)?;
    Ok(json_loads_py(&text)?)
}

// ---- CPython zipfile mirror (stored/deflate only reach readers) ----

#[derive(Debug, Clone)]
pub(crate) struct ZipInfo {
    pub filename: String,
    pub orig_filename: String,
    pub extra: Vec<u8>,
    pub comment: Vec<u8>,
    pub header_offset: u64,
    pub create_version: u16,
    pub create_system: u16,
    pub extract_version: u16,
    pub reserved: u16,
    pub flag_bits: u16,
    pub compress_type: u16,
    pub dostime: u16,
    pub dosdate: u16,
    pub crc: u32,
    pub compress_size: u64,
    pub file_size: u64,
    pub internal_attr: u16,
    pub external_attr: u32,
    pub end_offset: Option<u64>,
}

impl ZipInfo {
    pub fn is_dir(&self) -> bool {
        self.filename.ends_with('/')
    }
}

pub(crate) struct EndRec {
    pub disk_number: u64,
    pub disk_start: u64,
    pub entries_total: u64,
    pub size: u64,
    pub offset: u64,
    pub comment: Vec<u8>,
    pub location: u64,
}

fn u16le(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}
fn u32le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn u64le(b: &[u8], off: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[off..off + 8]);
    u64::from_le_bytes(a)
}

fn read_at(file: &mut File, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        let n = file.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);
    Ok(buf)
}

/// zipfile._EndRecData64
fn end_rec_data64(file: &mut File, offset: u64, mut endrec: EndRec) -> IResult<EndRec> {
    if offset < 20 {
        return Ok(endrec);
    }
    let loc_offset = offset - 20;
    let data = read_at(file, loc_offset, 20)
        .map_err(|e| IErr::Other(GtError::new(py_os_error(&e, None))))?;
    if data.len() != 20 {
        return Err(GtError::new("Unknown I/O error").into());
    }
    if &data[0..4] != b"PK\x06\x07" {
        return Ok(endrec);
    }
    let diskno = u32le(&data, 4);
    let reloff = u64le(&data, 8);
    let disks = u32le(&data, 16);
    if diskno != 0 || disks > 1 {
        return Err("zipfiles that span multiple disks are not supported".into());
    }
    let rec_offset = loc_offset.wrapping_sub(56);
    if reloff > rec_offset {
        return Err("Corrupt zip64 end of central directory locator".into());
    }
    let mut extrasz = rec_offset - reloff;
    let mut data =
        read_at(file, reloff, 56).map_err(|e| IErr::Other(GtError::new(py_os_error(&e, None))))?;
    if data.len() != 56 {
        return Err(GtError::new("Unknown I/O error").into());
    }
    if &data[0..4] != b"PK\x06\x06" && reloff != rec_offset {
        data = read_at(file, rec_offset, 56)
            .map_err(|e| IErr::Other(GtError::new(py_os_error(&e, None))))?;
        extrasz = 0;
        if data.len() != 56 {
            return Err(GtError::new("Unknown I/O error").into());
        }
    }
    if &data[0..4] != b"PK\x06\x06" {
        return Err("Zip64 end of central directory record not found".into());
    }
    let sz = u64le(&data, 4);
    let disk_num = u32le(&data, 16) as u64;
    let disk_dir = u32le(&data, 20) as u64;
    let dircount2 = u64le(&data, 32);
    let dirsize = u64le(&data, 40);
    let diroffset = u64le(&data, 48);
    if diroffset + dirsize != reloff || sz + 12 != 56 + extrasz {
        return Err("Corrupt zip64 end of central directory record".into());
    }
    endrec.disk_number = disk_num;
    endrec.disk_start = disk_dir;
    endrec.entries_total = dircount2;
    endrec.size = dirsize;
    endrec.offset = diroffset;
    endrec.location = rec_offset - extrasz;
    Ok(endrec)
}

/// zipfile._EndRecData
pub(crate) fn end_rec_data(path: &Path) -> IResult<Option<EndRec>> {
    let mut file = File::open(path).map_err(|e| io_ie(e, path))?;
    let filesize = file.metadata().map_err(|e| io_ie(e, path))?.len();
    if filesize >= 22 {
        let data = read_at(&mut file, filesize - 22, 22).map_err(|e| io_ie(e, path))?;
        if data.len() == 22 && &data[0..4] == b"PK\x05\x06" && &data[20..22] == b"\0\0" {
            let endrec = EndRec {
                disk_number: u16le(&data, 4) as u64,
                disk_start: u16le(&data, 6) as u64,
                entries_total: u16le(&data, 10) as u64,
                size: u32le(&data, 12) as u64,
                offset: u32le(&data, 16) as u64,
                comment: Vec::new(),
                location: filesize - 22,
            };
            return Ok(Some(end_rec_data64(&mut file, filesize - 22, endrec)?));
        }
    }
    let max_comment_start = filesize.saturating_sub((1 << 16) + 22);
    let data = read_at(
        &mut file,
        max_comment_start,
        (filesize - max_comment_start) as usize,
    )
    .map_err(|e| io_ie(e, path))?;
    let Some(start) = data.windows(4).rposition(|w| w == b"PK\x05\x06") else {
        return Ok(None);
    };
    let rec = &data[start..];
    if rec.len() < 22 {
        return Ok(None);
    }
    let comment_size = u16le(rec, 20) as usize;
    let comment = rec[22..(22 + comment_size).min(rec.len())].to_vec();
    let endrec = EndRec {
        disk_number: u16le(rec, 4) as u64,
        disk_start: u16le(rec, 6) as u64,
        entries_total: u16le(rec, 10) as u64,
        size: u32le(rec, 12) as u64,
        offset: u32le(rec, 16) as u64,
        comment,
        location: max_comment_start + start as u64,
    };
    Ok(Some(end_rec_data64(
        &mut file,
        max_comment_start + start as u64,
        endrec,
    )?))
}

const CP437_HIGH: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ',
    'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ',
    'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕',
    '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦',
    '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐',
    '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±',
    '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

fn decode_cp437(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| {
            if *b < 0x80 {
                *b as char
            } else {
                CP437_HIGH[(*b - 0x80) as usize]
            }
        })
        .collect()
}

fn sanitize_filename(name: &str) -> String {
    // posix: only NUL truncation (os.sep == "/")
    match name.find('\0') {
        Some(i) => name[..i].to_string(),
        None => name.to_string(),
    }
}

fn crc32(data: &[u8], mut crc: u32) -> u32 {
    crc = !crc;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

/// zipfile.ZipFile(path) central-directory parse: (infos, comment).
pub(crate) fn zip_infos(path: &Path) -> IResult<(Vec<ZipInfo>, Vec<u8>)> {
    let endrec = match end_rec_data(path) {
        Ok(Some(e)) => e,
        Ok(None) => return Err("File is not a zip file".into()),
        Err(IErr::Other(e)) if e.0 == "Unknown I/O error" => {
            return Err("File is not a zip file".into());
        }
        Err(e) => return Err(e),
    };
    let concat = endrec.location as i64 - endrec.size as i64 - endrec.offset as i64;
    let start_dir = endrec.offset as i64 + concat;
    if start_dir < 0 {
        return Err("Bad offset for central directory".into());
    }
    let mut file = File::open(path).map_err(|e| io_ie(e, path))?;
    let data =
        read_at(&mut file, start_dir as u64, endrec.size as usize).map_err(|e| io_ie(e, path))?;
    let mut infos: Vec<ZipInfo> = Vec::new();
    let mut total = 0usize;
    let size_cd = endrec.size as usize;
    while total < size_cd {
        let centdir = data.get(total..total + 46).unwrap_or(&[]);
        if centdir.len() != 46 {
            return Err("Truncated central directory".into());
        }
        if &centdir[0..4] != b"PK\x01\x02" {
            return Err("Bad magic number for central directory".into());
        }
        let fname_len = u16le(centdir, 28) as usize;
        let extra_len = u16le(centdir, 30) as usize;
        let comment_len = u16le(centdir, 32) as usize;
        let mut pos = total + 46;
        let filename_bytes = data.get(pos..pos + fname_len).unwrap_or(&[]).to_vec();
        pos += fname_len;
        let orig_filename_crc = crc32(&filename_bytes, 0);
        let flags = u16le(centdir, 8);
        let filename = if flags & 0x800 != 0 {
            decode_py(&filename_bytes, "utf-8")?
        } else {
            decode_cp437(&filename_bytes)
        };
        let extra = data.get(pos..pos + extra_len).unwrap_or(&[]).to_vec();
        pos += extra_len;
        let comment = data.get(pos..pos + comment_len).unwrap_or(&[]).to_vec();
        let mut info = ZipInfo {
            orig_filename: filename.clone(),
            filename: sanitize_filename(&filename),
            extra,
            comment,
            header_offset: u32le(centdir, 42) as u64,
            create_version: u16le(centdir, 4),
            create_system: u16le(centdir, 5),
            extract_version: u16le(centdir, 6),
            reserved: u16le(centdir, 7),
            flag_bits: flags,
            compress_type: u16le(centdir, 10),
            dostime: u16le(centdir, 12),
            dosdate: u16le(centdir, 14),
            crc: u32le(centdir, 16),
            compress_size: u32le(centdir, 20) as u64,
            file_size: u32le(centdir, 24) as u64,
            internal_attr: u16le(centdir, 36),
            external_attr: u32le(centdir, 38),
            end_offset: None,
        };
        // structCentralDir packs create_version/create_system as two
        // bytes each? No: '<4s4B4H3I5H2I' — 4B then 4H. Fix fields:
        info.create_version = centdir[4] as u16;
        info.create_system = centdir[5] as u16;
        info.extract_version = centdir[6] as u16;
        info.reserved = centdir[7] as u16;
        if info.extract_version > 63 {
            return Err(
                format!("zip file version {:.1}", info.extract_version as f64 / 10.0).into(),
            );
        }
        decode_extra(&mut info, orig_filename_crc)?;
        info.header_offset = (info.header_offset as i64 + concat) as u64;
        infos.push(info);
        total += 46 + fname_len + extra_len + comment_len;
    }
    // _end_offset assignment, sorted by header_offset descending
    let mut order: Vec<usize> = (0..infos.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(infos[i].header_offset));
    let mut end_offset = start_dir as u64;
    for i in order {
        infos[i].end_offset = Some(end_offset);
        end_offset = infos[i].header_offset;
    }
    Ok((infos, endrec.comment))
}

fn decode_extra(info: &mut ZipInfo, filename_crc: u32) -> IResult<()> {
    let extra = info.extra.clone();
    let mut rest = &extra[..];
    while rest.len() >= 4 {
        let tp = u16le(rest, 0);
        let ln = u16le(rest, 2) as usize;
        if ln + 4 > rest.len() {
            return Err(format!("Corrupt extra field {tp:04x} (size={ln})").into());
        }
        let data = &rest[4..ln + 4];
        if tp == 0x0001 {
            let mut data = data;
            let mut field;
            let take = |data: &mut &[u8]| -> Option<u64> {
                if data.len() < 8 {
                    return None;
                }
                let v = u64le(data, 0);
                *data = &data[8..];
                Some(v)
            };
            if info.file_size == 0xffff_ffff {
                field = "File size";
                info.file_size = take(&mut data).ok_or_else(|| {
                    IErr::from(format!("Corrupt zip64 extra field. {field} not found."))
                })?;
            }
            if info.compress_size == 0xffff_ffff {
                field = "Compress size";
                info.compress_size = take(&mut data).ok_or_else(|| {
                    IErr::from(format!("Corrupt zip64 extra field. {field} not found."))
                })?;
            }
            if info.header_offset == 0xffff_ffff {
                field = "Header offset";
                info.header_offset = take(&mut data).ok_or_else(|| {
                    IErr::from(format!("Corrupt zip64 extra field. {field} not found."))
                })?;
            }
        } else if tp == 0x7075 {
            if data.len() < 5 {
                return Err("Corrupt unicode path extra field (0x7075)".into());
            }
            let up_version = data[0];
            let up_crc = u32le(data, 1);
            if up_version == 1 && up_crc == filename_crc {
                let name = decode_py(&data[5..], "utf-8").map_err(|_| {
                    IErr::from("Corrupt unicode path extra field (0x7075): invalid utf-8 bytes")
                })?;
                if !name.is_empty() {
                    info.filename = sanitize_filename(&name);
                }
                // empty: Python warns; warnings are not captured here
            }
        }
        rest = &rest[ln + 4..];
    }
    Ok(())
}

fn py_repr_bytes(b: &[u8]) -> String {
    let mut out = String::from("b'");
    for byte in b {
        match byte {
            b'\\' => out.push_str("\\\\"),
            b'\'' => out.push_str("\\'"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(*byte as char),
            _ => out.push_str(&format!("\\x{byte:02x}")),
        }
    }
    out.push('\'');
    out
}

/// Reader over one ZIP member, mirroring ZipExtFile incl. CRC check
/// raising instead of returning the final chunk on mismatch. Errors
/// carry Python text inside io::Error (downcast in Budget::copy).
pub(crate) struct ZipMemberReader {
    inner: Box<dyn Read>,
    pending: VecDeque<u8>,
    expected_crc: u32,
    running_crc: u32,
    name: String,
    eof: bool,
}

impl Read for ZipMemberReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.pending.is_empty() && !self.eof {
            let mut chunk = vec![0u8; 1024 * 1024];
            match self.inner.read(&mut chunk) {
                Ok(0) => {
                    self.eof = true;
                    if self.running_crc != self.expected_crc {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            GtError::new(format!(
                                "Bad CRC-32 for file {}",
                                super::providers::py_repr_str(&self.name)
                            )),
                        ));
                    }
                }
                Ok(n) => {
                    chunk.truncate(n);
                    self.running_crc = crc32(&chunk, self.running_crc);
                    // If this was the last data, Python raises on this
                    // read when CRC mismatches. Peek: stored/deflate
                    // readers signal EOF on next read, so defer check
                    // to then; pending data is returned first (only
                    // differs if caller stops before the empty read).
                    self.pending.extend(chunk);
                }
                Err(e) => return Err(e),
            }
        }
        let n = buf.len().min(self.pending.len());
        for slot in &mut buf[..n] {
            *slot = self.pending.pop_front().unwrap();
        }
        Ok(n)
    }
}

/// zipfile.ZipFile.open(info, "r")
pub(crate) fn zip_open_member(path: &Path, info: &ZipInfo) -> IResult<ZipMemberReader> {
    let mut file = File::open(path).map_err(|e| io_ie(e, path))?;
    let fheader = read_at(&mut file, info.header_offset, 30).map_err(|e| io_ie(e, path))?;
    if fheader.len() != 30 {
        return Err("Truncated file header".into());
    }
    if &fheader[0..4] != b"PK\x03\x04" {
        return Err("Bad magic number for file header".into());
    }
    let fname_len = u16le(&fheader, 26) as usize;
    let extra_len = u16le(&fheader, 28) as usize;
    let fname =
        read_at(&mut file, info.header_offset + 30, fname_len).map_err(|e| io_ie(e, path))?;
    let data_start = info.header_offset + 30 + fname_len as u64 + extra_len as u64;
    if info.flag_bits & 0x20 != 0 {
        return Err("compressed patched data (flag bit 5)".into());
    }
    if info.flag_bits & 0x40 != 0 {
        return Err("strong encryption (flag bit 6)".into());
    }
    let local_flags = u16le(&fheader, 6);
    let fname_str = if local_flags & 0x800 != 0 {
        decode_py(&fname, "utf-8")?
    } else {
        decode_cp437(&fname)
    };
    if fname_str != info.orig_filename {
        return Err(format!(
            "File name in directory {} and header {} differ.",
            super::providers::py_repr_str(&info.orig_filename),
            py_repr_bytes(&fname)
        )
        .into());
    }
    if let Some(end) = info.end_offset {
        if data_start + info.compress_size > end {
            return Err(format!(
                "Overlapped entries: {} (possible zip bomb)",
                super::providers::py_repr_str(&info.orig_filename)
            )
            .into());
        }
    }
    file.seek(SeekFrom::Start(data_start))
        .map_err(|e| io_ie(e, path))?;
    let limited = file.take(info.compress_size);
    let inner: Box<dyn Read> = match info.compress_type {
        0 => Box::new(limited),
        8 => Box::new(flate2::read::DeflateDecoder::new(limited)),
        other => {
            return Err(format!("That compression method is not supported ({other})").into());
        }
    };
    Ok(ZipMemberReader {
        inner,
        pending: VecDeque::new(),
        expected_crc: info.crc,
        running_crc: 0,
        name: info.filename.clone(),
        eof: false,
    })
}

/// One _archive_entries item; opener reopens like the Python lambda.
pub(crate) enum MemberSource {
    Zip(PathBuf, ZipInfo),
    Ba2(PathBuf, super::ba2::Ba2Entry),
}

pub(crate) struct ArchiveEntry {
    pub name: String,
    pub size: i64,
    pub directory: bool,
    pub source: MemberSource,
}

impl ArchiveEntry {
    pub fn open(&self) -> IResult<Box<dyn Read>> {
        match &self.source {
            MemberSource::Zip(path, info) => Ok(Box::new(zip_open_member(path, info)?)),
            MemberSource::Ba2(path, entry) => {
                let raw = super::ba2::read_entry(path, entry)?;
                Ok(Box::new(Cursor::new(raw)))
            }
        }
    }
}

/// gt.import_folder._archive_entries (materialized; Python callers
/// list() it before consuming members in both call sites).
pub(crate) fn archive_entries(
    path: &Path,
    kind: &str,
    budget: &Budget,
) -> IResult<Vec<ArchiveEntry>> {
    if kind == "ba2" {
        let mut file = File::open(path).map_err(|e| io_ie(e, path))?;
        let mut header = [0u8; 24];
        let n = file.read(&mut header).map_err(|e| io_ie(e, path))?;
        if n != 24 {
            return Err("truncated BA2 header".into());
        }
        let version = u32le(&header, 4);
        let subtype = &header[8..12];
        let count = u32le(&header, 12);
        if !matches!(version, 1 | 7 | 8) || subtype != b"GNRL" {
            return Err(
                "unsupported BA2 type/version; only GNRL v1/7/8; use an externally extracted folder"
                    .into(),
            );
        }
        if count as i64 > budget.limits.max_files {
            return Err(IErr::Limit("max_files".into()));
        }
        let entries = super::ba2::list_entries(path)?;
        let mut out = Vec::new();
        for entry in entries {
            out.push(ArchiveEntry {
                name: entry.name.clone(),
                size: entry.unpacked_size as i64,
                directory: false,
                source: MemberSource::Ba2(path.to_path_buf(), entry),
            });
        }
        return Ok(out);
    }
    // Bound central-directory metadata before materializing ZipInfos.
    let end = end_rec_data(path)?;
    let Some(end) = end else {
        return Err("invalid ZIP directory".into());
    };
    if end.entries_total as i64 > budget.limits.max_files {
        return Err(IErr::Limit("max_files".into()));
    }
    if end.size as i64 > budget.limits.max_file_bytes.min(16 * 1024 * 1024) {
        return Err(IErr::Limit("max_file_bytes".into()));
    }
    if end.disk_number != 0 || end.disk_start != 0 {
        return Err("multi-disk ZIP unsupported; use an externally extracted folder".into());
    }
    let (infos, _comment) = zip_infos(path)?;
    if infos.len() as i64 > budget.limits.max_files {
        return Err(IErr::Limit("max_files".into()));
    }
    let mut out = Vec::new();
    for info in infos {
        let mode = info.external_attr >> 16;
        let filetype = mode & 0o170000;
        if !matches!(filetype, 0 | 0o100000 | 0o040000) || (filetype == 0o040000 && !info.is_dir())
        {
            return Err(format!("ZIP symlink/special member rejected: {}", info.filename).into());
        }
        if info.flag_bits & 1 != 0 {
            return Err(format!(
                "encrypted ZIP unsupported: {}; use an externally extracted folder",
                info.filename
            )
            .into());
        }
        if !matches!(info.compress_type, 0 | 8) {
            return Err(format!("unsupported ZIP compression: {}", info.filename).into());
        }
        if info.orig_filename != info.filename {
            return Err("ZIP NUL name rejected".into());
        }
        out.push(ArchiveEntry {
            name: info.filename.clone(),
            size: info.file_size as i64,
            directory: info.is_dir(),
            source: MemberSource::Zip(path.to_path_buf(), info),
        });
    }
    Ok(out)
}

/// gt.import_folder._kind
pub(crate) fn kind_of(path: &Path) -> IResult<Option<String>> {
    let mut file = File::open(path).map_err(|e| io_ie(e, path))?;
    let mut head = [0u8; 32];
    let n = file.read(&mut head).map_err(|e| io_ie(e, path))?;
    let head = &head[..n];
    if head.starts_with(b"PK\x03\x04")
        || head.starts_with(b"PK\x05\x06")
        || head.starts_with(b"PK\x07\x08")
    {
        return Ok(Some("zip".into()));
    }
    if head.starts_with(b"BTDX") {
        return Ok(Some("ba2".into()));
    }
    if super::unreal::has_footer(path)? {
        return Ok(Some("unreal".into()));
    }
    let suffix = suffix_of(&file_name_str(path)).to_lowercase();
    if PACKED.contains(&suffix.as_str())
        || head.starts_with(b"BSA\0")
        || head.starts_with(b"7z\xbc\xaf\x27\x1c")
        || head.starts_with(b"Rar!")
        || head.starts_with(b"UnityFS")
        || head.starts_with(b"UnityRaw")
    {
        return Ok(Some("unsupported".into()));
    }
    Ok(None)
}

// ---- gt.import_folder._enumerate (lazy, like the Python generator) ----

struct EnumFrame {
    entries: Vec<(String, PathBuf)>,
    index: usize,
}

pub(crate) struct Enumerator {
    root: PathBuf,
    stack: Vec<EnumFrame>,
    seen: HashSet<String>,
    count: i64,
    started: bool,
}

impl Enumerator {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            stack: Vec::new(),
            seen: HashSet::new(),
            count: 0,
            started: false,
        }
    }

    fn push_frame(&mut self, folder: &Path, budget: &Budget) -> IResult<()> {
        let mut entries = Vec::new();
        let read = std::fs::read_dir(folder).map_err(|e| io_ie(e, folder))?;
        for entry in read {
            let entry = entry.map_err(|e| io_ie(e, folder))?;
            budget.tick()?;
            self.count += 1;
            if self.count > budget.limits.max_files {
                return Err(IErr::Limit("max_files".into()));
            }
            entries.push((
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            ));
        }
        entries.sort_by(|a, b| (path_identity(&a.0), &a.0).cmp(&(path_identity(&b.0), &b.0)));
        self.stack.push(EnumFrame { entries, index: 0 });
        Ok(())
    }

    fn next_rel(&mut self, budget: &Budget) -> Option<IResult<String>> {
        if !self.started {
            self.started = true;
            if let Err(e) = self.push_frame(&self.root.clone(), budget) {
                return Some(Err(e));
            }
        }
        loop {
            let frame = self.stack.last_mut()?;
            if frame.index >= frame.entries.len() {
                self.stack.pop();
                continue;
            }
            let (_name, entry_path) = frame.entries[frame.index].clone();
            frame.index += 1;
            let rel = match entry_path.strip_prefix(&self.root) {
                Ok(r) => r
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/"),
                Err(_) => continue,
            };
            let rel = match export_relative(&rel) {
                Ok(r) => r,
                Err(e) => return Some(Err(e.into())),
            };
            let key = path_identity(&rel);
            if self.seen.contains(&key) {
                return Some(Err(format!("source path alias: {rel}").into()));
            }
            self.seen.insert(key);
            let info = match std::fs::symlink_metadata(&entry_path) {
                Ok(i) => i,
                Err(e) => return Some(Err(io_ie(e, &entry_path))),
            };
            let linked = info.file_type().is_symlink() || is_reparse(&info);
            if linked {
                // Path.is_symlink() and Path.is_file() (followed)
                if !entry_path.is_symlink() || !entry_path.is_file() {
                    return Some(Err(format!(
                        "directory link/reparse source not followed: {rel}"
                    )
                    .into()));
                }
                return Some(Ok(rel));
            } else if info.is_dir() {
                if let Err(e) = self.push_frame(&entry_path, budget) {
                    return Some(Err(e));
                }
                continue;
            } else if info.is_file() {
                return Some(Ok(rel));
            } else {
                return Some(Err(format!("source is not a regular file: {rel}").into()));
            }
        }
    }
}

/// gt.import_folder._scan_selection
pub(crate) fn scan_selection(
    report: &Value,
    source: &Path,
    budget: &Budget,
) -> IResult<indexmap::IndexMap<String, Vec<(String, Option<String>, String)>>> {
    let schema_ok = report
        .get("schema_version")
        .map(|v| v.as_i64() == Some(super::scan::SCHEMA_VERSION))
        .unwrap_or(false);
    let root = report.get("root").and_then(|v| v.as_str());
    if !report.is_object() || !schema_ok || root.is_none() {
        return Err("invalid confirmed scan report".into());
    }
    if resolve(Path::new(root.unwrap())) != source {
        return Err("confirmed scan root differs from SOURCE".into());
    }
    let inventory_complete = report.get("inventory_complete") == Some(&Value::Bool(true));
    let has_errors = report.get("errors").map(py_truthy).unwrap_or(false);
    let has_limits = report.get("limits_reached").map(py_truthy).unwrap_or(false);
    if !inventory_complete || has_errors || has_limits {
        return Err("confirmed scan has errors or incomplete inventory; rerun scan".into());
    }
    let candidates = report.get("candidates");
    let Some(Value::Array(candidates)) = candidates else {
        return Err("invalid or excessive scan candidates".into());
    };
    if candidates.len() as i64 > budget.limits.max_files {
        return Err("invalid or excessive scan candidates".into());
    }
    let mut selected: indexmap::IndexMap<String, Vec<(String, Option<String>, String)>> =
        indexmap::IndexMap::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut spellings: HashMap<String, String> = HashMap::new();
    for candidate in candidates {
        budget.tick()?;
        let include = candidate.get("include");
        if !candidate.is_object() || !matches!(include, Some(Value::Bool(_))) {
            return Err("invalid confirmed candidate".into());
        }
        let rel = export_relative_value(candidate.get("rel_path"))?;
        let container = match candidate.get("container") {
            None | Some(Value::Null) => None,
            Some(v) => Some(export_relative_value(Some(v))?),
        };
        if include != Some(&Value::Bool(true)) {
            continue;
        }
        check_spelling(container.as_deref().unwrap_or(&rel), &mut spellings)?;
        let adapter_id = candidate.get("adapter_id").cloned().unwrap_or(Value::Null);
        let adapter_id_str = match adapter_id.as_str() {
            Some(s) => {
                get_adapter(s)?;
                s.to_string()
            }
            None => {
                return Err(format!("adapter tidak dikenal: {}", py_str_value(&adapter_id)).into());
            }
        };
        let key = (
            path_identity(container.as_deref().unwrap_or("")),
            path_identity(&rel),
        );
        if seen.contains(&key) {
            return Err("duplicate confirmed candidate".into());
        }
        seen.insert(key);
        selected
            .entry(container.clone().unwrap_or_else(|| rel.clone()))
            .or_default()
            .push((rel, container, adapter_id_str));
    }
    for entries in selected.values() {
        if entries.iter().any(|(_, c, _)| c.is_none())
            && entries.iter().any(|(_, c, _)| c.is_some())
        {
            return Err("ambiguous whole-container and member selection".into());
        }
    }
    Ok(selected)
}

/// Python str(value) for JSON values (f-string interpolation).
pub(crate) fn py_str_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

fn obj_mut<'a>(v: &'a mut Value, key: &str) -> &'a mut Value {
    v.as_object_mut()
        .expect("internal dict")
        .entry(key.to_string())
        .or_insert(Value::Null)
}

fn push_to(v: &mut Value, key: &str, item: Value) {
    if let Value::Array(items) = obj_mut(v, key) {
        items.push(item);
    }
}

struct Ctx {
    result: Value,
    stage: Option<Value>,
    budget: Budget,
    current: String,
    raw_workspace: PathBuf,
    workspace: PathBuf,
    created: bool,
    export_keys: HashSet<String>,
}

impl Ctx {
    fn save(&self) -> IResult<()> {
        json_write(&self.raw_workspace.join("import.json"), &self.result)
    }

    fn stage_save(&mut self, complete: bool) -> IResult<()> {
        let errors = self.result.get("errors").cloned().unwrap_or(json!([]));
        let limits = self
            .result
            .get("limits_reached")
            .cloned()
            .unwrap_or(json!([]));
        let repack = self
            .result
            .get("archive_export_requires_repack")
            .cloned()
            .unwrap_or(json!(false));
        let stage = self.stage.as_mut().expect("stage_save before stage");
        *obj_mut(stage, "complete") = json!(complete);
        *obj_mut(stage, "errors") = errors;
        *obj_mut(stage, "limits_reached") = limits;
        *obj_mut(stage, "archive_export_requires_repack") = repack;
        let stage = stage.clone();
        json_write(&self.raw_workspace.join("staged/stage.meta.json"), &stage)
    }

    /// gt.import_folder.import_folder.add
    fn add(
        &mut self,
        path: &Path,
        export: &str,
        origin: Value,
        adapter_id: Option<&str>,
    ) -> IResult<()> {
        self.current = export.to_string();
        self.budget.tick()?;
        let key = path_identity(export);
        if self.export_keys.contains(&key)
            || self
                .export_keys
                .iter()
                .any(|k| key.starts_with(&format!("{k}/")) || k.starts_with(&format!("{key}/")))
        {
            return Err(format!("export path alias/collision: {export}").into());
        }
        self.export_keys.insert(key);
        if kind_of(path)?.is_some() {
            return Err(format!(
                "nested/unsupported packed container not unpacked: {export}; use an externally extracted folder"
            )
            .into());
        }
        let name = file_name_str(path);
        let head = {
            let mut f = File::open(path).map_err(|e| io_ie(e, path))?;
            let mut buf = vec![0u8; 64 * 1024];
            let n = f.read(&mut buf).map_err(|e| io_ie(e, path))?;
            buf.truncate(n);
            buf
        };
        let size = std::fs::metadata(path).map_err(|e| io_ie(e, path))?.len();
        let detected = detect(&name, &head, size);
        let adapter = if let Some(adapter_id) = adapter_id {
            let adapter = get_adapter(adapter_id)?;
            if let Some(detected) = &detected {
                if get_adapter(detected)?.id() != adapter.id() {
                    return Err("confirmed adapter differs from detected format".into());
                }
            }
            adapter
        } else if let Some(detected) = &detected {
            get_adapter(detected)?
        } else if TEXT_SUFFIXES.contains(&suffix_of(&name).to_lowercase().as_str()) {
            let fallback = match suffix_of(&name).to_lowercase().as_str() {
                ".json" => "json",
                ".csv" => "csv",
                ".lua" => "lua",
                ".po" | ".pot" => "po",
                ".strings" | ".dlstrings" | ".ilstrings" => "f4_strings",
                ".w3strings" => "w3strings",
                ".locres" => "locres",
                ".xml" | ".loca" => "larian_contentlist",
                _ => unreachable!("TEXT_SUFFIXES member without fallback"),
            };
            get_adapter(fallback)?
        } else {
            push_to(
                &mut self.result,
                "skipped",
                json!({"path": export, "reason": "unknown ordinary non-text/unsupported text format"}),
            );
            return Ok(());
        };
        let identity = sha256_hex(export.as_bytes());
        let target = self
            .workspace
            .join("staged/files")
            .join(&identity)
            .join(&name);
        let digest = {
            let mut handle = File::open(path).map_err(|e| io_ie(e, path))?;
            let size = std::fs::metadata(path).map_err(|e| io_ie(e, path))?.len() as i64;
            self.budget.copy(&mut handle, &target, size)?
        };
        if adapter.id() == "po_native" {
            let text = read_text_py(&target, "utf-8-sig")?;
            for line in text.lines() {
                let clean = py_strip(line);
                if clean.is_empty() || clean.starts_with('#') {
                    continue;
                }
                let quoted = strip_po_directive(clean);
                if !is_po_quoted(quoted) {
                    return Err("malformed PO quoted string/directive".into());
                }
            }
        }
        let units = adapter.extract(&target)?;
        self.budget.tick()?;
        if units.is_empty() {
            if adapter_id.is_some() {
                return Err(
                    "selected regular member/file has no units for confirmed adapter".into(),
                );
            }
            push_to(
                &mut self.result,
                "skipped",
                json!({"path": export, "reason": "fully parsed, no translatable text units"}),
            );
            return Ok(());
        }
        let staged_path = target
            .strip_prefix(self.workspace.join("staged"))
            .map(|p| {
                p.components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .unwrap_or_default();
        let bytes = std::fs::metadata(&target)
            .map_err(|e| io_ie(e, &target))?
            .len();
        let record = json!({
            "rel_path": origin.get("relative_path").cloned().unwrap_or(Value::Null),
            "container": origin.get("archive").cloned().unwrap_or(Value::Null),
            "staged_path": staged_path,
            "export_path": export,
            "adapter_id": adapter.id(),
            "n_entries": units.len(),
            "sha256": digest,
            "bytes": bytes,
            "origin": origin,
        });
        let stage = self.stage.as_mut().expect("stage");
        push_to(stage, "files", record);
        Ok(())
    }
}

/// re.sub(r"^(?:msgctxt|msgid_plural|msgid|msgstr(?:\[\d+\])?)\s+", "", clean)
fn strip_po_directive(clean: &str) -> &str {
    for directive in ["msgctxt", "msgid_plural", "msgid", "msgstr"] {
        if let Some(rest) = clean.strip_prefix(directive) {
            let rest = if directive == "msgstr" {
                if let Some(after) = rest.strip_prefix('[') {
                    let digits: usize = after
                        .chars()
                        .take_while(|c| c.is_numeric())
                        .map(|c| c.len_utf8())
                        .sum();
                    if digits > 0 {
                        after[digits..].strip_prefix(']').unwrap_or(rest)
                    } else {
                        rest
                    }
                } else {
                    rest
                }
            } else {
                rest
            };
            if rest.starts_with(|c: char| super::pycompat::py_is_space(c)) {
                return rest.trim_start_matches(|c: char| super::pycompat::py_is_space(c));
            }
        }
    }
    clean
}

/// re.fullmatch(r'"(?:[^"\\]|\\.)*"', quoted)
fn is_po_quoted(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < 2 || chars[0] != '"' || chars[chars.len() - 1] != '"' {
        return false;
    }
    let mut i = 1;
    while i < chars.len() - 1 {
        match chars[i] {
            '"' => return false,
            '\\' => i += 1, // escaped char consumed below
            _ => {}
        }
        i += 1;
    }
    // trailing backslash before closing quote means quote was escaped
    i == chars.len() - 1
}

enum Originals {
    List(VecDeque<String>),
    Enum(Enumerator),
}

impl Originals {
    fn next_rel(&mut self, budget: &Budget) -> Option<IResult<String>> {
        match self {
            Originals::List(list) => list.pop_front().map(Ok),
            Originals::Enum(e) => e.next_rel(budget),
        }
    }
}

fn dir_is_empty(path: &Path) -> IResult<bool> {
    let mut read = std::fs::read_dir(path).map_err(|e| io_ie(e, path))?;
    Ok(read.next().is_none())
}

fn stat_triple(path: &Path, file: &File) -> IResult<(i64, i128, u64)> {
    let info = file.metadata().map_err(|e| io_ie(e, path))?;
    #[cfg(unix)]
    let (mtime_ns, ino) = {
        use std::os::unix::fs::MetadataExt;
        (
            info.mtime() as i128 * 1_000_000_000 + info.mtime_nsec() as i128,
            info.ino(),
        )
    };
    #[cfg(not(unix))]
    let (mtime_ns, ino) = (0i128, 0u64);
    Ok((info.len() as i64, mtime_ns, ino))
}

/// gt.import_folder.import_folder. Returns the report dict; Err only
/// where Python raises out of the function (non-positive limits
/// before the try, or state-file writes failing inside the except).
/// Default-limits form as the CLI glue calls it (Python kwargs
/// limits=ImportLimits()). State-file write failures inside the
/// Python except handler raise there; here they panic with the text.
pub fn import_folder(
    source: &Path,
    workspace: &Path,
    locale: &str,
    unpack: bool,
    report: Option<&Value>,
    files: Option<&[String]>,
) -> Value {
    match import_folder_with_limits(
        source,
        workspace,
        locale,
        unpack,
        report,
        ImportLimits::default(),
        files,
    ) {
        Ok(result) => result,
        Err(e) => panic!("{}", e.0),
    }
}

pub fn import_folder_with_limits(
    source: &Path,
    workspace: &Path,
    locale: &str,
    unpack: bool,
    report: Option<&Value>,
    limits: ImportLimits,
    files: Option<&[String]>,
) -> GtResult<Value> {
    let raw_workspace = abspath(workspace);
    let result = json!({
        "schema_version": 1,
        "state": "failed",
        "workspace": path_str(&raw_workspace),
        "source_root": path_str(&resolve(source)),
        "mode": if report.is_some() { "scan" } else { "manual" },
        "locale": locale,
        "projects": [],
        "skipped": [],
        "errors": [],
        "limits_reached": [],
        "archive_export_requires_repack": false,
    });
    let budget = Budget::new(limits)?;
    let mut ctx = Ctx {
        result,
        stage: None,
        budget,
        current: path_str(source),
        raw_workspace: raw_workspace.clone(),
        workspace: raw_workspace,
        created: false,
        export_keys: HashSet::new(),
    };
    match import_inner(&mut ctx, source, locale, unpack, report, files) {
        Ok(()) => Ok(ctx.result),
        Err(exc) => {
            if exc.is_limit() {
                push_to(&mut ctx.result, "limits_reached", json!(exc.msg()));
            }
            let errors_empty = ctx
                .result
                .get("errors")
                .map(|e| !py_truthy(e))
                .unwrap_or(true);
            if errors_empty || exc.msg() != "import failed; see errors" {
                let current = ctx.current.clone();
                push_to(
                    &mut ctx.result,
                    "errors",
                    json!({"path": current, "reason": exc.msg()}),
                );
            }
            *obj_mut(&mut ctx.result, "state") = json!("failed");
            *obj_mut(&mut ctx.result, "projects") = json!([]);
            if ctx.created {
                if ctx.stage.is_some() {
                    ctx.stage_save(false).map_err(|e| GtError::new(e.msg()))?;
                }
                ctx.save().map_err(|e| GtError::new(e.msg()))?;
            }
            Ok(ctx.result)
        }
    }
}

fn import_inner(
    ctx: &mut Ctx,
    source_in: &Path,
    locale: &str,
    unpack: bool,
    report: Option<&Value>,
    files: Option<&[String]>,
) -> IResult<()> {
    plain_components(&ctx.raw_workspace.clone())?;
    let source = std::fs::canonicalize(source_in).map_err(|e| io_ie(e, source_in))?;
    if !source.is_dir() {
        return Err("SOURCE must be a folder".into());
    }
    let workspace = resolve(&ctx.raw_workspace);
    ctx.workspace = workspace.clone();
    *obj_mut(&mut ctx.result, "workspace") = json!(path_str(&workspace));
    *obj_mut(&mut ctx.result, "source_root") = json!(path_str(&source));
    if workspace.starts_with(&source) || source.starts_with(&workspace) {
        return Err("SOURCE/workspace overlap rejected".into());
    }
    if workspace.exists() && (!workspace.is_dir() || !dir_is_empty(&workspace)?) {
        return Err("workspace must be empty/nonexistent; import cannot overwrite/resume".into());
    }
    std::fs::create_dir_all(&workspace).map_err(|e| io_ie(e, &workspace))?;
    *obj_mut(&mut ctx.result, "state") = json!("importing");
    let marker = workspace.join("import.json");
    plain_components(&marker)?;
    let tmp = mkstemp(&workspace, ".import-", ".tmp")?;
    let marker_result = (|| -> IResult<()> {
        let text = json_dumps(&ctx.result, &JsonOpts::ascii_indent2()) + "\n";
        let mut handle = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&tmp)
            .map_err(|e| io_ie(e, &tmp))?;
        handle
            .write_all(text.as_bytes())
            .map_err(|e| io_ie(e, &tmp))?;
        handle.sync_all().map_err(|e| io_ie(e, &tmp))?;
        drop(handle);
        std::fs::hard_link(&tmp, &marker).map_err(|e| io_ie(e, &marker))?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&tmp);
    marker_result?;
    ctx.created = true;
    if py_strip(locale).is_empty() || locale.chars().any(|c| (c as u32) < 32) {
        return Err("invalid locale".into());
    }
    ctx.stage = Some(json!({
        "schema_version": 1,
        "root": path_str(&source),
        "import_workspace": path_str(&workspace),
        "complete": false,
        "files": [],
        "inputs": [],
        "protected_source_files": [],
        "archives": [],
    }));
    ctx.stage_save(false)?;
    let selection = match report {
        Some(report) => Some(scan_selection(report, &source, &ctx.budget)?),
        None => None,
    };
    let mut originals = if let Some(files) = files {
        if report.is_some() || files.is_empty() {
            return Err("file selection requires manual mode and at least one file".into());
        }
        let mut picked: indexmap::IndexMap<String, String> = indexmap::IndexMap::new();
        for name in files {
            let path = abspath(Path::new(name));
            let parent = path.parent().unwrap_or(Path::new("/")).to_path_buf();
            let parent_resolved = std::fs::canonicalize(&parent).map_err(|e| io_ie(e, &parent))?;
            if parent_resolved != source {
                return Err(format!("selected files must share one folder: {name}").into());
            }
            let file_name = file_name_str(&path);
            let key = path_identity(&export_relative(&file_name)?);
            if picked.contains_key(&key) {
                return Err(format!("duplicate selected file: {file_name}").into());
            }
            picked.insert(key, file_name);
        }
        let mut names: Vec<String> = picked.into_values().collect();
        names.sort_by(|a, b| (path_identity(a), a).cmp(&(path_identity(b), b)));
        Originals::List(names.into())
    } else if let Some(selection) = &selection {
        let mut names: Vec<String> = selection.keys().cloned().collect();
        names.sort_by(|a, b| (path_identity(a), a).cmp(&(path_identity(b), b)));
        Originals::List(names.into())
    } else {
        Originals::Enum(Enumerator::new(source.clone()))
    };

    // Copy every selected original before parsing/unpacking any of them.
    let mut pending: Vec<(String, PathBuf, String, bool, bool)> = Vec::new();
    while let Some(rel) = originals.next_rel(&ctx.budget) {
        let rel = rel?;
        ctx.current = rel.clone();
        let rel = export_relative(&rel)?;
        let parent = source.join(&rel);
        if let Some(grand) = parent.parent() {
            plain_components(grand)?;
        }
        let source_info = std::fs::symlink_metadata(&parent).map_err(|e| io_ie(e, &parent))?;
        if is_reparse(&source_info) && !parent.is_symlink() {
            return Err("unsupported source reparse file".into());
        }
        let original = safe_read_source(&source, &rel)?;
        if !std::fs::metadata(&original)
            .map_err(|e| io_ie(e, &original))?
            .is_file()
        {
            return Err("source is not a regular file".into());
        }
        let copied = workspace.join("inputs").join(&rel);
        let mut siblings: HashSet<String> = HashSet::new();
        let sibling_dir = parent.parent().unwrap_or(Path::new("/")).to_path_buf();
        for sibling in std::fs::read_dir(&sibling_dir).map_err(|e| io_ie(e, &sibling_dir))? {
            let sibling = sibling.map_err(|e| io_ie(e, &sibling_dir))?;
            ctx.budget.tick()?;
            if siblings.len() as i64 >= ctx.budget.limits.max_files {
                return Err(IErr::Limit("max_files".into()));
            }
            siblings.insert(sibling.file_name().to_string_lossy().to_lowercase());
        }
        let stem = super::adapters_base::py_casefold(&stem_of(&file_name_str(&parent)));
        let signed = siblings.contains(&format!("{stem}.sig"));
        let iostore = [".utoc", ".ucas"]
            .iter()
            .any(|suffix| siblings.contains(&format!("{stem}{suffix}")));
        let digest = {
            let mut handle = File::open(&original).map_err(|e| io_ie(e, &original))?;
            let before = stat_triple(&original, &handle)?;
            let digest = ctx.budget.copy(&mut handle, &copied, before.0)?;
            let after = stat_triple(&original, &handle)?;
            if before != after {
                return Err("source changed during copying".into());
            }
            digest
        };
        let original_file =
            path_str(&std::fs::canonicalize(&original).map_err(|e| io_ie(e, &original))?);
        let bytes = std::fs::metadata(&copied)
            .map_err(|e| io_ie(e, &copied))?
            .len();
        let stage = ctx.stage.as_mut().expect("stage");
        push_to(
            stage,
            "inputs",
            json!({"path": rel, "sha256": digest, "bytes": bytes,
                   "resolved_source_path": original_file}),
        );
        let protected = obj_mut(stage, "protected_source_files");
        if let Value::Array(items) = protected {
            if !items
                .iter()
                .any(|v| v.as_str() == Some(original_file.as_str()))
            {
                items.push(json!(original_file));
            }
        }
        pending.push((rel, copied, digest, signed, iostore));
        ctx.stage_save(false)?;
    }

    let mut parse_queue: Vec<(PathBuf, String, Value, Option<String>)> = Vec::new();
    for (rel, copied, digest, signed, iostore) in &pending {
        ctx.current = rel.clone();
        match unpack_one(
            ctx,
            &workspace,
            rel,
            copied,
            digest,
            *signed,
            *iostore,
            unpack,
            selection.as_ref(),
            &mut parse_queue,
        ) {
            Ok(()) => {}
            Err(e) if e.is_limit() => return Err(e),
            Err(e) => {
                let current = ctx.current.clone();
                push_to(
                    &mut ctx.result,
                    "errors",
                    json!({"path": current, "reason": e.msg()}),
                );
                ctx.stage_save(false)?;
            }
        }
    }

    for (copied, export, origin, chosen) in parse_queue {
        ctx.current = export.clone();
        match ctx.add(&copied, &export, origin, chosen.as_deref()) {
            Ok(()) => {}
            Err(e) if e.is_limit() => return Err(e),
            Err(e) => {
                let current = ctx.current.clone();
                push_to(
                    &mut ctx.result,
                    "errors",
                    json!({"path": current, "reason": e.msg()}),
                );
            }
        }
        ctx.stage_save(false)?;
    }

    let stage_files_empty = ctx
        .stage
        .as_ref()
        .and_then(|s| s.get("files"))
        .map(|f| !py_truthy(f))
        .unwrap_or(true);
    if stage_files_empty {
        push_to(
            &mut ctx.result,
            "errors",
            json!({"path": path_str(&source), "reason": "no translatable text files"}),
        );
    }
    if ctx.result.get("errors").map(py_truthy).unwrap_or(false) {
        return Err("import failed; see errors".into());
    }
    ctx.stage_save(true)?;
    let mut adapter_ids: Vec<String> = ctx
        .stage
        .as_ref()
        .and_then(|s| s.get("files"))
        .and_then(|f| f.as_array())
        .map(|files| {
            files
                .iter()
                .filter_map(|f| {
                    f.get("adapter_id")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                })
                .collect::<HashSet<_>>()
                .into_iter()
                .collect()
        })
        .unwrap_or_default();
    adapter_ids.sort();
    for adapter_id in adapter_ids {
        ctx.current = adapter_id.clone();
        let po = workspace
            .join("projects")
            .join(&adapter_id)
            .join("project.po");
        plain_components(&po)?;
        plain_components(&workspace.join("staged"))?;
        let extracted =
            extract_project_importing(&workspace.join("staged"), &po, locale, &adapter_id, true)?;
        ctx.budget.tick()?;
        let view = po.parent().unwrap().join("view.json");
        plain_components(&view)?;
        write_view(&po, &view)?;
        let ledger = default_ledger_path(&po);
        plain_components(&ledger)?;
        std::fs::write(&ledger, format!("{HEADER}\n")).map_err(|e| io_ie(e, &ledger))?;
        push_to(
            &mut ctx.result,
            "projects",
            json!({"adapter_id": adapter_id, "po_path": path_str(&po),
                   "view_path": path_str(&view), "files": extracted.files,
                   "units": extracted.units}),
        );
    }
    ctx.budget.tick()?;
    *obj_mut(&mut ctx.result, "state") = json!("ready");
    let archives = ctx
        .stage
        .as_ref()
        .and_then(|s| s.get("archives"))
        .cloned()
        .unwrap_or(json!([]));
    *obj_mut(&mut ctx.result, "archives") = archives;
    ctx.save()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn unpack_one(
    ctx: &mut Ctx,
    workspace: &Path,
    rel: &str,
    copied: &Path,
    digest: &str,
    signed: bool,
    iostore: bool,
    unpack: bool,
    selection: Option<&indexmap::IndexMap<String, Vec<(String, Option<String>, String)>>>,
    parse_queue: &mut Vec<(PathBuf, String, Value, Option<String>)>,
) -> IResult<()> {
    let kind = kind_of(copied)?;
    let origin = json!({"relative_path": rel, "original_sha256": digest});
    if kind.as_deref() == Some("unsupported") {
        return Err("unsupported packed container; use an externally extracted folder".into());
    }
    let Some(kind) = kind else {
        if let Some(selection) = selection {
            if !selection.contains_key(rel) {
                return Err(GtError::new(super::providers::py_repr_str(rel)).into());
            }
            if selection[rel].iter().any(|(_, c, _)| c.is_some()) {
                return Err(
                    "member-scoped selection requires a supported archive; container changed"
                        .into(),
                );
            }
        }
        let chosen = selection.map(|s| s[rel][0].2.clone());
        parse_queue.push((copied.to_path_buf(), rel.to_string(), origin, chosen));
        ctx.stage_save(false)?;
        return Ok(());
    };
    if !unpack {
        push_to(
            &mut ctx.result,
            "skipped",
            json!({"path": rel, "reason": "archive unpack disabled; use --unpack or externally extracted folder"}),
        );
        return Ok(()); // Python continue: no stage_save here
    }
    if let Some(selection) = selection {
        if !selection.contains_key(rel) {
            return Err(GtError::new(super::providers::py_repr_str(rel)).into());
        }
    }
    *obj_mut(&mut ctx.result, "archive_export_requires_repack") = json!(true);
    let mut archive_record = json!({
        "source": rel, "format": kind, "copied_path": format!("inputs/{rel}"),
        "sha256": digest, "signed": signed, "iostore": iostore, "members": [],
    });
    // Append now (Python appends the dict object, later mutations are
    // visible in stage); we re-sync the stage copy before stage_save.
    let archive_index = {
        let stage = ctx.stage.as_mut().expect("stage");
        push_to(stage, "archives", archive_record.clone());
        stage
            .get("archives")
            .and_then(|a| a.as_array())
            .map(|a| a.len() - 1)
            .unwrap_or(0)
    };
    let sync_record = |ctx: &mut Ctx, record: &Value| {
        if let Some(Value::Array(archives)) = ctx
            .stage
            .as_mut()
            .and_then(|s| s.as_object_mut())
            .and_then(|o| o.get_mut("archives"))
        {
            if let Some(slot) = archives.get_mut(archive_index) {
                *slot = record.clone();
            }
        }
    };

    if kind == "unreal" {
        if iostore {
            sync_record(ctx, &archive_record);
            return Err("Unreal IoStore companion .utoc/.ucas unsupported".into());
        }
        let deadline = ctx.budget.deadline();
        let metadata = super::unreal::info(copied, workspace, deadline)?;
        *obj_mut(&mut archive_record, "unreal") = unreal_info_value(&metadata);
        let root = super::repak::tool_root();
        let tool = [
            root.join("tools/repak/manifest.json"),
            root.join("vendor/repak/manifest.json"),
        ]
        .into_iter()
        .find(|p| p.is_file());
        let Some(tool) = tool else {
            sync_record(ctx, &archive_record);
            // Python: next(...) raises StopIteration, str() == ""
            return Err(GtError::new("").into());
        };
        let tool_meta = read_json_py(&tool, "utf-8")?;
        let version = py_get_opt(&tool_meta, "version")?
            .cloned()
            .unwrap_or(Value::Null);
        let sha = py_get(&tool_meta, "sha256")?.clone();
        *obj_mut(&mut archive_record, "tool") = json!({"version": version, "sha256": sha});
        let names = match super::unreal::members(
            copied,
            &metadata,
            workspace,
            deadline,
            ctx.budget.limits.max_files.max(0) as usize,
        ) {
            Ok(names) => names,
            Err(e) => {
                sync_record(ctx, &archive_record);
                return Err(e.into());
            }
        };
        for name in &names {
            ctx.budget.tick()?;
            let cap = ctx
                .budget
                .limits
                .max_file_bytes
                .min(ctx.budget.limits.max_total_bytes - ctx.budget.bytes);
            let raw = super::unreal::get(
                copied,
                name,
                &metadata,
                workspace,
                deadline,
                cap.max(0) as usize,
            )?;
            let target = workspace
                .join("unpacked")
                .join(sha256_hex(rel.as_bytes()))
                .join(name);
            let member_hash =
                ctx.budget
                    .copy(&mut Cursor::new(raw.clone()), &target, raw.len() as i64)?;
            push_to(
                &mut archive_record,
                "members",
                json!({"name": name,
                       "path": relative_posix(&target, workspace),
                       "bytes": raw.len(), "sha256": member_hash}),
            );
            let chosen = if let Some(selection) = selection {
                let matched: Vec<&String> = selection[rel]
                    .iter()
                    .filter(|(n, c, _)| c.is_some() && n == name)
                    .map(|(_, _, a)| a)
                    .collect();
                if matched.is_empty() && !selection[rel].iter().any(|(_, c, _)| c.is_none()) {
                    continue;
                }
                matched.first().map(|a| (*a).clone())
            } else {
                None
            };
            let member_origin = json!({
                "relative_path": rel, "archive": rel, "archive_sha256": digest,
                "member": name, "member_sha256": member_hash, "unpack_format": kind,
            });
            parse_queue.push((
                target,
                format!("archives/{rel}/{name}"),
                member_origin,
                chosen,
            ));
        }
        if let Some(selection) = selection {
            if selection[rel]
                .iter()
                .any(|(n, c, _)| c.is_some() && !names.contains(n))
            {
                sync_record(ctx, &archive_record);
                return Err("selected Unreal member missing".into());
            }
        }
        sync_record(ctx, &archive_record);
        ctx.stage_save(false)?;
        return Ok(());
    }

    // zip / ba2
    let result = (|| -> IResult<()> {
        let mut names: HashMap<String, bool> = HashMap::new();
        let mut spellings: HashMap<String, String> = HashMap::new();
        let mut total: i64 = 0;
        let entries = archive_entries(copied, &kind, &ctx.budget)?;
        let mut validated: Vec<(String, String, i64, ArchiveEntry)> = Vec::new();
        for entry in entries {
            ctx.budget.tick()?;
            let safe_name = if entry.directory && entry.name.ends_with('/') {
                entry.name[..entry.name.len() - 1].to_string()
            } else {
                entry.name.clone()
            };
            let safe = export_relative(&safe_name)?;
            let key = path_identity(&safe);
            check_spelling(&safe, &mut spellings)?;
            if names.contains_key(&key)
                || names.iter().any(|(k, d)| {
                    (key.starts_with(&format!("{k}/")) && !d)
                        || (k.starts_with(&format!("{key}/")) && !entry.directory)
                })
            {
                return Err(format!("archive member alias/duplicate: {}", entry.name).into());
            }
            names.insert(key.clone(), entry.directory);
            if names.len() as i64 > ctx.budget.limits.max_files {
                return Err(IErr::Limit("max_files".into()));
            }
            if entry.directory {
                continue;
            }
            ctx.budget.reserve(entry.size)?;
            total += entry.size;
            if ctx.budget.bytes + total > ctx.budget.limits.max_total_bytes {
                return Err(IErr::Limit("max_total_bytes".into()));
            }
            validated.push((safe, key, entry.size, entry));
        }
        validated.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
        for (safe, key, size, entry) in &validated {
            ctx.budget.tick()?;
            let (matched, whole_archive, chosen) = if let Some(selection) = selection {
                let matched: Vec<&String> = selection[rel]
                    .iter()
                    .filter(|(n, c, _)| c.is_some() && path_identity(n) == *key)
                    .map(|(_, _, a)| a)
                    .collect();
                let whole = selection[rel].iter().any(|(_, c, _)| c.is_none());
                let chosen = matched.first().map(|a| (*a).clone());
                (!matched.is_empty(), whole, chosen)
            } else {
                (false, false, None)
            };
            let export = export_relative(&format!("archives/{rel}/{safe}"))?;
            let member_path = workspace
                .join("unpacked")
                .join(sha256_hex(rel.as_bytes()))
                .join(safe);
            let member_hash = {
                let mut handle = entry.open()?;
                ctx.budget.copy(&mut *handle, &member_path, *size)?
            };
            push_to(
                &mut archive_record,
                "members",
                json!({"name": safe,
                       "path": relative_posix(&member_path, workspace),
                       "bytes": size, "sha256": member_hash}),
            );
            if selection.is_some() && !matched && !whole_archive {
                continue;
            }
            let member_origin = json!({
                "relative_path": rel, "archive": rel, "archive_sha256": digest,
                "member": safe, "member_sha256": member_hash, "unpack_format": kind,
            });
            parse_queue.push((member_path, export, member_origin, chosen));
        }
        if let Some(selection) = selection {
            let regular: HashSet<&String> = validated.iter().map(|(_, k, _, _)| k).collect();
            let missing: Vec<Value> = selection[rel]
                .iter()
                .filter(|(n, c, _)| c.is_some() && !regular.contains(&path_identity(n)))
                .map(|(n, _, _)| json!(n))
                .collect();
            if !missing.is_empty() {
                return Err(format!(
                    "selected archive members missing: {}",
                    py_repr(&Value::Array(missing))
                )
                .into());
            }
        }
        Ok(())
    })();
    sync_record(ctx, &archive_record);
    result?;
    ctx.stage_save(false)?;
    Ok(())
}

/// gt.unreal.info dict shape/order from the Rust struct.
pub(crate) fn unreal_info_value(info: &super::unreal::UnrealInfo) -> Value {
    json!({
        "version": info.version,
        "mount": info.mount,
        "path_hash_seed": info.path_hash_seed,
        "compression": info.compression,
        "encrypted_index": info.encrypted_index,
        "encryption_guid": info.encryption_guid,
        "count": info.count,
    })
}

/// Inverse for archive_build pack/members/get on stored metadata.
/// Key extraction order mirrors gt.unreal.pack (version, mount, seed).
pub(crate) fn unreal_info_from_value(v: &Value) -> IResult<super::unreal::UnrealInfo> {
    let version = py_get(v, "version")?
        .as_str()
        .unwrap_or_default()
        .to_string();
    let mount = py_get(v, "mount")?.as_str().unwrap_or_default().to_string();
    let seed = py_get(v, "path_hash_seed")?.clone();
    Ok(super::unreal::UnrealInfo {
        version,
        mount,
        path_hash_seed: seed.as_u64(),
        compression: v
            .get("compression")
            .and_then(|c| c.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|i| i.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        encrypted_index: v.get("encrypted_index").map(py_truthy).unwrap_or(false),
        encryption_guid: v
            .get("encryption_guid")
            .and_then(|g| g.as_str())
            .unwrap_or_default()
            .to_string(),
        count: v.get("count").and_then(|c| c.as_u64()).unwrap_or(0) as usize,
    })
}

pub(crate) fn relative_posix(path: &Path, base: &Path) -> String {
    path.strip_prefix(base)
        .map(|p| {
            p.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_else(|_| path_str(path))
}

// Silence unused-import warnings for helpers re-exported to archive_build.
#[allow(dead_code)]
fn _unused(_: &Map<String, Value>) {
    let _ = py_type_name(&Value::Null);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_must_be_positive() {
        let err = import_folder_with_limits(
            Path::new("/nonexistent-src"),
            Path::new("/nonexistent-ws"),
            "id",
            true,
            None,
            ImportLimits {
                max_files: 0,
                ..Default::default()
            },
            None,
        )
        .unwrap_err();
        assert_eq!(err.0, "import limits must be positive");
    }

    #[test]
    fn abspath_normpath() {
        assert_eq!(
            normpath(Path::new("/a/b/../c/./d")),
            PathBuf::from("/a/c/d")
        );
        // "/../x" is rooted but not absolute on Windows (no drive).
        #[cfg(unix)]
        assert_eq!(normpath(Path::new("/../x")), PathBuf::from("/x"));
        #[cfg(windows)]
        assert_eq!(normpath(Path::new(r"C:\..\x")), PathBuf::from(r"C:\x"));
        assert_eq!(suffix_of(".zip"), "");
        assert_eq!(stem_of("a.tar.gz"), "a.tar");
        assert_eq!(stem_of(".zip"), ".zip");
    }

    #[test]
    fn crc32_known() {
        assert_eq!(crc32(b"123456789", 0), 0xcbf4_3926);
    }

    #[test]
    fn import_translate_build_zip_roundtrip() {
        let root = std::env::temp_dir().join(format!(
            "gtrans-e-e2e-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        {
            let file = File::create(src.join("text.zip")).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("nested/en.json", opts).unwrap();
            zip.write_all(b"{\"greeting\":\"Hello friend\"}").unwrap();
            zip.start_file("binary.bin", opts).unwrap();
            zip.write_all(&[0u8, 1, 2, 3]).unwrap();
            zip.finish().unwrap();
        }
        std::fs::write(src.join("loose.json"), "{\"bye\":\"Goodbye friend\"}").unwrap();
        std::fs::write(src.join("notes.bin"), [0u8, 1]).unwrap();

        let work = root.join("work");
        let result = import_folder(&src, &work, "id", true, None, None);
        assert_eq!(result["state"], json!("ready"), "{result}");
        assert_eq!(result["projects"][0]["adapter_id"], json!("json"));
        assert_eq!(result["projects"][0]["units"], json!(2));

        let po = PathBuf::from(result["projects"][0]["po_path"].as_str().unwrap());
        let view = PathBuf::from(result["projects"][0]["view_path"].as_str().unwrap());
        let mut provider = crate::core::providers::FakeProvider;
        let ledger = crate::core::ledger::default_ledger_path(&po);
        let mut progress = |_: usize, _: usize, _: usize| {};
        let report = crate::core::translate::translate_po(
            &po,
            &mut provider,
            &ledger,
            0,
            false,
            2,
            "en",
            "id",
            false,
            &mut progress,
        )
        .unwrap();
        assert_eq!(
            (report.total, report.translated, report.remaining),
            (2, 2, 0)
        );
        let po_text = std::fs::read_to_string(&po).unwrap();
        assert!(po_text.contains("[ID] Hello friend"), "{po_text}");
        let ledger_text = std::fs::read_to_string(&ledger).unwrap();
        assert!(ledger_text.starts_with("# gt-ledger v1\n"), "{ledger_text}");
        assert!(
            ledger_text.contains("\t[ID] Hello friend\t"),
            "{ledger_text}"
        );
        assert!(ledger_text.contains("\tid\tset\n"), "{ledger_text}");

        crate::core::export::write_view(&po, &view).unwrap();
        let out = root.join("out");
        let built = crate::core::archive_build::build_archives(&work, &out);
        assert_eq!(built["state"], json!("ready"), "{built}");
        let archive = File::open(out.join("text.zip")).unwrap();
        let mut zip = zip::ZipArchive::new(archive).unwrap();
        let mut content = String::new();
        zip.by_name("nested/en.json")
            .unwrap()
            .read_to_string(&mut content)
            .unwrap();
        assert!(content.contains("[ID] Hello friend"), "{content}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
