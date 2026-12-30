//! Port of gt/project.py: extract/apply core. Failures are GtError with the
//! exact Python ValueError/OSError message (ADR-004).
//!
//! Cross-group APIs as landed by the concurrent groups (reconciled
//! 2026-12-30): adapters_base::{get_adapter, Adapter (apply -> usize,
//! read_targets -> Option<..>)}, po::{write_po, read_translations,
//! read_sidecar, write_sidecar, sidecar_path, check_path_aliases,
//! project_control_paths -> IndexMap, export_relative_value, bad_rel_str,
//! py_json_loads, py_repr_*, py_str_value}, polib::pofile(&Path),
//! polock::{po_lock(&Path, timeout_secs), po_fingerprint},
//! validate::validate_unit.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::adapters_base::{Adapter, get_adapter};
use super::po::{
    bad_rel_str, check_path_aliases, export_relative_value, project_control_paths, read_sidecar,
    read_translations, sidecar_path, write_po, write_sidecar,
};
use super::polib;
use super::polock::{po_fingerprint, po_lock};
use super::pycompat::{io_err, py_float, py_os_error, py_strip, read_bytes, resolve, sha256_hex};
use super::triage::py_is_printable;
use super::types::{GtError, GtResult, StrMap, Unit, Violation};
use super::validate::validate_unit;

// Staging dan backup apply hidup di sini, di dalam tujuan supaya tidak pernah
// menulis di luar root. Nama ini ada di SKIP_DIRS semua adapter, jadi sisa
// setelah mati paksa tidak ikut terscan.
pub const TMP_DIR_NAME: &str = ".gtrans-tmp";

#[derive(Debug, Clone, PartialEq)]
pub struct ExtractResult {
    pub files: usize,
    pub units: usize,
    pub po_path: String,
    pub sidecar_path: String,
    pub warnings: Vec<String>,
}

