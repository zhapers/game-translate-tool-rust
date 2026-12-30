//! Port of gt/lang.py: filter marker bahasa pada jalur file dan
//! container tanpa I/O.

pub const NAMES_EN: &[&str] = &["english"];
pub const NAMES_OTHER: &[&str] = &[
    "czech",
    "french",
    "german",
    "italian",
    "japanese",
    "korean",
    "polish",
    "portuguese",
    "russian",
    "spanish",
    "turkish",
    "ukrainian",
    "chinese",
    "chineses",
    "brazilian",
    "dutch",
    "danish",
    "finnish",
    "norwegian",
    "swedish",
    "hungarian",
    "romanian",
    "greek",
    "arabic",
    "hebrew",
    "thai",
    "vietnamese",
    "indonesian",
    "hindi",
    "ukraine",
    "simplified",
    "traditional",
    "latam",
    "castilian",
];
pub const CODES_EN: &[&str] = &["en", "eng", "enus", "engb", "enu"];
pub const CODES_OTHER: &[&str] = &[
    "cs", "cz", "cze", "ces", "de", "deu", "ger", "fr", "fra", "fre", "it", "ita", "ja", "jp",
    "jpn", "ko", "kor", "pl", "pol", "pt", "ptbr", "por", "ru", "rus", "es", "esmx", "esp", "spa",
    "tr", "tur", "uk", "ukr", "ua", "zh", "chs", "cht", "zhcn", "zhtw", "nl", "nld", "da", "dan",
    "fi", "fin", "no", "nor", "sv", "swe", "hu", "hun", "ro", "ron", "el", "ell", "ar", "ara",
    "he", "heb", "th", "tha", "vi", "vie", "id", "ind", "hi", "hin", "ca", "sk", "cn", "tw", "br",
    "mx", "latam", "kr", "jpjp",
];

/// Python str.casefold(). Rust to_lowercase covers most; the special
/// cases below are exactly where CPython casefold != lower (Unicode
/// CaseFolding full mappings + Cherokee/Greek ranges).
pub fn casefold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        casefold_char(c, &mut out);
    }
    out
}

