//! Port of gt/apply_edits.py: apply GUI write-back delta
//! (edits/<batch_id>.json) to the PO, with journal recovery. Result dict
//! key order mirrors the Python return dicts exactly, including the
//! differing order of the written result file vs the returned dict for
//! stale_base/rejected (ADR-004).
//!
//! Cross-group APIs as landed: batchlog::BatchLog::new(&Path),
//! ledger::{Ledger::with_po_path, append_contextual, default_ledger_path,
//! validate_ledger_path}, export::{write_view, validate_view_path},
//! po::{check_path_aliases, replace_atomic, require_import_ready,
//! sidecar_path}, polib::{pofile(&Path), POFile { metadata, entries,
//! save }}, polock::po_lock(&Path, timeout_secs), validate::validate_unit.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::batchlog::BatchLog;
use super::export::{validate_view_path, write_view};
use super::ledger::{Ledger, default_ledger_path, validate_ledger_path};
use super::po::{check_path_aliases, replace_atomic, require_import_ready, sidecar_path};
use super::polib::{self, POFile};
use super::polock::po_lock;
use super::project::{
    json_obj, mkstemp_file, obj_get, obj_index, parent_dir, parse_json_py, path_from_value, py_len,
    py_repr_str, py_str_value, py_truthy, py_type_name, sha256_file, two_path_os_error,
};
use super::pycompat::{JsonOpts, io_err, json_dumps, py_strip, read_bytes, resolve, sha256_hex};
use super::types::{GtError, GtResult, StrMap};
use super::validate::validate_unit;

pub fn journal_path(po_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.apply.journal", po_path.display()))
}

pub fn require_no_active_journal(po_path: &Path) -> GtResult<()> {
    require_import_ready(po_path)?;
    let path = journal_path(po_path);
    if path.exists()
        || path
            .symlink_metadata()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    {
        return Err(GtError::new(format!(
            "journal apply-edits belum selesai: {}; ulangi apply-edits dengan delta semula untuk menyelesaikan recovery",
            path.display()
        )));
    }
    Ok(())
}

/// Path.read_text(encoding="utf-8") with Python UnicodeDecodeError text.
fn read_text_utf8_py(path: &Path) -> GtResult<String> {
    let bytes = read_bytes(path)?;
    decode_utf8_py(&bytes)
}

fn decode_utf8_py(bytes: &[u8]) -> GtResult<String> {
    String::from_utf8(bytes.to_vec()).map_err(|e| {
        let err = e.utf8_error();
        let start = err.valid_up_to();
        match err.error_len() {
            None => {
                let end = bytes.len() - 1;
                if end == start {
                    GtError::new(format!(
                        "'utf-8' codec can't decode byte 0x{:02x} in position {start}: unexpected end of data",
                        bytes[start]
                    ))
                } else {
                    GtError::new(format!(
                        "'utf-8' codec can't decode bytes in position {start}-{end}: unexpected end of data"
                    ))
                }
            }
            Some(_) => {
                let byte = bytes[start];
                let reason = if (0xc2..=0xf4).contains(&byte) {
                    "invalid continuation byte"
                } else {
                    "invalid start byte"
                };
                GtError::new(format!(
                    "'utf-8' codec can't decode byte 0x{byte:02x} in position {start}: {reason}"
                ))
            }
        }
    })
}

