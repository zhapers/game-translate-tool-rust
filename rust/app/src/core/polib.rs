//! Hand-rolled polib 1.2.0-compatible PO parser/writer.
//! Mirrors the Python library's state machine, renderer, wrapping
//! (Python textwrap semantics), metadata handling and quirks exactly
//! for the surface gt/ uses. See rust/research/polib.md.
//!
//! Ponytail: no MO support, no merge/find-by-property, no
//! percent_translated — gt/ never calls them (research §1).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use super::pycompat::{py_is_space, py_os_error, py_strip};
use super::types::{GtError, GtResult};

pub const DEFAULT_ENCODING: &str = "utf-8";

// ---------------------------------------------------------------- entry

#[derive(Debug, Clone, PartialEq)]
pub struct POEntry {
    pub msgid: String,
    pub msgstr: String,
    pub msgid_plural: String,
    /// Python dict[int, str]; insertion order preserved, sorted on save.
    pub msgstr_plural: IndexMap<i64, String>,
    pub msgctxt: Option<String>,
    pub comment: String,
    pub tcomment: String,
    pub occurrences: Vec<(String, String)>,
    pub flags: Vec<String>,
    pub previous_msgctxt: Option<String>,
    pub previous_msgid: Option<String>,
    pub previous_msgid_plural: Option<String>,
    pub obsolete: bool,
    pub linenum: Option<usize>,
    pub encoding: String,
}

impl Default for POEntry {
    fn default() -> Self {
        Self {
            msgid: String::new(),
            msgstr: String::new(),
            msgid_plural: String::new(),
            msgstr_plural: IndexMap::new(),
            msgctxt: None,
            comment: String::new(),
            tcomment: String::new(),
            occurrences: Vec::new(),
            flags: Vec::new(),
            previous_msgctxt: None,
            previous_msgid: None,
            previous_msgid_plural: None,
            obsolete: false,
            linenum: None,
            encoding: DEFAULT_ENCODING.to_string(),
        }
    }
}

impl POEntry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn msgid_with_context(&self) -> String {
        match &self.msgctxt {
            Some(ctx) if !ctx.is_empty() => format!("{ctx}\u{4}{}", self.msgid),
            _ => self.msgid.clone(),
        }
    }

    pub fn fuzzy(&self) -> bool {
        self.flags.iter().any(|f| f == "fuzzy")
    }

    pub fn set_fuzzy(&mut self, value: bool) {
        if value && !self.fuzzy() {
            self.flags.insert(0, "fuzzy".to_string());
        } else if !value && self.fuzzy() {
            if let Some(pos) = self.flags.iter().position(|f| f == "fuzzy") {
                self.flags.remove(pos);
            }
        }
    }

    pub fn translated(&self) -> bool {
        if self.obsolete || self.fuzzy() {
            return false;
        }
        if !self.msgstr.is_empty() {
            return true;
        }
        if !self.msgstr_plural.is_empty() {
            return self.msgstr_plural.values().all(|v| !v.is_empty());
        }
        false
    }

    /// polib POEntry.__unicode__(wrapwidth)
    pub fn render(&self, wrapwidth: usize) -> String {
        let mut ret: Vec<String> = Vec::new();
        let comments: &[(&str, &str)] = if self.obsolete {
            &[("tcomment", "# ")]
        } else {
            &[("tcomment", "# "), ("comment", "#. ")]
        };
        for (field, prefix) in comments {
            let val = if *field == "tcomment" {
                &self.tcomment
            } else {
                &self.comment
            };
            if !val.is_empty() {
                for comment in val.split('\n') {
                    if wrapwidth > 0 && comment.chars().count() + prefix.len() > wrapwidth {
                        ret.extend(textwrap_wrap(comment, wrapwidth, prefix, prefix, true));
                    } else {
                        ret.push(format!("{prefix}{comment}"));
                    }
                }
            }
        }

        if !self.obsolete && !self.occurrences.is_empty() {
            let filelist: Vec<String> = self
                .occurrences
                .iter()
                .map(|(fpath, lineno)| {
                    if lineno.is_empty() {
                        fpath.clone()
                    } else {
                        format!("{fpath}:{lineno}")
                    }
                })
                .collect();
            let filestr = filelist.join(" ");
            if wrapwidth > 0 && filestr.chars().count() + 3 > wrapwidth {
                let hacked = filestr.replace('-', "*");
                ret.extend(
                    textwrap_wrap(&hacked, wrapwidth, "#: ", "#: ", true)
                        .into_iter()
                        .map(|line| line.replace('*', "-")),
                );
            } else {
                ret.push(format!("#: {filestr}"));
            }
        }

        if !self.flags.is_empty() {
            ret.push(format!("#, {}", self.flags.join(", ")));
        }

        let prefix = if self.obsolete { "#~| " } else { "#| " };
        for (field, val) in [
            ("previous_msgctxt", &self.previous_msgctxt),
            ("previous_msgid", &self.previous_msgid),
            ("previous_msgid_plural", &self.previous_msgid_plural),
        ] {
            if let Some(val) = val {
                ret.extend(str_field(field, prefix, "", val, wrapwidth));
            }
        }

        ret.push(self.render_base(wrapwidth));
        ret.join("\n")
    }

    fn render_base(&self, wrapwidth: usize) -> String {
        let delflag = if self.obsolete { "#~ " } else { "" };
        let mut ret: Vec<String> = Vec::new();
        if let Some(msgctxt) = &self.msgctxt {
            ret.extend(str_field("msgctxt", delflag, "", msgctxt, wrapwidth));
        }
        ret.extend(str_field("msgid", delflag, "", &self.msgid, wrapwidth));
        if !self.msgid_plural.is_empty() {
            ret.extend(str_field(
                "msgid_plural",
                delflag,
                "",
                &self.msgid_plural,
                wrapwidth,
            ));
        }
        if !self.msgstr_plural.is_empty() {
            let mut keys: Vec<i64> = self.msgstr_plural.keys().copied().collect();
            keys.sort();
            for index in keys {
                let plural_index = format!("[{index}]");
                ret.extend(str_field(
                    "msgstr",
                    delflag,
                    &plural_index,
                    &self.msgstr_plural[&index],
                    wrapwidth,
                ));
            }
        } else {
            ret.extend(str_field("msgstr", delflag, "", &self.msgstr, wrapwidth));
        }
        ret.push(String::new());
        ret.join("\n")
    }

    /// polib __cmp__ == 0 (used by list.remove for the metadata entry).
    fn cmp_eq(&self, other: &POEntry) -> bool {
        if self.obsolete != other.obsolete {
            return false;
        }
        let mut occ1 = self.occurrences.clone();
        let mut occ2 = other.occurrences.clone();
        occ1.sort();
        occ2.sort();
        if occ1 != occ2 {
            return false;
        }
        let ctx = |e: &POEntry| match &e.msgctxt {
            Some(c) if !c.is_empty() => c.clone(),
            _ => "0".to_string(),
        };
        if ctx(self) != ctx(other) {
            return false;
        }
        let plural = |e: &POEntry| {
            if e.msgid_plural.is_empty() {
                "0".to_string()
            } else {
                e.msgid_plural.clone()
            }
        };
        if plural(self) != plural(other) {
            return false;
        }
        let vals = |e: &POEntry| e.msgstr_plural.values().cloned().collect::<Vec<_>>();
        if vals(self) != vals(other) {
            return false;
        }
        self.msgid == other.msgid && self.msgstr == other.msgstr
    }
}

impl std::fmt::Display for POEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.render(78))
    }
}

/// polib _BaseEntry._str_field
fn str_field(
    fieldname: &str,
    delflag: &str,
    plural_index: &str,
    field: &str,
    wrapwidth: usize,
) -> Vec<String> {
    let lines = splitlines_keep(field);
    let lines: Vec<String> = if lines.len() > 1 {
        let mut v = vec![String::new()];
        v.extend(lines);
        v
    } else {
        let escaped_field = escape(field);
        let mut specialchars_count = 0usize;
        for c in ['\\', '\n', '\r', '\t', '\u{b}', '\u{8}', '\u{c}', '"'] {
            specialchars_count += field.matches(c).count();
        }
        let mut flength = fieldname.chars().count() + 3;
        if !plural_index.is_empty() {
            flength += plural_index.chars().count();
        }
        let real_wrapwidth = wrapwidth as i64 - flength as i64 + specialchars_count as i64;
        if wrapwidth > 0 && field.chars().count() as i64 > real_wrapwidth {
            let mut v = vec![String::new()];
            v.extend(
                textwrap_wrap(&escaped_field, wrapwidth - 2, "", "", false)
                    .into_iter()
                    .map(|item| unescape(&item)),
            );
            v
        } else {
            vec![field.to_string()]
        }
    };
    let fieldname = fieldname.strip_prefix("previous_").unwrap_or(fieldname);
    let mut iter = lines.into_iter();
    let first = iter.next().unwrap_or_default();
    let mut ret = vec![format!(
        "{delflag}{fieldname}{plural_index} \"{}\"",
        escape(&first)
    )];
    for line in iter {
        ret.push(format!("{delflag}\"{}\"", escape(&line)));
    }
    ret
}

pub fn escape(st: &str) -> String {
    st.replace('\\', r"\\")
        .replace('\t', r"\t")
        .replace('\r', r"\r")
        .replace('\n', r"\n")
        .replace('\u{b}', r"\v")
        .replace('\u{8}', r"\b")
        .replace('\u{c}', r"\f")
        .replace('"', "\\\"")
}

pub fn unescape(st: &str) -> String {
    let mut out = String::with_capacity(st.len());
    let mut chars = st.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.peek() {
                Some(&next) if matches!(next, '\\' | 'n' | 't' | 'r' | 'v' | 'b' | 'f' | '"') => {
                    chars.next();
                    out.push(match next {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        'v' => '\u{b}',
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        '\\' => '\\',
                        _ => '"',
                    });
                }
                _ => out.push(c),
            }
        } else {
            out.push(c);
        }
    }
    out
}

// ---------------------------------------------------------------- POFile

#[derive(Debug, Clone)]
pub struct POFile {
    pub entries: Vec<POEntry>,
    pub metadata: IndexMap<String, String>,
    pub header: String,
    pub metadata_is_fuzzy: bool,
    pub encoding: String,
    pub wrapwidth: usize,
    pub fpath: Option<PathBuf>,
    pub check_for_duplicates: bool,
}

impl Default for POFile {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            metadata: IndexMap::new(),
            header: String::new(),
            metadata_is_fuzzy: false,
            encoding: DEFAULT_ENCODING.to_string(),
            wrapwidth: 78,
            fpath: None,
            check_for_duplicates: false,
        }
    }
}

impl POFile {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn append(&mut self, entry: POEntry) -> GtResult<()> {
        if self.check_for_duplicates
            && self
                .find_msgid(&entry.msgid, entry.msgctxt.as_deref())
                .is_some()
        {
            return Err(GtError::new(format!(
                "Entry \"{}\" already exists",
                entry.msgid
            )));
        }
        self.entries.push(entry);
        Ok(())
    }

    pub fn insert(&mut self, index: usize, entry: POEntry) -> GtResult<()> {
        if self.check_for_duplicates
            && self
                .find_msgid(&entry.msgid, entry.msgctxt.as_deref())
                .is_some()
        {
            return Err(GtError::new(format!(
                "Entry \"{}\" already exists",
                entry.msgid
            )));
        }
        self.entries.insert(index, entry);
        Ok(())
    }

