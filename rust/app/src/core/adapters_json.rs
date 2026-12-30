//! Port of gt/adapters/json_generic.py, including Python json.loads /
//! json.dump(indent=2, ensure_ascii=False) semantics and strip_loose.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use indexmap::IndexMap;

use super::adapters_base::*;
use super::pycompat::{py_float, py_strip};
use super::types::{GtError, GtResult, StrMap, Unit};

pub const ADAPTER_ID: &str = "json";
const UID_FIELDS: [&str; 7] = ["uid", "key", "id", "name", "code", "handle", "string_id"];
const SRC_FIELDS: [&str; 8] = [
    "source", "text", "original", "en", "english", "src", "string", "msg",
];
const IDENTITY_FIELDS: [&str; 17] = [
    "id",
    "uniqueid",
    "entrydll",
    "version",
    "minimumapiversion",
    "guid",
    "uuid",
    "class",
    "assembly",
    "path",
    "file",
    "filename",
    "url",
    "uri",
    "hash",
    "sha256",
    "md5",
];
const SKIP_NAMES: [&str; 1] = ["view.json"];
const SKIP_SUFFIXES: [&str; 2] = [".meta.json", ".translated.json"];

/// Python json value: arbitrary-precision int kept as decimal text,
/// float as f64 (NaN/Infinity included), dict insertion-ordered.
#[derive(Debug, Clone)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Int(String),
    Float(f64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(IndexMap<String, JsonValue>),
}

