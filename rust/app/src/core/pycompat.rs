//! Python-semantics helpers: json.dumps formatting, float repr, OSError
//! text, path resolution. Byte-for-byte bar (ADR-004) lives here.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::types::{GtError, GtResult};

pub struct JsonOpts {
    pub ensure_ascii: bool,
    pub indent: Option<usize>,
    pub compact: bool, // separators=(",", ":")
}

impl JsonOpts {
    pub fn ascii_indent2() -> Self {
        Self {
            ensure_ascii: true,
            indent: Some(2),
            compact: false,
        }
    }
    pub fn utf8_indent2() -> Self {
        Self {
            ensure_ascii: false,
            indent: Some(2),
            compact: false,
        }
    }
    pub fn ascii_compact_default() -> Self {
        // json.dumps(x, ensure_ascii=True): separators (", ", ": ")
        Self {
            ensure_ascii: true,
            indent: None,
            compact: false,
        }
    }
    pub fn utf8_separators_compact() -> Self {
        Self {
            ensure_ascii: false,
            indent: None,
            compact: true,
        }
    }
}

fn escape_str(s: &str, ensure_ascii: bool, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if ensure_ascii && (c as u32) > 0x7e => {
                let cp = c as u32;
                if cp > 0xffff {
                    let v = cp - 0x10000;
                    out.push_str(&format!(
                        "\\u{:04x}\\u{:04x}",
                        0xd800 + (v >> 10),
                        0xdc00 + (v & 0x3ff)
                    ));
                } else {
                    out.push_str(&format!("\\u{:04x}", cp));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Python float repr as used by json.dumps / str(float).
pub fn py_float(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if v == 0.0 {
        return if v.is_sign_negative() {
            "-0.0".into()
        } else {
            "0.0".into()
        };
    }
    // Rust Display gives shortest round-trip decimal without exponent for
    // many values; Python switches to exponent for >=1e16 or <1e-4.
    let av = v.abs();
    if av >= 1e16 || av < 1e-4 {
        let s = format!("{:e}", v); // e.g. 1e20, 1.5e-5
        let (mant, exp) = s.split_once('e').unwrap();
        let exp: i32 = exp.parse().unwrap();
        let mant = if mant.contains('.') {
            mant.to_string()
        } else {
            format!("{mant}.0")
        };
        // Python json uses repr: 1e+20 (no .0 in exponent form for json? repr(1e20)='1e+20')
        let mant = mant.strip_suffix(".0").unwrap_or(&mant).to_string();
        return format!(
            "{}e{}{:02}",
            mant,
            if exp < 0 { "-" } else { "+" },
            exp.abs()
        );
    }
    let s = format!("{v}");
    if s.contains('.') || s.contains('e') {
        s
    } else {
        format!("{s}.0")
    }
}

fn write_json(v: &Value, opts: &JsonOpts, level: usize, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if n.is_f64() {
                out.push_str(&py_float(n.as_f64().unwrap()));
            } else if let Some(i) = n.as_i64() {
                out.push_str(&i.to_string());
            } else if let Some(u) = n.as_u64() {
                out.push_str(&u.to_string());
            }
        }
        Value::String(s) => escape_str(s, opts.ensure_ascii, out),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if opts.indent.is_none() && !opts.compact {
                        out.push(' ');
                    }
                }
                if let Some(ind) = opts.indent {
                    out.push('\n');
                    out.push_str(&" ".repeat(ind * (level + 1)));
                }
                write_json(item, opts, level + 1, out);
            }
            if let Some(ind) = opts.indent {
                out.push('\n');
                out.push_str(&" ".repeat(ind * level));
            }
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, val)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if opts.indent.is_none() && !opts.compact {
                        out.push(' ');
                    }
                }
                if let Some(ind) = opts.indent {
                    out.push('\n');
                    out.push_str(&" ".repeat(ind * (level + 1)));
                }
                escape_str(k, opts.ensure_ascii, out);
                out.push(':');
                if !opts.compact {
                    out.push(' ');
                }
                write_json(val, opts, level + 1, out);
            }
            if let Some(ind) = opts.indent {
                out.push('\n');
                out.push_str(&" ".repeat(ind * level));
            }
            out.push('}');
        }
    }
}

pub fn json_dumps(v: &Value, opts: &JsonOpts) -> String {
    let mut out = String::new();
    write_json(v, opts, 0, &mut out);
    out
}

