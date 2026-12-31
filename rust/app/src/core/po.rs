//! Port of gt/po.py: format kanonik PO/POT + sidecar JSON.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use indexmap::IndexMap;
use serde_json::{Map, Value};

use super::lang::casefold;
use super::ledger::default_ledger_path;
use super::polib::{self, POEntry, POFile};
use super::pycompat::{JsonOpts, io_err, json_dumps, now_isoformat_seconds_utc, py_float, resolve};
use super::types::{GtError, GtResult, Unit, Violation};
use super::validate::validate_unit;

pub const SCHEMA: i64 = 1;

pub const PLURAL_FORMS: &[(&str, &str)] = &[
    ("id", "nplurals=1; plural=0;"),
    ("en", "nplurals=2; plural=(n != 1);"),
    ("es", "nplurals=2; plural=(n != 1);"),
    ("pt", "nplurals=2; plural=(n > 1);"),
    ("pt-BR", "nplurals=2; plural=(n > 1);"),
    ("fr", "nplurals=2; plural=(n > 1);"),
    ("de", "nplurals=2; plural=(n != 1);"),
    ("it", "nplurals=2; plural=(n != 1);"),
    ("nl", "nplurals=2; plural=(n != 1);"),
    (
        "ru",
        "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2);",
    ),
    (
        "pl",
        "nplurals=3; plural=(n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2);",
    ),
    ("tr", "nplurals=2; plural=(n != 1);"),
    ("vi", "nplurals=1; plural=0;"),
    ("th", "nplurals=1; plural=0;"),
    ("zh", "nplurals=1; plural=0;"),
    ("zh-Hans", "nplurals=1; plural=0;"),
    ("ja", "nplurals=1; plural=0;"),
    ("ko", "nplurals=1; plural=0;"),
    (
        "ar",
        "nplurals=6; plural=(n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 && n%100<=10 ? 3 : n%100>=11 && n%100<=99 ? 4 : 5);",
    ),
    ("jv", "nplurals=1; plural=0;"),
    ("su", "nplurals=1; plural=0;"),
    ("ms", "nplurals=1; plural=0;"),
    ("fil", "nplurals=2; plural=(n != 1 && n != 2 && n != 3);"),
    ("tl", "nplurals=2; plural=(n != 1 && n != 2 && n != 3);"),
    ("hi", "nplurals=2; plural=(n != 1);"),
    ("bn", "nplurals=2; plural=(n != 1);"),
    ("ur", "nplurals=2; plural=(n != 1);"),
    ("fa", "nplurals=2; plural=(n > 1);"),
    (
        "he",
        "nplurals=4; plural=(n==1 ? 0 : n==2 ? 1 : n>10 && n%10==0 ? 2 : 3);",
    ),
    (
        "uk",
        "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2);",
    ),
    (
        "sr",
        "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2);",
    ),
    (
        "hr",
        "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2);",
    ),
    (
        "bs",
        "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2);",
    ),
    (
        "cs",
        "nplurals=3; plural=(n==1 ? 0 : n>=2 && n<=4 ? 1 : 2);",
    ),
    (
        "sk",
        "nplurals=3; plural=(n==1 ? 0 : n>=2 && n<=4 ? 1 : 2);",
    ),
    ("hu", "nplurals=2; plural=(n != 1);"),
    (
        "ro",
        "nplurals=3; plural=(n==1 ? 0 : (n==0 || (n%100>0 && n%100<20)) ? 1 : 2);",
    ),
    ("bg", "nplurals=2; plural=(n != 1);"),
    ("el", "nplurals=2; plural=(n != 1);"),
    ("sv", "nplurals=2; plural=(n != 1);"),
    ("da", "nplurals=2; plural=(n != 1);"),
    ("fi", "nplurals=2; plural=(n != 1);"),
    ("nb", "nplurals=2; plural=(n != 1);"),
    ("no", "nplurals=2; plural=(n != 1);"),
    ("ca", "nplurals=2; plural=(n != 1);"),
    ("ta", "nplurals=2; plural=(n != 1);"),
    ("te", "nplurals=2; plural=(n != 1);"),
    ("ml", "nplurals=2; plural=(n != 1);"),
    ("kn", "nplurals=2; plural=(n != 1);"),
];

pub fn plural_forms(locale: &str) -> &'static str {
    let normalized = locale.replace('_', "-");
    let language = normalized.split('-').next().unwrap_or("").to_lowercase();
    for (key, value) in PLURAL_FORMS {
        if *key == normalized {
            return value;
        }
    }
    for (key, value) in PLURAL_FORMS {
        if *key == language {
            return value;
        }
    }
    PLURAL_FORMS[1].1 // en
}

// ------------------------------------------------------------ path utils
// Python pathlib semantics that Rust Path does not share.

/// str(Path(p)) on POSIX: collapses redundant separators and '.'
/// components, drops trailing slash, '' and '.' become '.'.
pub fn py_path_str(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if raw.is_empty() {
        return ".".to_string();
    }
    // Python preserves exactly two leading slashes (UNC-ish on POSIX)
    let double_slash = raw.starts_with("//") && !raw.starts_with("///");
    let mut parts: Vec<String> = Vec::new();
    let mut absolute = false;
    let mut has_prefix = false;
    for comp in path.components() {
        match comp {
            Component::RootDir => absolute = true,
            Component::CurDir => {}
            Component::ParentDir => parts.push("..".to_string()),
            Component::Normal(os) => parts.push(os.to_string_lossy().into_owned()),
            Component::Prefix(prefix) => {
                has_prefix = true;
                // Windows prefix: drive `D:` or UNC `\\server\share`.
                // Normalize separators; the prefix already anchors the
                // path, so no leading '/' may be added ("/D:/..." is an
                // invalid pathname on Windows, os error 161).
                let normalized = prefix
                    .as_os_str()
                    .to_string_lossy()
                    .replace('\\', "/")
                    .trim_end_matches('/')
                    .to_string();
                // Verbatim prefix from canonicalize() ("\\?\D:",
                // "\\?\UNC\...") becomes "//?/D:" / "//?/UNC/..." after
                // separator normalization; "//?/..." is not a valid
                // extended-length path (os error 161). Drop the marker
                // regardless of how many leading slashes it carried.
                let stripped = normalized.trim_start_matches('/');
                let p = if let Some(rest) = stripped.strip_prefix("?/UNC/") {
                    format!("//{rest}")
                } else if let Some(rest) = stripped.strip_prefix("?/") {
                    rest.to_string()
                } else {
                    normalized
                };
                parts.push(p);
            }
        }
    }
    if parts.is_empty() {
        return if absolute {
            if double_slash {
                "//".into()
            } else {
                "/".into()
            }
        } else {
            ".".into()
        };
    }
    let joined = parts.join("/");
    if has_prefix {
        joined
    } else if absolute {
        if double_slash {
            format!("//{joined}")
        } else {
            format!("/{joined}")
        }
    } else {
        joined
    }
}

