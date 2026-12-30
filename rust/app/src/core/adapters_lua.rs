//! Adapter Lua string tables (`strings.lua` gaya DST / localization Balatro).
//! Lexer bekerja di byte dan menyimpan span byte tiap token; parser toleran
//! hanya mengambil tabel string di kedalaman blok 0. Apply hanya mengganti
//! span literal string, byte lain (BOM, CRLF, komentar, spasi) identik.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::adapters_base::*;
use super::types::{GtError, GtResult, StrMap, Unit};

pub const ADAPTER_ID: &str = "lua";

// ---------- lexer ----------

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Name(String),
    Str { bytes: Vec<u8>, quote: Option<u8> },
    Number(String),
    Punct(&'static str),
}

#[derive(Debug, Clone)]
struct Token {
    kind: Kind,
    start: usize,
    end: usize,
    line: usize,
}

fn hex_val(b: u8) -> Option<u32> {
    match b {
        b'0'..=b'9' => Some((b - b'0') as u32),
        b'a'..=b'f' => Some((b - b'a' + 10) as u32),
        b'A'..=b'F' => Some((b - b'A' + 10) as u32),
        _ => None,
    }
}

fn count_newlines(s: &[u8]) -> usize {
    let mut n = 0usize;
    let mut i = 0usize;
    while i < s.len() {
        match s[i] {
            b'\n' => {
                n += 1;
                i += 1;
            }
            b'\r' => {
                n += 1;
                i += 1;
                if s.get(i) == Some(&b'\n') {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    n
}

struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> Lexer<'a> {
    fn long_bracket_level(&self, at: usize) -> Option<usize> {
        if self.src.get(at) != Some(&b'[') {
            return None;
        }
        let mut i = at + 1;
        let mut level = 0usize;
        while self.src.get(i) == Some(&b'=') {
            level += 1;
            i += 1;
        }
        if self.src.get(i) == Some(&b'[') {
            Some(level)
        } else {
            None
        }
    }

    fn find_long_close(&self, from: usize, level: usize) -> Option<usize> {
        let mut i = from;
        while i < self.src.len() {
            if self.src[i] == b']' {
                let mut j = i + 1;
                let mut eq = 0usize;
                while j < self.src.len() && self.src[j] == b'=' && eq < level {
                    j += 1;
                    eq += 1;
                }
                if eq == level && self.src.get(j) == Some(&b']') {
                    return Some(j + 1);
                }
            }
            i += 1;
        }
        None
    }

    fn skip_ws_and_comments(&mut self) -> GtResult<()> {
        loop {
            while self.pos < self.src.len() {
                match self.src[self.pos] {
                    b' ' | b'\t' | 0x0b | 0x0c => self.pos += 1,
                    b'\n' => {
                        self.pos += 1;
                        self.line += 1;
                    }
                    b'\r' => {
                        self.pos += 1;
                        if self.src.get(self.pos) == Some(&b'\n') {
                            self.pos += 1;
                        }
                        self.line += 1;
                    }
                    _ => break,
                }
            }
            if self.pos + 1 < self.src.len()
                && self.src[self.pos] == b'-'
                && self.src[self.pos + 1] == b'-'
            {
                let start_line = self.line;
                self.pos += 2;
                if let Some(level) = self.long_bracket_level(self.pos) {
                    let open_end = self.pos + level + 2;
                    if let Some(end) = self.find_long_close(open_end, level) {
                        self.line += count_newlines(&self.src[self.pos..end]);
                        self.pos = end;
                    } else {
                        return Err(GtError::new(format!(
                            "baris {start_line}: komentar panjang tidak tertutup"
                        )));
                    }
                } else {
                    while self.pos < self.src.len()
                        && self.src[self.pos] != b'\n'
                        && self.src[self.pos] != b'\r'
                    {
                        self.pos += 1;
                    }
                }
                continue;
            }
            return Ok(());
        }
    }

    fn long_string(&mut self) -> GtResult<Vec<u8>> {
        let start_line = self.line;
        let level = self.long_bracket_level(self.pos).unwrap_or(0);
        self.pos += level + 2;
        let content_start = self.pos;
        let Some(end) = self.find_long_close(content_start, level) else {
            return Err(GtError::new(format!(
                "baris {start_line}: string panjang tidak tertutup"
            )));
        };
        let close_start = end - (level + 2);
        let mut body = &self.src[content_start..close_start];
        if body.starts_with(b"\r\n") || body.starts_with(b"\n\r") {
            body = &body[2..];
        } else if body.starts_with(b"\n") || body.starts_with(b"\r") {
            body = &body[1..];
        }
        let bytes = body.to_vec();
        self.line += count_newlines(&self.src[content_start..end]);
        self.pos = end;
        Ok(bytes)
    }

    fn short_string(&mut self, quote: u8) -> GtResult<Vec<u8>> {
        let start_line = self.line;
        self.pos += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            if self.pos >= self.src.len() {
                return Err(GtError::new(format!(
                    "baris {start_line}: string tidak tertutup"
                )));
            }
            let b = self.src[self.pos];
            if b == quote {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\n' || b == b'\r' {
                return Err(GtError::new(format!(
                    "baris {}: newline mentah di dalam string",
                    self.line
                )));
            }
            if b != b'\\' {
                out.push(b);
                self.pos += 1;
                continue;
            }
            self.pos += 1;
            if self.pos >= self.src.len() {
                return Err(GtError::new(format!(
                    "baris {start_line}: string tidak tertutup"
                )));
            }
            let e = self.src[self.pos];
            match e {
                b'a' => {
                    out.push(7);
                    self.pos += 1;
                }
                b'b' => {
                    out.push(8);
                    self.pos += 1;
                }
                b'f' => {
                    out.push(12);
                    self.pos += 1;
                }
                b'n' => {
                    out.push(10);
                    self.pos += 1;
                }
                b'r' => {
                    out.push(13);
                    self.pos += 1;
                }
                b't' => {
                    out.push(9);
                    self.pos += 1;
                }
                b'v' => {
                    out.push(11);
                    self.pos += 1;
                }
                b'\\' => {
                    out.push(b'\\');
                    self.pos += 1;
                }
                b'"' => {
                    out.push(b'"');
                    self.pos += 1;
                }
                b'\'' => {
                    out.push(b'\'');
                    self.pos += 1;
                }
                b'\n' | b'\r' => {
                    out.push(b'\n');
                    if e == b'\r' && self.src.get(self.pos + 1) == Some(&b'\n') {
                        self.pos += 2;
                    } else if e == b'\n' && self.src.get(self.pos + 1) == Some(&b'\r') {
                        self.pos += 2;
                    } else {
                        self.pos += 1;
                    }
                    self.line += 1;
                }
                b'z' => {
                    self.pos += 1;
                    while self.pos < self.src.len() {
                        match self.src[self.pos] {
                            b' ' | b'\t' | 0x0b | 0x0c => self.pos += 1,
                            b'\n' => {
                                self.pos += 1;
                                self.line += 1;
                            }
                            b'\r' => {
                                self.pos += 1;
                                if self.src.get(self.pos) == Some(&b'\n') {
                                    self.pos += 1;
                                }
                                self.line += 1;
                            }
                            _ => break,
                        }
                    }
                }
                b'x' => {
                    self.pos += 1;
                    let mut val = 0u32;
                    let mut ok = true;
                    for _ in 0..2 {
                        match self.src.get(self.pos).copied().and_then(hex_val) {
                            Some(d) => {
                                val = val * 16 + d;
                                self.pos += 1;
                            }
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if ok {
                        out.push(val as u8);
                    }
                }
                b'0'..=b'9' => {
                    let mut val = 0u32;
                    let mut count = 0;
                    while count < 3 {
                        match self.src.get(self.pos) {
                            Some(&d) if d.is_ascii_digit() => {
                                val = val * 10 + (d - b'0') as u32;
                                self.pos += 1;
                                count += 1;
                            }
                            _ => break,
                        }
                    }
                    out.push(val.min(255) as u8);
                }
                b'u' => {
                    self.pos += 1;
                    if self.src.get(self.pos) == Some(&b'{') {
                        self.pos += 1;
                        let mut val: u32 = 0;
                        let mut any = false;
                        let mut valid = true;
                        while let Some(&d) = self.src.get(self.pos) {
                            if d == b'}' {
                                self.pos += 1;
                                break;
                            }
                            match hex_val(d) {
                                Some(h) => {
                                    any = true;
                                    val = val.saturating_mul(16).saturating_add(h);
                                    if val > 0x10ffff {
                                        valid = false;
                                    }
                                    self.pos += 1;
                                }
                                None => {
                                    valid = false;
                                    self.pos += 1;
                                    break;
                                }
                            }
                        }
                        if valid && any {
                            if let Some(ch) = char::from_u32(val) {
                                let mut buf = [0u8; 4];
                                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                            }
                        }
                    }
                }
                other => {
                    // Escape tak dikenal: toleran, pakai karakternya.
                    out.push(other);
                    self.pos += 1;
                }
            }
        }
    }

    fn name(&mut self) -> Kind {
        let start = self.pos;
        self.pos += 1;
        while self.pos < self.src.len()
            && (self.src[self.pos].is_ascii_alphanumeric() || self.src[self.pos] == b'_')
        {
            self.pos += 1;
        }
        Kind::Name(String::from_utf8_lossy(&self.src[start..self.pos]).into_owned())
    }

    fn number(&mut self) -> Kind {
        let start = self.pos;
        if self.src[self.pos] == b'0'
            && matches!(self.src.get(self.pos + 1).copied(), Some(b'x' | b'X'))
        {
            self.pos += 2;
            while self.pos < self.src.len()
                && (self.src[self.pos].is_ascii_hexdigit() || self.src[self.pos] == b'.')
            {
                self.pos += 1;
            }
            if matches!(self.src.get(self.pos).copied(), Some(b'p' | b'P')) {
                self.pos += 1;
                if matches!(self.src.get(self.pos).copied(), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                while self.pos < self.src.len() && self.src[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            }
        } else {
            while self.pos < self.src.len() && self.src[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if self.src.get(self.pos) == Some(&b'.') && self.src.get(self.pos + 1) != Some(&b'.') {
                self.pos += 1;
                while self.pos < self.src.len() && self.src[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            }
            if matches!(self.src.get(self.pos).copied(), Some(b'e' | b'E')) {
                self.pos += 1;
                if matches!(self.src.get(self.pos).copied(), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                while self.pos < self.src.len() && self.src[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            }
        }
        Kind::Number(String::from_utf8_lossy(&self.src[start..self.pos]).into_owned())
    }

    fn punct(&mut self) -> Kind {
        for op in [
            "...", "..", "==", "~=", "<=", ">=", "::", "//", "<<", ">>",
        ] {
            if self.src[self.pos..].starts_with(op.as_bytes()) {
                self.pos += op.len();
                return Kind::Punct(op);
            }
        }
        let b = self.src[self.pos];
        self.pos += 1;
        Kind::Punct(match b {
            b'+' => "+",
            b'-' => "-",
            b'*' => "*",
            b'/' => "/",
            b'%' => "%",
            b'^' => "^",
            b'#' => "#",
            b'&' => "&",
            b'~' => "~",
            b'|' => "|",
            b'<' => "<",
            b'>' => ">",
            b'=' => "=",
            b'(' => "(",
            b')' => ")",
            b'{' => "{",
            b'}' => "}",
            b'[' => "[",
            b']' => "]",
            b';' => ";",
            b':' => ":",
            b',' => ",",
            b'.' => ".",
            _ => "?",
        })
    }
}

fn lex(raw: &[u8]) -> GtResult<Vec<Token>> {
    let mut pos = 0usize;
    if raw.starts_with(&[0xef, 0xbb, 0xbf]) {
        pos = 3;
    }
    let mut lx = Lexer {
        src: raw,
        pos,
        line: 1,
    };
    let mut out = Vec::new();
    loop {
        lx.skip_ws_and_comments()?;
        if lx.pos >= lx.src.len() {
            break;
        }
        let start = lx.pos;
        let line = lx.line;
        let b = lx.src[lx.pos];
        let kind = if b == b'"' || b == b'\'' {
            let bytes = lx.short_string(b)?;
            Kind::Str {
                bytes,
                quote: Some(b),
            }
        } else if b == b'[' && lx.long_bracket_level(lx.pos).is_some() {
            let bytes = lx.long_string()?;
            Kind::Str { bytes, quote: None }
        } else if b.is_ascii_alphabetic() || b == b'_' {
            lx.name()
        } else if b.is_ascii_digit()
            || (b == b'.' && lx.src.get(lx.pos + 1).map_or(false, |c| c.is_ascii_digit()))
        {
            lx.number()
        } else {
            lx.punct()
        };
        out.push(Token {
            kind,
            start,
            end: lx.pos,
            line,
        });
    }
    Ok(out)
}

// ---------- parser ----------

#[derive(Debug, Clone)]
struct RawEntry {
    uid: String,
    bytes: Vec<u8>,
    start: usize,
    end: usize,
    quote: Option<u8>,
}

#[derive(Debug, Clone)]
struct Entry {
    uid: String,
    text: String,
    start: usize,
    end: usize,
    quote: Option<u8>,
}

fn is_lua_keyword(name: &str) -> bool {
    matches!(
        name,
        "and"
            | "break"
            | "do"
            | "else"
            | "elseif"
            | "end"
            | "false"
            | "for"
            | "function"
            | "goto"
            | "if"
            | "in"
            | "local"
            | "nil"
            | "not"
            | "or"
            | "repeat"
            | "return"
            | "then"
            | "true"
            | "until"
            | "while"
    )
}

fn join(prefix: &str, seg: &str) -> String {
    if prefix.is_empty() {
        seg.to_string()
    } else {
        format!("{prefix}.{seg}")
    }
}

struct Parser<'a> {
    toks: &'a [Token],
    pos: usize,
    entries: Vec<RawEntry>,
    table_depth: usize,
}

impl<'a> Parser<'a> {
    fn name_at(&self, idx: usize) -> Option<&str> {
        match self.toks.get(idx).map(|t| &t.kind) {
            Some(Kind::Name(n)) => Some(n.as_str()),
            _ => None,
        }
    }

    fn is_punct_at(&self, idx: usize, p: &str) -> bool {
        if let Some(t) = self.toks.get(idx) {
            if let Kind::Punct(s) = &t.kind {
                return *s == p;
            }
        }
        false
    }

    fn is_punct(&self, p: &str) -> bool {
        self.is_punct_at(self.pos, p)
    }

    fn parse_chunk(&mut self) {
        let mut depth: usize = 0;
        let mut nest: usize = 0;
        // true = blok while/for yang belum memakai `do`-nya.
        let mut stack: Vec<bool> = Vec::new();
        while self.pos < self.toks.len() {
            if depth == 0 && nest == 0 {
                if let Some(name) = self.name_at(self.pos).map(|s| s.to_string()) {
                    match name.as_str() {
                        "local" => {
                            self.skip_local();
                            continue;
                        }
                        "return" => {
                            self.handle_return();
                            continue;
                        }
                        _ => {
                            if let Some(path) = self.assignment_path() {
                                self.parse_assignment(&path);
                                continue;
                            }
                        }
                    }
                }
            }
            if let Kind::Punct(p) = &self.toks[self.pos].kind {
                match *p {
                    "(" | "[" | "{" => nest += 1,
                    ")" | "]" | "}" => nest = nest.saturating_sub(1),
                    _ => {}
                }
            }
            if let Some(name) = self.name_at(self.pos).map(|s| s.to_string()) {
                match name.as_str() {
                    "function" | "if" | "repeat" => {
                        depth += 1;
                        stack.push(false);
                    }
                    "while" | "for" => {
                        depth += 1;
                        stack.push(true);
                    }
                    "do" => {
                        if stack.last() == Some(&true) {
                            if let Some(last) = stack.last_mut() {
                                *last = false;
                            }
                        } else {
                            depth += 1;
                            stack.push(false);
                        }
                    }
                    "end" | "until" => {
                        if depth > 0 {
                            depth -= 1;
                            stack.pop();
                        }
                    }
                    _ => {}
                }
            }
            self.pos += 1;
        }
    }

    fn skip_local(&mut self) {
        self.pos += 1; // local
        if self.name_at(self.pos) == Some("function") {
            // Biarkan `function` diproses loop utama agar kedalaman blok benar.
            return;
        }
        let start_line = self
            .toks
            .get(self.pos.saturating_sub(1))
            .map(|t| t.line)
            .unwrap_or(0);
        let mut paren = 0i32;
        while self.pos < self.toks.len() {
            let line = self.toks[self.pos].line;
            if line > start_line && paren == 0 {
                return;
            }
            let punct = match &self.toks[self.pos].kind {
                Kind::Punct(p) => Some(*p),
                _ => None,
            };
            if let Some(p) = punct {
                match p {
                    "(" | "[" | "{" => paren += 1,
                    ")" | "]" | "}" => paren -= 1,
                    "=" if paren == 0 => {
                        self.pos += 1;
                        if self.name_at(self.pos) == Some("function") {
                            self.skip_function();
                        } else {
                            self.skip_expr(true);
                        }
                        return;
                    }
                    ";" if paren == 0 => {
                        self.pos += 1;
                        return;
                    }
                    _ => {}
                }
            }
            self.pos += 1;
        }
    }

    fn handle_return(&mut self) {
        self.pos += 1; // return
        if self.is_punct("{") {
            self.parse_table_value("");
            return;
        }
        self.skip_expr(true);
    }

    fn assignment_path(&self) -> Option<String> {
        let first = self.name_at(self.pos)?;
        if is_lua_keyword(first) {
            return None;
        }
        let mut path = first.to_string();
        let mut idx = self.pos + 1;
        while self.is_punct_at(idx, ".") {
            let seg = self.name_at(idx + 1)?;
            path.push('.');
            path.push_str(seg);
            idx += 2;
        }
        if self.is_punct_at(idx, "=") {
            Some(path)
        } else {
            None
        }
    }

    fn parse_assignment(&mut self, path: &str) {
        while self.pos < self.toks.len() {
            let is_eq = self.is_punct("=");
            self.pos += 1;
            if is_eq {
                break;
            }
        }
        self.parse_value(path, true);
    }

    /// Lewati expression sampai `,`/`;`/`}` pada kedalaman kurung yang sama.
    /// `top` = statement tingkat atas, berhenti juga saat ganti baris.
    fn skip_expr(&mut self, top: bool) {
        let start_line = match self.toks.get(self.pos) {
            Some(t) => t.line,
            None => return,
        };
        let mut depth = 0i32;
        let mut block: usize = 0;
        while self.pos < self.toks.len() {
            let line = self.toks[self.pos].line;
            if depth == 0 && block == 0 && line > start_line && (top || self.field_start_at(self.pos)) {
                return;
            }
            if let Some(name) = self.name_at(self.pos).map(|s| s.to_string()) {
                if matches!(name.as_str(), "function" | "if" | "repeat" | "while" | "for") {
                    block += 1;
                } else if name == "end" || name == "until" {
                    block = block.saturating_sub(1);
                }
            }
            let punct = match &self.toks[self.pos].kind {
                Kind::Punct(p) => Some(*p),
                _ => None,
            };
            if let Some(p) = punct {
                match p {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => {
                        if depth == 0 {
                            return;
                        }
                        depth -= 1;
                    }
                    "," | ";" if depth == 0 && block == 0 => {
                        if top {
                            self.pos += 1;
                        }
                        return;
                    }
                    _ => {}
                }
            }
            self.pos += 1;
        }
    }

    fn field_start_at(&self, idx: usize) -> bool {
        if self.is_punct_at(idx, "[") {
            return true;
        }
        self.name_at(idx).is_some() && self.is_punct_at(idx + 1, "=")
    }

    /// Lewati seluruh body `function ... end` (token saat ini = `function`).
    fn skip_function(&mut self) {
        let mut depth: usize = 0;
        let mut stack: Vec<bool> = Vec::new();
        while self.pos < self.toks.len() {
            if let Some(name) = self.name_at(self.pos).map(|s| s.to_string()) {
                match name.as_str() {
                    "function" | "if" | "repeat" => {
                        depth += 1;
                        stack.push(false);
                    }
                    "while" | "for" => {
                        depth += 1;
                        stack.push(true);
                    }
                    "do" => {
                        if stack.last() == Some(&true) {
                            if let Some(last) = stack.last_mut() {
                                *last = false;
                            }
                        } else {
                            depth += 1;
                            stack.push(false);
                        }
                    }
                    "end" | "until" => {
                        if depth > 0 {
                            depth -= 1;
                            stack.pop();
                            if depth == 0 {
                                self.pos += 1;
                                return;
                            }
                        }
                    }
                    _ => {}
                }
            }
            self.pos += 1;
        }
    }

    fn parse_value(&mut self, prefix: &str, top: bool) {
        let Some(tok) = self.toks.get(self.pos).cloned() else {
            return;
        };
        match &tok.kind {
            Kind::Punct(p) if *p == "{" => {
                self.parse_table_value(prefix);
            }
            Kind::Name(n) if n == "function" => {
                self.skip_function();
            }
            Kind::Str { bytes, quote } => {
                let next_idx = self.pos + 1;
                let next_ok = match self.toks.get(next_idx) {
                    None => true,
                    Some(nt) => match &nt.kind {
                        Kind::Punct(p) if *p == "," || *p == ";" || *p == "}" => true,
                        _ => {
                            nt.line > tok.line && (top || self.field_start_at(next_idx))
                        }
                    },
                };
                if next_ok {
                    if !prefix.is_empty() {
                        self.entries.push(RawEntry {
                            uid: prefix.to_string(),
                            bytes: bytes.clone(),
                            start: tok.start,
                            end: tok.end,
                            quote: *quote,
                        });
                    }
                    self.pos += 1;
                } else {
                    self.skip_expr(top);
                }
            }
            _ => {
                self.skip_expr(top);
            }
        }
    }

    fn parse_table_value(&mut self, prefix: &str) {
        if self.table_depth >= 200 {
            self.skip_balanced_braces();
            return;
        }
        self.table_depth += 1;
        self.parse_table(prefix);
        self.table_depth -= 1;
    }

    /// Lewati `{ ... }` seimbang (token saat ini = `{`).
    fn skip_balanced_braces(&mut self) {
        let mut depth = 0i32;
        while self.pos < self.toks.len() {
            let punct = match &self.toks[self.pos].kind {
                Kind::Punct(p) => Some(*p),
                _ => None,
            };
            if let Some(p) = punct {
                match p {
                    "{" => depth += 1,
                    "}" => {
                        depth -= 1;
                        if depth <= 0 {
                            self.pos += 1;
                            return;
                        }
                    }
                    _ => {}
                }
            }
            self.pos += 1;
        }
    }

    fn parse_table(&mut self, prefix: &str) {
        self.pos += 1; // '{'
        let mut index: usize = 0;
        loop {
            if self.pos >= self.toks.len() {
                return;
            }
            if self.is_punct("}") {
                self.pos += 1;
                return;
            }
            if self.is_punct(",") || self.is_punct(";") {
                self.pos += 1;
                continue;
            }
            if self.is_punct("[") {
                self.parse_keyed_field(prefix);
            } else if let Some(name) = self.name_at(self.pos).map(|s| s.to_string()) {
                if self.is_punct_at(self.pos + 1, "=") {
                    self.pos += 2;
                    let child = join(prefix, &name);
                    self.parse_value(&child, false);
                } else {
                    index += 1;
                    let child = join(prefix, &(index.to_string()));
                    self.parse_value(&child, false);
                }
            } else {
                index += 1;
                let child = join(prefix, &(index.to_string()));
                self.parse_value(&child, false);
            }
            if self.is_punct(",") || self.is_punct(";") {
                self.pos += 1;
                continue;
            }
            if self.is_punct("}") {
                self.pos += 1;
                return;
            }
            if self.pos >= self.toks.len() {
                return;
            }
            if self.field_start_at(self.pos) {
                continue;
            }
            // Token tak terduga: lewati satu agar tidak loop.
            self.pos += 1;
        }
    }

    fn parse_keyed_field(&mut self, prefix: &str) {
        self.pos += 1; // '['
        let expr_start = self.pos;
        let mut depth = 1i32;
        while self.pos < self.toks.len() {
            let punct = match &self.toks[self.pos].kind {
                Kind::Punct(p) => Some(*p),
                _ => None,
            };
            if let Some(p) = punct {
                match p {
                    "[" | "(" | "{" => {
                        depth += 1;
                        self.pos += 1;
                        continue;
                    }
                    "]" | ")" | "}" => {
                        depth -= 1;
                        if depth <= 0 {
                            break;
                        }
                        self.pos += 1;
                        continue;
                    }
                    _ => {}
                }
            }
            self.pos += 1;
        }
        let expr_end = self.pos;
        if self.is_punct("]") {
            self.pos += 1;
        }
        let key = self.key_segment(&self.toks[expr_start..expr_end]);
        if self.is_punct("=") {
            self.pos += 1;
            match key {
                Some(seg) => {
                    let child = join(prefix, &seg);
                    self.parse_value(&child, false);
                }
                None => self.skip_expr(false),
            }
        }
    }

    fn key_segment(&self, toks: &[Token]) -> Option<String> {
        match toks {
            [t] => match &t.kind {
                Kind::Str { bytes, .. } => std::str::from_utf8(bytes).ok().map(|s| s.to_string()),
                Kind::Number(n) if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) => {
                    Some(n.clone())
                }
                _ => None,
            },
            [minus, t] if matches!(&minus.kind, Kind::Punct(p) if *p == "-") => match &t.kind {
                Kind::Number(n) if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) => {
                    Some(format!("-{n}"))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

fn finalize(raw: Vec<RawEntry>, skip_reserved: bool) -> Vec<Entry> {
    // uid ganda: yang terakhir menang dan menempati posisi span terakhir.
    let mut last_index: HashMap<String, usize> = HashMap::new();
    for (i, e) in raw.iter().enumerate() {
        last_index.insert(e.uid.clone(), i);
    }
    let mut out = Vec::new();
    for (i, e) in raw.into_iter().enumerate() {
        if last_index.get(&e.uid) != Some(&i) {
            continue;
        }
        if skip_reserved && (e.bytes.first() == Some(&238) || e.bytes.first() == Some(&239)) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&e.bytes) else {
            continue;
        };
        out.push(Entry {
            uid: e.uid,
            text: text.to_string(),
            start: e.start,
            end: e.end,
            quote: e.quote,
        });
    }
    out
}

fn parse_entries(raw: &[u8], path: Option<&Path>, skip_reserved: bool) -> GtResult<Vec<Entry>> {
    if raw.len() >= 2 && (raw[..2] == [0xff, 0xfe] || raw[..2] == [0xfe, 0xff]) {
        let msg = match path {
            Some(p) => format!(
                "{}: UTF-16 tidak didukung; konversi file ke UTF-8",
                p.display()
            ),
            None => "UTF-16 tidak didukung; konversi file ke UTF-8".to_string(),
        };
        return Err(GtError::new(msg));
    }
    let toks = lex(raw).map_err(|e| match path {
        Some(p) => GtError::new(format!("{}: {}", p.display(), e.0)),
        None => e,
    })?;
    let mut parser = Parser {
        toks: &toks,
        pos: 0,
        entries: Vec::new(),
        table_depth: 0,
    };
    parser.parse_chunk();
    Ok(finalize(parser.entries, skip_reserved))
}

fn entries_to_units(entries: Vec<Entry>) -> Vec<Unit> {
    entries
        .into_iter()
        .map(|e| {
            let mut unit = Unit::new(e.uid, e.text);
            unit.kind = ADAPTER_ID.into();
            unit
        })
        .collect()
}

// ---------- adapter ----------

pub fn scan(root: &Path) -> GtResult<Vec<PathBuf>> {
    let root = py_path(root);
    let found: Vec<PathBuf> = rglob_suffixes(&root, &[".lua"])
        .into_iter()
        .filter(|p| !in_skip_dir(&root, p))
        .filter(|p| {
            !p.file_name()
                .map(|n| n.to_string_lossy().ends_with(".translated.lua"))
                .unwrap_or(false)
        })
        .collect();
    Ok(sorted_set(found))
}

pub fn extract(path: &Path) -> GtResult<Vec<Unit>> {
    let path = py_path(path);
    let raw = read_file(&path)?;
    let entries = parse_entries(&raw, Some(path.as_path()), true)?;
    Ok(entries_to_units(entries))
}

pub(crate) fn extract_bytes(raw: &[u8]) -> GtResult<Vec<Unit>> {
    let entries = parse_entries(raw, None, true)?;
    Ok(entries_to_units(entries))
}

fn encode_literal(text: &str, quote: u8) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(text.len() + 2);
    out.push(quote);
    for &b in text.as_bytes() {
        if b == b'\\' {
            out.extend_from_slice(b"\\\\");
        } else if b == quote {
            out.push(b'\\');
            out.push(b);
        } else if b == b'\n' {
            out.extend_from_slice(b"\\n");
        } else if b == b'\r' {
            out.extend_from_slice(b"\\r");
        } else if b < 0x20 || b == 0x7f {
            out.extend_from_slice(format!("\\{:03}", b).as_bytes());
        } else {
            out.push(b);
        }
    }
    out.push(quote);
    out
}

pub fn apply(source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
    let source = py_path(source);
    let raw = read_file(&source)?;
    let entries = parse_entries(&raw, Some(source.as_path()), true)?;
    let mut expected: Vec<(String, String)> = Vec::new();
    let mut parts: Vec<u8> = Vec::new();
    let mut last = 0usize;
    let mut touched = 0usize;
    for e in &entries {
        let Some(text) = translations.get(&e.uid) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        if let Some(bad) = control_bad(text) {
            return Err(control_error(&source, &e.uid, bad));
        }
        let quote = e.quote.unwrap_or(b'"');
        let lit = encode_literal(text, quote);
        parts.extend_from_slice(&raw[last..e.start]);
        parts.extend_from_slice(&lit);
        last = e.end;
        expected.push((e.uid.clone(), text.clone()));
        touched += 1;
    }
    parts.extend_from_slice(&raw[last..]);
    let out = py_path(out);
    atomic_replace(
        &out,
        false,
        |tmp| write_bytes_fsync(tmp, &parts),
        |tmp| {
            // Verifikasi memakai semua entri (termasuk yang diawali PUA U+E000..U+FFFF)
            // karena terjemahan sah bisa diawali byte 0xEE/0xEF.
            let tmp_path = py_path(tmp);
            let raw_out = read_file(&tmp_path)?;
            let all = parse_entries(&raw_out, Some(tmp_path.as_path()), false)?;
            let got: StrMap = all.into_iter().map(|e| (e.uid, e.text)).collect();
            for (uid, text) in &expected {
                if got.get(uid) != Some(text) {
                    return Err(GtError::new(format!(
                        "{}: verifikasi gagal untuk uid {uid}",
                        out.display()
                    )));
                }
            }
            Ok(())
        },
    )?;
    Ok(touched)
}

pub struct LuaAdapter;

impl Adapter for LuaAdapter {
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

    const FIXTURE: &str = r#"local x = require("y")
-- FAKE = "no"
--[[ FAKE2 = "no" ]]
STRINGS = {
  UI = { SCREEN = { TITLE = "Pick your style." } },
  LIST = { "a", "b" },
  INPUTS = { [0] = "zero", [1] = "one" },
  ESC = "line1\nsay \"hi\" \065",
  SINGLE = 'it\'s',
  LONG = [==[raw]] text]==],
  ICON = "\238\132\128",
  CONCAT = "a"..OTHER,
  NUM = 2.5,
  DUP = "first",
  DUP = "last",
}
STRINGS.EXTRA = { X = "x" }
if FLAG == false then STRINGS.HIDDEN = { Y = "y" } end
require "z"
"#;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lua-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn source_of<'a>(units: &'a [Unit], uid: &str) -> Option<&'a str> {
        units
            .iter()
            .find(|u| u.uid == uid)
            .map(|u| u.source.as_str())
    }

    #[test]
    fn extract_fixture() {
        let dir = temp_dir();
        let path = dir.join("strings.lua");
        std::fs::write(&path, FIXTURE).unwrap();
        let units = extract(&path).unwrap();
        let uids: Vec<&str> = units.iter().map(|u| u.uid.as_str()).collect();
        assert_eq!(
            uids,
            vec![
                "STRINGS.UI.SCREEN.TITLE",
                "STRINGS.LIST.1",
                "STRINGS.LIST.2",
                "STRINGS.INPUTS.0",
                "STRINGS.INPUTS.1",
                "STRINGS.ESC",
                "STRINGS.SINGLE",
                "STRINGS.LONG",
                "STRINGS.DUP",
                "STRINGS.EXTRA.X",
            ]
        );
        assert_eq!(
            source_of(&units, "STRINGS.UI.SCREEN.TITLE"),
            Some("Pick your style.")
        );
        assert_eq!(source_of(&units, "STRINGS.LIST.1"), Some("a"));
        assert_eq!(source_of(&units, "STRINGS.LIST.2"), Some("b"));
        assert_eq!(source_of(&units, "STRINGS.INPUTS.0"), Some("zero"));
        assert_eq!(source_of(&units, "STRINGS.INPUTS.1"), Some("one"));
        assert_eq!(
            source_of(&units, "STRINGS.ESC"),
            Some("line1\nsay \"hi\" A")
        );
        assert_eq!(source_of(&units, "STRINGS.SINGLE"), Some("it's"));
        assert_eq!(source_of(&units, "STRINGS.LONG"), Some("raw]] text"));
        assert_eq!(source_of(&units, "STRINGS.DUP"), Some("last"));
        assert_eq!(source_of(&units, "STRINGS.EXTRA.X"), Some("x"));
        // Urutan unit mengikuti posisi span di file: DUP = "last" berada setelah LONG.
        let long_idx = uids.iter().position(|u| *u == "STRINGS.LONG").unwrap();
        let dup_idx = uids.iter().position(|u| *u == "STRINGS.DUP").unwrap();
        assert!(long_idx < dup_idx);
        // Escape tambahan: \z, \xHH, \u{XXX}, backslash-newline.
        let extra = super::extract_bytes(
            b"T = { Z = \"a\\z   \n  b\", H = \"\\x41\\u{42}\", N = \"x\\\ny\" }",
        )
        .unwrap();
        assert_eq!(source_of(&extra, "T.Z"), Some("ab"));
        assert_eq!(source_of(&extra, "T.H"), Some("AB"));
        assert_eq!(source_of(&extra, "T.N"), Some("x\ny"));
        for bad in [
            "STRINGS.ICON",
            "STRINGS.CONCAT",
            "STRINGS.CONCATS",
            "STRINGS.NUM",
            "STRINGS.HIDDEN",
            "STRINGS.HIDDEN.Y",
            "STRINGS.FAKE",
            "STRINGS.FAKE2",
        ] {
            assert!(source_of(&units, bad).is_none(), "unexpected uid {bad}");
        }
        assert!(units.iter().all(|u| u.kind == "lua"));
    }

    #[test]
    fn apply_roundtrip_crlf() {
        let dir = temp_dir();
        let path = dir.join("crlf.lua");
        let input = "local x = require(\"y\")\r\nSTRINGS = {\r\n  TITLE = \"Pick your style.\",\r\n  DESC = \"Line one\",\r\n  OTHER = \"Keep me\",\r\n}\r\n";
        std::fs::write(&path, input.as_bytes()).unwrap();
        let before = extract(&path).unwrap();
        assert_eq!(before.len(), 3);
        let target_title = "Pilih \"gaya\" \\ baru\nbaris dua";
        let mut tr = StrMap::new();
        tr.insert("STRINGS.TITLE".into(), target_title.into());
        tr.insert("STRINGS.DESC".into(), "Deskripsi".into());
        let out = dir.join("crlf.out.lua");
        assert_eq!(apply(&path, &tr, &out).unwrap(), 2);
        let after = extract(&out).unwrap();
        assert_eq!(source_of(&after, "STRINGS.TITLE"), Some(target_title));
        assert_eq!(source_of(&after, "STRINGS.DESC"), Some("Deskripsi"));
        assert_eq!(source_of(&after, "STRINGS.OTHER"), Some("Keep me"));
        assert_eq!(after.len(), 3);
        let new_title_lit = b"\"Pilih \\\"gaya\\\" \\\\ baru\\nbaris dua\"";
        let new_desc_lit = b"\"Deskripsi\"";
        let expected = input
            .replace(
                "\"Pick your style.\"",
                std::str::from_utf8(new_title_lit).unwrap(),
            )
            .replace("\"Line one\"", std::str::from_utf8(new_desc_lit).unwrap());
        let got = std::fs::read(&out).unwrap();
        assert_eq!(got, expected.as_bytes());
    }

    #[test]
    fn return_table_root() {
        let dir = temp_dir();
        let path = dir.join("joker.lua");
        let src = r#"return { descriptions = { Joker = { name = "Joker", text = { "line one", "line two" } } } }"#;
        std::fs::write(&path, src).unwrap();
        let units = extract(&path).unwrap();
        let uids: Vec<&str> = units.iter().map(|u| u.uid.as_str()).collect();
        assert_eq!(
            uids,
            vec![
                "descriptions.Joker.name",
                "descriptions.Joker.text.1",
                "descriptions.Joker.text.2",
            ]
        );
        assert_eq!(source_of(&units, "descriptions.Joker.name"), Some("Joker"));
        assert_eq!(
            source_of(&units, "descriptions.Joker.text.1"),
            Some("line one")
        );
        assert_eq!(
            source_of(&units, "descriptions.Joker.text.2"),
            Some("line two")
        );
    }

    #[test]
    fn scan_skips_translated_copy() {
        let dir = temp_dir().join("scan");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("strings.lua"), "T = { A = \"a\" }").unwrap();
        std::fs::write(dir.join("strings.translated.lua"), "T = { A = \"b\" }").unwrap();
        let found = scan(&dir).unwrap();
        let names: Vec<String> = found
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["strings.lua".to_string()]);
    }

    #[test]
    fn utf16_rejected() {
        let dir = temp_dir();
        let path = dir.join("utf16.lua");
        std::fs::write(&path, [0xff, 0xfe, b'T', 0, b'=', 0]).unwrap();
        let err = extract(&path).unwrap_err();
        assert!(err.0.contains("UTF-16 tidak didukung; konversi file ke UTF-8"));
    }

    #[test]
    fn apply_fullwidth_target_verifies() {
        let dir = temp_dir();
        let path = dir.join("fullwidth.lua");
        std::fs::write(&path, "STRINGS = {\n  A = \"x\",\n}\n").unwrap();
        let mut tr = StrMap::new();
        let target = "\u{FF0C}tes";
        tr.insert("STRINGS.A".into(), target.into());
        let out = dir.join("fullwidth.out.lua");
        assert_eq!(apply(&path, &tr, &out).unwrap(), 1);
        let bytes = std::fs::read(&out).unwrap();
        assert!(
            bytes
                .windows(target.len())
                .any(|w| w == target.as_bytes()),
            "output tidak berisi literal fullwidth"
        );
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("\"\u{FF0C}tes\""), "{text}");
    }

    #[test]
    fn unterminated_string_reports_line() {
        let dir = temp_dir();
        let path = dir.join("broken.lua");
        let src = "STRINGS = {\n  X = \"oops";
        std::fs::write(&path, src).unwrap();
        let err = extract(&path).unwrap_err();
        assert!(err.0.contains("broken.lua"), "{}", err.0);
        assert!(err.0.contains("baris 2"), "{}", err.0);
    }
}