/// Python f"{n:,}" thousands separator.
pub fn thousands(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if neg { format!("-{out}") } else { out }
}

/// Python str(OSError) for common cases: "[Errno N] <strerror>: '<path>'"
pub fn py_os_error(e: &std::io::Error, path: Option<&Path>) -> String {
    let errno = e.raw_os_error().unwrap_or(0);
    let msg = match e.kind() {
        std::io::ErrorKind::NotFound => "No such file or directory",
        std::io::ErrorKind::PermissionDenied => "Permission denied",
        std::io::ErrorKind::AlreadyExists => "File exists",
        std::io::ErrorKind::IsADirectory => "Is a directory",
        std::io::ErrorKind::NotADirectory => "Not a directory",
        std::io::ErrorKind::InvalidInput => "Invalid argument",
        _ => {
            return match path {
                Some(p) => format!("{e}: '{}'", p.display()),
                None => format!("{e}"),
            };
        }
    };
    match path {
        Some(p) => format!("[Errno {errno}] {msg}: '{}'", p.display()),
        None => format!("[Errno {errno}] {msg}"),
    }
}

pub fn io_err(e: std::io::Error, path: &Path) -> GtError {
    GtError::new(py_os_error(&e, Some(path)))
}

pub fn read_bytes(path: &Path) -> GtResult<Vec<u8>> {
    std::fs::read(path).map_err(|e| io_err(e, path))
}

pub fn read_text_utf8(path: &Path) -> GtResult<String> {
    let bytes = read_bytes(path)?;
    String::from_utf8(bytes).map_err(|e| {
        // Python UnicodeDecodeError text
        let err = e.utf8_error();
        let start = err.valid_up_to();
        let (reason, end) = match err.error_len() {
            Some(l) => ("invalid start byte", start + l),
            None => ("unexpected end of data", e.as_bytes().len()),
        };
        let byte = e.as_bytes().get(start).copied().unwrap_or(0);
        GtError::new(format!(
            "'utf-8' codec can't decode byte 0x{byte:02x} in position {start}: {reason}"
        ))
        .with_end(end)
    })
}

impl GtError {
    fn with_end(self, _end: usize) -> Self {
        self
    }
}

/// Path.resolve() approximation: absolute, normalized, symlinks resolved
/// for the existing prefix (Python strict=False).
pub fn resolve(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    // Resolve symlinks on longest existing prefix, then normalize rest.
    let mut prefix = abs.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(canon) = std::fs::canonicalize(&prefix) {
            let mut out = canon;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return normalize(&out);
        }
        match prefix.file_name() {
            Some(name) => {
                rest.push(name.to_os_string());
                prefix.pop();
            }
            None => return normalize(&abs),
        }
    }
}

pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Python Path.is_relative_to on resolved paths.
pub fn is_relative_to(path: &Path, base: &Path) -> bool {
    path.starts_with(base)
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    format!("{:x}", h.finalize())
}

pub fn sha256_file(path: &Path) -> GtResult<String> {
    Ok(sha256_hex(&read_bytes(path)?))
}

/// UTC now as (year,mon,day,hour,min,sec,micro) without chrono.
pub fn now_utc() -> (i64, u32, u32, u32, u32, u32, u32) {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs() as i64;
    let micro = dur.subsec_micros();
    let days = secs.div_euclid(86400);
    let tod = secs.rem_euclid(86400);
    // civil from days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (
        year,
        m,
        d,
        (tod / 3600) as u32,
        ((tod % 3600) / 60) as u32,
        (tod % 60) as u32,
        micro,
    )
}

/// datetime.now(timezone.utc).isoformat() — microseconds only if nonzero,
/// offset +00:00.
pub fn now_isoformat_utc() -> String {
    let (y, mo, d, h, mi, s, us) = now_utc();
    if us == 0 {
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}+00:00")
    } else {
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{us:06}+00:00")
    }
}

/// isoformat(timespec="seconds")
pub fn now_isoformat_seconds_utc() -> String {
    let (y, mo, d, h, mi, s, _) = now_utc();
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}+00:00")
}

/// strftime("%Y-%m-%dT%H:%M:%SZ")
pub fn now_strftime_z() -> String {
    let (y, mo, d, h, mi, s, _) = now_utc();
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Python str.strip() whitespace set (str.isspace) approximation: Rust
/// char::is_whitespace plus \x1c-\x1f and \x85 which Python treats as space.
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

pub fn py_is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}
