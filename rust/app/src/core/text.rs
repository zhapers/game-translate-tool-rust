//! Port of gt/text.py: token yang harus utuh, karakter terlarang.
//! Regex patterns mirror the Python ones exactly; `regex` crate
//! leftmost-first alternation matches Python `re` for these patterns.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::Regex;

pub const PRINTF_RE_PATTERN: &str =
    r"%%|%(?:\([A-Za-z_]\w*\)|[0-9]+\$)?[-+#0]*[0-9]*(?:\.[0-9]+)?[sdiufFxXeEgGcp]";

/// gt/text.py TOKEN_RE pattern text (for callers that need the pattern).
pub const TOKEN_RE_PATTERN: &str = concat!(
    r"\{[^{}]*\}|<[^<>]+>|\[[^\[\]]+\]|",
    r"%%|%(?:\([A-Za-z_]\w*\)|[0-9]+\$)?[-+#0]*[0-9]*(?:\.[0-9]+)?[sdiufFxXeEgGcp]",
    r"|\$\{[^}]+\}"
);

fn printf_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PRINTF_RE_PATTERN).unwrap())
}

fn token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(TOKEN_RE_PATTERN).unwrap())
}

fn substitution_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(&format!(r"\$?\{{[^{{}}]*\}}|{PRINTF_RE_PATTERN}")).unwrap())
}

/// TOKEN_RE.findall(text)
pub fn token_findall(text: &str) -> Vec<String> {
    token_re()
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect()
}

/// PRINTF_RE.findall(text)
pub fn printf_findall(text: &str) -> Vec<String> {
    printf_re()
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect()
}

fn counter(items: Vec<String>) -> IndexMap<String, usize> {
    let mut out: IndexMap<String, usize> = IndexMap::new();
    for item in items {
        *out.entry(item).or_insert(0) += 1;
    }
    out
}

/// Counter(a) - Counter(b): only positive counts, Python sorted() order
/// (codepoint order == UTF-8 byte order).
fn counter_diff_sorted(a: &IndexMap<String, usize>, b: &IndexMap<String, usize>) -> Vec<String> {
    let mut diff: Vec<(&String, usize)> = a
        .iter()
        .filter_map(|(k, &n)| {
            let m = b.get(k).copied().unwrap_or(0);
            if n > m { Some((k, n - m)) } else { None }
        })
        .collect();
    diff.sort_by(|x, y| x.0.cmp(y.0));
    diff.into_iter()
        .map(|(token, count)| format!("{token} x{count}"))
        .collect()
}

pub fn extra_tokens(source: &str, target: &str) -> Vec<String> {
    let target_counts = counter(
        substitution_re()
            .find_iter(target)
            .map(|m| m.as_str().to_string())
            .collect(),
    );
    let source_counts = counter(
        substitution_re()
            .find_iter(source)
            .map(|m| m.as_str().to_string())
            .collect(),
    );
    counter_diff_sorted(&target_counts, &source_counts)
}

/// Script ranges from gt/text.py _SCRIPT_RANGES, in dict order.
const SCRIPT_RANGES: &[(&str, &[(u32, u32)])] = &[
    ("punctuation", &[(0x3000, 0x303f)]),
    ("kana", &[(0x3040, 0x30ff)]),
    (
        "ideographs",
        &[
            (0x3400, 0x4dbf),
            (0x4e00, 0x9fff),
            (0xf900, 0xfaff),
            (0x2e80, 0x2eff),
            (0x2f00, 0x2fdf),
        ],
    ),
    ("bopomofo", &[(0x3100, 0x312f), (0x31a0, 0x31bf)]),
    ("hangul", &[(0x1100, 0x11ff), (0xac00, 0xd7af)]),
    ("fullwidth", &[(0xff00, 0xffef)]),
];

fn allowed_scripts(language: &str) -> &'static [&'static str] {
    match language {
        "zh" => &["ideographs", "punctuation", "bopomofo", "fullwidth"],
        "ja" => &["kana", "ideographs", "punctuation", "fullwidth"],
        "ko" => &["hangul", "ideographs", "punctuation", "fullwidth"],
        _ => &[],
    }
}