    /// polib find(st) with msgctxt filter; returns entry index.
    /// msgctxt=None means Python's default False (no context filter)
    /// only when called via find_msgid_any; here Some/None is exact
    /// match against entry.msgctxt when `exact_ctx` — see find below.
    pub fn find_msgid(&self, st: &str, msgctxt: Option<&str>) -> Option<usize> {
        // Mirrors find(st, by='msgid', msgctxt=<value>) where a falsy
        // msgctxt argument still filters when it is not False; gt/ only
        // reaches this via __contains__ (entry.msgctxt may be None).
        let matches: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.obsolete && e.msgid == st)
            .filter(|(_, e)| e.msgctxt.as_deref() == msgctxt)
            .map(|(i, _)| i)
            .collect();
        match matches.len() {
            0 => None,
            1 => Some(matches[0]),
            _ => {
                if msgctxt.is_none() || msgctxt == Some("") {
                    let mut found = None;
                    for &m in &matches {
                        if self.entries[m]
                            .msgctxt
                            .as_deref()
                            .is_none_or(|c| c.is_empty())
                        {
                            found = Some(m);
                        }
                    }
                    if found.is_some() {
                        return found;
                    }
                }
                Some(matches[0])
            }
        }
    }

    /// polib find('') as used for metadata extraction: no ctx filter.
    fn find_metadata_entry(&self) -> Option<usize> {
        let matches: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.obsolete && e.msgid.is_empty())
            .map(|(i, _)| i)
            .collect();
        match matches.len() {
            0 => None,
            1 => Some(matches[0]),
            _ => {
                // msgctxt=False is falsy: prefer entry with no msgctxt
                // (last such), else first match.
                let mut found = None;
                for &m in &matches {
                    if self.entries[m]
                        .msgctxt
                        .as_deref()
                        .is_none_or(|c| c.is_empty())
                    {
                        found = Some(m);
                    }
                }
                found.or(Some(matches[0]))
            }
        }
    }

    pub fn ordered_metadata(&self) -> Vec<(String, String)> {
        let mut metadata = self.metadata.clone();
        let data_order = [
            "Project-Id-Version",
            "Report-Msgid-Bugs-To",
            "POT-Creation-Date",
            "PO-Revision-Date",
            "Last-Translator",
            "Language-Team",
            "Language",
            "MIME-Version",
            "Content-Type",
            "Content-Transfer-Encoding",
            "Plural-Forms",
        ];
        let mut ordered: Vec<(String, String)> = Vec::new();
        for data in data_order {
            if let Some(value) = metadata.shift_remove(data) {
                ordered.push((data.to_string(), value));
            }
        }
        let mut keys: Vec<String> = metadata.keys().cloned().collect();
        keys.sort_by_cached_key(|a| natural_key(a));
        for data in keys {
            ordered.push((data.clone(), metadata[&data].clone()));
        }
        ordered
    }

    pub fn metadata_as_entry(&self) -> POEntry {
        let mut e = POEntry::default();
        let mdata = self.ordered_metadata();
        if !mdata.is_empty() {
            let strs: Vec<String> = mdata
                .iter()
                .map(|(name, value)| format!("{name}: {value}"))
                .collect();
            e.msgstr = strs.join("\n") + "\n";
        }
        if self.metadata_is_fuzzy {
            e.flags.push("fuzzy".to_string());
        }
        e
    }

    /// polib POFile.__unicode__
    pub fn serialize(&self) -> String {
        let mut ret = String::new();
        for header in self.header.split('\n') {
            if header.is_empty() {
                ret.push_str("#\n");
            } else if header.starts_with(',') || header.starts_with(':') {
                ret.push_str(&format!("#{header}\n"));
            } else {
                ret.push_str(&format!("# {header}\n"));
            }
        }
        let mut entries: Vec<String> = Vec::new();
        entries.push(self.metadata_as_entry().render(self.wrapwidth));
        for e in self.entries.iter().filter(|e| !e.obsolete) {
            entries.push(e.render(self.wrapwidth));
        }
        for e in self.entries.iter().filter(|e| e.obsolete) {
            entries.push(e.render(self.wrapwidth));
        }
        ret + &entries.join("\n")
    }

    /// polib save(fpath): write in self.encoding, text mode
    /// (\n -> \r\n on Windows). Sets fpath if it was None.
    pub fn save(&mut self, fpath: &Path) -> GtResult<()> {
        let contents = self.serialize();
        let bytes = encode_str(&contents, &self.encoding)?;
        let bytes = if cfg!(windows) {
            // io.open(..., 'w', newline=None) translates \n to os.linesep
            let text = decode_bytes(&bytes, &self.encoding)?;
            encode_str(&text.replace('\n', "\r\n"), &self.encoding)?
        } else {
            bytes
        };
        std::fs::write(fpath, bytes).map_err(|e| GtError::new(py_os_error(&e, Some(fpath))))?;
        if self.fpath.is_none() {
            self.fpath = Some(fpath.to_path_buf());
        }
        Ok(())
    }

    /// polib save() with no argument.
    pub fn save_fpath(&mut self) -> GtResult<()> {
        match self.fpath.clone() {
            Some(path) => self.save(&path),
            None => Err(GtError::new(
                "You must provide a file path to save() method",
            )),
        }
    }
}

impl std::fmt::Display for POFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.serialize())
    }
}

/// natural_sort key: re.split('([0-9]+)', key), digit runs as int,
/// other parts lowercased.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum NaturalPart {
    // (stripped-length, digits) compares as arbitrary-precision int;
    // variant order never decides in practice (see research notes).
    Int(usize, String),
    Str(String),
}

fn natural_key(key: &str) -> Vec<NaturalPart> {
    let mut parts: Vec<NaturalPart> = Vec::new();
    let mut cur = String::new();
    let mut cur_digit: Option<bool> = None;
    let flush = |cur: &mut String, digit: bool, parts: &mut Vec<NaturalPart>| {
        if digit {
            let stripped = cur.trim_start_matches('0');
            parts.push(NaturalPart::Int(stripped.len(), stripped.to_string()));
        } else {
            parts.push(NaturalPart::Str(cur.to_lowercase()));
        }
        cur.clear();
    };
    if key.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        parts.push(NaturalPart::Str(String::new()));
    }
    for c in key.chars() {
        let digit = c.is_ascii_digit();
        match cur_digit {
            Some(d) if d != digit => {
                flush(&mut cur, d, &mut parts);
                cur_digit = Some(digit);
            }
            None => cur_digit = Some(digit),
            _ => {}
        }
        cur.push(c);
    }
    // re.split always yields a trailing string part (possibly empty)
    match cur_digit {
        Some(true) => {
            flush(&mut cur, true, &mut parts);
            parts.push(NaturalPart::Str(String::new()));
        }
        Some(false) => flush(&mut cur, false, &mut parts),
        None => parts.push(NaturalPart::Str(String::new())),
    }
    parts
}

// ------------------------------------------------------------- textwrap
// CPython textwrap.TextWrapper with break_long_words=False, as polib
// calls it. Whitespace is munged first (expandtabs + ws -> space).

fn expand_tabs(text: &str, tabsize: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut col = 0usize;
    for c in text.chars() {
        match c {
            '\t' => {
                let n = tabsize - (col % tabsize);
                out.push_str(&" ".repeat(n));
                col += n;
            }
            '\n' | '\r' => {
                out.push(c);
                col = 0;
            }
            _ => {
                out.push(c);
                col += 1;
            }
        }
    }
    out
}

fn is_word_char(c: char) -> bool {
    // Python re \w (unicode): alphanumeric + underscore
    c == '_' || c.is_alphanumeric()
}

fn is_letter(c: char) -> bool {
    // [^\d\W]
    is_word_char(c) && !c.is_numeric()
}

fn is_word_punct(c: char) -> bool {
    // [\w!"'&.,?]
    is_word_char(c) || matches!(c, '!' | '"' | '\'' | '&' | '.' | ',' | '?')
}

/// wordsep_re.split(text) with empty chunks removed. Text has already
/// been whitespace-munged, so the only whitespace char is ' '.
fn textwrap_split(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut chunks: Vec<String> = Vec::new();
    let mut pos = 0usize;
    while pos < n {
        if chars[pos] == ' ' {
            let start = pos;
            while pos < n && chars[pos] == ' ' {
                pos += 1;
            }
            chunks.push(chars[start..pos].iter().collect());
            continue;
        }
        // em-dash between words: (?<=wp) -{2,} (?=\w)
        if chars[pos] == '-' && pos > 0 && is_word_punct(chars[pos - 1]) {
            let mut end = pos;
            while end < n && chars[end] == '-' {
                end += 1;
            }
            if end - pos >= 2 && end < n && is_word_char(chars[end]) {
                chunks.push(chars[pos..end].iter().collect());
                pos = end;
                continue;
            }
        }
        // word, possibly hyphenated: nws+? (?: hyphen | end | em-dash )
        let word_end = {
            let mut e = pos;
            while e < n && chars[e] != ' ' {
                e += 1;
            }
            e
        };
        let mut end = pos + 1;
        let chosen = loop {
            // hyphenated: chunk ends with '-', lookbehind letter rules,
            // lookahead letter -? letter
            if chars[end - 1] == '-' && end < n {
                let lookbehind =
                    (end >= 3 && is_letter(chars[end - 3]) && is_letter(chars[end - 2]))
                        || (end >= 4
                            && is_letter(chars[end - 4])
                            && chars[end - 3] == '-'
                            && is_letter(chars[end - 2]));
                let lookahead = is_letter(chars[end])
                    && ((end + 1 < n && is_letter(chars[end + 1]))
                        || (end + 2 < n && chars[end + 1] == '-' && is_letter(chars[end + 2])));
                if lookbehind && lookahead {
                    break end;
                }
            }
            // end of word
            if end == word_end {
                break end;
            }
            // em-dash: (?<=wp) (?=-{2,}\w)
            if is_word_punct(chars[end - 1])
                && end + 1 < n
                && chars[end] == '-'
                && chars[end + 1] == '-'
            {
                let mut e = end;
                while e < n && chars[e] == '-' {
                    e += 1;
                }
                if e < n && is_word_char(chars[e]) {
                    break end;
                }
            }
            end += 1;
        };
        chunks.push(chars[pos..chosen].iter().collect());
        pos = chosen;
    }
    chunks
}

