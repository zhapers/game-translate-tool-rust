//! Port of gt/adapters/csv_generic.py, including Python csv module
//! reader/writer/Sniffer semantics (stdlib csv.py + _csv).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use super::adapters_base::*;
use super::pycompat::py_strip;
use super::types::{GtError, GtResult, StrMap, Unit};

pub const ADAPTER_ID: &str = "csv";
pub const UID_CANDS: [&str; 7] = ["uid", "key", "id", "name", "code", "handle", "string_id"];
pub const SRC_CANDS: [&str; 8] = [
    "source", "text", "original", "en", "english", "src", "string", "msg",
];
pub const TGT_CANDS: [&str; 9] = [
    "target",
    "translation",
    "translated",
    "id",
    "indonesian",
    "dst",
    "dest",
    "tr",
    "msgstr",
];
const FIELD_LIMIT: usize = 131072;

pub fn scan(root: &Path) -> GtResult<Vec<PathBuf>> {
    let root = py_path(root);
    let found: Vec<PathBuf> = rglob_suffixes(&root, &[".csv"])
        .into_iter()
        .filter(|p| !in_skip_dir(&root, p))
        .filter(|p| {
            !p.file_name()
                .map(|n| n.to_string_lossy().ends_with(".translated.csv"))
                .unwrap_or(false)
        })
        .collect();
    Ok(sorted_set(found))
}

// ---------- Python csv reader ----------

#[derive(Debug, Clone, Copy)]
pub(crate) struct Dialect {
    pub delimiter: char,
    pub quotechar: char,
    pub doublequote: bool,
    pub skipinitialspace: bool,
    pub strict: bool,
}

impl Default for Dialect {
    fn default() -> Self {
        Self {
            delimiter: ',',
            quotechar: '"',
            doublequote: true,
            skipinitialspace: false,
            strict: false,
        }
    }
}

#[derive(Debug, Clone)]
enum Event {
    Char(char),
    /// End of a physical line; payload is the terminator text preserved
    /// inside quoted fields ("" for list-of-lines input).
    Eol(String),
    /// Bare \r inside a StringIO line (sniff sample path).
    BareCr,
}

pub(crate) struct CsvParser {
    events: Vec<Event>,
    pos: usize,
    dialect: Dialect,
    line: usize,
    done: bool,
}

