//! Port of gt/status.py: status satu entry PO.

use super::polib::POEntry;
use super::pycompat::py_strip;

/// Literal["new", "translated", "fuzzy", "no-translate", "empty-source"]
pub type UnitStatus = &'static str;

pub fn classify(entry: &POEntry) -> UnitStatus {
    if py_strip(&entry.msgid).is_empty() {
        return "empty-source";
    }
    if entry.flags.iter().any(|f| f == "no-translate") {
        return "no-translate";
    }
    if py_strip(&entry.msgstr).is_empty() {
        return "new";
    }
    if entry.flags.iter().any(|f| f == "fuzzy") {
        return "fuzzy";
    }
    "translated"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cases() {
        let mut e = POEntry::default();
        assert_eq!(classify(&e), "empty-source");
        e.msgid = "hi".into();
        assert_eq!(classify(&e), "new");
        e.msgstr = "halo".into();
        assert_eq!(classify(&e), "translated");
        e.flags.push("fuzzy".into());
        assert_eq!(classify(&e), "fuzzy");
        e.flags.push("no-translate".into());
        assert_eq!(classify(&e), "no-translate");
    }
}
