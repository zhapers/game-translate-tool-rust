//! Providers: Provider trait, FakeProvider, OpenAiCompatProvider (OpenAI,
//! OpenRouter, Groq, local Ollama/9Router via OpenAI-compatible /v1), and
//! make_provider. HTTP via ureq + rustls (https), API key from env only.
//!
//! Wave-0 review items in pure Rust: lone-surrogate text cannot exist in
//! a Rust String, and `strict` is a typed bool.

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::pycompat::{JsonOpts, json_dumps, py_strip};
use super::types::{GtError, GtResult};

/// gt.providers.base.ProviderError (RuntimeError subclass in Python).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError(pub String);

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ProviderError {}
impl From<ProviderError> for GtError {
    fn from(e: ProviderError) -> Self {
        GtError::new(e.0)
    }
}

/// gt.providers.base.Provider protocol, synchronous.
pub trait Provider: Send + Sync {
    fn name(&self) -> &str;
    /// Python `getattr(provider, "max_source_chars", 0)`.
    fn max_source_chars(&self) -> usize {
        0
    }
    fn translate(
        &self,
        text: &str,
        source_lang: &str,
        target_lang: &str,
        strict: bool,
    ) -> Result<String, ProviderError>;
    fn aclose(&self) {}
    fn set_max_rpm(&self, _rpm: u32) {}
    fn learned_rpm(&self) -> Option<u32> {
        None
    }
    fn set_extra_instruction(&self, _text: &str) {}
    fn extra_instruction(&self) -> String {
        String::new()
    }
}

/// gt.providers.fake.FakeProvider.
#[derive(Debug, Default, Clone, Copy)]
pub struct FakeProvider;

impl Provider for FakeProvider {
    fn name(&self) -> &str {
        "fake"
    }
    fn translate(
        &self,
        text: &str,
        _source_lang: &str,
        _target_lang: &str,
        _strict: bool,
    ) -> Result<String, ProviderError> {
        Ok(format!("[ID] {text}"))
    }
}

fn language_name(code: &str) -> &str {
    let lower = code.replace('_', "-").to_ascii_lowercase();
    match lower.as_str() {
        "pt-br" => return "Portuguese (Brazil)",
        "pt-pt" => return "Portuguese (Portugal)",
        "zh-hans" | "zh-cn" | "zh-sg" => return "Chinese (Simplified)",
        "zh-hant" | "zh-tw" | "zh-hk" => return "Chinese (Traditional)",
        "es-419" => return "Spanish (Latin America)",
        "en-us" => return "English (US)",
        "en-gb" => return "English (UK)",
        "en-au" => return "English (Australia)",
        "fr-ca" => return "French (Canada)",
        "sr-latn" => return "Serbian (Latin)",
        "sr-cyrl" => return "Serbian (Cyrillic)",
        _ => {}
    }
    match lower.split('-').next().unwrap_or("") {
        "en" => "English",
        "id" => "Indonesian",
        "jv" => "Javanese",
        "su" => "Sundanese",
        "ms" => "Malay",
        "fil" => "Filipino",
        "tl" => "Tagalog",
        "vi" => "Vietnamese",
        "th" => "Thai",
        "zh" => "Chinese",
        "ja" => "Japanese",
        "ko" => "Korean",
        "ar" => "Arabic",
        "hi" => "Hindi",
        "bn" => "Bengali",
        "ur" => "Urdu",
        "fa" => "Persian",
        "he" => "Hebrew",
        "tr" => "Turkish",
        "ru" => "Russian",
        "uk" => "Ukrainian",
        "pl" => "Polish",
        "cs" => "Czech",
        "sk" => "Slovak",
        "hu" => "Hungarian",
        "ro" => "Romanian",
        "bg" => "Bulgarian",
        "sr" => "Serbian",
        "hr" => "Croatian",
        "el" => "Greek",
        "de" => "German",
        "fr" => "French",
        "es" => "Spanish",
        "pt" => "Portuguese",
        "it" => "Italian",
        "nl" => "Dutch",
        "sv" => "Swedish",
        "no" | "nb" => "Norwegian",
        "da" => "Danish",
        "fi" => "Finnish",
        "ca" => "Catalan",
        "gl" => "Galician",
        "eu" => "Basque",
        "ta" => "Tamil",
        "te" => "Telugu",
        "ml" => "Malayalam",
        "kn" => "Kannada",
        "mr" => "Marathi",
        "gu" => "Gujarati",
        "pa" => "Punjabi",
        "ne" => "Nepali",
        "si" => "Sinhala",
        "km" => "Khmer",
        "lo" => "Lao",
        "my" => "Burmese",
        "mn" => "Mongolian",
        "kk" => "Kazakh",
        "uz" => "Uzbek",
        "sw" => "Swahili",
        "ha" => "Hausa",
        "yo" => "Yoruba",
        "ig" => "Igbo",
        "am" => "Amharic",
        "af" => "Afrikaans",
        "zu" => "Zulu",
        "xh" => "Xhosa",
        "et" => "Estonian",
        "lv" => "Latvian",
        "lt" => "Lithuanian",
        "sl" => "Slovenian",
        "sq" => "Albanian",
        "mk" => "Macedonian",
        "bs" => "Bosnian",
        "ka" => "Georgian",
        "hy" => "Armenian",
        "az" => "Azerbaijani",
        "ky" => "Kyrgyz",
        "tg" => "Tajik",
        "tk" => "Turkmen",
        _ => code,
    }
}