/// Path(p).name
pub fn py_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Path(p).parent (never empty: '.' for a bare name)
pub fn py_parent(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => {
            if path.is_absolute() {
                PathBuf::from("/")
            } else {
                PathBuf::from(".")
            }
        }
    }
}

/// Path(p).suffix: '' for '.po', 'a.', '..'; '.po' for '..po'/'a.po'.
pub fn py_suffix(path: &Path) -> String {
    let name = py_name(path);
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => name[i..].to_string(),
        _ => String::new(),
    }
}

/// Path(p).with_suffix(suffix): replaces the last suffix; the new
/// suffix may itself contain dots ('.meta.json' replaces '.po').
pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let name = py_name(path);
    let stem = match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => &name[..i],
        _ => &name[..],
    };
    let new_name = format!("{stem}{suffix}");
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    if parent.as_os_str().is_empty() {
        PathBuf::from(new_name)
    } else {
        parent.join(new_name)
    }
}

pub fn sidecar_path(po_path: &Path) -> PathBuf {
    with_suffix(po_path, ".meta.json")
}

pub fn project_control_paths(po_path: &Path) -> IndexMap<String, PathBuf> {
    let mut out = IndexMap::new();
    out.insert("PO kerja".to_string(), po_path.to_path_buf());
    out.insert("sidecar".to_string(), sidecar_path(po_path));
    out.insert("ledger".to_string(), default_ledger_path(po_path));
    out.insert(
        "journal".to_string(),
        PathBuf::from(format!("{}.apply.journal", po_path.display())),
    );
    out.insert(
        "batchlog".to_string(),
        PathBuf::from(format!("{}.batches.tsv", po_path.display())),
    );
    out.insert(
        "lock PO".to_string(),
        PathBuf::from(format!("{}.lock", po_path.display())),
    );
    out.insert(
        "view default".to_string(),
        py_parent(po_path).join("view.json"),
    );
    out
}

fn samefile(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(ma), Ok(mb)) => ma.dev() == mb.dev() && ma.ino() == mb.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        false
    }
}