fn casefold_char(c: char, out: &mut String) {
    let cp = c as u32;
    match cp {
        0x00b5 => out.push('\u{3bc}'),
        0x00df | 0x1e9e => out.push_str("ss"),
        0x0149 => out.push_str("\u{2bc}n"),
        0x017f => out.push('s'),
        0x01f0 => out.push_str("j\u{30c}"),
        0x0345 | 0x1fbe => out.push('\u{3b9}'),
        0x0390 => out.push_str("\u{3b9}\u{308}\u{301}"),
        0x03b0 => out.push_str("\u{3c5}\u{308}\u{301}"),
        0x03c2 => out.push('\u{3c3}'),
        0x03d0 => out.push('\u{3b2}'),
        0x03d1 => out.push('\u{3b8}'),
        0x03d5 => out.push('\u{3c6}'),
        0x03d6 => out.push('\u{3c0}'),
        0x03f0 => out.push('\u{3ba}'),
        0x03f1 => out.push('\u{3c1}'),
        0x03f5 => out.push('\u{3b5}'),
        0x0587 => out.push_str("\u{565}\u{582}"),
        // Cherokee: casefold is identity for the uppercase block,
        // lowercase block folds up to it.
        0x13a0..=0x13f5 => out.push(c),
        0x13f8..=0x13fd => out.push(char::from_u32(cp - 0x08).unwrap()),
        0xab70..=0xabbf => out.push(char::from_u32(cp - 0xab70 + 0x13a0).unwrap()),
        0x1c80 => out.push('\u{432}'),
        0x1c81 => out.push('\u{434}'),
        0x1c82 => out.push('\u{43e}'),
        0x1c83 => out.push('\u{441}'),
        0x1c84 | 0x1c85 => out.push('\u{442}'),
        0x1c86 => out.push('\u{44a}'),
        0x1c87 => out.push('\u{463}'),
        0x1c88 => out.push('\u{a64b}'),
        0x1e96 => out.push_str("h\u{331}"),
        0x1e97 => out.push_str("t\u{308}"),
        0x1e98 => out.push_str("w\u{30a}"),
        0x1e99 => out.push_str("y\u{30a}"),
        0x1e9a => out.push_str("a\u{2be}"),
        0x1e9b => out.push('\u{1e61}'),
        0x1f50 => out.push_str("\u{3c5}\u{313}"),
        0x1f52 => out.push_str("\u{3c5}\u{313}\u{300}"),
        0x1f54 => out.push_str("\u{3c5}\u{313}\u{301}"),
        0x1f56 => out.push_str("\u{3c5}\u{313}\u{342}"),
        0x1f80..=0x1f87 => {
            out.push(char::from_u32(0x1f00 + (cp - 0x1f80)).unwrap());
            out.push('\u{3b9}');
        }
        0x1f88..=0x1f8f => {
            out.push(char::from_u32(0x1f00 + (cp - 0x1f88)).unwrap());
            out.push('\u{3b9}');
        }
        0x1f90..=0x1f97 => {
            out.push(char::from_u32(0x1f20 + (cp - 0x1f90)).unwrap());
            out.push('\u{3b9}');
        }
        0x1f98..=0x1f9f => {
            out.push(char::from_u32(0x1f20 + (cp - 0x1f98)).unwrap());
            out.push('\u{3b9}');
        }
        0x1fa0..=0x1fa7 => {
            out.push(char::from_u32(0x1f60 + (cp - 0x1fa0)).unwrap());
            out.push('\u{3b9}');
        }
        0x1fa8..=0x1faf => {
            out.push(char::from_u32(0x1f60 + (cp - 0x1fa8)).unwrap());
            out.push('\u{3b9}');
        }
        0x1fb2 => out.push_str("\u{1f70}\u{3b9}"),
        0x1fb3 | 0x1fbc => out.push_str("\u{3b1}\u{3b9}"),
        0x1fb4 => out.push_str("\u{3ac}\u{3b9}"),
        0x1fb6 => out.push_str("\u{3b1}\u{342}"),
        0x1fb7 => out.push_str("\u{3b1}\u{342}\u{3b9}"),
        0x1fc2 => out.push_str("\u{1f74}\u{3b9}"),
        0x1fc3 | 0x1fcc => out.push_str("\u{3b7}\u{3b9}"),
        0x1fc4 => out.push_str("\u{3ae}\u{3b9}"),
        0x1fc6 => out.push_str("\u{3b7}\u{342}"),
        0x1fc7 => out.push_str("\u{3b7}\u{342}\u{3b9}"),
        0x1fd2 => out.push_str("\u{3b9}\u{308}\u{300}"),
        0x1fd3 => out.push_str("\u{3b9}\u{308}\u{301}"),
        0x1fd6 => out.push_str("\u{3b9}\u{342}"),
        0x1fd7 => out.push_str("\u{3b9}\u{308}\u{342}"),
        0x1fe2 => out.push_str("\u{3c5}\u{308}\u{300}"),
        0x1fe3 => out.push_str("\u{3c5}\u{308}\u{301}"),
        0x1fe4 => out.push_str("\u{3c1}\u{313}"),
        0x1fe6 => out.push_str("\u{3c5}\u{342}"),
        0x1fe7 => out.push_str("\u{3c5}\u{308}\u{342}"),
        0x1ff2 => out.push_str("\u{1f7c}\u{3b9}"),
        0x1ff3 | 0x1ffc => out.push_str("\u{3c9}\u{3b9}"),
        0x1ff4 => out.push_str("\u{3ce}\u{3b9}"),
        0x1ff6 => out.push_str("\u{3c9}\u{342}"),
        0x1ff7 => out.push_str("\u{3c9}\u{342}\u{3b9}"),
        0xfb00 => out.push_str("ff"),
        0xfb01 => out.push_str("fi"),
        0xfb02 => out.push_str("fl"),
        0xfb03 => out.push_str("ffi"),
        0xfb04 => out.push_str("ffl"),
        0xfb05 | 0xfb06 => out.push_str("st"),
        0xfb13 => out.push_str("\u{574}\u{576}"),
        0xfb14 => out.push_str("\u{574}\u{565}"),
        0xfb15 => out.push_str("\u{574}\u{56b}"),
        0xfb16 => out.push_str("\u{57e}\u{576}"),
        0xfb17 => out.push_str("\u{574}\u{56d}"),
        _ => out.extend(c.to_lowercase()),
    }
}

fn norm(token: &str) -> String {
    casefold(token)
}

