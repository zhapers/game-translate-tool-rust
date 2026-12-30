//! Port of gt/adapters/base.py plus shared adapter helpers (scan walk,
//! Python path/UTF-8 semantics, atomic write) used by the adapter modules.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use super::pycompat::{io_err, py_os_error};
use super::types::{GtError, GtResult, StrMap, Unit};

pub const SKIP_DIRS: [&str; 7] = [
    ".venv",
    ".git",
    "__pycache__",
    "build",
    "dist",
    "work",
    ".gtrans-tmp",
];

pub trait Adapter {
    fn id(&self) -> &str;
    fn scan(&self, root: &Path) -> GtResult<Vec<PathBuf>>;
    fn extract(&self, path: &Path) -> GtResult<Vec<Unit>>;
    fn apply(&self, source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize>;
    /// Python: only csv/po/kcd adapters define read_targets; project.py
    /// uses getattr(adapter, "read_targets", None) and falls back to
    /// extract() sources when absent. None mirrors the absent attribute.
    fn read_targets(&self, _path: &Path) -> Option<GtResult<StrMap>> {
        None
    }
}

// Wrappers for adapters owned by other groups: delegate to their free
// functions (Python module functions scan/extract/apply[/read_targets]).
macro_rules! foreign_adapter {
    ($name:ident, $id:literal, $module:ident) => {
        struct $name;
        impl Adapter for $name {
            fn id(&self) -> &str {
                $id
            }
            fn scan(&self, root: &Path) -> GtResult<Vec<PathBuf>> {
                super::$module::scan(root)
            }
            fn extract(&self, path: &Path) -> GtResult<Vec<Unit>> {
                super::$module::extract(path)
            }
            fn apply(&self, source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
                super::$module::apply(source, translations, out)
            }
        }
    };
}
foreign_adapter!(W3Adapter, "w3strings", adapters_w3);
foreign_adapter!(F4Adapter, "f4_strings", adapters_f4);

struct KcdAdapter;
impl Adapter for KcdAdapter {
    fn id(&self) -> &str {
        "kcd_xml"
    }
    fn scan(&self, root: &Path) -> GtResult<Vec<PathBuf>> {
        super::adapters_kcd::scan(root)
    }
    fn extract(&self, path: &Path) -> GtResult<Vec<Unit>> {
        super::adapters_kcd::extract(path)
    }
    fn apply(&self, source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
        super::adapters_kcd::apply(source, translations, out)
    }
    fn read_targets(&self, path: &Path) -> Option<GtResult<StrMap>> {
        Some(super::adapters_kcd::read_targets(path))
    }
}

pub fn get_adapter(adapter_id: &str) -> GtResult<Box<dyn Adapter>> {
    // "larian_loca" = nama lama, dipertahankan supaya PO/sidecar lama tetap jalan.
    Ok(match adapter_id {
        "larian_contentlist" | "larian_loca" => Box::new(super::adapters_larian::LarianLocaAdapter),
        "w3strings" | "tw3_w3strings" | "witcher3_w3strings" => Box::new(W3Adapter),
        "kcd_xml" | "kcd" | "kingdomcome_xml" => Box::new(KcdAdapter),
        "f4_strings" | "f4" | "fallout4" | "bethesda_strings" => Box::new(F4Adapter),
        "csv" | "csv_generic" => Box::new(super::adapters_csv::CsvAdapter),
        "json" | "json_generic" => Box::new(super::adapters_json::JsonAdapter),
        "lua" | "lua_table" => Box::new(super::adapters_lua::LuaAdapter),
        "po" | "po_native" | "po_gettext" => Box::new(super::adapters_po_native::PoNativeAdapter),
        "locres" | "unreal_locres" => Box::new(super::adapters_locres::LocresAdapter),
        _ => return Err(GtError::new(format!("adapter tidak dikenal: {adapter_id}"))),
    })
}

// ---------- shared helpers (pub(crate)) ----------

/// Python Path(path) lexical normalization: collapse slashes and `.`
/// components (keeping `..`), empty becomes ".".
pub(crate) fn py_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

pub(crate) fn read_file(path: &Path) -> GtResult<Vec<u8>> {
    std::fs::read(path).map_err(|e| io_err(e, path))
}

/// CONTROL_RE = [\x00-\x08\x0b-\x1f\x7f]
pub(crate) fn control_bad(text: &str) -> Option<char> {
    text.chars()
        .find(|c| matches!(c, '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'))
}

pub(crate) fn control_error(source: &Path, uid: &str, bad: char) -> GtError {
    GtError::new(format!(
        "{}: uid {uid}: karakter kontrol U+{:04X} ditolak",
        source.display(),
        bad as u32
    ))
}

/// CPython utf-8 decode error text for the first invalid sequence.
/// Returns None when `bytes` is valid UTF-8.
pub(crate) fn utf8_error_msg(bytes: &[u8]) -> Option<String> {
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            i += 1;
            continue;
        }
        let (len, min_cp): (usize, u32) = match b {
            0xc2..=0xdf => (2, 0x80),
            0xe0..=0xef => (3, 0x800),
            0xf0..=0xf4 => (4, 0x10000),
            _ => {
                return Some(format!(
                    "'utf-8' codec can't decode byte 0x{b:02x} in position {i}: invalid start byte"
                ));
            }
        };
        let mut cp: u32 = (b as u32) & (0x7f >> len);
        for j in 1..len {
            match bytes.get(i + j) {
                None => {
                    return Some(format!(
                        "'utf-8' codec can't decode byte 0x{b:02x} in position {i}: unexpected end of data"
                    ));
                }
                Some(&cb) if (0x80..0xc0).contains(&cb) => {
                    cp = (cp << 6) | (cb as u32 & 0x3f);
                }
                Some(_) => {
                    return Some(format!(
                        "'utf-8' codec can't decode byte 0x{b:02x} in position {i}: invalid continuation byte"
                    ));
                }
            }
        }
        if cp < min_cp || cp > 0x10ffff || (0xd800..0xe000).contains(&cp) {
            return Some(format!(
                "'utf-8' codec can't decode byte 0x{b:02x} in position {i}: invalid continuation byte"
            ));
        }
        i += len;
    }
    None
}

