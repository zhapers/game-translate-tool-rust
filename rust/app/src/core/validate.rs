//! Port of gt/validate.py: validator per unit.

use super::pycompat::py_strip;
use super::text::{extra_tokens, find_banned, missing_tokens, reordered_tokens};
use super::types::Violation;

pub fn validate_unit(
    uid: &str,
    source: &str,
    target: &str,
    locale: &str,
    strict_identical: bool,
) -> Vec<Violation> {
    // Periksa satu unit; source kosong + target kosong dianggap valid.
    if py_strip(target).is_empty() {
        if source.is_empty() {
            return Vec::new();
        }
        return vec![Violation::new(uid, "empty_target", "target kosong")];
    }

    let mut violations: Vec<Violation> = Vec::new();

    if !source.is_empty() && target == source {
        let detail = "target sama dengan sumber";
        violations.push(if strict_identical {
            Violation::new(uid, "identical_target", detail)
        } else {
            Violation::warning(uid, "identical_target", detail)
        });
    }

    let missing = missing_tokens(source, target);
    if !missing.is_empty() {
        violations.push(Violation::new(
            uid,
            "missing_token",
            format!("token hilang: {}", missing.join(", ")),
        ));
    }

    let extra = extra_tokens(source, target);
    if !extra.is_empty() {
        violations.push(Violation::new(
            uid,
            "extra_token",
            format!("token tambahan: {}", extra.join(", ")),
        ));
    }

    let reordered = reordered_tokens(source, target);
    if !reordered.is_empty() {
        violations.push(Violation::new(
            uid,
            "reordered_token",
            format!("urutan tipe printf harus tetap: {}", reordered.join(", ")),
        ));
    }

    let banned = find_banned(target, locale);
    if !banned.is_empty() {
        violations.push(Violation::new(
            uid,
            "banned_char",
            format!(
                "karakter terlarang: {}",
                banned
                    .iter()
                    .map(|c| format!("U+{:04X}", c.chars().next().unwrap() as u32))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        ));
    }

    violations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cases() {
        assert!(validate_unit("u", "", "", "id", false).is_empty());
        assert!(validate_unit("u", "", "  ", "id", false).is_empty());
        let v = validate_unit("u", "hi", "", "id", false);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].code, "empty_target");
        assert_eq!(v[0].detail, "target kosong");
        let v = validate_unit("u", "hi {0}", "hi {0}", "id", false);
        assert_eq!(v[0].code, "identical_target");
        assert_eq!(v[0].severity, "warning");
        let v = validate_unit("u", "hi {0}", "hi {0}", "id", true);
        assert_eq!(v[0].severity, "error");
        let v = validate_unit("u", "hi {0}", "halo", "id", false);
        assert_eq!(v[0].detail, "token hilang: {0} x1");
    }
}