impl ExtractResult {
    /// Pydantic model_dump() field order.
    pub fn to_dict(&self) -> Value {
        json_obj(vec![
            ("files", Value::from(self.files)),
            ("units", Value::from(self.units)),
            ("po_path", Value::from(self.po_path.clone())),
            ("sidecar_path", Value::from(self.sidecar_path.clone())),
            (
                "warnings",
                Value::Array(self.warnings.iter().cloned().map(Value::from).collect()),
            ),
        ])
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApplyResult {
    pub files_written: usize,
    pub units_written: i64,
    pub unused: i64,
    pub destination: String,
    pub backup_path: Option<String>,
    pub warnings: Vec<Violation>,
}

impl ApplyResult {
    /// Pydantic model_dump() field order; warnings as Violation dicts.
    pub fn to_dict(&self) -> Value {
        json_obj(vec![
            ("files_written", Value::from(self.files_written)),
            ("units_written", Value::from(self.units_written)),
            ("unused", Value::from(self.unused)),
            ("destination", Value::from(self.destination.clone())),
            (
                "backup_path",
                self.backup_path.clone().map_or(Value::Null, Value::from),
            ),
            (
                "warnings",
                Value::Array(
                    self.warnings
                        .iter()
                        .map(|v| {
                            json_obj(vec![
                                ("uid", Value::from(v.uid.clone())),
                                ("code", Value::from(v.code.clone())),
                                ("detail", Value::from(v.detail.clone())),
                                ("severity", Value::from(v.severity.clone())),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }
}

// ---------------------------------------------------------------------------
// Shared Python-semantics helpers for group D modules (stage/scan/apply_edits
// reuse these instead of re-implementing repr/json-error/path quirks).
// ---------------------------------------------------------------------------

/// po::_bad_rel for a plain string value.
pub(crate) fn bad_rel_value(value: &str) -> bool {
    bad_rel_str(value)
}

pub(crate) fn json_obj(pairs: Vec<(&str, Value)>) -> Value {
    let mut map = Map::new();
    for (k, v) in pairs {
        map.insert(k.to_string(), v);
    }
    Value::Object(map)
}

pub(crate) fn casefold(s: &str) -> String {
    // lang::casefold is the full CPython casefold port; reuse it.
    super::lang::casefold(s)
}

pub(crate) fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map_or(false, |f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub(crate) fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) => {
            if n.is_f64() {
                "float"
            } else {
                "int"
            }
        }
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// Python repr(str).
pub(crate) fn py_repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if py_is_printable(c) => out.push(c),
            c => {
                let cp = c as u32;
                if cp < 0x100 {
                    out.push_str(&format!("\\x{cp:02x}"));
                } else if cp < 0x10000 {
                    out.push_str(&format!("\\u{cp:04x}"));
                } else {
                    out.push_str(&format!("\\U{cp:08x}"));
                }
            }
        }
    }
    out.push(quote);
    out
}

/// Python repr() of a JSON-shaped value (dict/list/str/num/bool/None).
pub(crate) fn py_repr_value(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => {
            if n.is_f64() {
                py_float_repr(n.as_f64().unwrap())
            } else {
                n.to_string()
            }
        }
        Value::String(s) => py_repr_str(s),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(py_repr_value).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) => {
            let inner: Vec<String> = map
                .iter()
                .map(|(k, val)| format!("{}: {}", py_repr_str(k), py_repr_value(val)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        "nan".into()
    } else if f.is_infinite() {
        if f > 0.0 { "inf" } else { "-inf" }.into()
    } else {
        py_float(f)
    }
}

/// Python str() of a JSON-shaped value.
pub(crate) fn py_str_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) if n.is_f64() => py_float_repr(n.as_f64().unwrap()),
        _ => py_repr_value(v),
    }
}

/// dict.get(key): AttributeError text when the value is not a dict.
pub(crate) fn obj_get<'a>(v: &'a Value, key: &str) -> GtResult<Option<&'a Value>> {
    match v {
        Value::Object(map) => Ok(map.get(key)),
        _ => Err(GtError::new(format!(
            "'{}' object has no attribute 'get'",
            py_type_name(v)
        ))),
    }
}

/// dict[key]: KeyError repr / TypeError text as Python raises them.
pub(crate) fn obj_index<'a>(v: &'a Value, key: &str) -> GtResult<&'a Value> {
    match v {
        Value::Object(map) => map.get(key).ok_or_else(|| GtError::new(py_repr_str(key))),
        Value::Array(_) => Err(GtError::new(
            "list indices must be integers or slices, not str",
        )),
        Value::String(_) => Err(GtError::new("string indices must be integers")),
        _ => Err(GtError::new(format!(
            "'{}' object is not subscriptable",
            py_type_name(v)
        ))),
    }
}

pub(crate) fn py_len(v: &Value) -> GtResult<usize> {
    match v {
        Value::String(s) => Ok(s.chars().count()),
        Value::Array(a) => Ok(a.len()),
        Value::Object(o) => Ok(o.len()),
        _ => Err(GtError::new(format!(
            "object of type '{}' has no len()",
            py_type_name(v)
        ))),
    }
}

/// Path(value) for a JSON value: str only.
pub(crate) fn path_from_value(v: &Value) -> GtResult<PathBuf> {
    match v {
        Value::String(s) => Ok(PathBuf::from(s)),
        _ => Err(GtError::new(format!(
            "expected str, bytes or os.PathLike object, not {}",
            py_type_name(v)
        ))),
    }
}

pub(crate) fn str_from_value(v: &Value) -> GtResult<&str> {
    match v {
        Value::String(s) => Ok(s),
        _ => Err(GtError::new(format!(
            "expected str, bytes or os.PathLike object, not {}",
            py_type_name(v)
        ))),
    }
}

/// json.loads with Python JSONDecodeError message text. Known gaps:
/// NaN/Infinity literals (Python accepts, serde_json rejects) and
/// integers beyond i64/u64 (Python keeps them exact).
pub(crate) fn parse_json_py(text: &str) -> GtResult<Value> {
    serde_json::from_str(text).map_err(|e| {
        let (line, col) = (e.line().max(1), e.column().max(1));
        // char position of (line, col) in the text; serde column is 1-based.
        let mut pos = 0usize;
        let mut cur_line = 1usize;
        for ch in text.chars() {
            if cur_line == line {
                break;
            }
            pos += 1;
            if ch == '\n' {
                cur_line += 1;
            }
        }
        let raw = e.to_string();
        // serde reports EOF at the last char; Python at one past it.
        let (line, col, pos) = if raw.starts_with("EOF") {
            let pos = text.chars().count();
            let line = text.matches('\n').count() + 1;
            let col = pos
                - text
                    .rfind('\n')
                    .map(|i| text[..=i].chars().count())
                    .unwrap_or(0)
                + 1;
            (line, col, pos)
        } else {
            (line, col, pos + col - 1)
        };
        let msg = if raw.starts_with("expected value")
            || raw.starts_with("trailing comma")
            || raw.starts_with("EOF while parsing a value")
        {
            "Expecting value"
        } else if raw.starts_with("key must be a string")
            || raw.starts_with("EOF while parsing an object")
        {
            "Expecting property name enclosed in double quotes"
        } else if raw.starts_with("expected `:`") {
            "Expecting ':' delimiter"
        } else if raw.starts_with("expected `,`") || raw.starts_with("EOF while parsing a list") {
            "Expecting ',' delimiter"
        } else if raw.starts_with("trailing characters") {
            "Extra data"
        } else if raw.starts_with("EOF while parsing a string") {
            "Unterminated string starting at"
        } else if raw.starts_with("control character") {
            "Invalid control character at"
        } else if raw.starts_with("invalid escape") {
            "Invalid \\escape"
        } else if raw.starts_with("invalid unicode code point") {
            "Invalid \\uXXXX escape"
        } else {
            // Fall back to serde's wording without its position suffix.
            let cut = raw.rfind(" at line ").unwrap_or(raw.len());
            return GtError::new(format!(
                "{}: line {line} column {col} (char {pos})",
                &raw[..cut]
            ));
        };
        GtError::new(format!("{msg}: line {line} column {col} (char {pos})"))
    })
}

/// Path.read_text(encoding="ascii") error text.
pub(crate) fn read_text_ascii(path: &Path) -> GtResult<String> {
    let bytes = read_bytes(path)?;
    if let Some(start) = bytes.iter().position(|b| *b >= 128) {
        let mut end = start;
        while end + 1 < bytes.len() && bytes[end + 1] >= 128 {
            end += 1;
        }
        if end == start {
            return Err(GtError::new(format!(
                "'ascii' codec can't decode byte 0x{:02x} in position {start}: ordinal not in range(128)",
                bytes[start]
            )));
        }
        return Err(GtError::new(format!(
            "'ascii' codec can't decode bytes in position {start}-{end}: ordinal not in range(128)"
        )));
    }
    Ok(String::from_utf8(bytes).unwrap())
}

/// Python round(x, 6) (half-even via fixed formatting).
pub(crate) fn round6(x: f64) -> f64 {
    format!("{x:.6}").parse().unwrap_or(x)
}

/// PurePath(name).suffix.lower()
pub(crate) fn suffix_lower(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match base.rfind('.') {
        Some(i) if i > 0 && i + 1 < base.len() => base[i..].to_lowercase(),
        _ => String::new(),
    }
}

pub(crate) fn lexists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

pub(crate) fn is_file(path: &Path) -> bool {
    path.metadata().map(|m| m.is_file()).unwrap_or(false)
}

pub(crate) fn is_dir(path: &Path) -> bool {
    path.metadata().map(|m| m.is_dir()).unwrap_or(false)
}

pub(crate) fn samefile(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (a.metadata(), b.metadata()) {
            (Ok(ma), Ok(mb)) => ma.dev() == mb.dev() && ma.ino() == mb.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        resolve(a) == resolve(b)
    }
}

pub(crate) fn mode_of(path: &Path) -> GtResult<u32> {
    let meta = path.metadata().map_err(|e| io_err(e, path))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(meta.permissions().mode())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        Ok(0o666)
    }
}