pub fn textwrap_wrap(
    text: &str,
    width: usize,
    initial_indent: &str,
    subsequent_indent: &str,
    drop_whitespace: bool,
) -> Vec<String> {
    let munged: String = expand_tabs(text, 8)
        .chars()
        .map(|c| {
            if matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut chunks = textwrap_split(&munged);
    chunks.reverse();
    let mut lines: Vec<String> = Vec::new();
    while !chunks.is_empty() {
        let mut cur_line: Vec<String> = Vec::new();
        let mut cur_len = 0usize;
        let indent = if lines.is_empty() {
            initial_indent
        } else {
            subsequent_indent
        };
        let line_width = width.saturating_sub(indent.chars().count());
        if drop_whitespace && !lines.is_empty() && py_strip(chunks.last().unwrap()).is_empty() {
            chunks.pop();
        }
        while let Some(next) = chunks.last() {
            let l = next.chars().count();
            if cur_len + l <= line_width {
                cur_len += l;
                cur_line.push(chunks.pop().unwrap());
            } else {
                break;
            }
        }
        // next chunk too big for any line; break_long_words=False
        if let Some(next) = chunks.last() {
            if next.chars().count() > line_width && cur_line.is_empty() {
                cur_line.push(chunks.pop().unwrap());
                cur_len = cur_line.iter().map(|c| c.chars().count()).sum();
            }
        }
        if drop_whitespace && cur_line.last().is_some_and(|c| py_strip(c).is_empty()) {
            cur_line.pop();
        }
        if !cur_line.is_empty() {
            lines.push(format!("{indent}{}", cur_line.join("")));
        }
        let _ = cur_len;
    }
    lines
}

// ------------------------------------------------------------ splitlines

fn is_line_boundary(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r'
            | '\u{b}'
            | '\u{c}'
            | '\u{1c}'
            | '\u{1d}'
            | '\u{1e}'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// str.splitlines(True)
pub fn splitlines_keep(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut start = 0usize;
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < s.len() {
        let c = s[i..].chars().next().unwrap();
        if is_line_boundary(c) {
            let mut end = i + c.len_utf8();
            if c == '\r' && end < s.len() && bytes[end] == b'\n' {
                end += 1;
            }
            out.push(s[start..end].to_string());
            start = end;
            i = end;
        } else {
            i += c.len_utf8();
        }
    }
    if start < s.len() {
        out.push(s[start..].to_string());
    }
    out
}

/// str.splitlines()
pub fn splitlines(s: &str) -> Vec<String> {
    splitlines_keep(s)
        .into_iter()
        .map(|line| line.trim_end_matches(is_line_boundary).to_string())
        .collect()
}

// -------------------------------------------------------------- encoding
// Python codec support for the charsets a PO Content-Type plausibly
// names. Single-byte tables below were generated from CPython 3.12
// codecs (bytes 0x80..0xFF, ffff = undefined). Multibyte CJK codecs
// (shift_jis, gbk, big5, euc_*, iso2022_*) are recognized by
// detect_encoding but not decode/encode-able here yet; see report.

/// (canonical name, hex table for 0x80..=0xFF)
static SINGLE_BYTE_TABLES: &[(&str, &str)] = &[
    (
        "iso8859_2",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a0010402d8014100a4013d015a00a700a80160015e0164017900ad017d017b00b0010502db014200b4013e015b02c700b80161015f0165017a02dd017e017c015400c100c2010200c40139010600c7010c00c9011800cb011a00cd00ce010e01100143014700d300d4015000d600d70158016e00da017000dc00dd016200df015500e100e2010300e4013a010700e7010d00e9011900eb011b00ed00ee010f01110144014800f300f4015100f600f70159016f00fa017100fc00fd016302d9",
    ),
    (
        "iso8859_3",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a0012602d800a300a4ffff012400a700a80130015e011e013400adffff017b00b0012700b200b300b400b5012500b700b80131015f011f013500bdffff017c00c000c100c2ffff00c4010a010800c700c800c900ca00cb00cc00cd00ce00cfffff00d100d200d300d4012000d600d7011c00d900da00db00dc016c015c00df00e000e100e2ffff00e4010b010900e700e800e900ea00eb00ec00ed00ee00efffff00f100f200f300f4012100f600f7011d00f900fa00fb00fc016d015d02d9",
    ),
    (
        "iso8859_4",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a001040138015600a40128013b00a700a8016001120122016600ad017d00af00b0010502db015700b40129013c02c700b80161011301230167014a017e014b010000c100c200c300c400c500c6012e010c00c9011800cb011600cd00ce012a01100145014c013600d400d500d600d700d8017200da00db00dc0168016a00df010100e100e200e300e400e500e6012f010d00e9011900eb011700ed00ee012b01110146014d013700f400f500f600f700f8017300fa00fb00fc0169016b02d9",
    ),
    (
        "iso8859_5",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a0040104020403040404050406040704080409040a040b040c00ad040e040f0410041104120413041404150416041704180419041a041b041c041d041e041f0420042104220423042404250426042704280429042a042b042c042d042e042f0430043104320433043404350436043704380439043a043b043c043d043e043f0440044104420443044404450446044704480449044a044b044c044d044e044f2116045104520453045404550456045704580459045a045b045c00a7045e045f",
    ),
    (
        "iso8859_6",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a0ffffffffffff00a4ffffffffffffffffffffffffffff060c00adffffffffffffffffffffffffffffffffffffffffffffffffffff061bffffffffffff061fffff062106220623062406250626062706280629062a062b062c062d062e062f0630063106320633063406350636063706380639063affffffffffffffffffff0640064106420643064406450646064706480649064a064b064c064d064e064f065006510652ffffffffffffffffffffffffffffffffffffffffffffffffffff",
    ),
    (
        "iso8859_7",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a02018201900a320ac20af00a600a700a800a9037a00ab00ac00adffff201500b000b100b200b303840385038600b703880389038a00bb038c00bd038e038f0390039103920393039403950396039703980399039a039b039c039d039e039f03a003a1ffff03a303a403a503a603a703a803a903aa03ab03ac03ad03ae03af03b003b103b203b303b403b503b603b703b803b903ba03bb03bc03bd03be03bf03c003c103c203c303c403c503c603c703c803c903ca03cb03cc03cd03ceffff",
    ),
    (
        "iso8859_8",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a0ffff00a200a300a400a500a600a700a800a900d700ab00ac00ad00ae00af00b000b100b200b300b400b500b600b700b800b900f700bb00bc00bd00beffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff201705d005d105d205d305d405d505d605d705d805d905da05db05dc05dd05de05df05e005e105e205e305e405e505e605e705e805e905eaffffffff200e200fffff",
    ),
    (
        "iso8859_9",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a000a100a200a300a400a500a600a700a800a900aa00ab00ac00ad00ae00af00b000b100b200b300b400b500b600b700b800b900ba00bb00bc00bd00be00bf00c000c100c200c300c400c500c600c700c800c900ca00cb00cc00cd00ce00cf011e00d100d200d300d400d500d600d700d800d900da00db00dc0130015e00df00e000e100e200e300e400e500e600e700e800e900ea00eb00ec00ed00ee00ef011f00f100f200f300f400f500f600f700f800f900fa00fb00fc0131015f00ff",
    ),
    (
        "iso8859_10",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a0010401120122012a0128013600a7013b011001600166017d00ad016a014a00b0010501130123012b0129013700b7013c011101610167017e2015016b014b010000c100c200c300c400c500c6012e010c00c9011800cb011600cd00ce00cf00d00145014c00d300d400d500d6016800d8017200da00db00dc00dd00de00df010100e100e200e300e400e500e6012f010d00e9011900eb011700ed00ee00ef00f00146014d00f300f400f500f6016900f8017300fa00fb00fc00fd00fe0138",
    ),
    (
        "iso8859_11",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a00e010e020e030e040e050e060e070e080e090e0a0e0b0e0c0e0d0e0e0e0f0e100e110e120e130e140e150e160e170e180e190e1a0e1b0e1c0e1d0e1e0e1f0e200e210e220e230e240e250e260e270e280e290e2a0e2b0e2c0e2d0e2e0e2f0e300e310e320e330e340e350e360e370e380e390e3affffffffffffffff0e3f0e400e410e420e430e440e450e460e470e480e490e4a0e4b0e4c0e4d0e4e0e4f0e500e510e520e530e540e550e560e570e580e590e5a0e5bffffffffffffffff",
    ),
    (
        "iso8859_13",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a0201d00a200a300a4201e00a600a700d800a9015600ab00ac00ad00ae00c600b000b100b200b3201c00b500b600b700f800b9015700bb00bc00bd00be00e60104012e0100010600c400c501180112010c00c90179011601220136012a013b01600143014500d3014c00d500d600d701720141015a016a00dc017b017d00df0105012f0101010700e400e501190113010d00e9017a011701230137012b013c01610144014600f3014d00f500f600f701730142015b016b00fc017c017e2019",
    ),
    (
        "iso8859_14",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a01e021e0300a3010a010b1e0a00a71e8000a91e821e0b1ef200ad00ae01781e1e1e1f012001211e401e4100b61e561e811e571e831e601ef31e841e851e6100c000c100c200c300c400c500c600c700c800c900ca00cb00cc00cd00ce00cf017400d100d200d300d400d500d61e6a00d800d900da00db00dc00dd017600df00e000e100e200e300e400e500e600e700e800e900ea00eb00ec00ed00ee00ef017500f100f200f300f400f500f61e6b00f800f900fa00fb00fc00fd017700ff",
    ),
    (
        "iso8859_15",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a000a100a200a320ac00a5016000a7016100a900aa00ab00ac00ad00ae00af00b000b100b200b3017d00b500b600b7017e00b900ba00bb01520153017800bf00c000c100c200c300c400c500c600c700c800c900ca00cb00cc00cd00ce00cf00d000d100d200d300d400d500d600d700d800d900da00db00dc00dd00de00df00e000e100e200e300e400e500e600e700e800e900ea00eb00ec00ed00ee00ef00f000f100f200f300f400f500f600f700f800f900fa00fb00fc00fd00fe00ff",
    ),
    (
        "iso8859_16",
        "0080008100820083008400850086008700880089008a008b008c008d008e008f0090009100920093009400950096009700980099009a009b009c009d009e009f00a001040105014120ac201e016000a7016100a9021800ab017900ad017a017b00b000b1010c0142017d201d00b600b7017e010d021900bb015201530178017c00c000c100c2010200c4010600c600c700c800c900ca00cb00cc00cd00ce00cf0110014300d200d300d4015000d6015a017000d900da00db00dc0118021a00df00e000e100e2010300e4010700e600e700e800e900ea00eb00ec00ed00ee00ef0111014400f200f300f4015100f6015b017100f900fa00fb00fc0119021b00ff",
    ),
    (
        "windows_1250",
        "20acffff201affff201e202620202021ffff203001602039015a0164017d0179ffff20182019201c201d202220132014ffff21220161203a015b0165017e017a00a002c702d8014100a4010400a600a700a800a9015e00ab00ac00ad00ae017b00b000b102db014200b400b500b600b700b80105015f00bb013d02dd013e017c015400c100c2010200c40139010600c7010c00c9011800cb011a00cd00ce010e01100143014700d300d4015000d600d70158016e00da017000dc00dd016200df015500e100e2010300e4013a010700e7010d00e9011900eb011b00ed00ee010f01110144014800f300f4015100f600f70159016f00fa017100fc00fd016302d9",
    ),
    (
        "windows_1251",
        "04020403201a0453201e20262020202120ac203004092039040a040c040b040f045220182019201c201d202220132014ffff21220459203a045a045c045b045f00a0040e045e040800a4049000a600a7040100a9040400ab00ac00ad00ae040700b000b104060456049100b500b600b704512116045400bb04580405045504570410041104120413041404150416041704180419041a041b041c041d041e041f0420042104220423042404250426042704280429042a042b042c042d042e042f0430043104320433043404350436043704380439043a043b043c043d043e043f0440044104420443044404450446044704480449044a044b044c044d044e044f",
    ),
    (
        "windows_1252",
        "20acffff201a0192201e20262020202102c62030016020390152ffff017dffffffff20182019201c201d20222013201402dc21220161203a0153ffff017e017800a000a100a200a300a400a500a600a700a800a900aa00ab00ac00ad00ae00af00b000b100b200b300b400b500b600b700b800b900ba00bb00bc00bd00be00bf00c000c100c200c300c400c500c600c700c800c900ca00cb00cc00cd00ce00cf00d000d100d200d300d400d500d600d700d800d900da00db00dc00dd00de00df00e000e100e200e300e400e500e600e700e800e900ea00eb00ec00ed00ee00ef00f000f100f200f300f400f500f600f700f800f900fa00fb00fc00fd00fe00ff",
    ),
    (
        "windows_1253",
        "20acffff201a0192201e202620202021ffff2030ffff2039ffffffffffffffffffff20182019201c201d202220132014ffff2122ffff203affffffffffffffff00a00385038600a300a400a500a600a700a800a9ffff00ab00ac00ad00ae201500b000b100b200b3038400b500b600b703880389038a00bb038c00bd038e038f0390039103920393039403950396039703980399039a039b039c039d039e039f03a003a1ffff03a303a403a503a603a703a803a903aa03ab03ac03ad03ae03af03b003b103b203b303b403b503b603b703b803b903ba03bb03bc03bd03be03bf03c003c103c203c303c403c503c603c703c803c903ca03cb03cc03cd03ceffff",
    ),
    (
        "windows_1254",
        "20acffff201a0192201e20262020202102c62030016020390152ffffffffffffffff20182019201c201d20222013201402dc21220161203a0153ffffffff017800a000a100a200a300a400a500a600a700a800a900aa00ab00ac00ad00ae00af00b000b100b200b300b400b500b600b700b800b900ba00bb00bc00bd00be00bf00c000c100c200c300c400c500c600c700c800c900ca00cb00cc00cd00ce00cf011e00d100d200d300d400d500d600d700d800d900da00db00dc0130015e00df00e000e100e200e300e400e500e600e700e800e900ea00eb00ec00ed00ee00ef011f00f100f200f300f400f500f600f700f800f900fa00fb00fc0131015f00ff",
    ),
    (
        "windows_1255",
        "20acffff201a0192201e20262020202102c62030ffff2039ffffffffffffffffffff20182019201c201d20222013201402dc2122ffff203affffffffffffffff00a000a100a200a320aa00a500a600a700a800a900d700ab00ac00ad00ae00af00b000b100b200b300b400b500b600b700b800b900f700bb00bc00bd00be00bf05b005b105b205b305b405b505b605b705b805b9ffff05bb05bc05bd05be05bf05c005c105c205c305f005f105f205f305f4ffffffffffffffffffffffffffff05d005d105d205d305d405d505d605d705d805d905da05db05dc05dd05de05df05e005e105e205e305e405e505e605e705e805e905eaffffffff200e200fffff",
    ),
    (
        "windows_1256",
        "20ac067e201a0192201e20262020202102c6203006792039015206860698068806af20182019201c201d20222013201406a921220691203a0153200c200d06ba00a0060c00a200a300a400a500a600a700a800a906be00ab00ac00ad00ae00af00b000b100b200b300b400b500b600b700b800b9061b00bb00bc00bd00be061f06c1062106220623062406250626062706280629062a062b062c062d062e062f063006310632063306340635063600d7063706380639063a064006410642064300e0064400e2064506460647064800e700e800e900ea00eb0649064a00ee00ef064b064c064d064e00f4064f065000f7065100f9065200fb00fc200e200f06d2",
    ),
    (
        "windows_1257",
        "20acffff201affff201e202620202021ffff2030ffff2039ffff00a802c700b8ffff20182019201c201d202220132014ffff2122ffff203affff00af02dbffff00a0ffff00a200a300a4ffff00a600a700d800a9015600ab00ac00ad00ae00c600b000b100b200b300b400b500b600b700f800b9015700bb00bc00bd00be00e60104012e0100010600c400c501180112010c00c90179011601220136012a013b01600143014500d3014c00d500d600d701720141015a016a00dc017b017d00df0105012f0101010700e400e501190113010d00e9017a011701230137012b013c01610144014600f3014d00f500f600f701730142015b016b00fc017c017e02d9",
    ),
    (
        "windows_1258",
        "20acffff201a0192201e20262020202102c62030ffff20390152ffffffffffffffff20182019201c201d20222013201402dc2122ffff203a0153ffffffff017800a000a100a200a300a400a500a600a700a800a900aa00ab00ac00ad00ae00af00b000b100b200b300b400b500b600b700b800b900ba00bb00bc00bd00be00bf00c000c100c2010200c400c500c600c700c800c900ca00cb030000cd00ce00cf011000d1030900d300d401a000d600d700d800d900da00db00dc01af030300df00e000e100e2010300e400e500e600e700e800e900ea00eb030100ed00ee00ef011100f1032300f300f401a100f600f700f800f900fa00fb00fc01b020ab00ff",
    ),
    (
        "koi8_r",
        "25002502250c251025142518251c2524252c2534253c258025842588258c2590259125922593232025a02219221a22482264226500a0232100b000b200b700f725502551255204512553255425552556255725582559255a255b255c255d255e255f25602561040125622563256425652566256725682569256a256b256c00a9044e0430043104460434043504440433044504380439043a043b043c043d043e043f044f044004410442044304360432044c044b04370448044d04490447044a042e0410041104260414041504240413042504180419041a041b041c041d041e041f042f042004210422042304160412042c042b04170428042d04290427042a",
    ),
    (
        "koi8_u",
        "25002502250c251025142518251c2524252c2534253c258025842588258c2590259125922593232025a02219221a22482264226500a0232100b000b200b700f725502551255204510454255404560457255725582559255a255b0491255d255e255f25602561040104042563040604072566256725682569256a0490256c00a9044e0430043104460434043504440433044504380439043a043b043c043d043e043f044f044004410442044304360432044c044b04370448044d04490447044a042e0410041104260414041504240413042504180419041a041b041c041d041e041f042f042004210422042304160412042c042b04170428042d04290427042a",
    ),
    (
        "mac_roman",
        "00c400c500c700c900d100d600dc00e100e000e200e400e300e500e700e900e800ea00eb00ed00ec00ee00ef00f100f300f200f400f600f500fa00f900fb00fc202000b000a200a300a7202200b600df00ae00a9212200b400a8226000c600d8221e00b12264226500a500b522022211220f03c0222b00aa00ba03a900e600f800bf00a100ac221a01922248220600ab00bb202600a000c000c300d50152015320132014201c201d2018201900f725ca00ff0178204420ac2039203afb01fb02202100b7201a201e203000c200ca00c100cb00c800cd00ce00cf00cc00d300d4f8ff00d200da00db00d9013102c602dc00af02d802d902da00b802dd02db02c7",
    ),
];

fn single_byte_table(canonical: &str) -> Option<&'static str> {
    SINGLE_BYTE_TABLES
        .iter()
        .find(|(name, _)| *name == canonical)
        .map(|(_, table)| *table)
}

/// codecs.lookup() normalization + alias resolution for names we know.
/// Returns canonical internal name, or None if Python would raise
/// LookupError (or the codec is outside our known set).
fn lookup_encoding(name: &str) -> Option<String> {
    let mut norm = String::new();
    for c in name.trim().to_lowercase().chars() {
        let c = if c == '-' || c == ' ' { '_' } else { c };
        if c == '_' && norm.ends_with('_') {
            continue;
        }
        norm.push(c);
    }
    let canonical = match norm.as_str() {
        "utf_8" | "utf8" | "u8" | "cp65001" | "utf" => "utf-8",
        "utf_8_sig" => "utf-8-sig",
        "ascii" | "us_ascii" | "646" | "iso646_us" | "ansi_x3.4_1968" | "iso_ir_6" | "csascii"
        | "iso_646.irv_1991" | "iso646" | "ansi_x3.4_1986" => "ascii",
        "iso8859_1" | "iso_8859_1" | "iso8859" | "latin1" | "latin_1" | "latin" | "l1"
        | "iso_8859_1_1987" | "iso_ir_100" | "csisolatin1" | "cp819" | "819" => "iso8859-1",
        "utf_16" | "u16" => "utf-16",
        "utf_16_le" | "utf_16le" => "utf-16-le",
        "utf_16_be" | "utf_16be" => "utf-16-be",
        "utf_32" | "u32" => "utf-32",
        "utf_32_le" | "utf_32le" => "utf-32-le",
        "utf_32_be" | "utf_32be" => "utf-32-be",
        // windows-125x canonical Python names are cp125x
        "windows_1250" | "cp1250" => "windows_1250",
        "windows_1251" | "cp1251" => "windows_1251",
        "windows_1252" | "cp1252" => "windows_1252",
        "windows_1253" | "cp1253" => "windows_1253",
        "windows_1254" | "cp1254" => "windows_1254",
        "windows_1255" | "cp1255" => "windows_1255",
        "windows_1256" | "cp1256" => "windows_1256",
        "windows_1257" | "cp1257" => "windows_1257",
        "windows_1258" | "cp1258" => "windows_1258",
        "koi8_r" | "koi8r" | "cskoi8r" => "koi8_r",
        "koi8_u" | "koi8u" => "koi8_u",
        "mac_roman" | "macroman" | "macintosh" | "csmacintosh" | "mac" => "mac_roman",
        // known to Python, unsupported for decode/encode here
        "shift_jis" | "sjis" | "s_jis" | "shiftjis" | "csshiftjis" | "ms932" | "mskanji"
        | "cp932" | "932" => "shift_jis",
        "shift_jis_2004" | "sjis_2004" | "shift_jisx0213" | "sjisx0213" => "shift_jis_2004",
        "euc_jp" | "eucjp" | "ujis" | "u_jis" | "cseucpkdfmtjapanese" => "euc_jp",
        "euc_jis_2004" | "eucjis2004" | "euc_jisx0213" | "eucjisx0213" => "euc_jis_2004",
        "iso2022_jp" | "iso_2022_jp" | "csiso2022jp" => "iso2022_jp",
        "iso2022_jp_1" | "iso2022_jp_2" | "iso2022_jp_2004" | "iso2022_jp_3" | "iso2022_jp_ext"
        | "iso2022_kr" | "csiso2022kr" => "iso2022_jp_ext",
        "gb2312" | "chinese" | "csiso58gb231280" | "euc_cn" | "euccn" | "gb2312_1980"
        | "gb2312_80" | "iso_ir_58" => "gb2312",
        "gbk" | "936" | "cp936" | "ms936" => "gbk",
        "gb18030" | "gb18030_2000" => "gb18030",
        "big5" | "big5_tw" | "csbig5" | "950" | "cp950" => "big5",
        "big5hkscs" | "big5_hkscs" => "big5hkscs",
        "euc_kr" | "euckr" | "korean" | "ks_c_5601" | "ksc5601" | "ks_x_1001" | "csksc56011987"
        | "iso_ir_149" => "euc_kr",
        "cp949" | "949" | "uhc" | "ms949" => "cp949",
        "johab" | "cp1361" | "ms1361" => "johab",
        "hz" | "hz_gb" | "hz_gb_2312" => "hz",
        "utf_7" | "u7" | "unicode_1_1_utf_7" => "utf-7",
        "punycode" | "idna" | "unicode_escape" | "raw_unicode_escape" | "undefined" | "charmap" => {
            return Some(norm.replace('_', "-"));
        }
        _ => {
            // iso8859_N / iso_8859_N / latinN families with tables
            let stripped = norm
                .strip_prefix("iso8859_")
                .or_else(|| norm.strip_prefix("iso_8859_"))
                .or_else(|| norm.strip_prefix("iso8859"))
                .or_else(|| norm.strip_prefix("iso_8859"));
            if let Some(num) = stripped {
                let candidate = format!("iso8859_{num}");
                if single_byte_table(&candidate).is_some() {
                    return Some(candidate);
                }
                return None;
            }
            if let Some(num) = norm.strip_prefix("latin") {
                let candidate = match num {
                    "2" => "iso8859_2",
                    "3" => "iso8859_3",
                    "4" => "iso8859_4",
                    "5" => "iso8859_9",
                    "6" => "iso8859_10",
                    "7" => "iso8859_13",
                    "8" => "iso8859_14",
                    "9" => "iso8859_15",
                    "10" => "iso8859_16",
                    _ => return None,
                };
                return Some(candidate.to_string());
            }
            if norm.starts_with("cp") && norm[2..].bytes().all(|b| b.is_ascii_digit()) {
                // Other cpNNN codecs exist in Python; recognized for
                // detect_encoding, unsupported for decode/encode.
                return Some(norm);
            }
            if norm.starts_with("mac_") || norm.starts_with("iso8859") {
                return Some(norm);
            }
            return None;
        }
    };
    Some(canonical.to_string())
}

pub fn charset_exists(charset: &str) -> bool {
    lookup_encoding(charset).is_some()
}

fn py_char_repr(c: char) -> String {
    // Python repr of a one-char string, as in UnicodeEncodeError text
    match c {
        '\'' => "\"'\"".to_string(),
        '"' => "'\"'".to_string(),
        '\\' => "'\\\\'".to_string(),
        '\n' => "'\\n'".to_string(),
        '\r' => "'\\r'".to_string(),
        '\t' => "'\\t'".to_string(),
        c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
            format!("'\\x{:02x}'", c as u32)
        }
        c if (c as u32) < 0x7f => format!("'{c}'"),
        c if (c as u32) <= 0xff => format!("'\\x{:02x}'", c as u32),
        c if (c as u32) <= 0xffff => format!("'\\u{:04x}'", c as u32),
        c => format!("'\\U{:08x}'", c as u32),
    }
}

fn decode_utf8(bytes: &[u8], encoding_label: &str) -> GtResult<String> {
    // Manual scan so error span/reason match CPython exactly.
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            i += 1;
            continue;
        }
        let (need, lo, hi): (usize, u8, u8) = match b {
            0xc2..=0xdf => (2, 0x80, 0xbf),
            0xe0 => (3, 0xa0, 0xbf),
            0xe1..=0xec => (3, 0x80, 0xbf),
            0xed => (3, 0x80, 0x9f),
            0xee..=0xef => (3, 0x80, 0xbf),
            0xf0 => (4, 0x90, 0xbf),
            0xf1..=0xf3 => (4, 0x80, 0xbf),
            0xf4 => (4, 0x80, 0x8f),
            _ => {
                return Err(GtError::new(format!(
                    "'{encoding_label}' codec can't decode byte 0x{b:02x} in position {i}: invalid start byte"
                )));
            }
        };
        let mut valid = 1usize;
        let mut reason = "invalid continuation byte";
        for k in 1..need {
            if i + k >= bytes.len() {
                reason = "unexpected end of data";
                break;
            }
            let cb = bytes[i + k];
            let (clo, chi) = if k == 1 { (lo, hi) } else { (0x80, 0xbf) };
            if cb < clo || cb > chi {
                break;
            }
            valid += 1;
        }
        if valid < need {
            if valid == 1 {
                return Err(GtError::new(format!(
                    "'{encoding_label}' codec can't decode byte 0x{b:02x} in position {i}: {reason}"
                )));
            }
            return Err(GtError::new(format!(
                "'{encoding_label}' codec can't decode bytes in position {i}-{}: {reason}",
                i + valid - 1
            )));
        }
        i += need;
    }
    Ok(String::from_utf8(bytes.to_vec()).unwrap())
}