/// Port of `build_prompt` (gt/providers/ollama.py), logic/text identical
/// to the wave-0 port in rust/providers-rs/src/port.rs.
pub fn build_prompt(text: &str, source_lang: &str, target_lang: &str, strict: bool) -> String {
    let source_name = language_name(source_lang);
    let target_name = language_name(target_lang);

    let mut prompt = String::new();
    prompt.push_str("You are a professional ");
    prompt.push_str(source_name);
    prompt.push_str(" (");
    prompt.push_str(source_lang);
    prompt.push_str(") to ");
    prompt.push_str(target_name);
    prompt.push_str(" (");
    prompt.push_str(target_lang);
    prompt.push_str(
        ") translator. Your goal is to accurately convey the meaning and nuances of the original ",
    );
    prompt.push_str(source_name);
    prompt.push_str(" text while adhering to ");
    prompt.push_str(target_name);
    prompt.push_str(" grammar, vocabulary, and cultural sensitivities.\n");
    prompt.push_str("Produce only the ");
    prompt.push_str(target_name);
    prompt.push_str(" translation, without any additional explanations or commentary.");
    if strict {
        prompt.push_str(
            " IMPORTANT: Keep every placeholder and tag exactly as written, including \
             {0}, %s, %1$s, <b>...</b>, and [1]. Do not translate, remove, or reformat \
             them.",
        );
    }
    prompt.push_str(" Please translate the following ");
    prompt.push_str(source_name);
    prompt.push_str(" text into ");
    prompt.push_str(target_name);
    prompt.push_str(":\n\n\n");
    prompt + text
}

/// `build_prompt` plus optional extra user instruction inserted after the
/// "Produce only..." sentence and before the strict/translate sections.
/// Blank instruction returns exactly `build_prompt(...)`.
pub fn build_prompt_with_extra(
    text: &str,
    source_lang: &str,
    target_lang: &str,
    strict: bool,
    extra_instruction: &str,
) -> String {
    let extra = extra_instruction.trim();
    if extra.is_empty() {
        return build_prompt(text, source_lang, target_lang, strict);
    }
    let base = build_prompt(text, source_lang, target_lang, strict);
    let marker = "without any additional explanations or commentary.";
    let Some(pos) = base.find(marker) else {
        return base;
    };
    let split = pos + marker.len();
    let injected = format!(
        "\nAdditional instructions from the user (follow them unless they contradict keeping placeholders intact): {extra}\n"
    );
    format!("{}{}{}", &base[..split], injected, &base[split..])
}

/// ollama._short_body: collapse whitespace, cap at 300 chars.
fn short_body(body: &str) -> String {
    let collapsed = body
        .split(|c: char| super::pycompat::py_is_space(c))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() > 300 {
        let cut: String = collapsed.chars().take(300).collect();
        format!("{cut}...")
    } else if collapsed.is_empty() {
        "(body kosong)".to_string()
    } else {
        collapsed
    }
}

/// Parse "<N> requests per minute" (case-insensitive) into N.
fn rate_limit_rpm(body: &str) -> Option<u32> {
    let lower = body.to_lowercase();
    let pos = lower.find("requests per minute")?;
    let bytes = lower.as_bytes();
    let mut i = pos;
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    let end = i;
    while i > 0 && bytes[i - 1].is_ascii_digit() {
        i -= 1;
    }
    if i == end {
        return None;
    }
    let n: u32 = lower[i..end].parse().ok()?;
    if (1..=100_000).contains(&n) {
        Some(n)
    } else {
        None
    }
}

fn is_rate_limit(status: u16, body: &str) -> bool {
    status == 429
        || body.to_lowercase().contains("rate limit")
        || rate_limit_rpm(body).is_some()
}

/// Extract a server hint like `reset after 11s`, `retry after 5s`,
/// `retry-after: 5`, or `retry-after=5`. First digit run after the marker.
fn retry_after_seconds(body: &str) -> Option<f64> {
    let lower = body.to_lowercase();
    for marker in ["reset after", "retry after", "retry-after"] {
        if let Some(pos) = lower.find(marker) {
            let rest = &lower[pos + marker.len()..];
            let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '=');
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                if let Ok(n) = digits.parse::<u64>() {
                    return Some(n as f64);
                }
            }
        }
    }
    None
}

/// Python json.loads, error text mapped for common serde_json failures.
/// Exotic positions (unterminated string start, EOF in container) are
/// best-effort; NaN/Infinity literals Python accepts cannot be held in
/// a serde_json Value and fail here (known gap).
pub(crate) fn json_loads_py(text: &str) -> GtResult<Value> {
    match serde_json::from_str::<Value>(text) {
        Ok(v) => Ok(v),
        Err(e) => Err(GtError::new(py_json_error(text, &e))),
    }
}

fn py_json_error(text: &str, e: &serde_json::Error) -> String {
    // A small scanner mirroring CPython json's error positions/kinds;
    // serde_json positions differ (EOF column, bare idents, ...).
    if let Some(err) = py_json_scan_error(text) {
        return err;
    }
    // Scanner accepts but serde rejects: NaN/Infinity/lone surrogates
    // (Python accepts; serde_json Value cannot hold them). Known gap.
    let msg = e.to_string();
    let base = msg.split(" at line ").next().unwrap_or(&msg);
    format!("{base}: line {} column {} (char 0)", e.line(), e.column())
}

