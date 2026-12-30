//! Port of gt/adapters/larian_loca.py. Includes a small ElementTree-like
//! XML parser (expat error text approximated) shared with sniff.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use super::adapters_base::*;
use super::pycompat::{is_relative_to, resolve};
use super::types::{GtError, GtResult, StrMap, Unit};

pub const ADAPTER_ID: &str = "larian_contentlist";
pub const CONTENT_TAG: &str = "content";

// ---------- XML (ElementTree subset) ----------

#[derive(Debug, Clone)]
pub(crate) struct XmlElement {
    pub tag: String,
    pub attrib: IndexMap<String, String>,
    pub text: Option<String>,
    pub children: Vec<XmlElement>,
    pub tail: Option<String>,
}

impl XmlElement {
    pub(crate) fn iter_tag<'a>(&'a self, tag: &str, out: &mut Vec<&'a XmlElement>) {
        if self.tag == tag {
            out.push(self);
        }
        for child in &self.children {
            child.iter_tag(tag, out);
        }
    }
    pub(crate) fn itertext(&self, out: &mut Vec<String>) {
        if let Some(t) = &self.text {
            out.push(t.clone());
        }
        for child in &self.children {
            child.itertext(out);
            if let Some(t) = &child.tail {
                out.push(t.clone());
            }
        }
    }
}

struct XmlParser {
    chars: Vec<char>,
    pos: usize,
}