fn decode_utf16(bytes: &[u8], little: bool, label: &str) -> GtResult<String> {
    if bytes.len() % 2 != 0 {
        let pos = bytes.len() - 1;
        return Err(GtError::new(format!(
            "'{label}' codec can't decode byte 0x{:02x} in position {pos}: truncated data",
            bytes[pos]
        )));
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|p| {
            if little {
                u16::from_le_bytes([p[0], p[1]])
            } else {
                u16::from_be_bytes([p[0], p[1]])
            }
        })
        .collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < units.len() {
        let u = units[i];
        if (0xd800..0xdc00).contains(&u) {
            if i + 1 >= units.len() {
                return Err(GtError::new(format!(
                    "'{label}' codec can't decode bytes in position {}-{}: unexpected end of data",
                    i * 2,
                    i * 2 + 1
                )));
            }
            let v = units[i + 1];
            if !(0xdc00..0xe000).contains(&v) {
                return Err(GtError::new(format!(
                    "'{label}' codec can't decode bytes in position {}-{}: illegal UTF-16 surrogate",
                    i * 2,
                    i * 2 + 1
                )));
            }
            let cp = 0x10000 + (((u as u32 - 0xd800) << 10) | (v as u32 - 0xdc00));
            out.push(char::from_u32(cp).unwrap());
            i += 2;
        } else if (0xdc00..0xe000).contains(&u) {
            return Err(GtError::new(format!(
                "'{label}' codec can't decode bytes in position {}-{}: illegal encoding",
                i * 2,
                i * 2 + 1
            )));
        } else {
            out.push(char::from_u32(u as u32).unwrap());
            i += 1;
        }
    }
    Ok(out)
}

