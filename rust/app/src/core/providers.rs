//! Port of gt/providers/{base,fake,ollama,__init__}.py (sync trait; the
//! Python originals are async, concurrency lives in translate.rs).
//!
//! Ollama HTTP is std::net::TcpStream only (ponytail: no async/http dep).
//! Consequences vs httpx: http:// only (https base_url gets the httpx
//! unsupported-protocol ProviderError text instead of a TLS request),
//! proxy env vars are ignored (httpx trust_env honours them), no
//! connection pooling (httpx pool timeout is moot), gzip/deflate bodies
//! are decoded, brotli/zstd are not requested. Upgrade path if Sul needs
//! https/proxy Ollama: a TLS-capable client dep (e.g. ureq+rustls).
//!
//! Wave-0 review items in pure Rust: lone-surrogate text cannot exist in
//! a Rust String (Python build_prompt returns it, then httpx JSON UTF-8
//! encoding raises UnicodeEncodeError, not ProviderError; here such text
//! is rejected earlier by whatever decoded the PO/argv), and `strict`
//! is a typed bool (Python truthiness of non-bool has no Rust analogue).

use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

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
    match code {
        "en" => "English",
        "id" => "Indonesian",
        other => other,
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

/// gt.providers.ollama.OllamaProvider.
#[derive(Debug, Clone)]
pub struct OllamaProvider {
    pub model: String,
    pub base_url: String,
    pub timeout: f64,
    pub retries: i64,
    pub retry_delay: f64,
}

impl OllamaProvider {
    pub fn new(model: &str, base_url: &str, timeout: f64) -> Self {
        Self::with_options(model, base_url, timeout, 3, 1.0)
    }

    pub fn with_options(
        model: &str,
        base_url: &str,
        timeout: f64,
        retries: i64,
        retry_delay: f64,
    ) -> Self {
        Self {
            model: model.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
            timeout,
            retries: retries.max(0),
            retry_delay,
        }
    }

    fn pause_or_raise(&self, attempt: i64, message: String) -> Result<(), ProviderError> {
        if attempt > self.retries {
            return Err(ProviderError(message));
        }
        let delay = self.retry_delay * attempt as f64;
        if delay > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(delay));
        }
        Ok(())
    }

    /// One POST /api/chat. Err(String) is the httpx TransportError text
    /// Python interpolates into "gagal menghubungi Ollama di ...".
    fn post_chat(&self, payload: &Value) -> Result<(u16, String), String> {
        let (host_header, addr_host, port, prefix) = parse_base_url(&self.base_url)?;
        let body = json_dumps(payload, &JsonOpts::utf8_separators_compact());
        let path = format!("{prefix}/api/chat");
        // Header set/order mirrors httpx 0.28 (observed on the wire).
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {host_header}\r\nAccept: */*\r\n\
             Accept-Encoding: gzip, deflate\r\nConnection: keep-alive\r\n\
             User-Agent: python-httpx/0.28.1\r\nContent-Length: {}\r\n\
             Content-Type: application/json\r\n\r\n{body}",
            body.len()
        );

        let addrs: Vec<_> = match (addr_host.as_str(), port).to_socket_addrs() {
            Ok(iter) => iter.collect(),
            Err(_) => return Err(String::new()), // httpx ConnectError str is "" on DNS failure
        };
        if addrs.is_empty() {
            return Err(String::new());
        }
        let mut stream = None;
        for addr in &addrs {
            if let Ok(s) = TcpStream::connect_timeout(addr, Duration::from_secs_f64(10.0)) {
                stream = Some(s);
                break;
            }
        }
        let mut stream = match stream {
            Some(s) => s,
            // httpx collapses connect failures to this str(exc).
            None => return Err("All connection attempts failed".to_string()),
        };
        let _ = stream.set_write_timeout(Some(Duration::from_secs_f64(30.0)));
        if self.timeout > 0.0 && self.timeout.is_finite() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs_f64(self.timeout)));
        }
        stream
            .write_all(request.as_bytes())
            .map_err(|e| transport_text(&e))?;
        let mut raw = Vec::new();
        let mut buf = [0u8; 16384];
        let header_end;
        loop {
            if let Some(pos) = find_subslice(&raw, b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
            match stream.read(&mut buf) {
                Ok(0) => return Err("Server disconnected without sending a response.".into()),
                Ok(n) => raw.extend_from_slice(&buf[..n]),
                Err(e) => return Err(transport_text(&e)),
            }
        }
        let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| "Illegal HTTP response line".to_string())?;
        let mut content_length: Option<usize> = None;
        let mut chunked = false;
        let mut encoding = String::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
                match k.as_str() {
                    "content-length" => content_length = v.parse().ok(),
                    "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
                    "content-encoding" => encoding = v.to_ascii_lowercase(),
                    _ => {}
                }
            }
        }
        let mut body_bytes: Vec<u8> = raw.split_off(header_end);
        if chunked {
            loop {
                if let Some(decoded) = decode_chunked(&body_bytes) {
                    body_bytes = decoded;
                    break;
                }
                match stream.read(&mut buf) {
                    Ok(0) => {
                        return Err(
                            "peer closed connection without sending complete message body".into(),
                        );
                    }
                    Ok(n) => body_bytes.extend_from_slice(&buf[..n]),
                    Err(e) => return Err(transport_text(&e)),
                }
            }
        } else if let Some(len) = content_length {
            while body_bytes.len() < len {
                match stream.read(&mut buf) {
                    Ok(0) => {
                        return Err(
                            "peer closed connection without sending complete message body".into(),
                        );
                    }
                    Ok(n) => body_bytes.extend_from_slice(&buf[..n]),
                    Err(e) => return Err(transport_text(&e)),
                }
            }
            body_bytes.truncate(len);
        } else {
            loop {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => body_bytes.extend_from_slice(&buf[..n]),
                    Err(e) => return Err(transport_text(&e)),
                }
            }
        }
        let decoded = match encoding.as_str() {
            "gzip" => {
                let mut out = Vec::new();
                flate2::read::GzDecoder::new(&body_bytes[..])
                    .read_to_end(&mut out)
                    .map_err(|_| {
                        "Error -3 while decompressing data: incorrect header check".to_string()
                    })?;
                out
            }
            "deflate" => {
                let mut out = Vec::new();
                flate2::read::ZlibDecoder::new(&body_bytes[..])
                    .read_to_end(&mut out)
                    .map_err(|_| {
                        "Error -3 while decompressing data: incorrect header check".to_string()
                    })?;
                out
            }
            _ => body_bytes,
        };
        // httpx Response.text: charset from content-type else utf-8 with
        // replacement. Non-utf8 charsets are a known gap.
        Ok((status, String::from_utf8_lossy(&decoded).into_owned()))
    }
}

fn transport_text(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        TimedOut | WouldBlock => "The read operation timed out".to_string(),
        ConnectionReset | BrokenPipe | ConnectionAborted => {
            "Server disconnected without sending a response.".to_string()
        }
        _ => format!("{e}"),
    }
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Some(body) once the terminal 0-chunk (and trailers) arrived.
fn decode_chunked(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0;
    loop {
        let line_end = find_subslice(&data[pos..], b"\r\n")? + pos;
        let size_str = std::str::from_utf8(&data[pos..line_end]).ok()?;
        let size = usize::from_str_radix(size_str.split(';').next()?.trim(), 16).ok()?;
        pos = line_end + 2;
        if size == 0 {
            if data.len() >= pos + 2 && &data[pos..pos + 2] == b"\r\n" {
                return Some(out);
            }
            if find_subslice(&data[pos..], b"\r\n\r\n").is_some() {
                return Some(out);
            }
            return None;
        }
        if data.len() < pos + size + 2 {
            return None;
        }
        out.extend_from_slice(&data[pos..pos + size]);
        pos += size + 2;
    }
}

/// (Host header, connect host, port, path prefix). Err text mirrors
/// httpx UnsupportedProtocol / missing-protocol TransportErrors.
fn parse_base_url(base: &str) -> Result<(String, String, u16, String), String> {
    let Some((scheme, rest)) = base.split_once("://") else {
        return Err("Request URL is missing an 'http://' or 'https://' protocol.".to_string());
    };
    if scheme != "http" {
        // https included: std has no TLS (see module doc).
        return Err(format!(
            "Request URL has an unsupported protocol '{scheme}://'."
        ));
    }
    let (authority, prefix) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let Some((h, tail)) = stripped.split_once(']') else {
            return Err("Invalid IPv6 URL".to_string());
        };
        let port = tail
            .strip_prefix(':')
            .and_then(|p| p.parse().ok())
            .unwrap_or(80);
        (h.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        match p.parse::<u16>() {
            Ok(port) => (h.to_string(), port),
            Err(_) => (authority.to_string(), 80),
        }
    } else {
        (authority.to_string(), 80)
    };
    if host.is_empty() {
        return Err("Request URL is missing an 'http://' or 'https://' protocol.".into());
    }
    Ok((authority.to_string(), host, port, prefix.to_string()))
}

impl Provider for OllamaProvider {
    fn name(&self) -> &str {
        "ollama"
    }
    fn max_source_chars(&self) -> usize {
        3000
    }

    fn translate(
        &self,
        text: &str,
        source_lang: &str,
        target_lang: &str,
        strict: bool,
    ) -> Result<String, ProviderError> {
        let prompt = build_prompt(text, source_lang, target_lang, strict);
        let payload = json!({
            "model": self.model,
            "messages": [{"role": "user", "content": prompt}],
            "stream": false,
            "keep_alive": -1,
            "options": {
                "temperature": 0,
                "top_p": 1.0,
                "repeat_penalty": 1.0,
                "num_ctx": 2048,
            },
        });

        let mut attempt: i64 = 0;
        loop {
            attempt += 1;
            let (status, body) = match self.post_chat(&payload) {
                Ok(pair) => pair,
                Err(exc) => {
                    self.pause_or_raise(
                        attempt,
                        format!("gagal menghubungi Ollama di {}: {exc}", self.base_url),
                    )?;
                    continue;
                }
            };
            if status == 404 {
                return Err(ProviderError(format!(
                    "model '{}' tidak ditemukan di Ollama; jalankan: ollama pull {}",
                    self.model, self.model
                )));
            }
            if status == 429 || status >= 500 {
                self.pause_or_raise(
                    attempt,
                    format!(
                        "Ollama HTTP {status} setelah {attempt} percobaan: {}",
                        short_body(&body)
                    ),
                )?;
                continue;
            }
            if status >= 400 {
                return Err(ProviderError(format!(
                    "Ollama HTTP {status}: {}",
                    short_body(&body)
                )));
            }
            let content = json_loads_py(&body)
                .and_then(|data| py_get(&data, "message").cloned())
                .and_then(|message| py_get(&message, "content").cloned());
            let content = match content {
                Ok(content) => content,
                Err(exc) => {
                    self.pause_or_raise(attempt, format!("respons Ollama tidak valid: {exc}"))?;
                    continue;
                }
            };
            let Some(text) = content.as_str() else {
                self.pause_or_raise(attempt, "respons Ollama kosong".to_string())?;
                continue;
            };
            let stripped = py_strip(text);
            if stripped.is_empty() {
                self.pause_or_raise(attempt, "respons Ollama kosong".to_string())?;
                continue;
            }
            return Ok(stripped.to_string());
        }
    }
}

/// gt.providers.make_provider. Python raises ValueError for unknown
/// names; OllamaProvider construction can raise httpx.InvalidURL for
/// malformed base_url (e.g. "::bad") — mirrored for observed cases.
pub fn make_provider(
    name: &str,
    model: &str,
    base_url: &str,
    timeout: f64,
) -> GtResult<Box<dyn Provider>> {
    match name {
        "fake" => Ok(Box::new(FakeProvider)),
        "ollama" => {
            if base_url.starts_with(':') {
                return Err(GtError::new(
                    "Relative URLs cannot have a path starting with ':'",
                ));
            }
            Ok(Box::new(OllamaProvider::new(model, base_url, timeout)))
        }
        _ => Err(GtError::new(format!("provider tidak dikenal: {name}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert!(p.contains("professional ja (ja) to Indonesian (id)"));
        assert!(p.contains("IMPORTANT: Keep every placeholder"));
    }

    #[test]
    fn fake_and_factory() {
        let p = make_provider("fake", "m", "http://x", 1.0).unwrap();
        assert_eq!(p.name(), "fake");
        assert_eq!(p.max_source_chars(), 0);
        assert_eq!(p.translate("hi", "en", "id", false).unwrap(), "[ID] hi");
        assert_eq!(
            make_provider("nope", "m", "http://x", 1.0).err().unwrap().0,
            "provider tidak dikenal: nope"
        );
        let o = make_provider("ollama", "m", "http://127.0.0.1:11434///", 1.0).unwrap();
        assert_eq!(o.max_source_chars(), 3000);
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
    fn ollama_ok_and_request_shape() {
        let (url, handle) = serve(vec![(
            200,
            "{\"message\":{\"content\":\"  halo  \"}}".into(),
        )]);
        let p = OllamaProvider::with_options("translategemma:4b", &url, 5.0, 0, 0.0);
        assert_eq!(
            p.translate("Halo {0} é", "en", "id", false).unwrap(),
            "halo"
        );
        let reqs = handle.join().unwrap();
        assert!(reqs[0].starts_with("POST /api/chat HTTP/1.1\r\n"));
        assert!(reqs[0].contains("\"stream\":false,\"keep_alive\":-1"));
        assert!(reqs[0].contains("\"temperature\":0,\"top_p\":1.0"));
        assert!(reqs[0].contains("Halo {0} é"));
    }

    #[test]
    fn ollama_errors() {
        let cases: Vec<((u16, String), &str)> = vec![
            (
                (404, "{\"error\":\"x\"}".into()),
                "model 'translategemma:4b' tidak ditemukan di Ollama; jalankan: ollama pull translategemma:4b",
            ),
            (
                (400, "bad   request\n here".into()),
                "Ollama HTTP 400: bad request here",
            ),
            (
                (500, "oops".into()),
                "Ollama HTTP 500 setelah 1 percobaan: oops",
            ),
            (
                (200, "not json".into()),
                "respons Ollama tidak valid: Expecting value: line 1 column 1 (char 0)",
            ),
            (
                (200, "{\"message\":{}}".into()),
                "respons Ollama tidak valid: 'content'",
            ),
            (
                (200, "{\"message\":{\"content\":5}}".into()),
                "respons Ollama kosong",
            ),
            (
                (200, "[]".into()),
                "respons Ollama tidak valid: list indices must be integers or slices, not str",
            ),
        ];
        for ((status, body), expected) in cases {
            let (url, handle) = serve(vec![(status, body)]);
            let p = OllamaProvider::with_options("translategemma:4b", &url, 5.0, 0, 0.0);
            assert_eq!(
                p.translate("hi", "en", "id", false).unwrap_err().0,
                expected
            );
            handle.join().unwrap();
        }
    }

    #[test]
    fn ollama_retry_then_ok() {
        let (url, handle) = serve(vec![
            (500, "oops".into()),
            (200, "{\"message\":{\"content\":\"ok\"}}".into()),
        ]);
        let p = OllamaProvider::with_options("m", &url, 5.0, 1, 0.0);
        assert_eq!(p.translate("hi", "en", "id", false).unwrap(), "ok");
        assert_eq!(handle.join().unwrap().len(), 2);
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

    #[test]
    fn ollama_connect_refused() {
        let p = OllamaProvider::with_options("m", "http://127.0.0.1:9", 2.0, 0, 0.0);
        assert_eq!(
            p.translate("hi", "en", "id", false).unwrap_err().0,
            "gagal menghubungi Ollama di http://127.0.0.1:9: All connection attempts failed"
        );
        let p = OllamaProvider::with_options("m", "ftp://127.0.0.1:9", 2.0, 0, 0.0);
        assert_eq!(
            p.translate("hi", "en", "id", false).unwrap_err().0,
            "gagal menghubungi Ollama di ftp://127.0.0.1:9: Request URL has an unsupported protocol 'ftp://'."
        );
    }
}