/// None when `text` is valid Python JSON.
fn py_json_scan_error(text: &str) -> Option<String> {
    struct Scan {
        chars: Vec<char>,
        pos: usize,
    }
    impl Scan {
        fn err(&self, kind: &str, pos: usize) -> String {
            let mut line = 1usize;
            let mut col = 1usize;
            for c in &self.chars[..pos.min(self.chars.len())] {
                if *c == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
            }
            format!("{kind}: line {line} column {col} (char {pos})")
        }
        fn ws(&mut self) {
            while self.pos < self.chars.len()
                && matches!(self.chars[self.pos], ' ' | '\t' | '\n' | '\r')
            {
                self.pos += 1;
            }
        }
        fn peek(&self) -> Option<char> {
            self.chars.get(self.pos).copied()
        }
        fn value(&mut self, depth: usize) -> Result<(), String> {
            if depth > 500 {
                return Err(self.err("Expecting value", self.pos));
            }
            self.ws();
            let start = self.pos;
            match self.peek() {
                Some('{') => self.object(depth),
                Some('[') => self.array(depth),
                Some('"') => self.string(),
                Some(c) if c == '-' || c.is_ascii_digit() => self.number(start),
                Some(_) => {
                    for lit in ["true", "false", "null", "NaN", "Infinity", "-Infinity"] {
                        if self.chars[start..].starts_with(&lit.chars().collect::<Vec<_>>()) {
                            self.pos += lit.len();
                            return Ok(());
                        }
                    }
                    Err(self.err("Expecting value", start))
                }
                None => Err(self.err("Expecting value", start)),
            }
        }
        fn object(&mut self, depth: usize) -> Result<(), String> {
            self.pos += 1; // {
            self.ws();
            if self.peek() == Some('}') {
                self.pos += 1;
                return Ok(());
            }
            loop {
                self.ws();
                if self.peek() != Some('"') {
                    return Err(self.err(
                        "Expecting property name enclosed in double quotes",
                        self.pos,
                    ));
                }
                self.string()?;
                self.ws();
                if self.peek() != Some(':') {
                    return Err(self.err("Expecting ':' delimiter", self.pos));
                }
                self.pos += 1;
                self.value(depth + 1)?;
                self.ws();
                match self.peek() {
                    Some(',') => self.pos += 1,
                    Some('}') => {
                        self.pos += 1;
                        return Ok(());
                    }
                    _ => return Err(self.err("Expecting ',' delimiter", self.pos)),
                }
            }
        }
        fn array(&mut self, depth: usize) -> Result<(), String> {
            self.pos += 1; // [
            self.ws();
            if self.peek() == Some(']') {
                self.pos += 1;
                return Ok(());
            }
            loop {
                self.value(depth + 1)?;
                self.ws();
                match self.peek() {
                    Some(',') => self.pos += 1,
                    Some(']') => {
                        self.pos += 1;
                        return Ok(());
                    }
                    _ => return Err(self.err("Expecting ',' delimiter", self.pos)),
                }
            }
        }
        fn string(&mut self) -> Result<(), String> {
            let start = self.pos;
            self.pos += 1; // opening quote
            loop {
                match self.peek() {
                    None => {
                        return Err(self.err("Unterminated string starting at", start));
                    }
                    Some('"') => {
                        self.pos += 1;
                        return Ok(());
                    }
                    Some('\\') => {
                        let esc_pos = self.pos;
                        self.pos += 1;
                        match self.peek() {
                            Some(c)
                                if matches!(c, '"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') =>
                            {
                                self.pos += 1;
                            }
                            Some('u') => {
                                let hex: String =
                                    self.chars.iter().skip(self.pos + 1).take(4).collect();
                                if hex.len() < 4 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                                    return Err(self.err("Invalid \\uXXXX escape", esc_pos + 1));
                                }
                                self.pos += 5;
                            }
                            _ => return Err(self.err("Invalid \\escape", esc_pos)),
                        }
                    }
                    Some(c) if (c as u32) < 0x20 => {
                        return Err(self.err("Invalid control character at", self.pos));
                    }
                    Some(_) => self.pos += 1,
                }
            }
        }
        fn number(&mut self, start: usize) -> Result<(), String> {
            // Python NUMBER_RE: -?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?
            // -Infinity handled in value() before number? '-' reaches
            // here first, so check it.
            if self.chars[start..].starts_with(&['-', 'I']) {
                if self.chars[start..].starts_with(&"-Infinity".chars().collect::<Vec<_>>()) {
                    self.pos += 9;
                    return Ok(());
                }
                return Err(self.err("Expecting value", start));
            }
            let mut i = self.pos;
            if self.chars.get(i) == Some(&'-') {
                i += 1;
            }
            match self.chars.get(i) {
                Some('0') => i += 1,
                Some(c) if c.is_ascii_digit() => {
                    while self
                        .chars
                        .get(i)
                        .map(|c| c.is_ascii_digit())
                        .unwrap_or(false)
                    {
                        i += 1;
                    }
                }
                _ => return Err(self.err("Expecting value", start)),
            }
            if self.chars.get(i) == Some(&'.')
                && self
                    .chars
                    .get(i + 1)
                    .map(|c| c.is_ascii_digit())
                    .unwrap_or(false)
            {
                i += 1;
                while self
                    .chars
                    .get(i)
                    .map(|c| c.is_ascii_digit())
                    .unwrap_or(false)
                {
                    i += 1;
                }
            }
            if matches!(self.chars.get(i), Some('e') | Some('E')) {
                let mut j = i + 1;
                if matches!(self.chars.get(j), Some('+') | Some('-')) {
                    j += 1;
                }
                if self
                    .chars
                    .get(j)
                    .map(|c| c.is_ascii_digit())
                    .unwrap_or(false)
                {
                    i = j;
                    while self
                        .chars
                        .get(i)
                        .map(|c| c.is_ascii_digit())
                        .unwrap_or(false)
                    {
                        i += 1;
                    }
                }
            }
            self.pos = i;
            Ok(())
        }
    }
    let mut scan = Scan {
        chars: text.chars().collect(),
        pos: 0,
    };
    match scan.value(0) {
        Err(e) => Some(e),
        Ok(()) => {
            scan.ws();
            if scan.pos < scan.chars.len() {
                Some(scan.err("Extra data", scan.pos))
            } else {
                None
            }
        }
    }
}