fn decode_utf32(bytes: &[u8], little: bool, label: &str) -> GtResult<String> {
    if bytes.len() % 4 != 0 {
        let pos = bytes.len() - (bytes.len() % 4);
        return Err(GtError::new(format!(
            "'{label}' codec can't decode bytes in position {pos}-{}: truncated data",
            bytes.len() - 1
        )));
    }
    let mut out = String::new();
    for (i, p) in bytes.chunks_exact(4).enumerate() {
        let v = if little {
            u32::from_le_bytes([p[0], p[1], p[2], p[3]])
        } else {
            u32::from_be_bytes([p[0], p[1], p[2], p[3]])
        };
        match char::from_u32(v) {
            Some(c) => out.push(c),
            None => {
                return Err(GtError::new(format!(
                    "'{label}' codec can't decode bytes in position {}-{}: code point not in range(0x110000)",
                    i * 4,
                    i * 4 + 3
                )));
            }
        }
    }
    Ok(out)
}

/// bytes.decode(encoding) for supported encodings; error text mirrors
/// Python UnicodeDecodeError / LookupError.
pub fn decode_bytes(bytes: &[u8], encoding: &str) -> GtResult<String> {
    let canonical = match lookup_encoding(encoding) {
        Some(c) => c,
        None => return Err(GtError::new(format!("unknown encoding: {encoding}"))),
    };
    match canonical.as_str() {
        "utf-8" => decode_utf8(bytes, "utf-8"),
        "utf-8-sig" => {
            let stripped = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
            // Python error positions count from after the BOM
            decode_utf8(stripped, "utf-8")
        }
        "ascii" => {
            for (i, b) in bytes.iter().enumerate() {
                if *b >= 0x80 {
                    return Err(GtError::new(format!(
                        "'ascii' codec can't decode byte 0x{b:02x} in position {i}: ordinal not in range(128)"
                    )));
                }
            }
            Ok(bytes.iter().map(|b| *b as char).collect())
        }
        "iso8859-1" => Ok(bytes.iter().map(|b| *b as char).collect()),
        "utf-16" => {
            if bytes.starts_with(&[0xff, 0xfe]) {
                decode_utf16(&bytes[2..], true, "utf-16-le")
            } else if bytes.starts_with(&[0xfe, 0xff]) {
                decode_utf16(&bytes[2..], false, "utf-16-be")
            } else {
                decode_utf16(bytes, true, "utf-16-le")
            }
        }
        "utf-16-le" => decode_utf16(bytes, true, "utf-16-le"),
        "utf-16-be" => decode_utf16(bytes, false, "utf-16-be"),
        "utf-32" => {
            if bytes.starts_with(&[0xff, 0xfe, 0x00, 0x00]) {
                decode_utf32(&bytes[4..], true, "utf-32-le")
            } else if bytes.starts_with(&[0x00, 0x00, 0xfe, 0xff]) {
                decode_utf32(&bytes[4..], false, "utf-32-be")
            } else {
                decode_utf32(bytes, true, "utf-32-le")
            }
        }
        "utf-32-le" => decode_utf32(bytes, true, "utf-32-le"),
        "utf-32-be" => decode_utf32(bytes, false, "utf-32-be"),
        other => {
            if let Some(table) = single_byte_table(other) {
                let mut out = String::with_capacity(bytes.len());
                for (i, b) in bytes.iter().enumerate() {
                    if *b < 0x80 {
                        out.push(*b as char);
                    } else {
                        let idx = (*b as usize - 0x80) * 4;
                        let cp = u32::from_str_radix(&table[idx..idx + 4], 16).unwrap();
                        if cp == 0xffff {
                            return Err(GtError::new(format!(
                                "'charmap' codec can't decode byte 0x{b:02x} in position {i}: character maps to <undefined>"
                            )));
                        }
                        out.push(char::from_u32(cp).unwrap());
                    }
                }
                Ok(out)
            } else if ascii_compatible(other)
                && bytes.iter().all(|b| *b < 0x80)
                && !(other.starts_with("iso2022") && bytes.contains(&0x1b))
            {
                // Multibyte CJK codecs are ASCII identity; non-ASCII
                // content still needs a real codec (see report).
                Ok(bytes.iter().map(|b| *b as char).collect())
            } else {
                Err(GtError::new(format!(
                    "unsupported encoding in Rust port: {encoding}"
                )))
            }
        }
    }
}

fn ascii_compatible(canonical: &str) -> bool {
    matches!(
        canonical,
        "shift_jis"
            | "shift_jis_2004"
            | "euc_jp"
            | "euc_jis_2004"
            | "iso2022_jp"
            | "iso2022_jp_ext"
            | "gb2312"
            | "gbk"
            | "gb18030"
            | "big5"
            | "big5hkscs"
            | "euc_kr"
            | "cp949"
            | "johab"
    )
}