/// ^([a-z]{2,5})(?:[-_]([a-z]{2,4}))?$ on the casefolded whole stem.
fn locale_match(whole: &str) -> Option<(String, Option<String>)> {
    let is_az = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase());
    // Greedy first group 2..5, then optional [-_][a-z]{2,4}, anchored.
    for first_len in (2..=5usize).rev() {
        if whole.len() < first_len || !whole.is_char_boundary(first_len) {
            continue;
        }
        let (first, rest) = whole.split_at(first_len);
        if !is_az(first) {
            continue;
        }
        if rest.is_empty() {
            return Some((first.to_string(), None));
        }
        if (rest.starts_with('-') || rest.starts_with('_'))
            && (2..=4).contains(&rest.len().saturating_sub(1))
            && is_az(&rest[1..])
        {
            return Some((first.to_string(), Some(rest[1..].to_string())));
        }
    }
    None
}

/// (ada_english, marker_bahasa_lain) dari nama file dan folder.
pub fn markers(rel_path: &str) -> (bool, Vec<String>) {
    let mut english = false;
    let mut other: Vec<String> = Vec::new();
    let parts: Vec<&str> = rel_path
        .split(['\\', '/'])
        .filter(|p| !p.is_empty())
        .collect();
    for (index, part) in parts.iter().enumerate() {
        let last = index == parts.len() - 1;
        let stem = if last && part.contains('.') {
            part.rsplit_once('.').unwrap().0
        } else {
            part
        };
        let whole = norm(stem);

        // 1. Komponen path utuh berupa kode locale
        if let Some((g1, g2)) = locale_match(&whole) {
            let flat = format!("{}{}", g1, g2.as_deref().unwrap_or(""));
            if CODES_EN.contains(&flat.as_str())
                || CODES_EN.contains(&g1.as_str())
                || g2.as_deref().is_some_and(|g| CODES_EN.contains(&g))
            {
                english = true;
                continue;
            }
            if CODES_OTHER.contains(&flat.as_str()) || CODES_OTHER.contains(&g1.as_str()) {
                other.push(whole.clone());
                continue;
            }
        }

        // _SPLIT = [-_.]+ ; spasi tidak dipecah
        let tokens: Vec<String> = stem
            .split(['-', '_', '.'])
            .filter(|t| !t.is_empty())
            .map(norm)
            .collect();
        for (position, token) in tokens.iter().enumerate() {
            // 2. Nama bahasa penuh
            if NAMES_EN.contains(&token.as_str()) {
                english = true;
                continue;
            }
            if NAMES_OTHER.contains(&token.as_str()) {
                other.push(token.clone());
                continue;
            }
            // 3. Kode pendek: tidak dipercaya di posisi pertama
            if position == 0 {
                continue;
            }
            if CODES_EN.contains(&token.as_str()) {
                english = true;
            } else if CODES_OTHER.contains(&token.as_str()) {
                other.push(token.clone());
            }
        }
    }
    (english, other)
}

/// keep | drop; English menang atas marker bahasa lain di path yang sama.
pub fn verdict(rel_path: &str, container: Option<&str>) -> &'static str {
    let joined = match container {
        Some(c) if !c.is_empty() => format!("{c}/{rel_path}"),
        _ => rel_path.to_string(),
    };
    let (english, other) = markers(&joined);
    if english {
        "keep"
    } else if !other.is_empty() {
        "drop"
    } else {
        "keep"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_cases() {
        assert_eq!(markers("locales/cs.pak"), (false, vec!["cs".to_string()]));
        assert_eq!(markers("locales/en.pak"), (true, vec![]));
        assert_eq!(markers("id_en.pak"), (true, vec![]));
        assert_eq!(markers("cs_italy.vpk"), (false, vec![]));
        assert_eq!(markers("data/text_english.txt"), (true, vec![]));
        assert_eq!(
            markers("data/text_french.txt"),
            (false, vec!["french".to_string()])
        );
        assert_eq!(markers("esmx.w3strings"), (false, vec!["esmx".to_string()]));
        assert_eq!(verdict("a/b.txt", None), "keep");
        assert_eq!(verdict("b.txt", Some("french")), "drop");
        assert_eq!(verdict("english/b.txt", Some("french")), "keep");
    }

    #[test]
    fn casefold_cases() {
        assert_eq!(casefold("Straße İ ﬀ ΣΣ ǅ"), "strasse i\u{307} ff σσ ǆ");
        assert_eq!(casefold("ABC"), "abc");
    }
}