fn read_delta(
    edits_path: &Path,
) -> GtResult<(String, String, String, Vec<(String, String, bool)>)> {
    let data = parse_json_py(&read_text_utf8_py(edits_path)?)?;
    if !data.is_object() {
        return Err(GtError::new("delta harus objek JSON"));
    }
    if data.get("schema") != Some(&Value::String("gtrans.edits/1".into())) {
        return Err(GtError::new(format!(
            "schema delta tidak didukung: {}",
            py_str_value(data.get("schema").unwrap_or(&Value::Null))
        )));
    }
    let batch_id = data.get("batch_id");
    if !matches!(batch_id, Some(Value::String(s)) if !s.is_empty() && !s.chars().any(|c| matches!(c, '\t' | '\r' | '\n')))
    {
        return Err(GtError::new("batch_id harus string non-kosong"));
    }
    let batch_id = batch_id.unwrap().as_str().unwrap().to_string();
    let created_at = data.get("created_at");
    if !matches!(created_at, Some(Value::String(s)) if !s.is_empty() && !s.chars().any(|c| matches!(c, '\t' | '\r' | '\n')))
    {
        return Err(GtError::new("created_at harus string non-kosong"));
    }
    let created_at = created_at.unwrap().as_str().unwrap().to_string();
    let base_hash = data.get("base_po_sha256");
    let base_hash_ok = matches!(base_hash, Some(Value::String(s))
        if s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()));
    if !base_hash_ok {
        return Err(GtError::new(
            "base_po_sha256 harus sha256 hex (64 karakter)",
        ));
    }
    let base_hash = base_hash.unwrap().as_str().unwrap().to_lowercase();
    let edits = data.get("edits");
    let Some(Value::Array(edits)) = edits else {
        return Err(GtError::new("edits harus array dengan 1-50 entri"));
    };
    if !(1..=50).contains(&edits.len()) {
        return Err(GtError::new("edits harus array dengan 1-50 entri"));
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut clean: Vec<(String, String, bool)> = Vec::new();
    for entry in edits {
        if !entry.is_object() {
            return Err(GtError::new("setiap edit harus objek"));
        }
        let keys: HashSet<&str> = entry
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        let has_fuzzy = keys.contains("fuzzy");
        let allowed: HashSet<&str> = if has_fuzzy {
            HashSet::from(["uid", "target", "fuzzy"])
        } else {
            HashSet::from(["uid", "target"])
        };
        if keys != allowed {
            return Err(GtError::new("edit hanya boleh punya field uid dan target"));
        }
        let uid = entry.get("uid").unwrap();
        let target = entry.get("target").unwrap();
        let fuzzy = match entry.get("fuzzy") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(GtError::new("fuzzy harus boolean")),
        };
        if !matches!(uid, Value::String(s) if !py_strip(s).is_empty()
            && !s.chars().any(|c| (c as u32) < 32 || c as u32 == 127))
        {
            return Err(GtError::new("uid harus string non-kosong"));
        }
        if !target.is_string() {
            return Err(GtError::new("target harus string"));
        }
        let uid = uid.as_str().unwrap().to_string();
        if !seen.insert(uid.clone()) {
            return Err(GtError::new(format!("uid duplikat di delta: {uid}")));
        }
        clean.push((uid, target.as_str().unwrap().to_string(), fuzzy));
    }
    Ok((batch_id, created_at, base_hash, clean))
}

struct Ctx {
    po_path: PathBuf,
    edits_path: PathBuf,
    ledger_path: PathBuf,
    view_path: Option<PathBuf>,
    batch_id: String,
    created_at: String,
    payload_hash: String,
    edits: Vec<(String, String, bool)>,
    journal_file: PathBuf,
    result_path: PathBuf,
    batch_log: BatchLog,
    paths: Vec<(String, PathBuf)>,
}

impl Ctx {
    fn write_json(&self, path: &Path, obj: &Value) -> GtResult<()> {
        let text = json_dumps(obj, &JsonOpts::utf8_indent2()) + "\n";
        replace_atomic(path, move |tmp| {
            std::fs::write(tmp, text.as_bytes()).map_err(|e| io_err(e, tmp))
        })
    }

    fn write_result(&self, obj: &Value) -> GtResult<()> {
        self.write_json(&self.result_path, obj)
    }

    fn success(&self, status: &str) -> GtResult<Value> {
        if let Some(view_path) = &self.view_path {
            write_view(&self.po_path, view_path)?;
        }
        let result = json_obj(vec![
            ("batch_id", Value::from(self.batch_id.clone())),
            ("status", Value::from(status)),
            ("accepted", Value::from(self.edits.len())),
            ("po_hash", Value::from(sha256_file(&self.po_path)?)),
        ]);
        self.write_result(&result)?;
        Ok(result)
    }