impl CsvParser {
    /// File opened with newline="": \r, \n, \r\n all terminate rows.
    pub(crate) fn from_text(text: &str, dialect: Dialect) -> Self {
        let mut events = Vec::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                        events.push(Event::Eol("\r\n".into()));
                    } else {
                        events.push(Event::Eol("\r".into()));
                    }
                }
                '\n' => events.push(Event::Eol("\n".into())),
                _ => events.push(Event::Char(c)),
            }
        }
        Self::new(events, dialect)
    }

    /// csv.reader(list_of_lines): each line ends a row unless quoted;
    /// the line terminator itself is not part of the data.
    pub(crate) fn from_lines(lines: &[&str], dialect: Dialect) -> Self {
        let mut events = Vec::new();
        for line in lines {
            for c in line.chars() {
                events.push(Event::Char(c));
            }
            events.push(Event::Eol(String::new()));
        }
        Self::new(events, dialect)
    }

    /// csv.DictReader(io.StringIO(text)): lines split on \n only.
    pub(crate) fn from_stringio(text: &str, dialect: Dialect) -> Self {
        let mut events = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            match rest.find('\n') {
                Some(idx) => {
                    let (chunk, tail) = rest.split_at(idx + 1);
                    let body = &chunk[..chunk.len() - 1];
                    if let Some(stripped) = body.strip_suffix('\r') {
                        push_stringio_body(&mut events, stripped);
                        events.push(Event::Eol("\r\n".into()));
                    } else {
                        push_stringio_body(&mut events, body);
                        events.push(Event::Eol("\n".into()));
                    }
                    rest = tail;
                }
                None => {
                    push_stringio_body(&mut events, rest);
                    rest = "";
                }
            }
        }
        Self::new(events, dialect)
    }

    fn new(events: Vec<Event>, dialect: Dialect) -> Self {
        Self {
            events,
            pos: 0,
            dialect,
            line: 1,
            done: false,
        }
    }

    /// Next row and reader.line_num after it; None at EOF.
    pub(crate) fn next_row(&mut self) -> Option<GtResult<(Vec<String>, usize)>> {
        if self.done {
            return None;
        }
        #[derive(PartialEq)]
        enum State {
            StartField,
            InField,
            InQuoted,
            QuoteInQuoted,
        }
        let d = self.dialect;
        let mut state = State::StartField;
        let mut fields: Vec<String> = Vec::new();
        let mut field = String::new();
        let mut field_chars = 0usize;
        let mut row_started = false;
        macro_rules! push_char {
            ($c:expr) => {{
                field.push($c);
                field_chars += 1;
                if field_chars > FIELD_LIMIT {
                    self.done = true;
                    return Some(Err(GtError::new(format!(
                        "field larger than field limit ({FIELD_LIMIT})"
                    ))));
                }
            }};
        }
        macro_rules! end_field {
            () => {{
                fields.push(std::mem::take(&mut field));
                field_chars = 0;
                state = State::StartField;
            }};
        }
        loop {
            let Some(event) = self.events.get(self.pos).cloned() else {
                self.done = true;
                if state == State::InQuoted && d.strict {
                    return Some(Err(GtError::new("unexpected end of data")));
                }
                if !row_started && fields.is_empty() && field.is_empty() {
                    return None;
                }
                fields.push(field);
                return Some(Ok((fields, self.line)));
            };
            self.pos += 1;
            match event {
                Event::Eol(term) => {
                    let line_num = self.line;
                    self.line += 1;
                    if state == State::InQuoted {
                        for c in term.chars() {
                            push_char!(c);
                        }
                        row_started = true;
                        continue;
                    }
                    if !row_started
                        && fields.is_empty()
                        && field.is_empty()
                        && state == State::StartField
                    {
                        return Some(Ok((Vec::new(), line_num)));
                    }
                    fields.push(field);
                    return Some(Ok((fields, line_num)));
                }
                Event::BareCr => {
                    if state == State::InQuoted {
                        push_char!('\r');
                        row_started = true;
                    } else {
                        self.done = true;
                        return Some(Err(GtError::new(
                            "new-line character seen in unquoted field - do you need to open the file with newline=''?",
                        )));
                    }
                }
                Event::Char(c) => {
                    row_started = true;
                    match state {
                        State::StartField => {
                            if d.skipinitialspace && c == ' ' && field.is_empty() {
                                // skipped; still at field start
                            } else if c == d.quotechar {
                                state = State::InQuoted;
                            } else if c == d.delimiter {
                                end_field!();
                            } else {
                                push_char!(c);
                                state = State::InField;
                            }
                        }
                        State::InField => {
                            if c == d.delimiter {
                                end_field!();
                            } else {
                                push_char!(c);
                            }
                        }
                        State::InQuoted => {
                            if c == d.quotechar {
                                state = State::QuoteInQuoted;
                            } else {
                                push_char!(c);
                            }
                        }
                        State::QuoteInQuoted => {
                            if c == d.quotechar && d.doublequote {
                                push_char!(c);
                                state = State::InQuoted;
                            } else if c == d.delimiter {
                                end_field!();
                            } else if d.strict {
                                self.done = true;
                                return Some(Err(GtError::new(format!(
                                    "'{}' expected after '{}'",
                                    d.delimiter, d.quotechar
                                ))));
                            } else {
                                push_char!(c);
                                state = State::InField;
                            }
                        }
                    }
                }
            }
        }
    }
}

fn push_stringio_body(events: &mut Vec<Event>, body: &str) {
    for c in body.chars() {
        if c == '\r' {
            events.push(Event::BareCr);
        } else {
            events.push(Event::Char(c));
        }
    }
}

pub(crate) struct DictRow {
    pub values: IndexMap<String, Option<String>>,
    pub extra: bool,
    pub line_num: usize,
}

/// csv.DictReader over an already-built parser. Fieldnames are read
/// eagerly (first row, even if blank); rows skip blank lines.
pub(crate) struct DictReader {
    pub fieldnames: Option<Vec<String>>,
    parser: CsvParser,
}

impl DictReader {
    pub(crate) fn new(mut parser: CsvParser) -> GtResult<Self> {
        let fieldnames = match parser.next_row() {
            Some(Ok((row, _))) => Some(row),
            Some(Err(e)) => return Err(e),
            None => None,
        };
        Ok(Self { fieldnames, parser })
    }

