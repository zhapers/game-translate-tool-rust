//! Port of gt/adapters/kcd_xml.py — KCD XML table loose or inside ZIP,
//! id `kcd_xml`. Only third-cell bytes are replaced; everything else is
//! byte-preserved.
//!
//! ZIP writing replicates CPython `zipfile.ZipFile.writestr(ZipInfo, data)`
//! exactly (verified by probe): original compress_type/date_time (raw DOS
//! fields)/external+internal attrs/create_system/create+extract versions/
//! extra/per-entry comment/archive comment preserved, flag_bits reset to
//! 0x800 iff filename is non-ASCII (then UTF-8 encoded), entry order
//! unchanged, no ZIP64 (size caps keep us below the limits). Deflate
//! payloads use flate2/miniz_oxide at level 6 like zlib's default; the
//! compressed *bytes* may differ from CPython zlib on some inputs — see
//! differential evidence in the wave-1 report (fix would be flate2's
//! `zlib` backend feature, coordinator-owned Cargo.toml). Stored entries
//! are byte-identical unconditionally.

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::adapters_base::{
    Adapter, SKIP_DIRS, atomic_replace, control_bad, py_lower, rel_parts, rglob_suffixes,
    write_bytes_fsync,
};
use super::pycompat::{is_relative_to, py_strip, resolve};
use super::repak::pyhelp;
use super::types::{GtError, GtResult, StrMap, Unit};

pub const ADAPTER_ID: &str = "kcd_xml";
pub const MAX_ENTRIES: usize = 4096;
pub const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;

// ---------- XML table ----------

fn table_re() -> &'static regex::bytes::Regex {
    static RE: OnceLock<regex::bytes::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::bytes::Regex::new(
            r"(?-u)(?s)\A[ \t\n\r\f\x0B]*<Table>(?P<body>.*?)</Table>[ \t\n\r\f\x0B]*\z",
        )
        .unwrap()
    })
}

fn row_re() -> &'static regex::bytes::Regex {
    static RE: OnceLock<regex::bytes::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::bytes::Regex::new(
            r"(?-u)(?s)<Row>[ \t\n\r\f\x0B]*<Cell>(?P<key>[^<]*)</Cell>[ \t\n\r\f\x0B]*<Cell>(?P<source>[^<]*)</Cell>[ \t\n\r\f\x0B]*<Cell>(?P<target>[^<]*)</Cell>[ \t\n\r\f\x0B]*</Row>",
        )
        .unwrap()
    })
}

fn valid_char(code: u32) -> bool {
    matches!(code, 9 | 10 | 13)
        || (32..=0xd7ff).contains(&code)
        || (0xe000..=0xfffd).contains(&code)
        || (0x10000..=0x10ffff).contains(&code)
}

/// Entity reference at `s[0] == '&'`: returns (name, total_len) if it
/// matches ENTITY_RE `&(?:amp|lt|gt|quot|apos|#[0-9]+|#x[0-9a-fA-F]+);`.
fn entity_at(s: &str) -> Option<(&str, usize)> {
    let rest = s.strip_prefix('&')?;
    let semi = rest.find(';')?;
    let name = &rest[..semi];
    let ok = matches!(name, "amp" | "lt" | "gt" | "quot" | "apos")
        || (name.len() > 1
            && name.starts_with('#')
            && name[1..].bytes().all(|b| b.is_ascii_digit()))
        || (name.len() > 2
            && name.starts_with("#x")
            && name[2..].bytes().all(|b| b.is_ascii_hexdigit()));
    ok.then_some((name, semi + 2))
}

fn unescape(raw: &[u8]) -> Result<String, String> {
    let text = pyhelp::decode_utf8_py(raw)?
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    // if "&" in ENTITY_RE.sub("", text) or "]]>" in text: invalid
    let mut rest = text.as_str();
    while let Some(pos) = rest.find('&') {
        match entity_at(&rest[pos..]) {
            Some((_, len)) => rest = &rest[pos + len..],
            None => return Err("escape XML tidak valid".into()),
        }
    }
    if text.contains("]]>") {
        return Err("escape XML tidak valid".into());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let (name, len) = entity_at(&rest[pos..]).unwrap();
        match name {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => {
                let code = if let Some(hex) = name.strip_prefix("#x") {
                    u64::from_str_radix(hex, 16).unwrap_or(u64::MAX)
                } else {
                    name[1..].parse::<u64>().unwrap_or(u64::MAX)
                };
                if code > 0x10ffff || !valid_char(code as u32) {
                    return Err("karakter XML tidak valid".into());
                }
                out.push(char::from_u32(code as u32).unwrap());
            }
        }
        rest = &rest[pos + len..];
    }
    out.push_str(rest);
    if out.chars().any(|c| !valid_char(c as u32)) {
        return Err("karakter XML tidak valid".into());
    }
    Ok(out)
}

