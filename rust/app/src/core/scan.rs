//! Port of gt/scan.py: read-only inventory and bounded unit sampling,
//! without extracting to disk. Report dict key order/values mirror the
//! Python dataclass asdict() exactly (ADR-004).
//!
//! Cross-group APIs as landed: sniff::{detect, sample_unit, TEXT_SUFFIXES,
//! SAMPLE_LIMIT, SAMPLE_SEED}, lang::verdict -> &'static str,
//! ba2::{list_entries -> Vec<Ba2Entry>, read_entry(&Path, &Ba2Entry)},
//! adapters_base::SKIP_DIRS. ZIP entry validation (_entries from
//! gt/adapters/kcd_xml.py) is replicated here on the zip crate because
//! adapters_kcd does not export it; stage.rs reuses these helpers.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::Value;

use super::adapters_base::SKIP_DIRS;
use super::ba2;
use super::lang;
use super::project::{
    bad_rel_value, casefold, is_dir, json_obj, py_repr_str, py_truthy, round6, safe_join,
    safe_read_source, suffix_lower,
};
use super::pycompat::{io_err, now_isoformat_utc, py_os_error, resolve};
use super::sniff;
use super::triage::{classify, provenance, py_is_printable};
use super::types::{GtError, GtResult};

// Caso nyata terbesar 31.799 file; sediakan ruang sekitar tiga kali lipat.
pub const MAX_FILES: i64 = 100_000;
// Kasus nyata 79 BA2; 1.000 mencegah pembukaan arsip tak terbatas.
pub const MAX_CONTAINERS: i64 = 1_000;
// TW3 dengan mod tuntas 10,8 detik; 300 memberi ruang sekitar 28 kali lipat.
pub const MAX_WALK_SECONDS: f64 = 300.0;
// Arsip aset bisa beberapa GB; ini batas metadata, bukan izin membaca seluruh isi.
pub const MAX_CONTAINER_BYTES: i64 = 64 * 1024 * 1024 * 1024;
pub const SCHEMA_VERSION: i64 = 1;
pub const LOCALIZATION_DIRS: &[&str] = &["i18n", "l10n", "localization", "localisation", "strings"];

// 4 KiB cukup untuk magic, akar XML, dan beberapa baris teks.
pub const DETECT_BYTES: usize = 4096;
// Tabel dialog besar bisa puluhan MB; tidak membaca unit tak terbatas.
pub const MAX_SAMPLE_BYTES: i64 = 32 * 1024 * 1024;
// Sekitar delapan unit maksimum; cegah pemindaian seluruh bahasa game besar.
pub const MAX_TOTAL_SAMPLE_BYTES: i64 = 256 * 1024 * 1024;
// Sampel unit dibatasi agar puluhan ribu file kecil tidak mengikat CPU.
pub const MAX_SAMPLED_UNITS: i64 = 2000;
// Preview GUI: maksimum 600 karakter per file, bukan seluruh dialog.
pub const REPORT_SAMPLE_LIMIT: usize = 3;
pub const REPORT_SAMPLE_CHARS: usize = 200;

