//! Port of gt/translate.py: PO -> provider -> validator -> ledger -> PO.
//!
//! Concurrency mirrors asyncio: worker threads pull from a shared queue
//! (candidate order), a single coordinator thread applies results
//! (entry msgstr, report counts, ledger flush every 20, progress every
//! 50) in completion order — the same single-threaded mutation point
//! asyncio gives Python. ProviderError sets abort, stops new dequeues
//! and strict retries, and in-flight workers are detached rather than
//! joined (Python cancels them; a detached thread only sends to a
//! dropped channel, it never touches files). With the instant
//! FakeProvider, completion order is candidate order, as in Python
//! where the first worker drains the queue without yielding.
//!
//! Assumed cross-group APIs (Python-mirroring):
//! - po::{require_import_ready(&Path), save_po_atomic(&mut POFile,&Path)}
//! - polib::pofile(&Path) -> GtResult<POFile>; POFile { metadata: StrMap,
//!   entries: Vec<POEntry> }; POEntry { msgctxt: Option<String>, msgid,
//!   msgstr, flags: Vec<String>, obsolete: bool }
//! - ledger::{Ledger::new(&Path, Option<&Path>), Ledger.path,
//!   load_contextual(&StrMap,&str)->GtResult<StrMap>,
//!   append_contextual(&[(String,String)],&StrMap,&str)->GtResult<usize>,
//!   default_ledger_path, validate_ledger_path}
//! - polock::{po_lock(&Path)->GtResult<guard>, po_fingerprint(&Path)
//!   -> GtResult<impl PartialEq>}
//! - apply_edits::require_no_active_journal(&Path)
//! - validate::validate_unit(uid,source,target,locale,strict_identical)

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::apply_edits::require_no_active_journal;
use super::ledger::{Ledger, default_ledger_path, validate_ledger_path};
use super::po::{require_import_ready, save_po_atomic};
use super::polib;
use super::polock::{po_fingerprint, po_lock};
use super::providers::{Provider, ProviderError};
use super::pycompat::py_strip;
use super::types::{GtError, GtResult, StrMap, Violation};
use super::validate::validate_unit;

pub const PROGRESS_EVERY: usize = 50;
pub const LEDGER_FLUSH_EVERY: usize = 20;
pub const MAX_ERRORS: usize = 5;

/// gt.translate.TranslationReport.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TranslationReport {
    pub total: usize,
    pub already: usize,
    pub resumed: usize,
    pub translated: usize,
    pub rejected: usize,
    pub empty_source: usize,
    pub remaining: usize,
    pub errors: Vec<String>,
    pub violations: Vec<Violation>,
}

/// Keyword arguments of gt.translate.translate_po.
pub struct TranslateOptions<'a> {
    pub ledger_path: Option<PathBuf>,
    pub limit: i64,
    pub force: bool,
    pub concurrency: i64,
    pub source_lang: &'a str,
    pub target_lang: &'a str,
    pub dry_run: bool,
    /// progress(done, total_api, rejected); Err mirrors a Python
    /// callback raising (flush ledger, skip PO save, propagate).
    pub progress: Option<&'a mut dyn FnMut(usize, usize, usize) -> GtResult<()>>,
}

impl Default for TranslateOptions<'_> {
    fn default() -> Self {
        Self {
            ledger_path: None,
            limit: 0,
            force: false,
            concurrency: 2,
            source_lang: "en",
            target_lang: "id",
            dry_run: false,
            progress: None,
        }
    }
}

struct Candidate {
    uid: String,
    source: String,
    entry_index: usize,
}

enum WorkerResult {
    /// (candidate index into api_units, target, error violations)
    Done(usize, String, Vec<Violation>),
    ProviderFailed(String),
    /// Non-ProviderError exception in a worker (Python: gather
    /// re-raises after all workers finish; ledger flushed in finally).
    Fatal(String),
    /// Worker stopped because abort was set before/during its unit;
    /// Python does not count these in `done`.
    Aborted,
}