pub(crate) fn chmod_mode(path: &Path, mode: u32) -> GtResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| io_err(e, path))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// shutil.copy2 minus timestamps (no filetime dep in the scaffold; bytes
/// and mode match, mtime/atime of backups may differ — reported as a gap).
pub(crate) fn copy2(src: &Path, dst: &Path) -> GtResult<()> {
    std::fs::copy(src, dst).map_err(|e| io_err(e, src))?;
    chmod_mode(dst, mode_of(src)? & 0o7777)
}

pub(crate) fn mkdir_parents(path: &Path) -> GtResult<()> {
    std::fs::create_dir_all(path).map_err(|e| io_err(e, path))
}

pub(crate) fn parent_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

fn random_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut state = nanos
        ^ ((std::process::id() as u64) << 32)
        ^ COUNTER.fetch_add(0x9e3779b97f4a7c15, Ordering::Relaxed);
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
    let mut out = String::with_capacity(8);
    for _ in 0..8 {
        // xorshift64*
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let v = state.wrapping_mul(0x2545f4914f6cdd1d);
        out.push(CHARS[(v >> 59) as usize % CHARS.len()] as char);
    }
    out
}

/// tempfile.mkdtemp(prefix=..., dir=...)
pub(crate) fn mkdtemp(dir: &Path, prefix: &str) -> GtResult<PathBuf> {
    for _ in 0..100 {
        let path = dir.join(format!("{prefix}{}", random_suffix()));
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_err(e, &path)),
        }
    }
    Err(GtError::new("No usable temporary directory name found"))
}

/// tempfile.mkstemp(prefix=..., suffix=..., dir=...) with the handle closed.
pub(crate) fn mkstemp_file(dir: &Path, prefix: &str, suffix: &str) -> GtResult<PathBuf> {
    for _ in 0..100 {
        let path = dir.join(format!("{prefix}{}{suffix}", random_suffix()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_err(e, &path)),
        }
    }
    Err(GtError::new("No usable temporary file name found"))
}

/// OSError text for two-path operations (os.link / os.replace).
pub(crate) fn two_path_os_error(e: &std::io::Error, src: &Path, dst: &Path) -> GtError {
    GtError::new(format!(
        "{}: '{}' -> '{}'",
        py_os_error(e, None),
        src.display(),
        dst.display()
    ))
}

pub(crate) fn remove_tree_ignore(path: &Path) {
    let _ = std::fs::remove_dir_all(path);
}

// ---------------------------------------------------------------------------
// gt/project.py
// ---------------------------------------------------------------------------

pub fn sha256_file(path: &Path) -> GtResult<String> {
    Ok(sha256_hex(&read_bytes(path)?))
}

pub fn safe_join(root: &Path, rel: &str) -> GtResult<PathBuf> {
    let base = resolve(root);
    let path = resolve(&base.join(rel));
    if !path.starts_with(&base) {
        return Err(GtError::new(format!("path keluar dari root: {rel}")));
    }
    Ok(path)
}

/// Sumber baca-saja; symlink file terakhir boleh menunjuk ke luar root.
pub fn safe_read_source(root: &Path, rel: &str) -> GtResult<PathBuf> {
    let base = resolve(root);
    let path = base.join(rel);
    let parent = resolve(&parent_dir(&path));
    if !parent.starts_with(&base) {
        return Err(GtError::new(format!("path keluar dari root: {rel}")));
    }
    if !path
        .symlink_metadata()
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return safe_join(root, rel);
    }
    let target = std::fs::canonicalize(&path).map_err(|e| {
        if e.raw_os_error() == Some(40) {
            // Path.resolve(strict=True) raises RuntimeError on symlink loops.
            GtError::new(format!("Symlink loop from '{}'", path.display()))
        } else {
            io_err(e, &path)
        }
    })?;
    if !is_file(&target) {
        return Err(GtError::new(format!(
            "target tautan bukan file biasa: {rel}"
        )));
    }
    Ok(target)
}