impl JsonValue {
    fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::Str(s) => Some(s),
            _ => None,
        }
    }
    /// Python == (1 == 1.0 == True, NaN != NaN, dict order ignored).
    pub fn py_eq(&self, other: &JsonValue) -> bool {
        use JsonValue::*;
        match (self, other) {
            (Null, Null) => true,
            (Bool(a), Bool(b)) => a == b,
            (Str(a), Str(b)) => a == b,
            (Array(a), Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.py_eq(y)),
            (Object(a), Object(b)) => {
                a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| v.py_eq(w)))
            }
            // CPython json NaN is a singleton, so dict/list equality
            // (identity shortcut) makes NaN == NaN here.
            (Float(a), Float(b)) if a.is_nan() && b.is_nan() => true,
            _ => match (self.as_f64(), other.as_f64()) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            },
        }
    }
    fn as_f64(&self) -> Option<f64> {
        match self {
            JsonValue::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            JsonValue::Int(s) => s.parse().ok(),
            JsonValue::Float(f) => Some(*f),
            _ => None,
        }
    }
    /// Python str(value).
    pub fn py_str(&self) -> String {
        match self {
            JsonValue::Null => "None".into(),
            JsonValue::Bool(b) => if *b { "True" } else { "False" }.into(),
            JsonValue::Int(s) => s.clone(),
            JsonValue::Float(f) => py_float(*f),
            JsonValue::Str(s) => s.clone(),
            JsonValue::Array(_) | JsonValue::Object(_) => self.py_repr(),
        }
    }
    fn py_repr(&self) -> String {
        match self {
            JsonValue::Str(s) => {
                // Python repr(str): single quotes unless only doubles inside.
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
                        c => out.push(c),
                    }
                }
                out.push(quote);
                out
            }
            JsonValue::Array(items) => format!(
                "[{}]",
                items
                    .iter()
                    .map(|v| v.py_repr())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            JsonValue::Object(map) => format!(
                "{{{}}}",
                map.iter()
                    .map(|(k, v)| format!(
                        "{}: {}",
                        JsonValue::Str(k.clone()).py_repr(),
                        v.py_repr()
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            other => other.py_str(),
        }
    }
}

// ---------- json.loads ----------

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn err(&self, msg: &str, pos: usize) -> GtError {
        let lineno = self.chars[..pos.min(self.chars.len())]
            .iter()
            .filter(|c| **c == '\n')
            .count()
            + 1;
        let colno = pos
            - self.chars[..pos.min(self.chars.len())]
                .iter()
                .rposition(|c| *c == '\n')
                .map(|i| i + 1)
                .unwrap_or(0)
            + 1;
        GtError::new(format!("{msg}: line {lineno} column {colno} (char {pos})"))
    }
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.pos += 1;
        }
    }
    fn starts_with(&self, s: &str) -> bool {
        s.chars()
            .enumerate()
            .all(|(i, c)| self.chars.get(self.pos + i) == Some(&c))
    }

    fn value(&mut self, depth: usize) -> GtResult<JsonValue> {
        if depth > 990 {
            return Err(GtError::new(
                "maximum recursion depth exceeded while decoding a JSON object from a unicode string",
            ));
        }
        self.skip_ws();
        let start = self.pos;
        match self.peek() {
            Some('{') => self.object(depth),
            Some('[') => self.array(depth),
            Some('"') => Ok(JsonValue::Str(self.string()?)),
            Some('t') if self.starts_with("true") => {
                self.pos += 4;
                Ok(JsonValue::Bool(true))
            }
            Some('f') if self.starts_with("false") => {
                self.pos += 5;
                Ok(JsonValue::Bool(false))
            }
            Some('n') if self.starts_with("null") => {
                self.pos += 4;
                Ok(JsonValue::Null)
            }
            Some('N') if self.starts_with("NaN") => {
                self.pos += 3;
                Ok(JsonValue::Float(f64::NAN))
            }
            Some('I') if self.starts_with("Infinity") => {
                self.pos += 8;
                Ok(JsonValue::Float(f64::INFINITY))
            }
            Some('-')
                if self.chars.get(self.pos + 1) == Some(&'I')
                    && self.chars[self.pos + 1..]
                        .starts_with(&['I', 'n', 'f', 'i', 'n', 'i', 't', 'y']) =>
            {
                self.pos += 9;
                Ok(JsonValue::Float(f64::NEG_INFINITY))
            }
            Some('-' | '0'..='9') => self.number(start),
            _ => Err(self.err("Expecting value", start)),
        }
    }

    fn number(&mut self, start: usize) -> GtResult<JsonValue> {
        let mut i = self.pos;
        if self.chars.get(i) == Some(&'-') {
            i += 1;
        }
        match self.chars.get(i) {
            Some('0') => i += 1,
            Some('1'..='9') => {
                while matches!(self.chars.get(i), Some('0'..='9')) {
                    i += 1;
                }
            }
            _ => return Err(self.err("Expecting value", start)),
        }
        let mut is_float = false;
        if self.chars.get(i) == Some(&'.') && matches!(self.chars.get(i + 1), Some('0'..='9')) {
            is_float = true;
            i += 2;
            while matches!(self.chars.get(i), Some('0'..='9')) {
                i += 1;
            }
        }
        if matches!(self.chars.get(i), Some('e' | 'E')) {
            let mut j = i + 1;
            if matches!(self.chars.get(j), Some('+' | '-')) {
                j += 1;
            }
            if matches!(self.chars.get(j), Some('0'..='9')) {
                is_float = true;
                i = j;
                while matches!(self.chars.get(i), Some('0'..='9')) {
                    i += 1;
                }
            }
        }
        let text: String = self.chars[self.pos..i].iter().collect();
        self.pos = i;
        if is_float {
            Ok(JsonValue::Float(text.parse().unwrap_or(f64::NAN)))
        } else if text == "-0" {
            Ok(JsonValue::Int("0".into()))
        } else {
            Ok(JsonValue::Int(text))
        }
    }

    fn string(&mut self) -> GtResult<String> {
        let start = self.pos;
        self.pos += 1; // opening quote
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(self.err("Unterminated string starting at", start));
            };
            match c {
                '"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                '\\' => {
                    let esc_pos = self.pos;
                    self.pos += 1;
                    let Some(e) = self.peek() else {
                        return Err(self.err("Unterminated string starting at", start));
                    };
                    self.pos += 1;
                    match e {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let cp = self.hex4(esc_pos + 1)?;
                            if (0xd800..0xdc00).contains(&cp) {
                                // Try a following \uDC00-\uDFFF pair.
                                let save = self.pos;
                                if self.peek() == Some('\\')
                                    && self.chars.get(self.pos + 1) == Some(&'u')
                                {
                                    self.pos += 2;
                                    if let Ok(lo) = self.hex4(save + 1) {
                                        if (0xdc00..0xe000).contains(&lo) {
                                            let c = 0x10000 + ((cp - 0xd800) << 10) + (lo - 0xdc00);
                                            out.push(char::from_u32(c).unwrap());
                                            continue;
                                        }
                                    }
                                    self.pos = save;
                                }
                                // Lone surrogate: Python keeps it; Rust
                                // String cannot (see report gap).
                                out.push('\u{fffd}');
                            } else if (0xdc00..0xe000).contains(&cp) {
                                out.push('\u{fffd}');
                            } else {
                                out.push(char::from_u32(cp).unwrap());
                            }
                        }
                        _ => return Err(self.err("Invalid \\escape", esc_pos)),
                    }
                }
                c if (c as u32) < 0x20 => {
                    return Err(self.err("Invalid control character at", self.pos));
                }
                c => {
                    out.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    fn hex4(&mut self, u_pos: usize) -> GtResult<u32> {
        let mut value = 0u32;
        for i in 0..4 {
            match self.chars.get(self.pos + i) {
                Some(c) if c.is_ascii_hexdigit() => {
                    value = value * 16 + c.to_digit(16).unwrap();
                }
                _ => return Err(self.err("Invalid \\uXXXX escape", u_pos)),
            }
        }
        self.pos += 4;
        Ok(value)
    }

    fn object(&mut self, depth: usize) -> GtResult<JsonValue> {
        self.pos += 1; // {
        let mut map: IndexMap<String, JsonValue> = IndexMap::new();
        self.skip_ws();
        if self.peek() == Some('}') {
            self.pos += 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some('"') {
                return Err(self.err(
                    "Expecting property name enclosed in double quotes",
                    self.pos,
                ));
            }
            let key = self.string()?;
            self.skip_ws();
            if self.peek() != Some(':') {
                return Err(self.err("Expecting ':' delimiter", self.pos));
            }
            self.pos += 1;
            let value = self.value(depth + 1)?;
            map.insert(key, value);
            self.skip_ws();
            match self.peek() {
                Some(',') => self.pos += 1,
                Some('}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(map));
                }
                _ => return Err(self.err("Expecting ',' delimiter", self.pos)),
            }
        }
    }

    fn array(&mut self, depth: usize) -> GtResult<JsonValue> {
        self.pos += 1; // [
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let value = self.value(depth + 1)?;
            items.push(value);
            self.skip_ws();
            match self.peek() {
                Some(',') => self.pos += 1,
                Some(']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(self.err("Expecting ',' delimiter", self.pos)),
            }
        }
    }
}

