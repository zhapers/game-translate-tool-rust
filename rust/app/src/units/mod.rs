//! CLI glue: argv parsing mirroring Typer/Click surface + command bodies
//! mirroring gt/cli.py. Ponytail: small table parser, embedded help text,
//! no Rich/Typer emulation engine. shortcut: help/error boxes fixed at
//! 80 cols like recorded cases; upgrade if terminal-width fidelity matters.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Value, json};

use crate::core::pycompat::{self, JsonOpts};
use crate::core::types::GtError;
use crate::core::*;
use crate::help_text;

const COMMANDS: &[&str] = &[
    "scan",
    "stage",
    "extract",
    "apply",
    "apply-edits",
    "validate",
    "export-view",
    "translate",
    "import-folder",
    "build-archives",
    "ai-provider",
    "ai-translate",
];

fn usage(cmd: &str) -> String {
    match cmd {
        "" => "Usage: gtrans [OPTIONS] COMMAND [ARGS]...".into(),
        "scan" => "Usage: gtrans scan [OPTIONS] {root}".into(),
        "stage" => "Usage: gtrans stage [OPTIONS] {report}".into(),
        "extract" => "Usage: gtrans extract [OPTIONS] {root}".into(),
        "apply" => "Usage: gtrans apply [OPTIONS] {po}".into(),
        "apply-edits" => "Usage: gtrans apply-edits [OPTIONS] {po} {edits}".into(),
        "validate" => "Usage: gtrans validate [OPTIONS] {po}".into(),
        "export-view" => "Usage: gtrans export-view [OPTIONS] {po}".into(),
        "translate" => "Usage: gtrans translate [OPTIONS] {po}".into(),
        "import-folder" => "Usage: gtrans import-folder [OPTIONS] {sources}...".into(),
        "build-archives" => "Usage: gtrans build-archives [OPTIONS] {workspace}".into(),
        "ai-provider" => "Usage: gtrans ai-provider [OPTIONS]".into(),
        "ai-translate" => "Usage: gtrans ai-translate [OPTIONS] {request}".into(),
        _ => unreachable!(),
    }
}

fn help_for(cmd: &str) -> &'static str {
    match cmd {
        "" => help_text::ROOT,
        "scan" => help_text::SCAN,
        "stage" => help_text::STAGE,
        "extract" => help_text::EXTRACT,
        "apply" => help_text::APPLY,
        "apply-edits" => help_text::APPLY_EDITS,
        "validate" => help_text::VALIDATE,
        "export-view" => help_text::EXPORT_VIEW,
        "translate" => help_text::TRANSLATE,
        "import-folder" => help_text::IMPORT_FOLDER,
        "build-archives" => help_text::BUILD_ARCHIVES,
        "ai-provider" => help_text::AI_PROVIDER,
        "ai-translate" => help_text::AI_TRANSLATE,
        _ => unreachable!(),
    }
}

fn disp_width(s: &str) -> usize {
    // ponytail: East Asian Wide/Fullwidth ranges only; upgrade to unicode-width if emoji errors matter.
    s.chars()
        .map(|c| {
            let u = c as u32;
            if (0x0300..=0x036F).contains(&u)
                || (0x1AB0..=0x1AFF).contains(&u)
                || (0x1DC0..=0x1DFF).contains(&u)
                || (0x20D0..=0x20FF).contains(&u)
                || (0xFE20..=0xFE2F).contains(&u)
                || u == 0x200D
                || u == 0xFE0F
                || (0x1F3FB..=0x1F3FF).contains(&u)
            {
                0
            } else if (0x1F000..=0x1FAFF).contains(&u)
                || (0x1100..=0x115F).contains(&u)
                || (0x2E80..=0xA4CF).contains(&u)
                || (0xAC00..=0xD7A3).contains(&u)
                || (0xF900..=0xFAFF).contains(&u)
                || (0xFE30..=0xFE6F).contains(&u)
                || (0xFF00..=0xFF60).contains(&u)
                || (0x20000..=0x3FFFD).contains(&u)
            {
                2
            } else {
                1
            }
        })
        .sum()
}