fn export_lock_root(source: &Path) -> GtResult<PathBuf> {
    // Python: start = gt/ (or the frozen exe dir); walk up to the repo root
    // (pyproject.toml + gt/) or the packaged layout (gtrans-engine/-gui).
    // Rust: start at the executable dir; the same markers are found when the
    // binary lives under the repo, otherwise start itself is the root.
    let start = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let mut root = start.clone();
    for parent in start.ancestors() {
        if (parent.join("pyproject.toml").is_file() && parent.join("gt").is_dir())
            || (parent.join("gtrans-engine").is_dir() && parent.join("gtrans-gui").is_dir())
        {
            root = parent.to_path_buf();
            break;
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(override_dir) = std::env::var("GTRANS_DATA_DIR") {
        if !override_dir.is_empty() {
            candidates.push(PathBuf::from(override_dir));
        }
    }
    candidates.push(root);
    candidates.push(std::env::temp_dir());
    let last = candidates.len() - 1;
    for (index, candidate) in candidates.iter().enumerate() {
        let lock_root = resolve(&candidate.join("gt-export-locks"));
        if resolve(candidate).starts_with(source) || lock_root.starts_with(source) {
            if index == last {
                return Err(GtError::new(
                    "folder data lock tidak boleh berada di dalam sumber",
                ));
            }
            continue;
        }
        let probe = (|| -> GtResult<()> {
            mkdir_parents(&lock_root)?;
            // Uji tulis nyata; atribut izin Windows tidak cukup.
            let probe_path = mkstemp_file(&lock_root, "tmp", "")?;
            let result = (|| -> GtResult<()> {
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .open(&probe_path)
                    .map_err(|e| io_err(e, &probe_path))?;
                file.write_all(b"0").map_err(|e| io_err(e, &probe_path))?;
                file.flush().map_err(|e| io_err(e, &probe_path))
            })();
            let _ = std::fs::remove_file(&probe_path);
            result
        })();
        match probe {
            Ok(()) => return Ok(lock_root),
            Err(e) => {
                if index == last {
                    return Err(e);
                }
            }
        }
    }
    Err(GtError::new(
        "folder data lock tidak tersedia di luar sumber",
    ))
}

pub fn extract_project(
    root: &Path,
    out: &Path,
    locale: &str,
    adapter_id: &str,
) -> GtResult<ExtractResult> {
    extract_project_importing(root, out, locale, adapter_id, false)
}

pub(crate) fn extract_project_importing(
    root: &Path,
    out: &Path,
    locale: &str,
    adapter_id: &str,
    importing: bool,
) -> GtResult<ExtractResult> {
    mkdir_parents(&parent_dir(out))?;
    let _lock = po_lock(out, 10.0)?;
    if lexists(out) || lexists(&sidecar_path(out)) {
        return Err(GtError::new(
            "PO atau sidecar sudah ada; lanjutkan proyek atau pilih output baru",
        ));
    }
    extract_locked(&resolve(root), out, locale, adapter_id, importing)
}

fn same_adapter(staged_id: Option<&Value>, adapter_id: &str) -> bool {
    let Some(Value::String(staged_id)) = staged_id else {
        return false;
    };
    if staged_id == adapter_id {
        return true;
    }
    match (get_adapter(staged_id), get_adapter(adapter_id)) {
        (Ok(a), Ok(b)) => a.id() == b.id(),
        _ => false,
    }
}

/// File yang dipilih user untuk adapter ini; None kalau root bukan folder stage.
fn staged_files(
    root: &Path,
    adapter_id: &str,
    importing: bool,
) -> GtResult<Option<(Vec<PathBuf>, Vec<String>)>> {
    let manifest = root.join("stage.meta.json");
    if !is_file(&manifest) {
        return Ok(None);
    }
    let data = parse_json_py(&read_text_ascii(&manifest)?)?;
    if let Some(workspace) = obj_get(&data, "import_workspace")? {
        if py_truthy(workspace) && !importing {
            let marker = path_from_value(workspace)?.join("import.json");
            let ready = is_file(&marker) && {
                let marker_data = parse_json_py(&read_text_ascii(&marker)?)?;
                obj_get(&marker_data, "state")?
                    .map(|s| s == &Value::String("ready".into()))
                    .unwrap_or(false)
            };
            if !ready {
                return Err(GtError::new("import belum ready; extract ditolak"));
            }
        }
    }
    if !obj_get(&data, "complete")?.map(py_truthy).unwrap_or(false) {
        return Err(GtError::new(
            "stage belum lengkap; ulangi stage sebelum extract",
        ));
    }
    let mut warnings = Vec::new();
    if let Some(errors) = obj_get(&data, "errors")? {
        if py_truthy(errors) {
            warnings.push(format!(
                "{} file tidak ikut stage; daftar lengkap: {}",
                py_len(errors)?,
                manifest.display()
            ));
        }
    }
    // Laporan scan memakai id pendek dari sniff ("po", "json", "csv") sedangkan
    // pemanggil bisa memakai id kanonik ("po_native"); registry yang memutuskan
    // keduanya adapter yang sama, bukan perbandingan string.
    let files_value = obj_index(&data, "files")?.clone();
    let items: Vec<Value> = match &files_value {
        Value::Array(items) => items.clone(),
        Value::Object(map) => map.keys().cloned().map(Value::String).collect(),
        Value::String(s) => s.chars().map(|c| Value::String(c.to_string())).collect(),
        _ => {
            return Err(GtError::new(format!(
                "'{}' object is not iterable",
                py_type_name(&files_value)
            )));
        }
    };
    let mut files = Vec::new();
    for item in &items {
        if same_adapter(obj_get(item, "adapter_id")?, adapter_id) {
            let staged_path = obj_index(item, "staged_path")?;
            files.push(safe_join(root, str_from_value(staged_path)?)?);
        }
    }
    Ok(Some((files, warnings)))
}

fn extract_locked(
    root: &Path,
    out: &Path,
    locale: &str,
    adapter_id: &str,
    importing: bool,
) -> GtResult<ExtractResult> {
    let adapter = get_adapter(adapter_id)?;
    // Folder stage sudah memuat pilihan user; memindai ulang mengabaikan pilihan itu
    // dan bisa membuat dua adapter mengambil file yang sama.
    let staged = staged_files(root, adapter_id, importing)?;
    let (files, warnings) = match &staged {
        Some((files, warnings)) => (files.clone(), warnings.clone()),
        None => (adapter.scan(root)?, Vec::new()),
    };
    let stage_data = if staged.is_some() {
        parse_json_py(&read_text_ascii(&root.join("stage.meta.json"))?)?
    } else {
        Value::Object(Map::new())
    };
    let mut stage_items: indexmap::IndexMap<String, Value> = indexmap::IndexMap::new();
    if let Some(Value::Array(items)) = stage_data.get("files") {
        for item in items {
            if let Some(Value::String(staged_path)) = item.get("staged_path") {
                stage_items.insert(staged_path.clone(), item.clone());
            }
        }
    }
    if files.is_empty() {
        return Err(GtError::new(format!(
            "tidak ada file yang cocok di {}",
            root.display()
        )));
    }

    let mut units: Vec<Unit> = Vec::new();
    let mut manifest: Vec<Value> = Vec::new();
    let mut seen: HashMap<String, PathBuf> = HashMap::new();
    for path in &files {
        let rel = match path.strip_prefix(root) {
            Ok(rel) if resolve(path).starts_with(root) => rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/"),
            _ => {
                return Err(GtError::new(format!(
                    "path keluar dari root: {}",
                    path.display()
                )));
            }
        };
        if bad_rel_str(&rel) || !is_file(path) {
            return Err(GtError::new(format!(
                "path sumber tidak valid: {}",
                path.display()
            )));
        }
        let digest = sha256_file(path)?;
        let file_units = adapter.extract(path)?;
        if sha256_file(path)? != digest {
            return Err(GtError::new(format!(
                "file sumber berubah selama extract: {}",
                path.display()
            )));
        }
        let n_units = file_units.len();
        for mut unit in file_units {
            if py_strip(&unit.uid).is_empty()
                || unit.uid.chars().any(|c| (c as u32) < 32 || c as u32 == 127)
            {
                return Err(GtError::new(format!(
                    "uid tidak valid: {}",
                    py_repr_str(&unit.uid)
                )));
            }
            unit.uid = format!("{rel}::{}", unit.uid);
            if unit.uid.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
                return Err(GtError::new(format!(
                    "uid tidak valid: {}",
                    py_repr_str(&unit.uid)
                )));
            }
            if let Some(previous) = seen.get(&unit.uid) {
                return Err(GtError::new(format!(
                    "uid duplikat: {} ({} dan {})",
                    unit.uid,
                    previous.display(),
                    path.display()
                )));
            }
            seen.insert(unit.uid.clone(), path.clone());
            units.push(unit);
        }
        let mut entry = Map::new();
        entry.insert("path".into(), Value::from(rel.clone()));
        entry.insert("sha256".into(), Value::from(digest));
        entry.insert("units".into(), Value::from(n_units));
        if let Some(item) = stage_items.get(&rel) {
            let export_value = match obj_get(item, "export_path")? {
                Some(v) if py_truthy(v) => v.clone(),
                _ => {
                    let container = obj_get(item, "container")?;
                    if container.map(py_truthy).unwrap_or(false) {
                        Value::from(format!(
                            "archives/{}/{}",
                            py_str_value(container.unwrap()),
                            py_str_value(obj_index(item, "rel_path")?)
                        ))
                    } else {
                        obj_index(item, "rel_path")?.clone()
                    }
                }
            };
            entry.insert(
                "export_path".into(),
                Value::from(export_relative_value(Some(&export_value))?),
            );
            let origin = match obj_get(item, "origin")? {
                Some(v) => v.clone(),
                None => json_obj(vec![
                    ("relative_path", obj_index(item, "rel_path")?.clone()),
                    (
                        "container",
                        obj_get(item, "container")?.cloned().unwrap_or(Value::Null),
                    ),
                ]),
            };
            entry.insert("origin".into(), origin);
        }
        manifest.push(Value::Object(entry));
    }

    let staging = mkdtemp(&parent_dir(out), ".gtextract-")?;
    let result = (|| -> GtResult<()> {
        let out_name = out
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        let staged_po = staging.join(&out_name);
        write_po(&units, &staged_po, locale)?;
        let mut origin = Map::new();
        if py_truthy(&stage_data) {
            origin.insert(
                "original_source_root".into(),
                obj_index(&stage_data, "root")?.clone(),
            );
            let repack = obj_get(&stage_data, "archive_export_requires_repack")?
                .map(py_truthy)
                .unwrap_or(false)
                || stage_items
                    .values()
                    .any(|item| item.get("container").map(py_truthy).unwrap_or(false));
            origin.insert("archive_export_requires_repack".into(), Value::from(repack));
            if let Some(workspace) = obj_get(&stage_data, "import_workspace")? {
                if py_truthy(workspace) {
                    origin.insert("import_workspace".into(), workspace.clone());
                }
            }
            if let Some(protected) = obj_get(&stage_data, "protected_source_files")? {
                if py_truthy(protected) {
                    origin.insert("protected_source_files".into(), protected.clone());
                }
            }
        }
        let origin_value = Value::Object(origin);
        write_sidecar(
            &staged_po,
            adapter.id(),
            locale,
            root,
            &manifest,
            Some("path"),
            if py_truthy(&origin_value) {
                Some(&origin_value)
            } else {
                None
            },
        )?;
        std::fs::hard_link(&staged_po, out).map_err(|e| two_path_os_error(&e, &staged_po, out))?;
        if let Err(e) = std::fs::hard_link(sidecar_path(&staged_po), sidecar_path(out)) {
            let _ = std::fs::remove_file(out);
            return Err(two_path_os_error(
                &e,
                &sidecar_path(&staged_po),
                &sidecar_path(out),
            ));
        }
        Ok(())
    })();
    remove_tree_ignore(&staging);
    result?;
    Ok(ExtractResult {
        files: files.len(),
        units: units.len(),
        po_path: out.display().to_string(),
        sidecar_path: sidecar_path(out).display().to_string(),
        warnings,
    })
}

pub fn apply_project(
    po: &Path,
    out: Option<&Path>,
    source: Option<&Path>,
    in_place: bool,
    force: bool,
    include_fuzzy: bool,
    strict_identical: bool,
) -> GtResult<ApplyResult> {
    if in_place && out.is_some() {
        return Err(GtError::new(
            "--in-place dan --out tidak bisa dipakai bersamaan",
        ));
    }

    let sidecar = read_sidecar(po)?;
    let translations = read_translations(po, include_fuzzy)?;
    let locale = polib::pofile(po)?
        .metadata
        .get("Language")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "id".into());
    if translations.is_empty() {
        return Err(GtError::new("PO belum punya msgstr terisi"));
    }
    let adapter_id = sidecar.get("adapter").and_then(Value::as_str).unwrap_or("");
    let adapter = get_adapter(adapter_id)?;
    let path_uids = sidecar.get("uid_scheme") == Some(&Value::String("path".into()));

    let src_root = resolve(
        source
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| {
                PathBuf::from(
                    sidecar
                        .get("source_root")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                )
            })
            .as_path(),
    );
    let dest_root = if in_place {
        src_root.clone()
    } else {
        resolve(out.unwrap_or(Path::new("dist")))
    };
    let protected_files: Vec<PathBuf> = sidecar
        .get("protected_source_files")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|p| resolve(Path::new(p)))
                .collect()
        })
        .unwrap_or_default();
    let mut protected_roots: Vec<PathBuf> = if in_place {
        Vec::new()
    } else {
        vec![src_root.clone()]
    };
    for key in ["original_source_root", "import_workspace"] {
        if let Some(v) = sidecar.get(key) {
            if py_truthy(v) {
                protected_roots.push(resolve(&path_from_value(v)?));
            }
        }
    }
    let mut workspace: Option<PathBuf> = None;
    let mut original: Option<PathBuf> = None;
    if sidecar
        .get("import_workspace")
        .map(py_truthy)
        .unwrap_or(false)
    {
        let ws = resolve(&path_from_value(sidecar.get("import_workspace").unwrap())?);
        let orig = resolve(&path_from_value(obj_index(
            &sidecar,
            "original_source_root",
        )?)?);
        if in_place || dest_root.starts_with(&ws) || dest_root.starts_with(&orig) {
            return Err(GtError::new(
                "tujuan import tidak boleh menimpa workspace/input atau sumber asli",
            ));
        }
        workspace = Some(ws);
        original = Some(orig);
    } else if let Some(v) = sidecar.get("original_source_root") {
        if py_truthy(v) && dest_root.starts_with(&resolve(&path_from_value(v)?)) {
            return Err(GtError::new("tujuan tidak boleh berada di sumber asli"));
        }
    }
    if !in_place && dest_root.starts_with(&src_root) {
        return Err(GtError::new(
            "tujuan tidak boleh sama dengan atau di bawah sumber; pilih output lain atau --in-place",
        ));
    }
    let mut plan: Vec<(PathBuf, PathBuf, String)> = Vec::new();
    let mut destinations: HashSet<PathBuf> = HashSet::new();
    let mut fingerprints: HashMap<PathBuf, (u64, i128, u64)> = HashMap::new();
    let sidecar_files = sidecar
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for item in &sidecar_files {
        let rel = item.get("path").and_then(Value::as_str).unwrap_or("");
        let src = safe_join(&src_root, rel)?;
        if !is_file(&src) {
            return Err(GtError::new(format!(
                "file sumber tidak ada: {}",
                src.display()
            )));
        }
        if !force {
            fingerprints.insert(src.clone(), po_fingerprint(&src)?);
            if sha256_file(&src)? != item.get("sha256").and_then(Value::as_str).unwrap_or("") {
                return Err(GtError::new(format!(
                    "file sumber berubah sejak extract: {rel} (pakai --force kalau memang disengaja)"
                )));
            }
        }
        let export_value = match item.get("export_path") {
            Some(v) => v.clone(),
            None => Value::from(rel),
        };
        let dest = safe_join(&dest_root, &export_relative_value(Some(&export_value))?)?;
        if protected_files
            .iter()
            .any(|p| dest == *p || (dest.exists() && p.exists() && samefile(&dest, p)))
        {
            return Err(GtError::new(
                "tujuan alias protected_source_files; sumber asli tidak boleh ditimpa",
            ));
        }
        if let (Some(ws), Some(orig)) = (&workspace, &original) {
            if dest.starts_with(ws) || dest.starts_with(orig) {
                return Err(GtError::new(
                    "export_path tidak boleh menimpa workspace/input atau sumber asli",
                ));
            }
        }
        if let Some(v) = sidecar.get("original_source_root") {
            if py_truthy(v) && dest.starts_with(&resolve(&path_from_value(v)?)) {
                return Err(GtError::new("export_path tidak boleh menimpa sumber asli"));
            }
        }
        if destinations.contains(&dest) || (dest.exists() && !is_file(&dest)) {
            return Err(GtError::new(format!(
                "tujuan duplikat atau bukan file: {}",
                dest.display()
            )));
        }
        destinations.insert(dest.clone());
        plan.push((src, dest, rel.to_string()));
    }
    let mut alias_paths: Vec<(String, PathBuf)> = project_control_paths(po).into_iter().collect();
    for (i, (_, dest, _)) in plan.iter().enumerate() {
        alias_paths.push((format!("tujuan ekspor {i}"), dest.clone()));
    }
    check_path_aliases(&alias_paths)?;
    let mut warnings: Vec<Violation> = Vec::new();
    for (src, dest, rel) in &plan {
        if !in_place && dest.exists() && plan.iter().any(|(other, _, _)| samefile(dest, other)) {
            return Err(GtError::new(format!(
                "tujuan alias file sumber: {}",
                dest.display()
            )));
        }
        for mut unit in adapter.extract(src)? {
            if path_uids {
                unit.uid = format!("{rel}::{}", unit.uid);
            }
            if let Some(target) = translations.get(&unit.uid) {
                let violations =
                    validate_unit(&unit.uid, &unit.source, target, &locale, strict_identical);
                warnings.extend(
                    violations
                        .iter()
                        .filter(|v| v.severity == "warning")
                        .cloned(),
                );
                let errors: Vec<&Violation> = violations
                    .iter()
                    .filter(|v| v.severity == "error")
                    .collect();
                if !errors.is_empty() {
                    let detail = errors
                        .iter()
                        .map(|v| format!("{}: {}", v.code, v.detail))
                        .collect::<Vec<_>>()
                        .join("; ");
                    return Err(GtError::new(format!(
                        "target ekspor tidak valid {}: {detail}",
                        unit.uid
                    )));
                }
            }
        }
    }
    // Lock bersama per tujuan, di luar game agar --in-place tidak menambah file game.
    let lock_root = export_lock_root(&src_root)?;
    let mut locks = Vec::new();
    let mut sorted_destinations: Vec<PathBuf> = destinations.into_iter().collect();
    sorted_destinations.sort();
    for dest in &sorted_destinations {
        let key = {
            #[cfg(unix)]
            let bytes = {
                use std::os::unix::ffi::OsStrExt;
                dest.as_os_str().as_bytes().to_vec()
            };
            #[cfg(not(unix))]
            let bytes = dest.display().to_string().to_lowercase().into_bytes();
            sha256_hex(&bytes)
        };
        match po_lock(&lock_root.join(&key), 0.0) {
            Ok(guard) => locks.push(guard),
            Err(e) if e.0.starts_with("PO sedang dikunci proses lain") => {
                return Err(GtError::new(format!(
                    "ekspor lain sedang berjalan untuk tujuan: {}",
                    dest.display()
                )));
            }
            Err(e) => return Err(e),
        }
    }
    let mut result = apply_locked(
        adapter.as_ref(),
        &translations,
        &plan,
        &dest_root,
        &fingerprints,
        path_uids,
        &protected_roots,
        &protected_files,
    )?;
    result.warnings = warnings;
    Ok(result)
}