pub fn parse_json(text: &str) -> GtResult<JsonValue> {
    let mut parser = Parser {
        chars: text.chars().collect(),
        pos: 0,
    };
    let value = parser.value(0)?;
    parser.skip_ws();
    if parser.pos != parser.chars.len() {
        return Err(parser.err("Extra data", parser.pos));
    }
    Ok(value)
}

/// json.dump(data, indent=2, ensure_ascii=False) without trailing newline.
pub fn dump_json(value: &JsonValue) -> String {
    fn escape(s: &str, out: &mut String) {
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{8}' => out.push_str("\\b"),
                '\u{c}' => out.push_str("\\f"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
    }
    fn write(value: &JsonValue, level: usize, out: &mut String) {
        match value {
            JsonValue::Null => out.push_str("null"),
            JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JsonValue::Int(s) => out.push_str(s),
            JsonValue::Float(f) => out.push_str(&py_float(*f)),
            JsonValue::Str(s) => escape(s, out),
            JsonValue::Array(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push('\n');
                    out.push_str(&"  ".repeat(level + 1));
                    write(item, level + 1, out);
                }
                out.push('\n');
                out.push_str(&"  ".repeat(level));
                out.push(']');
            }
            JsonValue::Object(map) => {
                if map.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push('{');
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push('\n');
                    out.push_str(&"  ".repeat(level + 1));
                    escape(k, out);
                    out.push_str(": ");
                    write(v, level + 1, out);
                }
                out.push('\n');
                out.push_str(&"  ".repeat(level));
                out.push('}');
            }
        }
    }
    let mut out = String::new();
    write(value, 0, &mut out);
    out
}

// ---------- strip_loose ----------