/// Positional form mirroring gt.translate.translate_po kwargs, as the
/// CLI glue calls it. Progress callback cannot fail here; use
/// translate_po_opts for a fallible progress callback.
#[allow(clippy::too_many_arguments)]
pub fn translate_po(
    po_path: &Path,
    provider: &mut dyn Provider,
    ledger_path: &Path,
    limit: i64,
    force: bool,
    concurrency: i64,
    source_lang: &str,
    target_lang: &str,
    dry_run: bool,
    progress: &mut dyn FnMut(usize, usize, usize),
) -> GtResult<TranslationReport> {
    let mut adapter = |done: usize, total: usize, rejected: usize| -> GtResult<()> {
        progress(done, total, rejected);
        Ok(())
    };
    let mut opts = TranslateOptions {
        ledger_path: Some(ledger_path.to_path_buf()),
        limit,
        force,
        concurrency,
        source_lang,
        target_lang,
        dry_run,
        progress: Some(&mut adapter),
    };
    translate_po_opts(po_path, provider, &mut opts)
}

pub fn translate_po_opts(
    po_path: &Path,
    provider: &dyn Provider,
    opts: &mut TranslateOptions,
) -> GtResult<TranslationReport> {
    if opts.concurrency < 1 {
        return Err(GtError::new("concurrency minimal 1"));
    }
    let po_path = po_path.to_path_buf();
    require_import_ready(&po_path)?;
    let ledger_path = match &opts.ledger_path {
        None => default_ledger_path(&po_path),
        Some(p) => p.clone(),
    };

    let (mut po, fingerprint) = {
        let _lock = po_lock(&po_path, 10.0)?;
        require_no_active_journal(&po_path)?;
        validate_ledger_path(&ledger_path, Some(&po_path))?;
        let fingerprint = po_fingerprint(&po_path)?;
        let po = polib::pofile(&po_path)?;
        (po, fingerprint)
    };
    let locale = po
        .metadata
        .get("Language")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "id".to_string());
    if opts.target_lang != locale {
        return Err(GtError::new(format!(
            "locale target {} tidak cocok dengan PO {locale}",
            opts.target_lang
        )));
    }
    let mut report = TranslationReport {
        total: po.entries.len(),
        ..Default::default()
    };
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for (index, entry) in po.entries.iter().enumerate() {
        if entry.obsolete {
            continue;
        }
        let uid = entry.msgctxt.clone().unwrap_or_default();
        if !uid.is_empty() {
            if seen.contains(&uid) {
                return Err(GtError::new(format!("msgctxt duplikat di PO: {uid}")));
            }
            seen.insert(uid.clone());
        }
        if py_strip(&entry.msgid).is_empty() {
            report.empty_source += 1;
            continue;
        }
        if uid.is_empty() {
            continue;
        }
        if entry.flags.iter().any(|f| f == "no-translate") {
            continue;
        }
        if !opts.force && !py_strip(&entry.msgstr).is_empty() {
            report.already += 1;
            continue;
        }
        candidates.push(Candidate {
            uid,
            source: entry.msgid.clone(),
            entry_index: index,
        });
    }

    let ledger = Ledger::with_po_path(&ledger_path, &po_path);
    let mut resolved: HashSet<String> = HashSet::new();
    let sources: StrMap = candidates
        .iter()
        .map(|c| (c.uid.clone(), c.source.clone()))
        .collect();

    if !opts.force {
        let ledger_targets = ledger.load_contextual(&sources, &locale)?;
        if !ledger_targets.is_empty() {
            for candidate in &candidates {
                let Some(target) = ledger_targets.get(&candidate.uid) else {
                    continue;
                };
                if validate_unit(&candidate.uid, &candidate.source, target, &locale, false)
                    .iter()
                    .any(|v| v.severity == "error")
                {
                    // Ledger lama tidak valid; jangan dihapus, cukup diabaikan.
                    continue;
                }
                po.entries[candidate.entry_index].msgstr = target.clone();
                resolved.insert(candidate.uid.clone());
                report.resumed += 1;
            }
        }
    }

    let mut pending: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| !resolved.contains(&c.uid))
        .map(|(i, _)| i)
        .collect();

    // TranslateGemma hanya punya context 2K token (see gt/translate.py).
    let max_source_chars = provider.max_source_chars();
    if max_source_chars > 0 {
        let mut accepted = Vec::new();
        for idx in pending {
            let candidate = &candidates[idx];
            let len = candidate.source.chars().count();
            if len <= max_source_chars {
                accepted.push(idx);
                continue;
            }
            report.rejected += 1;
            report.violations.push(Violation::new(
                &candidate.uid,
                "source_too_long",
                format!("sumber {len} karakter, batas provider {max_source_chars}"),
            ));
        }
        pending = accepted;
    }

    let api_units: Vec<usize> = if opts.limit > 0 {
        pending.iter().take(opts.limit as usize).copied().collect()
    } else {
        pending
    };
    let total_api = api_units.len();

    if opts.dry_run {
        report.remaining = candidates.len() - resolved.len();
        return Ok(report);
    }

    let mut success_pairs: Vec<(String, String)> = Vec::new();
    let mut done: usize = 0;
    let mut fatal: Option<GtError> = None;

    // flush_ledger closure as a macro-free helper via a struct would
    // fight the borrow checker; inline it as a function of state.
    fn flush_ledger(
        success_pairs: &mut Vec<(String, String)>,
        po_path: &Path,
        fingerprint: &(u64, i128, u64),
        ledger: &Ledger,
        sources: &StrMap,
        locale: &str,
    ) -> GtResult<()> {
        if success_pairs.is_empty() {
            return Ok(());
        }
        let _lock = po_lock(po_path, 10.0)?;
        require_no_active_journal(po_path)?;
        if po_fingerprint(po_path)? != *fingerprint {
            return Err(GtError::new(format!(
                "PO berubah selama translate, ledger tidak ditimpa: {}",
                po_path.display()
            )));
        }
        ledger.append_contextual(success_pairs, sources, locale)?;
        success_pairs.clear();
        Ok(())
    }

    if total_api > 0 {
        let abort = Arc::new(AtomicBool::new(false));
        let queue: Arc<Mutex<VecDeque<usize>>> = Arc::new(Mutex::new((0..total_api).collect()));
        let (tx, rx) = std::sync::mpsc::channel::<WorkerResult>();
        // Python spawns `concurrency` asyncio tasks; threads are capped
        // at total_api (extra workers would only see an empty queue).
        let workers = (opts.concurrency as usize).min(total_api);
        let api_candidates: Vec<(String, String)> = api_units
            .iter()
            .map(|&i| (candidates[i].uid.clone(), candidates[i].source.clone()))
            .collect();
        let source_lang = opts.source_lang.to_string();
        let target_lang = opts.target_lang.to_string();
        // Scoped workers borrow the provider; on abort the scope join
        // waits for in-flight units (Python cancels them — return can
        // be delayed by one provider call; their results are dropped
        // because the coordinator has stopped receiving).
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let (queue, tx, abort) = (queue.clone(), tx.clone(), abort.clone());
                let (source_lang, target_lang, locale_worker) =
                    (source_lang.clone(), target_lang.clone(), locale.clone());
                let api_candidates = &api_candidates;
                scope.spawn(move || {
                    loop {
                        if abort.load(Ordering::SeqCst) {
                            return;
                        }
                        let Some(pos) = queue.lock().unwrap().pop_front() else {
                            return;
                        };
                        let (uid, source) = &api_candidates[pos];
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                            || -> Result<(String, Vec<Violation>), ProviderError> {
                                let mut target = provider.translate(
                                    source,
                                    &source_lang,
                                    &target_lang,
                                    false,
                                )?;
                                let mut violations: Vec<Violation> =
                                    validate_unit(uid, source, &target, &locale_worker, false)
                                        .into_iter()
                                        .filter(|v| v.severity == "error")
                                        .collect();
                                if !violations.is_empty() && !abort.load(Ordering::SeqCst) {
                                    target = provider.translate(
                                        source,
                                        &source_lang,
                                        &target_lang,
                                        true,
                                    )?;
                                    violations =
                                        validate_unit(uid, source, &target, &locale_worker, false)
                                            .into_iter()
                                            .filter(|v| v.severity == "error")
                                            .collect();
                                }
                                Ok((target, violations))
                            },
                        ));
                        let message = match result {
                            Ok(Ok((target, violations))) => {
                                if !violations.is_empty() && abort.load(Ordering::SeqCst) {
                                    // Run sedang berhenti; jangan salahkan unit ini.
                                    WorkerResult::Aborted
                                } else {
                                    WorkerResult::Done(pos, target, violations)
                                }
                            }
                            Ok(Err(exc)) => {
                                abort.store(true, Ordering::SeqCst);
                                WorkerResult::ProviderFailed(exc.0)
                            }
                            Err(payload) => {
                                let text = payload
                                    .downcast_ref::<&str>()
                                    .map(|s| s.to_string())
                                    .or_else(|| payload.downcast_ref::<String>().cloned())
                                    .unwrap_or_else(|| "worker panicked".to_string());
                                WorkerResult::Fatal(text)
                            }
                        };
                        if tx.send(message).is_err() {
                            return; // coordinator stopped (abort)
                        }
                    }
                });
            }
            drop(tx);
            // Coordinator: collect results, apply in candidate order.
            // Python asyncio with instant FakeProvider completes in
            // candidate order; thread completion order is nondeterministic
            // and would scramble ledger bytes (ADR-004).
            let mut aborted = false;
            let mut results: Vec<(usize, String, Vec<Violation>)> = Vec::new();
            while !aborted {
                let Ok(message) = rx.recv() else { break };
                match message {
                    WorkerResult::ProviderFailed(text) => {
                        if report.errors.len() < MAX_ERRORS {
                            report.errors.push(text);
                        }
                        aborted = true;
                    }
                    WorkerResult::Aborted => {}
                    WorkerResult::Fatal(text) => {
                        if fatal.is_none() {
                            fatal = Some(GtError::new(text));
                        }
                    }
                    WorkerResult::Done(pos, target, violations) => {
                        results.push((pos, target, violations));
                    }
                }
            }
            results.sort_by_key(|(pos, _, _)| *pos);
            for (pos, target, violations) in results {
                let candidate = &candidates[api_units[pos]];
                if !violations.is_empty() {
                    report.rejected += 1;
                    report.violations.extend(violations);
                } else {
                    po.entries[candidate.entry_index].msgstr = target.clone();
                    report.translated += 1;
                    resolved.insert(candidate.uid.clone());
                    success_pairs.push((candidate.uid.clone(), target));
                    if success_pairs.len() >= LEDGER_FLUSH_EVERY {
                        if let Err(e) = flush_ledger(
                            &mut success_pairs,
                            &po_path,
                            &fingerprint,
                            &ledger,
                            &sources,
                            &locale,
                        ) {
                            if fatal.is_none() {
                                fatal = Some(e);
                            }
                        }
                    }
                }
                done += 1;
                if done % PROGRESS_EVERY == 0 {
                    if let Some(progress) = opts.progress.as_deref_mut() {
                        if let Err(e) = progress(done, total_api, report.rejected) {
                            if fatal.is_none() {
                                fatal = Some(e);
                            }
                            opts.progress = None;
                        }
                    }
                }
            }
            drop(rx);
        });
        // finally: flush_ledger() — even on abort/fatal. A flush error
        // here replaces a fatal error, as in Python's finally.
        if let Err(e) = flush_ledger(
            &mut success_pairs,
            &po_path,
            &fingerprint,
            &ledger,
            &sources,
            &locale,
        ) {
            fatal = Some(e);
        }
        if let Some(e) = fatal {
            return Err(e);
        }
    }

    if let Some(progress) = opts.progress.as_deref_mut() {
        progress(done, total_api, report.rejected)?;
    }

    if report.translated > 0 || report.resumed > 0 {
        let _lock = po_lock(&po_path, 10.0)?;
        require_no_active_journal(&po_path)?;
        validate_ledger_path(&ledger.path, Some(&po_path))?;
        if po_fingerprint(&po_path)? != fingerprint {
            return Err(GtError::new(format!(
                "PO berubah selama translate, tidak disimpan: {} (hasil aman di ledger; jalankan ulang untuk resume)",
                po_path.display()
            )));
        }
        save_po_atomic(&mut po, &po_path)?;
    }

    report.remaining = candidates.len() - resolved.len();
    Ok(report)
}