/// bytes.decode("utf-8-sig"): strip one BOM, error text as CPython
/// (positions counted after the BOM).
pub(crate) fn decode_utf8_sig(bytes: &[u8]) -> GtResult<String> {
    let body = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if let Some(msg) = utf8_error_msg(body) {
        return Err(GtError::new(msg));
    }
    Ok(String::from_utf8(body.to_vec()).expect("validated utf-8"))
}

/// Incremental utf-8-sig decode for sniff.detect: with final=false a
/// trailing incomplete sequence (or partial BOM) is buffered, not an error.
pub(crate) fn decode_utf8_sig_incremental(head: &[u8], final_: bool) -> Option<String> {
    let mut body = head;
    if let Some(rest) = body.strip_prefix(b"\xef\xbb\xbf") {
        body = rest;
    } else if !final_ && (body == b"\xef" || body == b"\xef\xbb") {
        return Some(String::new());
    }
    if utf8_error_msg(body).is_none() {
        return String::from_utf8(body.to_vec()).ok();
    }
    if final_ {
        return None;
    }
    for cut in 1..=3.min(body.len()) {
        let (prefix, tail) = body.split_at(body.len() - cut);
        if is_incomplete_utf8_prefix(tail) && utf8_error_msg(prefix).is_none() {
            return String::from_utf8(prefix.to_vec()).ok();
        }
    }
    None
}

fn is_incomplete_utf8_prefix(tail: &[u8]) -> bool {
    if tail.is_empty() {
        return false;
    }
    let len = match tail[0] {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return false,
    };
    tail.len() < len && tail[1..].iter().all(|b| (0x80..0xc0).contains(b))
}

/// Python str.lower() (with final-sigma rule).
pub(crate) fn py_lower(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == 'Σ' {
            let prev_cased = chars[..i]
                .iter()
                .rev()
                .find(|p| !is_case_ignorable(**p))
                .is_some_and(|p| p.is_lowercase() || p.is_uppercase());
            let next_cased = chars[i + 1..]
                .iter()
                .find(|p| !is_case_ignorable(**p))
                .is_some_and(|p| p.is_lowercase() || p.is_uppercase());
            out.push(if prev_cased && !next_cased {
                'ς'
            } else {
                'σ'
            });
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

fn is_case_ignorable(c: char) -> bool {
    matches!(c, '\'' | '\u{2019}' | '\u{00ad}' | '\u{034f}' | '\u{061c}')
        || ('\u{0300}'..='\u{036f}').contains(&c)
}

/// Python str.casefold() approximation (full folding for common cases).
pub(crate) fn py_casefold(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            'ß' | 'ẞ' => out.push_str("ss"),
            'ς' => out.push('σ'),
            'ﬀ' => out.push_str("ff"),
            'ﬁ' => out.push_str("fi"),
            'ﬂ' => out.push_str("fl"),
            'ﬃ' => out.push_str("ffi"),
            'ﬄ' => out.push_str("ffl"),
            'ﬅ' | 'ﬆ' => out.push_str("st"),
            _ => out.extend(c.to_lowercase()),
        }
    }
    out
}

pub(crate) fn py_is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

pub(crate) fn py_lstrip(s: &str) -> &str {
    s.trim_start_matches(py_is_space)
}

/// Python str.splitlines() (no keepends).
pub(crate) fn py_splitlines(s: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < s.len() {
        let c = s[i..].chars().next().unwrap();
        let boundary = match c {
            '\n' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}'
            | '\u{2029}' => Some(c.len_utf8()),
            '\r' => Some(if bytes.get(i + 1) == Some(&b'\n') {
                2
            } else {
                1
            }),
            _ => None,
        };
        if let Some(n) = boundary {
            lines.push(&s[start..i]);
            i += n;
            start = i;
        } else {
            i += c.len_utf8();
        }
    }
    if start < s.len() {
        lines.push(&s[start..]);
    }
    lines
}

