//! Port of gt/adapters/f4_strings.py — Fallout 4 / Skyrim SE localized
//! strings (.strings/.dlstrings/.ilstrings), id `f4_strings`.
//! Python defines no read_targets here; the Adapter trait default applies.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::adapters_base::{Adapter, SKIP_DIRS, py_lower, rglob_suffixes};
use super::pycompat::{is_relative_to, resolve};
use super::repak::pyhelp;
use super::types::{GtError, GtResult, StrMap, Unit};

pub const ADAPTER_ID: &str = "f4_strings";
const EXTENSIONS: [&str; 3] = [".strings", ".dlstrings", ".ilstrings"];
pub const MAX_ENTRIES: u32 = 1_000_000;
pub const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;

pub fn scan(root: &Path) -> GtResult<Vec<PathBuf>> {
    let mut found = Vec::new();
    // rglob("*"): suffix "" matches every name.
    for path in rglob_suffixes(root, &[""]) {
        let parts = super::adapters_base::rel_parts(root, &path);
        let parents = &parts[..parts.len().saturating_sub(1)];
        // Original lowercases each parent part before the SKIP_DIRS check.
        if !EXTENSIONS.contains(&py_lower(&pyhelp::py_suffix(&path)).as_str())
            || !path.is_file()
            || parents
                .iter()
                .any(|p| SKIP_DIRS.contains(&py_lower(p).as_str()))
        {
            continue;
        }
        if !is_relative_to(&resolve(&path), &resolve(root)) {
            return Err(GtError::new(format!(
                "path keluar dari root: {}",
                pyhelp::py_path_str(&path)
            )));
        }
        found.push(path);
    }
    pyhelp::sort_paths(&mut found);
    Ok(found)
}

fn read_rows(path: &Path) -> GtResult<Vec<(u32, String)>> {
    // ValueError/struct.error wrapped as "{path}: {msg}"; OSError raw.
    let wrap = |msg: String| GtError::new(format!("{}: {msg}", pyhelp::py_path_str(path)));
    if !EXTENSIONS.contains(&py_lower(&pyhelp::py_suffix(path)).as_str()) {
        return Err(wrap("ekstensi strings tidak dikenal".into()));
    }
    let size = std::fs::metadata(path)
        .map_err(|e| pyhelp::os_err(&e, path))?
        .len();
    if size > MAX_TOTAL_BYTES {
        return Err(wrap("ukuran strings melewati batas".into()));
    }
    let raw = pyhelp::read_capped(path, MAX_TOTAL_BYTES + 1)?;
    if raw.len() < 8 || raw.len() as u64 > MAX_TOTAL_BYTES {
        return Err(wrap("header terpotong atau ukuran melewati batas".into()));
    }
    let count = u32::from_le_bytes(raw[0..4].try_into().unwrap());
    let data_size = u32::from_le_bytes(raw[4..8].try_into().unwrap()) as u64;
    let base = 8 + count as u64 * 8;
    if count > MAX_ENTRIES {
        return Err(wrap("jumlah entri melewati batas".into()));
    }
    if raw.len() as u64 != base + data_size {
        return Err(wrap("dataSize tidak cocok atau direktori terpotong".into()));
    }
    let base = base as usize;
    let prefixed = py_lower(&pyhelp::py_suffix(path)) != ".strings";
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut total: u64 = 0;
    for i in 0..count as usize {
        let sid = u32::from_le_bytes(raw[8 + i * 8..12 + i * 8].try_into().unwrap());
        let offset = u32::from_le_bytes(raw[12 + i * 8..16 + i * 8].try_into().unwrap()) as usize;
        if !seen.insert(sid) {
            return Err(wrap(format!("stringId duplikat: {sid}")));
        }
        let mut start = base + offset;
        if start >= raw.len() {
            return Err(wrap("offset entri di luar data".into()));
        }
        let end = if !prefixed {
            let limit = raw.len().min(start + MAX_ENTRY_BYTES);
            match raw[start..limit].iter().position(|&b| b == 0) {
                Some(p) => start + p,
                None => return Err(wrap("entri tanpa NUL atau melewati batas".into())),
            }
        } else {
            if start + 4 > raw.len() {
                return Err(wrap("panjang entri terpotong".into()));
            }
            let length = u32::from_le_bytes(raw[start..start + 4].try_into().unwrap()) as usize;
            start += 4;
            // Python: end = start + length - 1 (length 0 -> end = start-1,
            // rejected by `not length` before raw[end] is touched).
            if length == 0
                || length > MAX_ENTRY_BYTES
                || start + length - 1 >= raw.len()
                || raw[start + length - 1] != 0
            {
                return Err(wrap("panjang entri tidak valid atau melewati batas".into()));
            }
            start + length - 1
        };
        total += (end - start + 1) as u64;
        if total > MAX_TOTAL_BYTES {
            return Err(wrap("total teks melewati batas".into()));
        }
        let text = &raw[start..end];
        let decoded = match pyhelp::decode_utf8_py(text) {
            Ok(s) => s,
            Err(_) => pyhelp::decode_cp1252_py(text).map_err(wrap)?,
        };
        rows.push((sid, decoded));
    }
    Ok(rows)
}

pub fn extract(path: &Path) -> GtResult<Vec<Unit>> {
    let name = pyhelp::py_name(path);
    Ok(read_rows(path)?
        .into_iter()
        .map(|(sid, text)| {
            let mut unit = Unit::new(format!("{name}::{sid}"), text);
            unit.kind = ADAPTER_ID.into();
            unit
        })
        .collect())
}