fn error_box(message: &str) -> String {
    let total = std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v >= 20)
        .map(|v| v.min(80))
        .unwrap_or(80);
    let width = total - 4;
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in message.split(' ') {
        if cur.is_empty() {
            cur = word.to_string();
        } else if disp_width(&cur) + 1 + disp_width(word) <= width {
            cur.push(' ');
            cur.push_str(word);
        } else {
            lines.push(std::mem::take(&mut cur));
            cur = word.to_string();
        }
        while disp_width(&cur) > width {
            lines.push(cur.chars().take(width).collect());
            cur = cur.chars().skip(width).collect();
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    let mut out = String::from(
        "╭─ Error ──────────────────────────────────────────────────────────────────────╮\n",
    );
    for line in lines {
        out.push_str(&format!(
            "│ {}{} │\n",
            line,
            " ".repeat(width.saturating_sub(disp_width(&line)))
        ));
    }
    out.push_str(
        "╰──────────────────────────────────────────────────────────────────────────────╯\n",
    );
    out
}

fn click_error(cmd: &str, message: &str) -> ExitCode {
    let try_cmd = if cmd.is_empty() {
        "gtrans --help".to_string()
    } else {
        format!("gtrans {cmd} --help")
    };
    eprint!(
        "{}\nTry '{}' for help.\n{}",
        usage(cmd),
        try_cmd,
        error_box(message)
    );
    ExitCode::from(2)
}

fn bare_error(message: &str) -> ExitCode {
    eprint!("{}", error_box(message));
    ExitCode::from(2)
}

#[derive(Clone, Copy, PartialEq)]
enum OptKind {
    Flag,
    Value,
    IntRange(i64, Option<i64>, &'static str),
    FloatRange(f64, &'static str),
    Float,
}

struct Opt {
    long: &'static str,
    short: Option<&'static str>,
    kind: OptKind,
    required: bool,
}

const fn flag(long: &'static str) -> Opt {
    Opt {
        long,
        short: None,
        kind: OptKind::Flag,
        required: false,
    }
}
const fn val(long: &'static str) -> Opt {
    Opt {
        long,
        short: None,
        kind: OptKind::Value,
        required: false,
    }
}
const fn val_s(long: &'static str, short: &'static str) -> Opt {
    Opt {
        long,
        short: Some(short),
        kind: OptKind::Value,
        required: false,
    }
}
const fn req(long: &'static str) -> Opt {
    Opt {
        long,
        short: None,
        kind: OptKind::Value,
        required: true,
    }
}

fn opts_for(cmd: &str) -> Vec<Opt> {
    let json_flag = flag("--json");
    match cmd {
        "scan" => vec![
            val("--out"),
            json_flag,
            Opt {
                long: "--max-seconds",
                short: None,
                kind: OptKind::Float,
                required: false,
            },
        ],
        "stage" => vec![
            req("--dest"),
            flag("--force"),
            flag("--allow-partial"),
            json_flag,
        ],
        "extract" => vec![
            val_s("--out", "-o"),
            val("--locale"),
            val("--adapter"),
            json_flag,
        ],
        "apply" => vec![
            val_s("--out", "-o"),
            val("--source"),
            flag("--in-place"),
            flag("--force"),
            flag("--include-fuzzy"),
            flag("--strict-identical"),
            json_flag,
        ],
        "apply-edits" => vec![val("--ledger"), val("--view"), json_flag],
        "validate" => vec![flag("--strict-identical"), json_flag],
        "export-view" => vec![val_s("--out", "-o"), json_flag],
        "translate" => vec![
            val("--provider"),
            val("--model"),
            val("--base-url"),
            val("--api-key-env"),
            val("--ledger"),
            Opt {
                long: "--limit",
                short: None,
                kind: OptKind::IntRange(0, None, "x>=0"),
                required: false,
            },
            Opt {
                long: "--concurrency",
                short: None,
                kind: OptKind::IntRange(1, Some(16), "1<=x<=16"),
                required: false,
            },
            Opt {
                long: "--timeout",
                short: None,
                kind: OptKind::FloatRange(10.0, "x>=10.0"),
                required: false,
            },
            val("--source-lang"),
            val("--target-lang"),
            val("--instruction"),
            val("--instruction-file"),
            flag("--force"),
            flag("--dry-run"),
            json_flag,
        ],
        "import-folder" => vec![
            req("--project"),
            val("--locale"),
            flag("--unpack"),
            flag("--no-unpack"),
            val("--report"),
            json_flag,
        ],
        "build-archives" => vec![req("--out"), json_flag],
        "ai-provider" => vec![
            req("--base-url"),
            val("--api-key-env"),
            Opt {
                long: "--timeout",
                short: None,
                kind: OptKind::FloatRange(10.0, "x>=10.0"),
                required: false,
            },
            json_flag,
        ],
        "ai-translate" => vec![
            req("--base-url"),
            req("--model"),
            val("--api-key-env"),
            val("--source-lang"),
            val("--target-lang"),
            val("--instruction"),
            val("--instruction-file"),
            Opt {
                long: "--max-rpm",
                short: None,
                kind: OptKind::IntRange(0, None, "x>=0"),
                required: false,
            },
            Opt {
                long: "--concurrency",
                short: None,
                kind: OptKind::IntRange(1, Some(16), "1<=x<=16"),
                required: false,
            },
            Opt {
                long: "--timeout",
                short: None,
                kind: OptKind::FloatRange(10.0, "x>=10.0"),
                required: false,
            },
            json_flag,
        ],
        _ => unreachable!(),
    }
}

fn positionals_for(cmd: &str) -> Vec<(&'static str, &'static str)> {
    match cmd {
        "scan" | "extract" => vec![("root", "dir")],
        "stage" => vec![("report", "file")],
        "apply" | "validate" | "export-view" | "translate" => vec![("po", "file")],
        "apply-edits" => vec![("po", "file"), ("edits", "file")],
        "import-folder" => vec![("sources", "path")],
        "build-archives" => vec![("workspace", "path")],
        "ai-provider" => vec![],
        "ai-translate" => vec![("request", "file")],
        _ => unreachable!(),
    }
}

struct Parsed {
    pos: Vec<String>,
    opts: HashMap<String, Option<String>>,
    order: Vec<String>,
}

impl Parsed {
    fn get(&self, long: &str) -> Option<&str> {
        self.opts.get(long).and_then(|v| v.as_deref())
    }
    fn has(&self, long: &str) -> bool {
        self.opts.contains_key(long)
    }
    fn json(&self) -> bool {
        self.has("--json")
    }
}

fn similar(cmd: &str) -> Vec<&'static str> {
    fn dist(a: &str, b: &str) -> usize {
        let a: Vec<char> = a.chars().collect();
        let b: Vec<char> = b.chars().collect();
        let mut dp: Vec<usize> = (0..=b.len()).collect();
        for i in 1..=a.len() {
            let mut prev = dp[0];
            dp[0] = i;
            for j in 1..=b.len() {
                let tmp = dp[j];
                dp[j] = (dp[j] + 1)
                    .min(dp[j - 1] + 1)
                    .min(prev + usize::from(a[i - 1] != b[j - 1]));
                prev = tmp;
            }
        }
        dp[b.len()]
    }
    let mut scored: Vec<(f64, &'static str)> = COMMANDS
        .iter()
        .copied()
        .map(|c| {
            // difflib ratio approximation via LCS length.
            let (a, b): (Vec<char>, Vec<char>) =
                (cmd.chars().collect(), c.chars().collect());
            let mut dp = vec![0usize; b.len() + 1];
            for x in &a {
                let mut prev = 0;
                for (j, y) in b.iter().enumerate() {
                    let tmp = dp[j + 1];
                    dp[j + 1] = if x == y { prev + 1 } else { dp[j + 1].max(dp[j]) };
                    prev = tmp;
                }
            }
            let ratio = 2.0 * dp[b.len()] as f64 / (a.len() + b.len()) as f64;
            (ratio, c)
        })
        .filter(|(r, _)| *r >= 0.6)
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    scored.into_iter().map(|(_, c)| c).collect()
}

pub fn run(argv: &[OsString]) -> Option<ExitCode> {
    let args: Vec<String> = argv[1..]
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if args.is_empty() {
        print!("{}", help_text::ROOT);
        return Some(ExitCode::from(2));
    }
    let first = args[0].as_str();
    if first == "--help" {
        print!("{}\n", help_text::ROOT);
        return Some(ExitCode::SUCCESS);
    }
    if first.starts_with('-') {
        return Some(click_error("", &format!("No such option: {first}")));
    }
    if !COMMANDS.contains(&first) {
        let sims = similar(first);
        let msg = if sims.is_empty() {
            format!("No such command '{first}'.")
        } else {
            let list = sims
                .iter()
                .map(|x| format!("'{x}'"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("No such command '{first}'. Did you mean {list}?")
        };
        return Some(click_error("", &msg));
    }
    let cmd = first;
    let kill = format!(
        "RUST_ANYTHING_UNIT_{}",
        cmd.replace('-', "_").to_uppercase()
    );
    if std::env::var(&kill).as_deref() == Ok("original") {
        return None;
    }
    let rest = &args[1..];
    let parsed = match parse(cmd, rest) {
        Ok(p) => p,
        Err(code) => return Some(code),
    };
    Some(dispatch(cmd, &parsed))
}

fn parse(cmd: &str, rest: &[String]) -> Result<Parsed, ExitCode> {
    let specs = opts_for(cmd);
    let pos_specs = positionals_for(cmd);
    let variadic = cmd == "import-folder";
    let mut parsed = Parsed {
        pos: Vec::new(),
        opts: HashMap::new(),
        order: Vec::new(),
    };
    let mut i = 0;
    let mut only_pos = false;
    while i < rest.len() {
        let arg = &rest[i];
        if !only_pos && arg == "--help" {
            print!("{}", help_for(cmd));
            return Err(ExitCode::SUCCESS);
        }
        if !only_pos && arg == "--" {
            only_pos = true;
            i += 1;
            continue;
        }
        if !only_pos && arg.starts_with("--") && arg.len() > 2 {
            let (name, inline) = match arg.split_once('=') {
                Some((n, v)) => (n.to_string(), Some(v.to_string())),
                None => (arg.clone(), None),
            };
            let Some(spec) = specs.iter().find(|s| s.long == name) else {
                let hint = specs
                    .iter()
                    .find(|s| s.long.starts_with(&name) || name.starts_with(s.long))
                    .map(|s| format!(" (Possible options: {})", s.long))
                    .unwrap_or_default();
                return Err(click_error(cmd, &format!("No such option: {name}{hint}")));
            };
            if spec.kind == OptKind::Flag {
                if inline.is_some() {
                    return Err(bare_error(&format!(
                        "Option '{name}' does not take a value."
                    )));
                }
                parsed.order.push(name.clone());
                parsed.opts.insert(name, None);
                i += 1;
            } else {
                let value = match inline {
                    Some(v) => {
                        i += 1;
                        v
                    }
                    None => {
                        if i + 1 >= rest.len() {
                            return Err(bare_error(&format!(
                                "Option '{name}' requires an argument."
                            )));
                        }
                        i += 2;
                        rest[i - 1].clone()
                    }
                };
                validate_opt_value(cmd, spec, &value)?;
                parsed.order.push(name.clone());
                parsed.opts.insert(name, Some(value));
            }
            continue;
        }
        if !only_pos && arg.starts_with('-') && arg.len() > 1 && arg != "-" {
            let short = &arg[..2];
            let Some(spec) = specs.iter().find(|s| s.short == Some(short)) else {
                return Err(click_error(cmd, &format!("No such option: {short}")));
            };
            if arg.len() > 2 {
                parsed
                    .opts
                    .insert(spec.long.to_string(), Some(arg[2..].to_string()));
                i += 1;
            } else if i + 1 >= rest.len() {
                return Err(bare_error(&format!(
                    "Option '{short}' requires an argument."
                )));
            } else {
                parsed
                    .opts
                    .insert(spec.long.to_string(), Some(rest[i + 1].clone()));
                i += 2;
            }
            continue;
        }
        parsed.pos.push(arg.clone());
        i += 1;
    }
    for (idx, value) in parsed.pos.iter().enumerate() {
        if idx >= pos_specs.len() && !variadic {
            break;
        }
        let (name, kind) = pos_specs[idx.min(pos_specs.len() - 1)];
        check_path_value(cmd, name, kind, value)?;
    }
    if parsed.pos.len() < pos_specs.len() {
        let (name, _) = pos_specs[parsed.pos.len()];
        return Err(click_error(cmd, &format!("Missing argument '{name}'.")));
    }
    if !variadic && parsed.pos.len() > pos_specs.len() {
        let extra = parsed.pos[pos_specs.len()..].join(" ");
        return Err(click_error(
            cmd,
            &format!("Got unexpected extra argument(s) ({extra})"),
        ));
    }
    for spec in &specs {
        if spec.required && !parsed.opts.contains_key(spec.long) {
            return Err(click_error(
                cmd,
                &format!("Missing option '{}'.", spec.long),
            ));
        }
    }
    Ok(parsed)
}

fn check_path_value(cmd: &str, name: &str, kind: &str, value: &str) -> Result<(), ExitCode> {
    let path = Path::new(value);
    match kind {
        "dir" => {
            if !path.exists() {
                return Err(click_error(
                    cmd,
                    &format!(
                        "Invalid value for '{name}': Directory {} does not exist.",
                        crate::core::project::py_repr_str(value)
                    ),
                ));
            }
            if path.is_file() {
                return Err(click_error(
                    cmd,
                    &format!(
                        "Invalid value for '{name}': Directory {} is a file.",
                        crate::core::project::py_repr_str(value)
                    ),
                ));
            }
        }
        "file" => {
            if !path.exists() {
                return Err(click_error(
                    cmd,
                    &format!(
                        "Invalid value for '{name}': File {} does not exist.",
                        crate::core::project::py_repr_str(value)
                    ),
                ));
            }
            if path.is_dir() {
                return Err(click_error(
                    cmd,
                    &format!(
                        "Invalid value for '{name}': File {} is a directory.",
                        crate::core::project::py_repr_str(value)
                    ),
                ));
            }
        }
        _ => {}
    }
    Ok(())
}


/// Python int(value): whitespace, sign, underscores between digits.
/// Huge values clamp to i128 bounds (range checks still decide).
fn py_int(value: &str) -> Option<i128> {
    let t = value.trim();
    let (sign, digits) = match t.strip_prefix('-') {
        Some(d) => (-1i128, d),
        None => (1, t.strip_prefix('+').unwrap_or(t)),
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
        || !digits.chars().all(|c| c.is_ascii_digit() || c == '_')
    {
        return None;
    }
    let clean: String = digits.chars().filter(|c| *c != '_').collect();
    Some(sign * clean.parse::<i128>().unwrap_or(i128::MAX))
}

/// Python float(value): whitespace, underscores, nan/inf/infinity.
fn py_float_parse(value: &str) -> Option<f64> {
    let t = value.trim().replace('_', "");
    match t.to_ascii_lowercase().as_str() {
        "nan" | "+nan" | "-nan" => Some(f64::NAN),
        "inf" | "+inf" | "infinity" | "+infinity" => Some(f64::INFINITY),
        "-inf" | "-infinity" => Some(f64::NEG_INFINITY),
        _ => t.parse::<f64>().ok(),
    }
}

fn validate_opt_value(cmd: &str, spec: &Opt, value: &str) -> Result<(), ExitCode> {
    match spec.kind {
        OptKind::IntRange(min, max, range_text) => match py_int(value).ok_or(()) {
            Ok(n) if n >= min as i128 && max.is_none_or(|m| n <= m as i128) => Ok(()),
            Ok(n) => Err(click_error(
                cmd,
                &format!(
                    "Invalid value for '{}': {} is not in the range {}.",
                    spec.long, n, range_text
                ),
            )),
            Err(_) => Err(click_error(
                cmd,
                &format!(
                    "Invalid value for '{}': '{}' is not a valid int range.",
                    spec.long, value
                ),
            )),
        },
        OptKind::FloatRange(min, range_text) => match py_float_parse(value).ok_or(()) {
            Ok(n) if n >= min => Ok(()),
            Ok(n) => Err(click_error(
                cmd,
                &format!(
                    "Invalid value for '{}': {} is not in the range {}.",
                    spec.long,
                    pycompat::py_float(n),
                    range_text
                ),
            )),
            Err(_) => Err(click_error(
                cmd,
                &format!(
                    "Invalid value for '{}': '{}' is not a valid float range.",
                    spec.long, value
                ),
            )),
        },
        OptKind::Float => match py_float_parse(value).ok_or(()) {
            Ok(_) => Ok(()),
            Err(_) => Err(click_error(
                cmd,
                &format!(
                    "Invalid value for '{}': '{}' is not a valid float.",
                    spec.long, value
                ),
            )),
        },
        _ => Ok(()),
    }
}

fn fail(json_mode: bool, message: &str, code: u8) -> ExitCode {
    eprintln!("GAGAL: {message}");
    if json_mode {
        println!(
            "{}",
            pycompat::json_dumps(
                &json!({"state": "error", "error": message}),
                &JsonOpts::ascii_compact_default()
            )
        );
    }
    ExitCode::from(code)
}

fn fail_err(json_mode: bool, e: &GtError) -> ExitCode {
    fail(json_mode, &e.0, 2)
}

/// Extra prompt instruction from `--instruction-file` then `--instruction`,
/// joined with a newline. Empty when neither is given.
fn read_extra_instruction(p: &Parsed) -> Result<String, GtError> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(path) = p.get("--instruction-file") {
        parts.push(pycompat::read_text_utf8(Path::new(path))?);
    }
    if let Some(text) = p.get("--instruction") {
        parts.push(text.to_string());
    }
    let joined = parts.join("\n");
    if joined.chars().count() > 4000 {
        return Err(GtError::new("instruksi maksimal 4000 karakter"));
    }
    Ok(joined)
}

fn print_json(value: &Value) {
    println!(
        "{}",
        pycompat::json_dumps(value, &JsonOpts::ascii_compact_default())
    );
}

/// Python json.JSONDecodeError str (core parser mirror).
pub fn py_json_error(text: &str, _e: &serde_json::Error) -> String {
    match crate::core::project::parse_json_py(text) {
        Err(e) => e.0,
        Ok(_) => "Expecting value: line 1 column 1 (char 0)".to_string(),
    }
}
fn dispatch(cmd: &str, p: &Parsed) -> ExitCode {
    match cmd {
        "scan" => cmd_scan(p),
        "stage" => cmd_stage(p),
        "extract" => cmd_extract(p),
        "apply" => cmd_apply(p),
        "apply-edits" => cmd_apply_edits(p),
        "validate" => cmd_validate(p),
        "export-view" => cmd_export_view(p),
        "translate" => cmd_translate(p),
        "import-folder" => cmd_import_folder(p),
        "build-archives" => cmd_build_archives(p),
        "ai-provider" => cmd_ai_provider(p),
        "ai-translate" => cmd_ai_translate(p),
        _ => unreachable!(),
    }
}

fn cmd_scan(p: &Parsed) -> ExitCode {
    let root = PathBuf::from(&p.pos[0]);
    let out = PathBuf::from(p.get("--out").unwrap_or("scan-report.json"));
    let max_seconds: f64 = p
        .get("--max-seconds")
        .and_then(|v| py_float_parse(v))
        .unwrap_or(0.0);
    let result = (|| -> Result<scan::ScanReport, GtError> {
        if pycompat::is_relative_to(&pycompat::resolve(&out), &pycompat::resolve(&root)) {
            return Err(GtError::new(
                "--out harus berada di luar folder game (read-only)",
            ));
        }
        let limits = if max_seconds != 0.0 {
            scan::ScanLimits {
                max_seconds,
                ..Default::default()
            }
        } else {
            scan::ScanLimits::default()
        };
        let report = scan::scan_game(&root, &limits)?;
        let raw = pycompat::json_dumps(&report.to_dict(), &JsonOpts::ascii_indent2());
        if let Some(parent) = out.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| pycompat::io_err(e, parent))?;
            }
        }
        std::fs::write(&out, format!("{raw}\n")).map_err(|e| pycompat::io_err(e, &out))?;
        Ok(report)
    })();
    let report = match result {
        Ok(r) => r,
        Err(e) => return fail_err(false, &e),
    };
    if p.json() {
        println!(
            "{}",
            pycompat::json_dumps(&report.to_dict(), &JsonOpts::ascii_indent2())
        );
        return ExitCode::SUCCESS;
    }
    let selected: Vec<&Value> = report
        .candidates
        .iter()
        .filter(|c| c["include"].as_bool().unwrap_or(false))
        .collect();
    let units: i64 = selected
        .iter()
        .map(|c| c["n_entries"].as_i64().unwrap_or(0))
        .sum();
    let read_units = selected
        .iter()
        .filter(|c| !c["n_entries"].is_null())
        .count();
    let unit_text = if read_units == selected.len() {
        format!("{} unit", pycompat::thousands(units))
    } else {
        format!(
            "{} unit dari {}/{} kandidat terbaca",
            pycompat::thousands(units),
            read_units,
            selected.len()
        )
    };
    let selected_bytes: i64 = selected
        .iter()
        .map(|c| c["bytes"].as_i64().unwrap_or(0))
        .sum();
    println!(
        "{} kandidat disertakan; {} dilewati ({} byte logis).",
        selected.len(),
        report.skipped_count,
        pycompat::thousands(report.skipped_bytes)
    );
    println!(
        "{} file terpilih, {}, perkiraan salin {:.1} MB dari {:.1} GB; {:.2} detik.",
        selected.len(),
        unit_text,
        selected_bytes as f64 / 1024f64.powi(2),
        report.total_bytes as f64 / 1024f64.powi(3),
        report.elapsed_seconds
    );
    if !report.limits_reached.is_empty() {
        eprintln!(
            "peringatan: inventaris belum lengkap, batas {}",
            report.limits_reached.join(", ")
        );
    }
    for error in &report.errors {
        eprintln!(
            "peringatan: {}: {}",
            error["rel_path"].as_str().unwrap_or(""),
            error["error"].as_str().unwrap_or("")
        );
    }
    println!("laporan -> {}", out.display());
    ExitCode::SUCCESS
}

fn cmd_stage(p: &Parsed) -> ExitCode {
    let report_path = PathBuf::from(&p.pos[0]);
    let dest = PathBuf::from(p.get("--dest").unwrap());
    let result = (|| -> Result<stage::StageResult, GtError> {
        let text = pycompat::read_text_utf8(&report_path)?;
        let data: Value =
            serde_json::from_str(&text).map_err(|e| GtError::new(py_json_error(&text, &e)))?;
        stage::stage_selected(
            &data,
            &dest,
            &stage::StageLimits::default(),
            p.has("--force"),
            p.has("--allow-partial"),
        )
    })();
    match result {
        Err(e) => fail_err(p.json(), &e),
        Ok(r) => {
            if p.json() {
                print_json(
                    &json!({"state": if r.complete { "ready" } else { "partial" }, "files": r.files, "units": r.units, "review": r.review, "bytes": r.bytes, "unknown_units": r.unknown_units, "complete": r.complete, "limits_reached": r.limits_reached, "manifest": r.manifest_path.clone()}),
                );
                return ExitCode::SUCCESS;
            }
            println!(
                "{} file disalin, {} unit, {} file review, {} byte; {:.2} detik.",
                r.files, r.units, r.review, r.bytes, r.elapsed_seconds
            );
            if r.unknown_units != 0 {
                eprintln!(
                    "peringatan: jumlah unit {} file belum diketahui",
                    r.unknown_units
                );
            }
            if !r.complete {
                eprintln!(
                    "peringatan: hasil tidak lengkap, batas {}",
                    r.limits_reached.join(", ")
                );
            }
            println!("manifest -> {}", r.manifest_path);
            ExitCode::SUCCESS
        }
    }
}

fn cmd_extract(p: &Parsed) -> ExitCode {
    let root = PathBuf::from(&p.pos[0]);
    let out = PathBuf::from(p.get("--out").unwrap_or("work/project.po"));
    match project::extract_project(
        &root,
        &out,
        p.get("--locale").unwrap_or("id"),
        p.get("--adapter").unwrap_or("larian_contentlist"),
    ) {
        Err(e) => fail_err(p.json(), &e),
        Ok(r) => {
            if p.json() {
                print_json(
                    &json!({"state": "ready", "files": r.files, "units": r.units, "po": out.display().to_string(), "sidecar": r.sidecar_path.clone(), "warnings": r.warnings}),
                );
                return ExitCode::SUCCESS;
            }
            for w in &r.warnings {
                eprintln!("peringatan: {w}");
            }
            println!("{} file, {} unit -> {}", r.files, r.units, out.display());
            println!("sidecar -> {}", r.sidecar_path);
            ExitCode::SUCCESS
        }
    }
}

fn cmd_apply(p: &Parsed) -> ExitCode {
    let po = PathBuf::from(&p.pos[0]);
    let out = p.get("--out").map(PathBuf::from);
    let source = p.get("--source").map(PathBuf::from);
    let in_place = p.has("--in-place");
    match project::apply_project(
        &po,
        out.as_deref(),
        source.as_deref(),
        in_place,
        p.has("--force"),
        p.has("--include-fuzzy"),
        p.has("--strict-identical"),
    ) {
        Err(e) => fail_err(p.json(), &e),
        Ok(r) => {
            if p.json() {
                print_json(
                    &json!({"state": "ready", "files_written": r.files_written, "units_written": r.units_written, "destination": if in_place { "in-place".to_string() } else { r.destination.clone() }, "backup": r.backup_path.clone(), "unused": r.unused, "warnings": r.warnings.iter().map(|w| json!({"code": w.code, "uid": w.uid, "detail": w.detail})).collect::<Vec<_>>()}),
                );
                return ExitCode::SUCCESS;
            }
            let tujuan = if in_place {
                "in-place".to_string()
            } else {
                r.destination.clone()
            };
            for w in &r.warnings {
                eprintln!("warning\t{}\t{}\t{}", w.code, w.uid, w.detail);
            }
            println!(
                "{} file, {} unit terjemahan -> {}",
                r.files_written, r.units_written, tujuan
            );
            if let Some(backup) = &r.backup_path {
                println!("backup -> {}", backup);
            }
            if r.unused != 0 {
                eprintln!(
                    "peringatan: {} msgstr tidak dipakai (uid tidak ada di file sumber)",
                    r.unused
                );
            }
            if in_place {
                println!(
                    "catatan: sidecar sekarang menyimpan hash lama; apply berikutnya butuh --force sampai extract ulang dari file asli."
                );
            }
            ExitCode::SUCCESS
        }
    }
}

fn cmd_apply_edits(p: &Parsed) -> ExitCode {
    let po = PathBuf::from(&p.pos[0]);
    let edits = PathBuf::from(&p.pos[1]);
    let ledger_path = p
        .get("--ledger")
        .map(PathBuf::from)
        .unwrap_or_else(|| ledger::default_ledger_path(&po));
    let view = p.get("--view").map(PathBuf::from);
    match apply_edits::apply_edits(&po, &edits, Some(&ledger_path), view.as_deref()) {
        Err(e) => fail_err(p.json(), &e),
        Ok(result) => {
            let status = result["status"].as_str().unwrap_or("");
            let batch = result["batch_id"].as_str().unwrap_or("");
            if p.json() {
                print_json(&result);
                return if matches!(status, "applied" | "already_applied" | "recovered") {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                };
            }
            match status {
                "applied" | "already_applied" | "recovered" => {
                    println!("{status}: {batch}");
                    if let Some(accepted) = result.get("accepted") {
                        println!("  {} edit diterapkan", accepted);
                    }
                    ExitCode::SUCCESS
                }
                "stale_base" => {
                    eprintln!("STALE_BASE: {batch}");
                    ExitCode::from(1)
                }
                "rejected" => {
                    let errors = result["errors"].as_array().cloned().unwrap_or_default();
                    eprintln!("DITOLAK: {} error", errors.len());
                    for err in &errors {
                        eprintln!(
                            "  {}: {} - {}",
                            err["uid"].as_str().unwrap_or(""),
                            err["code"].as_str().unwrap_or(""),
                            err["message"].as_str().unwrap_or("")
                        );
                    }
                    ExitCode::from(1)
                }
                _ => {
                    eprintln!("{status}: {batch}");
                    ExitCode::from(1)
                }
            }
        }
    }
}

fn cmd_validate(p: &Parsed) -> ExitCode {
    let po = PathBuf::from(&p.pos[0]);
    let violations = match po::validate_po(&po, p.has("--strict-identical")) {
        Ok(v) => v,
        Err(e) => return fail_err(p.json(), &e),
    };
    if p.json() {
        print_json(
            &json!({"state": if violations.iter().any(|v| v.severity == "error") { "invalid" } else { "ok" }, "po": po.display().to_string(), "violations": violations.iter().map(|v| json!({"severity": v.severity, "code": v.code, "uid": v.uid, "detail": v.detail})).collect::<Vec<_>>()}),
        );
        return if violations.iter().any(|v| v.severity == "error") {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        };
    }
    if violations.is_empty() {
        println!("OK: {} tidak ada pelanggaran", po.display());
        return ExitCode::SUCCESS;
    }
    for v in &violations {
        println!("{}\t{}\t{}\t{}", v.severity, v.code, v.uid, v.detail);
    }
    eprintln!("{} pelanggaran", violations.len());
    if violations.iter().any(|v| v.severity == "error") {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn cmd_export_view(p: &Parsed) -> ExitCode {
    let po = PathBuf::from(&p.pos[0]);
    let out = PathBuf::from(p.get("--out").unwrap_or("work/view.json"));
    if out
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase().ends_with(".meta.json"))
        .unwrap_or(false)
    {
        return fail(
            p.json(),
            &format!(
                "--out tidak boleh menimpa PO/sidecar/ledger: {}",
                out.display()
            ),
            2,
        );
    }
    match export::write_view(&po, &out) {
        Err(e) => fail_err(p.json(), &e),
        Ok(data) => {
            if p.json() {
                print_json(
                    &json!({"state": "ready", "total": data["total"], "translated": data["translated"], "fuzzy": data["fuzzy"], "out": out.display().to_string()}),
                );
                return ExitCode::SUCCESS;
            }
            println!(
                "{} unit, {} translated, {} fuzzy -> {}",
                data["total"],
                data["translated"],
                data["fuzzy"],
                out.display()
            );
            ExitCode::SUCCESS
        }
    }
}

fn cmd_translate(p: &Parsed) -> ExitCode {
    let po = PathBuf::from(&p.pos[0]);
    let timeout: f64 = p
        .get("--timeout")
        .and_then(|v| py_float_parse(v))
        .unwrap_or(240.0);
    let ledger_path = p
        .get("--ledger")
        .map(PathBuf::from)
        .unwrap_or_else(|| ledger::default_ledger_path(&po));
    let limit: i64 = p.get("--limit").and_then(py_int).map(|n| n.clamp(0, i64::MAX as i128) as i64).unwrap_or(0);
    let concurrency: i64 = p
        .get("--concurrency")
        .and_then(py_int)
        .map(|n| n as i64)
        .unwrap_or(2);
    let dry_run = p.has("--dry-run");
    let provider_name = p.get("--provider").unwrap_or("fake");
    let is_openai = matches!(
        provider_name,
        "openai" | "openai-compatible" | "openrouter" | "groq"
    );
    let (model, base_url) = if is_openai {
        let Some(model) = p.get("--model") else {
            return fail_err(p.json(), &GtError::new("provider openai butuh --base-url dan --model"));
        };
        let Some(base_url) = p.get("--base-url") else {
            return fail_err(p.json(), &GtError::new("provider openai butuh --base-url dan --model"));
        };
        (model, base_url)
    } else {
        (
            p.get("--model").unwrap_or("translategemma:4b"),
            p.get("--base-url").unwrap_or("http://127.0.0.1:11434"),
        )
    };
    let api_key = env_key(p);
    let instruction = match read_extra_instruction(p) {
        Ok(text) => text,
        Err(e) => return fail_err(p.json(), &e),
    };
    let mut provider = match providers::make_provider(
        provider_name,
        model,
        base_url,
        api_key.as_deref(),
        timeout,
    ) {
        Ok(pr) => pr,
        Err(e) => return fail_err(p.json(), &e),
    };
    if !instruction.is_empty() {
        provider.set_extra_instruction(&instruction);
    }
    let json_mode = p.json();
    let mut progress = |done: usize, total: usize, rejected: usize| {
        if total > 0 && !json_mode {
            println!("  {done}/{total} unit, {rejected} ditolak");
            let _ = std::io::stdout().flush();
        }
    };
    let result = translate::translate_po(
        &po,
        provider.as_mut(),
        &ledger_path,
        limit,
        p.has("--force"),
        concurrency,
        p.get("--source-lang").unwrap_or("en"),
        p.get("--target-lang").unwrap_or("id"),
        dry_run,
        &mut progress,
    );
    provider.aclose();
    let report = match result {
        Ok(r) => r,
        Err(e) => return fail_err(p.json(), &e),
    };
    if p.json() {
        print_json(
            &json!({"state": if !report.errors.is_empty() { "error" } else { "ready" }, "dry_run": dry_run, "total": report.total, "already": report.already, "resumed": report.resumed, "translated": report.translated, "rejected": report.rejected, "empty_source": report.empty_source, "remaining": report.remaining, "ledger": ledger_path.display().to_string(), "errors": report.errors, "violations": report.violations.iter().map(|v| json!({"code": v.code, "uid": v.uid, "detail": v.detail})).collect::<Vec<_>>()}),
        );
        if !report.errors.is_empty() {
            return ExitCode::from(2);
        }
        if report.rejected > 0 && report.translated == 0 && !dry_run {
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
    }
    if dry_run {
        let mut akan = report.remaining - report.rejected;
        if limit > 0 {
            akan = akan.min(limit.max(0) as usize);
        }
        println!(
            "dry-run: {akan} unit akan diterjemahkan, {} ditolak karena terlalu panjang",
            report.rejected
        );
        println!(
            "dry-run: total {}, sudah {}, dari ledger {}, sumber kosong {}",
            report.total, report.already, report.resumed, report.empty_source
        );
        return ExitCode::SUCCESS;
    }
    println!("total          : {}", report.total);
    println!("already        : {}", report.already);
    println!("resumed        : {}", report.resumed);
    println!("diterjemahkan  : {}", report.translated);
    println!("rejected       : {}", report.rejected);
    println!("sumber kosong  : {}", report.empty_source);
    println!("remaining      : {}", report.remaining);
    println!("ledger         : {}", ledger_path.display());
    if report.rejected > 0 {
        eprintln!(
            "peringatan: {} unit ditolak validator dan tidak masuk ledger",
            report.rejected
        );
        for v in report.violations.iter().take(20) {
            eprintln!("  {}\t{}\t{}", v.code, v.uid, v.detail);
        }
        if report.violations.len() > 20 {
            eprintln!("  ... {} pelanggaran lain", report.violations.len() - 20);
        }
    }
    if !report.errors.is_empty() {
        for message in &report.errors {
            eprintln!("error: {message}");
        }
        eprintln!("GAGAL: provider berhenti; ledger aman, jalankan ulang untuk resume.");
        return ExitCode::from(2);
    }
    if report.rejected > 0 && report.translated == 0 {
        eprintln!("GAGAL: tidak ada terjemahan yang masuk ledger; semua ditolak validator.");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

fn env_key(p: &Parsed) -> Option<String> {
    let name = p.get("--api-key-env").unwrap_or("GTRANS_API_KEY");
    std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
}

fn cmd_ai_provider(p: &Parsed) -> ExitCode {
    let base = p.get("--base-url").unwrap();
    let timeout: f64 = p
        .get("--timeout")
        .and_then(|v| py_float_parse(v))
        .unwrap_or(60.0);
    let key = env_key(p);
    let models = match providers::list_models(base, key.as_deref(), timeout) {
        Ok(m) => m,
        Err(e) => return fail_err(p.json(), &GtError::new(e.0)),
    };
    if p.json() {
        print_json(&json!({"state": "ready", "models": models}));
        return ExitCode::SUCCESS;
    }
    if models.is_empty() {
        println!("server tidak mendukung daftar model");
        return ExitCode::SUCCESS;
    }
    for model in &models {
        println!("{model}");
    }
    ExitCode::SUCCESS
}

fn cmd_ai_translate(p: &Parsed) -> ExitCode {
    let request_path = PathBuf::from(&p.pos[0]);
    let base = p.get("--base-url").unwrap();
    let model = p.get("--model").unwrap();
    let target_lang = p.get("--target-lang").unwrap_or("id");
    let source_lang = p.get("--source-lang").unwrap_or("en");
    let locale = target_lang;
    let timeout: f64 = p
        .get("--timeout")
        .and_then(|v| py_float_parse(v))
        .unwrap_or(240.0);
    let concurrency: i64 = p
        .get("--concurrency")
        .and_then(py_int)
        .map(|n| n as i64)
        .unwrap_or(2);
    let items = match read_request_items(&request_path) {
        Ok(items) => items,
        Err(e) => return fail_err(p.json(), &e),
    };
    let instruction = match read_extra_instruction(p) {
        Ok(text) => text,
        Err(e) => return fail_err(p.json(), &e),
    };
    let key = env_key(p);
    let provider = match providers::make_provider(
        "openai",
        model,
        base,
        key.as_deref(),
        timeout,
    ) {
        Ok(pr) => pr,
        Err(e) => return fail_err(p.json(), &e),
    };
    if !instruction.is_empty() {
        provider.set_extra_instruction(&instruction);
    }
    if let Some(max_rpm) = p
        .get("--max-rpm")
        .and_then(py_int)
        .filter(|n| *n > 0)
    {
        provider.set_max_rpm(max_rpm as u32);
    }
    let (results, errors) = match translate::translate_items(
        &*provider,
        &items,
        source_lang,
        target_lang,
        locale,
        concurrency,
    ) {
        Ok(pair) => pair,
        Err(e) => return fail_err(p.json(), &e),
    };
    let learned_rpm = provider.learned_rpm();
    if p.json() {
        let mut out = json!({
            "state": if errors.is_empty() { "ready" } else { "error" },
            "results": results.iter().map(|r| json!({
                "uid": r.uid,
                "target": r.target,
                "violations": r.violations.iter().map(|v| json!({
                    "code": v.code,
                    "detail": v.detail,
                    "severity": v.severity,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "errors": errors,
        });
        if let Some(rpm) = learned_rpm {
            out["max_rpm"] = json!(rpm);
        }
        if !instruction.trim().is_empty() {
            out["instruction"] = json!(instruction);
        }
        print_json(&out);
        if !errors.is_empty() {
            return ExitCode::from(2);
        }
        return ExitCode::SUCCESS;
    }
    println!("{} item selesai", results.len());
    if !errors.is_empty() {
        for message in &errors {
            eprintln!("error: {message}");
        }
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}

fn read_request_items(path: &Path) -> Result<Vec<(String, String)>, GtError> {
    let text = pycompat::read_text_utf8(path)?;
    let data: Value =
        serde_json::from_str(&text).map_err(|e| GtError::new(py_json_error(&text, &e)))?;
    let Some(data) = data.as_object() else {
        return Err(GtError::new("request harus objek JSON"));
    };
    let items = data
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| GtError::new("request harus punya array items"))?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            return Err(GtError::new("setiap item harus objek"));
        };
        let uid = obj
            .get("uid")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| GtError::new("setiap item butuh uid non-kosong"))?;
        let source = obj
            .get("source")
            .and_then(Value::as_str)
            .ok_or_else(|| GtError::new("setiap item butuh source string"))?;
        out.push((uid.to_string(), source.to_string()));
    }
    Ok(out)
}

fn cmd_import_folder(p: &Parsed) -> ExitCode {
    let sources: Vec<PathBuf> = p
        .pos
        .iter()
        .map(|x| {
            if x.is_empty() {
                PathBuf::from(".")
            } else {
                PathBuf::from(x)
            }
        })
        .collect(); // Path("") == "."
    let project = PathBuf::from(p.get("--project").unwrap());
    let unpack = p
        .order
        .iter()
        .rev()
        .find(|o| *o == "--unpack" || *o == "--no-unpack")
        .map(|o| o == "--unpack")
        .unwrap_or(true);
    let (source, files): (PathBuf, Option<Vec<String>>) =
        if sources.len() > 1 || sources[0].is_file() {
            (
                sources[0]
                    .parent()
                    .map(|x| x.to_path_buf())
                    .unwrap_or_default(),
                Some(p.pos.clone()),
            )
        } else {
            (sources[0].clone(), None)
        };
    let confirmed: Option<Value> = match p.get("--report") {
        None => None,
        Some(report) => {
            let parsed = pycompat::read_text_utf8(Path::new(report)).and_then(|text| {
                serde_json::from_str::<Value>(&text)
                    .map_err(|e| GtError::new(py_json_error(&text, &e)))
            });
            match parsed {
                Ok(v) if v.is_object() => Some(v),
                Ok(_) => {
                    Some(json!({"invalid_report": "confirmed scan report must be a JSON object"}))
                }
                Err(e) => Some(json!({"invalid_report": e.0})),
            }
        }
    };
    let result = import_folder::import_folder(
        &source,
        &project,
        p.get("--locale").unwrap_or("id"),
        unpack,
        confirmed.as_ref(),
        files.as_deref(),
    );
    println!(
        "{}",
        pycompat::json_dumps(&result, &JsonOpts::ascii_compact_default())
    );
    if let Some(errors) = result["errors"].as_array() {
        for error in errors {
            eprintln!(
                "{}: {}",
                error["path"].as_str().unwrap_or(""),
                error["reason"].as_str().unwrap_or("")
            );
        }
    }
    if result["state"].as_str() != Some("ready") {
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

fn cmd_build_archives(p: &Parsed) -> ExitCode {
    let workspace = PathBuf::from(&p.pos[0]);
    let out = PathBuf::from(p.get("--out").unwrap());
    let result = archive_build::build_archives(&workspace, &out);
    println!(
        "{}",
        pycompat::json_dumps(&result, &JsonOpts::ascii_compact_default())
    );
    if let Some(errors) = result["errors"].as_array() {
        for error in errors {
            eprintln!("{}", error["reason"].as_str().unwrap_or(""));
        }
    }
    if result["state"].as_str() != Some("ready") {
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(opts: &[(&str, &str)]) -> Parsed {
        Parsed {
            pos: Vec::new(),
            opts: opts
                .iter()
                .map(|(k, v)| (k.to_string(), Some(v.to_string())))
                .collect(),
            order: Vec::new(),
        }
    }

    #[test]
    fn extra_instruction_sources_and_limit() {
        assert_eq!(read_extra_instruction(&parsed(&[])).unwrap(), "");
        assert_eq!(
            read_extra_instruction(&parsed(&[("--instruction", "Santai.")])).unwrap(),
            "Santai."
        );
        let path = std::env::temp_dir().join("gtrans-test-instruction.txt");
        std::fs::write(&path, "File dulu.\n").unwrap();
        let p = parsed(&[
            ("--instruction-file", path.to_str().unwrap()),
            ("--instruction", "Flag kemudian."),
        ]);
        assert_eq!(
            read_extra_instruction(&p).unwrap(),
            "File dulu.\n\nFlag kemudian."
        );
        let _ = std::fs::remove_file(&path);
        let too_long = "x".repeat(4001);
        let err = read_extra_instruction(&parsed(&[("--instruction", &too_long)])).unwrap_err();
        assert_eq!(err.0, "instruksi maksimal 4000 karakter");
        let ok = "x".repeat(4000);
        assert_eq!(
            read_extra_instruction(&parsed(&[("--instruction", &ok)])).unwrap(),
            ok
        );
        let missing = parsed(&[("--instruction-file", "no-such-file-instruction.txt")]);
        assert!(read_extra_instruction(&missing).is_err());
    }
}