/// Python Path.rglob("*.ext") for several extensions: recursive, does not
/// follow symlinked dirs, matches files and dirs, nonexistent root -> [].
pub(crate) fn rglob_suffixes(root: &Path, suffixes: &[&str]) -> Vec<PathBuf> {
    let root = py_path(root);
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if suffixes.iter().any(|s| name.ends_with(s)) {
                found.push(path.clone());
            }
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                stack.push(path);
            }
        }
    }
    found
}

/// path.relative_to(root).parts — components after the root prefix.
pub(crate) fn rel_parts(root: &Path, path: &Path) -> Vec<String> {
    let root = py_path(root);
    match path.strip_prefix(&root) {
        Ok(rel) => rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect(),
        Err(_) => path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect(),
    }
}

pub(crate) fn in_skip_dir(root: &Path, path: &Path) -> bool {
    let parts = rel_parts(root, path);
    let parents = &parts[..parts.len().saturating_sub(1)];
    parents.iter().any(|p| SKIP_DIRS.contains(&p.as_str()))
}

/// sorted(set(found)) with Python Path ordering (string order).
pub(crate) fn sorted_set(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let set: BTreeSet<PathBuf> = paths.into_iter().collect();
    set.into_iter().collect()
}

/// out.parent.mkdir(parents=True, exist_ok=True)
pub(crate) fn mkdir_parent(out: &Path) -> GtResult<PathBuf> {
    let parent = match out.parent() {
        Some(p) if !p.as_os_str().is_empty() => py_path(p),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&parent).map_err(|e| GtError::new(py_os_error(&e, Some(&parent))))?;
    Ok(parent)
}

static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// tempfile.mkstemp(prefix=out.name + ".", suffix=".tmp", dir=parent),
/// write via closure, verify(tmp), optional chmod to existing out mode,
/// os.replace; on any error the temp file is unlinked and error re-raised.
pub(crate) fn atomic_replace<F, V>(
    out: &Path,
    chmod_existing: bool,
    write: F,
    verify: V,
) -> GtResult<()>
where
    F: FnOnce(&Path) -> GtResult<()>,
    V: FnOnce(&Path) -> GtResult<()>,
{
    let out = py_path(out);
    let parent = mkdir_parent(&out)?;
    let name = out
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = loop {
        let n = TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let candidate = parent.join(format!(
            "{name}.{:x}{:x}.tmp",
            std::process::id(),
            n ^ (std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0))
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                drop(f);
                break candidate;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_err(e, &candidate)),
        }
    };
    let result = (|| -> GtResult<()> {
        write(&tmp)?;
        verify(&tmp)?;
        if chmod_existing && out.exists() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&out)
                    .map_err(|e| io_err(e, &out))?
                    .permissions()
                    .mode()
                    & 0o7777;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))
                    .map_err(|e| io_err(e, &tmp))?;
            }
        }
        std::fs::rename(&tmp, &out).map_err(|e| io_err(e, &out))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Write bytes to an existing temp file + flush + fsync.
pub(crate) fn write_bytes_fsync(path: &Path, data: &[u8]) -> GtResult<()> {
    let mut f = std::fs::File::create(path).map_err(|e| io_err(e, path))?;
    f.write_all(data).map_err(|e| io_err(e, path))?;
    f.flush().map_err(|e| io_err(e, path))?;
    f.sync_all().map_err(|e| io_err(e, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_ids_and_error() {
        for (alias, id) in [
            ("larian_contentlist", "larian_contentlist"),
            ("larian_loca", "larian_contentlist"),
            ("w3strings", "w3strings"),
            ("tw3_w3strings", "w3strings"),
            ("kcd", "kcd_xml"),
            ("f4", "f4_strings"),
            ("csv_generic", "csv"),
            ("json", "json"),
            ("lua", "lua"),
            ("lua_table", "lua"),
            ("po_gettext", "po_native"),
            ("unreal_locres", "locres"),
        ] {
            assert_eq!(get_adapter(alias).unwrap().id(), id);
        }
        assert_eq!(
            get_adapter("nope").err().unwrap().0,
            "adapter tidak dikenal: nope"
        );
    }

    #[test]
    fn utf8_errors_match_python() {
        assert_eq!(
            decode_utf8_sig(b"\xff").unwrap_err().0,
            "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte"
        );
        assert_eq!(
            decode_utf8_sig(b"\xef\xbb\xbf\xff").unwrap_err().0,
            "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte"
        );
        assert_eq!(
            decode_utf8_sig(b"a\xc3").unwrap_err().0,
            "'utf-8' codec can't decode byte 0xc3 in position 1: unexpected end of data"
        );
        assert_eq!(
            decode_utf8_sig(b"\xed\xa0\x80").unwrap_err().0,
            "'utf-8' codec can't decode byte 0xed in position 0: invalid continuation byte"
        );
        assert_eq!(decode_utf8_sig(b"\xef\xbb\xbfhi").unwrap(), "hi");
    }
}
