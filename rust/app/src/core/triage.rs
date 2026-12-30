//! Port of gt/triage.py: measured-content triage and tooling provenance,
//! no I/O. Reason strings are byte-for-byte the Python originals (ADR-004).
//!
//! `classify` takes the same dict shape as Python, as a serde_json::Value
//! object: rel_path, samples, n_entries, len_mean, len_p90,
//! share_multiword. Extra keys (stats from sniff) are ignored, as in Python.

use serde_json::Value;

use super::project::casefold;
use super::pycompat::py_is_space;

// Dua populasi minimal seperlima perlu pratinjau (uji buta 732 unit).
pub const MIXED_MIN_SHARE: f64 = 0.20;
// Tiga kontrol dari 30 lebih pasti daripada CamelCase.
pub const BINARY_MIX_MIN_SHARE: f64 = 0.10;
// Satu atau dua CamelCase masih mungkin nama tampilan sah.
pub const CAMEL_MIN_SAMPLES: usize = 3;
// Flag pada data uji panjangnya satu karakter, bukan nama item pendek.
pub const FLAG_MAX_P90: f64 = 1.0;
// Flag pada data uji panjangnya satu karakter, bukan nama item pendek.
pub const FLAG_MIN_BAD_SHARE: f64 = 0.20;
// Satu entri multi-kata cukup untuk menyelamatkan teks langka.
pub const SPARSE_MIN_WORD_ENTRIES: f64 = 1.0;
// FormID 32-bit lazimnya delapan digit; jangan tolak singkatan pendek.
pub const HEX_MIN_LENGTH: usize = 8;

const ENGINE_PACKAGES: &[&str] = &[
    "engine",
    "unrealed",
    "crashreportclient",
    "crashreporter",
    "editor",
    "launcher",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub include: bool,
    pub reason: String,
    pub review: bool,
}

impl Verdict {
    fn new(include: bool, reason: String, review: bool) -> Self {
        Self {
            include,
            reason,
            review,
        }
    }
}

/// Python str.isprintable() approximation: ASCII space is printable;
/// Other/Separator categories are not. Unassigned (Cn) code points other
/// than the noncharacters below are treated as printable (known gap).
pub(crate) fn py_is_printable(c: char) -> bool {
    let cp = c as u32;
    if c == ' ' {
        return true;
    }
    if c.is_control() {
        return false;
    }
    match cp {
        // Zs (except space), Zl, Zp
        0x00a0 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 => false,
        // Cf format characters
        0x00ad
        | 0x0600..=0x0605
        | 0x061c
        | 0x06dd
        | 0x070f
        | 0x0890..=0x0891
        | 0x08e2
        | 0x180e
        | 0x200b..=0x200f
        | 0x202a..=0x202e
        | 0x2060..=0x2064
        | 0x2066..=0x206f
        | 0xfeff
        | 0xfff9..=0xfffb
        | 0x110bd
        | 0x110cd
        | 0x13430..=0x1343f
        | 0x1bca0..=0x1bca3
        | 0x1d173..=0x1d182
        | 0xe0001
        | 0xe0020..=0xe007f => false,
        // Co private use
        0xe000..=0xf8ff | 0xf0000..=0xffffd | 0x100000..=0x10fffd => false,
        // Noncharacters (Cn)
        0xfdd0..=0xfdef | 0xfffe | 0xffff => false,
        _ => true,
    }
}

/// Kenali paket lokalisasi, bukan tebakan isi berdasarkan nama file.
pub fn provenance(rel_path: &str) -> &'static str {
    let folded = casefold(&rel_path.replace('\\', "/"));
    let parts: Vec<&str> = folded.split('/').collect();
    if parts.len() >= 5 {
        for i in 0..parts.len() - 4 {
            if parts[i] == "content" && parts[i + 1] == "localization" {
                return if ENGINE_PACKAGES.contains(&parts[i + 2]) {
                    "engine"
                } else {
                    "game"
                };
            }
        }
    }
    "unknown"
}