    pub(crate) fn next_dict_row(&mut self) -> Option<GtResult<DictRow>> {
        let fieldnames = self.fieldnames.clone().unwrap_or_default();
        loop {
            match self.parser.next_row()? {
                Err(e) => return Some(Err(e)),
                Ok((row, line_num)) => {
                    if row.is_empty() {
                        continue;
                    }
                    let mut values: IndexMap<String, Option<String>> = IndexMap::new();
                    for (i, name) in fieldnames.iter().enumerate() {
                        values.insert(name.clone(), row.get(i).cloned());
                    }
                    return Some(Ok(DictRow {
                        values,
                        extra: row.len() > fieldnames.len(),
                        line_num,
                    }));
                }
            }
        }
    }
}

// ---------- Python csv Sniffer (stdlib csv.py) ----------

fn is_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// One _guess_quote_and_delimiter pattern match: (end, quote, delim, space)
fn sniffer_pattern_match(
    chars: &[char],
    pattern: usize,
    start: usize,
) -> Option<(usize, char, Option<char>, bool)> {
    let n = chars.len();
    let delim_ok = |c: char| !is_word(c) && c != '\n' && c != '"' && c != '\'';
    match pattern {
        0 => {
            // (delim)(space ?)(quote).*?(quote)(delim)
            if start >= n || !delim_ok(chars[start]) {
                return None;
            }
            let delim = chars[start];
            let mut i = start + 1;
            let space = i < n && chars[i] == ' ';
            if space {
                i += 1;
            }
            if i >= n || (chars[i] != '"' && chars[i] != '\'') {
                return None;
            }
            let quote = chars[i];
            let mut e = i + 1;
            while e + 1 < n {
                if chars[e] == quote && chars[e + 1] == delim {
                    return Some((e + 2, quote, Some(delim), space));
                }
                e += 1;
            }
            None
        }
        1 => {
            // (?:^|\n)(quote).*?(quote)(delim)(space ?)
            let mut i = start;
            if i < n && chars[i] == '\n' {
                i += 1;
            } else if start != 0 {
                return None;
            }
            if i >= n || (chars[i] != '"' && chars[i] != '\'') {
                return None;
            }
            let quote = chars[i];
            let mut e = i + 1;
            while e + 1 < n {
                if chars[e] == quote && delim_ok(chars[e + 1]) {
                    let space = e + 2 < n && chars[e + 2] == ' ';
                    return Some((e + 2 + space as usize, quote, Some(chars[e + 1]), space));
                }
                e += 1;
            }
            None
        }
        2 => {
            // (delim)(space ?)(quote).*?(quote)(?:$|\n)
            if start >= n || !delim_ok(chars[start]) {
                return None;
            }
            let delim = chars[start];
            let mut i = start + 1;
            let space = i < n && chars[i] == ' ';
            if space {
                i += 1;
            }
            if i >= n || (chars[i] != '"' && chars[i] != '\'') {
                return None;
            }
            let quote = chars[i];
            let mut e = i + 1;
            while e < n {
                if chars[e] == quote && (e + 1 == n || chars[e + 1] == '\n') {
                    return Some((e + 1, quote, Some(delim), space));
                }
                e += 1;
            }
            None
        }
        _ => {
            // (?:^|\n)(quote).*?(quote)(?:$|\n)
            let mut i = start;
            if i < n && chars[i] == '\n' {
                i += 1;
            } else if start != 0 {
                return None;
            }
            if i >= n || (chars[i] != '"' && chars[i] != '\'') {
                return None;
            }
            let quote = chars[i];
            let mut e = i + 1;
            while e < n {
                if chars[e] == quote && (e + 1 == n || chars[e + 1] == '\n') {
                    return Some((e + 1, quote, None, false));
                }
                e += 1;
            }
            None
        }
    }
}

fn sniffer_findall(chars: &[char], pattern: usize) -> Vec<(char, Option<char>, bool)> {
    let mut matches = Vec::new();
    let mut pos = 0;
    while pos <= chars.len() {
        let mut found = None;
        for start in pos..=chars.len() {
            if let Some(m) = sniffer_pattern_match(chars, pattern, start) {
                found = Some((start, m));
                break;
            }
        }
        let Some((_, (end, quote, delim, space))) = found else {
            break;
        };
        matches.push((quote, delim, space));
        pos = if end > pos { end } else { pos + 1 };
    }
    matches
}