/// One translated item returned by `translate_items`.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemResult {
    pub uid: String,
    pub target: String,
    pub violations: Vec<Violation>,
}

enum ItemWorkerResult {
    Done(usize, String, Vec<Violation>),
    ProviderFailed(String),
    Fatal(String),
}

/// Translate an in-memory list of (uid, source) items without touching PO
/// or ledger. Result order matches `items`. ProviderError aborts new work;
/// completed items are still returned.
pub fn translate_items(
    provider: &dyn Provider,
    items: &[(String, String)],
    source_lang: &str,
    target_lang: &str,
    locale: &str,
    concurrency: i64,
) -> GtResult<(Vec<ItemResult>, Vec<String>)> {
    if concurrency < 1 {
        return Err(GtError::new("concurrency minimal 1"));
    }
    let total = items.len();
    let mut errors: Vec<String> = Vec::new();
    if total == 0 {
        return Ok((Vec::new(), errors));
    }
    let abort = Arc::new(AtomicBool::new(false));
    let queue: Arc<Mutex<VecDeque<usize>>> = Arc::new(Mutex::new((0..total).collect()));
    let (tx, rx) = std::sync::mpsc::channel::<ItemWorkerResult>();
    let workers = (concurrency as usize).min(total);
    let mut fatal: Option<GtError> = None;
    let mut results: Vec<(usize, String, Vec<Violation>)> = Vec::new();

    std::thread::scope(|scope| {
        for _ in 0..workers {
            let (queue, tx, abort) = (queue.clone(), tx.clone(), abort.clone());
            let source_lang = source_lang.to_string();
            let target_lang = target_lang.to_string();
            let locale = locale.to_string();
            scope.spawn(move || {
                loop {
                    if abort.load(Ordering::SeqCst) {
                        return;
                    }
                    let Some(pos) = queue.lock().unwrap().pop_front() else {
                        return;
                    };
                    let (uid, source) = &items[pos];
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                        || -> Result<(String, Vec<Violation>), ProviderError> {
                            let mut target =
                                provider.translate(source, &source_lang, &target_lang, false)?;
                            let mut violations: Vec<Violation> =
                                validate_unit(uid, source, &target, &locale, false)
                                    .into_iter()
                                    .filter(|v| v.severity == "error")
                                    .collect();
                            if !violations.is_empty() && !abort.load(Ordering::SeqCst) {
                                target = provider.translate(
                                    source,
                                    &source_lang,
                                    &target_lang,
                                    true,
                                )?;
                                violations =
                                    validate_unit(uid, source, &target, &locale, false)
                                        .into_iter()
                                        .filter(|v| v.severity == "error")
                                        .collect();
                            }
                            Ok((target, violations))
                        },
                    ));
                    let message = match result {
                        Ok(Ok((target, violations))) => {
                            ItemWorkerResult::Done(pos, target, violations)
                        }
                        Ok(Err(exc)) => {
                            abort.store(true, Ordering::SeqCst);
                            ItemWorkerResult::ProviderFailed(exc.0)
                        }
                        Err(payload) => {
                            let text = payload
                                .downcast_ref::<&str>()
                                .map(|s| s.to_string())
                                .or_else(|| payload.downcast_ref::<String>().cloned())
                                .unwrap_or_else(|| "worker panicked".to_string());
                            ItemWorkerResult::Fatal(text)
                        }
                    };
                    if tx.send(message).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);
        let mut aborted = false;
        while !aborted {
            let Ok(message) = rx.recv() else { break };
            match message {
                ItemWorkerResult::ProviderFailed(text) => {
                    errors.push(text);
                    aborted = true;
                }
                ItemWorkerResult::Fatal(text) => {
                    if fatal.is_none() {
                        fatal = Some(GtError::new(text));
                    }
                }
                ItemWorkerResult::Done(pos, target, violations) => {
                    results.push((pos, target, violations));
                }
            }
        }
        drop(rx);
    });

    if let Some(e) = fatal {
        return Err(e);
    }
    results.sort_by_key(|(pos, _, _)| *pos);
    let out = results
        .into_iter()
        .map(|(pos, target, violations)| ItemResult {
            uid: items[pos].0.clone(),
            target,
            violations,
        })
        .collect();
    Ok((out, errors))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::providers::FakeProvider;

    #[test]
    fn concurrency_below_one() {
        let mut opts = TranslateOptions {
            concurrency: 0,
            ..Default::default()
        };
        let err = translate_po_opts(Path::new("/nonexistent/x.po"), &FakeProvider, &mut opts)
            .unwrap_err();
        assert_eq!(err.0, "concurrency minimal 1");
    }

    #[test]
    fn report_defaults() {
        let r = TranslationReport::default();
        assert_eq!((r.total, r.remaining, r.errors.len()), (0, 0, 0));
    }

    #[test]
    fn translate_items_basic_and_order() {
        let items = vec![
            ("u2".to_string(), "Second".to_string()),
            ("u1".to_string(), "First".to_string()),
        ];
        let (results, errors) =
            translate_items(&FakeProvider, &items, "en", "id", "id", 2).unwrap();
        assert!(errors.is_empty());
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].uid, "u2");
        assert_eq!(results[0].target, "[ID] Second");
        assert_eq!(results[1].uid, "u1");
        assert_eq!(results[1].target, "[ID] First");
        assert!(results.iter().all(|r| r.violations.is_empty()));
    }

    #[test]
    fn translate_items_concurrency_zero() {
        let err = translate_items(&FakeProvider, &[], "en", "id", "id", 0).unwrap_err();
        assert_eq!(err.0, "concurrency minimal 1");
    }
}
