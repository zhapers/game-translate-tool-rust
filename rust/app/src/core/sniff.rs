//! Port of gt/sniff.py: bukti format dan sampel dari byte, tanpa akses file.

use std::sync::OnceLock;

use serde_json::Value;

use super::adapters_base::{
    decode_utf8_sig, decode_utf8_sig_incremental, py_is_space, py_lstrip, py_splitlines,
};
use super::adapters_csv::{CsvParser, DictReader, SRC_CANDS, col, sniff_dialect};
use super::adapters_json::{flatten, parse_json, strip_loose};
use super::adapters_larian::{cp1252_char, parse_xml_bytes};
use super::adapters_locres::{LOCRES_MAGIC as MAGIC, LocresFile};
use super::pycompat::py_strip;

pub const SAMPLE_SEED: u64 = 1234;
pub const SAMPLE_LIMIT: usize = 30;
pub const SAMPLE_CHARS: usize = 100;
pub const LOCRES_MAGIC: [u8; 16] = MAGIC;
pub const TEXT_SUFFIXES: [&str; 12] = [
    ".xml",
    ".csv",
    ".json",
    ".lua",
    ".po",
    ".pot",
    ".loca",
    ".locres",
    ".w3strings",
    ".strings",
    ".dlstrings",
    ".ilstrings",
];