    fn finish_journal(&self, journal: &Value, sources: &StrMap, locale: &str) -> GtResult<()> {
        // Journal lama juga dapat menyimpan output berbahaya. Periksa sebelum append.
        let mut recovered_paths = self.paths.clone();
        let set_role = |paths: &mut Vec<(String, PathBuf)>, role: &str, path: PathBuf| {
            if let Some(slot) = paths.iter_mut().find(|(name, _)| name == role) {
                slot.1 = path;
            } else {
                paths.push((role.to_string(), path));
            }
        };
        for role in ["ledger", "view", "result", "delta"] {
            let key = if role == "delta" {
                "edits_path".to_string()
            } else {
                format!("{role}_path")
            };
            if let Some(value) = obj_get(journal, &key)? {
                if py_truthy(value) {
                    set_role(&mut recovered_paths, role, path_from_value(value)?);
                }
            }
        }
        let edits_path_value = obj_get(journal, "edits_path")?;
        if !edits_path_value.map(py_truthy).unwrap_or(false) {
            match obj_get(journal, "result_path")? {
                Some(Value::String(result_path)) if result_path.ends_with(".result.json") => {
                    let delta = &result_path[..result_path.len() - ".result.json".len()];
                    set_role(&mut recovered_paths, "delta", PathBuf::from(delta));
                }
                Some(other) if !matches!(other, Value::String(_)) => {
                    return Err(GtError::new(format!(
                        "'{}' object has no attribute 'endswith'",
                        py_type_name(other)
                    )));
                }
                _ => {}
            }
        }
        if let Some((_, view)) = recovered_paths.iter().find(|(name, _)| name == "view") {
            validate_view_path(&self.po_path, view)?;
        }
        check_path_aliases(&recovered_paths)?;
        for (role, path) in &recovered_paths {
            let mut check = vec![(format!("recovery {role}"), path.clone())];
            check.extend(self.paths.iter().filter(|(name, _)| name != role).cloned());
            check_path_aliases(&check)?;
        }
        let jid_value = obj_index(journal, "batch_id")?.clone();
        let jid = jid_value
            .as_str()
            .map(|s| s.to_string())
            .unwrap_or_else(|| py_str_value(&jid_value));
        let stored = self.batch_log.load()?.get(&jid).cloned();
        if let Some(stored) = &stored {
            if Value::String(stored.clone()) != *obj_index(journal, "payload_hash")? {
                return Err(GtError::new(format!(
                    "batch_id {jid} sudah dipakai dengan payload berbeda"
                )));
            }
        }
        if stored.is_none() {
            let journal_edits = obj_index(journal, "edits")?.clone();
            let mut pairs: Vec<(String, String)> = Vec::new();
            if let Value::Array(items) = &journal_edits {
                for entry in items {
                    let uid = obj_index(entry, "uid")?;
                    let target = obj_index(entry, "target")?;
                    pairs.push((py_str_value(uid), py_str_value(target)));
                }
            } else {
                // Python iterates dict keys / string chars / raises TypeError;
                // a journal we wrote always holds a list (gap for corrupt ones).
                return Err(GtError::new(format!(
                    "'{}' object is not iterable",
                    py_type_name(&journal_edits)
                )));
            }
            for (uid, _) in &pairs {
                if !sources.contains_key(uid) {
                    return Err(GtError::new(py_repr_str(uid)));
                }
            }
            let ledger_path = match obj_get(journal, "ledger_path")? {
                Some(value) => path_from_value(value)?,
                None => self.ledger_path.clone(),
            };
            Ledger::with_po_path(&ledger_path, &self.po_path)
                .append_contextual(&pairs, sources, locale)?;
            self.batch_log.append(
                &jid,
                obj_index(journal, "payload_hash")?.as_str().unwrap_or(""),
                obj_index(journal, "created_at")?.as_str().unwrap_or(""),
                obj_index(journal, "post_hash")?.as_str().unwrap_or(""),
            )?;
        }
        if let Some(view_value) = obj_get(journal, "view_path")? {
            if py_truthy(view_value) {
                let journal_view = path_from_value(view_value)?;
                if jid != self.batch_id
                    || self.view_path.is_none()
                    || resolve(&journal_view) != resolve(self.view_path.as_ref().unwrap())
                {
                    write_view(&self.po_path, &journal_view)?;
                }
            }
        }
        if let Some(result_value) = obj_get(journal, "result_path")? {
            if py_truthy(result_value) && jid != self.batch_id {
                self.write_json(
                    &path_from_value(result_value)?,
                    &json_obj(vec![
                        ("batch_id", Value::from(jid.clone())),
                        ("status", Value::from("recovered")),
                        (
                            "accepted",
                            Value::from(py_len(obj_index(journal, "edits")?)?),
                        ),
                        ("po_hash", Value::from(sha256_file(&self.po_path)?)),
                    ]),
                )?;
            }
        }
        Ok(())
    }
}