fn escape(text: &str) -> Vec<u8> {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
        .replace('\r', "&#13;")
        .into_bytes()
}

pub struct Row {
    pub uid: String,
    pub source: String,
    pub target: String,
    pub target_start: usize,
    pub target_end: usize,
}

fn bytes_strip_nonempty(b: &[u8]) -> bool {
    // Python bytes.strip(): ASCII whitespace incl. \v.
    b.iter()
        .any(|&c| !matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c))
}

/// `_rows` generator as callback so error/side-effect order matches:
/// each row is validated and yielded before scanning continues.
fn for_each_row(
    raw: &[u8],
    name: &str,
    seen: &mut HashSet<String>,
    f: &mut dyn FnMut(Row) -> GtResult<()>,
) -> GtResult<()> {
    if raw.windows(9).any(|w| w.eq_ignore_ascii_case(b"<!doctype")) {
        return Err(GtError::new(format!(
            "{name}: DOCTYPE ditolak (input tidak dipercaya)"
        )));
    }
    let Some(table) = table_re().captures(raw) else {
        return Err(GtError::new(format!(
            "{name}: format tabel XML tidak dikenali"
        )));
    };
    let body = table.name("body").unwrap();
    let (body_start, body_end) = (body.start(), body.end());
    let mut last = body_start;
    for m in row_re().captures_iter(&raw[body_start..body_end]) {
        let whole = m.get(0).unwrap();
        let match_start = body_start + whole.start();
        if bytes_strip_nonempty(&raw[last..match_start]) {
            return Err(GtError::new(format!(
                "{name}: format baris XML tidak dikenali"
            )));
        }
        last = body_start + whole.end();
        let field = |n: &str| {
            let g = m.name(n).unwrap();
            (g.as_bytes(), body_start + g.start(), body_start + g.end())
        };
        let (key_raw, _, _) = field("key");
        let (source_raw, _, _) = field("source");
        let (target_raw, target_start, target_end) = field("target");
        let unescape_field = |b: &[u8]| {
            unescape(b).map_err(|e| GtError::new(format!("{name}: teks XML tidak valid: {e}")))
        };
        let key = unescape_field(key_raw)?;
        let source = unescape_field(source_raw)?;
        let target = unescape_field(target_raw)?;
        let uid = format!("{name}::{}", py_strip(&key));
        if py_strip(&key).is_empty() || control_bad(&key).is_some() {
            return Err(GtError::new(format!("{name}: key tidak valid")));
        }
        if !seen.insert(uid.clone()) {
            return Err(GtError::new(format!("uid duplikat: {uid}")));
        }
        if !py_strip(&source).is_empty() {
            f(Row {
                uid,
                source,
                target,
                target_start,
                target_end,
            })?;
        }
    }
    if bytes_strip_nonempty(&raw[last..body_end]) {
        return Err(GtError::new(format!(
            "{name}: format baris XML tidak dikenali"
        )));
    }
    Ok(())
}

fn read_xml(path: &Path) -> GtResult<Vec<u8>> {
    let raw = pyhelp::read_capped(path, MAX_ENTRY_BYTES + 1)?;
    if raw.len() as u64 > MAX_ENTRY_BYTES {
        return Err(GtError::new(format!(
            "{}: ukuran XML melewati batas",
            pyhelp::py_path_str(path)
        )));
    }
    Ok(raw)
}

// ---------- ZIP (CPython zipfile subset) ----------

/// BadZipFile classification (callers wrap as "ZIP tidak valid") vs other
/// Python exceptions whose text propagates raw (zlib.error,
/// UnicodeDecodeError from a UTF-8 filename, RuntimeError encrypted).
enum ZipErr {
    BadZip,
    Msg(String),
}