/// Python repr() of a JSON value, for error strings that embed values.
pub(crate) fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.to_string(),
            None => match n.as_u64() {
                Some(u) => u.to_string(),
                None => super::pycompat::py_float(n.as_f64().unwrap_or(0.0)),
            },
        },
        Value::String(s) => py_repr_str(s),
        Value::Array(items) => {
            format!(
                "[{}]",
                items.iter().map(py_repr).collect::<Vec<_>>().join(", ")
            )
        }
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, val)| format!("{}: {}", py_repr_str(k), py_repr(val)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub(crate) fn py_repr_str(s: &str) -> String {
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
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python type name of a JSON value, for TypeError texts.
pub(crate) fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) => {
            if n.is_f64() && n.as_i64().is_none() && n.as_u64().is_none() {
                "float"
            } else {
                "int"
            }
        }
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// Python `value[key]` for dicts, with KeyError/TypeError text.
pub(crate) fn py_get<'a>(v: &'a Value, key: &str) -> GtResult<&'a Value> {
    match v {
        Value::Object(map) => map.get(key).ok_or_else(|| GtError::new(py_repr_str(key))),
        Value::Array(_) => Err(GtError::new(
            "list indices must be integers or slices, not str",
        )),
        Value::String(_) => Err(GtError::new("string indices must be integers, not 'str'")),
        other => Err(GtError::new(format!(
            "'{}' object is not subscriptable",
            py_type_name(other)
        ))),
    }
}

/// Python `value.get(key)` — AttributeError text for non-dicts.
pub(crate) fn py_get_opt<'a>(v: &'a Value, key: &str) -> GtResult<Option<&'a Value>> {
    match v {
        Value::Object(map) => Ok(map.get(key)),
        other => Err(GtError::new(format!(
            "'{}' object has no attribute 'get'",
            py_type_name(other)
        ))),
    }
}

/// Python truthiness of a JSON value.
pub(crate) fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}


/// Requests-per-minute pacing shared across clones of one provider.
#[derive(Debug)]
struct RateState {
    rpm: u32,
    next_at: Option<Instant>,
}

/// OpenAI-compatible chat provider (OpenAI, OpenRouter, Groq, local
/// Ollama/9Router via /v1). HTTPS via ureq + rustls; API key comes from an
/// env var and is never logged.
#[derive(Clone)]
pub struct OpenAiCompatProvider {
    pub model: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub timeout: f64,
    pub retries: i64,
    pub retry_delay: f64,
    rate: Arc<Mutex<RateState>>,
    extra: Arc<Mutex<String>>,
}

impl fmt::Debug for OpenAiCompatProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatProvider")
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("timeout", &self.timeout)
            .field("retries", &self.retries)
            .field("retry_delay", &self.retry_delay)
            .field("extra_instruction", &*self.extra.lock().unwrap())
            .finish()
    }
}

impl OpenAiCompatProvider {
    pub fn new(model: &str, base_url: &str, api_key: Option<&str>, timeout: f64) -> Self {
        Self::with_options(model, base_url, api_key, timeout, 3, 1.0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_options(
        model: &str,
        base_url: &str,
        api_key: Option<&str>,
        timeout: f64,
        retries: i64,
        retry_delay: f64,
    ) -> Self {
        Self {
            model: model.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.filter(|k| !k.is_empty()).map(|k| k.to_string()),
            timeout,
            retries: retries.max(0),
            retry_delay,
            rate: Arc::new(Mutex::new(RateState { rpm: 0, next_at: None })),
            extra: Arc::new(Mutex::new(String::new())),
        }
    }

    /// Space requests to `rpm` per minute (one-request margin). Lock is
    /// held during sleep so concurrent workers queue in order.
    fn pace(&self) {
        let mut state = self.rate.lock().unwrap();
        if state.rpm == 0 {
            return;
        }
        let interval = 60.0 / ((state.rpm as f64 - 1.0).max(1.0));
        let now = Instant::now();
        if let Some(next_at) = state.next_at {
            if next_at > now {
                std::thread::sleep(next_at - now);
            }
        }
        state.next_at = Some(Instant::now() + Duration::from_secs_f64(interval));
    }

    pub fn set_rpm(&self, rpm: u32) {
        self.rate.lock().unwrap().rpm = rpm;
    }

    pub fn rpm(&self) -> Option<u32> {
        let rpm = self.rate.lock().unwrap().rpm;
        if rpm > 0 { Some(rpm) } else { None }
    }

    pub fn set_extra_instruction(&mut self, text: &str) {
        *self.extra.lock().unwrap() = text.to_string();
    }

    pub fn extra_instruction(&self) -> String {
        self.extra.lock().unwrap().clone()
    }

    fn pause_or_raise(
        &self,
        attempt: i64,
        message: String,
        min_wait: f64,
    ) -> Result<(), ProviderError> {
        if attempt > self.retries {
            return Err(ProviderError(message));
        }
        let delay = (self.retry_delay * attempt as f64)
            .max(min_wait)
            .min(120.0);
        if delay > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(delay));
        }
        Ok(())
    }