/// str.encode(encoding) for supported encodings.
pub fn encode_str(text: &str, encoding: &str) -> GtResult<Vec<u8>> {
    let canonical = match lookup_encoding(encoding) {
        Some(c) => c,
        None => return Err(GtError::new(format!("unknown encoding: {encoding}"))),
    };
    match canonical.as_str() {
        "utf-8" => Ok(text.as_bytes().to_vec()),
        "utf-8-sig" => {
            let mut out = vec![0xef, 0xbb, 0xbf];
            out.extend_from_slice(text.as_bytes());
            Ok(out)
        }
        "ascii" => {
            let mut out = Vec::with_capacity(text.len());
            for (i, c) in text.chars().enumerate() {
                if (c as u32) >= 0x80 {
                    return Err(GtError::new(format!(
                        "'ascii' codec can't encode character {} in position {i}: ordinal not in range(128)",
                        py_char_repr(c)
                    )));
                }
                out.push(c as u8);
            }
            Ok(out)
        }
        "iso8859-1" => {
            let mut out = Vec::with_capacity(text.len());
            for (i, c) in text.chars().enumerate() {
                if (c as u32) > 0xff {
                    return Err(GtError::new(format!(
                        "'latin-1' codec can't encode character {} in position {i}: ordinal not in range(256)",
                        py_char_repr(c)
                    )));
                }
                out.push(c as u8);
            }
            Ok(out)
        }
        "utf-16" => {
            let mut out = vec![0xff, 0xfe];
            for u in text.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            Ok(out)
        }
        "utf-16-le" => Ok(text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()),
        "utf-16-be" => Ok(text.encode_utf16().flat_map(|u| u.to_be_bytes()).collect()),
        "utf-32" => {
            let mut out = vec![0xff, 0xfe, 0x00, 0x00];
            for c in text.chars() {
                out.extend_from_slice(&(c as u32).to_le_bytes());
            }
            Ok(out)
        }
        "utf-32-le" => Ok(text
            .chars()
            .flat_map(|c| (c as u32).to_le_bytes())
            .collect()),
        "utf-32-be" => Ok(text
            .chars()
            .flat_map(|c| (c as u32).to_be_bytes())
            .collect()),
        other => {
            if let Some(table) = single_byte_table(other) {
                let mut reverse: BTreeMap<char, u8> = BTreeMap::new();
                for i in 0..128usize {
                    let cp = u32::from_str_radix(&table[i * 4..i * 4 + 4], 16).unwrap();
                    if cp != 0xffff {
                        if let Some(c) = char::from_u32(cp) {
                            reverse.entry(c).or_insert((i + 0x80) as u8);
                        }
                    }
                }
                let mut out = Vec::with_capacity(text.len());
                for (i, c) in text.chars().enumerate() {
                    if (c as u32) < 0x80 {
                        out.push(c as u8);
                    } else if let Some(b) = reverse.get(&c) {
                        out.push(*b);
                    } else {
                        return Err(GtError::new(format!(
                            "'charmap' codec can't encode character {} in position {i}: character maps to <undefined>",
                            py_char_repr(c)
                        )));
                    }
                }
                Ok(out)
            } else if ascii_compatible(other)
                && text.chars().all(|c| (c as u32) < 0x80)
                && !(other.starts_with("iso2022") && text.contains('\u{1b}'))
            {
                Ok(text.as_bytes().to_vec())
            } else {
                Err(GtError::new(format!(
                    "unsupported encoding in Rust port: {encoding}"
                )))
            }
        }
    }
}

// --------------------------------------------------------- detect_encoding

/// Search one haystack (bytes) for the polib charset pattern:
/// `"?Content-Type:.+? charset=([\w\-:\.]+)` with `.` not matching \n
/// and bytes \w = [A-Za-z0-9_]. Returns the charset group.
fn search_charset_bytes(haystack: &[u8]) -> Option<String> {
    let needle = b"Content-Type:";
    let mut start = 0usize;
    while start + needle.len() <= haystack.len() {
        let pos = haystack[start..]
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|p| start + p)?;
        // .+? charset= : at least one char, no \n, lazy
        let after = pos + needle.len();
        let mut i = after;
        let mut found = None;
        while i < haystack.len() && haystack[i] != b'\n' {
            if i > after && haystack[i..].starts_with(b" charset=") {
                let cs_start = i + b" charset=".len();
                let mut cs_end = cs_start;
                while cs_end < haystack.len() {
                    let b = haystack[cs_end];
                    if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'.') {
                        cs_end += 1;
                    } else {
                        break;
                    }
                }
                if cs_end > cs_start {
                    found = Some(String::from_utf8_lossy(&haystack[cs_start..cs_end]).into_owned());
                    break;
                }
            }
            i += 1;
        }
        if found.is_some() {
            return found;
        }
        start = pos + 1;
    }
    None
}

/// polib.detect_encoding(bytes) — gt/export.py path.
pub fn detect_encoding(data: &[u8]) -> String {
    if let Some(enc) = search_charset_bytes(data) {
        let enc = py_strip(&enc).to_string();
        if charset_exists(&enc) {
            return enc;
        }
    }
    DEFAULT_ENCODING.to_string()
}

/// polib.detect_encoding(str content): pattern over text, \w unicode.
pub fn detect_encoding_str(content: &str) -> String {
    // Reuse byte search; charset group is ASCII in practice. A unicode
    // word char inside the group would differ, noted in report.
    detect_encoding(content.as_bytes())
}

/// polib.detect_encoding(path): per-line search, first line whose
/// charset exists wins; a line with an invalid charset does not stop
/// the search.
pub fn detect_encoding_path(path: &Path) -> String {
    if let Ok(data) = std::fs::read(path) {
        for line in data.split(|b| *b == b'\n') {
            if let Some(enc) = search_charset_bytes(line) {
                let enc = py_strip(&enc).to_string();
                if charset_exists(&enc) {
                    return enc;
                }
            }
        }
    }
    DEFAULT_ENCODING.to_string()
}

// ---------------------------------------------------------------- parser
// Faithful port of polib _POFileParser (state machine + handlers).

fn char_slice_from(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[i..],
        None => "",
    }
}

/// Python s[1:-1] on codepoints.
fn slice_1_minus_1(s: &str) -> &str {
    let count = s.chars().count();
    if count <= 2 {
        return "";
    }
    let start = s.char_indices().nth(1).unwrap().0;
    let end = s.char_indices().nth(count - 1).unwrap().0;
    &s[start..end]
}

/// Python str.split(None, maxsplit): whitespace runs, py whitespace set.
fn py_split_max(s: &str, maxsplit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = s;
    loop {
        rest = rest.trim_start_matches(py_is_space);
        if rest.is_empty() {
            break;
        }
        if out.len() == maxsplit {
            out.push(rest.to_string());
            break;
        }
        match rest.find(py_is_space) {
            Some(idx) => {
                out.push(rest[..idx].to_string());
                rest = &rest[idx..];
            }
            None => {
                out.push(rest.to_string());
                break;
            }
        }
    }
    out
}

fn py_split_ws(s: &str) -> Vec<String> {
    s.split(py_is_space)
        .filter(|p| !p.is_empty())
        .map(|p| p.to_string())
        .collect()
}

fn py_is_digit(s: &str) -> bool {
    // str.isdigit: Nd + digit-property chars; approximation covering
    // ASCII and common digit blocks (occurrence line numbers).
    !s.is_empty()
        && s.chars().all(|c| {
            c.is_ascii_digit()
                || matches!(c as u32,
                    0x00b2 | 0x00b3 | 0x00b9 | 0x1369..=0x1371
                    | 0x19da | 0x2070 | 0x2074..=0x2079 | 0x2080..=0x2089
                    | 0x2460..=0x2468 | 0x2474..=0x247c | 0x2488..=0x2490
                    | 0x24ea | 0x24f5..=0x24fd | 0x24ff | 0x2776..=0x277e
                    | 0x2780..=0x2788 | 0x278a..=0x2792 | 0x1f100..=0x1f10a)
                || c.is_numeric()
                    && (c as u32) < 0x3000
                    && !matches!(c as u32, 0x00bc..=0x00be | 0x2150..=0x215e | 0x2189)
        })
}

struct Parser {
    instance: POFile,
    current_line: usize,
    current_entry: POEntry,
    current_state: &'static str,
    current_token: String,
    msgstr_index: i64,
    entry_obsolete: bool,
}

impl Parser {
    fn syntax_error(&self, detail: Option<&str>) -> GtError {
        let fpath = match &self.instance.fpath {
            Some(p) => format!("{} ", p.display()),
            None => String::new(),
        };
        match detail {
            Some(d) => GtError::new(format!(
                "Syntax error in po file {fpath}(line {}): {d}",
                self.current_line
            )),
            None => GtError::new(format!(
                "Syntax error in po file {fpath}(line {})",
                self.current_line
            )),
        }
    }

