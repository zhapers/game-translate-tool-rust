//! Port of gt/export.py: ekspor PO ke JSON ringkas untuk GUI review.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::ledger::default_ledger_path;
use super::po::{
    check_path_aliases, py_name, py_path_str, py_suffix, replace_atomic, sidecar_path,
};
use super::polib;
use super::pycompat::{JsonOpts, io_err, json_dumps, now_strftime_z, read_bytes, sha256_hex};
use super::status::classify;
use super::types::{GtError, GtResult};

pub const SCHEMA: i64 = 2;

pub fn build_view(po_path: &Path) -> GtResult<Value> {
    let snapshot = read_bytes(po_path)?;
    let encoding = polib::detect_encoding(&snapshot);
    let decoded = polib::decode_bytes(&snapshot, &encoding)?;
    // polib.pofile(content): existing-path-string ambiguity mirrored
    let po = polib::pofile_str(&decoded)?;

    let mut units: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for entry in &po.entries {
        if entry.obsolete {
            continue;
        }
        let uid = entry.msgctxt.clone().unwrap_or_default();
        if uid.is_empty() {
            continue;
        }
        if seen.contains(&uid) {
            return Err(GtError::new(format!("uid duplikat: {uid}")));
        }
        seen.insert(uid.clone());
        let mut unit = Map::new();
        unit.insert("uid".into(), Value::from(uid));
        unit.insert("source".into(), Value::from(entry.msgid.clone()));
        unit.insert("target".into(), Value::from(entry.msgstr.clone()));
        unit.insert(
            "flags".into(),
            Value::Array(entry.flags.iter().cloned().map(Value::from).collect()),
        );
        unit.insert("status".into(), Value::from(classify(entry)));
        units.push(Value::Object(unit));
    }

    if units.is_empty() {
        return Err(GtError::new(format!(
            "PO tidak punya msgctxt (uid): {} (ekstrak ulang dengan gtrans extract)",
            py_path_str(po_path)
        )));
    }

    let total = units.len();
    let count_status = |status: &str| {
        units
            .iter()
            .filter(|u| u.get("status").and_then(Value::as_str) == Some(status))
            .count()
    };
    let locale = po
        .metadata
        .get("Language")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "id".to_string());

    let mut data = Map::new();
    data.insert("schema".into(), Value::from(SCHEMA));
    data.insert("po_sha256".into(), Value::from(sha256_hex(&snapshot)));
    data.insert("po".into(), Value::from(py_path_str(po_path)));
    data.insert("locale".into(), Value::from(locale));
    data.insert("generated".into(), Value::from(now_strftime_z()));
    data.insert("total".into(), Value::from(total));
    data.insert("translated".into(), Value::from(count_status("translated")));
    data.insert("fuzzy".into(), Value::from(count_status("fuzzy")));
    data.insert("pending".into(), Value::from(count_status("new")));
    data.insert("units".into(), Value::Array(units));
    Ok(Value::Object(data))
}

pub fn validate_view_path(po_path: &Path, out_path: &Path) -> GtResult<()> {
    if py_suffix(out_path).to_lowercase() != ".json" {
        return Err(GtError::new(format!(
            "output view harus berakhiran .json: {}",
            py_path_str(out_path)
        )));
    }
    if py_name(out_path).to_lowercase().ends_with(".meta.json") {
        return Err(GtError::new(format!(
            "output view tidak boleh memakai nama sidecar .meta.json: {}",
            py_path_str(out_path)
        )));
    }
    check_path_aliases(&[
        ("view".to_string(), out_path.to_path_buf()),
        ("PO".to_string(), po_path.to_path_buf()),
        ("sidecar".to_string(), sidecar_path(po_path)),
        ("ledger".to_string(), default_ledger_path(po_path)),
        (
            "batchlog".to_string(),
            PathBuf::from(format!("{}.batches.tsv", po_path.display())),
        ),
        (
            "journal".to_string(),
            PathBuf::from(format!("{}.apply.journal", po_path.display())),
        ),
        (
            "lock".to_string(),
            PathBuf::from(format!("{}.lock", po_path.display())),
        ),
    ])
}

pub fn write_view(po_path: &Path, out_path: &Path) -> GtResult<Value> {
    validate_view_path(po_path, out_path)?;
    let data = build_view(po_path)?;
    let text = json_dumps(&data, &JsonOpts::utf8_separators_compact()) + "\n";
    replace_atomic(out_path, |tmp| {
        std::fs::write(tmp, text.as_bytes()).map_err(|e| io_err(e, tmp))
    })?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::po::write_po;
    use crate::core::types::Unit;

    #[test]
    fn view_roundtrip() {
        let dir = std::env::temp_dir().join(format!("gt-export-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let po = dir.join("project.po");
        let mut unit = Unit::new("u1", "hello");
        unit.target = "halo".into();
        write_po(&[unit], &po, "id").unwrap();
        let out = dir.join("view.json");
        let data = write_view(&po, &out).unwrap();
        assert_eq!(data["total"], 1);
        assert_eq!(data["translated"], 1);
        assert_eq!(data["units"][0]["status"], "translated");
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.starts_with("{\"schema\":2,\"po_sha256\":\""));
        assert!(text.ends_with("}\n"));
        // sidecar name rejected
        let err = validate_view_path(&po, &dir.join("project.meta.json")).unwrap_err();
        assert!(err.0.contains("tidak boleh memakai nama sidecar"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