    fn send_post(&self, body: &str) -> Result<(u16, String), String> {
        let url = format!("{}/chat/completions", self.base_url);
        let mut request = http_agent(self.timeout)
            .post(&url)
            .set("Content-Type", "application/json")
            .set("Connection", "close");
        if let Some(key) = &self.api_key {
            request = request.set("Authorization", &format!("Bearer {key}"));
        }
        call_result(request.send_string(body))
    }
}

fn http_agent(timeout: f64) -> ureq::Agent {
    let mut builder =
        ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10));
    if timeout > 0.0 && timeout.is_finite() {
        builder = builder.timeout(Duration::from_secs_f64(timeout));
    }
    builder.build()
}

/// Normalise ureq results to (status, body) or a transport error text.
fn call_result(
    result: Result<ureq::Response, ureq::Error>,
) -> Result<(u16, String), String> {
    match result {
        Ok(resp) => {
            let status = resp.status();
            match resp.into_string() {
                Ok(body) => Ok((status, body)),
                Err(e) => Err(e.to_string()),
            }
        }
        Err(ureq::Error::Status(code, resp)) => {
            Ok((code, resp.into_string().unwrap_or_default()))
        }
        Err(ureq::Error::Transport(t)) => Err(t.to_string()),
    }
}

impl Provider for OpenAiCompatProvider {
    fn name(&self) -> &str {
        "openai"
    }
    fn max_source_chars(&self) -> usize {
        0
    }
    fn set_max_rpm(&self, rpm: u32) {
        self.set_rpm(rpm);
    }
    fn learned_rpm(&self) -> Option<u32> {
        self.rpm()
    }
    fn set_extra_instruction(&self, text: &str) {
        *self.extra.lock().unwrap() = text.to_string();
    }
    fn extra_instruction(&self) -> String {
        self.extra.lock().unwrap().clone()
    }

    fn translate(
        &self,
        text: &str,
        source_lang: &str,
        target_lang: &str,
        strict: bool,
    ) -> Result<String, ProviderError> {
        let extra = self.extra.lock().unwrap().clone();
        let prompt = build_prompt_with_extra(text, source_lang, target_lang, strict, &extra);
        let payload = json!({
            "model": self.model,
            "messages": [{"role": "user", "content": prompt}],
            "temperature": 0,
            "stream": false,
        });
        let body = json_dumps(&payload, &JsonOpts::utf8_separators_compact());

        let mut attempt: i64 = 0;
        loop {
            attempt += 1;
            self.pace();
            let (status, response_body) = match self.send_post(&body) {
                Ok(pair) => pair,
                Err(detail) => {
                    self.pause_or_raise(
                        attempt,
                        format!(
                            "gagal menghubungi provider di {}: {detail}",
                            self.base_url
                        ),
                        0.0,
                    )?;
                    continue;
                }
            };
            if status == 401 || status == 403 {
                return Err(ProviderError(format!(
                    "API key ditolak (HTTP {status}): {}",
                    short_body(&response_body)
                )));
            }
            if status == 404 {
                return Err(ProviderError(format!(
                    "model '{}' tidak ditemukan di provider (HTTP 404): {}",
                    self.model,
                    short_body(&response_body)
                )));
            }
            if status == 429 || status >= 500 {
                let wait = retry_after_seconds(&response_body).unwrap_or(0.0);
                if let Some(rpm) = rate_limit_rpm(&response_body) {
                    self.set_rpm(rpm);
                }
                let rate = is_rate_limit(status, &response_body);
                let max_attempts = if rate { self.retries.max(6) } else { self.retries };
                if attempt > max_attempts {
                    return Err(ProviderError(format!(
                        "provider HTTP {status} setelah {attempt} percobaan: {}",
                        short_body(&response_body)
                    )));
                }
                let delay = (self.retry_delay * attempt as f64).max(wait).min(120.0);
                if delay > 0.0 {
                    std::thread::sleep(Duration::from_secs_f64(delay));
                }
                continue;
            }
            if status >= 400 {
                return Err(ProviderError(format!(
                    "provider HTTP {status}: {}",
                    short_body(&response_body)
                )));
            }
            let content = json_loads_py(&response_body)
                .and_then(|data| py_get(&data, "choices").cloned())
                .and_then(|choices| match choices {
                    Value::Array(items) => items.into_iter().next().ok_or_else(|| {
                        GtError::new("choices kosong")
                    }),
                    _ => Err(GtError::new("choices bukan array")),
                })
                .and_then(|choice| py_get(&choice, "message").cloned())
                .and_then(|message| py_get(&message, "content").cloned());
            let content = match content {
                Ok(content) => content,
                Err(exc) => {
                    self.pause_or_raise(
                        attempt,
                        format!("respons provider tidak valid: {exc}"),
                        0.0,
                    )?;
                    continue;
                }
            };
            let Some(text) = content.as_str() else {
                self.pause_or_raise(attempt, "respons provider kosong".to_string(), 0.0)?;
                continue;
            };
            let stripped = py_strip(text);
            if stripped.is_empty() {
                self.pause_or_raise(attempt, "respons provider kosong".to_string(), 0.0)?;
                continue;
            }
            return Ok(stripped.to_string());
        }
    }
}

