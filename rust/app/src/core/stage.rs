//! Port of gt/stage.py: copy confirmed candidates into a separate project
//! with a verified manifest. Manifest bytes mirror Python json.dumps
//! (ensure_ascii, indent=2) exactly (ADR-004).
//!
//! Cross-group APIs as landed: po::{bad_rel_value(Option<&Value>),
//! check_path_aliases, replace_atomic}, ba2::{list_entries, read_entry}
//! as in scan.rs. ZIP validation reuses scan.rs helpers replicating
//! gt/adapters/kcd_xml.py _entries.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::ba2;
use super::po::{bad_rel_value, check_path_aliases, replace_atomic};
use super::project::{
    casefold, is_dir, json_obj, py_repr_value, py_truthy, round6, safe_join, safe_read_source,
};
use super::pycompat::{
    JsonOpts, io_err, json_dumps, now_isoformat_utc, py_os_error, py_strip, resolve, sha256_hex,
};
use super::scan::{SCHEMA_VERSION, zip_entries, zip_open, zip_read_entry};
use super::types::{GtError, GtResult};

// Jauh di atas 577 file terpilih F4, tetapi tetap membatasi antrean tak dipercaya.
pub const MAX_FILES: i64 = 10_000;
// Salinan teks F4 sekitar 100 MB; ruang untuk project besar tanpa menyalin seluruh game.
pub const MAX_TOTAL_BYTES: i64 = 2 * 1024 * 1024 * 1024;
// Selaras batas pembaca tabel strings dan BA2 yang sudah ada.
pub const MAX_FILE_BYTES: i64 = 256 * 1024 * 1024;
pub const MANIFEST_NAME: &str = "stage.meta.json";

#[derive(Debug, Clone, PartialEq)]
pub struct StageLimits {
    pub max_files: i64,
    pub max_total_bytes: i64,
    pub max_file_bytes: i64,
}