fn max_by_count(order: &[char], counts: &HashMap<char, usize>) -> Option<char> {
    let mut best: Option<char> = None;
    for &c in order {
        if best.is_none_or(|b| counts[&c] > counts[&b]) {
            best = Some(c);
        }
    }
    best
}

/// Returns (quotechar, doublequote, delimiter, skipinitialspace);
/// delimiter None means undetermined here, Some('\0') means '' in Python.
fn guess_quote_and_delimiter(data: &str, delimiters: &str) -> (char, bool, Option<char>, bool) {
    let chars: Vec<char> = data.chars().collect();
    let mut matches = Vec::new();
    for pattern in 0..4 {
        matches = sniffer_findall(&chars, pattern);
        if !matches.is_empty() {
            break;
        }
    }
    if matches.is_empty() {
        return ('\0', false, None, false);
    }
    let mut quotes: HashMap<char, usize> = HashMap::new();
    let mut quote_order: Vec<char> = Vec::new();
    let mut delims: HashMap<char, usize> = HashMap::new();
    let mut delim_order: Vec<char> = Vec::new();
    let mut spaces = 0usize;
    for (quote, delim, space) in &matches {
        if !quotes.contains_key(quote) {
            quote_order.push(*quote);
        }
        *quotes.entry(*quote).or_insert(0) += 1;
        if let Some(d) = delim {
            if delimiters.contains(*d) {
                if !delims.contains_key(d) {
                    delim_order.push(*d);
                }
                *delims.entry(*d).or_insert(0) += 1;
            }
            if *space {
                spaces += 1;
            }
        }
    }
    let quotechar = max_by_count(&quote_order, &quotes).unwrap();
    let (delim, skipinitialspace) = if !delims.is_empty() {
        let delim = max_by_count(&delim_order, &delims).unwrap();
        let skip = delims[&delim] == spaces;
        (if delim == '\n' { '\0' } else { delim }, skip)
    } else {
        ('\0', false)
    };
    // dq_regexp: ((delim)|^)\W*quote[^delim\n]*quote[^delim\n]*quote\W*((delim)|$)
    let delim_str = if delim == '\0' {
        String::new()
    } else {
        regex::escape(&delim.to_string())
    };
    let excl = if delim == '\0' {
        "\\n".to_string()
    } else {
        format!("{}\\n", regex::escape(&delim.to_string()))
    };
    let dq = regex::Regex::new(&format!(
        "(?m)(({delim_str})|^)\\W*{quote}[^{excl}]*{quote}[^{excl}]*{quote}\\W*(({delim_str})|$)",
        quote = regex::escape(&quotechar.to_string())
    ))
    .map(|re| re.is_match(data))
    .unwrap_or(false);
    (quotechar, dq, Some(delim), skipinitialspace)
}