fn report_samples(samples: &[String]) -> Vec<String> {
    samples
        .iter()
        .take(REPORT_SAMPLE_LIMIT)
        .filter_map(|sample| {
            let cleaned: String = sample
                .chars()
                .take(REPORT_SAMPLE_CHARS)
                .map(|c| if py_is_printable(c) { c } else { ' ' })
                .collect();
            let trimmed = super::pycompat::py_strip(&cleaned);
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScanLimits {
    pub max_files: i64,
    pub max_containers: i64,
    pub max_seconds: f64,
    pub max_container_bytes: i64,
    pub max_sample_bytes: i64,
    pub max_total_sample_bytes: i64,
    pub max_sampled_units: i64,
}

impl Default for ScanLimits {
    fn default() -> Self {
        Self {
            max_files: MAX_FILES,
            max_containers: MAX_CONTAINERS,
            max_seconds: MAX_WALK_SECONDS,
            max_container_bytes: MAX_CONTAINER_BYTES,
            max_sample_bytes: MAX_SAMPLE_BYTES,
            max_total_sample_bytes: MAX_TOTAL_SAMPLE_BYTES,
            max_sampled_units: MAX_SAMPLED_UNITS,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScanReport {
    pub root: String,
    pub generated_at: String,
    pub schema_version: i64,
    pub candidates: Vec<Value>,
    pub skipped: Vec<Value>,
    pub errors: Vec<Value>,
    pub limits_reached: Vec<String>,
    pub files_visited: i64,
    pub containers_opened: i64,
    pub total_bytes: i64,
    pub skipped_count: i64,
    pub skipped_bytes: i64,
    pub uncounted_subtrees: i64,
    pub elapsed_seconds: f64,
    pub sampling_bytes: i64,
    pub sampled_units: i64,
    pub inventory_complete: bool,
}

impl ScanReport {
    fn new(root: String, generated_at: String) -> Self {
        Self {
            root,
            generated_at,
            schema_version: SCHEMA_VERSION,
            candidates: Vec::new(),
            skipped: Vec::new(),
            errors: Vec::new(),
            limits_reached: Vec::new(),
            files_visited: 0,
            containers_opened: 0,
            total_bytes: 0,
            skipped_count: 0,
            skipped_bytes: 0,
            uncounted_subtrees: 0,
            elapsed_seconds: 0.0,
            sampling_bytes: 0,
            sampled_units: 0,
            inventory_complete: true,
        }
    }

    /// dataclasses.asdict() field order.
    pub fn to_dict(&self) -> Value {
        json_obj(vec![
            ("root", Value::from(self.root.clone())),
            ("generated_at", Value::from(self.generated_at.clone())),
            ("schema_version", Value::from(self.schema_version)),
            ("candidates", Value::Array(self.candidates.clone())),
            ("skipped", Value::Array(self.skipped.clone())),
            ("errors", Value::Array(self.errors.clone())),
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
            ("files_visited", Value::from(self.files_visited)),
            ("containers_opened", Value::from(self.containers_opened)),
            ("total_bytes", Value::from(self.total_bytes)),
            ("skipped_count", Value::from(self.skipped_count)),
            ("skipped_bytes", Value::from(self.skipped_bytes)),
            ("uncounted_subtrees", Value::from(self.uncounted_subtrees)),
            ("elapsed_seconds", Value::from(self.elapsed_seconds)),
            ("sampling_bytes", Value::from(self.sampling_bytes)),
            ("sampled_units", Value::from(self.sampled_units)),
            ("inventory_complete", Value::from(self.inventory_complete)),
        ])
    }
}

// ---------------------------------------------------------------------------
// ZIP helpers replicating gt/adapters/kcd_xml.py _entries validation.
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(crate) struct ZipEntryMeta {
    pub index: usize,
    pub name: String, // backslashes normalized to "/"
    pub file_size: i64,
    pub is_dir: bool,
}

pub(crate) fn zip_open(path: &Path) -> GtResult<zip::ZipArchive<std::fs::File>> {
    let file = std::fs::File::open(path).map_err(|e| io_err(e, path))?;
    zip::ZipArchive::new(file).map_err(|e| match e {
        zip::result::ZipError::Io(io) => io_err(io, path),
        // zipfile.BadZipFile default message; rarer central-directory
        // variants ("Bad magic number...") are not distinguished (gap).
        _ => GtError::new("File is not a zip file"),
    })
}

pub(crate) fn zip_entries(
    archive: &mut zip::ZipArchive<std::fs::File>,
) -> GtResult<Vec<ZipEntryMeta>> {
    // scripts.zip DST (data\databundles) punya 4133 entri.
    const MAX_ENTRIES: usize = 16384;
    const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
    const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
    if archive.len() > MAX_ENTRIES {
        return Err(GtError::new("jumlah entri ZIP melewati batas"));
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut total: u64 = 0;
    let mut out = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let file = archive.by_index(index).map_err(|e| match e {
            zip::result::ZipError::Io(io) => GtError::new(py_os_error(&io, None)),
            _ => GtError::new("File is not a zip file"),
        })?;
        let orig = String::from_utf8_lossy(file.name_raw()).into_owned();
        let filename = file.name().to_string();
        let name = filename.replace('\\', "/");
        let control = orig
            .chars()
            .any(|c| matches!(c, '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'));
        if name.is_empty()
            || name.starts_with('/')
            || name.contains(':')
            || name.split('/').any(|part| part == "..")
            || control
            || orig != filename
        {
            return Err(GtError::new(format!(
                "nama entri ZIP tidak aman: {}",
                py_repr_str(&orig)
            )));
        }
        if !seen.insert(name.clone()) {
            return Err(GtError::new(format!("nama entri ZIP duplikat: {name}")));
        }
        total += file.size();
        if file.size() > MAX_ENTRY_BYTES || total > MAX_TOTAL_BYTES {
            return Err(GtError::new("ukuran dekompresi ZIP melewati batas"));
        }
        if !matches!(
            file.compression(),
            zip::CompressionMethod::Stored | zip::CompressionMethod::Deflated
        ) {
            return Err(GtError::new(format!(
                "enkripsi atau kompresi ZIP tidak didukung: {name}"
            )));
        }
        out.push(ZipEntryMeta {
            index,
            name,
            file_size: file.size() as i64,
            is_dir: file.is_dir(),
        });
    }
    Ok(out)
}

pub(crate) fn zip_read_entry(
    archive: &mut zip::ZipArchive<std::fs::File>,
    index: usize,
    maximum: u64,
    name: &str,
) -> GtResult<Vec<u8>> {
    let mut file = archive.by_index(index).map_err(|e| match e {
        zip::result::ZipError::Io(io) => GtError::new(py_os_error(&io, None)),
        _ => GtError::new("File is not a zip file"),
    })?;
    let mut data = Vec::new();
    file.by_ref()
        .take(maximum)
        .read_to_end(&mut data)
        .map_err(|e| {
            if e.to_string().to_lowercase().contains("crc") {
                GtError::new(format!("Bad CRC-32 for file {}", py_repr_str(name)))
            } else {
                GtError::new(py_os_error(&e, None))
            }
        })?;
    Ok(data)
}

/// Python type(exc).__name__ inferred from the GtError message text.
fn error_type_name(message: &str) -> &'static str {
    if message.starts_with("Symlink loop") {
        return "RuntimeError";
    }
    if message.starts_with("File is not a zip file") || message.starts_with("Bad CRC-32") {
        return "BadZipFile";
    }
    if let Some(rest) = message.strip_prefix("[Errno ") {
        let errno: i32 = rest
            .split(']')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        return match errno {
            2 => "FileNotFoundError",
            13 => "PermissionError",
            17 => "FileExistsError",
            20 => "NotADirectoryError",
            21 => "IsADirectoryError",
            _ => "OSError",
        };
    }
    "ValueError"
}

struct Scanner<'a> {
    report: ScanReport,
    limits: &'a ScanLimits,
    start: Instant,
    stopped: bool,
}

impl Scanner<'_> {
    fn expired(&mut self) -> bool {
        if self.start.elapsed().as_secs_f64() >= self.limits.max_seconds {
            if !self
                .report
                .limits_reached
                .iter()
                .any(|l| l == "max_seconds")
            {
                self.report.limits_reached.push("max_seconds".into());
            }
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn skip(
        &mut self,
        rel: &str,
        size: i64,
        reason: &str,
        container: Option<&str>,
        samples: Option<&[String]>,
        reason_code: &str,
        role: &str,
    ) {
        let mut pairs = vec![
            ("rel_path", Value::from(rel)),
            ("container", container.map_or(Value::Null, Value::from)),
            ("bytes", Value::from(size)),
            ("reason", Value::from(reason)),
            ("role", Value::from(role)),
            ("reason_code", Value::from(reason_code)),
        ];
        if let Some(samples) = samples {
            if !samples.is_empty() {
                pairs.push((
                    "samples",
                    Value::Array(
                        report_samples(samples)
                            .into_iter()
                            .map(Value::from)
                            .collect(),
                    ),
                ));
            }
        }
        self.report.skipped.push(json_obj(pairs));
        self.report.skipped_count += 1;
        self.report.skipped_bytes += size;
    }

    fn candidate(
        &mut self,
        rel: &str,
        size: i64,
        container: Option<&str>,
        outside_root: bool,
        read: &mut dyn FnMut(u64) -> GtResult<Vec<u8>>,
    ) {
        if lang::verdict(rel, container) == "drop" {
            self.skip(
                rel,
                size,
                "Marker bahasa lain pada jalur; hanya sumber English yang diambil.",
                container,
                None,
                "other_language",
                "excluded",
            );
            return;
        }
        if provenance(rel) == "engine" || provenance(container.unwrap_or("")) == "engine" {
            self.skip(
                rel,
                size,
                "Paket lokalisasi perkakas engine, bukan teks pemain.",
                container,
                None,
                "engine_tooling",
                "excluded",
            );
            return;
        }
        let mut adapter: Option<String> = None;
        let mut count: Option<i64> = None;
        let mut stats = Value::Object(serde_json::Map::new());
        let mut samples: Vec<String> = Vec::new();
        let mut source_samples: Vec<String> = Vec::new();
        let mut reason = String::new();
        // File .lua mayoritas kode biasa (mis. scripts.zip DST); cek head dulu
        // sebelum menghitung budget sampel supaya file lain tidak kehabisan jatah.
        // Hanya untuk file dalam batas max_sample_bytes; yang lebih besar ikut alur budget lama.
        if suffix_lower(rel) == ".lua" && size <= self.limits.max_sample_bytes {
            if let Ok(data) = read(DETECT_BYTES as u64) {
                let head = &data[..data.len().min(DETECT_BYTES)];
                if sniff::detect(rel, head, size.max(0) as u64).as_deref() != Some("lua") {
                    self.skip(
                        rel,
                        size,
                        "Bukti isi tidak cocok format adapter.",
                        container,
                        None,
                        "unsupported_format",
                        "excluded",
                    );
                    return;
                }
            }
        }
        let budget: Option<&str> = if size > self.limits.max_sample_bytes {
            Some("max_sample_bytes")
        } else if self.report.sampled_units >= self.limits.max_sampled_units {
            Some("max_sampled_units")
        } else if self.report.sampling_bytes.saturating_add(size)
            > self.limits.max_total_sample_bytes
        {
            Some("max_total_sample_bytes")
        } else if self.expired() {
            self.stopped = true;
            Some("max_seconds")
        } else {
            None
        };
        if let Some(budget) = budget {
            if !self.report.limits_reached.iter().any(|l| l == budget) {
                self.report.limits_reached.push(budget.into());
            }
            reason = format!("Isi belum diperiksa karena batas {budget}; format belum diketahui.");
        } else {
            // Satu pembacaan terbatas: header deteksi merupakan bagian byte sampel.
            self.report.sampling_bytes += size;
            self.report.sampled_units += 1;
            match read(self.limits.max_sample_bytes.max(0) as u64) {
                Ok(data) => {
                    let head = &data[..data.len().min(DETECT_BYTES)];
                    adapter = sniff::detect(rel, head, size.max(0) as u64);
                    match &adapter {
                        None => {
                            self.skip(
                                rel,
                                size,
                                "Bukti isi tidak cocok format adapter.",
                                container,
                                None,
                                "unsupported_format",
                                "excluded",
                            );
                            return;
                        }
                        Some(adapter_id) => {
                            let (found_samples, n, found_stats) = sniff::sample_unit(
                                adapter_id,
                                rel,
                                &data,
                                sniff::SAMPLE_LIMIT,
                                sniff::SAMPLE_SEED,
                                &mut source_samples,
                            );
                            samples = found_samples;
                            stats = found_stats;
                            if stats.get("status")
                                == Some(&Value::String("no_source_column".into()))
                            {
                                self.skip(
                                    rel,
                                    size,
                                    "Tabel CSV tanpa kolom sumber teks.",
                                    container,
                                    None,
                                    "no_source_column",
                                    "excluded",
                                );
                                return;
                            }
                            let stats_empty = match &stats {
                                Value::Object(map) => map.is_empty(),
                                _ => false,
                            };
                            if stats_empty {
                                reason = "Format dikenali dari isi tetapi unit gagal diparse atau parser sampel belum mendukungnya; perlu ditinjau.".into();
                            } else if n == 0 {
                                self.skip(
                                    rel,
                                    size,
                                    "Format cocok tetapi unit terbaca tanpa entri teks.",
                                    container,
                                    Some(&source_samples),
                                    "empty_source",
                                    "excluded",
                                );
                                return;
                            } else {
                                count = Some(n as i64);
                            }
                        }
                    }
                }
                Err(exc) => {
                    self.report.errors.push(json_obj(vec![
                        ("rel_path", Value::from(rel)),
                        ("container", container.map_or(Value::Null, Value::from)),
                        ("error", Value::from(exc.0.clone())),
                    ]));
                    reason = format!(
                        "Isi gagal dibaca ({}); perlu ditinjau.",
                        error_type_name(&exc.0)
                    );
                }
            }
        }
        let Some(adapter_id) = adapter else {
            self.skip(
                rel,
                size,
                &reason.clone(),
                container,
                None,
                if budget.is_some() {
                    "not_checked"
                } else {
                    "read_error"
                },
                if budget.is_some() {
                    "unresolved"
                } else {
                    "excluded"
                },
            );
            return;
        };
        let verdict = if reason.is_empty() {
            let mut input = serde_json::Map::new();
            input.insert("rel_path".into(), Value::from(rel));
            input.insert(
                "samples".into(),
                Value::Array(samples.iter().cloned().map(Value::from).collect()),
            );
            input.insert("n_entries".into(), Value::from(count.unwrap_or(0)));
            if let Value::Object(map) = &stats {
                for (k, v) in map {
                    input.insert(k.clone(), v.clone());
                }
            }
            Some(classify(&Value::Object(input)))
        } else {
            None
        };
        let include = verdict.as_ref().map(|v| v.include).unwrap_or(false);
        let review = verdict.as_ref().map(|v| v.review).unwrap_or(true);
        let mut role = if include { "supplemental" } else { "excluded" };
        let mut reason_code = if include {
            if review {
                "mixed_content"
            } else {
                "recommended"
            }
        } else {
            "technical_content"
        };
        if !reason.is_empty() {
            role = "unresolved";
            reason_code = "parse_failed";
        } else if include
            && !review
            && stats.get("parsed").map(py_truthy).unwrap_or(false)
            && count.map(|c| c != 0).unwrap_or(false)
            && (matches!(
                adapter_id.as_str(),
                "w3strings" | "f4_strings" | "locres" | "larian_contentlist" | "kcd_xml" | "po"
            ) || (matches!(adapter_id.as_str(), "json" | "csv" | "lua")
                && [rel, container.unwrap_or("")].iter().any(|p| {
                    let parts: Vec<&str> = p.split('\\').flat_map(|s| s.split('/')).collect();
                    parts[..parts.len().saturating_sub(1)]
                        .iter()
                        .any(|part| LOCALIZATION_DIRS.contains(&casefold(part).as_str()))
                })))
        {
            role = "primary";
        }
        let verdict_reason = verdict
            .as_ref()
            .map(|v| v.reason.clone())
            .unwrap_or_default();
        let full_reason = format!(
            "{}{}",
            if reason.is_empty() {
                verdict_reason.clone()
            } else {
                reason.clone()
            },
            if outside_root {
                " Sumber tautan file di luar root; impor baca-saja."
            } else {
                ""
            }
        );
        self.report.candidates.push(json_obj(vec![
            ("rel_path", Value::from(rel)),
            ("container", container.map_or(Value::Null, Value::from)),
            ("adapter_id", Value::from(adapter_id)),
            ("n_entries", count.map_or(Value::Null, Value::from)),
            ("stats", stats),
            ("bytes", Value::from(size)),
            ("include", Value::from(include)),
            ("role", Value::from(role)),
            ("reason_code", Value::from(reason_code)),
            ("review", Value::from(review)),
            ("reason", Value::from(full_reason)),
            (
                "samples",
                Value::Array(
                    report_samples(&source_samples)
                        .into_iter()
                        .map(Value::from)
                        .collect(),
                ),
            ),
        ]));
        if reason.is_empty() {
            if let Some(verdict) = &verdict {
                if !verdict.include {
                    let verdict_reason = verdict.reason.clone();
                    self.skip(
                        rel,
                        size,
                        &verdict_reason,
                        container,
                        Some(&source_samples),
                        reason_code,
                        "excluded",
                    );
                }
            }
        }
    }
}

/// Deteksi isi dan triase sampel terbatas tanpa menulis ke sumber.
pub fn scan_game(root: &Path, limits: &ScanLimits) -> GtResult<ScanReport> {
    let root = resolve(root);
    if !is_dir(&root) {
        return Err(GtError::new(format!(
            "folder game tidak ada: {}",
            root.display()
        )));
    }
    if limits.max_files < 0
        || limits.max_containers < 0
        || limits.max_seconds < 0.0
        || limits.max_container_bytes < 0
        || limits.max_sample_bytes < 0
        || limits.max_total_sample_bytes < 0
        || limits.max_sampled_units < 0
    {
        return Err(GtError::new("batas biaya tidak boleh negatif"));
    }
    let mut scanner = Scanner {
        report: ScanReport::new(root.display().to_string(), now_isoformat_utc()),
        limits,
        start: Instant::now(),
        stopped: false,
    };

    // heapq of (priority, rel, folder): pop smallest priority, then rel.
    let mut stack: BinaryHeap<Reverse<(i64, String, PathBuf)>> = BinaryHeap::new();
    stack.push(Reverse((-1, String::new(), root.clone())));
    while let Some(Reverse((priority, _, folder))) = stack.pop() {
        if scanner.stopped {
            break;
        }
        let entries = match std::fs::read_dir(&folder) {
            Ok(read_dir) => {
                let mut collected = Vec::new();
                let mut failure: Option<std::io::Error> = None;
                for entry in read_dir {
                    match entry {
                        Ok(entry) => collected.push(entry),
                        Err(e) => {
                            failure = Some(e);
                            break;
                        }
                    }
                }
                match failure {
                    Some(e) => Err(e),
                    None => Ok(collected),
                }
            }
            Err(e) => Err(e),
        };
        let mut entries = match entries {
            Ok(entries) => entries,
            Err(e) => {
                let rel = folder
                    .strip_prefix(&root)
                    .map(|r| {
                        if r.as_os_str().is_empty() {
                            ".".to_string()
                        } else {
                            r.components()
                                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                                .collect::<Vec<_>>()
                                .join("/")
                        }
                    })
                    .unwrap_or_else(|_| folder.display().to_string());
                scanner.report.errors.push(json_obj(vec![
                    ("rel_path", Value::from(rel)),
                    ("error", Value::from(py_os_error(&e, Some(&folder)))),
                ]));
                continue;
            }
        };
        entries.sort_by(|a, b| {
            let (an, bn) = (
                a.file_name().to_string_lossy().into_owned(),
                b.file_name().to_string_lossy().into_owned(),
            );
            (casefold(&an), an).cmp(&(casefold(&bn), bn))
        });
        for entry in &entries {
            if scanner.expired() {
                scanner.stopped = true;
                break;
            }
            let path = entry.path();
            let rel = path
                .strip_prefix(&root)
                .map(|r| {
                    r.components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/")
                })
                .unwrap_or_else(|_| path.display().to_string());
            let mut size: i64 = 0;
            let result = process_entry(
                &mut scanner,
                &root,
                entry,
                &path,
                &rel,
                priority,
                &mut stack,
                &mut size,
            );
            if let Err(exc) = result {
                scanner.report.errors.push(json_obj(vec![
                    ("rel_path", Value::from(rel.clone())),
                    ("error", Value::from(exc.0)),
                ]));
                scanner.skip(
                    &rel,
                    size,
                    "File gagal diperiksa; lihat error.",
                    None,
                    None,
                    "read_error",
                    "excluded",
                );
            }
            if scanner.stopped {
                break;
            }
        }
    }
    // Byte terlewati memisahkan ukuran entri logis dari ukuran container di total_bytes.
    scanner.report.elapsed_seconds = round6(scanner.start.elapsed().as_secs_f64());
    scanner.report.inventory_complete = !scanner.stopped;
    Ok(scanner.report)
}

#[allow(clippy::too_many_arguments)]
fn process_entry(
    scanner: &mut Scanner,
    root: &Path,
    entry: &std::fs::DirEntry,
    path: &Path,
    rel: &str,
    priority: i64,
    stack: &mut BinaryHeap<Reverse<(i64, String, PathBuf)>>,
    size_out: &mut i64,
) -> GtResult<()> {
    let limits = scanner.limits;
    let file_type = entry.file_type().map_err(|e| io_err(e, path))?;
    let lstat = entry.metadata().map_err(|e| io_err(e, path))?;
    let mut path = path.to_path_buf();
    let mut stat_len = lstat.len() as i64;
    let mut is_dir_entry = file_type.is_dir();
    #[cfg(windows)]
    let reparse_dir = {
        use std::os::windows::fs::MetadataExt;
        is_dir_entry && lstat.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse_dir = false;
    if file_type.is_symlink() || reparse_dir {
        is_dir_entry = path.metadata().map(|m| m.is_dir()).unwrap_or(false);
        if is_dir_entry {
            scanner.report.uncounted_subtrees += 1;
            scanner.skip(
                rel,
                0,
                "Tautan dilewati; target tidak ditelusuri.",
                None,
                None,
                "link_skipped",
                "excluded",
            );
            return Ok(());
        }
        if scanner.report.files_visited >= limits.max_files {
            scanner.report.limits_reached.push("max_files".into());
            scanner.stopped = true;
            return Ok(());
        }
        match safe_read_source(root, rel).and_then(|target| {
            let len = target.metadata().map_err(|e| io_err(e, &target))?.len();
            Ok((target, len))
        }) {
            Ok((target, len)) => {
                path = target;
                stat_len = len as i64;
            }
            Err(exc) => {
                if scanner.report.files_visited >= limits.max_files {
                    scanner.report.limits_reached.push("max_files".into());
                    scanner.stopped = true;
                    return Ok(());
                }
                scanner.report.files_visited += 1;
                let reason = format!(
                    "Target tautan gagal dibaca ({}): {}",
                    error_type_name(&exc.0),
                    exc.0
                );
                scanner.skip(rel, 0, &reason, None, None, "link_skipped", "excluded");
                return Ok(());
            }
        }
    } else {
        safe_join(root, rel)?;
    }
    if is_dir_entry {
        let name = entry.file_name().to_string_lossy().into_owned();
        if SKIP_DIRS.contains(&name.as_str()) {
            scanner.skip(
                rel,
                0,
                "Folder SKIP_DIRS; jumlah dan byte isi tidak dihitung.",
                None,
                None,
                "skip_dir",
                "excluded",
            );
            scanner.report.uncounted_subtrees += 1;
        } else {
            let folded = casefold(&name);
            let own_priority =
                if LOCALIZATION_DIRS.contains(&folded.as_str()) || folded == "content" {
                    0
                } else if folded == "data" || folded == "mods" {
                    1
                } else if matches!(
                    folded.as_str(),
                    "tools" | "bin" | "redist" | "_commonredist" | "directx"
                ) {
                    3
                } else {
                    2
                };
            stack.push(Reverse((priority.max(own_priority), rel.to_string(), path)));
        }
        return Ok(());
    }
    if !file_type.is_symlink() && !file_type.is_file() {
        scanner.skip(
            rel,
            0,
            "Bukan file biasa.",
            None,
            None,
            "not_regular_file",
            "excluded",
        );
        return Ok(());
    }
    if scanner.report.files_visited >= limits.max_files {
        scanner.report.limits_reached.push("max_files".into());
        scanner.stopped = true;
        return Ok(());
    }
    let size = stat_len;
    *size_out = size;
    scanner.report.files_visited += 1;
    scanner.report.total_bytes += size;
    let suffix = suffix_lower(rel);
    // Empat byte cukup untuk ZIP tanpa membaca footer file aset besar.
    let magic = {
        let mut handle = std::fs::File::open(&path).map_err(|e| io_err(e, &path))?;
        let mut buf = [0u8; 4];
        let n = handle.read(&mut buf).map_err(|e| io_err(e, &path))?;
        buf[..n].to_vec()
    };
    let is_zip = magic.as_slice() == b"PK\x03\x04"
        || magic.as_slice() == b"PK\x05\x06"
        || magic.as_slice() == b"PK\x07\x08";
    let is_ba2 = suffix == ".ba2" || magic.as_slice() == b"BTDX";
    let outside_root = !path.starts_with(root);
    if !(is_zip || is_ba2) {
        if sniff::TEXT_SUFFIXES.contains(&suffix.as_str()) || suffix == ".dat" || suffix == ".bin" {
            let read_path = path.clone();
            let read_magic = magic.clone();
            scanner.candidate(rel, size, None, outside_root, &mut |maximum| {
                let mut handle =
                    std::fs::File::open(&read_path).map_err(|e| io_err(e, &read_path))?;
                handle
                    .seek(SeekFrom::Start(read_magic.len() as u64))
                    .map_err(|e| io_err(e, &read_path))?;
                let mut data = read_magic.clone();
                handle
                    .take(maximum.saturating_sub(read_magic.len() as u64))
                    .read_to_end(&mut data)
                    .map_err(|e| io_err(e, &read_path))?;
                Ok(data)
            });
        } else {
            scanner.skip(
                rel,
                size,
                "Format belum didukung adapter.",
                None,
                None,
                "unsupported_format",
                "excluded",
            );
        }
        return Ok(());
    }
    if size > limits.max_container_bytes {
        scanner.skip(
            rel,
            size,
            "Ukuran container melewati batas biaya.",
            None,
            None,
            "not_checked",
            "unresolved",
        );
        scanner
            .report
            .limits_reached
            .push("max_container_bytes".into());
        scanner.stopped = true;
        return Ok(());
    }
    if scanner.report.containers_opened >= limits.max_containers {
        scanner.skip(
            rel,
            size,
            "Jumlah container mencapai batas biaya.",
            None,
            None,
            "not_checked",
            "unresolved",
        );
        scanner.report.limits_reached.push("max_containers".into());
        scanner.stopped = true;
        return Ok(());
    }
    scanner.report.containers_opened += 1;
    let mut contents: Vec<ba2::Ba2Entry> = Vec::new();
    if is_zip {
        let mut archive = zip_open(&path)?;
        let infos: Vec<ZipEntryMeta> = zip_entries(&mut archive)?
            .into_iter()
            .filter(|info| !info.is_dir)
            .collect();
        for info in &infos {
            if scanner.expired() {
                scanner.stopped = true;
                break;
            }
            let name = info.name.clone();
            if sniff::TEXT_SUFFIXES.contains(&suffix_lower(&name).as_str()) {
                let index = info.index;
                let entry_name = name.clone();
                scanner.candidate(
                    &name,
                    info.file_size,
                    Some(rel),
                    outside_root,
                    &mut |maximum| zip_read_entry(&mut archive, index, maximum, &entry_name),
                );
            } else {
                scanner.skip(
                    &name,
                    info.file_size,
                    "Format belum didukung adapter.",
                    Some(rel),
                    None,
                    "unsupported_format",
                    "excluded",
                );
            }
        }
    } else {
        contents = ba2::list_entries(&path)?;
    }
    if contents.is_empty() && !is_zip {
        scanner.skip(
            rel,
            size,
            "Container tanpa entri teks terdaftar (kosong atau format aset khusus).",
            None,
            None,
            "container_empty",
            "excluded",
        );
    }
    if scanner.expired() {
        scanner.skip(
            rel,
            size,
            "Batas waktu tercapai setelah membaca daftar isi; entri belum ditriase.",
            None,
            None,
            "not_checked",
            "unresolved",
        );
        scanner.stopped = true;
        return Ok(());
    }
    // Guard ZIP dipakai ulang di atas; BA2 hanya nama/ukuran metadata.
    for item in &contents {
        if scanner.expired() {
            scanner.stopped = true;
            break;
        }
        let name = item.name.as_str();
        let unpacked = item.unpacked_size as i64;
        if bad_rel_value(name) {
            return Err(GtError::new(format!(
                "nama entri container tidak aman: {}",
                py_repr_str(name)
            )));
        }
        let normalized = name.replace('\\', "/");
        if sniff::TEXT_SUFFIXES.contains(&suffix_lower(&normalized).as_str()) {
            let item = item.clone();
            let container_path = path.clone();
            scanner.candidate(
                &normalized,
                unpacked,
                Some(rel),
                outside_root,
                &mut |_maximum| ba2::read_entry(&container_path, &item),
            );
        } else {
            scanner.skip(
                &normalized,
                unpacked,
                "Format belum didukung adapter.",
                Some(rel),
                None,
                "unsupported_format",
                "excluded",
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gtrans-scan-test-{tag}-{}-{}",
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
    fn scan_empty_and_unsupported() {
        let dir = temp_dir("empty");
        let report = scan_game(&dir, &ScanLimits::default()).unwrap();
        assert_eq!(report.files_visited, 0);
        assert!(report.inventory_complete);
        assert!(report.candidates.is_empty());
        let dict = report.to_dict();
        let keys: Vec<&str> = dict
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        assert_eq!(
            keys,
            vec![
                "root",
                "generated_at",
                "schema_version",
                "candidates",
                "skipped",
                "errors",
                "limits_reached",
                "files_visited",
                "containers_opened",
                "total_bytes",
                "skipped_count",
                "skipped_bytes",
                "uncounted_subtrees",
                "elapsed_seconds",
                "sampling_bytes",
                "sampled_units",
                "inventory_complete"
            ]
        );
        std::fs::write(dir.join("texture.dds"), b"DDS ").unwrap();
        let report = scan_game(&dir, &ScanLimits::default()).unwrap();
        assert_eq!(report.files_visited, 1);
        assert_eq!(report.skipped_count, 1);
        assert_eq!(
            report.skipped[0].get("reason").and_then(Value::as_str),
            Some("Format belum didukung adapter.")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_missing_root_and_negative_limits() {
        let dir = temp_dir("missing");
        let missing = dir.join("nope");
        assert_eq!(
            scan_game(&missing, &ScanLimits::default()).unwrap_err().0,
            format!("folder game tidak ada: {}", resolve(&missing).display())
        );
        let limits = ScanLimits {
            max_files: -1,
            ..ScanLimits::default()
        };
        assert_eq!(
            scan_game(&dir, &limits).unwrap_err().0,
            "batas biaya tidak boleh negatif"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_lua_candidates_do_not_burn_budget() {
        let dir = temp_dir("lua");
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::create_dir_all(dir.join("strings")).unwrap();
        std::fs::write(
            dir.join("strings/strings.lua"),
            "--[[\nkomentar\n]]\n-- baris\nSTRINGS =\n{\n  A = \"x\",\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("scripts/code.lua"),
            "local a, b = 1, 2\nlocal c, d = 3, 4\nlocal e, f = 5, 6\n",
        )
        .unwrap();
        let limits = ScanLimits {
            max_sampled_units: 1,
            ..ScanLimits::default()
        };
        let report = scan_game(&dir, &limits).unwrap();
        let lua_candidates: Vec<&Value> = report
            .candidates
            .iter()
            .filter(|c| c.get("adapter_id").and_then(Value::as_str) == Some("lua"))
            .collect();
        assert_eq!(lua_candidates.len(), 1);
        assert_eq!(
            lua_candidates[0].get("rel_path").and_then(Value::as_str),
            Some("strings/strings.lua")
        );
        let code_skipped = report
            .skipped
            .iter()
            .any(|s| s.get("rel_path").and_then(Value::as_str) == Some("scripts/code.lua"));
        assert!(code_skipped);
        assert!(
            report
                .skipped
                .iter()
                .any(|s| s.get("rel_path").and_then(Value::as_str) == Some("scripts/code.lua")
                    && s.get("reason").and_then(Value::as_str)
                        == Some("Bukti isi tidak cocok format adapter.")
                    && s.get("reason_code").and_then(Value::as_str) == Some("unsupported_format"))
        );
        // Hanya strings.lua yang memakai budget; code.lua tidak dihitung.
        assert_eq!(report.sampled_units, 1);
        assert_eq!(
            report.sampling_bytes,
            lua_candidates[0]
                .get("bytes")
                .and_then(Value::as_i64)
                .unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_samples_cleaning() {
        let samples = vec![
            "  Hello\u{1}world  ".to_string(),
            "".to_string(),
            "x".repeat(300),
            "fourth".to_string(),
        ];
        let cleaned = report_samples(&samples);
        assert_eq!(cleaned.len(), 2);
        assert_eq!(cleaned[0], "Hello world");
        assert_eq!(cleaned[1].chars().count(), 200);
    }

    fn write_zip(path: &Path, entries: usize) {
        use std::io::Write;
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for i in 0..entries {
            zip.start_file(format!("f{i}.txt"), opts).unwrap();
            zip.write_all(b"x").unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn zip_entries_accepts_5000_and_rejects_over_limit() {
        let dir = temp_dir("zip-limit");
        let ok_path = dir.join("ok.zip");
        write_zip(&ok_path, 5000);
        let mut archive = zip_open(&ok_path).unwrap();
        let entries = zip_entries(&mut archive).unwrap();
        assert_eq!(entries.len(), 5000);

        let big_path = dir.join("big.zip");
        write_zip(&big_path, 16385);
        let mut archive = zip_open(&big_path).unwrap();
        assert_eq!(
            zip_entries(&mut archive).unwrap_err().0,
            "jumlah entri ZIP melewati batas"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