fn is_banned(c: char, locale: &str) -> bool {
    let cp = c as u32;
    // Karakter rusak dan kontrol selalu ditolak: \ufffd \x00-\x08 \x0b-\x1f \x7f
    if cp == 0xfffd || cp <= 0x08 || (0x0b..=0x1f).contains(&cp) || cp == 0x7f {
        return true;
    }
    let language = locale
        .replace('_', "-")
        .split('-')
        .next()
        .unwrap_or("")
        .to_lowercase();
    let allowed = allowed_scripts(&language);
    SCRIPT_RANGES.iter().any(|(script, ranges)| {
        !allowed.contains(script) && ranges.iter().any(|(lo, hi)| cp >= *lo && cp <= *hi)
    })
}

pub fn find_banned(text: &str, locale: &str) -> Vec<String> {
    let mut found: BTreeSet<char> = BTreeSet::new();
    for c in text.chars() {
        if is_banned(c, locale) {
            found.insert(c);
        }
    }
    found.into_iter().map(|c| c.to_string()).collect()
}

pub fn token_counts(text: &str) -> IndexMap<String, usize> {
    counter(token_findall(text))
}

pub fn missing_tokens(source: &str, target: &str) -> Vec<String> {
    counter_diff_sorted(&token_counts(source), &token_counts(target))
}

pub fn reordered_tokens(source: &str, target: &str) -> Vec<String> {
    let types = |text: &str| -> Vec<String> {
        token_findall(text)
            .into_iter()
            .filter(|token| {
                token != "%%"
                    && printf_re().find(token).map(|m| m.as_str()) == Some(token.as_str())
                    && !has_positional_prefix(token)
            })
            .map(|token| format!("%{}", token.chars().last().unwrap()))
            .collect()
    };
    let before = types(source);
    let after = types(target);
    if before.len() >= 2 && counter(before.clone()) == counter(after.clone()) && before != after {
        return before;
    }
    Vec::new()
}

/// re.match(r"%(?:[0-9]+\$|\()", token)
fn has_positional_prefix(token: &str) -> bool {
    let rest = match token.strip_prefix('%') {
        Some(r) => r,
        None => return false,
    };
    if rest.starts_with('(') {
        return true;
    }
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    digits > 0 && rest[digits..].starts_with('$')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        assert_eq!(
            token_findall("Hi {0} <b>x</b> [1] %s ${var} %% %(name)d %2$s"),
            vec![
                "{0}", "<b>", "</b>", "[1]", "%s", "${var}", "%%", "%(name)d", "%2$s"
            ]
        );
        assert_eq!(missing_tokens("{0} {0} %s", "{0}"), vec!["%s x1", "{0} x1"]);
        assert_eq!(extra_tokens("{0}", "{0} {1} {1}"), vec!["{1} x2"]);
        // <...> and [...] are not substitution tokens for extra_tokens
        assert_eq!(extra_tokens("a", "<b> [1]"), Vec::<String>::new());
        assert_eq!(
            reordered_tokens("%s %d", "%d %s"),
            vec!["%s".to_string(), "%d".to_string()]
        );
        assert_eq!(reordered_tokens("%s %d", "%s %d"), Vec::<String>::new());
        assert_eq!(
            reordered_tokens("%1$s %2$d", "%2$d %1$s"),
            Vec::<String>::new()
        );
        assert_eq!(reordered_tokens("%% %s", "%s %%"), Vec::<String>::new());
    }

    #[test]
    fn banned() {
        assert_eq!(find_banned("abc", "id"), Vec::<String>::new());
        assert_eq!(
            find_banned("a\u{4e2d}b\u{3042}", "id"),
            vec!["\u{3042}", "\u{4e2d}"]
        );
        assert_eq!(find_banned("\u{4e2d}", "zh"), Vec::<String>::new());
        assert_eq!(find_banned("\u{3042}", "zh"), vec!["\u{3042}"]);
        assert_eq!(find_banned("\u{3042}", "ja-JP"), Vec::<String>::new());
        assert_eq!(
            find_banned("\u{fffd}\u{1}", "ja"),
            vec!["\u{1}", "\u{fffd}"]
        );
        // tab/newline are not banned; \x0b is
        assert_eq!(find_banned("\t\n", "id"), Vec::<String>::new());
        assert_eq!(find_banned("\u{b}", "id"), vec!["\u{b}"]);
    }
}