fn guess_delimiter(data: &str, delimiters: &str) -> (char, bool) {
    let lines: Vec<&str> = data.split('\n').filter(|l| !l.is_empty()).collect();
    let ascii: Vec<char> = (0..127u8).map(|c| c as char).collect();
    let chunk_length = 10.min(lines.len());
    let mut iteration = 0usize;
    // char -> Vec<(freq, count)> insertion-ordered, like Python dicts
    let mut char_frequency: Vec<(char, Vec<(usize, usize)>)> = Vec::new();
    let mut modes: Vec<(char, (usize, i64))> = Vec::new();
    let mut delims: Vec<(char, (usize, i64))> = Vec::new();
    let (mut start, mut end) = (0usize, chunk_length);
    while start < lines.len() {
        iteration += 1;
        for line in &lines[start..end.min(lines.len())] {
            for &ch in &ascii {
                let freq = line.matches(ch).count();
                let entry = match char_frequency.iter_mut().find(|(c, _)| *c == ch) {
                    Some(e) => e,
                    None => {
                        char_frequency.push((ch, Vec::new()));
                        char_frequency.last_mut().unwrap()
                    }
                };
                match entry.1.iter_mut().find(|(f, _)| *f == freq) {
                    Some(slot) => slot.1 += 1,
                    None => entry.1.push((freq, 1)),
                }
            }
        }
        for (ch, items) in &char_frequency {
            if items.len() == 1 && items[0].0 == 0 {
                continue;
            }
            let mode = if items.len() > 1 {
                let mut best = items[0];
                for &item in &items[1..] {
                    if item.1 > best.1 {
                        best = item;
                    }
                }
                // Python removes only the first occurrence of the mode tuple.
                let first = items.iter().position(|item| *item == best).unwrap();
                let others: usize = items
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != first)
                    .map(|(_, item)| item.1)
                    .sum();
                (best.0, best.1 as i64 - others as i64)
            } else {
                (items[0].0, items[0].1 as i64)
            };
            match modes.iter_mut().find(|(c, _)| c == ch) {
                Some(slot) => slot.1 = mode,
                None => modes.push((*ch, mode)),
            }
        }
        let total = (chunk_length * iteration).min(lines.len()) as f64;
        let mut consistency = 1.0f64;
        while delims.is_empty() && consistency >= 0.9 {
            for (k, v) in &modes {
                if v.0 > 0
                    && v.1 > 0
                    && (v.1 as f64 / total) >= consistency
                    && delimiters.contains(*k)
                {
                    delims.push((*k, *v));
                }
            }
            consistency -= 0.01;
        }
        if delims.len() == 1 {
            let delim = delims[0].0;
            let skip =
                lines[0].matches(delim).count() == lines[0].matches(&format!("{delim} ")).count();
            return (delim, skip);
        }
        start = end;
        end += chunk_length;
    }
    if delims.is_empty() {
        return ('\0', false);
    }
    if delims.len() > 1 {
        for d in [',', '\t', ';', ' ', ':'] {
            if delims.iter().any(|(k, _)| *k == d) {
                let skip =
                    lines[0].matches(d).count() == lines[0].matches(&format!("{d} ")).count();
                return (d, skip);
            }
        }
    }
    let mut items: Vec<((usize, i64), char)> = delims.iter().map(|(k, v)| (*v, *k)).collect();
    items.sort();
    let delim = items.last().unwrap().1;
    let skip = lines[0].matches(delim).count() == lines[0].matches(&format!("{delim} ")).count();
    (delim, skip)
}

/// csv.Sniffer().sniff(sample, delimiters=",;\t")
pub(crate) fn sniff_dialect(sample: &str, delimiters: &str) -> GtResult<Dialect> {
    let (quotechar, doublequote, delimiter, mut skipinitialspace) =
        guess_quote_and_delimiter(sample, delimiters);
    let delimiter = match delimiter {
        Some(d) if d != '\0' => d,
        _ => {
            let (d, skip) = guess_delimiter(sample, delimiters);
            skipinitialspace = skip;
            d
        }
    };
    if delimiter == '\0' {
        return Err(GtError::new("Could not determine delimiter"));
    }
    Ok(Dialect {
        delimiter,
        quotechar: if quotechar == '\0' { '"' } else { quotechar },
        doublequote,
        skipinitialspace,
        strict: false,
    })
}

// ---------- adapter ----------

type Row = IndexMap<String, String>;

fn read_csv(path: &Path) -> GtResult<(Vec<String>, Vec<Row>)> {
    let path = py_path(path);
    let raw = read_file(&path)?;
    if raw.len() >= 2 && (raw[..2] == [0xff, 0xfe] || raw[..2] == [0xfe, 0xff]) {
        return Err(GtError::new(format!(
            "{}: UTF-16 tidak didukung; konversi file ke UTF-8",
            path.display()
        )));
    }
    let text = decode_utf8_sig(&raw)?;
    let parser = CsvParser::from_text(&text, Dialect::default());
    let mut reader = DictReader::new(parser)?;
    let fieldnames = match &reader.fieldnames {
        Some(names) if !names.is_empty() => names.clone(),
        _ => {
            return Err(GtError::new(format!(
                "{}: CSV tanpa header",
                path.display()
            )));
        }
    };
    let mut rows = Vec::new();
    while let Some(row) = reader.next_dict_row() {
        let row = row?;
        if row.extra || row.values.values().any(|v| v.is_none()) {
            return Err(GtError::new(format!(
                "{}: baris {}: jumlah kolom berbeda dari header",
                path.display(),
                row.line_num
            )));
        }
        rows.push(
            row.values
                .into_iter()
                .map(|(k, v)| (k, v.unwrap_or_default()))
                .collect(),
        );
    }
    Ok((fieldnames, rows))
}

