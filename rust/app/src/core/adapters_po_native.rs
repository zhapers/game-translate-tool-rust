//! Port of gt/adapters/po_native.py via crate::core::polib (group A).
//! polib API (group A): pofile(&Path) -> GtResult<POFile> (a non-file
//! path is parsed as PO content, like polib), POFile.entries, and
//! POEntry { msgid, msgstr, msgctxt: Option<String>, msgid_plural,
//! flags, obsolete, .. }; save(&mut self, &Path).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use super::adapters_base::*;
use super::polib::{POFile, pofile};
use super::pycompat::py_strip;
use super::types::{GtError, GtResult, StrMap, Unit};

pub const ADAPTER_ID: &str = "po_native";

pub fn scan(root: &Path) -> GtResult<Vec<PathBuf>> {
    let root = py_path(root);
    let mut found = Vec::new();
    for pattern in [".po", ".pot"] {
        for path in rglob_suffixes(&root, &[pattern]) {
            if in_skip_dir(&root, &path) {
                continue;
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.ends_with(".translated.po") || name.ends_with(".translated.pot") {
                continue;
            }
            found.push(path);
        }
    }
    Ok(sorted_set(found))
}

/// uid -> entry index into po.entries (Python _entries dict).
fn entries(po: &POFile) -> GtResult<IndexMap<String, usize>> {
    let mut result: IndexMap<String, usize> = IndexMap::new();
    for (i, entry) in po.entries.iter().enumerate() {
        if entry.obsolete || py_strip(&entry.msgid).is_empty() {
            continue;
        }
        let uid = match &entry.msgctxt {
            Some(ctx) if !ctx.is_empty() => ctx.clone(),
            _ => i.to_string(),
        };
        if result.contains_key(&uid) {
            return Err(GtError::new(format!("uid duplikat: {uid}")));
        }
        result.insert(uid, i);
    }
    Ok(result)
}

fn entries_wrapped(po: &POFile, path: &Path) -> GtResult<IndexMap<String, usize>> {
    entries(po).map_err(|exc| GtError::new(format!("{}: {}", path.display(), exc.0)))
}

pub fn extract(path: &Path) -> GtResult<Vec<Unit>> {
    let path = py_path(path);
    let po = pofile(&path)?;
    let entries = entries_wrapped(&po, &path)?;
    let mut units = Vec::new();
    let mut warned: HashSet<String> = HashSet::new();
    for (uid, &i) in &entries {
        let entry = &po.entries[i];
        if !entry.msgid_plural.is_empty() {
            // Python warnings.warn(..., stacklevel=2); the caller location
            // prefix cannot be reproduced in Rust, message text is exact.
            if warned.insert(uid.clone()) {
                eprintln!(
                    "{}: uid {uid}: entri plural belum didukung; dilewati",
                    path.display()
                );
            }
            continue;
        }
        let mut unit = Unit::new(uid.clone(), entry.msgid.clone());
        unit.kind = "po_native".into();
        units.push(unit);
    }
    Ok(units)
}

pub fn read_targets(path: &Path) -> GtResult<StrMap> {
    let path = py_path(path);
    let po = pofile(&path)?;
    let entries = entries_wrapped(&po, &path)?;
    Ok(entries
        .iter()
        .map(|(uid, &i)| (uid.clone(), po.entries[i].msgstr.clone()))
        .collect())
}

pub fn apply(source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
    let source = py_path(source);
    let mut po = pofile(&source)?;
    let entries = entries_wrapped(&po, &source)?;
    let mut touched = 0usize;
    let mut expected: Vec<(String, String)> = Vec::new();
    for (uid, text) in translations {
        let Some(&i) = entries.get(uid) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        if !po.entries[i].msgid_plural.is_empty() {
            return Err(GtError::new(format!(
                "{}: uid {uid}: entri plural belum didukung",
                source.display()
            )));
        }
        if let Some(bad) = control_bad(text) {
            return Err(control_error(&source, uid, bad));
        }
        po.entries[i].msgstr = text.clone();
        if let Some(pos) = po.entries[i].flags.iter().position(|f| f == "fuzzy") {
            po.entries[i].flags.remove(pos);
        }
        expected.push((uid.clone(), text.clone()));
        touched += 1;
    }
    let out = py_path(out);
    atomic_replace(
        &out,
        false,
        |tmp| {
            po.save(tmp)?;
            // open(raw_tmp, "r+b") + os.fsync
            let f = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(tmp)
                .map_err(|e| super::pycompat::io_err(e, tmp))?;
            f.sync_all().map_err(|e| super::pycompat::io_err(e, tmp))
        },
        |tmp| {
            let check = pofile(tmp)?;
            let got = self::entries(&check)?;
            for (uid, text) in &expected {
                let value = got.get(uid).map(|&i| &check.entries[i].msgstr);
                if value != Some(text) {
                    return Err(GtError::new(format!(
                        "{}: verifikasi gagal untuk uid {uid}",
                        out.display()
                    )));
                }
            }
            Ok(())
        },
    )?;
    Ok(touched)
}

pub struct PoNativeAdapter;
impl Adapter for PoNativeAdapter {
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
    #[test]
    fn adapter_id() {
        assert_eq!(super::ADAPTER_ID, "po_native");
    }
}