    fn transition(symbol: &str, state: &str) -> Option<&'static str> {
        // all = st he gc oc fl ct pc pm pp tc ms mp mx mi
        let all = [
            "st", "he", "gc", "oc", "fl", "ct", "pc", "pm", "pp", "tc", "ms", "mp", "mx", "mi",
        ];
        let allowed: &[&str] = match symbol {
            "tc" => {
                if matches!(state, "st" | "he") {
                    return Some("he");
                }
                &[
                    "gc", "oc", "fl", "tc", "pc", "pm", "pp", "ms", "mp", "mx", "mi",
                ]
            }
            "gc" | "oc" | "fl" | "pc" | "pm" | "pp" => &all,
            "ct" => &[
                "st", "he", "gc", "oc", "fl", "tc", "pc", "pm", "pp", "ms", "mx",
            ],
            "mi" => &[
                "st", "he", "gc", "oc", "fl", "ct", "tc", "pc", "pm", "pp", "ms", "mx",
            ],
            "mp" => &["tc", "gc", "pc", "pm", "pp", "mi"],
            "ms" => &["mi", "mp", "tc"],
            "mx" => &["mi", "mx", "mp", "tc"],
            "mc" => &["ct", "mi", "mp", "ms", "mx", "pm", "pp", "pc"],
            _ => return None,
        };
        if allowed.contains(&state) {
            Some(match symbol {
                "tc" => "tc",
                "gc" => "gc",
                "oc" => "oc",
                "fl" => "fl",
                "pc" => "pc",
                "pm" => "pm",
                "pp" => "pp",
                "ct" => "ct",
                "mi" => "mi",
                "mp" => "mp",
                "ms" => "ms",
                "mx" => "mx",
                "mc" => "mc",
                _ => unreachable!(),
            })
        } else {
            None
        }
    }

    fn process(&mut self, symbol: &str) -> GtResult<()> {
        let next =
            Self::transition(symbol, self.current_state).ok_or_else(|| self.syntax_error(None))?;
        let changed = self.handle(next)?;
        if changed {
            self.current_state = next;
        }
        Ok(())
    }

    fn maybe_append_entry(&mut self) {
        if matches!(self.current_state, "mc" | "ms" | "mx") {
            let entry = std::mem::replace(
                &mut self.current_entry,
                POEntry {
                    linenum: Some(self.current_line),
                    ..POEntry::default()
                },
            );
            self.instance.entries.push(entry);
        }
    }

    /// Returns handler truthiness (mc returns False: state unchanged).
    fn handle(&mut self, state: &str) -> GtResult<bool> {
        let token = self.current_token.clone();
        match state {
            "he" => {
                if !self.instance.header.is_empty() {
                    self.instance.header.push('\n');
                }
                self.instance.header.push_str(char_slice_from(&token, 2));
                Ok(true)
            }
            "tc" => {
                self.maybe_append_entry();
                if !self.current_entry.tcomment.is_empty() {
                    self.current_entry.tcomment.push('\n');
                }
                let mut tcomment = token.trim_start_matches('#');
                if let Some(rest) = tcomment.strip_prefix(' ') {
                    tcomment = rest;
                }
                self.current_entry.tcomment.push_str(tcomment);
                Ok(true)
            }
            "gc" => {
                self.maybe_append_entry();
                if !self.current_entry.comment.is_empty() {
                    self.current_entry.comment.push('\n');
                }
                self.current_entry
                    .comment
                    .push_str(char_slice_from(&token, 3));
                Ok(true)
            }
            "oc" => {
                self.maybe_append_entry();
                for occurrence in py_split_ws(char_slice_from(&token, 3)) {
                    match occurrence.rsplit_once(':') {
                        Some((fil, line)) => {
                            if py_is_digit(line) {
                                self.current_entry
                                    .occurrences
                                    .push((fil.to_string(), line.to_string()));
                            } else {
                                self.current_entry
                                    .occurrences
                                    .push((occurrence.clone(), String::new()));
                            }
                        }
                        None => {
                            self.current_entry
                                .occurrences
                                .push((occurrence.clone(), String::new()));
                        }
                    }
                }
                Ok(true)
            }
            "fl" => {
                self.maybe_append_entry();
                for flag in char_slice_from(&token, 3).split(',') {
                    self.current_entry.flags.push(py_strip(flag).to_string());
                }
                Ok(true)
            }
            "pp" => {
                self.maybe_append_entry();
                self.current_entry.previous_msgid_plural = Some(unescape(slice_1_minus_1(&token)));
                Ok(true)
            }
            "pm" => {
                self.maybe_append_entry();
                self.current_entry.previous_msgid = Some(unescape(slice_1_minus_1(&token)));
                Ok(true)
            }
            "pc" => {
                self.maybe_append_entry();
                self.current_entry.previous_msgctxt = Some(unescape(slice_1_minus_1(&token)));
                Ok(true)
            }
            "ct" => {
                self.maybe_append_entry();
                self.current_entry.msgctxt = Some(unescape(slice_1_minus_1(&token)));
                Ok(true)
            }
            "mi" => {
                self.maybe_append_entry();
                self.current_entry.obsolete = self.entry_obsolete;
                self.current_entry.msgid = unescape(slice_1_minus_1(&token));
                Ok(true)
            }
            "mp" => {
                self.current_entry.msgid_plural = unescape(slice_1_minus_1(&token));
                Ok(true)
            }
            "ms" => {
                self.current_entry.msgstr = unescape(slice_1_minus_1(&token));
                Ok(true)
            }
            "mx" => {
                let index_char = token.chars().nth(7).unwrap_or('\0');
                let index: i64 = match index_char.to_digit(10) {
                    Some(d) => d as i64,
                    None => return Err(self.syntax_error(None)),
                };
                let value = match token.find('"') {
                    Some(q) => slice_1_minus_1(&token[q..]).to_string(),
                    None => {
                        // token[token.find('"')+1:-1] with find() == -1
                        // is token[0:-1]
                        let count = token.chars().count();
                        if count == 0 {
                            String::new()
                        } else {
                            token[..token.char_indices().nth(count - 1).unwrap().0].to_string()
                        }
                    }
                };
                self.current_entry
                    .msgstr_plural
                    .insert(index, unescape(&value));
                self.msgstr_index = index;
                Ok(true)
            }
            "mc" => {
                let value = unescape(slice_1_minus_1(&token));
                match self.current_state {
                    "ct" => {
                        if let Some(ctx) = &mut self.current_entry.msgctxt {
                            ctx.push_str(&value);
                        }
                    }
                    "mi" => self.current_entry.msgid.push_str(&value),
                    "mp" => self.current_entry.msgid_plural.push_str(&value),
                    "ms" => self.current_entry.msgstr.push_str(&value),
                    "mx" => {
                        if let Some(v) =
                            self.current_entry.msgstr_plural.get_mut(&self.msgstr_index)
                        {
                            v.push_str(&value);
                        }
                    }
                    "pp" => {
                        if let Some(v) = &mut self.current_entry.previous_msgid_plural {
                            v.push_str(&value);
                        }
                    }
                    "pm" => {
                        if let Some(v) = &mut self.current_entry.previous_msgid {
                            v.push_str(&value);
                        }
                    }
                    "pc" => {
                        if let Some(v) = &mut self.current_entry.previous_msgctxt {
                            v.push_str(&value);
                        }
                    }
                    _ => {}
                }
                Ok(false)
            }
            _ => Err(self.syntax_error(None)),
        }
    }

    fn parse_lines(mut self, lines: Vec<String>) -> GtResult<POFile> {
        let keywords: [(&str, &str); 4] = [
            ("msgctxt", "ct"),
            ("msgid", "mi"),
            ("msgstr", "ms"),
            ("msgid_plural", "mp"),
        ];
        let prev_keywords: [(&str, &str); 3] =
            [("msgid_plural", "pp"), ("msgid", "pm"), ("msgctxt", "pc")];
        let mut tokens: Vec<String> = Vec::new();
        for raw_line in lines {
            self.current_line += 1;
            let mut line = raw_line;
            if self.current_line == 1 {
                if let Some(rest) = line.strip_prefix('\u{feff}') {
                    line = rest.to_string();
                }
            }
            let mut line = py_strip(&line).to_string();
            if line.is_empty() {
                continue;
            }
            tokens = py_split_max(&line, 2);
            let mut nb_tokens = tokens.len();

            if tokens[0] == "#~|" {
                continue;
            }

            if tokens[0] == "#~" && nb_tokens > 1 {
                line = py_strip(char_slice_from(&line, 3)).to_string();
                tokens = tokens[1..].to_vec();
                nb_tokens -= 1;
                self.entry_obsolete = true;
            } else {
                self.entry_obsolete = false;
            }

            if let Some((_, symbol)) = keywords.iter().find(|(k, _)| *k == tokens[0]) {
                if nb_tokens > 1 {
                    let rest = line[tokens[0].len()..].trim_start_matches(py_is_space);
                    line = rest.to_string();
                    if has_unescaped_quote(slice_1_minus_1(&line)) {
                        return Err(self.syntax_error(Some("unescaped double quote found")));
                    }
                    self.current_token = line.clone();
                    self.process(symbol)?;
                    continue;
                }
            }

            self.current_token = line.clone();
            if tokens[0] == "#:" {
                if nb_tokens <= 1 {
                    continue;
                }
                self.process("oc")?;
            } else if line.starts_with('"') {
                if has_unescaped_quote(slice_1_minus_1(&line)) {
                    return Err(self.syntax_error(Some("unescaped double quote found")));
                }
                self.process("mc")?;
            } else if line.starts_with("msgstr[") {
                self.process("mx")?;
            } else if tokens[0] == "#," {
                if nb_tokens <= 1 {
                    continue;
                }
                self.process("fl")?;
            } else if tokens[0] == "#" || tokens[0].starts_with("##") {
                if line == "#" {
                    line.push(' ');
                    self.current_token = line.clone();
                }
                self.process("tc")?;
            } else if tokens[0] == "#." {
                if nb_tokens <= 1 {
                    continue;
                }
                self.process("gc")?;
            } else if tokens[0] == "#|" {
                if nb_tokens <= 1 {
                    return Err(self.syntax_error(None));
                }
                let rest = char_slice_from(&line, 2)
                    .trim_start_matches(py_is_space)
                    .to_string();
                line = rest;
                self.current_token = line.clone();
                if tokens[1].starts_with('"') {
                    self.process("mc")?;
                    continue;
                }
                if nb_tokens == 2 {
                    return Err(self.syntax_error(Some("invalid continuation line")));
                }
                let symbol = match prev_keywords.iter().find(|(k, _)| *k == tokens[1]) {
                    Some((_, s)) => *s,
                    None => {
                        return Err(
                            self.syntax_error(Some(&format!("unknown keyword {}", tokens[1])))
                        );
                    }
                };
                let rest = line[tokens[1].len()..]
                    .trim_start_matches(py_is_space)
                    .to_string();
                line = rest;
                self.current_token = line.clone();
                self.process(symbol)?;
            } else {
                return Err(self.syntax_error(None));
            }
        }

        if !tokens.is_empty() && !tokens[0].starts_with('#') {
            let entry = std::mem::replace(&mut self.current_entry, POEntry::default());
            self.instance.entries.push(entry);
        }

        if let Some(meta_idx) = self.instance.find_metadata_entry() {
            let metadataentry = self.instance.entries[meta_idx].clone();
            // list.remove uses __eq__ (__cmp__): first cmp-equal entry
            let remove_idx = self
                .instance
                .entries
                .iter()
                .position(|e| e.cmp_eq(&metadataentry))
                .unwrap_or(meta_idx);
            self.instance.entries.remove(remove_idx);
            self.instance.metadata_is_fuzzy = !metadataentry.flags.is_empty();
            let mut key: Option<String> = None;
            for msg in splitlines(&metadataentry.msgstr) {
                match msg.split_once(':') {
                    Some((k, val)) => {
                        key = Some(k.to_string());
                        self.instance
                            .metadata
                            .insert(k.to_string(), py_strip(val).to_string());
                    }
                    None => {
                        if let Some(k) = &key {
                            if let Some(existing) = self.instance.metadata.get_mut(k) {
                                existing.push('\n');
                                existing.push_str(py_strip(&msg));
                            }
                        }
                    }
                }
            }
        }
        Ok(self.instance)
    }
}

/// re.search(r'([^\\]|^)"', s)
fn has_unescaped_quote(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    chars
        .iter()
        .enumerate()
        .any(|(i, c)| *c == '"' && (i == 0 || chars[i - 1] != '\\'))
}

fn parse_with_lines(
    lines: Vec<String>,
    fpath: Option<PathBuf>,
    encoding: String,
) -> GtResult<POFile> {
    let parser = Parser {
        instance: POFile {
            fpath,
            encoding,
            ..POFile::default()
        },
        current_line: 0,
        current_entry: POEntry {
            linenum: Some(0),
            ..POEntry::default()
        },
        current_state: "st",
        current_token: String::new(),
        msgstr_index: 0,
        entry_obsolete: false,
    };
    parser.parse_lines(lines)
}

/// Parse PO content already decoded to text. Encoding is detected
/// from the content (for later save), like polib.pofile(content).
pub fn parse_content(content: &str) -> GtResult<POFile> {
    let encoding = detect_encoding_str(content);
    parse_with_lines(splitlines(content), None, encoding)
}

/// polib.pofile(content_str): if the string is an existing file path,
/// polib reads that file instead — mirrored exactly.
pub fn pofile_str(content: &str) -> GtResult<POFile> {
    if Path::new(content).is_file() {
        return pofile(Path::new(content));
    }
    parse_content(content)
}