pub fn apply(source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
    let rows = read_rows(source)?;
    let name = pyhelp::py_name(source);
    let mut directory = Vec::new();
    let mut data = Vec::new();
    let mut changed = 0usize;
    for (sid, original) in &rows {
        let text = translations
            .get(&format!("{name}::{sid}"))
            .unwrap_or(original);
        if text.contains('\0') {
            return Err(GtError::new(format!(
                "{}: terjemahan stringId {sid} tidak valid",
                pyhelp::py_path_str(source)
            )));
        }
        let mut encoded = text.as_bytes().to_vec();
        encoded.push(0);
        if encoded.len() > MAX_ENTRY_BYTES {
            return Err(GtError::new(format!(
                "{}: ukuran entri melewati batas",
                pyhelp::py_path_str(source)
            )));
        }
        directory.extend_from_slice(&sid.to_le_bytes());
        directory.extend_from_slice(&(data.len() as u32).to_le_bytes());
        if py_lower(&pyhelp::py_suffix(source)) != ".strings" {
            data.extend_from_slice(&(encoded.len() as u32).to_le_bytes());
        }
        data.extend_from_slice(&encoded);
        if 8 + rows.len() as u64 * 8 + data.len() as u64 > MAX_TOTAL_BYTES {
            return Err(GtError::new(format!(
                "{}: ukuran strings melewati batas",
                pyhelp::py_path_str(source)
            )));
        }
        changed += (text != original) as usize;
    }
    super::adapters_base::mkdir_parent(out)?;
    let mut bytes = Vec::with_capacity(8 + directory.len() + data.len());
    bytes.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&directory);
    bytes.extend_from_slice(&data);
    // Python out.write_bytes: direct, not atomic.
    std::fs::write(out, &bytes).map_err(|e| pyhelp::os_err(&e, out))?;
    Ok(changed)
}

pub struct F4StringsAdapter;

impl Adapter for F4StringsAdapter {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings_file(entries: &[(u32, &[u8])], prefixed: bool) -> Vec<u8> {
        let mut directory = Vec::new();
        let mut data = Vec::new();
        for (sid, raw) in entries {
            directory.extend_from_slice(&sid.to_le_bytes());
            directory.extend_from_slice(&(data.len() as u32).to_le_bytes());
            if prefixed {
                data.extend_from_slice(&((raw.len() + 1) as u32).to_le_bytes());
            }
            data.extend_from_slice(raw);
            data.push(0);
        }
        let mut out = Vec::new();
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&directory);
        out.extend_from_slice(&data);
        out
    }

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("f4-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn roundtrip_and_cp1252() {
        let dir = temp_dir();
        let path = dir.join("a.strings");
        // 0x93/0x94 are cp1252 quotes, invalid UTF-8 alone.
        std::fs::write(
            &path,
            strings_file(&[(1, b"hello"), (2, b"\x93hi\x94")], false),
        )
        .unwrap();
        let units = extract(&path).unwrap();
        assert_eq!(units[0].uid, "a.strings::1");
        assert_eq!(units[0].kind, "f4_strings");
        assert_eq!(units[1].source, "\u{201c}hi\u{201d}");
        let out = dir.join("sub/b.strings");
        let mut tr = StrMap::new();
        tr.insert("a.strings::1".into(), "halo".into());
        assert_eq!(apply(&path, &tr, &out).unwrap(), 1);
        let units2 = extract(&out).unwrap();
        assert_eq!(units2[0].source, "halo");
        // Unchanged cp1252 entry is rewritten as UTF-8 (original behavior).
        assert_eq!(units2[1].source, "\u{201c}hi\u{201d}");
    }

    #[test]
    fn prefixed_and_errors() {
        let dir = temp_dir();
        let path = dir.join("a.dlstrings");
        std::fs::write(&path, strings_file(&[(7, b"seven")], true)).unwrap();
        assert_eq!(extract(&path).unwrap()[0].source, "seven");
        let bad = dir.join("bad.strings");
        std::fs::write(&bad, b"\x01\x00").unwrap();
        assert!(
            extract(&bad)
                .unwrap_err()
                .0
                .ends_with(": header terpotong atau ukuran melewati batas")
        );
        let dup = dir.join("dup.strings");
        std::fs::write(&dup, strings_file(&[(1, b"a"), (1, b"b")], false)).unwrap();
        assert!(
            extract(&dup)
                .unwrap_err()
                .0
                .ends_with(": stringId duplikat: 1")
        );
        let wrong = dir.join("x.txt");
        std::fs::write(&wrong, strings_file(&[], false)).unwrap();
        assert!(
            extract(&wrong)
                .unwrap_err()
                .0
                .ends_with(": ekstensi strings tidak dikenal")
        );
    }

    #[test]
    fn scan_skips_and_sorts() {
        let dir = temp_dir().join("scanroot");
        std::fs::create_dir_all(dir.join("build")).unwrap();
        std::fs::write(dir.join("b.STRINGS"), strings_file(&[], false)).unwrap();
        std::fs::write(dir.join("a.strings"), strings_file(&[], false)).unwrap();
        std::fs::write(dir.join("build/c.strings"), strings_file(&[], false)).unwrap();
        let found = scan(&dir).unwrap();
        let names: Vec<String> = found.iter().map(|p| pyhelp::py_name(p)).collect();
        assert_eq!(names, ["a.strings", "b.STRINGS"]);
    }
}