/// _outside_strings: apply fn to gaps, keep string tokens, drop comments.
/// Token = string | // line comment | /* block comment */ (inferred from
/// behavior; verified differentially against the Python original).
fn outside_strings(text: &str, f: impl Fn(&str) -> String) -> String {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut out = String::new();
    let mut gap_start = 0;
    let mut i = 0;
    let slice = |a: usize, b: usize| -> String { chars[a..b].iter().collect() };
    while i < n {
        let token: Option<(usize, bool)> = if chars[i] == '"' {
            // "(?:\\.|[^"\\])*"
            let mut j = i + 1;
            let mut closed = None;
            while j < n {
                match chars[j] {
                    '\\' => j += 2,
                    '"' => {
                        closed = Some(j + 1);
                        break;
                    }
                    _ => j += 1,
                }
            }
            closed.map(|end| (end, true))
        } else if chars[i] == '/' && chars.get(i + 1) == Some(&'/') {
            let mut j = i + 2;
            while j < n && chars[j] != '\n' {
                j += 1;
            }
            Some((j, false))
        } else if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
            let mut j = i + 2;
            let mut closed = None;
            while j + 1 < n {
                if chars[j] == '*' && chars[j + 1] == '/' {
                    closed = Some(j + 2);
                    break;
                }
                j += 1;
            }
            closed.map(|end| (end, false))
        } else {
            None
        };
        match token {
            Some((end, is_string)) => {
                out.push_str(&f(&slice(gap_start, i)));
                if is_string {
                    out.push_str(&slice(i, end));
                }
                i = end;
                gap_start = end;
            }
            None => i += 1,
        }
    }
    out.push_str(&f(&slice(gap_start, n)));
    out
}

pub fn strip_loose(text: &str) -> String {
    // Buang komentar dulu supaya '{' dan key-nya jadi satu potongan.
    let no_comments = outside_strings(text, |gap| gap.to_string());
    let bare_key = regex::Regex::new(r"([{,]\s*)([A-Za-z_$][\w.$-]*)(\s*:)").unwrap();
    let quoted = outside_strings(&no_comments, |gap| {
        bare_key.replace_all(gap, "${1}\"${2}\"${3}").into_owned()
    });
    let trailing = regex::Regex::new(r",(\s*[}\]])").unwrap();
    trailing.replace_all(&quoted, "${1}").into_owned()
}

// ---------- walk / flatten ----------

fn technical_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(concat!(
            r"\A(?:v?\d+\.\d+\.\d+(?:[-+][A-Za-z0-9.-]+)?",
            r"|[A-Za-z][A-Za-z0-9+.-]*:[^\s]+",
            r"|[0-9a-fA-F]{8}-(?:[0-9a-fA-F]{4}-){3}[0-9a-fA-F]{12}",
            r"|(?:0x)?[0-9a-fA-F]{32,}",
            r"|[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+",
            r"|[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)+",
            r"|[^\s]+\.(?i:dll|exe|png|jpe?g|gif|webp|json|xnb|xml|csv|po|txt|wav|ogg|mp3)",
            r"|[^\s<>]*[\\/][^\s<>]+)\z"
        ))
        .unwrap()
    })
}

fn is_str(value: Option<&JsonValue>, technical: bool) -> bool {
    match value.and_then(|v| v.as_str()) {
        Some(s) => {
            let stripped = py_strip(s);
            !stripped.is_empty() && (technical || !technical_re().is_match(stripped))
        }
        None => false,
    }
}

fn first_field<'a>(obj: &'a IndexMap<String, JsonValue>, cands: &[&str]) -> Option<&'a str> {
    let mut lowered: IndexMap<String, &str> = IndexMap::new();
    for k in obj.keys() {
        lowered.insert(py_lower(k), k.as_str());
    }
    for cand in cands {
        if let Some(k) = lowered.get(*cand) {
            return Some(k);
        }
    }
    None
}

#[derive(Debug, Clone)]
pub(crate) enum Key {
    Obj(String),
    Arr(usize),
}

/// (uid, source, container path, key) like Python _walk.
pub(crate) type WalkItem = (String, String, Vec<Key>, Key);

fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_string()
    } else {
        format!("{prefix}.{key}")
    }
}