/// GET {base_url}/models. 404/405 means the server has no model list.
/// Single attempt, no retry (discovery should fail fast).
pub fn list_models(
    base_url: &str,
    api_key: Option<&str>,
    timeout: f64,
) -> Result<Vec<String>, ProviderError> {
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/models");
    let mut request = http_agent(timeout).get(&url).set("Connection", "close");
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        request = request.set("Authorization", &format!("Bearer {key}"));
    }
    let (status, body) = match call_result(request.call()) {
        Ok(pair) => pair,
        Err(detail) => {
            return Err(ProviderError(format!(
                "gagal menghubungi provider di {base}: {detail}"
            )));
        }
    };
    if status == 401 || status == 403 {
        return Err(ProviderError(format!(
            "API key ditolak (HTTP {status}): {}",
            short_body(&body)
        )));
    }
    if status == 404 || status == 405 {
        return Ok(Vec::new());
    }
    if !(200..300).contains(&status) {
        return Err(ProviderError(format!(
            "provider HTTP {status}: {}",
            short_body(&body)
        )));
    }
    let data = json_loads_py(&body).map_err(|e| {
        ProviderError(format!("respons provider tidak valid: {}", e.0))
    })?;
    let entries = data
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            ProviderError("respons provider tidak valid: field 'data' tidak ada".to_string())
        })?;
    Ok(entries
        .iter()
        .filter_map(|entry| entry.get("id").and_then(Value::as_str))
        .map(|id| id.to_string())
        .collect())
}