/// Decode escape heksadesimal saja (\xHH, \uHHHH), jangan rusak backslash path.
/// Returns None when an escape decodes to a lone surrogate, which Python
/// holds as a non-printable character (kind "binary").
fn decode_escapes(sample: &str) -> Option<String> {
    let chars: Vec<char> = sample.chars().collect();
    let mut out = String::with_capacity(sample.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() && (chars[i + 1] == 'x' || chars[i + 1] == 'u') {
            let digits = if chars[i + 1] == 'x' { 2 } else { 4 };
            if i + 2 + digits <= chars.len()
                && chars[i + 2..i + 2 + digits]
                    .iter()
                    .all(|c| c.is_ascii_hexdigit())
            {
                let hex: String = chars[i + 2..i + 2 + digits].iter().collect();
                let code = u32::from_str_radix(&hex, 16).unwrap();
                if (0xd800..=0xdfff).contains(&code) {
                    return None;
                }
                out.push(char::from_u32(code).unwrap());
                i += 2 + digits;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    Some(out)
}

/// _PATH fullmatch: ^(?:[A-Za-z]:)?[^\s<>]*[\\/][^\s<>]+\.[A-Za-z0-9]+$
fn is_path_like(value: &str) -> bool {
    let chars: Vec<char> = value.chars().collect();
    if chars
        .iter()
        .any(|&c| py_is_space(c) || c == '<' || c == '>')
    {
        return false;
    }
    // Optional drive prefix is subsumed: [^\s<>]* may consume "C:" anyway.
    for slash in 0..chars.len() {
        if chars[slash] != '/' && chars[slash] != '\\' {
            continue;
        }
        // [^\s<>]+ then \. then [A-Za-z0-9]+ at end.
        for dot in slash + 2..chars.len() {
            if chars[dot] == '.'
                && dot + 1 < chars.len()
                && chars[dot + 1..].iter().all(|c| c.is_ascii_alphanumeric())
            {
                return true;
            }
        }
    }
    false
}

/// _HEX fullmatch: (?:0x[0-9a-fA-F]+|[0-9a-fA-F]{8,})
fn is_hex_like(value: &str) -> bool {
    if let Some(rest) = value.strip_prefix("0x") {
        return !rest.is_empty() && rest.chars().all(|c| c.is_ascii_hexdigit());
    }
    value.chars().count() >= HEX_MIN_LENGTH && value.chars().all(|c| c.is_ascii_hexdigit())
}

/// _MARKUP sub with " ": <[^<>]*> | \{[^{}]*\} | \$[A-Za-z_][A-Za-z0-9_]*;
fn strip_markup(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '<' || c == '{' {
            let close = if c == '<' { '>' } else { '}' };
            let mut j = i + 1;
            while j < chars.len() && chars[j] != close && chars[j] != c {
                j += 1;
            }
            if j < chars.len() && chars[j] == close {
                out.push(' ');
                i = j + 1;
                continue;
            }
        } else if c == '$'
            && i + 1 < chars.len()
            && (chars[i + 1].is_ascii_alphabetic() || chars[i + 1] == '_')
        {
            let mut j = i + 2;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if j < chars.len() && chars[j] == ';' {
                out.push(' ');
                i = j + 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// _ANNOTATION sub: \s+\[[A-Z][A-Z0-9_ -]*\]$ (single anchored match).
fn strip_annotation(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.last() != Some(&']') {
        return value.to_string();
    }
    let Some(open) = chars.iter().rposition(|&c| c == '[') else {
        return value.to_string();
    };
    let inside = &chars[open + 1..chars.len() - 1];
    if inside.is_empty()
        || !inside[0].is_ascii_uppercase()
        || !inside[1..].iter().all(|&c| {
            c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' || c == ' ' || c == '-'
        })
    {
        return value.to_string();
    }
    let mut start = open;
    while start > 0 && py_is_space(chars[start - 1]) {
        start -= 1;
    }
    if start == open {
        return value.to_string();
    }
    chars[..start].iter().collect()
}

fn kind(sample: &str) -> &'static str {
    let Some(value) = decode_escapes(sample) else {
        return "binary";
    };
    if value
        .chars()
        .any(|c| !py_is_printable(c) && c != '\r' && c != '\n' && c != '\t')
    {
        return "binary";
    }
    let value = super::pycompat::py_strip(&value);
    if value.is_empty() {
        return "blank";
    }
    if is_path_like(value) || is_hex_like(value) {
        return "technical";
    }
    let core = strip_annotation(&strip_markup(value));
    let core = super::pycompat::py_strip(&core);
    if core.is_empty() {
        return "format";
    }
    if !core.chars().any(py_is_space) {
        // _UNDERSCORE fullmatch: [A-Za-z0-9]+_[A-Za-z0-9_]+
        let underscore = {
            let mut split = core.splitn(2, '_');
            let head = split.next().unwrap_or("");
            match split.next() {
                Some(tail) => {
                    !head.is_empty()
                        && head.chars().all(|c| c.is_ascii_alphanumeric())
                        && !tail.is_empty()
                        && tail.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                }
                None => false,
            }
        };
        if underscore {
            return "technical";
        }
        // _CAMEL search: [a-z][A-Z] | [A-Z]{2}[a-z]
        let chars: Vec<char> = core.chars().collect();
        let camel = chars
            .windows(2)
            .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase())
            || chars.windows(3).any(|w| {
                w[0].is_ascii_uppercase() && w[1].is_ascii_uppercase() && w[2].is_ascii_lowercase()
            });
        if camel && core.chars().all(|c| c.is_alphanumeric()) {
            return "camel";
        }
    }
    if core.chars().any(|c| c.is_ascii_alphabetic())
        || core.chars().all(|c| matches!(c, '.' | '!' | '?'))
    {
        return "text";
    }
    if core.chars().any(|c| c.is_numeric()) {
        "technical"
    } else {
        "format"
    }
}

fn num(unit: &Value, key: &str, default: f64) -> f64 {
    match unit.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        _ => default,
    }
}

/// Python f"{x:g}" (6 significant digits).
pub(crate) fn py_g(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    let sci = format!("{x:.5e}"); // d.dddddde<exp>
    let (mant, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if exp < -4 || exp >= 6 {
        let mant = mant.trim_end_matches('0').trim_end_matches('.');
        return format!(
            "{}e{}{:02}",
            mant,
            if exp < 0 { "-" } else { "+" },
            exp.abs()
        );
    }
    let decimals = (5 - exp).max(0) as usize;
    let fixed = format!("{x:.decimals$}");
    if fixed.contains('.') {
        fixed
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        fixed
    }
}

fn pct(share: f64) -> String {
    format!("{:.0}%", share * 100.0)
}

/// Sertakan campuran dengan flag tinjauan; ambang isi dari uji buta.
pub fn classify(unit: &Value) -> Verdict {
    // Nama file bukan bukti ISI; jalur paket di sini membuktikan ASAL perkakas.
    let rel_path = unit.get("rel_path").and_then(Value::as_str).unwrap_or("");
    if provenance(rel_path) == "engine" {
        return Verdict::new(
            false,
            "1 paket lokalisasi perkakas engine dikenali dari jalur, bukan teks pemain.".into(),
            false,
        );
    }
    let samples: Vec<&str> = match unit.get("samples") {
        None => Vec::new(),
        Some(Value::Array(items)) if items.iter().all(|s| s.is_string()) => {
            items.iter().map(|s| s.as_str().unwrap()).collect()
        }
        Some(_) => {
            return Verdict::new(
                true,
                "0 sampel valid tersedia sehingga isi perlu ditinjau sebelum diterjemahkan.".into(),
                true,
            );
        }
    };
    let kinds: Vec<&str> = samples.iter().map(|s| kind(s)).collect();
    let active: Vec<&str> = kinds
        .iter()
        .copied()
        .filter(|k| *k != "blank" && *k != "format")
        .collect();
    if active.is_empty() {
        if samples.is_empty() {
            return Verdict::new(
                true,
                "0 sampel isi diperiksa sehingga kandidat perlu ditinjau sebelum diterjemahkan."
                    .into(),
                true,
            );
        }
        if kinds.contains(&"format") {
            return Verdict::new(
                false,
                format!(
                    "{} sampel hanya memuat format atau placeholder tanpa kata untuk diterjemahkan.",
                    samples.len()
                ),
                false,
            );
        }
        let mean = num(unit, "len_mean", 0.0);
        let word_entries = num(unit, "n_entries", 0.0) * num(unit, "share_multiword", 0.0);
        if mean > 0.0 && word_entries >= SPARSE_MIN_WORD_ENTRIES {
            return Verdict::new(
                true,
                format!(
                    "Statistik mencatat sekitar {word_entries:.0} entri multi-kata meski seluruh sampel kosong."
                ),
                false,
            );
        }
        if mean > 0.0 {
            return Verdict::new(
                true,
                format!(
                    "{} sampel kosong tetapi panjang rata-rata {} karakter sehingga perlu ditinjau.",
                    samples.len(),
                    py_g(mean)
                ),
                true,
            );
        }
        return Verdict::new(
            false,
            format!(
                "{} sampel kosong dan panjang rata-rata entri 0 karakter.",
                samples.len()
            ),
            false,
        );
    }
    let total = active.len();
    let count = |name: &str| active.iter().filter(|k| **k == name).count();
    let binary_share = count("binary") as f64 / total as f64;
    let mut bad = count("technical") + count("binary");
    let camel = count("camel");
    // ponytail: sampel bukan sensus; periksa seluruh entri sebelum ekspor.
    if num(unit, "len_p90", f64::INFINITY) <= FLAG_MAX_P90
        && (bad + kinds.iter().filter(|k| **k == "format").count()) as f64 / kinds.len() as f64
            >= FLAG_MIN_BAD_SHARE
        && binary_share > 0.0
    {
        return Verdict::new(
            false,
            format!(
                "P90 panjang maksimal {} karakter dan {} sampel isi memuat kontrol biner, khas flag.",
                FLAG_MAX_P90 as i64,
                pct(binary_share)
            ),
            false,
        );
    }
    if total >= CAMEL_MIN_SAMPLES {
        bad += camel;
    }
    let bad_share = bad as f64 / total as f64;
    let text_share = 1.0 - bad_share;
    if bad_share.min(text_share) >= MIXED_MIN_SHARE
        || binary_share.min(text_share) >= BINARY_MIX_MIN_SHARE
    {
        return Verdict::new(
            true,
            format!(
                "Dari {total} sampel isi, {} berupa teks dan {} berpola teknis sehingga perlu pratinjau.",
                pct(text_share),
                pct(bad_share)
            ),
            true,
        );
    }
    if bad_share > text_share {
        return Verdict::new(
            false,
            format!(
                "Sebanyak {} dari {total} sampel isi berupa kontrol biner, path, angka, atau identifier.",
                pct(bad_share)
            ),
            false,
        );
    }
    Verdict::new(
        true,
        format!(
            "Sebanyak {} dari {total} sampel isi terbaca sebagai teks, termasuk nama atau label pendek.",
            pct(text_share)
        ),
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn provenance_engine_game_unknown() {
        assert_eq!(
            provenance("Game/Content/Localization/Engine/en/Game.json"),
            "engine"
        );
        assert_eq!(
            provenance("Game/Content/Localization/Game/en/Game.json"),
            "game"
        );
        assert_eq!(provenance("Content/Localization/Engine"), "unknown");
        assert_eq!(provenance("data/english.xml"), "unknown");
    }

    #[test]
    fn classify_text_and_technical() {
        let v =
            classify(&json!({"rel_path": "a.xml", "samples": ["Hello world", "Open the door"]}));
        assert!(v.include && !v.review);
        assert_eq!(
            v.reason,
            "Sebanyak 100% dari 2 sampel isi terbaca sebagai teks, termasuk nama atau label pendek."
        );
        let v = classify(&json!({"samples": ["item_sword_01", "quest_flag_02", "DEADBEEF42"]}));
        assert!(!v.include && !v.review);
        assert_eq!(
            v.reason,
            "Sebanyak 100% dari 3 sampel isi berupa kontrol biner, path, angka, atau identifier."
        );
    }

    #[test]
    fn classify_mixed_and_empty() {
        let v = classify(&json!({"samples": ["Hello world", "item_sword_01"]}));
        assert!(v.include && v.review);
        let v = classify(&json!({"samples": []}));
        assert!(v.include && v.review);
        let v = classify(&json!({"samples": ["{0}", "<b></b>"]}));
        assert!(!v.include);
        let v = classify(
            &json!({"samples": ["", ""], "len_mean": 12.5, "n_entries": 10, "share_multiword": 0.5}),
        );
        assert!(v.include && !v.review);
        assert_eq!(
            v.reason,
            "Statistik mencatat sekitar 5 entri multi-kata meski seluruh sampel kosong."
        );
    }

    #[test]
    fn kind_escapes_and_camel() {
        assert_eq!(kind("\\x41\\x42"), "text"); // "AB"
        assert_eq!(kind("OpenDoor"), "camel");
        assert_eq!(kind("path/to/file.txt"), "technical");
        assert_eq!(kind("Hello [NOTE]"), "text");
    }

    #[test]
    fn py_g_format() {
        assert_eq!(py_g(12.5), "12.5");
        assert_eq!(py_g(100000.0), "100000");
        assert_eq!(py_g(1234567.0), "1.23457e+06");
        assert_eq!(py_g(0.00001), "1e-05");
        assert_eq!(py_g(0.0001), "0.0001");
    }
}