pub fn detect(name: &str, head: &[u8], total_size: u64) -> Option<String> {
    // Nama hanya pemutus seri; ekstensi bukan bukti bahwa isi cocok adapter.
    if head.starts_with(&LOCRES_MAGIC) && total_size >= 17 {
        return Some("locres".into());
    }
    if head.starts_with(b"RTSW") && total_size >= 10 {
        return Some("w3strings".into());
    }
    if head.len() >= 8 {
        let count = u32::from_le_bytes(head[0..4].try_into().unwrap()) as u64;
        let size = u32::from_le_bytes(head[4..8].try_into().unwrap()) as u64;
        // count 0 hanya sah untuk header 8 byte telanjang.
        if (count > 0 || total_size == 8)
            && count <= super::adapters_f4::MAX_ENTRIES as u64
            && 8 + count * 8 + size == total_size
        {
            return Some("f4_strings".into());
        }
    }
    let text = decode_utf8_sig_incremental(head, head.len() as u64 == total_size)?;
    if text
        .chars()
        .any(|c| (c as u32) < 32 && !matches!(c, '\r' | '\n' | '\t'))
    {
        return None;
    }
    let clean = strip_xml_prolog(&text);
    if let Some(root) = xml_root_name(clean) {
        if root == "contentList" {
            return Some("larian_contentlist".into());
        }
        if root == "Table" && has_kcd_row(clean) {
            return Some("kcd_xml".into());
        }
        return None;
    }
    let lstripped = py_lstrip(&text);
    if lstripped.starts_with('{') || lstripped.starts_with('[') {
        if head.len() as u64 == total_size {
            if parse_json(&text).is_err() && parse_json(&strip_loose(&text)).is_err() {
                return None;
            }
        }
        return Some("json".into());
    }
    if regex_search_msgid(&text, "msgid") && regex_search_msgid(&text, "msgstr") {
        return Some("po".into());
    }
    // Untuk Lua nama dipakai sebagai penentu karena file .lua game mayoritas kode biasa;
    // isi tetap harus bukti. Nama .lua selesai di sini: tidak boleh jatuh ke deteksi CSV.
    if name.to_lowercase().ends_with(".lua") {
        return if looks_like_lua_table(&text) {
            Some("lua".into())
        } else {
            None
        };
    }
    let lines: Vec<&str> = py_splitlines(&text).into_iter().take(5).collect();
    if lines.len() >= 3 {
        for delimiter in [',', ';', '\t'] {
            let dialect = super::adapters_csv::Dialect {
                delimiter,
                strict: true,
                ..Default::default()
            };
            let mut parser = CsvParser::from_lines(&lines, dialect);
            let mut rows: Vec<Vec<String>> = Vec::new();
            let mut ok = true;
            while let Some(row) = parser.next_row() {
                match row {
                    Ok((row, _)) => rows.push(row),
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok
                && !rows.is_empty()
                && rows[0].len() > 1
                && rows.iter().all(|row| row.len() == rows[0].len())
            {
                return Some("csv".into());
            }
        }
    }
    None
}

/// Buang komentar Lua dari teks head: `--[[ ... ]]` / `--[==[ ... ]==]`
/// (level sama) lalu `-- ...` sampai akhir baris. Isi komentar diganti spasi
/// dan newline dipertahankan. `--` di dalam string literal bukan komentar.
/// Head yang terpotong di tengah komentar tidak membuat gagal.
fn strip_lua_comments(text: &str) -> String {
    let src = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(src.len());
    let mut i = 0usize;
    while i < src.len() {
        let b = src[i];
        if b == b'"' || b == b'\'' {
            let quote = b;
            out.push(b);
            i += 1;
            while i < src.len() {
                let c = src[i];
                out.push(c);
                i += 1;
                if c == b'\\' && i < src.len() {
                    out.push(src[i]);
                    i += 1;
                    continue;
                }
                if c == quote || c == b'\n' || c == b'\r' {
                    break;
                }
            }
            continue;
        }
        if b == b'[' {
            let mut j = i + 1;
            while j < src.len() && src[j] == b'=' {
                j += 1;
            }
            if j < src.len() && src[j] == b'[' {
                let level = j - i - 1;
                let end = find_lua_long_close(src, j + 1, level);
                out.extend_from_slice(&src[i..end]);
                i = end;
                continue;
            }
        }
        if b == b'-' && src.get(i + 1) == Some(&b'-') {
            let mut j = i + 2;
            let mut level: Option<usize> = None;
            if src.get(j) == Some(&b'[') {
                let mut m = j + 1;
                while m < src.len() && src[m] == b'=' {
                    m += 1;
                }
                if m < src.len() && src[m] == b'[' {
                    level = Some(m - j - 1);
                    j = m + 1;
                }
            }
            let end = match level {
                Some(level) => find_lua_long_close(src, j, level),
                None => {
                    let mut k = j;
                    while k < src.len() && src[k] != b'\n' && src[k] != b'\r' {
                        k += 1;
                    }
                    k
                }
            };
            for &c in &src[i..end] {
                if c == b'\n' || c == b'\r' {
                    out.push(c);
                } else {
                    out.push(b' ');
                }
            }
            i = end;
            continue;
        }
        out.push(b);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

/// Posisi setelah penutup `]==]` (level sama); head terpotong -> akhir slice.
fn find_lua_long_close(src: &[u8], from: usize, level: usize) -> usize {
    let mut k = from;
    while k < src.len() {
        if src[k] == b']' {
            let mut m = k + 1;
            let mut eq = 0usize;
            while m < src.len() && src[m] == b'=' && eq < level {
                m += 1;
                eq += 1;
            }
            if eq == level && src.get(m) == Some(&b']') {
                return m + 1;
            }
        }
        k += 1;
    }
    src.len()
}

fn lua_table_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r"(?m)^(?:return\s*\{|[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*\s*=\s*\{)",
        )
        .unwrap()
    })
}

/// `return {` atau `NAME(.NAME)* = {` di awal baris (jangkaran kolom 0, tanpa
/// indentasi) setelah komentar Lua dibuang. `==` tidak dianggap `=`.
fn looks_like_lua_table(text: &str) -> bool {
    lua_table_re().is_match(&strip_lua_comments(text))
}

/// re.sub(r"\A\s*(?:(?:<\?.*?\?>|<!--.*?-->)\s*)*", "", text, flags=re.S)
fn strip_xml_prolog(text: &str) -> &str {
    let mut rest = text.trim_start_matches(py_is_space);
    loop {
        let end = if let Some(after) = rest.strip_prefix("<?") {
            after.find("?>").map(|i| i + 4)
        } else if let Some(after) = rest.strip_prefix("<!--") {
            after.find("-->").map(|i| i + 7)
        } else {
            None
        };
        match end {
            Some(end) => {
                rest = rest[end..].trim_start_matches(py_is_space);
            }
            None => return rest,
        }
    }
}