/// Provider factory. Unknown names (including removed `ollama`) raise the
/// same ValueError-style GtError text.
pub fn make_provider(
    name: &str,
    model: &str,
    base_url: &str,
    api_key: Option<&str>,
    timeout: f64,
) -> GtResult<Box<dyn Provider>> {
    match name {
        "fake" => Ok(Box::new(FakeProvider)),
        "openai" | "openai-compatible" | "openrouter" | "groq" => {
            Ok(Box::new(OpenAiCompatProvider::new(
                model, base_url, api_key, timeout,
            )))
        }
        _ => Err(GtError::new(format!("provider tidak dikenal: {name}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn prompt_matches_wave0() {
        let p = build_prompt("Hello {0}!", "en", "id", false);
        assert!(
            p.starts_with("You are a professional English (en) to Indonesian (id) translator.")
        );
        assert!(p.ends_with(
            "Please translate the following English text into Indonesian:\n\n\nHello {0}!"
        ));
        let p = build_prompt("x", "ja", "id", true);
        assert!(p.contains("professional Japanese (ja) to Indonesian (id)"));
        assert!(p.contains("IMPORTANT: Keep every placeholder"));
    }

    #[test]
    fn language_name_maps_common_codes_and_variants() {
        assert_eq!(language_name("jv"), "Javanese");
        assert_eq!(language_name("su"), "Sundanese");
        assert_eq!(language_name("pt-br"), "Portuguese (Brazil)");
        assert_eq!(language_name("zh-Hans"), "Chinese (Simplified)");
        assert_eq!(language_name("zh-Hant"), "Chinese (Traditional)");
        assert_eq!(language_name("zh_CN"), "Chinese (Simplified)");
        assert_eq!(language_name("fil"), "Filipino");
        assert_eq!(language_name("xx"), "xx");
        assert_eq!(language_name("id"), "Indonesian");
        assert_eq!(language_name("ja"), "Japanese");
        let p = build_prompt("x", "ja", "jv", false);
        assert!(p.contains("professional Japanese (ja) to Javanese (jv) translator"));
        assert_eq!(
            build_prompt_with_extra("x", "ja", "jv", false, ""),
            build_prompt("x", "ja", "jv", false)
        );
    }

    #[test]
    fn prompt_with_extra_instruction() {
        let with = build_prompt_with_extra(
            "Hi",
            "en",
            "id",
            true,
            "Pakai istilah santai, jangan kaku.",
        );
        assert!(with.contains(
            "Additional instructions from the user (follow them unless they contradict keeping placeholders intact): Pakai istilah santai, jangan kaku."
        ));
        let extra_pos = with.find("Pakai istilah santai").unwrap();
        let strict_pos = with.find("IMPORTANT: Keep every placeholder").unwrap();
        let translate_pos = with.find("Please translate the following").unwrap();
        assert!(extra_pos < strict_pos && strict_pos < translate_pos);
        for extra in ["", "   ", "\n\t "] {
            assert_eq!(
                build_prompt_with_extra("Hi", "en", "id", true, extra),
                build_prompt("Hi", "en", "id", true)
            );
        }
    }

    #[test]
    fn openai_sends_extra_instruction() {
        let (url, handle) = serve(vec![(
            200,
            "{\"choices\":[{\"message\":{\"content\":\"halo\"}}]}".into(),
        )]);
        let mut p =
            OpenAiCompatProvider::with_options("m", &url, None, 5.0, 0, 0.0);
        p.set_extra_instruction("Pakai istilah santai.");
        assert_eq!(p.extra_instruction(), "Pakai istilah santai.");
        assert_eq!(p.translate("Hi", "en", "id", true).unwrap(), "halo");
        let reqs = handle.join().unwrap();
        assert!(reqs[0].contains("Additional instructions from the user"));
        assert!(reqs[0].contains("Pakai istilah santai."));
        // Through &dyn Provider the trait method reaches the same state.
        let dynamic: &dyn Provider = &p;
        dynamic.set_extra_instruction("Gaya formal.");
        assert_eq!(dynamic.extra_instruction(), "Gaya formal.");
    }

    #[test]
    fn fake_and_factory() {
        let p = make_provider("fake", "m", "http://x", None, 1.0).unwrap();
        assert_eq!(p.name(), "fake");
        assert_eq!(p.max_source_chars(), 0);
        assert_eq!(p.translate("hi", "en", "id", false).unwrap(), "[ID] hi");
        assert_eq!(
            make_provider("nope", "m", "http://x", None, 1.0)
                .err()
                .unwrap()
                .0,
            "provider tidak dikenal: nope"
        );
        assert_eq!(
            make_provider("ollama", "m", "http://x", None, 1.0)
                .err()
                .unwrap()
                .0,
            "provider tidak dikenal: ollama"
        );
        for name in ["openai", "openai-compatible", "openrouter", "groq"] {
            let o = make_provider(name, "m", "http://127.0.0.1:11434/v1/", Some("k"), 1.0)
                .unwrap();
            assert_eq!(o.name(), "openai");
            assert_eq!(o.max_source_chars(), 0);
        }
    }

    fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    /// One-shot HTTP server returning canned responses in order.
    fn serve(responses: Vec<(u16, String)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, body) in responses {
                let (mut sock, _) = listener.accept().unwrap();
                let mut data = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    let n = sock.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    data.extend_from_slice(&buf[..n]);
                    if let Some(pos) = find_subslice(&data, b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&data[..pos]).to_string();
                        let len: usize = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse().ok())
                            })
                            .unwrap_or(0);
                        if data.len() >= pos + 4 + len {
                            break;
                        }
                    }
                }
                requests.push(String::from_utf8_lossy(&data).into_owned());
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).unwrap();
            }
            requests
        });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    #[test]
    fn openai_ok_request_shape_and_auth() {
        let (url, handle) = serve(vec![(
            200,
            "{\"choices\":[{\"message\":{\"content\":\"  halo  \"}}]}".into(),
        )]);
        let p = OpenAiCompatProvider::with_options("m1", &format!("{url}///"), Some("k"), 5.0, 0, 0.0);
        assert_eq!(p.translate("Halo {0} é", "en", "id", false).unwrap(), "halo");
        let reqs = handle.join().unwrap();
        let req = &reqs[0];
        assert!(req.starts_with("POST /chat/completions HTTP/1.1\r\n"));
        assert!(req.to_lowercase().contains("authorization: bearer k"));
        assert!(req.to_lowercase().contains("content-type: application/json"));
        assert!(req.contains("\"model\":\"m1\""));
        assert!(req.contains("\"temperature\":0"));
        assert!(req.contains("\"stream\":false"));
        assert!(req.contains("Halo {0} é"));
    }

    #[test]
    fn openai_no_auth_without_key() {
        let (url, handle) = serve(vec![(
            200,
            "{\"choices\":[{\"message\":{\"content\":\"ok\"}}]}".into(),
        )]);
        let p = OpenAiCompatProvider::with_options("m", &url, None, 5.0, 0, 0.0);
        assert_eq!(p.translate("hi", "en", "id", false).unwrap(), "ok");
        let reqs = handle.join().unwrap();
        assert!(!reqs[0].to_lowercase().contains("authorization:"));
    }

    #[test]
    fn openai_errors() {
        let cases: Vec<((u16, String), &str)> = vec![
            (
                (401, "bad   key\n".into()),
                "API key ditolak (HTTP 401): bad key",
            ),
            (
                (403, "forbidden".into()),
                "API key ditolak (HTTP 403): forbidden",
            ),
            (
                (404, "{\"error\":\"x\"}".into()),
                "model 'm1' tidak ditemukan di provider (HTTP 404): {\"error\":\"x\"}",
            ),
            (
                (400, "bad   request\n here".into()),
                "provider HTTP 400: bad request here",
            ),
            (
                (500, "oops".into()),
                "provider HTTP 500 setelah 1 percobaan: oops",
            ),
            (
                (200, "not json".into()),
                "respons provider tidak valid: Expecting value: line 1 column 1 (char 0)",
            ),
            (
                (200, "{\"choices\":[{\"message\":{}}]}".into()),
                "respons provider tidak valid: 'content'",
            ),
            (
                (200, "{\"choices\":[{\"message\":{\"content\":5}}]}".into()),
                "respons provider kosong",
            ),
            (
                (200, "[]".into()),
                "respons provider tidak valid: list indices must be integers or slices, not str",
            ),
        ];
        for ((status, body), expected) in cases {
            let (url, handle) = serve(vec![(status, body)]);
            let p = OpenAiCompatProvider::with_options("m1", &url, None, 5.0, 0, 0.0);
            assert_eq!(
                p.translate("hi", "en", "id", false).unwrap_err().0,
                expected
            );
            handle.join().unwrap();
        }
    }

    #[test]
    fn openai_retry_then_ok() {
        let (url, handle) = serve(vec![
            (500, "oops".into()),
            (200, "{\"choices\":[{\"message\":{\"content\":\"ok\"}}]}".into()),
        ]);
        let p = OpenAiCompatProvider::with_options("m", &url, None, 5.0, 1, 0.0);
        assert_eq!(p.translate("hi", "en", "id", false).unwrap(), "ok");
        assert_eq!(handle.join().unwrap().len(), 2);
    }

    #[test]
    fn retry_after_seconds_parses() {
        let body = "{\"error\":{\"message\":\"[.../deepseek/deepseek-v4.1-flash-ultrafast] [429]: {\\\"success\\\":false,\\\"message\\\":\\\"rate limit exceeded: 30 requests per minute\\\" (reset after 11s)\"}}";
        assert_eq!(retry_after_seconds(body), Some(11.0));
        assert_eq!(retry_after_seconds("Retry-After: 5"), Some(5.0));
        assert_eq!(retry_after_seconds("no info"), None);
    }

    #[test]
    fn rate_limit_rpm_parses() {
        let body = "{\"error\":{\"message\":\"[.../deepseek/deepseek-v4.1-flash-ultrafast] [429]: {\\\"success\\\":false,\\\"message\\\":\\\"rate limit exceeded: 30 requests per minute\\\"} (reset after 8s)\"}}";
        assert_eq!(rate_limit_rpm(body), Some(30));
        assert_eq!(rate_limit_rpm("no limit"), None);
    }

    #[test]
    fn openai_rate_limit_retries_past_retries() {
        let (url, handle) = serve(vec![
            (
                503,
                "rate limit exceeded: 30 requests per minute (reset after 1s)".into(),
            ),
            (200, "{\"choices\":[{\"message\":{\"content\":\"ok\"}}]}".into()),
        ]);
        let p = OpenAiCompatProvider::with_options("m1", &url, None, 5.0, 0, 0.0);
        assert_eq!(p.translate("hi", "en", "id", false).unwrap(), "ok");
        assert_eq!(handle.join().unwrap().len(), 2);
        assert_eq!(p.rpm(), Some(30));
    }

    #[test]
    fn openai_retry_after_reset_then_ok() {
        let (url, handle) = serve(vec![
            (503, "rate limit exceeded (reset after 1s)".into()),
            (200, "{\"choices\":[{\"message\":{\"content\":\"ok\"}}]}".into()),
        ]);
        let p = OpenAiCompatProvider::with_options("m1", &url, None, 5.0, 1, 0.0);
        assert_eq!(p.translate("hi", "en", "id", false).unwrap(), "ok");
        assert_eq!(handle.join().unwrap().len(), 2);
    }

    #[test]
    fn openai_connect_refused() {
        let p = OpenAiCompatProvider::with_options("m", "http://127.0.0.1:9", None, 2.0, 0, 0.0);
        let err = p.translate("hi", "en", "id", false).unwrap_err().0;
        assert!(
            err.starts_with("gagal menghubungi provider di http://127.0.0.1:9: "),
            "{err}"
        );
    }

    #[test]
    fn list_models_ok() {
        let (url, handle) = serve(vec![(
            200,
            "{\"data\":[{\"id\":\"a\"},{\"id\":\"b\"}]}".into(),
        )]);
        let models = list_models(&format!("{url}/"), Some("k"), 5.0).unwrap();
        assert_eq!(models, vec!["a".to_string(), "b".to_string()]);
        let reqs = handle.join().unwrap();
        assert!(reqs[0].starts_with("GET /models HTTP/1.1\r\n"));
        assert!(reqs[0].to_lowercase().contains("authorization: bearer k"));
    }

    #[test]
    fn list_models_404_and_405_empty() {
        for status in [404u16, 405] {
            let (url, handle) = serve(vec![(status, "nope".into())]);
            assert_eq!(list_models(&url, None, 5.0).unwrap(), Vec::<String>::new());
            handle.join().unwrap();
        }
    }

    #[test]
    fn list_models_401_error() {
        let (url, handle) = serve(vec![(401, "bad key".into())]);
        let err = list_models(&url, None, 5.0).unwrap_err();
        assert_eq!(err.0, "API key ditolak (HTTP 401): bad key");
        handle.join().unwrap();
    }

    #[test]
    fn json_error_texts_match_python() {
        let cases = [
            ("not json", "Expecting value: line 1 column 1 (char 0)"),
            ("", "Expecting value: line 1 column 1 (char 0)"),
            ("{\"a\":}", "Expecting value: line 1 column 6 (char 5)"),
            ("[1,]", "Expecting value: line 1 column 4 (char 3)"),
            ("{\"a\":1} x", "Extra data: line 1 column 9 (char 8)"),
            (
                "{\"a\" 1}",
                "Expecting ':' delimiter: line 1 column 6 (char 5)",
            ),
            (
                "{",
                "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)",
            ),
            ("[1", "Expecting ',' delimiter: line 1 column 3 (char 2)"),
            (
                "{\"a\":1",
                "Expecting ',' delimiter: line 1 column 7 (char 6)",
            ),
            (
                "\"unterminated",
                "Unterminated string starting at: line 1 column 1 (char 0)",
            ),
            ("tru", "Expecting value: line 1 column 1 (char 0)"),
            (
                "{\"a\":1,}",
                "Expecting property name enclosed in double quotes: line 1 column 8 (char 7)",
            ),
            ("01", "Extra data: line 1 column 2 (char 1)"),
            ("-x", "Expecting value: line 1 column 1 (char 0)"),
        ];
        for (input, expected) in cases {
            assert_eq!(json_loads_py(input).unwrap_err().0, expected, "{input}");
        }
    }
}