impl XmlParser {
    fn err(&self, msg: &str, pos: usize) -> GtError {
        let upto = &self.chars[..pos.min(self.chars.len())];
        let lineno = upto.iter().filter(|c| **c == '\n').count() + 1;
        let colno = pos
            - upto
                .iter()
                .rposition(|c| *c == '\n')
                .map(|i| i + 1)
                .unwrap_or(0);
        GtError::new(format!("{msg}: line {lineno}, column {colno}"))
    }
    fn invalid(&self, pos: usize) -> GtError {
        self.err("not well-formed (invalid token)", pos)
    }
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn starts_with(&self, s: &str) -> bool {
        s.chars()
            .enumerate()
            .all(|(i, c)| self.chars.get(self.pos + i) == Some(&c))
    }
    fn skip_ws(&mut self) -> bool {
        let start = self.pos;
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.pos += 1;
        }
        self.pos > start
    }

    fn name(&mut self) -> GtResult<(String, usize)> {
        let start = self.pos;
        match self.peek() {
            Some(c) if c.is_alphabetic() || c == '_' || c == ':' => self.pos += 1,
            _ => return Err(self.invalid(self.pos)),
        }
        while let Some(c) = self.peek() {
            if c.is_alphanumeric()
                || matches!(c, '.' | '-' | '_' | ':')
                || ('\u{300}'..='\u{36f}').contains(&c)
            {
                self.pos += 1;
            } else {
                break;
            }
        }
        Ok((self.chars[start..self.pos].iter().collect(), start))
    }

    /// Entity / character reference at '&'. Returns decoded char.
    fn reference(&mut self) -> GtResult<char> {
        let start = self.pos;
        self.pos += 1; // &
        if self.peek() == Some('#') {
            self.pos += 1;
            let hex = matches!(self.peek(), Some('x' | 'X'));
            if hex {
                self.pos += 1;
            }
            let digits_start = self.pos;
            let mut value: u64 = 0;
            while let Some(c) = self.peek() {
                match c.to_digit(if hex { 16 } else { 10 }) {
                    Some(d) => {
                        value = value
                            .saturating_mul(if hex { 16 } else { 10 })
                            .saturating_add(d as u64);
                        self.pos += 1;
                    }
                    None => break,
                }
            }
            if self.pos == digits_start || self.peek() != Some(';') {
                if self.peek().is_none() {
                    return Err(self.err("unclosed token", start));
                }
                return Err(self.invalid(self.pos));
            }
            self.pos += 1;
            let valid = value == 0x9
                || value == 0xa
                || value == 0xd
                || (0x20..=0xd7ff).contains(&value)
                || (0xe000..=0xfffd).contains(&value)
                || (0x10000..=0x10ffff).contains(&value);
            if !valid {
                return Err(self.err("reference to invalid character number", start));
            }
            Ok(char::from_u32(value as u32).unwrap())
        } else {
            let name_start = self.pos;
            while matches!(self.peek(), Some(c) if c.is_alphanumeric()) {
                self.pos += 1;
            }
            if self.peek() != Some(';') {
                if self.peek().is_none() {
                    return Err(self.err("unclosed token", start));
                }
                return Err(self.invalid(self.pos));
            }
            let name: String = self.chars[name_start..self.pos].iter().collect();
            self.pos += 1;
            match name.as_str() {
                "lt" => Ok('<'),
                "gt" => Ok('>'),
                "amp" => Ok('&'),
                "apos" => Ok('\''),
                "quot" => Ok('"'),
                _ => Err(self.err("undefined entity", start)),
            }
        }
    }

    fn comment(&mut self) -> GtResult<()> {
        // at "<!--"
        let start = self.pos;
        self.pos += 4;
        loop {
            if self.pos >= self.chars.len() {
                return Err(self.err("unclosed token", start));
            }
            if self.starts_with("-->") {
                self.pos += 3;
                return Ok(());
            }
            if self.starts_with("--") {
                return Err(self.invalid(self.pos + 2));
            }
            self.pos += 1;
        }
    }

    fn pi(&mut self, at_start: bool) -> GtResult<()> {
        // at "<?"
        let start = self.pos;
        self.pos += 2;
        let (target, _) = self.name().map_err(|e| {
            if self.pos >= self.chars.len() {
                self.err("unclosed token", start)
            } else {
                e
            }
        })?;
        if target.eq_ignore_ascii_case("xml") {
            if !at_start {
                return Err(self.err("XML or text declaration not at start of entity", start));
            }
            // XML declaration: pseudo-attributes until "?>"
            let mut saw_version = false;
            loop {
                let had_ws = self.skip_ws();
                if self.starts_with("?>") {
                    if !saw_version {
                        return Err(self.err("XML declaration not well-formed", self.pos));
                    }
                    self.pos += 2;
                    return Ok(());
                }
                if !had_ws || self.pos >= self.chars.len() {
                    return Err(self.err("XML declaration not well-formed", self.pos));
                }
                let (attr, _) = self
                    .name()
                    .map_err(|_| self.err("XML declaration not well-formed", self.pos))?;
                self.skip_ws();
                if self.peek() != Some('=') {
                    return Err(self.err("XML declaration not well-formed", self.pos));
                }
                self.pos += 1;
                self.skip_ws();
                let quote = self.peek();
                if quote != Some('"') && quote != Some('\'') {
                    return Err(self.err("XML declaration not well-formed", self.pos));
                }
                self.pos += 1;
                while self.peek().is_some() && self.peek() != quote {
                    self.pos += 1;
                }
                if self.peek().is_none() {
                    return Err(self.err("XML declaration not well-formed", self.pos));
                }
                self.pos += 1;
                if attr == "version" {
                    saw_version = true;
                }
            }
        }
        // processing instruction: optional ws + data until "?>"
        if self.peek().is_some()
            && !matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r'))
            && !self.starts_with("?>")
        {
            return Err(self.invalid(self.pos));
        }
        while self.pos < self.chars.len() {
            if self.starts_with("?>") {
                self.pos += 2;
                return Ok(());
            }
            self.pos += 1;
        }
        Err(self.err("unclosed token", start))
    }

    fn doctype(&mut self) -> GtResult<()> {
        // at "<!DOCTYPE"; skip to '>' honoring quotes and [subset]
        self.pos += 9;
        let mut bracket = 0i32;
        while let Some(c) = self.peek() {
            match c {
                '"' | '\'' => {
                    self.pos += 1;
                    while self.peek().is_some() && self.peek() != Some(c) {
                        self.pos += 1;
                    }
                    self.pos += 1;
                }
                '[' => {
                    bracket += 1;
                    self.pos += 1;
                }
                ']' => {
                    bracket -= 1;
                    self.pos += 1;
                }
                '>' if bracket <= 0 => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => self.pos += 1,
            }
        }
        Err(self.err("no element found", self.pos))
    }

    fn attr_value(&mut self, tag_start: usize) -> GtResult<String> {
        let quote = self.peek().unwrap();
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(self.err("unclosed token", tag_start));
            };
            match c {
                c if c == quote => {
                    self.pos += 1;
                    return Ok(out);
                }
                '<' => return Err(self.invalid(self.pos)),
                '&' => out.push(self.reference().map_err(|e| {
                    if e.0.starts_with("unclosed token") {
                        self.err("unclosed token", tag_start)
                    } else {
                        e
                    }
                })?),
                '\t' | '\n' => {
                    out.push(' ');
                    self.pos += 1;
                }
                '\r' => {
                    out.push(' ');
                    self.pos += 1;
                    if self.peek() == Some('\n') {
                        self.pos += 1;
                    }
                }
                c if (c as u32) < 0x20 || matches!(c, '\u{fffe}' | '\u{ffff}') => {
                    return Err(self.invalid(self.pos));
                }
                c => {
                    out.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    fn expand(
        &self,
        qname: &str,
        ns: &[(String, String)],
        is_attr: bool,
        tag_start: usize,
    ) -> GtResult<String> {
        match qname.split_once(':') {
            Some((prefix, local)) => {
                if prefix == "xml" {
                    return Ok(format!("{{http://www.w3.org/XML/1998/namespace}}{local}"));
                }
                if prefix == "xmlns" {
                    return Err(self.err(
                        "reserved prefix (xmlns) must not be declared or undeclared",
                        tag_start,
                    ));
                }
                match ns.iter().rev().find(|(p, _)| p == prefix) {
                    Some((_, uri)) if !uri.is_empty() => Ok(format!("{{{uri}}}{local}")),
                    _ => Err(self.err("unbound prefix", tag_start)),
                }
            }
            None => {
                if !is_attr {
                    if let Some((_, uri)) = ns.iter().rev().find(|(p, _)| p.is_empty()) {
                        if !uri.is_empty() {
                            return Ok(format!("{{{uri}}}{qname}"));
                        }
                    }
                }
                Ok(qname.to_string())
            }
        }
    }

    fn element(&mut self, ns: &[(String, String)], depth: usize) -> GtResult<XmlElement> {
        if depth > 990 {
            return Err(GtError::new("maximum recursion depth exceeded"));
        }
        let tag_start = self.pos;
        self.pos += 1; // <
        let (qname, _) = self.name().map_err(|e| {
            if self.pos >= self.chars.len() {
                self.err("unclosed token", tag_start)
            } else {
                e
            }
        })?;
        let mut local_ns: Vec<(String, String)> = ns.to_vec();
        let mut raw_attrs: Vec<(String, String, usize)> = Vec::new();
        let self_closing = loop {
            let had_ws = self.skip_ws();
            match self.peek() {
                None => return Err(self.err("unclosed token", tag_start)),
                Some('>') => {
                    self.pos += 1;
                    break false;
                }
                Some('/') => {
                    if self.chars.get(self.pos + 1).is_none() {
                        return Err(self.err("unclosed token", tag_start));
                    }
                    if self.chars.get(self.pos + 1) == Some(&'>') {
                        self.pos += 2;
                        break true;
                    }
                    return Err(self.invalid(self.pos + 1));
                }
                Some(_) if had_ws => {
                    let (attr_name, attr_start) = self.name().map_err(|e| {
                        if self.pos >= self.chars.len() {
                            self.err("unclosed token", tag_start)
                        } else {
                            e
                        }
                    })?;
                    self.skip_ws();
                    if self.peek() != Some('=') {
                        if self.peek().is_none() {
                            return Err(self.err("unclosed token", tag_start));
                        }
                        return Err(self.invalid(self.pos));
                    }
                    self.pos += 1;
                    self.skip_ws();
                    if !matches!(self.peek(), Some('"' | '\'')) {
                        if self.peek().is_none() {
                            return Err(self.err("unclosed token", tag_start));
                        }
                        return Err(self.invalid(self.pos));
                    }
                    let value = self.attr_value(tag_start)?;
                    if attr_name == "xmlns" {
                        local_ns.push((String::new(), value));
                    } else if let Some(prefix) = attr_name.strip_prefix("xmlns:") {
                        if prefix == "xml" && value != "http://www.w3.org/XML/1998/namespace" {
                            return Err(self.err(
                                "reserved prefix (xml) must not be undeclared or bound to another namespace name",
                                tag_start,
                            ));
                        }
                        if prefix == "xmlns" {
                            return Err(self.err(
                                "reserved prefix (xmlns) must not be declared or undeclared",
                                tag_start,
                            ));
                        }
                        local_ns.push((prefix.to_string(), value));
                    } else {
                        raw_attrs.push((attr_name, value, attr_start));
                    }
                }
                _ => return Err(self.invalid(self.pos)),
            }
        };
        let tag = self.expand(&qname, &local_ns, false, tag_start)?;
        let mut attrib: IndexMap<String, String> = IndexMap::new();
        for (attr_name, value, attr_start) in raw_attrs {
            let expanded = self.expand(&attr_name, &local_ns, true, tag_start)?;
            if attrib.contains_key(&expanded) {
                return Err(self.err("duplicate attribute", attr_start));
            }
            attrib.insert(expanded, value);
        }
        let mut element = XmlElement {
            tag,
            attrib,
            text: None,
            children: Vec::new(),
            tail: None,
        };
        if self_closing {
            return Ok(element);
        }
        // content
        let mut text = String::new();
        let mut have_text = false;
        loop {
            if self.pos >= self.chars.len() {
                return Err(self.err("no element found", self.pos));
            }
            if self.starts_with("</") {
                let end_tag_start = self.pos;
                self.pos += 2;
                let (end_name, end_start) = self.name().map_err(|e| {
                    if self.pos >= self.chars.len() {
                        self.err("unclosed token", end_tag_start)
                    } else {
                        e
                    }
                })?;
                self.skip_ws();
                if self.peek() != Some('>') {
                    if self.peek().is_none() {
                        return Err(self.err("unclosed token", end_tag_start));
                    }
                    return Err(self.invalid(self.pos));
                }
                self.pos += 1;
                if end_name != qname {
                    return Err(self.err("mismatched tag", end_start));
                }
                if have_text {
                    if element.children.is_empty() {
                        element.text = Some(text);
                    } else if let Some(last) = element.children.last_mut() {
                        last.tail = Some(text);
                    }
                }
                return Ok(element);
            }
            if self.starts_with("<!--") {
                self.comment()?;
                continue;
            }
            if self.starts_with("<![CDATA[") {
                self.pos += 9;
                let start = self.pos;
                let mut end = None;
                let mut i = start;
                while i + 2 < self.chars.len() {
                    if self.chars[i] == ']' && self.chars[i + 1] == ']' && self.chars[i + 2] == '>'
                    {
                        end = Some(i);
                        break;
                    }
                    i += 1;
                }
                let Some(end) = end else {
                    return Err(self.err("unclosed CDATA section", self.chars.len()));
                };
                for &c in &self.chars[start..end] {
                    if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') {
                        return Err(self.invalid(start));
                    }
                    text.push(c);
                }
                // normalize \r\n / \r in the appended chunk
                text = normalize_newlines(&text);
                have_text = true;
                self.pos = end + 3;
                continue;
            }
            if self.starts_with("<?") {
                self.pi(false)?;
                continue;
            }
            if self.peek() == Some('<') {
                if have_text {
                    if element.children.is_empty() {
                        element.text = Some(std::mem::take(&mut text));
                    } else if let Some(last) = element.children.last_mut() {
                        last.tail = Some(std::mem::take(&mut text));
                    }
                    have_text = false;
                }
                let child = self.element(&local_ns, depth + 1)?;
                element.children.push(child);
                continue;
            }
            // text run
            while let Some(c) = self.peek() {
                match c {
                    '<' => break,
                    '&' => {
                        text.push(self.reference()?);
                        have_text = true;
                    }
                    '\r' => {
                        text.push('\n');
                        have_text = true;
                        self.pos += 1;
                        if self.peek() == Some('\n') {
                            self.pos += 1;
                        }
                    }
                    ']' if self.starts_with("]]>") => {
                        return Err(self.invalid(self.pos + 2));
                    }
                    c if (c as u32) < 0x20 && c != '\t' && c != '\n' => {
                        return Err(self.invalid(self.pos));
                    }
                    '\u{fffe}' | '\u{ffff}' => {
                        return Err(self.invalid(self.pos));
                    }
                    c => {
                        text.push(c);
                        have_text = true;
                        self.pos += 1;
                    }
                }
            }
        }
    }

    fn document(&mut self) -> GtResult<XmlElement> {
        if self.peek() == Some('\u{feff}') {
            self.pos += 1;
        }
        let mut at_start = true;
        // prolog misc
        loop {
            self.skip_ws();
            if self.starts_with("<?") {
                self.pi(at_start)?;
                at_start = false;
                continue;
            }
            if self.starts_with("<!--") {
                self.comment()?;
                at_start = false;
                continue;
            }
            if self.starts_with("<!DOCTYPE") {
                self.doctype()?;
                at_start = false;
                continue;
            }
            break;
        }
        if self.pos >= self.chars.len() {
            return Err(self.err("no element found", self.pos));
        }
        if self.peek() != Some('<') || self.starts_with("</") {
            return Err(self.invalid(self.pos));
        }
        let root = self.element(&[], 0)?;
        // misc after root
        loop {
            self.skip_ws();
            if self.pos >= self.chars.len() {
                return Ok(root);
            }
            if self.starts_with("<!--") {
                self.comment()?;
                continue;
            }
            if self.starts_with("<?") {
                self.pi(false)?;
                continue;
            }
            return Err(self.err("junk after document element", self.pos));
        }
    }
}

fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

pub(crate) fn parse_xml_str(text: &str) -> GtResult<XmlElement> {
    XmlParser {
        chars: text.chars().collect(),
        pos: 0,
    }
    .document()
}

/// ET.fromstring(bytes): BOM / XML-declaration encoding detection.
pub(crate) fn parse_xml_bytes(data: &[u8]) -> GtResult<XmlElement> {
    let text = decode_xml_bytes(data)?;
    parse_xml_str(&text)
}

fn decode_xml_bytes(data: &[u8]) -> GtResult<String> {
    if let Some(rest) = data.strip_prefix(&[0xff, 0xfe]) {
        return Ok(decode_utf16(rest, true));
    }
    if let Some(rest) = data.strip_prefix(&[0xfe, 0xff]) {
        return Ok(decode_utf16(rest, false));
    }
    let body = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    // encoding="..." in the XML declaration (ASCII-compatible prefix)
    let head: String = body.iter().take(200).map(|&b| b as char).collect();
    let encoding = if head.starts_with("<?xml") {
        head.split("encoding").nth(1).and_then(|rest| {
            let rest = rest.trim_start_matches([' ', '\t', '\n', '\r', '=']);
            let quote = rest.chars().next()?;
            if quote != '"' && quote != '\'' {
                return None;
            }
            rest[1..].split(quote).next().map(|s| s.to_lowercase())
        })
    } else {
        None
    };
    match encoding.as_deref() {
        None | Some("utf-8") | Some("utf8") | Some("us-ascii") | Some("ascii") => {
            decode_utf8_sig(data).map_err(|_| GtError::new("not well-formed (invalid token)"))
        }
        Some("iso-8859-1") | Some("latin1") | Some("iso8859-1") => {
            Ok(body.iter().map(|&b| b as char).collect())
        }
        Some("windows-1252") | Some("cp1252") => Ok(body
            .iter()
            .map(|&b| cp1252_char(b).unwrap_or('\u{fffd}'))
            .collect()),
        Some("utf-16") | Some("utf-16le") => Ok(decode_utf16(body, true)),
        Some("utf-16be") => Ok(decode_utf16(body, false)),
        Some(other) => Err(GtError::new(format!("unknown encoding: {other}"))),
    }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| {
            if little_endian {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

pub(crate) fn cp1252_char(b: u8) -> Option<char> {
    Some(match b {
        0x80 => '€',
        0x82 => '‚',
        0x83 => 'ƒ',
        0x84 => '„',
        0x85 => '…',
        0x86 => '†',
        0x87 => '‡',
        0x88 => 'ˆ',
        0x89 => '‰',
        0x8a => 'Š',
        0x8b => '‹',
        0x8c => 'Œ',
        0x8e => 'Ž',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x98 => '˜',
        0x99 => '™',
        0x9a => 'š',
        0x9b => '›',
        0x9c => 'œ',
        0x9e => 'ž',
        0x9f => 'Ÿ',
        0x81 | 0x8d | 0x8f | 0x90 | 0x9d => return None,
        _ => b as char,
    })
}

// ---------- adapter ----------

fn parse_larian(path: &Path) -> GtResult<XmlElement> {
    let raw = read_file(path)?;
    let text = decode_utf8_sig(&raw)
        .map_err(|exc| GtError::new(format!("{}: bukan UTF-8: {}", path.display(), exc.0)))?;
    if py_lower(&text).contains("<!doctype") {
        return Err(GtError::new(format!(
            "{}: DOCTYPE ditolak (input tidak dipercaya)",
            path.display()
        )));
    }
    parse_xml_str(&text)
        .map_err(|exc| GtError::new(format!("{}: XML tidak valid: {}", path.display(), exc.0)))
}

pub fn scan(root: &Path) -> GtResult<Vec<PathBuf>> {
    let root = py_path(root);
    let mut found = Vec::new();
    for pattern in [".loca", ".xml"] {
        for path in rglob_suffixes(&root, &[pattern]) {
            if !path.is_file() {
                continue;
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.ends_with(".translated.loca") || name.ends_with(".translated.xml") {
                continue;
            }
            if rel_parts(&root, &path)
                .iter()
                .any(|p| SKIP_DIRS.contains(&p.as_str()))
            {
                continue;
            }
            if !is_relative_to(&resolve(&path), &resolve(&root)) {
                return Err(GtError::new(format!(
                    "path keluar dari root: {}",
                    path.display()
                )));
            }
            let Ok(data) = std::fs::read(&path) else {
                continue;
            };
            if !data
                .windows(b"contentuid".len())
                .any(|w| w == b"contentuid")
            {
                continue;
            }
            found.push(path);
        }
    }
    Ok(sorted_set(found))
}

pub fn extract(path: &Path) -> GtResult<Vec<Unit>> {
    let path = py_path(path);
    let root = parse_larian(&path)?;
    let mut elements = Vec::new();
    root.iter_tag(CONTENT_TAG, &mut elements);
    let mut units = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for el in elements {
        let Some(uid) = el.attrib.get("contentuid") else {
            continue;
        };
        if uid.is_empty() {
            continue;
        }
        if !seen.insert(uid.clone()) {
            return Err(GtError::new(format!(
                "{}: contentuid duplikat: {uid}",
                path.display()
            )));
        }
        let mut unit = Unit::new(uid.clone(), el.text.clone().unwrap_or_default());
        unit.kind = ADAPTER_ID.into();
        units.push(unit);
    }
    Ok(units)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

struct ContentMatch {
    uid: String,
    text_start: usize,
    text_end: usize,
    match_end: usize,
}

/// CONTENT_RE.finditer over bytes (see module doc for the pattern).
fn content_matches(body: &[u8]) -> Vec<ContentMatch> {
    fn is_word(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }
    let mut matches = Vec::new();
    let mut search_from = 0usize;
    while search_from < body.len() {
        // find next "<content" with \b after it
        let mut start = None;
        let mut i = search_from;
        while i + 8 <= body.len() {
            if &body[i..i + 8] == b"<content" && body.get(i + 8).is_none_or(|&b| !is_word(b)) {
                start = Some(i);
                break;
            }
            i += 1;
        }
        let Some(start) = start else { break };
        let tag_end = body[start..]
            .iter()
            .position(|&b| b == b'>')
            .map(|p| start + p);
        let matched = tag_end.and_then(|tag_end| {
            // [^>]* greedy: try contentuid= candidates from last to first
            let region = &body[start + 8..tag_end];
            let mut candidates: Vec<usize> = Vec::new();
            let mut j = 0;
            while j + 11 <= region.len() {
                if &region[j..j + 11] == b"contentuid=" {
                    // \b before contentuid
                    let before = if j == 0 {
                        body[start + 7]
                    } else {
                        region[j - 1]
                    };
                    if !is_word(before) {
                        candidates.push(start + 8 + j);
                    }
                }
                j += 1;
            }
            for cand in candidates.into_iter().rev() {
                let q_pos = cand + 11;
                let Some(&q) = body.get(q_pos) else { continue };
                if q != b'"' && q != b'\'' {
                    continue;
                }
                let uid_start = q_pos + 1;
                let mut uid_end = uid_start;
                while uid_end < body.len() && body[uid_end] != b'"' && body[uid_end] != b'\'' {
                    uid_end += 1;
                }
                if uid_end == uid_start || body.get(uid_end) != Some(&q) {
                    continue;
                }
                // [^>]*> after the closing quote: first '>' at/after uid_end
                let Some(gt) = body[uid_end..]
                    .iter()
                    .position(|&b| b == b'>')
                    .map(|p| uid_end + p)
                else {
                    continue;
                };
                let text_start = gt + 1;
                // .*?</content> lazy
                let mut k = text_start;
                let mut text_end = None;
                while k + 10 <= body.len() {
                    if &body[k..k + 10] == b"</content>" {
                        text_end = Some(k);
                        break;
                    }
                    k += 1;
                }
                let Some(text_end) = text_end else { continue };
                return Some(ContentMatch {
                    uid: String::from_utf8_lossy(&body[uid_start..uid_end]).into_owned(),
                    text_start,
                    text_end,
                    match_end: text_end + 10,
                });
            }
            None
        });
        match matched {
            Some(m) => {
                search_from = m.match_end;
                matches.push(m);
            }
            None => search_from = start + 1,
        }
    }
    matches
}

pub fn apply(source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
    let source = py_path(source);
    let raw = read_file(&source)?;
    let (bom, body): (&[u8], &[u8]) = if raw.starts_with(b"\xef\xbb\xbf") {
        (&raw[..3], &raw[3..])
    } else {
        (&[], &raw[..])
    };
    let units = extract(&source)?;
    let matches = content_matches(body);
    if matches.len() != units.len() {
        return Err(GtError::new(format!(
            "{}: {} unit terbaca tapi {} blok <content> cocok; format tidak dikenali",
            source.display(),
            units.len(),
            matches.len()
        )));
    }
    let mut data: Vec<u8> = bom.to_vec();
    let mut last = 0usize;
    let mut touched = 0usize;
    for m in &matches {
        let Some(text) = translations.get(&m.uid) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        if let Some(bad) = control_bad(text) {
            return Err(control_error(&source, &m.uid, bad));
        }
        data.extend_from_slice(&body[last..m.text_start]);
        data.extend_from_slice(escape(text).as_bytes());
        last = m.text_end;
        touched += 1;
    }
    data.extend_from_slice(&body[last..]);
    let out = py_path(out);
    let expected: Vec<(String, String)> = matches
        .iter()
        .filter_map(|m| {
            translations
                .get(&m.uid)
                .filter(|t| !t.is_empty())
                .map(|t| (m.uid.clone(), t.clone()))
        })
        .collect();
    atomic_replace(
        &out,
        true,
        |tmp| write_bytes_fsync(tmp, &data),
        |tmp| {
            let got: StrMap = extract(tmp)?
                .into_iter()
                .map(|u| (u.uid, u.source))
                .collect();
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

pub struct LarianLocaAdapter;
impl Adapter for LarianLocaAdapter {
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
    fn extract_fixture_shape() {
        let root = parse_xml_str(
            "<contentList><content contentuid=\"a\">Hi &amp; bye</content>\
             <content contentuid=\"b\"/></contentList>",
        )
        .unwrap();
        let mut els = Vec::new();
        root.iter_tag("content", &mut els);
        assert_eq!(els.len(), 2);
        assert_eq!(els[0].text.as_deref(), Some("Hi & bye"));
        assert_eq!(els[1].text, None);
    }

    #[test]
    fn xml_errors() {
        assert_eq!(
            parse_xml_str("<a><b></a>").unwrap_err().0,
            "mismatched tag: line 1, column 8"
        );
        assert_eq!(
            parse_xml_str("<a>&foo;</a>").unwrap_err().0,
            "undefined entity: line 1, column 3"
        );
        assert_eq!(
            parse_xml_str("").unwrap_err().0,
            "no element found: line 1, column 0"
        );
    }
}