pub(crate) fn col(fieldnames: &[String], cands: &[&str], exclude: &[&str]) -> Option<String> {
    let mut lowered: IndexMap<String, String> = IndexMap::new();
    for name in fieldnames {
        if !exclude.contains(&name.as_str()) {
            lowered.insert(py_lower(py_strip(name)), name.clone());
        }
    }
    for cand in cands {
        if let Some(name) = lowered.get(*cand) {
            return Some(name.clone());
        }
    }
    None
}

fn uid_of(row: &Row, uid_col: &Option<String>, index: usize) -> String {
    if let Some(col) = uid_col {
        if let Some(v) = row.get(col) {
            if !v.is_empty() {
                return v.clone();
            }
        }
    }
    index.to_string()
}

pub fn extract(path: &Path) -> GtResult<Vec<Unit>> {
    let path = py_path(path);
    let (fieldnames, rows) = read_csv(&path)?;
    let src_col = col(&fieldnames, &SRC_CANDS, &[]).ok_or_else(|| {
        GtError::new(format!(
            "{}: kolom sumber tidak ditemukan ({})",
            path.display(),
            SRC_CANDS.join(", ")
        ))
    })?;
    let uid_col = col(&fieldnames, &UID_CANDS, &[&src_col]);
    let mut units = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let source = row.get(&src_col).cloned().unwrap_or_default();
        if py_strip(&source).is_empty() {
            continue;
        }
        let uid = uid_of(row, &uid_col, i);
        if seen.contains(&uid) {
            return Err(GtError::new(format!(
                "{}: uid duplikat: {uid}",
                path.display()
            )));
        }
        seen.push(uid.clone());
        let mut unit = Unit::new(uid, source);
        unit.kind = "csv".into();
        units.push(unit);
    }
    Ok(units)
}

pub fn read_targets(path: &Path) -> GtResult<StrMap> {
    let path = py_path(path);
    let (fieldnames, rows) = read_csv(&path)?;
    let src_col = col(&fieldnames, &SRC_CANDS, &[])
        .ok_or_else(|| GtError::new(format!("{}: kolom sumber tidak ditemukan", path.display())))?;
    let uid_col = col(&fieldnames, &UID_CANDS, &[&src_col]);
    let mut exclude: Vec<&str> = vec![&src_col];
    if let Some(u) = &uid_col {
        exclude.push(u);
    }
    let Some(tgt_col) = col(&fieldnames, &TGT_CANDS, &exclude) else {
        return Ok(StrMap::new());
    };
    let mut out = StrMap::new();
    for (i, row) in rows.iter().enumerate() {
        if !py_strip(row.get(&src_col).map(|s| s.as_str()).unwrap_or("")).is_empty() {
            out.insert(
                uid_of(row, &uid_col, i),
                row.get(&tgt_col).cloned().unwrap_or_default(),
            );
        }
    }
    Ok(out)
}

fn write_csv(fieldnames: &[String], rows: &[Row], lineterminator: &str) -> String {
    fn write_row(out: &mut String, fields: &[String], lineterminator: &str) {
        for (i, field) in fields.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let needs_quote =
                field.contains([',', '"', '\r', '\n']) || (fields.len() == 1 && field.is_empty());
            if needs_quote {
                out.push('"');
                out.push_str(&field.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(field);
            }
        }
        out.push_str(lineterminator);
    }
    let mut out = String::new();
    write_row(&mut out, fieldnames, lineterminator);
    for row in rows {
        let fields: Vec<String> = fieldnames
            .iter()
            .map(|name| row.get(name).cloned().unwrap_or_default())
            .collect();
        write_row(&mut out, &fields, lineterminator);
    }
    out
}