/// re.match(r"<([A-Za-z_][\w.-]*)(?=[\s/>])", clean)
fn xml_root_name(clean: &str) -> Option<&str> {
    let rest = clean.strip_prefix('<')?;
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    let mut end = first.len_utf8();
    for (i, c) in chars {
        if c == '_' || c == '.' || c == '-' || c.is_alphanumeric() {
            end = i + c.len_utf8();
        } else {
            break;
        }
    }
    match rest[end..].chars().next() {
        Some(c) if py_is_space(c) || c == '/' || c == '>' => Some(&rest[..end]),
        _ => None,
    }
}

/// re.search(r"<Row\s*>\s*<Cell(?:\s|>)", clean)
fn has_kcd_row(clean: &str) -> bool {
    let mut search = clean;
    while let Some(idx) = search.find("<Row") {
        let after = &search[idx + 4..];
        let after = after.trim_start_matches(py_is_space);
        if let Some(after) = after.strip_prefix('>') {
            let after = after.trim_start_matches(py_is_space);
            if let Some(after) = after.strip_prefix("<Cell") {
                match after.chars().next() {
                    Some(c) if py_is_space(c) || c == '>' => return true,
                    _ => {}
                }
            }
        }
        search = &search[idx + 4..];
    }
    false
}

/// re.search(r'^msgid\s+"', text, re.M)
fn regex_search_msgid(text: &str, keyword: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let kw: Vec<char> = keyword.chars().collect();
    for start in 0..chars.len() {
        if start > 0 && chars[start - 1] != '\n' {
            continue;
        }
        if chars[start..].starts_with(&kw) {
            let mut i = start + kw.len();
            let ws_start = i;
            while i < chars.len() && py_is_space(chars[i]) {
                i += 1;
            }
            if i > ws_start && chars.get(i) == Some(&'"') {
                return true;
            }
        }
    }
    false
}

// ---------- Python random.Random(seed).sample ----------

struct Mt19937 {
    state: [u32; 624],
    index: usize,
}