fn safe_export_temp(
    path: &Path,
    dest_root: &Path,
    protected_roots: &[PathBuf],
    protected_files: &[PathBuf],
) -> GtResult<()> {
    for component in path.ancestors() {
        if lexists(component) {
            let meta = component
                .symlink_metadata()
                .map_err(|e| io_err(e, component))?;
            #[cfg(windows)]
            let reparse = {
                use std::os::windows::fs::MetadataExt;
                meta.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let reparse = false;
            if meta.file_type().is_symlink() || reparse {
                return Err(GtError::new(format!(
                    "temp output symlink/reparse ditolak: {}",
                    component.display()
                )));
            }
        }
    }
    let resolved = resolve(path);
    if !resolved.starts_with(&resolve(dest_root)) {
        return Err(GtError::new("temp output keluar dari tujuan"));
    }
    if protected_roots
        .iter()
        .any(|root| resolved.starts_with(root))
    {
        return Err(GtError::new(
            "temp output berada di sumber/workspace terlindungi",
        ));
    }
    if protected_files
        .iter()
        .any(|p| resolved == *p || resolved.starts_with(p) || p.starts_with(&resolved))
    {
        return Err(GtError::new(
            "temp output beririsan dengan protected_source_files",
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn apply_locked(
    adapter: &dyn Adapter,
    translations: &StrMap,
    plan: &[(PathBuf, PathBuf, String)],
    dest_root: &Path,
    fingerprints: &HashMap<PathBuf, (u64, i128, u64)>,
    path_uids: bool,
    protected_roots: &[PathBuf],
    protected_files: &[PathBuf],
) -> GtResult<ApplyResult> {
    let mut total: i64 = 0;
    let mut written: usize = 0;
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut apply_root: Option<PathBuf> = None;
    let mut backup_root: Option<PathBuf> = None;
    let mut backups: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut committed: Vec<PathBuf> = Vec::new();

    fn cleanup(apply_root: &Option<PathBuf>) {
        if let Some(root) = apply_root {
            remove_tree_ignore(root);
            // Backup harus selamat, jadi induknya hanya dihapus kalau sudah kosong.
            let _ = std::fs::remove_dir(parent_dir(root));
        }
    }

    // Temp memakai nama asli file: beberapa adapter menilai format dan uid dari
    // nama file, jadi suffix acak merusak apply dan verifikasi di bawah.
    let phase1 = (|| -> GtResult<()> {
        let tmp_parent = dest_root.join(TMP_DIR_NAME);
        safe_export_temp(&tmp_parent, dest_root, protected_roots, protected_files)?;
        mkdir_parents(&tmp_parent)?;
        safe_export_temp(&tmp_parent, dest_root, protected_roots, protected_files)?;
        let dest_name = dest_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let root = mkdtemp(&tmp_parent, &format!("{dest_name}.gtapply-"))?;
        safe_export_temp(&root, dest_root, protected_roots, protected_files)?;
        apply_root = Some(root.clone());
        for (src, dest, rel) in plan {
            mkdir_parents(&parent_dir(dest))?;
            let tmp = safe_join(&root, rel)?;
            safe_export_temp(&tmp, dest_root, protected_roots, protected_files)?;
            mkdir_parents(&parent_dir(&tmp))?;
            std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .open(&tmp)
                .map_err(|e| io_err(e, &tmp))?;
            staged.push((tmp.clone(), dest.clone()));
            let mode_source = if dest.exists() { dest } else { src };
            chmod_mode(&tmp, mode_of(mode_source)? & 0o7777)?;
            let prefix = format!("{rel}::");
            let local_translations: StrMap = if path_uids {
                translations
                    .iter()
                    .filter_map(|(uid, text)| {
                        uid.strip_prefix(&prefix)
                            .map(|local| (local.to_string(), text.clone()))
                    })
                    .collect()
            } else {
                translations.clone()
            };
            let touched = adapter.apply(src, &local_translations, &tmp)?;
            let got: StrMap = match adapter.read_targets(&tmp) {
                Some(reader) => reader?,
                None => adapter
                    .extract(&tmp)?
                    .into_iter()
                    .map(|unit| (unit.uid, unit.source))
                    .collect(),
            };
            for (uid, text) in &local_translations {
                if let Some(actual) = got.get(uid) {
                    if !text.is_empty() && actual != text {
                        return Err(GtError::new(format!(
                            "verifikasi gagal untuk uid {uid}: {rel}"
                        )));
                    }
                }
            }
            total += touched as i64;
            written += 1;
        }
        // Semua backup selesai sebelum penggantian pertama.
        if plan.iter().any(|(_, dest, _)| dest.exists()) {
            safe_export_temp(&tmp_parent, dest_root, protected_roots, protected_files)?;
            let root = mkdtemp(&tmp_parent, &format!("{dest_name}.gtbackup-"))?;
            safe_export_temp(&root, dest_root, protected_roots, protected_files)?;
            backup_root = Some(root.clone());
            for (_, dest, rel) in plan {
                if dest.exists() {
                    let backup = safe_join(&root, rel)?;
                    safe_export_temp(&backup, dest_root, protected_roots, protected_files)?;
                    mkdir_parents(&parent_dir(&backup))?;
                    copy2(dest, &backup)?;
                    backups.insert(dest.clone(), backup);
                }
            }
        }
        Ok(())
    })();
    if let Err(e) = phase1 {
        cleanup(&apply_root);
        return Err(e);
    }

    let check_fingerprint = |src: &Path, rel: &str| -> GtResult<()> {
        if let Some(expected) = fingerprints.get(src) {
            if !is_file(src) || po_fingerprint(src)? != *expected {
                return Err(GtError::new(format!("sumber berubah saat ekspor: {rel}")));
            }
        }
        Ok(())
    };
    let commit = (|| -> GtResult<()> {
        // Periksa seluruh sumber sebelum penggantian pertama dan tiap sumber saat commit.
        for (src, _, rel) in plan {
            check_fingerprint(src, rel)?;
        }
        while !staged.is_empty() {
            let (tmp, dest) = staged[0].clone();
            let (src, _, rel) = &plan[committed.len()];
            check_fingerprint(src, rel)?;
            std::fs::rename(&tmp, &dest).map_err(|e| two_path_os_error(&e, &tmp, &dest))?;
            committed.push(dest);
            staged.remove(0);
        }
        Ok(())
    })();
    if let Err(exc) = commit {
        let mut failures: Vec<String> = Vec::new();
        for dest in committed.iter().rev() {
            let rollback = if let Some(backup) = backups.get(dest) {
                let backup = backup.clone();
                super::po::replace_atomic(dest, move |tmp| copy2(&backup, tmp))
            } else {
                std::fs::remove_file(dest).map_err(|e| io_err(e, dest))
            };
            if let Err(rollback_error) = rollback {
                failures.push(rollback_error.0);
            }
        }
        cleanup(&apply_root);
        let detail = if failures.is_empty() {
            "; perubahan dipulihkan".to_string()
        } else {
            format!(
                "; rollback gagal: {}",
                py_repr_value(&Value::Array(
                    failures.into_iter().map(Value::from).collect()
                ))
            )
        };
        let backup_text = backup_root
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "None".into());
        return Err(GtError::new(format!(
            "gagal mengganti file keluaran: {}{detail}; backup: {backup_text}",
            exc.0
        )));
    }

    cleanup(&apply_root);
    Ok(ApplyResult {
        files_written: written,
        units_written: total,
        unused: (translations.len() as i64 - total).max(0),
        destination: dest_root.display().to_string(),
        backup_path: backup_root.map(|p| p.display().to_string()),
        warnings: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gtrans-project-test-{tag}-{}-{}",
            std::process::id(),
            random_suffix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn safe_join_rejects_escape() {
        let dir = temp_dir("join");
        assert_eq!(
            safe_join(&dir, "../outside").unwrap_err().0,
            "path keluar dari root: ../outside"
        );
        assert!(safe_join(&dir, "a/b.txt").is_ok());
        remove_tree_ignore(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn safe_read_source_allows_final_symlink_outside() {
        let dir = temp_dir("link");
        let outside = temp_dir("outside");
        let target = outside.join("real.txt");
        std::fs::write(&target, b"hi").unwrap();
        std::os::unix::fs::symlink(&target, dir.join("link.txt")).unwrap();
        assert_eq!(
            safe_read_source(&dir, "link.txt").unwrap(),
            resolve(&target)
        );
        std::os::unix::fs::symlink(&outside, dir.join("dirlink")).unwrap();
        assert_eq!(
            safe_read_source(&dir, "dirlink").unwrap_err().0,
            "target tautan bukan file biasa: dirlink"
        );
        remove_tree_ignore(&dir);
        remove_tree_ignore(&outside);
    }

    #[test]
    fn sha256_and_repr_and_json_error() {
        let dir = temp_dir("sha");
        let file = dir.join("a.txt");
        std::fs::write(&file, b"abc").unwrap();
        assert_eq!(
            sha256_file(&file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(py_repr_str("a'b"), "\"a'b\"");
        assert_eq!(py_repr_str("a\nb"), "'a\\nb'");
        assert_eq!(
            parse_json_py("{").unwrap_err().0,
            "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"
        );
        assert_eq!(
            parse_json_py("[1,]").unwrap_err().0,
            "Expecting value: line 1 column 4 (char 3)"
        );
        remove_tree_ignore(&dir);
    }

    #[test]
    fn apply_in_place_out_conflict_and_extract_existing() {
        let dir = temp_dir("conflict");
        let po = dir.join("x.po");
        std::fs::write(&po, b"").unwrap();
        assert_eq!(
            apply_project(&po, Some(&dir), None, true, false, false, false)
                .unwrap_err()
                .0,
            "--in-place dan --out tidak bisa dipakai bersamaan"
        );
        assert_eq!(
            extract_project(&dir, &po, "id", "json").unwrap_err().0,
            "PO atau sidecar sudah ada; lanjutkan proyek atau pilih output baru"
        );
        remove_tree_ignore(&dir);
    }
}