pub fn apply(source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
    let source = py_path(source);
    let (mut fieldnames, mut rows) = read_csv(&source)?;
    let raw = read_file(&source)?;
    let (mut crlf, mut lf, mut cr) = (0usize, 0usize, 0usize);
    let mut i = 0;
    while i < raw.len() {
        match raw[i] {
            b'\r' if raw.get(i + 1) == Some(&b'\n') => {
                crlf += 1;
                i += 2;
            }
            b'\r' => {
                cr += 1;
                i += 1;
            }
            b'\n' => {
                lf += 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    // max((b"\r\n", b"\n", b"\r"), key=endings.count): first max wins
    let line_ending = if crlf == 0 && lf == 0 && cr == 0 {
        "\n"
    } else if crlf >= lf && crlf >= cr {
        "\r\n"
    } else if lf >= cr {
        "\n"
    } else {
        "\r"
    };
    let src_col = col(&fieldnames, &SRC_CANDS, &[]).ok_or_else(|| {
        GtError::new(format!(
            "{}: kolom sumber tidak ditemukan",
            source.display()
        ))
    })?;
    let uid_col = col(&fieldnames, &UID_CANDS, &[&src_col]);
    let mut exclude: Vec<&str> = vec![&src_col];
    if let Some(u) = &uid_col {
        exclude.push(u);
    }
    let tgt_col = match col(&fieldnames, &TGT_CANDS, &exclude) {
        Some(c) => c,
        None => {
            fieldnames.push("target".into());
            "target".to_string()
        }
    };
    let mut index: IndexMap<String, usize> = IndexMap::new();
    for (i, row) in rows.iter().enumerate() {
        if !py_strip(row.get(&src_col).map(|s| s.as_str()).unwrap_or("")).is_empty() {
            index.insert(uid_of(row, &uid_col, i), i);
        }
    }
    let mut touched = 0usize;
    let mut expected: Vec<(String, String)> = Vec::new();
    for (uid, text) in translations {
        let Some(&row_idx) = index.get(uid) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        if let Some(bad) = control_bad(text) {
            return Err(control_error(&source, uid, bad));
        }
        rows[row_idx].insert(tgt_col.clone(), text.clone());
        expected.push((uid.clone(), text.clone()));
        touched += 1;
    }
    let data = write_csv(&fieldnames, &rows, line_ending);
    let out = py_path(out);
    atomic_replace(
        &out,
        false,
        |tmp| write_bytes_fsync(tmp, data.as_bytes()),
        |tmp| {
            let (_, check_rows) = read_csv(tmp)?;
            for (uid, text) in &expected {
                if check_rows[index[uid]].get(&tgt_col) != Some(text) {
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

pub struct CsvAdapter;
impl Adapter for CsvAdapter {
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
    fn read_targets(&self, path: &Path) -> Option<GtResult<StrMap>> {
        Some(read_targets(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows_of(text: &str) -> Vec<Vec<String>> {
        let mut p = CsvParser::from_text(text, Dialect::default());
        let mut rows = Vec::new();
        while let Some(r) = p.next_row() {
            rows.push(r.unwrap().0);
        }
        rows
    }

    #[test]
    fn reader_semantics() {
        assert_eq!(
            rows_of("a,b\r\n\"x\ny\",2\r\n"),
            vec![vec!["a", "b"], vec!["x\ny", "2"]]
        );
        assert_eq!(rows_of("a,b\n\"x\"y,2\n")[1], vec!["xy", "2"]);
        assert_eq!(rows_of("a,b\n\n1,2\n").len(), 3);
        assert_eq!(rows_of(""), Vec::<Vec<String>>::new());
        assert_eq!(rows_of("a,b\n\"x,2\n")[1], vec!["x,2\n".to_string()]);
    }

    #[test]
    fn sniffer_delimiters() {
        assert_eq!(
            sniff_dialect("key;text\na;Door\nb;Open\n", ",;\t")
                .unwrap()
                .delimiter,
            ';'
        );
        assert_eq!(
            sniff_dialect("key\ttext\na\tDoor\n", ",;\t")
                .unwrap()
                .delimiter,
            '\t'
        );
        assert!(sniff_dialect("hello world\nfoo bar\n", ",;\t").is_err());
    }

    #[test]
    fn writer_quoting() {
        let mut row = Row::new();
        row.insert("a".into(), "x,y".into());
        row.insert("b".into(), "\"q\"".into());
        assert_eq!(
            write_csv(&["a".into(), "b".into()], &[row], "\n"),
            "a,b\n\"x,y\",\"\"\"q\"\"\"\n"
        );
    }
}