/// polib.pofile(path): detect encoding from file, decode, parse.
/// File iteration uses universal newlines (\r\n and \r become \n).
pub fn pofile(path: &Path) -> GtResult<POFile> {
    if !path.is_file() {
        // polib treats a non-file argument as PO content, even a
        // missing path: pofile("missing.po") is a syntax error.
        return parse_content(&path.display().to_string());
    }
    let encoding = detect_encoding_path(path);
    let bytes = std::fs::read(path).map_err(|e| GtError::new(py_os_error(&e, Some(path))))?;
    let text = match decode_bytes(&bytes, &encoding) {
        Ok(t) => t,
        Err(e) => {
            // polib falls back to utf-8 only on LookupError at open;
            // decode errors propagate.
            if e.0.starts_with("unknown encoding") {
                decode_bytes(&bytes, DEFAULT_ENCODING)?
            } else {
                return Err(e);
            }
        }
    };
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<String> = text.split('\n').map(|s| s.to_string()).collect();
    // Python file iteration does not yield a final empty line for a
    // trailing newline; split() adds one, which the parser skips as
    // blank anyway — but it must not count as a line for linenum of
    // a following entry (there is none). Keep as-is.
    parse_with_lines(lines, Some(path.to_path_buf()), encoding)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(content: &str) -> String {
        parse_content(content).unwrap().serialize()
    }

    // Research §7 group 1: fresh write shape
    #[test]
    fn fresh_file() {
        let po = POFile::new();
        assert_eq!(po.serialize(), "#\nmsgid \"\"\nmsgstr \"\"\n");
        let mut po = POFile::new();
        po.metadata = [
            ("Project-Id-Version", "gt"),
            ("Language", "id"),
            ("MIME-Version", "1.0"),
            ("Content-Type", "text/plain; charset=UTF-8"),
            ("Content-Transfer-Encoding", "8bit"),
            ("Plural-Forms", "nplurals=1; plural=0;"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        po.entries.push(POEntry {
            msgid: "hello".into(),
            msgctxt: Some("u1".into()),
            msgstr: "halo".into(),
            ..POEntry::default()
        });
        assert_eq!(
            po.serialize(),
            "#\nmsgid \"\"\nmsgstr \"\"\n\"Project-Id-Version: gt\\n\"\n\"Language: id\\n\"\n\"MIME-Version: 1.0\\n\"\n\"Content-Type: text/plain; charset=UTF-8\\n\"\n\"Content-Transfer-Encoding: 8bit\\n\"\n\"Plural-Forms: nplurals=1; plural=0;\\n\"\n\nmsgctxt \"u1\"\nmsgid \"hello\"\nmsgstr \"halo\"\n"
        );
    }

    // Groups 2+3: wrapping + multiline
    #[test]
    fn wrapping_and_multiline() {
        let long = "word ".repeat(20);
        let mut po = POFile::new();
        po.entries.push(POEntry {
            msgid: long.clone(),
            msgstr: long,
            ..POEntry::default()
        });
        let out = po.serialize();
        assert!(out.contains("msgid \"\"\n\"word word"));
        // multiline values are never wrapped, split per segment
        let mut po = POFile::new();
        po.entries.push(POEntry {
            msgid: "a\nb\n".into(),
            msgstr: "x".into(),
            ..POEntry::default()
        });
        assert!(
            po.serialize()
                .contains("msgid \"\"\n\"a\\n\"\n\"b\\n\"\nmsgstr \"x\"\n")
        );
        // \v is a splitlines boundary
        assert_eq!(splitlines_keep("a\u{b}b"), vec!["a\u{b}", "b"]);
    }

    // Group 4: header/metadata
    #[test]
    fn header_metadata() {
        let out = roundtrip(
            "# Copyright\nmsgid \"\"\nmsgstr \"\"\n\"X-Custom: z\\n\"\n\"Language: fr\\n\"\n\nmsgid \"a\"\nmsgstr \"b\"\n",
        );
        assert!(out.starts_with("# Copyright\nmsgid \"\"\n"));
        // Language (known order) before X-Custom (alphabetical rest)
        assert!(out.find("Language: fr").unwrap() < out.find("X-Custom: z").unwrap());
        // fuzzy metadata
        let po = parse_content(
            "#, fuzzy\nmsgid \"\"\nmsgstr \"\"\n\"Language: id\\n\"\n\nmsgid \"a\"\nmsgstr \"b\"\n",
        )
        .unwrap();
        assert!(po.metadata_is_fuzzy);
        assert!(po.serialize().contains("#, fuzzy\nmsgid \"\""));
        // no metadata entry: synthesized on save
        assert_eq!(
            roundtrip("msgid \"a\"\nmsgstr \"b\"\n"),
            "#\nmsgid \"\"\nmsgstr \"\"\n\nmsgid \"a\"\nmsgstr \"b\"\n"
        );
    }

    // Group 5: comments/occurrences/flags order
    #[test]
    fn comments_flags_occurrences() {
        let out = roundtrip(
            "#. extracted\n# translator\n#: file.py:10\n#, fuzzy, python-format\nmsgid \"a\"\nmsgstr \"b\"\n",
        );
        // tcomment renders before comment in polib 1.2.0
        let t = out.find("# translator").unwrap();
        let c = out.find("#. extracted").unwrap();
        let o = out.find("#: file.py:10").unwrap();
        let f = out.find("#, fuzzy, python-format").unwrap();
        assert!(t < c && c < o && o < f);
        // flag split is on ',' with strip
        let po = parse_content("#, fuzzy,python-format\nmsgid \"a\"\nmsgstr \"b\"\n").unwrap();
        assert_eq!(po.entries[0].flags, vec!["fuzzy", "python-format"]);
        // occurrence with non-numeric line glues back
        let po = parse_content("#: file.py:abc\nmsgid \"a\"\nmsgstr \"b\"\n").unwrap();
        assert_eq!(
            po.entries[0].occurrences,
            vec![("file.py:abc".to_string(), String::new())]
        );
    }

    // Group 6: previous + obsolete
    #[test]
    fn previous_and_obsolete() {
        let out = roundtrip(
            "msgid \"a\"\nmsgstr \"b\"\n\n#~ msgid \"old\"\n#~ msgstr \"lama\"\n\nmsgid \"c\"\nmsgstr \"d\"\n",
        );
        // obsolete regrouped to end
        assert!(out.find("msgid \"c\"").unwrap() < out.find("#~ msgid \"old\"").unwrap());
        let po = parse_content("#| msgid \"\"\nmsgid \"a\"\nmsgstr \"b\"\n").unwrap();
        assert_eq!(po.entries[0].previous_msgid, Some(String::new()));
        assert!(po.serialize().contains("#| msgid \"\""));
        // #~| lines are skipped by the parser
        let po =
            parse_content("#~| msgid \"prev\"\n#~ msgid \"old\"\n#~ msgstr \"lama\"\n").unwrap();
        assert_eq!(po.entries[0].previous_msgid, None);
        assert!(po.entries[0].obsolete);
    }

    // Group 7: plurals
    #[test]
    fn plurals() {
        let po = parse_content("msgid \"a\"\nmsgid_plural \"as\"\nmsgstr[2] \"only2\"\n").unwrap();
        assert_eq!(po.entries[0].msgstr_plural.len(), 1);
        assert!(po.serialize().contains("msgstr[2] \"only2\""));
        // msgstr[10] misparsed as index 1 (polib quirk)
        let po = parse_content("msgid \"a\"\nmsgid_plural \"as\"\nmsgstr[10] \"ten\"\n").unwrap();
        assert_eq!(po.entries[0].msgstr_plural.get(&1).unwrap(), "ten");
        // singular msgstr assignment dropped when plural present
        let mut po = parse_content("msgid \"a\"\nmsgid_plural \"as\"\nmsgstr[0] \"b\"\n").unwrap();
        po.entries[0].msgstr = "baru".into();
        assert!(!po.serialize().contains("baru"));
    }

    // Group 8: duplicates, separators, BOM, msgctxt "" vs absent
    #[test]
    fn parser_edges() {
        let po = parse_content("msgid \"a\"\nmsgstr \"b\"\nmsgid \"c\"\nmsgstr \"d\"\n").unwrap();
        assert_eq!(po.entries.len(), 2);
        let po = parse_content("msgctxt \"\"\nmsgid \"a\"\nmsgstr \"b\"\n").unwrap();
        assert_eq!(po.entries[0].msgctxt, Some(String::new()));
        assert!(po.serialize().contains("msgctxt \"\""));
        let po = parse_content("\u{feff}msgid \"a\"\nmsgstr \"b\"\n").unwrap();
        assert_eq!(po.entries[0].msgid, "a");
        let po = parse_content("msgid \"a\"\r\nmsgstr \"b\"\r\n").unwrap();
        assert_eq!(po.entries[0].msgstr, "b");
    }

    // Group 9+12: charsets / detect_encoding
    #[test]
    fn charsets() {
        assert_eq!(
            detect_encoding(b"\"Content-Type: text/plain; charset=ISO-8859-15\\n\""),
            "ISO-8859-15"
        );
        assert_eq!(
            detect_encoding(b"\"Content-Type: text/plain; charset=CHARSET\\n\""),
            "utf-8"
        );
        assert_eq!(detect_encoding(b"charset=windows-1252"), "utf-8");
        assert_eq!(
            decode_bytes(&[0x63, 0x61, 0x66, 0xe9], "ISO-8859-1").unwrap(),
            "café"
        );
        assert_eq!(
            decode_bytes(&[0x93, 0x94], "windows-1252").unwrap(),
            "\u{201c}\u{201d}"
        );
        assert!(
            decode_bytes(&[0x81], "windows-1252")
                .unwrap_err()
                .0
                .contains("character maps to <undefined>")
        );
        assert_eq!(encode_str("€", "windows-1252").unwrap(), vec![0x80]);
        assert!(
            encode_str("€", "ISO-8859-1")
                .unwrap_err()
                .0
                .contains("'latin-1' codec can't encode character '\\u20ac'")
        );
        // ASCII content in a multibyte charset works
        assert_eq!(decode_bytes(b"abc", "Shift_JIS").unwrap(), "abc");
    }

    // Group 10: escapes + syntax errors
    #[test]
    fn escapes_and_errors() {
        let po = parse_content("msgid \"a\\ab\\x41c\"\nmsgstr \"x\"\n").unwrap();
        // unknown escapes pass through untouched
        assert_eq!(po.entries[0].msgid, "a\\ab\\x41c");
        assert_eq!(unescape(r#"\n\t\r\v\b\f\\""#), "\n\t\r\u{b}\u{8}\u{c}\\\"");
        assert_eq!(escape("\n\t\"\\"), r#"\n\t\"\\"#);
        let err = parse_content("garbage\n").unwrap_err();
        assert_eq!(err.0, "Syntax error in po file (line 1)");
        let err = parse_content("msgid \"a \"b\"\"\n").unwrap_err();
        assert_eq!(
            err.0,
            "Syntax error in po file (line 1): unescaped double quote found"
        );
        let err = parse_content("#| msgstr \"x\"\nmsgid \"a\"\n").unwrap_err();
        assert!(err.0.contains("unknown keyword msgstr"));
    }

    // Group 11: positional entries / linenum
    #[test]
    fn linenum_and_obsolete_count() {
        let po = parse_content(
            "msgid \"\"\nmsgstr \"\"\n\"Language: id\\n\"\n\n#~ msgid \"old\"\n#~ msgstr \"x\"\n\nmsgid \"a\"\nmsgstr \"b\"\n",
        )
        .unwrap();
        assert_eq!(po.entries.len(), 2);
        assert!(po.entries[0].obsolete);
        assert_eq!(po.entries[1].linenum, Some(8));
    }
}