impl Default for StageLimits {
    fn default() -> Self {
        Self {
            max_files: MAX_FILES,
            max_total_bytes: MAX_TOTAL_BYTES,
            max_file_bytes: MAX_FILE_BYTES,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StageResult {
    pub manifest_path: String,
    pub files: i64,
    pub units: i64,
    pub unknown_units: i64,
    pub review: i64,
    pub bytes: i64,
    pub complete: bool,
    pub limits_reached: Vec<String>,
    pub errors: Vec<Value>,
    pub elapsed_seconds: f64,
}

impl StageResult {
    fn new(manifest_path: String) -> Self {
        Self {
            manifest_path,
            files: 0,
            units: 0,
            unknown_units: 0,
            review: 0,
            bytes: 0,
            complete: false,
            limits_reached: Vec::new(),
            errors: Vec::new(),
            elapsed_seconds: 0.0,
        }
    }

    /// dataclasses.asdict() field order.
    pub fn to_dict(&self) -> Value {
        json_obj(vec![
            ("manifest_path", Value::from(self.manifest_path.clone())),
            ("files", Value::from(self.files)),
            ("units", Value::from(self.units)),
            ("unknown_units", Value::from(self.unknown_units)),
            ("review", Value::from(self.review)),
            ("bytes", Value::from(self.bytes)),
            ("complete", Value::from(self.complete)),
            (
                "limits_reached",
                Value::Array(
                    self.limits_reached
                        .iter()
                        .cloned()
                        .map(Value::from)
                        .collect(),
                ),
            ),
            ("errors", Value::Array(self.errors.clone())),
            ("elapsed_seconds", Value::from(self.elapsed_seconds)),
        ])
    }
}

/// Tolak jalur dan alias Windows sebelum resolve menghilangkan buktinya.
fn relative(value: Option<&Value>) -> GtResult<String> {
    let value = value.cloned().unwrap_or(Value::Null);
    if bad_rel_value(Some(&value)) {
        return Err(GtError::new(format!(
            "path relatif tidak aman: {}",
            py_repr_value(&value)
        )));
    }
    let normalized = value.as_str().unwrap_or("").replace('\\', "/");
    for part in normalized.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.trim_end_matches([' ', '.']) != part
            || is_reserved(part)
            || part
                .chars()
                .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (c as u32) < 32)
        {
            return Err(GtError::new(format!(
                "nama atau alias Windows tidak aman: {}",
                py_repr_value(&value)
            )));
        }
    }
    Ok(normalized)
}

/// _RESERVED: ^(?:CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\.|$) case-insensitive.
fn is_reserved(part: &str) -> bool {
    let upper = part.to_uppercase();
    for name in ["CON", "PRN", "AUX", "NUL"] {
        if upper == name || upper.starts_with(&format!("{name}.")) {
            return true;
        }
    }
    for prefix in ["COM", "LPT"] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            let mut chars = rest.chars();
            if let Some(digit) = chars.next() {
                if ('1'..='9').contains(&digit) {
                    let tail = chars.as_str();
                    if tail.is_empty() || tail.starts_with('.') {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Python type(x) is int (bool excluded), saturating beyond i64.
fn int_value(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) if !n.is_f64() => Some(n.as_i64().unwrap_or(i64::MAX)),
        _ => None,
    }
}

struct PlanItem {
    candidate: Value,
    rel: String,
    container: Option<String>,
    source: PathBuf,
    staged: String,
    size: i64,
}

enum ArchiveKind {
    Ba2(indexmap::IndexMap<String, ba2::Ba2Entry>),
    Zip(
        zip::ZipArchive<std::fs::File>,
        indexmap::IndexMap<String, (usize, i64)>,
    ),
}

/// Force mengizinkan penulisan ulang atomik, bukan penghapusan isi destination.
pub fn stage_selected(
    report: &Value,
    dest: &Path,
    limits: &StageLimits,
    force: bool,
    allow_partial: bool,
) -> GtResult<StageResult> {
    let start = Instant::now();
    let schema_ok = match report.get("schema_version") {
        Some(Value::Bool(true)) => SCHEMA_VERSION == 1,
        Some(Value::Number(n)) => n.as_f64() == Some(SCHEMA_VERSION as f64),
        _ => false,
    };
    if !report.is_object() || !schema_ok {
        return Err(GtError::new("versi skema laporan scan tidak didukung"));
    }
    let root_value = report.get("root");
    let candidates = report.get("candidates");
    if !matches!(root_value, Some(Value::String(_))) || !matches!(candidates, Some(Value::Array(_)))
    {
        return Err(GtError::new("root/candidates laporan scan tidak valid"));
    }
    if report.get("inventory_complete") == Some(&Value::Bool(false)) && !allow_partial {
        return Err(GtError::new(
            "inventaris scan belum lengkap; ulangi scan atau gunakan allow_partial=True/--allow-partial",
        ));
    }
    if limits.max_files < 0 || limits.max_total_bytes < 0 || limits.max_file_bytes < 0 {
        return Err(GtError::new("batas stage tidak boleh negatif"));
    }
    let root = resolve(Path::new(root_value.unwrap().as_str().unwrap()));
    let dest = resolve(dest);
    if dest.starts_with(&root) || root.starts_with(&dest) {
        return Err(GtError::new(
            "root game dan dest tidak boleh saling berada di dalamnya",
        ));
    }
    if !is_dir(&root) {
        return Err(GtError::new("root game tidak tersedia"));
    }
    if dest.exists() {
        let non_empty = if is_dir(&dest) {
            match std::fs::read_dir(&dest) {
                Ok(mut entries) => match entries.next() {
                    Some(Ok(_)) => true,
                    Some(Err(e)) => return Err(io_err(e, &dest)),
                    None => false,
                },
                Err(e) => return Err(io_err(e, &dest)),
            }
        } else {
            false
        };
        if !is_dir(&dest) || (non_empty && !force) {
            return Err(GtError::new(
                "dest tidak kosong; gunakan force=True/--force secara eksplisit",
            ));
        }
    }
    let manifest = safe_join(&dest, MANIFEST_NAME)?;
    let mut plan: Vec<PlanItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for candidate in candidates.unwrap().as_array().unwrap() {
        let include = match candidate.get("include") {
            Some(Value::Bool(include)) if candidate.is_object() => *include,
            _ => return Err(GtError::new("kandidat laporan tidak valid")),
        };
        let rel = relative(candidate.get("rel_path"))?;
        let container = match candidate.get("container") {
            None | Some(Value::Null) => None,
            Some(value) => Some(relative(Some(value))?),
        };
        if !include {
            continue;
        }
        let adapter_id = candidate.get("adapter_id");
        if !matches!(adapter_id, Some(Value::String(s)) if !py_strip(s).is_empty()) {
            return Err(GtError::new(format!("adapter kandidat tidak valid: {rel}")));
        }
        let size = int_value(candidate.get("bytes"));
        let count = candidate.get("n_entries");
        let count_ok = match count {
            None | Some(Value::Null) => true,
            Some(_) => int_value(count).map(|c| c >= 0).unwrap_or(false),
        };
        let Some(size) = size.filter(|s| *s >= 0) else {
            return Err(GtError::new(format!(
                "ukuran/jumlah kandidat tidak valid: {rel}"
            )));
        };
        if !count_ok {
            return Err(GtError::new(format!(
                "ukuran/jumlah kandidat tidak valid: {rel}"
            )));
        }
        let source = safe_read_source(&root, container.as_deref().unwrap_or(&rel))?;
        let identity = json_dumps(
            &Value::Array(vec![
                container.clone().map_or(Value::Null, Value::from),
                Value::from(rel.clone()),
            ]),
            &JsonOpts::ascii_compact_default(),
        );
        let digest = sha256_hex(identity.as_bytes());
        // Nama akhir tetap berekstensi asli untuk adapter; direktori hash menyimpan identitas.
        let mut name = rel.rsplit('/').next().unwrap_or(&rel).to_string();
        if name.chars().count() > 120 {
            let suffix = match name.rfind('.') {
                Some(i) if i > 0 && i + 1 < name.len() => name[i..].to_string(),
                _ => String::new(),
            };
            name = format!("unit{suffix}");
        }
        let staged = format!("files/{digest}/{name}");
        let target = safe_join(&dest, &staged)?;
        if !seen.insert(casefold(&staged)) {
            return Err(GtError::new(format!("kandidat duplikat: {rel}")));
        }
        check_path_aliases(&[
            ("sumber".into(), source.clone()),
            ("hasil".into(), target),
            ("manifest".into(), manifest.clone()),
        ])?;
        plan.push(PlanItem {
            candidate: candidate.clone(),
            rel,
            container,
            source,
            staged,
            size,
        });
    }
    super::project::mkdir_parents(&dest)?;
    let mut result = StageResult::new(manifest.display().to_string());
    let mut data = Map::new();
    data.insert("schema_version".into(), Value::from(SCHEMA_VERSION));
    data.insert("root".into(), Value::from(root.display().to_string()));
    data.insert("generated_at".into(), Value::from(now_isoformat_utc()));
    data.insert("complete".into(), Value::from(false));
    data.insert("files".into(), Value::Array(Vec::new()));
    data.insert("counts".into(), Value::Object(Map::new()));
    data.insert("limits_reached".into(), Value::Array(Vec::new()));
    data.insert("errors".into(), Value::Array(Vec::new()));

    fn save(data: &mut Map<String, Value>, result: &StageResult, manifest: &Path) -> GtResult<()> {
        data.insert(
            "counts".into(),
            json_obj(vec![
                ("files", Value::from(result.files)),
                ("units", Value::from(result.units)),
                ("unknown_units", Value::from(result.unknown_units)),
                ("review", Value::from(result.review)),
                ("bytes", Value::from(result.bytes)),
            ]),
        );
        data.insert(
            "limits_reached".into(),
            Value::Array(
                result
                    .limits_reached
                    .iter()
                    .cloned()
                    .map(Value::from)
                    .collect(),
            ),
        );
        data.insert("errors".into(), Value::Array(result.errors.clone()));
        let text = json_dumps(&Value::Object(data.clone()), &JsonOpts::ascii_indent2()) + "\n";
        replace_atomic(manifest, move |tmp| {
            std::fs::write(tmp, text.as_bytes()).map_err(|e| io_err(e, tmp))
        })
    }

    // Hilangkan klaim lengkap lama SEBELUM file pertama diganti.
    save(&mut data, &result, &manifest)?;
    // container -> None placeholder while opening, cached error, or archive.
    let mut archives: HashMap<String, Option<Result<ArchiveKind, GtError>>> = HashMap::new();
    for item in &plan {
        let boundary = if result.files >= limits.max_files {
            Some("max_files")
        } else if item.size > limits.max_file_bytes {
            Some("max_file_bytes")
        } else if result.bytes.saturating_add(item.size) > limits.max_total_bytes {
            Some("max_total_bytes")
        } else {
            None
        };
        if let Some(boundary) = boundary {
            result.limits_reached.push(boundary.into());
            break;
        }
        let target = safe_join(&dest, &item.staged)?;
        check_path_aliases(&[
            ("sumber".into(), item.source.clone()),
            ("hasil".into(), target.clone()),
            ("manifest".into(), manifest.clone()),
        ])?;
        let expected_hash = Rc::new(RefCell::new(String::new()));
        let reading_source = Rc::new(Cell::new(false));
        let write_result = {
            let expected_hash = Rc::clone(&expected_hash);
            let reading_source = Rc::clone(&reading_source);
            let source = item.source.clone();
            let container = item.container.clone();
            let rel = item.rel.clone();
            let size = item.size;
            let archives_ref = &mut archives;
            replace_atomic(&target, move |tmp| {
                write_staged(
                    archives_ref,
                    &source,
                    container.as_deref(),
                    &rel,
                    size,
                    tmp,
                    &expected_hash,
                    &reading_source,
                )
            })
        };
        if let Err(exc) = write_result {
            // Error tujuan/replace tetap fatal; hanya kegagalan sumber boleh dilewati.
            if !reading_source.get() {
                return Err(exc);
            }
            if let Some(container) = &item.container {
                if matches!(archives.get(container), Some(None)) {
                    archives.insert(container.clone(), Some(Err(exc.clone())));
                }
            }
            result.errors.push(json_obj(vec![
                ("rel_path", Value::from(item.rel.clone())),
                (
                    "container",
                    item.container.clone().map_or(Value::Null, Value::from),
                ),
                ("error", Value::from(exc.0)),
            ]));
            save(&mut data, &result, &manifest)?;
            continue;
        }
        let expected_hash = expected_hash.borrow().clone();
        let (target_size, target_hash) = hash_file(&target)?;
        if target_size != item.size || target_hash != expected_hash {
            return Err(GtError::new(format!(
                "verifikasi ukuran/sha256 hasil gagal: {}",
                item.staged
            )));
        }
        if let Some(Value::Array(files)) = data.get_mut("files") {
            files.push(json_obj(vec![
                ("rel_path", Value::from(item.rel.clone())),
                (
                    "container",
                    item.container.clone().map_or(Value::Null, Value::from),
                ),
                ("staged_path", Value::from(item.staged.clone())),
                (
                    "adapter_id",
                    item.candidate
                        .get("adapter_id")
                        .cloned()
                        .unwrap_or(Value::Null),
                ),
                (
                    "n_entries",
                    item.candidate
                        .get("n_entries")
                        .cloned()
                        .unwrap_or(Value::Null),
                ),
                ("sha256", Value::from(expected_hash)),
                ("bytes", Value::from(item.size)),
                (
                    "review",
                    Value::from(item.candidate.get("review").map(py_truthy).unwrap_or(false)),
                ),
            ]));
        }
        result.files += 1;
        let n_entries = item.candidate.get("n_entries");
        result.units += int_value(n_entries).unwrap_or(0);
        if matches!(n_entries, None | Some(Value::Null)) {
            result.unknown_units += 1;
        }
        if item.candidate.get("review").map(py_truthy).unwrap_or(false) {
            result.review += 1;
        }
        result.bytes += item.size;
        save(&mut data, &result, &manifest)?;
    }
    // Lengkap berarti antrean selesai; errors menyebut file yang tidak ikut di files.
    result.complete = result.limits_reached.is_empty();
    data.insert("complete".into(), Value::from(result.complete));
    save(&mut data, &result, &manifest)?;
    result.elapsed_seconds = round6(start.elapsed().as_secs_f64());
    Ok(result)
}

fn hash_file(path: &Path) -> GtResult<(i64, String)> {
    let mut handle = std::fs::File::open(path).map_err(|e| io_err(e, path))?;
    let mut sha = Sha256::new();
    let mut total: i64 = 0;
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = handle.read(&mut buf).map_err(|e| io_err(e, path))?;
        if n == 0 {
            break;
        }
        total += n as i64;
        sha.update(&buf[..n]);
    }
    // Python compares target.stat().st_size separately; total read is the
    // same value unless the file changed mid-read (then hash also differs).
    Ok((total, format!("{:x}", sha.finalize())))
}

#[allow(clippy::too_many_arguments)]
fn write_staged(
    archives: &mut HashMap<String, Option<Result<ArchiveKind, GtError>>>,
    source: &Path,
    container: Option<&str>,
    rel: &str,
    size: i64,
    tmp: &Path,
    expected_hash: &Rc<RefCell<String>>,
    reading_source: &Rc<Cell<bool>>,
) -> GtResult<()> {
    let mut sha = Sha256::new();
    let mut written: i64 = 0;
    reading_source.set(true);
    let mut stream: Box<dyn Read> = match container {
        None => Box::new(std::fs::File::open(source).map_err(|e| io_err(e, source))?),
        Some(container) => {
            if !archives.contains_key(container) {
                archives.insert(container.to_string(), None);
                let magic = {
                    let mut probe = std::fs::File::open(source).map_err(|e| io_err(e, source))?;
                    let mut buf = [0u8; 4];
                    let n = probe.read(&mut buf).map_err(|e| io_err(e, source))?;
                    buf[..n].to_vec()
                };
                let kind = if magic.as_slice() == b"BTDX" {
                    let mut entries = indexmap::IndexMap::new();
                    for entry in ba2::list_entries(source)? {
                        entries.insert(entry.name.replace('\\', "/"), entry);
                    }
                    ArchiveKind::Ba2(entries)
                } else {
                    let mut archive = zip_open(source)?;
                    let mut entries = indexmap::IndexMap::new();
                    for meta in zip_entries(&mut archive)? {
                        entries.insert(meta.name, (meta.index, meta.file_size));
                    }
                    ArchiveKind::Zip(archive, entries)
                };
                archives.insert(container.to_string(), Some(Ok(kind)));
            }
            match archives.get_mut(container) {
                Some(Some(Err(exc))) => return Err(exc.clone()),
                Some(Some(Ok(ArchiveKind::Ba2(entries)))) => {
                    let Some(entry) = entries.get(rel).cloned() else {
                        return Err(GtError::new(format!(
                            "entri container tidak ditemukan: {container}::{rel}"
                        )));
                    };
                    let actual = entry.unpacked_size as i64;
                    if actual != size {
                        return Err(GtError::new(format!(
                            "ukuran sumber berubah sejak scan: {rel}"
                        )));
                    }
                    Box::new(std::io::Cursor::new(ba2::read_entry(source, &entry)?))
                }
                Some(Some(Ok(ArchiveKind::Zip(archive, entries)))) => {
                    let Some(&(index, actual)) = entries.get(rel) else {
                        return Err(GtError::new(format!(
                            "entri container tidak ditemukan: {container}::{rel}"
                        )));
                    };
                    if actual != size {
                        return Err(GtError::new(format!(
                            "ukuran sumber berubah sejak scan: {rel}"
                        )));
                    }
                    // Entry is read whole (size <= max_file_bytes boundary
                    // already checked); the chunk loop below still applies
                    // Python's written>size / written!=size checks, and
                    // size+1 makes CRC-at-EOF and growth observable.
                    let bytes =
                        zip_read_entry(archive, index, size.saturating_add(1).max(0) as u64, rel)?;
                    Box::new(std::io::Cursor::new(bytes))
                }
                _ => unreachable!("archive placeholder replaced above"),
            }
        }
    };
    reading_source.set(false);
    let mut output = std::fs::File::create(tmp).map_err(|e| io_err(e, tmp))?;
    loop {
        reading_source.set(true);
        let want = (1024 * 1024i64)
            .min(size.saturating_sub(written).saturating_add(1))
            .max(0) as usize;
        let mut buf = vec![0u8; want];
        let n = stream.read(&mut buf).map_err(|e| {
            if container.is_none() {
                io_err(e, source)
            } else {
                GtError::new(py_os_error(&e, None))
            }
        })?;
        if n == 0 {
            break;
        }
        written += n as i64;
        if written > size {
            return Err(GtError::new(format!(
                "ukuran sumber berubah sejak scan: {rel}"
            )));
        }
        sha.update(&buf[..n]);
        reading_source.set(false);
        output.write_all(&buf[..n]).map_err(|e| io_err(e, tmp))?;
    }
    reading_source.set(true);
    if written != size {
        return Err(GtError::new(format!(
            "ukuran sumber berubah sejak scan: {rel}"
        )));
    }
    reading_source.set(false);
    *expected_hash.borrow_mut() = format!("{:x}", sha.finalize());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gtrans-stage-test-{tag}-{}-{}",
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
    fn stage_plain_file_and_manifest() {
        let base = temp_dir("plain");
        let root = base.join("game");
        let dest = base.join("staged");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("english.json"), b"{\"a\": \"Hello\"}").unwrap();
        let report = json!({
            "schema_version": 1,
            "root": root.display().to_string(),
            "inventory_complete": true,
            "candidates": [{
                "rel_path": "english.json", "container": null,
                "adapter_id": "json", "bytes": 14, "n_entries": 1,
                "include": true, "review": false
            }, {
                "rel_path": "other.json", "container": null,
                "adapter_id": "json", "bytes": 3, "n_entries": 1,
                "include": false, "review": false
            }]
        });
        let result = stage_selected(&report, &dest, &StageLimits::default(), false, false).unwrap();
        assert!(result.complete);
        assert_eq!(result.files, 1);
        assert_eq!(result.units, 1);
        assert_eq!(result.bytes, 14);
        let manifest_text = std::fs::read_to_string(dest.join(MANIFEST_NAME)).unwrap();
        assert!(manifest_text.ends_with("}\n"));
        let manifest: Value = serde_json::from_str(&manifest_text).unwrap();
        assert_eq!(manifest.get("complete"), Some(&Value::Bool(true)));
        let staged_path = manifest["files"][0]["staged_path"].as_str().unwrap();
        assert!(staged_path.starts_with("files/") && staged_path.ends_with("/english.json"));
        assert_eq!(
            std::fs::read(dest.join(staged_path)).unwrap(),
            b"{\"a\": \"Hello\"}"
        );
        let keys: Vec<&str> = manifest
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        assert_eq!(
            keys,
            vec![
                "schema_version",
                "root",
                "generated_at",
                "complete",
                "files",
                "counts",
                "limits_reached",
                "errors"
            ]
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn stage_rejects_partial_and_bad_paths() {
        let base = temp_dir("reject");
        let root = base.join("game");
        std::fs::create_dir_all(&root).unwrap();
        let report = json!({
            "schema_version": 1, "root": root.display().to_string(),
            "inventory_complete": false, "candidates": []
        });
        assert_eq!(
            stage_selected(
                &report,
                &base.join("out"),
                &StageLimits::default(),
                false,
                false
            )
            .unwrap_err()
            .0,
            "inventaris scan belum lengkap; ulangi scan atau gunakan allow_partial=True/--allow-partial"
        );
        let report = json!({
            "schema_version": 1, "root": root.display().to_string(),
            "inventory_complete": true,
            "candidates": [{
                "rel_path": "../evil.json", "container": null,
                "adapter_id": "json", "bytes": 1, "n_entries": 1,
                "include": false, "review": false
            }]
        });
        assert_eq!(
            stage_selected(
                &report,
                &base.join("out"),
                &StageLimits::default(),
                false,
                false
            )
            .unwrap_err()
            .0,
            "path relatif tidak aman: '../evil.json'"
        );
        assert_eq!(
            relative(Some(&json!("CON.txt"))).unwrap_err().0,
            "nama atau alias Windows tidak aman: 'CON.txt'"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