impl From<ZipErr> for GtError {
    fn from(e: ZipErr) -> Self {
        match e {
            ZipErr::BadZip => GtError::new("File is not a zip file"),
            ZipErr::Msg(m) => GtError::new(m),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ZipInfo {
    pub filename: String,
    pub orig_filename: String,
    pub compress_type: u16,
    pub dos_time: u16,
    pub dos_date: u16,
    pub external_attr: u32,
    pub internal_attr: u16,
    pub create_system: u8,
    pub create_version: u8,
    pub extract_version: u8,
    pub flag_bits: u16,
    pub crc: u32,
    pub compress_size: u64,
    pub file_size: u64,
    pub header_offset: u64,
    pub extra: Vec<u8>,
    pub comment: Vec<u8>,
}

struct ZipArchive {
    file: std::fs::File,
    entries: Vec<ZipInfo>,
    comment: Vec<u8>,
}

fn read_upto(file: &mut std::fs::File, n: u64) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = file.by_ref().take(n).read_to_end(&mut buf);
    buf
}

struct EndRec {
    // Parsed for zip64 detection; CPython's central loop is size_cd-driven.
    #[allow(dead_code)]
    entries: u64,
    size_cd: u64,
    offset_cd: u64,
    comment: Vec<u8>,
    location: u64, // file offset of EOCD signature
}

/// `_EndRecData` (+ zip64 record when fields are maxed).
fn end_rec(file: &mut std::fs::File) -> Option<EndRec> {
    let filesize = file.seek(SeekFrom::End(0)).ok()?;
    let search_end = filesize.saturating_sub((1 << 16) + 22);
    file.seek(SeekFrom::Start(search_end)).ok()?;
    let data = read_upto(file, filesize - search_end);
    let start = data.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    if data.len() - start < 22 {
        return None;
    }
    let eocd = &data[start..start + 22];
    let entries = u16::from_le_bytes(eocd[10..12].try_into().unwrap()) as u64;
    let size_cd = u32::from_le_bytes(eocd[12..16].try_into().unwrap()) as u64;
    let offset_cd = u32::from_le_bytes(eocd[16..20].try_into().unwrap()) as u64;
    let comment_len = u16::from_le_bytes(eocd[20..22].try_into().unwrap()) as usize;
    let comment = data[start + 22..(start + 22 + comment_len).min(data.len())].to_vec();
    let location = search_end + start as u64;
    if entries == 0xffff || size_cd == 0xffff_ffff || offset_cd == 0xffff_ffff {
        // Zip64 locator sits 20 bytes before the EOCD.
        if location >= 20 {
            file.seek(SeekFrom::Start(location - 20)).ok()?;
            let locator = read_upto(file, 20);
            if locator.len() == 20 && &locator[..4] == b"PK\x06\x07" {
                let rec_offset = u64::from_le_bytes(locator[8..16].try_into().unwrap());
                file.seek(SeekFrom::Start(rec_offset)).ok()?;
                let rec = read_upto(file, 56);
                if rec.len() == 56 && &rec[..4] == b"PK\x06\x06" {
                    return Some(EndRec {
                        entries: u64::from_le_bytes(rec[32..40].try_into().unwrap()),
                        size_cd: u64::from_le_bytes(rec[40..48].try_into().unwrap()),
                        offset_cd: u64::from_le_bytes(rec[48..56].try_into().unwrap()),
                        comment,
                        location,
                    });
                }
            }
        }
    }
    Some(EndRec {
        entries,
        size_cd,
        offset_cd,
        comment,
        location,
    })
}

/// `zipfile.is_zipfile`: EOCD signature search in the last 64KiB+22.
pub fn is_zipfile(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    if path.is_dir() {
        return false;
    }
    end_rec(&mut file).is_some()
}

fn open_zip(path: &Path) -> Result<ZipArchive, ZipErr> {
    let mut file = pyhelp::open_read(path).map_err(|e| ZipErr::Msg(e.0))?;
    let end = end_rec(&mut file).ok_or(ZipErr::BadZip)?;
    let concat = end.location as i64 - end.size_cd as i64 - end.offset_cd as i64;
    if concat < 0 {
        return Err(ZipErr::BadZip); // "Bad offset for central directory"
    }
    let concat = concat as u64;
    file.seek(SeekFrom::Start(end.offset_cd + concat))
        .map_err(|_| ZipErr::BadZip)?;
    let mut entries = Vec::new();
    let mut total: u64 = 0;
    while total < end.size_cd {
        let header = read_upto(&mut file, 46);
        if header.len() != 46 || &header[..4] != b"PK\x01\x02" {
            return Err(ZipErr::BadZip);
        }
        let u16_at = |i: usize| u16::from_le_bytes(header[i..i + 2].try_into().unwrap());
        let u32_at = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
        let name_len = u16_at(28) as u64;
        let extra_len = u16_at(30) as u64;
        let comment_len = u16_at(32) as u64;
        let name_bytes = read_upto(&mut file, name_len);
        let extra = read_upto(&mut file, extra_len);
        let comment = read_upto(&mut file, comment_len);
        if name_bytes.len() as u64 != name_len
            || extra.len() as u64 != extra_len
            || comment.len() as u64 != comment_len
        {
            return Err(ZipErr::BadZip);
        }
        total += 46 + name_len + extra_len + comment_len;
        let flag_bits = u16_at(8);
        let orig_filename = if flag_bits & 0x800 != 0 {
            pyhelp::decode_utf8_py(&name_bytes).map_err(ZipErr::Msg)?
        } else {
            pyhelp::decode_cp437(&name_bytes)
        };
        let filename = match orig_filename.find('\0') {
            Some(i) => orig_filename[..i].to_string(),
            None => orig_filename.clone(),
        };
        let mut file_size = u32_at(24) as u64;
        let mut compress_size = u32_at(20) as u64;
        let mut header_offset = u32_at(42) as u64;
        // _decodeExtra: zip64 values for maxed fields, in order.
        let mut rest = extra.as_slice();
        while rest.len() >= 4 {
            let xtype = u16::from_le_bytes(rest[0..2].try_into().unwrap());
            let xlen = u16::from_le_bytes(rest[2..4].try_into().unwrap()) as usize;
            if xlen > rest.len() - 4 {
                break;
            }
            if xtype == 1 {
                let mut values = &rest[4..4 + xlen];
                let take64 = |values: &mut &[u8]| -> Option<u64> {
                    if values.len() >= 8 {
                        let v = u64::from_le_bytes(values[..8].try_into().unwrap());
                        *values = &values[8..];
                        Some(v)
                    } else {
                        None
                    }
                };
                if file_size == 0xffff_ffff {
                    file_size = take64(&mut values).ok_or(ZipErr::BadZip)?;
                }
                if compress_size == 0xffff_ffff {
                    compress_size = take64(&mut values).ok_or(ZipErr::BadZip)?;
                }
                if header_offset == 0xffff_ffff {
                    header_offset = take64(&mut values).ok_or(ZipErr::BadZip)?;
                }
            }
            rest = &rest[4 + xlen..];
        }
        entries.push(ZipInfo {
            filename,
            orig_filename,
            compress_type: u16_at(10),
            dos_time: u16_at(12),
            dos_date: u16_at(14),
            external_attr: u32_at(38),
            internal_attr: u16_at(36),
            create_system: header[5],
            create_version: header[4],
            extract_version: header[6],
            flag_bits,
            crc: u32_at(16),
            compress_size,
            file_size,
            header_offset: header_offset + concat,
            extra,
            comment,
        });
    }
    Ok(ZipArchive {
        file,
        entries,
        comment: end.comment,
    })
}

fn read_zip_entry(archive: &mut ZipArchive, info: &ZipInfo) -> Result<Vec<u8>, ZipErr> {
    if info.flag_bits & 1 != 0 {
        return Err(ZipErr::Msg(format!(
            "File {} is encrypted, password required for extraction",
            pyhelp::py_repr(&info.filename)
        )));
    }
    archive
        .file
        .seek(SeekFrom::Start(info.header_offset))
        .map_err(|_| ZipErr::BadZip)?;
    let header = read_upto(&mut archive.file, 30);
    if header.len() != 30 || &header[..4] != b"PK\x03\x04" {
        return Err(ZipErr::BadZip);
    }
    let name_len = u16::from_le_bytes(header[26..28].try_into().unwrap()) as u64;
    let extra_len = u16::from_le_bytes(header[28..30].try_into().unwrap()) as u64;
    let local_flag = u16::from_le_bytes(header[6..8].try_into().unwrap());
    let name_bytes = read_upto(&mut archive.file, name_len);
    if name_bytes.len() as u64 != name_len {
        return Err(ZipErr::BadZip);
    }
    let local_name = if local_flag & 0x800 != 0 {
        pyhelp::decode_utf8_py(&name_bytes).map_err(ZipErr::Msg)?
    } else {
        pyhelp::decode_cp437(&name_bytes)
    };
    if local_name != info.orig_filename {
        return Err(ZipErr::BadZip);
    }
    archive
        .file
        .seek(SeekFrom::Current(extra_len as i64))
        .map_err(|_| ZipErr::BadZip)?;
    let compressed = read_upto(&mut archive.file, info.compress_size);
    let out = match info.compress_type {
        0 => compressed[..(info.file_size as usize).min(compressed.len())].to_vec(),
        8 => {
            let (out, _, _) = super::ba2::inflate_raw(&compressed, info.file_size as usize)
                .map_err(ZipErr::Msg)?;
            out
        }
        _ => {
            return Err(ZipErr::Msg(
                "That compression method is not supported".into(),
            ));
        }
    };
    let mut crc = flate2::Crc::new();
    crc.update(&out);
    if crc.sum() != info.crc {
        return Err(ZipErr::BadZip); // "Bad CRC-32 for file ..."
    }
    Ok(out)
}

/// `_entries` validation; returns entry indices in central order.
fn validate_entries(entries: &[ZipInfo]) -> GtResult<()> {
    if entries.len() > MAX_ENTRIES {
        return Err(GtError::new("jumlah entri ZIP melewati batas"));
    }
    let mut seen = HashSet::new();
    let mut total: u64 = 0;
    for info in entries {
        let name = info.filename.replace('\\', "/");
        if name.is_empty()
            || name.starts_with('/')
            || name.contains(':')
            || name.split('/').any(|p| p == "..")
            || control_bad(&info.orig_filename).is_some()
            || info.orig_filename != info.filename
        {
            return Err(GtError::new(format!(
                "nama entri ZIP tidak aman: {}",
                pyhelp::py_repr(&info.orig_filename)
            )));
        }
        if !seen.insert(name.clone()) {
            return Err(GtError::new(format!("nama entri ZIP duplikat: {name}")));
        }
        total += info.file_size;
        if info.file_size > MAX_ENTRY_BYTES || total > MAX_TOTAL_BYTES {
            return Err(GtError::new("ukuran dekompresi ZIP melewati batas"));
        }
        if info.flag_bits & 1 != 0 || !matches!(info.compress_type, 0 | 8) {
            return Err(GtError::new(format!(
                "enkripsi atau kompresi ZIP tidak didukung: {name}"
            )));
        }
    }
    Ok(())
}

/// `_read`: entry bytes with the decompressed-size cap.
fn read_entry_capped(archive: &mut ZipArchive, info: &ZipInfo) -> Result<Vec<u8>, ZipErr> {
    let raw = read_zip_entry(archive, info)?;
    if raw.len() as u64 > MAX_ENTRY_BYTES {
        return Err(ZipErr::Msg(
            "ukuran dekompresi entri ZIP melewati batas".into(),
        ));
    }
    Ok(raw)
}

fn zip_err_wrapped(path: &Path, e: ZipErr) -> GtError {
    match e {
        ZipErr::BadZip => GtError::new(format!("{}: ZIP tidak valid", pyhelp::py_path_str(path))),
        ZipErr::Msg(m) => GtError::new(m),
    }
}

/// CPython writestr(ZipInfo, raw) bytes for one entry + central record.
fn writestr(info: &ZipInfo, raw: &[u8], header_offset: u64, out: &mut Vec<u8>) -> Vec<u8> {
    let (name_bytes, flag_bits) = if info.filename.is_ascii() {
        (info.filename.as_bytes().to_vec(), 0u16)
    } else {
        (info.filename.as_bytes().to_vec(), 0x800u16)
    };
    let compressed: Vec<u8> = if info.compress_type == 8 {
        use std::io::Write;
        let mut enc =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        let _ = enc.write_all(raw);
        enc.finish().unwrap_or_default()
    } else {
        raw.to_vec()
    };
    let mut crc = flate2::Crc::new();
    crc.update(raw);
    let crc = crc.sum();
    // Local header "<4s5H3L2H"
    out.extend_from_slice(b"PK\x03\x04");
    for v in [
        info.extract_version as u16,
        flag_bits,
        info.compress_type,
        info.dos_time,
        info.dos_date,
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in [crc, compressed.len() as u32, raw.len() as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(&(info.extra.len() as u16).to_le_bytes());
    out.extend_from_slice(&name_bytes);
    out.extend_from_slice(&info.extra);
    out.extend_from_slice(&compressed);
    // Central directory "<4s4B4H3L5H2L"
    let mut cd = Vec::new();
    cd.extend_from_slice(b"PK\x01\x02");
    cd.extend_from_slice(&[
        info.create_version,
        info.create_system,
        info.extract_version,
        0,
    ]);
    for v in [flag_bits, info.compress_type, info.dos_time, info.dos_date] {
        cd.extend_from_slice(&v.to_le_bytes());
    }
    for v in [crc, compressed.len() as u32, raw.len() as u32] {
        cd.extend_from_slice(&v.to_le_bytes());
    }
    for v in [
        name_bytes.len() as u16,
        info.extra.len() as u16,
        info.comment.len() as u16,
        0, // disk start
        info.internal_attr,
    ] {
        cd.extend_from_slice(&v.to_le_bytes());
    }
    cd.extend_from_slice(&info.external_attr.to_le_bytes());
    cd.extend_from_slice(&(header_offset as u32).to_le_bytes());
    cd.extend_from_slice(&name_bytes);
    cd.extend_from_slice(&info.extra);
    cd.extend_from_slice(&info.comment);
    cd
}

// ---------- adapter ----------

pub fn scan(root: &Path) -> GtResult<Vec<PathBuf>> {
    let mut found = Vec::new();
    // Python: (*root.rglob("*.pak"), *root.rglob("*.xml")) — case-sensitive.
    let candidates: Vec<PathBuf> = rglob_suffixes(root, &[".pak"])
        .into_iter()
        .chain(rglob_suffixes(root, &[".xml"]))
        .collect();
    for path in candidates {
        let parts = rel_parts(root, &path);
        let parents = &parts[..parts.len().saturating_sub(1)];
        if parents.iter().any(|p| SKIP_DIRS.contains(&p.as_str())) || !path.is_file() {
            continue;
        }
        if !is_relative_to(&resolve(&path), &resolve(root)) {
            return Err(GtError::new(format!(
                "path keluar dari root: {}",
                pyhelp::py_path_str(&path)
            )));
        }
        if !is_zipfile(&path) {
            let raw = read_xml(&path)?;
            if raw.windows(9).any(|w| w.eq_ignore_ascii_case(b"<!doctype")) {
                return Err(GtError::new(format!(
                    "{}: DOCTYPE ditolak (input tidak dipercaya)",
                    pyhelp::py_path_str(&path)
                )));
            }
            if table_re().is_match(&raw) {
                let mut seen = HashSet::new();
                for_each_row(&raw, &pyhelp::py_name(&path), &mut seen, &mut |_| Ok(()))?;
                found.push(path);
            } else if pyhelp::py_suffix(&path) == ".pak" {
                return Err(GtError::new(format!(
                    "{}: ZIP tidak valid",
                    pyhelp::py_path_str(&path)
                )));
            }
            continue;
        }
        let mut archive = open_zip(&path).map_err(|e| zip_err_wrapped(&path, e))?;
        // Central directory only for audio paks; don't decompress .ogg.
        if !archive
            .entries
            .iter()
            .any(|i| py_lower(&i.filename).ends_with(".xml"))
        {
            continue;
        }
        validate_entries(&archive.entries)?;
        let mut seen = HashSet::new();
        let mut has_table = false;
        let entries = archive.entries.clone();
        for info in &entries {
            if py_lower(&info.filename).ends_with(".xml") {
                let raw =
                    read_entry_capped(&mut archive, info).map_err(|e| zip_err_wrapped(&path, e))?;
                if raw.windows(9).any(|w| w.eq_ignore_ascii_case(b"<!doctype")) {
                    return Err(GtError::new(format!(
                        "{}: DOCTYPE ditolak (input tidak dipercaya)",
                        pyhelp::py_path_str(&path)
                    )));
                }
                if table_re().is_match(&raw) {
                    for_each_row(&raw, &info.filename, &mut seen, &mut |_| Ok(()))?;
                    has_table = true;
                }
            }
        }
        if has_table {
            found.push(path);
        }
    }
    pyhelp::sort_paths(&mut found);
    found.dedup();
    Ok(found)
}

fn texts(path: &Path, name: Option<&str>) -> GtResult<Vec<(String, String, String)>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if !is_zipfile(path) {
        let raw = read_xml(path)?;
        let name = name
            .map(|s| s.to_string())
            .unwrap_or_else(|| pyhelp::py_name(path));
        for_each_row(&raw, &name, &mut seen, &mut |row| {
            out.push((row.uid, row.source, row.target));
            Ok(())
        })?;
        return Ok(out);
    }
    let mut archive = open_zip(path).map_err(|e| zip_err_wrapped(path, e))?;
    validate_entries(&archive.entries)?;
    let entries = archive.entries.clone();
    for info in &entries {
        if py_lower(&info.filename).ends_with(".xml") {
            let raw =
                read_entry_capped(&mut archive, info).map_err(|e| zip_err_wrapped(path, e))?;
            for_each_row(&raw, &info.filename, &mut seen, &mut |row| {
                out.push((row.uid, row.source, row.target));
                Ok(())
            })?;
        }
    }
    Ok(out)
}

pub fn extract(path: &Path) -> GtResult<Vec<Unit>> {
    Ok(texts(path, None)?
        .into_iter()
        .map(|(uid, source, _)| {
            let mut unit = Unit::new(uid, source);
            unit.kind = ADAPTER_ID.into();
            unit
        })
        .collect())
}

pub fn read_targets(path: &Path) -> GtResult<StrMap> {
    Ok(texts(path, None)?
        .into_iter()
        .map(|(uid, _, target)| (uid, target))
        .collect())
}

pub fn apply(source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
    let is_zip = is_zipfile(source);
    let expected = std::cell::RefCell::new(StrMap::new());
    let seen = std::cell::RefCell::new(HashSet::new());
    let source_disp = pyhelp::py_path_str(source);
    let out_disp = pyhelp::py_path_str(out);

    let replace_targets = |raw: &[u8], name: &str| -> GtResult<Vec<u8>> {
        let mut parts: Vec<u8> = Vec::new();
        let mut last = 0usize;
        let mut changed = false;
        for_each_row(raw, name, &mut seen.borrow_mut(), &mut |row| {
            let Some(text) = translations.get(&row.uid) else {
                return Ok(());
            };
            if text.is_empty() {
                return Ok(());
            }
            if control_bad(text).is_some() || text.chars().any(|c| !valid_char(c as u32)) {
                return Err(GtError::new(format!(
                    "{source_disp}: uid {}: karakter kontrol atau karakter XML tidak valid ditolak",
                    row.uid
                )));
            }
            parts.extend_from_slice(&raw[last..row.target_start]);
            parts.extend_from_slice(&escape(text));
            last = row.target_end;
            changed = true;
            expected.borrow_mut().insert(row.uid, text.clone());
            Ok(())
        })?;
        if changed {
            parts.extend_from_slice(&raw[last..]);
            Ok(parts)
        } else {
            Ok(raw.to_vec())
        }
    };

    atomic_replace(
        out,
        true,
        |tmp| {
            pyhelp::chmod_0600(tmp)?;
            if is_zip {
                let mut archive = open_zip(source).map_err(|e| zip_err_wrapped(source, e))?;
                validate_entries(&archive.entries)?;
                let entries = archive.entries.clone();
                let comment = archive.comment.clone();
                let mut zip_bytes: Vec<u8> = Vec::new();
                let mut central: Vec<u8> = Vec::new();
                let mut total: u64 = 0;
                for info in &entries {
                    let mut raw = read_entry_capped(&mut archive, info)
                        .map_err(|e| zip_err_wrapped(source, e))?;
                    if py_lower(&info.filename).ends_with(".xml") {
                        raw = replace_targets(&raw, &info.filename)?;
                    }
                    total += raw.len() as u64;
                    if raw.len() as u64 > MAX_ENTRY_BYTES || total > MAX_TOTAL_BYTES {
                        return Err(GtError::new("ukuran keluaran ZIP melewati batas"));
                    }
                    let offset = zip_bytes.len() as u64;
                    let cd = writestr(info, &raw, offset, &mut zip_bytes);
                    central.extend_from_slice(&cd);
                }
                let cd_offset = zip_bytes.len() as u64;
                zip_bytes.extend_from_slice(&central);
                zip_bytes.extend_from_slice(b"PK\x05\x06");
                for v in [0u16, 0, entries.len() as u16, entries.len() as u16] {
                    zip_bytes.extend_from_slice(&v.to_le_bytes());
                }
                zip_bytes.extend_from_slice(&(central.len() as u32).to_le_bytes());
                zip_bytes.extend_from_slice(&(cd_offset as u32).to_le_bytes());
                zip_bytes.extend_from_slice(&(comment.len() as u16).to_le_bytes());
                zip_bytes.extend_from_slice(&comment);
                write_bytes_fsync(tmp, &zip_bytes)
            } else {
                let raw = replace_targets(&read_xml(source)?, &pyhelp::py_name(source))?;
                if raw.len() as u64 > MAX_ENTRY_BYTES {
                    return Err(GtError::new("ukuran keluaran XML melewati batas"));
                }
                write_bytes_fsync(tmp, &raw)
            }
        },
        |tmp| {
            let got: StrMap = if is_zip {
                read_targets(tmp)?
            } else {
                texts(tmp, Some(&pyhelp::py_name(source)))?
                    .into_iter()
                    .map(|(uid, _, target)| (uid, target))
                    .collect()
            };
            for (uid, text) in expected.borrow().iter() {
                if got.get(uid) != Some(text) {
                    return Err(GtError::new(format!(
                        "{out_disp}: verifikasi gagal untuk uid {uid}"
                    )));
                }
            }
            Ok(())
        },
    )?;
    Ok(expected.borrow().len())
}

pub struct KcdXmlAdapter;

impl Adapter for KcdXmlAdapter {
    fn id(&self) -> &str {
        ADAPTER_ID
    }
    fn scan(&self, root: &Path) -> GtResult<Vec<PathBuf>> {
        scan(root)
    }
    fn extract(&self, path: &Path) -> GtResult<Vec<Unit>> {
        extract(path)
    }
    fn apply(&self, source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
        apply(source, translations, out)
    }
    fn read_targets(&self, path: &Path) -> Option<GtResult<StrMap>> {
        Some(read_targets(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &[u8] = b"<Table>\n<Row><Cell>shared</Cell><Cell>Salt &amp; bread</Cell><Cell>Salt &amp; bread</Cell></Row>\n<Row><Cell>empty</Cell><Cell></Cell><Cell></Cell></Row>\n<Row><Cell>greeting</Cell><Cell>Hello %s</Cell><Cell>Hello %s</Cell></Row>\n</Table>\n";

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kcd-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn loose_xml_roundtrip() {
        let dir = temp_dir();
        let path = dir.join("text.xml");
        std::fs::write(&path, XML).unwrap();
        let units = extract(&path).unwrap();
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].uid, "text.xml::shared");
        assert_eq!(units[0].source, "Salt & bread");
        let targets = read_targets(&path).unwrap();
        assert_eq!(targets["text.xml::greeting"], "Hello %s");
        let out = dir.join("out.xml");
        let mut tr = StrMap::new();
        tr.insert("text.xml::shared".into(), "Garam & roti <enak>".into());
        assert_eq!(apply(&path, &tr, &out).unwrap(), 1);
        let bytes = std::fs::read(&out).unwrap();
        let needle = b"Garam &amp; roti &lt;enak&gt;";
        assert!(bytes.windows(needle.len()).any(|w| w == needle));
        assert_eq!(
            read_targets(&out).unwrap()["out.xml::shared"],
            "Garam & roti <enak>"
        );
    }

    #[test]
    fn fixture_pak_extract_and_apply() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/kcd/sample_xml.pak");
        if !fixture.exists() {
            return;
        }
        let units = extract(&fixture).unwrap();
        assert!(!units.is_empty());
        assert!(units.iter().all(|u| u.kind == "kcd_xml"));
        let dir = temp_dir();
        let out = dir.join("out.pak");
        // No translations: rewrite must keep entries readable and ordered.
        assert_eq!(apply(&fixture, &StrMap::new(), &out).unwrap(), 0);
        assert_eq!(extract(&out).unwrap(), units);
        let mut tr = StrMap::new();
        tr.insert(units[0].uid.clone(), "Terjemahan".into());
        assert_eq!(apply(&fixture, &tr, &out).unwrap(), 1);
        assert_eq!(read_targets(&out).unwrap()[&units[0].uid], "Terjemahan");
    }

    #[test]
    fn invalid_inputs() {
        let dir = temp_dir();
        let doctype = dir.join("d.xml");
        std::fs::write(&doctype, b"<!DOCTYPE x><Table></Table>").unwrap();
        assert!(extract(&doctype).unwrap_err().0.contains("DOCTYPE ditolak"));
        let bad = dir.join("b.xml");
        std::fs::write(&bad, b"<Table><Row><Cell>k</Cell></Row></Table>").unwrap();
        assert!(
            extract(&bad)
                .unwrap_err()
                .0
                .contains("format baris XML tidak dikenali")
        );
        let entity = dir.join("e.xml");
        std::fs::write(
            &entity,
            b"<Table><Row><Cell>k</Cell><Cell>a &bogus; b</Cell><Cell>x</Cell></Row></Table>",
        )
        .unwrap();
        assert!(
            extract(&entity)
                .unwrap_err()
                .0
                .contains("escape XML tidak valid")
        );
    }

    #[test]
    fn unescape_escape() {
        assert_eq!(
            unescape(b"a &amp; &#65; &#x42; &lt;x&gt;").unwrap(),
            "a & A B <x>"
        );
        assert_eq!(unescape(b"&#0;").unwrap_err(), "karakter XML tidak valid");
        assert_eq!(unescape(b"a]]>b").unwrap_err(), "escape XML tidak valid");
        assert_eq!(escape("a&<>'\"\r"), b"a&amp;&lt;&gt;&apos;&quot;&#13;");
    }
}