/// Terapkan delta JSON (GUI write-back) ke PO. Kembalikan dict status.
pub fn apply_edits(
    po_path: &Path,
    edits_path: &Path,
    ledger_path: Option<&Path>,
    view_path: Option<&Path>,
) -> GtResult<Value> {
    let po_path = po_path.to_path_buf();
    require_import_ready(&po_path)?;
    let edits_path = edits_path.to_path_buf();
    let (batch_id, created_at, base_hash, edits) = read_delta(&edits_path)?;
    let ledger_path = ledger_path
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| default_ledger_path(&po_path));

    let payload_hash = sha256_hex(
        json_dumps(
            &Value::Array(
                edits
                    .iter()
                    .map(|(uid, target, _)| {
                        json_obj(vec![
                            ("target", Value::from(target.clone())),
                            ("uid", Value::from(uid.clone())),
                        ])
                    })
                    .collect(),
            ),
            &JsonOpts {
                ensure_ascii: true,
                indent: None,
                compact: true,
            },
        )
        .as_bytes(),
    );

    let journal_file = journal_path(&po_path);
    let result_path = PathBuf::from(format!("{}.result.json", edits_path.display()));
    let batch_log = BatchLog::new(&PathBuf::from(format!("{}.batches.tsv", po_path.display())));
    let mut paths: Vec<(String, PathBuf)> = vec![
        ("PO".into(), po_path.clone()),
        ("delta".into(), edits_path.clone()),
        ("sidecar".into(), sidecar_path(&po_path)),
        ("ledger".into(), ledger_path.clone()),
        ("result".into(), result_path.clone()),
        ("journal".into(), journal_file.clone()),
        ("batchlog".into(), batch_log.path.clone()),
        (
            "lock".into(),
            PathBuf::from(format!("{}.lock", po_path.display())),
        ),
    ];
    if let Some(view_path) = view_path {
        paths.push(("view".into(), view_path.to_path_buf()));
        validate_view_path(&po_path, view_path)?;
    }
    check_path_aliases(&paths)?;

    let ctx = Ctx {
        po_path: po_path.clone(),
        edits_path: edits_path.clone(),
        ledger_path: ledger_path.clone(),
        view_path: view_path.map(|p| p.to_path_buf()),
        batch_id: batch_id.clone(),
        created_at: created_at.clone(),
        payload_hash: payload_hash.clone(),
        edits: edits.clone(),
        journal_file: journal_file.clone(),
        result_path,
        batch_log,
        paths,
    };

    let _lock = po_lock(&po_path, 10.0)?;
    validate_ledger_path(&ledger_path, Some(&po_path))?;
    let mut po: POFile = polib::pofile(&po_path)?;
    let locale = po
        .metadata
        .get("Language")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "id".into());
    let mut index: HashMap<String, usize> = HashMap::new();
    for (i, entry) in po.entries.iter().enumerate() {
        if entry.obsolete {
            continue;
        }
        let Some(msgctxt) = &entry.msgctxt else {
            continue;
        };
        if msgctxt.is_empty() {
            continue;
        }
        if py_strip(msgctxt).is_empty()
            || msgctxt.chars().any(|c| (c as u32) < 32 || c as u32 == 127)
        {
            return Err(GtError::new(format!(
                "uid tidak valid di PO: {}",
                py_repr_str(msgctxt)
            )));
        }
        if index.insert(msgctxt.clone(), i).is_some() {
            return Err(GtError::new(format!("msgctxt duplikat di PO: {msgctxt}")));
        }
    }
    let sources: StrMap = {
        let mut ordered: Vec<(&String, &usize)> = index.iter().collect();
        ordered.sort_by_key(|&(_, &i)| i);
        ordered
            .into_iter()
            .map(|(uid, &i)| (uid.clone(), po.entries[i].msgid.clone()))
            .collect()
    };

    // --- recovery journal ---
    if journal_file.exists() {
        let journal_bytes = read_bytes(&journal_file)
            .map_err(|e| GtError::new(format!("journal rusak: {}", e.0)))?;
        // UnicodeDecodeError is not caught by Python's except (OSError,
        // JSONDecodeError); it propagates bare.
        let journal_text = decode_utf8_py(&journal_bytes)?;
        let journal = parse_json_py(&journal_text)
            .map_err(|e| GtError::new(format!("journal rusak: {}", e.0)))?;
        let pre = obj_get(&journal, "pre_hash")?.cloned();
        let post = obj_get(&journal, "post_hash")?.cloned();
        let cur = sha256_file(&po_path)?;
        let post_matches = post
            .as_ref()
            .map(|p| py_truthy(p) && *p == Value::String(cur.clone()))
            .unwrap_or(false);
        if post_matches {
            ctx.finish_journal(&journal, &sources, &locale)?;
            if obj_index(&journal, "batch_id")? == &Value::String(batch_id.clone()) {
                if obj_index(&journal, "payload_hash")? != &Value::String(payload_hash.clone()) {
                    return Err(GtError::new(format!(
                        "batch_id {batch_id} sudah dipakai dengan payload berbeda"
                    )));
                }
                let result = ctx.success("recovered")?;
                let _ = std::fs::remove_file(&journal_file);
                return Ok(result);
            }
            let _ = std::fs::remove_file(&journal_file);
        } else if pre.as_ref() == Some(&Value::String(cur.clone())) {
            let _ = std::fs::remove_file(&journal_file);
        } else {
            return Err(GtError::new(
                "PO dalam state tidak dikenal; intervensi manual diperlukan",
            ));
        }
    }

    let cur_hash = sha256_file(&po_path)?;
    if ctx.batch_log.is_applied(&batch_id)? {
        let stored = ctx.batch_log.load()?.get(&batch_id).cloned();
        if stored.as_deref() == Some(payload_hash.as_str()) {
            return ctx.success("already_applied");
        }
        return Err(GtError::new(format!(
            "batch_id {batch_id} sudah dipakai dengan payload berbeda"
        )));
    }

    if base_hash != cur_hash {
        ctx.write_result(&json_obj(vec![
            ("batch_id", Value::from(batch_id.clone())),
            ("status", Value::from("stale_base")),
            ("po_hash", Value::from(cur_hash.clone())),
        ]))?;
        return Ok(json_obj(vec![
            ("status", Value::from("stale_base")),
            ("batch_id", Value::from(batch_id)),
            ("po_hash", Value::from(cur_hash)),
        ]));
    }

    let mut errors: Vec<Value> = Vec::new();
    for (uid, target, fuzzy) in &edits {
        let Some(&i) = index.get(uid) else {
            errors.push(json_obj(vec![
                ("uid", Value::from(uid.clone())),
                ("code", Value::from("unknown_uid")),
                ("message", Value::from("uid tidak ada di PO")),
            ]));
            continue;
        };
        let entry = &po.entries[i];
        if py_strip(&entry.msgid).is_empty() {
            errors.push(json_obj(vec![
                ("uid", Value::from(uid.clone())),
                ("code", Value::from("empty_source")),
                ("message", Value::from("unit tidak punya sumber")),
            ]));
            continue;
        }
        if entry.flags.iter().any(|f| f == "no-translate") {
            errors.push(json_obj(vec![
                ("uid", Value::from(uid.clone())),
                ("code", Value::from("no_translate")),
                ("message", Value::from("unit ditandai no-translate")),
            ]));
            continue;
        }
        if !*fuzzy && !target.is_empty() {
            for violation in validate_unit(uid, &entry.msgid, target, &locale, false) {
                if violation.severity == "error" {
                    errors.push(json_obj(vec![
                        ("uid", Value::from(uid.clone())),
                        ("code", Value::from(violation.code)),
                        ("message", Value::from(violation.detail)),
                    ]));
                }
            }
        }
    }
    if !errors.is_empty() {
        ctx.write_result(&json_obj(vec![
            ("batch_id", Value::from(batch_id.clone())),
            ("status", Value::from("rejected")),
            ("errors", Value::Array(errors.clone())),
        ]))?;
        return Ok(json_obj(vec![
            ("status", Value::from("rejected")),
            ("batch_id", Value::from(batch_id)),
            ("errors", Value::Array(errors)),
        ]));
    }

    // set msgstr in memory
    for (uid, target, fuzzy) in &edits {
        let entry = &mut po.entries[index[uid]];
        entry.msgstr = target.clone();
        if *fuzzy {
            if !entry.flags.iter().any(|f| f == "fuzzy") {
                entry.flags.push("fuzzy".to_string());
            }
        } else if let Some(position) = entry.flags.iter().position(|f| f == "fuzzy") {
            entry.flags.remove(position);
        }
    }

    let po_name = po_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut tmp_path: Option<PathBuf> = Some(mkstemp_file(
        &parent_dir(&po_path),
        &format!("{po_name}."),
        ".gtapply",
    )?);
    let result = (|| -> GtResult<Value> {
        let tmp = tmp_path.clone().unwrap();
        po.save(&tmp)?;
        {
            let handle = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&tmp)
                .map_err(|e| io_err(e, &tmp))?;
            handle.sync_all().map_err(|e| io_err(e, &tmp))?;
        }
        let new_hash = sha256_file(&tmp)?;
        let journal = json_obj(vec![
            ("batch_id", Value::from(batch_id.clone())),
            ("pre_hash", Value::from(cur_hash.clone())),
            ("post_hash", Value::from(new_hash)),
            ("payload_hash", Value::from(payload_hash.clone())),
            ("created_at", Value::from(created_at.clone())),
            (
                "edits",
                Value::Array(
                    edits
                        .iter()
                        .map(|(uid, target, fuzzy)| {
                            let mut pairs = vec![
                                ("uid", Value::from(uid.clone())),
                                ("target", Value::from(target.clone())),
                            ];
                            if *fuzzy {
                                pairs.push(("fuzzy", Value::Bool(true)));
                            }
                            json_obj(pairs)
                        })
                        .collect(),
                ),
            ),
            (
                "ledger_path",
                Value::from(resolve(&ledger_path).display().to_string()),
            ),
            (
                "view_path",
                view_path.map_or(Value::Null, |p| {
                    Value::from(resolve(p).display().to_string())
                }),
            ),
            (
                "result_path",
                Value::from(resolve(&ctx.result_path).display().to_string()),
            ),
            (
                "edits_path",
                Value::from(resolve(&edits_path).display().to_string()),
            ),
        ]);
        ctx.write_json(&journal_file, &journal)?;
        std::fs::rename(&tmp, &po_path).map_err(|e| two_path_os_error(&e, &tmp, &po_path))?;
        tmp_path = None;
        ctx.finish_journal(&journal, &sources, &locale)?;
        let result = ctx.success("applied")?;
        let _ = std::fs::remove_file(&journal_file);
        Ok(result)
    })();
    if result.is_err() {
        if let Some(tmp) = &tmp_path {
            if tmp.exists() {
                let _ = std::fs::remove_file(tmp);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gtrans-apply-edits-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn journal_path_and_active_journal() {
        let dir = temp_dir("journal");
        let po = dir.join("x.po");
        assert_eq!(
            journal_path(&po),
            PathBuf::from(format!("{}.apply.journal", po.display()))
        );
        assert!(require_no_active_journal(&po).is_ok());
        std::fs::write(journal_path(&po), b"{}").unwrap();
        assert_eq!(
            require_no_active_journal(&po).unwrap_err().0,
            format!(
                "journal apply-edits belum selesai: {}; ulangi apply-edits dengan delta semula untuk menyelesaikan recovery",
                journal_path(&po).display()
            )
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delta_validation_errors() {
        let dir = temp_dir("delta");
        let po = dir.join("x.po");
        let delta = dir.join("edits.json");
        std::fs::write(&delta, b"{\"schema\": \"nope\"}").unwrap();
        assert_eq!(
            apply_edits(&po, &delta, None, None).unwrap_err().0,
            "schema delta tidak didukung: nope"
        );
        std::fs::write(
            &delta,
            b"{\"schema\": \"gtrans.edits/1\", \"batch_id\": \"\", \"created_at\": \"t\", \"base_po_sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\", \"edits\": [{\"uid\": \"a\", \"target\": \"b\"}]}",
        )
        .unwrap();
        assert_eq!(
            apply_edits(&po, &delta, None, None).unwrap_err().0,
            "batch_id harus string non-kosong"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_then_already_applied() {
        let dir = temp_dir("apply");
        let po = dir.join("project.po");
        std::fs::write(
            &po,
            "msgid \"\"\nmsgstr \"\"\n\"Language: id\\n\"\n\nmsgctxt \"a::1\"\nmsgid \"Hello\"\nmsgstr \"\"\n",
        )
        .unwrap();
        let delta = dir.join("batch1.json");
        let base = sha256_file(&po).unwrap();
        std::fs::write(
            &delta,
            format!(
                "{{\"schema\": \"gtrans.edits/1\", \"batch_id\": \"batch1\", \"created_at\": \"2026-12-30T00:00:00Z\", \"base_po_sha256\": \"{base}\", \"edits\": [{{\"uid\": \"a::1\", \"target\": \"Halo\"}}]}}"
            ),
        )
        .unwrap();
        let result = apply_edits(&po, &delta, None, None).unwrap();
        assert_eq!(
            result.get("status").and_then(Value::as_str),
            Some("applied")
        );
        assert_eq!(result.get("accepted").and_then(Value::as_i64), Some(1));
        assert!(std::fs::read_to_string(&po).unwrap().contains("Halo"));
        assert!(!journal_path(&po).exists());
        let result = apply_edits(&po, &delta, None, None).unwrap();
        assert_eq!(
            result.get("status").and_then(Value::as_str),
            Some("already_applied")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_delta(po: &Path, delta: &Path, batch_id: &str, edits: &str) -> GtResult<Value> {
        let base = sha256_file(po).unwrap();
        std::fs::write(
            delta,
            format!(
                "{{\"schema\": \"gtrans.edits/1\", \"batch_id\": \"{batch_id}\", \"created_at\": \"2026-12-30T00:00:00Z\", \"base_po_sha256\": \"{base}\", \"edits\": {edits}}}"
            ),
        )
        .unwrap();
        apply_edits(po, delta, None, None)
    }

    #[test]
    fn fuzzy_true_bypasses_validation_and_sets_flag() {
        let dir = temp_dir("fuzzy-true");
        let po = dir.join("project.po");
        std::fs::write(
            &po,
            "msgid \"\"\nmsgstr \"\"\n\"Language: id\\n\"\n\nmsgctxt \"a::1\"\nmsgid \"Hello {0}\"\nmsgstr \"\"\n",
        )
        .unwrap();
        let delta = dir.join("b1.json");
        let result = write_delta(
            &po,
            &delta,
            "b1",
            "[{\"uid\": \"a::1\", \"target\": \"Halo\", \"fuzzy\": true}]",
        )
        .unwrap();
        assert_eq!(result.get("status").and_then(Value::as_str), Some("applied"));
        let text = std::fs::read_to_string(&po).unwrap();
        assert!(text.contains("#, fuzzy"), "{text}");
        assert!(text.contains("msgstr \"Halo\""), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_token_without_fuzzy_is_rejected() {
        let dir = temp_dir("fuzzy-reject");
        let po = dir.join("project.po");
        std::fs::write(
            &po,
            "msgid \"\"\nmsgstr \"\"\n\"Language: id\\n\"\n\nmsgctxt \"a::1\"\nmsgid \"Hello {0}\"\nmsgstr \"\"\n",
        )
        .unwrap();
        let delta = dir.join("b2.json");
        let result = write_delta(
            &po,
            &delta,
            "b2",
            "[{\"uid\": \"a::1\", \"target\": \"Halo\"}]",
        )
        .unwrap();
        assert_eq!(result.get("status").and_then(Value::as_str), Some("rejected"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fuzzy_true_on_already_fuzzy_keeps_single_flag() {
        let dir = temp_dir("fuzzy-once");
        let po = dir.join("project.po");
        std::fs::write(
            &po,
            "msgid \"\"\nmsgstr \"\"\n\"Language: id\\n\"\n\nmsgctxt \"a::1\"\n#, fuzzy\nmsgid \"Hello {0}\"\nmsgstr \"lama\"\n",
        )
        .unwrap();
        let delta = dir.join("b3.json");
        let result = write_delta(
            &po,
            &delta,
            "b3",
            "[{\"uid\": \"a::1\", \"target\": \"Halo\", \"fuzzy\": true}]",
        )
        .unwrap();
        assert_eq!(result.get("status").and_then(Value::as_str), Some("applied"));
        let text = std::fs::read_to_string(&po).unwrap();
        assert_eq!(text.matches("fuzzy").count(), 1, "{text}");
        assert!(text.contains("msgstr \"Halo\""), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fuzzy_non_bool_is_delta_error() {
        let dir = temp_dir("fuzzy-type");
        let po = dir.join("project.po");
        std::fs::write(
            &po,
            "msgid \"\"\nmsgstr \"\"\n\"Language: id\\n\"\n\nmsgctxt \"a::1\"\nmsgid \"Hello\"\nmsgstr \"\"\n",
        )
        .unwrap();
        let delta = dir.join("b4.json");
        let err = write_delta(
            &po,
            &delta,
            "b4",
            "[{\"uid\": \"a::1\", \"target\": \"Halo\", \"fuzzy\": \"yes\"}]",
        )
        .unwrap_err();
        assert_eq!(err.0, "fuzzy harus boolean");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