pub(crate) fn walk(
    obj: &JsonValue,
    prefix: &str,
    path: &[Key],
    technical: bool,
    out: &mut Vec<WalkItem>,
) {
    match obj {
        JsonValue::Object(map) => {
            if !map.is_empty() && map.values().all(|v| v.as_str().is_some()) {
                for (k, v) in map {
                    if (technical || !IDENTITY_FIELDS.contains(&py_casefold(k).as_str()))
                        && is_str(Some(v), technical)
                    {
                        out.push((
                            join(prefix, k),
                            v.as_str().unwrap().to_string(),
                            path.to_vec(),
                            Key::Obj(k.clone()),
                        ));
                    }
                }
                return;
            }
            if !map.is_empty()
                && map.values().all(|v| match v {
                    JsonValue::Object(inner) => first_field(inner, &SRC_FIELDS).is_some(),
                    _ => false,
                })
            {
                for (k, v) in map {
                    let JsonValue::Object(inner) = v else {
                        unreachable!()
                    };
                    let sf = first_field(inner, &SRC_FIELDS).unwrap();
                    if is_str(inner.get(sf), technical) {
                        let mut p = path.to_vec();
                        p.push(Key::Obj(k.clone()));
                        out.push((
                            join(prefix, k),
                            inner[sf].as_str().unwrap().to_string(),
                            p,
                            Key::Obj(sf.to_string()),
                        ));
                    }
                }
                return;
            }
            for (k, v) in map {
                let mut p = path.to_vec();
                p.push(Key::Obj(k.clone()));
                walk(v, &join(prefix, k), &p, technical, out);
            }
        }
        JsonValue::Array(items) => {
            if !items.is_empty()
                && items.iter().all(|v| match v {
                    JsonValue::Object(inner) => first_field(inner, &SRC_FIELDS).is_some(),
                    _ => false,
                })
            {
                for (i, item) in items.iter().enumerate() {
                    let JsonValue::Object(inner) = item else {
                        unreachable!()
                    };
                    let sf = first_field(inner, &SRC_FIELDS).unwrap();
                    let uf = first_field(inner, &UID_FIELDS);
                    let raw_uid = uf.and_then(|f| inner.get(f));
                    let uid = match raw_uid {
                        Some(v) if !matches!(v, JsonValue::Null) && v.as_str() != Some("") => {
                            v.py_str()
                        }
                        _ => i.to_string(),
                    };
                    if is_str(inner.get(sf), technical) {
                        let mut p = path.to_vec();
                        p.push(Key::Arr(i));
                        out.push((
                            join(prefix, &uid),
                            inner[sf].as_str().unwrap().to_string(),
                            p,
                            Key::Obj(sf.to_string()),
                        ));
                    }
                }
                return;
            }
            if !items.is_empty() && items.iter().all(|v| v.as_str().is_some()) {
                for (i, s) in items.iter().enumerate() {
                    if is_str(Some(s), technical) {
                        out.push((
                            join(prefix, &i.to_string()),
                            s.as_str().unwrap().to_string(),
                            path.to_vec(),
                            Key::Arr(i),
                        ));
                    }
                }
                return;
            }
            for (i, v) in items.iter().enumerate() {
                let mut p = path.to_vec();
                p.push(Key::Arr(i));
                walk(v, &join(prefix, &i.to_string()), &p, technical, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn flatten(obj: &JsonValue) -> Vec<(String, String)> {
    // Inventaris sniff tetap menghitung seluruh string; hanya extract/apply menyaring field.
    let mut items = Vec::new();
    walk(obj, "", &[], true, &mut items);
    items
        .into_iter()
        .map(|(uid, src, _, _)| (uid, src))
        .collect()
}

// ---------- adapter ----------

pub fn scan(root: &Path) -> GtResult<Vec<PathBuf>> {
    let root = py_path(root);
    let found: Vec<PathBuf> = rglob_suffixes(&root, &[".json"])
        .into_iter()
        .filter(|p| !in_skip_dir(&root, p))
        .filter(|p| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            !SKIP_NAMES.contains(&name.as_str()) && !SKIP_SUFFIXES.iter().any(|s| name.ends_with(s))
        })
        .collect();
    Ok(sorted_set(found))
}

pub(crate) fn load(path: &Path) -> GtResult<JsonValue> {
    let path = py_path(path);
    let raw = read_file(&path)?;
    if raw.len() >= 2 && (raw[..2] == [0xff, 0xfe] || raw[..2] == [0xfe, 0xff]) {
        return Err(GtError::new(format!(
            "{}: UTF-16 tidak didukung; konversi file ke UTF-8",
            path.display()
        )));
    }
    let text = decode_utf8_sig(&raw)?;
    match parse_json(&text) {
        Ok(v) => Ok(v),
        Err(_) => parse_json(&strip_loose(&text)),
    }
}

pub fn extract(path: &Path) -> GtResult<Vec<Unit>> {
    let path = py_path(path);
    let data = load(&path)?;
    let mut items = Vec::new();
    walk(&data, "", &[], false, &mut items);
    let mut units = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (uid, source, _, _) in items {
        if seen.contains(&uid) {
            return Err(GtError::new(format!(
                "{}: uid duplikat: {uid}",
                path.display()
            )));
        }
        seen.push(uid.clone());
        let mut unit = Unit::new(uid, source);
        unit.kind = "json".into();
        units.push(unit);
    }
    Ok(units)
}

fn set_at(data: &mut JsonValue, path: &[Key], key: &Key, text: &str) {
    let mut cur = data;
    for step in path {
        cur = match (cur, step) {
            (JsonValue::Object(map), Key::Obj(k)) => map.get_mut(k).unwrap(),
            (JsonValue::Array(items), Key::Arr(i)) => &mut items[*i],
            _ => unreachable!(),
        };
    }
    match (cur, key) {
        (JsonValue::Object(map), Key::Obj(k)) => {
            map.insert(k.clone(), JsonValue::Str(text.to_string()));
        }
        (JsonValue::Array(items), Key::Arr(i)) => {
            items[*i] = JsonValue::Str(text.to_string());
        }
        _ => unreachable!(),
    }
}

pub fn apply(source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
    let source = py_path(source);
    let mut data = load(&source)?;
    let mut items = Vec::new();
    walk(&data, "", &[], false, &mut items);
    let mut touched = 0usize;
    for (uid, _, container, key) in items {
        let Some(text) = translations.get(&uid) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        if let Some(bad) = control_bad(text) {
            return Err(GtError::new(format!(
                "{}: uid {uid}: karakter kontrol U+{:04X} ditolak",
                source.display(),
                bad as u32
            )));
        }
        set_at(&mut data, &container, &key, text);
        touched += 1;
    }
    let text = dump_json(&data) + "\n";
    let out = py_path(out);
    atomic_replace(
        &out,
        false,
        |tmp| write_bytes_fsync(tmp, text.as_bytes()),
        |tmp| {
            if !load(tmp)?.py_eq(&data) {
                return Err(GtError::new(format!(
                    "{}: verifikasi gagal untuk data JSON",
                    out.display()
                )));
            }
            Ok(())
        },
    )?;
    Ok(touched)
}

pub struct JsonAdapter;
impl Adapter for JsonAdapter {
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

    #[test]
    fn strip_loose_cases() {
        for (input, expected) in [
            (
                "{\n// label\n\"greeting\": \"Hello\" // end\n}",
                "{\n\n\"greeting\": \"Hello\" \n}",
            ),
            ("{\"greeting\": \"Hello\",}", "{\"greeting\": \"Hello\"}"),
            ("{ greeting: \"Hello\" }", "{ \"greeting\": \"Hello\" }"),
            // trailing-comma regex runs inside strings too (Python bug kept)
            ("{\"a\": \"x,}\"}", "{\"a\": \"x}\"}"),
        ] {
            assert_eq!(strip_loose(input), expected, "{input}");
        }
    }

    #[test]
    fn parse_and_dump() {
        let v = parse_json("{\"a\": [1, 1.0, NaN, 123456789012345678901234567890]}").unwrap();
        assert_eq!(
            dump_json(&v),
            "{\n  \"a\": [\n    1,\n    1.0,\n    NaN,\n    123456789012345678901234567890\n  ]\n}"
        );
        assert_eq!(
            parse_json("{\"a\": }").unwrap_err().0,
            "Expecting value: line 1 column 7 (char 6)"
        );
        assert_eq!(
            parse_json("[1,]").unwrap_err().0,
            "Expecting value: line 1 column 4 (char 3)"
        );
    }
}