pub fn check_path_aliases(paths: &[(String, PathBuf)]) -> GtResult<()> {
    let resolved: Vec<(&String, PathBuf)> = paths
        .iter()
        .map(|(role, path)| (role, resolve(path)))
        .collect();
    for (i, (role, path)) in resolved.iter().enumerate() {
        for (other_role, other) in &resolved[..i] {
            if path == other || (path.exists() && other.exists() && samefile(path, other)) {
                return Err(GtError::new(format!(
                    "path alias tidak diizinkan: {role} dan {other_role}: {}",
                    py_path_str(path)
                )));
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ PO IO

pub fn write_po(units: &[Unit], po_path: &Path, locale: &str) -> GtResult<PathBuf> {
    let mut po = POFile::new();
    po.metadata = [
        ("Project-Id-Version", "gt"),
        ("Language", locale),
        ("MIME-Version", "1.0"),
        ("Content-Type", "text/plain; charset=UTF-8"),
        ("Content-Transfer-Encoding", "8bit"),
        ("Plural-Forms", plural_forms(locale)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    for unit in units {
        let mut entry = POEntry {
            msgid: unit.source.clone(),
            msgctxt: Some(unit.uid.clone()),
            msgstr: unit.target.clone(),
            ..POEntry::default()
        };
        if unit.status == "skip" {
            entry.flags.push("no-translate".to_string());
        }
        po.entries.push(entry);
    }
    save_po_atomic(&mut po, po_path)?;
    Ok(po_path.to_path_buf())
}

pub fn read_translations(
    po_path: &Path,
    include_fuzzy: bool,
) -> GtResult<IndexMap<String, String>> {
    let po = polib::pofile(po_path)?;
    let mut out: IndexMap<String, String> = IndexMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    for entry in &po.entries {
        if entry.obsolete {
            continue;
        }
        if let Some(ctx) = &entry.msgctxt {
            if seen.contains(ctx) {
                return Err(GtError::new(format!("msgctxt duplikat di PO: {ctx}")));
            }
            if !ctx.is_empty() {
                seen.insert(ctx.clone());
            }
        }
        if entry.flags.iter().any(|f| f == "no-translate") {
            continue;
        }
        let ctx = match &entry.msgctxt {
            Some(ctx) if !ctx.is_empty() => ctx,
            _ => continue,
        };
        if entry.msgstr.is_empty() {
            continue;
        }
        if entry.flags.iter().any(|f| f == "fuzzy") && !include_fuzzy {
            continue;
        }
        out.insert(ctx.clone(), entry.msgstr.clone());
    }
    Ok(out)
}

/// _replace_atomic: write(tmp) di folder yang sama, fsync,
/// pertahankan mode, os.replace. Tmp dihapus kalau write gagal.
pub fn replace_atomic<F>(path: &Path, write: F) -> GtResult<()>
where
    F: FnOnce(&Path) -> GtResult<()>,
{
    let parent = py_parent(path);
    std::fs::create_dir_all(&parent).map_err(|e| io_err(e, &parent))?;
    let prefix = format!("{}.", py_name(path));
    let tmp = mkstemp(&parent, &prefix, ".tmp")?;
    let result = (|| -> GtResult<()> {
        write(&tmp)?;
        if path.exists() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(path)
                    .map_err(|e| io_err(e, path))?
                    .permissions()
                    .mode()
                    & 0o7777;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))
                    .map_err(|e| io_err(e, &tmp))?;
            }
        }
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&tmp)
            .map_err(|e| io_err(e, &tmp))?;
        handle.sync_all().map_err(|e| io_err(e, &tmp))?;
        drop(handle);
        std::fs::rename(&tmp, path).map_err(|e| io_err(e, path))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn mkstemp(dir: &Path, prefix: &str, suffix: &str) -> GtResult<PathBuf> {
    // tempfile.mkstemp: prefix + 8 random [a-z0-9_] + suffix, O_EXCL, 0o600
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let charset: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
    for _ in 0..1000 {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
            ^ (std::process::id() as u64) << 32
            ^ COUNTER.fetch_add(0x9e3779b97f4a7c15, Ordering::Relaxed);
        let mut state = seed;
        let mut name = String::with_capacity(prefix.len() + 8 + suffix.len());
        name.push_str(prefix);
        for _ in 0..8 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            name.push(charset[(state % 37) as usize] as char);
        }
        name.push_str(suffix);
        let candidate = dir.join(&name);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(handle) => {
                drop(handle);
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_err(e, &candidate)),
        }
    }
    Err(GtError::new("No usable temporary file name found"))
}

pub fn save_po_atomic(po: &mut POFile, path: &Path) -> GtResult<()> {
    require_import_ready(path)?;
    replace_atomic(path, |tmp| po.save(tmp))
}

// ------------------------------------------------------- import readiness

fn read_text_utf8_py(path: &Path) -> GtResult<String> {
    let bytes = std::fs::read(path).map_err(|e| io_err(e, path))?;
    polib::decode_bytes(&bytes, "utf-8")
}

/// json.loads with Python JSONDecodeError message text.
pub fn py_json_loads(raw: &str) -> GtResult<Value> {
    match serde_json::from_str::<Value>(raw) {
        Ok(v) => Ok(v),
        Err(e) => Err(GtError::new(py_json_error(raw, &e))),
    }
}

fn py_json_error(raw: &str, e: &serde_json::Error) -> String {
    let msg = e.to_string();
    let chars: Vec<char> = raw.chars().collect();
    // serde line/column: column is byte-based within the line.
    let (line, col) = (e.line(), e.column());
    let mut byte_pos = 0usize;
    let mut cur_line = 1usize;
    for (i, b) in raw.bytes().enumerate() {
        if cur_line == line {
            byte_pos = i + col.saturating_sub(1);
            break;
        }
        if b == b'\n' {
            cur_line += 1;
        }
        byte_pos = i + 1;
    }
    if cur_line < line {
        byte_pos = raw.len();
    }
    let byte_pos = byte_pos.min(raw.len());
    let mut char_pos = raw[..byte_pos].chars().count();

    let line_col = |pos: usize| -> (usize, usize) {
        let before: String = chars[..pos.min(chars.len())].iter().collect();
        let line = before.matches('\n').count() + 1;
        let col = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        (line, col)
    };
    // Container stack + string state up to char_pos
    let context = |upto: usize| -> (Vec<char>, Option<usize>) {
        let mut stack: Vec<char> = Vec::new();
        let mut in_string = false;
        let mut escaped = false;
        let mut string_start = None;
        for (i, c) in chars.iter().enumerate().take(upto) {
            if in_string {
                if escaped {
                    escaped = false;
                } else if *c == '\\' {
                    escaped = true;
                } else if *c == '"' {
                    in_string = false;
                    string_start = None;
                }
                continue;
            }
            match c {
                '"' => {
                    in_string = true;
                    string_start = Some(i);
                }
                '{' | '[' => stack.push(*c),
                '}' | ']' => {
                    stack.pop();
                }
                _ => {}
            }
        }
        (stack, if in_string { string_start } else { None })
    };

    let py_msg: &str;
    if msg.starts_with("trailing comma") {
        let (stack, _) = context(char_pos);
        py_msg = if stack.last() == Some(&'{') {
            "Expecting property name enclosed in double quotes"
        } else {
            "Expecting value"
        };
    } else if msg.starts_with("EOF while parsing a string") {
        let (_, string_start) = context(chars.len());
        char_pos = string_start.unwrap_or(0);
        py_msg = "Unterminated string starting at";
    } else if msg.starts_with("invalid escape") {
        char_pos = char_pos.saturating_sub(1);
        py_msg = "Invalid \\escape";
    } else if msg.starts_with("EOF while parsing an object") {
        char_pos = chars.len();
        py_msg = "Expecting property name enclosed in double quotes";
    } else if msg.starts_with("EOF while parsing a list") {
        char_pos = chars.len();
        py_msg = "Expecting value";
    } else if msg.starts_with("EOF while parsing a value") {
        // Partial literal (tru/fals/nul) or bare '-' at EOF: Python
        // reports the token start. A number prefix (1e, 1.) is a
        // complete value followed by Extra data / delimiter error.
        let trimmed_len = raw.trim_end().chars().count();
        let mut start = trimmed_len;
        while start > 0 && chars[start - 1].is_ascii_alphabetic() {
            start -= 1;
        }
        let token: String = chars[start..trimmed_len].iter().collect();
        if !token.is_empty()
            && ("true".starts_with(&token)
                || "false".starts_with(&token)
                || "null".starts_with(&token))
        {
            char_pos = start;
            py_msg = "Expecting value";
        } else if trimmed_len > 0
            && chars[trimmed_len - 1] == '-'
            && (trimmed_len == 1
                || matches!(
                    chars[trimmed_len - 2],
                    '[' | '{' | ',' | ':' | ' ' | '\t' | '\n' | '\r'
                ))
        {
            char_pos = trimmed_len - 1;
            py_msg = "Expecting value";
        } else if trimmed_len > 0 && chars[trimmed_len - 1].is_ascii_digit()
            || trimmed_len > 0
                && matches!(chars[trimmed_len - 1], 'e' | 'E' | '.' | '+' | '-')
                && chars[..trimmed_len].iter().any(|c| c.is_ascii_digit())
        {
            // number-ish prefix: error at first invalid char of number
            let (stack, _) = context(chars.len());
            // find start of trailing number token
            let mut nstart = trimmed_len;
            while nstart > 0 && matches!(chars[nstart - 1], '0'..='9' | '.' | 'e' | 'E' | '+' | '-')
            {
                nstart -= 1;
            }
            // Python parses the longest valid number prefix
            let num: String = chars[nstart..trimmed_len].iter().collect();
            let valid_len = valid_json_number_prefix(&num);
            char_pos = nstart + valid_len;
            py_msg = if stack.is_empty() {
                "Extra data"
            } else {
                "Expecting ',' delimiter"
            };
        } else {
            char_pos = chars.len();
            py_msg = "Expecting value";
        }
    } else if msg.starts_with("invalid number") {
        let (stack, _) = context(char_pos);
        py_msg = if stack.is_empty() {
            "Extra data"
        } else {
            "Expecting ',' delimiter"
        };
    } else if msg.starts_with("expected value") || msg.starts_with("expected ident") {
        // Bad literal: Python reports the token start.
        let mut start = char_pos;
        while start > 0
            && chars[start - 1].is_ascii_alphanumeric()
            && chars.get(start).is_some_and(|c| c.is_ascii_alphanumeric())
        {
            start -= 1;
        }
        // serde expected-ident pos is one past the mismatch char;
        // token start may be further back than the alnum run check
        // above when mismatch is at token end (e.g. "tru}").
        if msg.starts_with("expected ident") {
            let mut s2 = char_pos.saturating_sub(1);
            while s2 > 0 && chars[s2 - 1].is_ascii_alphabetic() {
                s2 -= 1;
            }
            start = s2;
        }
        char_pos = start;
        py_msg = "Expecting value";
    } else if msg.starts_with("key must be a string") {
        py_msg = "Expecting property name enclosed in double quotes";
    } else if msg.starts_with("expected `:`") {
        py_msg = "Expecting ':' delimiter";
    } else if msg.starts_with("expected `,` or `}`") || msg.starts_with("expected `,` or `]`") {
        py_msg = "Expecting ',' delimiter";
    } else if msg.starts_with("trailing characters") {
        py_msg = "Extra data";
    } else if msg.starts_with("control character") {
        py_msg = "Invalid control character at";
    } else {
        py_msg = "Expecting value";
    }
    let (line, col) = line_col(char_pos);
    format!("{py_msg}: line {line} column {col} (char {char_pos})")
}

/// Length of the longest valid JSON number prefix of `num`.
fn valid_json_number_prefix(num: &str) -> usize {
    let b: Vec<char> = num.chars().collect();
    let mut i = 0usize;
    if i < b.len() && b[i] == '-' {
        i += 1;
    }
    if i < b.len() && b[i] == '0' {
        i += 1;
    } else {
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i + 1 < b.len() && b[i] == '.' && b[i + 1].is_ascii_digit() {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < b.len() && matches!(b[i], 'e' | 'E') {
        let mut j = i + 1;
        if j < b.len() && matches!(b[j], '+' | '-') {
            j += 1;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            i = j;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
        }
    }
    i
}

/// Python repr() for JSON-shaped values (dict/list/str/num/bool/None).
pub fn py_repr_value(v: &Value) -> String {
    match v {
        Value::Null => "None".to_string(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                py_float(n.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(s) => py_repr_str(s),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(py_repr_value)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, val)| format!("{}: {}", py_repr_str(k), py_repr_value(val)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub fn py_repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c if !c.is_alphanumeric() && (c as u32) > 0x7e && is_py_nonprintable(c) => {
                let cp = c as u32;
                if cp <= 0xff {
                    out.push_str(&format!("\\x{cp:02x}"));
                } else if cp <= 0xffff {
                    out.push_str(&format!("\\u{cp:04x}"));
                } else {
                    out.push_str(&format!("\\U{cp:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

fn is_py_nonprintable(c: char) -> bool {
    // Approximation of str.isprintable() == False beyond ASCII:
    // separators (except space), unassigned/format/surrogate/private use.
    let cp = c as u32;
    matches!(cp,
        0x00a0 | 0x00ad | 0x034f | 0x061c | 0x115f | 0x1160 | 0x17b4 | 0x17b5
        | 0x180e | 0x2000..=0x200f | 0x2028 | 0x2029 | 0x202a..=0x202e
        | 0x202f | 0x205f | 0x2060..=0x206f | 0x3000 | 0xfeff | 0xfff0..=0xffff
        | 0xe000..=0xf8ff)
}

/// Python str() for JSON-shaped values.
pub fn py_str_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr_value(other),
    }
}

fn value_is_absolute_path(v: &Value) -> bool {
    match v {
        Value::String(s) => Path::new(s).is_absolute(),
        _ => false,
    }
}

pub fn require_import_ready(po_path: &Path) -> GtResult<()> {
    let meta = sidecar_path(po_path);
    if !meta.exists() {
        return Ok(());
    }
    let inner = (|| -> GtResult<()> {
        let raw = read_text_utf8_py(&meta)?;
        let data = match py_json_loads(&raw) {
            Ok(v) => v,
            Err(e) => {
                if !raw.contains("\"import_workspace\"") {
                    return Ok(()); // legacy sidecar
                }
                return Err(e);
            }
        };
        let obj = match &data {
            Value::Object(map) => map,
            _ => return Ok(()),
        };
        let workspace = match obj.get("import_workspace") {
            None | Some(Value::Null) => return Ok(()),
            Some(v) => v,
        };
        let workspace = match workspace {
            Value::String(s) if Path::new(s).is_absolute() => s.clone(),
            _ => return Err(GtError::new("import_workspace harus path absolut")),
        };
        let marker_raw = read_text_utf8_py(&Path::new(&workspace).join("import.json"))?;
        let marker = py_json_loads(&marker_raw)?;
        let ready = matches!(&marker, Value::Object(m)
            if m.get("state") == Some(&Value::String("ready".to_string())));
        if !ready {
            return Err(GtError::new(
                "import belum ready; proyek tidak boleh dipakai",
            ));
        }
        Ok(())
    })();
    inner.map_err(|e| GtError::new(format!("import readiness ditolak: {}", e.0)))
}

pub fn write_sidecar(
    po_path: &Path,
    adapter: &str,
    locale: &str,
    source_root: &Path,
    files: &[Value],
    uid_scheme: Option<&str>,
    origin: Option<&Value>,
) -> GtResult<PathBuf> {
    let mut data = Map::new();
    data.insert("schema".into(), Value::from(SCHEMA));
    data.insert("adapter".into(), Value::from(adapter));
    data.insert("locale".into(), Value::from(locale));
    data.insert("created".into(), Value::from(now_isoformat_seconds_utc()));
    data.insert(
        "source_root".into(),
        Value::from(py_path_str(&resolve(source_root))),
    );
    data.insert("files".into(), Value::Array(files.to_vec()));
    if let Some(uid_scheme) = uid_scheme {
        data.insert("uid_scheme".into(), Value::from(uid_scheme));
    }
    if let Some(Value::Object(origin_map)) = origin {
        if !origin_map.is_empty() {
            for (k, v) in origin_map {
                data.insert(k.clone(), v.clone());
            }
        }
    }
    let path = sidecar_path(po_path);
    let text = json_dumps(&Value::Object(data), &JsonOpts::utf8_indent2()) + "\n";
    replace_atomic(&path, |tmp| {
        std::fs::write(tmp, text.as_bytes()).map_err(|e| io_err(e, tmp))
    })?;
    Ok(path)
}

/// _bad_rel for a string: PureWindowsPath drive/root/absolute/'..'.
pub fn bad_rel_str(rel: &str) -> bool {
    if rel.is_empty() {
        return true;
    }
    // drive: X: at start (letter), or UNC \\server\share
    let mut chars = rel.chars();
    if let (Some(_first), Some(':')) = (chars.next(), chars.next()) {
        return true;
    }
    // root: leading separator
    if rel.starts_with('/') || rel.starts_with('\\') {
        return true;
    }
    rel.split(['/', '\\']).any(|part| part == "..")
}

/// _bad_rel(value: object)
pub fn bad_rel_value(value: Option<&Value>) -> bool {
    match value {
        Some(Value::String(s)) => bad_rel_str(s),
        _ => true,
    }
}

pub fn export_relative(value: &str) -> GtResult<String> {
    export_relative_inner(Some(&Value::String(value.to_string())))
}

pub fn export_relative_value(value: Option<&Value>) -> GtResult<String> {
    export_relative_inner(value)
}

fn export_relative_inner(value: Option<&Value>) -> GtResult<String> {
    let bad = || {
        GtError::new(format!(
            "export_path tidak aman: {}",
            value.map(py_repr_value).unwrap_or_else(|| "None".into())
        ))
    };
    if bad_rel_value(value) {
        return Err(bad());
    }
    let value = match value {
        Some(Value::String(s)) => s,
        _ => return Err(bad()),
    };
    let normalized = value.replace('\\', "/");
    for part in normalized.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.trim_end_matches([' ', '.']) != part
            || is_reserved_windows_name(part)
            || part.chars().any(|c| {
                matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
                    || (c as u32) < 32
                    || (c as u32) == 127
            })
        {
            return Err(bad());
        }
    }
    Ok(normalized)
}

fn is_reserved_windows_name(part: &str) -> bool {
    // ^(?:CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\.|$), case-insensitive
    let upper = part.to_uppercase();
    for name in ["CON", "PRN", "AUX", "NUL"] {
        if upper == name || upper.starts_with(&format!("{name}.")) {
            return true;
        }
    }
    for prefix in ["COM", "LPT"] {
        if upper.len() >= 4
            && upper.starts_with(prefix)
            && matches!(upper.as_bytes()[3], b'1'..=b'9')
            && (upper.len() == 4 || upper.as_bytes()[4] == b'.')
        {
            return true;
        }
    }
    false
}

// ------------------------------------------------------------- NFC subset
// Composition pairs (starter, mark U+0300..U+036F) -> composed,
// generated from CPython unicodedata (Unicode 15.0), packed as
// starter(4 hex) mark-offset(2 hex) result(4 hex). Plus Hangul
// algorithmic composition and combining-class ordering for
// U+0300..U+036F. Full NFC for other scripts needs the
// unicode-normalization crate; see report (dep request).

static NFC_PAIRS: &str = concat!(
    "003c38226e003d382260003e38226f00410000c000410100c100410200c200410300c3004104010000410601020041070226",
    "00410800c40041091ea200410a00c500410c01cd00410f020000411102020041231ea00041251e0000412801040042071e02",
    "0042231e040042311e0600430101060043020108004307010a00430c010c00432700c70044071e0a00440c010e0044231e0c",
    "0044271e1000442d1e120044311e0e00450000c800450100c900450200ca0045031ebc004504011200450601140045070116",
    "00450800cb0045091eba00450c011a00450f020400451102060045231eb80045270228004528011800452d1e180045301e1a",
    "0046071e1e00470101f4004702011c0047041e20004706011e004707012000470c01e6004727012200480201240048071e22",
    "0048081e2600480c021e0048231e240048271e2800482e1e2a00490000cc00490100cd00490200ce0049030128004904012a",
    "004906012c004907013000490800cf0049091ec800490c01cf00490f0208004911020a0049231eca004928012e0049301e2c",
    "004a020134004b011e30004b0c01e8004b231e32004b270136004b311e34004c010139004c0c013d004c231e36004c27013b",
    "004c2d1e3c004c311e3a004d011e3e004d071e40004d231e42004e0001f8004e010143004e0300d1004e071e44004e0c0147",
    "004e231e46004e270145004e2d1e4a004e311e48004f0000d2004f0100d3004f0200d4004f0300d5004f04014c004f06014e",
    "004f07022e004f0800d6004f091ece004f0b0150004f0c01d1004f0f020c004f11020e004f1b01a0004f231ecc004f2801ea",
    "0050011e540050071e5600520101540052071e5800520c015800520f021000521102120052231e5a00522701560052311e5e",
    "005301015a005302015c0053071e6000530c01600053231e620053260218005327015e0054071e6a00540c01640054231e6c",
    "005426021a005427016200542d1e700054311e6e00550000d900550100da00550200db0055030168005504016a005506016c",
    "00550800dc0055091ee600550a016e00550b017000550c01d300550f0214005511021600551b01af0055231ee40055241e72",
    "005528017200552d1e760055301e740056031e7c0056231e7e0057001e800057011e8200570201740057071e860057081e84",
    "0057231e880058071e8a0058081e8c0059001ef200590100dd00590201760059031ef800590402320059071e8e0059080178",
    "0059091ef60059231ef4005a010179005a021e90005a07017b005a0c017d005a231e92005a311e9400610000e000610100e1",
    "00610200e200610300e300610401010061060103006107022700610800e40061091ea300610a00e500610c01ce00610f0201",
    "00611102030061231ea10061251e0100612801050062071e030062231e050062311e0700630101070063020109006307010b",
    "00630c010d00632700e70064071e0b00640c010f0064231e0d0064271e1100642d1e130064311e0f00650000e800650100e9",
    "00650200ea0065031ebd00650401130065060115006507011700650800eb0065091ebb00650c011b00650f02050065110207",
    "0065231eb90065270229006528011900652d1e190065301e1b0066071e1f00670101f5006702011d0067041e21006706011f",
    "006707012100670c01e7006727012300680201250068071e230068081e2700680c021f0068231e250068271e2900682e1e2b",
    "0068311e9600690000ec00690100ed00690200ee0069030129006904012b006906012d00690800ef0069091ec900690c01d0",
    "00690f0209006911020b0069231ecb006928012f0069301e2d006a020135006a0c01f0006b011e31006b0c01e9006b231e33",
    "006b270137006b311e35006c01013a006c0c013e006c231e37006c27013c006c2d1e3d006c311e3b006d011e3f006d071e41",
    "006d231e43006e0001f9006e010144006e0300f1006e071e45006e0c0148006e231e47006e270146006e2d1e4b006e311e49",
    "006f0000f2006f0100f3006f0200f4006f0300f5006f04014d006f06014f006f07022f006f0800f6006f091ecf006f0b0151",
    "006f0c01d2006f0f020d006f11020f006f1b01a1006f231ecd006f2801eb0070011e550070071e5700720101550072071e59",
    "00720c015900720f021100721102130072231e5b00722701570072311e5f007301015b007302015d0073071e6100730c0161",
    "0073231e630073260219007327015f0074071e6b0074081e9700740c01650074231e6d007426021b007427016300742d1e71",
    "0074311e6f00750000f900750100fa00750200fb0075030169007504016b007506016d00750800fc0075091ee700750a016f",
    "00750b017100750c01d400750f0215007511021700751b01b00075231ee50075241e73007528017300752d1e770075301e75",
    "0076031e7d0076231e7f0077001e810077011e8300770201750077071e870077081e8500770a1e980077231e890078071e8b",
    "0078081e8d0079001ef300790100fd00790201770079031ef900790402330079071e8f00790800ff0079091ef700790a1e99",
    "0079231ef5007a01017a007a021e91007a07017c007a0c017e007a231e93007a311e9500a8001fed00a801038500a8421fc1",
    "00c2001ea600c2011ea400c2031eaa00c2091ea800c40401de00c50101fa00c60101fc00c60401e200c7011e0800ca001ec0",
    "00ca011ebe00ca031ec400ca091ec200cf011e2e00d4001ed200d4011ed000d4031ed600d4091ed400d5011e4c00d504022c",
    "00d5081e4e00d604022a00d80101fe00dc0001db00dc0101d700dc0401d500dc0c01d900e2001ea700e2011ea500e2031eab",
    "00e2091ea900e40401df00e50101fb00e60101fd00e60401e300e7011e0900ea001ec100ea011ebf00ea031ec500ea091ec3",
    "00ef011e2f00f4001ed300f4011ed100f4031ed700f4091ed500f5011e4d00f504022d00f5081e4f00f604022b00f80101ff",
    "00fc0001dc00fc0101d800fc0401d600fc0c01da0102001eb00102011eae0102031eb40102091eb20103001eb10103011eaf",
    "0103031eb50103091eb30112001e140112011e160113001e150113011e17014c001e50014c011e52014d001e51014d011e53",
    "015a071e64015b071e650160071e660161071e670168011e780169011e79016a081e7a016b081e7b017f071e9b01a0001edc",
    "01a0011eda01a0031ee001a0091ede01a0231ee201a1001edd01a1011edb01a1031ee101a1091edf01a1231ee301af001eea",
    "01af011ee801af031eee01af091eec01af231ef001b0001eeb01b0011ee901b0031eef01b0091eed01b0231ef101b70c01ee",
    "01ea0401ec01eb0401ed02260401e002270401e10228061e1c0229061e1d022e040230022f04023102920c01ef0391001fba",
    "03910103860391041fb90391061fb80391131f080391141f090391451fbc0395001fc803950103880395131f180395141f19",
    "0397001fca03970103890397131f280397141f290397451fcc0399001fda039901038a0399041fd90399061fd803990803aa",
    "0399131f380399141f39039f001ff8039f01038c039f131f48039f141f4903a1141fec03a5001fea03a501038e03a5041fe9",
    "03a5061fe803a50803ab03a5141f5903a9001ffa03a901038f03a9131f6803a9141f6903a9451ffc03ac451fb403ae451fc4",
    "03b1001f7003b10103ac03b1041fb103b1061fb003b1131f0003b1141f0103b1421fb603b1451fb303b5001f7203b50103ad",
    "03b5131f1003b5141f1103b7001f7403b70103ae03b7131f2003b7141f2103b7421fc603b7451fc303b9001f7603b90103af",
    "03b9041fd103b9061fd003b90803ca03b9131f3003b9141f3103b9421fd603bf001f7803bf0103cc03bf131f4003bf141f41",
    "03c1131fe403c1141fe503c5001f7a03c50103cd03c5041fe103c5061fe003c50803cb03c5131f5003c5141f5103c5421fe6",
    "03c9001f7c03c90103ce03c9131f6003c9141f6103c9421ff603c9451ff303ca001fd203ca01039003ca421fd703cb001fe2",
    "03cb0103b003cb421fe703ce451ff403d20103d303d20803d4040608040704100604d004100804d204130104030415000400",
    "04150604d6041508040104160604c104160804dc04170804de041800040d04180404e2041806041904180804e4041a01040c",
    "041e0804e604230404ee042306040e04230804f004230b04f204270804f4042b0804f8042d0804ec04300604d104300804d3",
    "0433010453043500045004350604d7043508045104360604c204360804dd04370804df043800045d04380404e30438060439",
    "04380804e5043a01045c043e0804e704430404ef044306045e04430804f104430b04f304470804f5044b0804f9044d0804ed",
    "045608045704740f047604750f047704d80804da04d90804db04e80804ea04e90804eb1e36041e381e37041e391e5a041e5c",
    "1e5b041e5d1e62071e681e63071e691ea0021eac1ea0061eb61ea1021ead1ea1061eb71eb8021ec61eb9021ec71ecc021ed8",
    "1ecd021ed91f00001f021f00011f041f00421f061f00451f801f01001f031f01011f051f01421f071f01451f811f02451f82",
    "1f03451f831f04451f841f05451f851f06451f861f07451f871f08001f0a1f08011f0c1f08421f0e1f08451f881f09001f0b",
    "1f09011f0d1f09421f0f1f09451f891f0a451f8a1f0b451f8b1f0c451f8c1f0d451f8d1f0e451f8e1f0f451f8f1f10001f12",
    "1f10011f141f11001f131f11011f151f18001f1a1f18011f1c1f19001f1b1f19011f1d1f20001f221f20011f241f20421f26",
    "1f20451f901f21001f231f21011f251f21421f271f21451f911f22451f921f23451f931f24451f941f25451f951f26451f96",
    "1f27451f971f28001f2a1f28011f2c1f28421f2e1f28451f981f29001f2b1f29011f2d1f29421f2f1f29451f991f2a451f9a",
    "1f2b451f9b1f2c451f9c1f2d451f9d1f2e451f9e1f2f451f9f1f30001f321f30011f341f30421f361f31001f331f31011f35",
    "1f31421f371f38001f3a1f38011f3c1f38421f3e1f39001f3b1f39011f3d1f39421f3f1f40001f421f40011f441f41001f43",
    "1f41011f451f48001f4a1f48011f4c1f49001f4b1f49011f4d1f50001f521f50011f541f50421f561f51001f531f51011f55",
    "1f51421f571f59001f5b1f59011f5d1f59421f5f1f60001f621f60011f641f60421f661f60451fa01f61001f631f61011f65",
    "1f61421f671f61451fa11f62451fa21f63451fa31f64451fa41f65451fa51f66451fa61f67451fa71f68001f6a1f68011f6c",
    "1f68421f6e1f68451fa81f69001f6b1f69011f6d1f69421f6f1f69451fa91f6a451faa1f6b451fab1f6c451fac1f6d451fad",
    "1f6e451fae1f6f451faf1f70451fb21f74451fc21f7c451ff21fb6451fb71fbf001fcd1fbf011fce1fbf421fcf1fc6451fc7",
    "1ff6451ff71ffe001fdd1ffe011fde1ffe421fdf219038219a219238219b21943821ae21d03821cd21d23821cf21d43821ce",
    "22033822042208382209220b38220c22233822242225382226223c382241224338224422453822472248382249224d38226d",
    "2261382262226438227022653822712272382274227338227522763822782277382279227a382280227b382281227c3822e0",
    "227d3822e1228238228422833822852286382288228738228922913822e222923822e322a23822ac22a83822ad22a93822ae",
    "22ab3822af22b23822ea22b33822eb22b43822ec22b53822ed",
);
static NFC_CCC_INDEX: &str = "5555555555555555555556444463444442244442244444444444111114444555555559544455544055544445644578878875555555555555";
static NFC_CCC_VALUES: [u8; 10] = [0, 1, 202, 216, 220, 230, 232, 233, 234, 240];

fn combining_class(c: char) -> u8 {
    let cp = c as u32;
    if (0x300..0x370).contains(&cp) {
        let idx = NFC_CCC_INDEX.as_bytes()[(cp - 0x300) as usize] - b'0';
        NFC_CCC_VALUES[idx as usize]
    } else if (0x483..=0x489).contains(&cp) {
        230
    } else if (0x591..=0x5bd).contains(&cp)
        || cp == 0x5bf
        || (0x5c1..=0x5c2).contains(&cp)
        || (0x5c4..=0x5c7).contains(&cp)
    {
        // Hebrew points: varied classes; 230 approximation only
        // affects ordering among themselves (no composition pairs here)
        230
    } else {
        0
    }
}

fn nfc_compose_pair(starter: char, mark: char) -> Option<char> {
    // Hangul: L + V, LV + T
    let (s, m) = (starter as u32, mark as u32);
    if (0x1100..0x1100 + 19).contains(&s) && (0x1161..0x1161 + 21).contains(&m) {
        let l = s - 0x1100;
        let v = m - 0x1161;
        return char::from_u32(0xac00 + (l * 21 + v) * 28);
    }
    if (0xac00..0xd7a4).contains(&s) && (s - 0xac00) % 28 == 0 && (0x11a8..0x11a8 + 27).contains(&m)
    {
        return char::from_u32(s + (m - 0x11a7));
    }
    if !(0x300..0x370).contains(&m) || s >= 0x10000 {
        return None;
    }
    let needle = format!("{s:04x}{:02x}", m - 0x300);
    let bytes = NFC_PAIRS.as_bytes();
    let mut i = 0usize;
    while i + 10 <= bytes.len() {
        if &NFC_PAIRS[i..i + 6] == needle {
            let cp = u32::from_str_radix(&NFC_PAIRS[i + 6..i + 10], 16).ok()?;
            return char::from_u32(cp);
        }
        i += 10;
    }
    None
}

pub fn nfc(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.nfc().collect()
}
pub fn path_identity(value: &str) -> String {
    casefold(&nfc(&value.replace('\\', "/")))
}

pub fn read_sidecar(po_path: &Path) -> GtResult<Value> {
    let path = sidecar_path(po_path);
    if !path.is_file() {
        return Err(GtError::new(format!(
            "sidecar tidak ada: {}",
            py_path_str(&path)
        )));
    }
    let raw = match read_text_utf8_py(&path) {
        Ok(r) => r,
        Err(e) => {
            // UnicodeDecodeError only; OSError from read_text after
            // is_file check would propagate unwrapped in Python too
            // (only UnicodeDecodeError/JSONDecodeError are caught).
            if e.0.contains("codec can't decode") {
                return Err(GtError::new(format!("sidecar tidak valid: {}", e.0)));
            }
            return Err(e);
        }
    };
    let data =
        py_json_loads(&raw).map_err(|e| GtError::new(format!("sidecar tidak valid: {}", e.0)))?;
    let obj = match &data {
        Value::Object(map) => map.clone(),
        _ => return Err(GtError::new("sidecar harus objek JSON")),
    };
    let schema_ok = match obj.get("schema") {
        Some(Value::Number(n)) => n.as_f64() == Some(SCHEMA as f64),
        Some(Value::Bool(true)) => true, // True == 1 in Python
        _ => false,
    };
    if !schema_ok {
        let schema = obj.get("schema").cloned().unwrap_or(Value::Null);
        return Err(GtError::new(format!(
            "schema sidecar tidak didukung: {}",
            py_str_value(&schema)
        )));
    }
    if let Some(uid_scheme) = obj.get("uid_scheme") {
        if uid_scheme != &Value::String("path".to_string()) {
            return Err(GtError::new(format!(
                "uid_scheme sidecar tidak didukung: {}",
                py_str_value(uid_scheme)
            )));
        }
    }
    for key in ["adapter", "source_root"] {
        match obj.get(key) {
            Some(Value::String(s)) if !s.is_empty() => {}
            _ => return Err(GtError::new(format!("sidecar: '{key}' harus string"))),
        }
    }
    let files = match obj.get("files") {
        Some(Value::Array(files)) if !files.is_empty() => files.clone(),
        _ => return Err(GtError::new("sidecar: 'files' harus list tidak kosong")),
    };
    let mut exports: HashSet<String> = HashSet::new();
    for item in &files {
        let item_obj = match item {
            Value::Object(map) if !bad_rel_value(map.get("path")) => map,
            _ => {
                return Err(GtError::new(format!(
                    "sidecar: path tidak aman: {}",
                    py_repr_value(item)
                )));
            }
        };
        let sha_ok = match item_obj.get("sha256") {
            Some(Value::String(s)) => s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()),
            _ => false,
        };
        if !sha_ok {
            let item_path = item_obj.get("path").map(py_str_value).unwrap_or_default();
            return Err(GtError::new(format!(
                "sidecar: sha256 harus hex 64 karakter: {item_path}"
            )));
        }
        let export_value = item_obj.get("export_path").or_else(|| item_obj.get("path"));
        let export = export_relative_value(export_value)?;
        let key = path_identity(&export);
        if exports.contains(&key)
            || exports
                .iter()
                .any(|k| key.starts_with(&format!("{k}/")) || k.starts_with(&format!("{key}/")))
        {
            return Err(GtError::new(format!(
                "sidecar: export_path alias atau duplikat: {export}"
            )));
        }
        exports.insert(key);
    }
    for key in ["original_source_root", "import_workspace"] {
        if let Some(v) = obj.get(key) {
            if !value_is_absolute_path(v) {
                return Err(GtError::new(format!("sidecar: {key} harus path absolut")));
            }
        }
    }
    let protected_ok = match obj.get("protected_source_files") {
        None => true,
        Some(Value::Array(items)) => items.iter().all(value_is_absolute_path),
        _ => false,
    };
    if !protected_ok {
        return Err(GtError::new(
            "sidecar: protected_source_files harus list path absolut",
        ));
    }
    require_import_ready(po_path)?;
    Ok(data)
}

pub fn validate_po(po_path: &Path, strict_identical: bool) -> GtResult<Vec<Violation>> {
    let po = polib::pofile(po_path)?;
    let locale = po
        .metadata
        .get("Language")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "id".to_string());
    let mut violations: Vec<Violation> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for entry in &po.entries {
        if entry.obsolete {
            continue;
        }
        let uid = entry.msgctxt.clone().unwrap_or_default();
        if uid.is_empty() {
            violations.push(Violation::new(
                &entry.msgid.chars().take(40).collect::<String>(),
                "missing_uid",
                "msgctxt kosong",
            ));
            continue;
        }
        if seen.contains(&uid) {
            violations.push(Violation::new(
                &uid,
                "duplicate_uid",
                "msgctxt muncul lebih dari sekali",
            ));
        }
        seen.insert(uid.clone());
        if entry.msgid.is_empty() {
            continue;
        }
        if entry.flags.iter().any(|f| f == "no-translate") {
            continue;
        }
        for violation in validate_unit(&uid, &entry.msgid, &entry.msgstr, &locale, strict_identical)
        {
            if violation.code == "empty_target" {
                violations.push(Violation::new(&uid, "empty_target", "msgstr kosong"));
            } else {
                violations.push(violation);
            }
        }
    }
    Ok(violations)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_semantics() {
        assert_eq!(py_path_str(&sidecar_path(Path::new("a.po"))), "a.meta.json");
        assert_eq!(
            py_path_str(&sidecar_path(Path::new("a.tar.gz"))),
            "a.tar.meta.json"
        );
        assert_eq!(
            py_path_str(&sidecar_path(Path::new(".po"))),
            ".po.meta.json"
        );
        assert_eq!(py_path_str(&sidecar_path(Path::new("a"))), "a.meta.json");
        assert_eq!(
            py_path_str(&sidecar_path(Path::new("dir/a.po"))),
            "dir/a.meta.json"
        );
        assert_eq!(plural_forms("pt-BR"), "nplurals=2; plural=(n > 1);");
        assert_eq!(plural_forms("pt_BR"), "nplurals=2; plural=(n > 1);");
        assert_eq!(plural_forms("xx"), "nplurals=2; plural=(n != 1);");
    }

    #[test]
    fn plural_forms_extra_locales() {
        assert_eq!(PLURAL_FORMS[1].0, "en");
        assert_eq!(plural_forms("jv"), "nplurals=1; plural=0;");
        assert_eq!(plural_forms("su"), "nplurals=1; plural=0;");
        assert_eq!(
            plural_forms("fil"),
            "nplurals=2; plural=(n != 1 && n != 2 && n != 3);"
        );
        assert_eq!(plural_forms("tl"), "nplurals=2; plural=(n != 1 && n != 2 && n != 3);");
        assert_eq!(plural_forms("hi"), "nplurals=2; plural=(n != 1);");
        assert_eq!(plural_forms("fil-PH"), "nplurals=2; plural=(n != 1 && n != 2 && n != 3);");
        assert_eq!(plural_forms("xx"), "nplurals=2; plural=(n != 1);");
    }

    #[cfg(windows)]
    #[test]
    fn windows_prefix_path_str() {
        // Regression: "/D:/..." is ERROR_BAD_PATHNAME (os error 161).
        assert_eq!(
            py_path_str(Path::new(r"D:\Mod Area\po_native\view.json")),
            "D:/Mod Area/po_native/view.json"
        );
        assert_eq!(
            py_path_str(Path::new(r"\\server\share\a.po")),
            "//server/share/a.po"
        );
        // Verbatim prefix from canonicalize(): "//?/D:/..." and
        // "//?/UNC/..." are ERROR_BAD_PATHNAME (os error 161).
        assert_eq!(
            py_path_str(Path::new(r"\\?\D:\Mod Area\po_native\view.json")),
            "D:/Mod Area/po_native/view.json"
        );
        assert_eq!(
            py_path_str(Path::new(r"\\?\UNC\server\share\a.po")),
            "//server/share/a.po"
        );
    }

    #[test]
    fn export_relative_and_identity() {
        assert_eq!(export_relative("a\\b.txt").unwrap(), "a/b.txt");
        assert!(export_relative("../x").is_err());
        assert!(export_relative("C:\\x").is_err());
        assert!(export_relative("CON.txt").is_err());
        assert!(bad_rel_str("1:x"));
        assert_eq!(path_identity("Cafe\u{301}/X.TXT"), "café/x.txt");
        assert_eq!(path_identity("STRASSE"), path_identity("straße"));
        assert_eq!(path_identity("A\\B"), "a/b");
    }

    #[test]
    fn write_and_read_po() {
        let dir = std::env::temp_dir().join(format!("gt-po-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let po_path = dir.join("project.po");
        let mut unit = Unit::new("u1", "hello");
        unit.target = "halo".into();
        write_po(&[unit], &po_path, "id").unwrap();
        let map = read_translations(&po_path, false).unwrap();
        assert_eq!(map["u1"], "halo");
        assert!(validate_po(&po_path, false).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