impl Mt19937 {
    fn new(seed: i64) -> Self {
        // CPython Random.seed(int): key = little-endian 32-bit words of
        // abs(seed) (seed 0 -> [0]), init_by_array.
        let mut value = seed.unsigned_abs();
        let mut key: Vec<u32> = Vec::new();
        if value == 0 {
            key.push(0);
        }
        while value > 0 {
            key.push((value & 0xffffffff) as u32);
            value >>= 32;
        }
        let mut mt = Self {
            state: [0; 624],
            index: 624,
        };
        mt.init_genrand(19650218);
        let mut i = 1usize;
        let mut j = 0usize;
        for _ in 0..624.max(key.len()) {
            mt.state[i] = (mt.state[i]
                ^ (mt.state[i - 1] ^ (mt.state[i - 1] >> 30)).wrapping_mul(1664525))
            .wrapping_add(key[j])
            .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= 624 {
                mt.state[0] = mt.state[623];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..623 {
            mt.state[i] = (mt.state[i]
                ^ (mt.state[i - 1] ^ (mt.state[i - 1] >> 30)).wrapping_mul(1566083941))
            .wrapping_sub(i as u32);
            i += 1;
            if i >= 624 {
                mt.state[0] = mt.state[623];
                i = 1;
            }
        }
        mt.state[0] = 0x80000000;
        mt
    }

    fn init_genrand(&mut self, seed: u32) {
        self.state[0] = seed;
        for i in 1..624 {
            self.state[i] = 1812433253u32
                .wrapping_mul(self.state[i - 1] ^ (self.state[i - 1] >> 30))
                .wrapping_add(i as u32);
        }
        self.index = 624;
    }

    fn genrand_uint32(&mut self) -> u32 {
        if self.index >= 624 {
            for i in 0..624 {
                let y = (self.state[i] & 0x80000000) | (self.state[(i + 1) % 624] & 0x7fffffff);
                self.state[i] = self.state[(i + 397) % 624] ^ (y >> 1);
                if y & 1 != 0 {
                    self.state[i] ^= 0x9908b0df;
                }
            }
            self.index = 0;
        }
        let mut y = self.state[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c5680;
        y ^= (y << 15) & 0xefc60000;
        y ^= y >> 18;
        y
    }

    fn getrandbits(&mut self, k: u32) -> u64 {
        if k <= 32 {
            return (self.genrand_uint32() >> (32 - k)) as u64;
        }
        // CPython: words filled little-endian, excess bits shifted off top.
        let mut result: u128 = 0;
        let mut remaining = k;
        let mut shift = 0;
        while remaining > 0 {
            let mut word = self.genrand_uint32();
            if remaining < 32 {
                word >>= 32 - remaining;
            }
            result |= (word as u128) << shift;
            shift += 32;
            remaining = remaining.saturating_sub(32);
        }
        result as u64
    }

    fn randbelow(&mut self, n: usize) -> usize {
        let k = (usize::BITS - n.leading_zeros()) as u32;
        loop {
            let r = self.getrandbits(k) as usize;
            if r < n {
                return r;
            }
        }
    }

    /// random.sample(range(n), k) indices (CPython 3.12 algorithm).
    fn sample_indices(&mut self, n: usize, k: usize) -> Vec<usize> {
        let mut result = vec![0usize; k];
        let mut setsize = 21usize;
        if k > 5 {
            setsize += 4usize.pow(((k * 3) as f64).log(4.0).ceil() as u32);
        }
        if n <= setsize {
            let mut pool: Vec<usize> = (0..n).collect();
            for i in 0..k {
                let j = self.randbelow(n - i);
                result[i] = pool[j];
                pool[j] = pool[n - i - 1];
            }
        } else {
            let mut selected: Vec<usize> = Vec::new();
            for i in 0..k {
                let mut j = self.randbelow(n);
                while selected.contains(&j) {
                    j = self.randbelow(n);
                }
                selected.push(j);
                result[i] = j;
            }
        }
        result
    }
}

pub type SampleStats = Value;

fn empty_stats() -> SampleStats {
    Value::Object(serde_json::Map::new())
}

fn stats_insert(stats: &mut SampleStats, key: &str, value: Value) {
    if let Value::Object(map) = stats {
        map.insert(key.to_string(), value);
    }
}

/// sample_unit(adapter_id, name, data, limit=, seed=, source_samples=)
/// -> (samples, count, stats). Kegagalan parse -> ([], 0, {}).
pub fn sample_unit(
    adapter_id: &str,
    name: &str,
    data: &[u8],
    limit: usize,
    seed: u64,
    source_samples: &mut Vec<String>,
) -> (Vec<String>, usize, SampleStats) {
    let values = match collect_values(adapter_id, name, data) {
        Ok(Some(values)) => values,
        Ok(None) => return (Vec::new(), 0, empty_stats()),
        Err(SampleError::NoSourceColumn) => {
            let mut stats = empty_stats();
            stats_insert(
                &mut stats,
                "status",
                Value::String("no_source_column".into()),
            );
            return (Vec::new(), 0, stats);
        }
        Err(SampleError::Failed) => return (Vec::new(), 0, empty_stats()),
    };
    if values.is_empty() {
        // Terparsir utuh tetapi nol teks; stats kosong berarti GAGAL baca.
        let mut stats = empty_stats();
        stats_insert(&mut stats, "parsed", Value::Bool(true));
        return (Vec::new(), 0, stats);
    }
    let mut lengths: Vec<usize> = values.iter().map(|v| v.chars().count()).collect();
    lengths.sort_unstable();
    let len_p90 = lengths[(lengths.len() - 1).min((lengths.len() as f64 * 0.9) as usize)];
    let len_mean = lengths.iter().sum::<usize>() as f64 / lengths.len() as f64;
    let share_multiword = values
        .iter()
        .filter(|v| v.split_whitespace().count() > 1)
        .count() as f64
        / values.len() as f64;
    let mut stats = empty_stats();
    stats_insert(&mut stats, "len_p90", Value::from(len_p90));
    stats_insert(
        &mut stats,
        "len_mean",
        serde_json::Number::from_f64(len_mean)
            .map(Value::Number)
            .unwrap_or(Value::Null),
    );
    stats_insert(
        &mut stats,
        "share_multiword",
        serde_json::Number::from_f64(share_multiword)
            .map(Value::Number)
            .unwrap_or(Value::Null),
    );
    stats_insert(&mut stats, "parsed", Value::Bool(true));
    stats_insert(&mut stats, "partial", Value::Bool(false));
    let k = limit.min(values.len());
    let chosen_idx = Mt19937::new(seed as i64).sample_indices(values.len(), k);
    let chosen: Vec<String> = chosen_idx.iter().map(|&i| values[i].clone()).collect();
    source_samples.extend(chosen.iter().cloned());
    let samples: Vec<String> = chosen
        .iter()
        .map(|v| {
            v.chars()
                .take(SAMPLE_CHARS)
                .map(|c| {
                    if (c as u32) < 0x80 {
                        c.to_string()
                    } else if (c as u32) <= 0xff {
                        format!("\\x{:02x}", c as u32)
                    } else if (c as u32) <= 0xffff {
                        format!("\\u{:04x}", c as u32)
                    } else {
                        format!("\\U{:08x}", c as u32)
                    }
                })
                .collect()
        })
        .collect();
    (samples, values.len(), stats)
}

enum SampleError {
    Failed,
    NoSourceColumn,
}

impl From<super::types::GtError> for SampleError {
    fn from(_: super::types::GtError) -> Self {
        SampleError::Failed
    }
}

/// Ok(None) = Python early return ([], 0, {}).
fn collect_values(
    adapter_id: &str,
    name: &str,
    data: &[u8],
) -> Result<Option<Vec<String>>, SampleError> {
    let values: Vec<String> = match adapter_id {
        "f4_strings" => {
            if detect(name, &data[..data.len().min(32)], data.len() as u64).as_deref()
                != Some("f4_strings")
            {
                return Ok(None);
            }
            let count = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
            let base = 8 + count * 8;
            let normalized = name.replace('\\', "/");
            let suffix = {
                let base_name = normalized.rsplit('/').next().unwrap_or("");
                match base_name.rfind('.') {
                    Some(i) if i > 0 => base_name[i..].to_lowercase(),
                    _ => String::new(),
                }
            };
            if !matches!(suffix.as_str(), ".strings" | ".dlstrings" | ".ilstrings") {
                return Ok(None);
            }
            let mut seen: Vec<u32> = Vec::new();
            let mut values = Vec::new();
            for entry in 0..count {
                let at = 8 + entry * 8;
                let sid = u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
                let offset = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap()) as usize;
                if seen.contains(&sid) || base + offset >= data.len() {
                    return Ok(None);
                }
                seen.push(sid);
                let mut start = base + offset;
                let end = if suffix == ".strings" {
                    let limit = data.len().min(start + super::adapters_f4::MAX_ENTRY_BYTES);
                    match data[start..limit].iter().position(|&b| b == 0) {
                        Some(p) => start + p,
                        None => return Ok(None),
                    }
                } else {
                    if start + 4 > data.len() {
                        return Err(SampleError::Failed);
                    }
                    let length =
                        u32::from_le_bytes(data[start..start + 4].try_into().unwrap()) as usize;
                    start += 4;
                    if length == 0
                        || length > super::adapters_f4::MAX_ENTRY_BYTES
                        || start + length - 1 >= data.len()
                        || data[start + length - 1] != 0
                    {
                        return Ok(None);
                    }
                    start + length - 1
                };
                if end < start {
                    return Ok(None);
                }
                let raw = &data[start..end];
                match std::str::from_utf8(raw) {
                    Ok(s) => values.push(s.to_string()),
                    Err(_) => {
                        let mut s = String::new();
                        for &b in raw {
                            match cp1252_char(b) {
                                Some(c) => s.push(c),
                                None => return Err(SampleError::Failed),
                            }
                        }
                        values.push(s);
                    }
                }
            }
            values
        }
        "larian_contentlist" | "kcd_xml" => {
            let lower: Vec<u8> = data.iter().map(|b| b.to_ascii_lowercase()).collect();
            if lower.windows(9).any(|w| w == b"<!doctype")
                || lower.windows(8).any(|w| w == b"<!entity")
            {
                return Ok(None);
            }
            let root = parse_xml_bytes(data)?;
            if adapter_id == "larian_contentlist" && root.tag == "contentList" {
                root.children
                    .iter()
                    .filter(|e| e.tag == "content")
                    .map(|e| {
                        let mut parts = Vec::new();
                        e.itertext(&mut parts);
                        parts.concat()
                    })
                    .collect()
            } else if adapter_id == "kcd_xml" && root.tag == "Table" {
                root.children
                    .iter()
                    .filter(|r| r.tag == "Row")
                    .filter_map(|r| {
                        let cells: Vec<_> = r.children.iter().filter(|c| c.tag == "Cell").collect();
                        if cells.len() == 3 {
                            Some(cells[1].text.clone().unwrap_or_default())
                        } else {
                            None
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            }
        }
        "json" => {
            let text = decode_utf8_sig(data)?;
            let parsed = match parse_json(&text) {
                Ok(v) => v,
                Err(_) => parse_json(&strip_loose(&text))?,
            };
            flatten(&parsed).into_iter().map(|(_, v)| v).collect()
        }
        "lua" => super::adapters_lua::extract_bytes(data)?
            .into_iter()
            .map(|u| u.source)
            .collect(),
        "csv" => {
            let text = decode_utf8_sig(data)?;
            let sample: String = text.chars().take(4096).collect();
            let dialect = match sniff_dialect(&sample, ",;\t") {
                Ok(d) => d,
                Err(_) => {
                    // Baris editor kadang punya delimiter ekstra; header
                    // tetap membuktikan skema.
                    let first_two = py_splitlines(&text)
                        .into_iter()
                        .take(2)
                        .collect::<Vec<_>>()
                        .join("\n");
                    sniff_dialect(&first_two, ",;\t")?
                }
            };
            let parser = CsvParser::from_stringio(&text, dialect);
            let mut reader = DictReader::new(parser)?;
            let fieldnames = reader.fieldnames.clone().unwrap_or_default();
            let Some(column) = col(&fieldnames, &SRC_CANDS, &[]) else {
                return Err(SampleError::NoSourceColumn);
            };
            let mut values = Vec::new();
            while let Some(row) = reader.next_dict_row() {
                let row = row?;
                // row.get(column, "").strip(): None value -> AttributeError
                match row.values.get(&column) {
                    Some(Some(v)) => {
                        if !py_strip(v).is_empty() {
                            values.push(v.clone());
                        }
                    }
                    _ => return Err(SampleError::Failed),
                }
            }
            values
        }
        "po" => {
            let text = decode_utf8_sig(data)?;
            let po = super::polib::pofile_str(&text)?;
            po.entries.iter().map(|e| e.msgid.clone()).collect()
        }
        "locres" => {
            if data.is_empty() {
                return Err(SampleError::Failed);
            }
            let resource = LocresFile::read_bytes(data)?;
            resource
                .namespaces
                .values()
                .flat_map(|ns| ns.entries.values())
                .map(|e| e.translation.clone())
                .collect()
        }
        "w3strings" => {
            let parsed = super::adapters_w3::parse_w3strings(data, name)?;
            parsed.block1.iter().map(|e| e.text.clone()).collect()
        }
        _ => return Ok(None),
    };
    Ok(Some(values))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_formats() {
        assert_eq!(
            detect(
                "anything.xml",
                b"\xef\xbb\xbf<?xml version=\"1.0\"?><!-- a --><contentList />",
                51
            ),
            Some("larian_contentlist".into())
        );
        assert_eq!(
            detect("anything.csv", b"key,text\na,Door\nb,Open\n", 24),
            Some("csv".into())
        );
        assert_eq!(detect("anything.csv", b"one line,only", 13), None);
        assert_eq!(
            detect("anything.json", b"{\"text\": \"Door\"}", 16),
            Some("json".into())
        );
        assert_eq!(
            detect("strings.lua", b"STRINGS = {\n  TITLE = \"Hello\",\n}\n", 33),
            Some("lua".into())
        );
        assert_eq!(
            detect("notes.txt", b"STRINGS = {\n  TITLE = \"Hello\",\n}\n", 33),
            None
        );
        // DST: komentar blok + komentar baris panjang, lalu `STRINGS =` dan `{` di baris berikut.
        let dst = b"--[[\n  komentar -- dengan \"tanda kutip\n  -- [[ bukan penutup\n]]\n-- baris komentar\n-- lagi\nSTRINGS =\n{\n  TITLE = \"Pick your style.\",\n}\n";
        assert_eq!(detect("strings.lua", dst, dst.len() as u64), Some("lua".into()));
        let balatro = b"return\n{\n  descriptions = {}\n}\n";
        assert_eq!(
            detect("strings.lua", balatro, balatro.len() as u64),
            Some("lua".into())
        );
        // Head terpotong di tengah komentar blok: tidak panic dan tetap `None`.
        let cut = b"--[[ komentar belum ditutup\nSTRINGS = {\n";
        assert_eq!(detect("strings.lua", cut, 9999), None);
        // Head terpotong di tengah karakter UTF-8 multi-byte: tidak panic.
        let mut utf8_cut: Vec<u8> = b"-- \xe2\x80".to_vec();
        utf8_cut.extend_from_slice(b"--[==[ blok\n");
        assert_eq!(detect("strings.lua", &utf8_cut, 9999), None);
        // `--` di dalam string bukan komentar; `STRINGS` asli tetap terdeteksi.
        let str_dash = b"local s = \"--[[ bukan komentar\"\nSTRINGS =\n{\n  A = \"x\",\n}\n";
        assert_eq!(
            detect("strings.lua", str_dash, str_dash.len() as u64),
            Some("lua".into())
        );
        // Kutip di dalam komentar baris tidak boleh memulai mode string.
        let comment_quote = b"-- komentar dengan \"kutip\nSTRINGS = {\n  A = \"x\",\n}\n";
        assert_eq!(
            detect("strings.lua", comment_quote, comment_quote.len() as u64),
            Some("lua".into())
        );
        // `==` bukan `=`.
        let eq = b"FLAG == {\n}\n";
        assert_eq!(detect("strings.lua", eq, eq.len() as u64), None);
        // Kode Lua biasa tidak boleh jatuh ke deteksi CSV.
        let code = b"local a, b = 1, 2\nlocal c, d = 3, 4\nlocal e, f = 5, 6\n";
        assert_eq!(detect("strings.lua", code, code.len() as u64), None);
        assert_eq!(detect("notes.txt", code, code.len() as u64), Some("csv".into()));
        // Kode komponen/prefab DST: assignment ber-indentasi di dalam fungsi bukan tabel.
        let func = b"function F()\n    self.x = {}\nend\n";
        assert_eq!(detect("strings.lua", func, func.len() as u64), None);
        let comp = b"local Foo = Class(function(self, inst)\n    inst.components = {}\nend)\n";
        assert_eq!(detect("strings.lua", comp, comp.len() as u64), None);
        // Nama non-.lua dengan konten tabel Lua bukan `lua`.
        assert_eq!(
            detect("notes.txt", balatro, balatro.len() as u64),
            None
        );
        // `.lua` case-insensitive.
        assert_eq!(
            detect("STRINGS.LUA", balatro, balatro.len() as u64),
            Some("lua".into())
        );
    }

    #[test]
    fn sample_random_matches_python() {
        // random.Random(1234).sample(range(100), 30)
        let idx = Mt19937::new(1234).sample_indices(100, 30);
        assert_eq!(
            idx,
            vec![
                99, 56, 14, 0, 11, 74, 4, 85, 88, 10, 12, 45, 30, 2, 3, 86, 44, 82, 79, 61, 78, 59,
                19, 95, 23, 97, 1, 64, 62, 31
            ]
        );
        assert_eq!(Mt19937::new(1234).sample_indices(5, 5), vec![3, 0, 4, 2, 1]);
    }
}
