//! Shared core types mirroring gt/units.py. Error text is the Python
//! exception message exactly (ADR-004); GtError carries that string.

use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone)]
pub struct GtError(pub String);

impl GtError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}
impl fmt::Display for GtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for GtError {}
impl From<String> for GtError {
    fn from(s: String) -> Self {
        Self(s)
    }
}
impl From<&str> for GtError {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

pub type GtResult<T> = Result<T, GtError>;

#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    pub uid: String,
    pub source: String,
    pub target: String,
    pub kind: String,
    pub status: String,
    pub tokens: Vec<String>,
}

impl Unit {
    pub fn new(uid: impl Into<String>, source: impl Into<String>) -> Self {
        Self {
            uid: uid.into(),
            source: source.into(),
            target: String::new(),
            kind: "loca".into(),
            status: "new".into(),
            tokens: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Violation {
    pub uid: String,
    pub code: String,
    pub detail: String,
    pub severity: String, // "error" | "warning"
}

impl Violation {
    pub fn new(uid: &str, code: &str, detail: impl Into<String>) -> Self {
        Self {
            uid: uid.into(),
            code: code.into(),
            detail: detail.into(),
            severity: "error".into(),
        }
    }
    pub fn warning(uid: &str, code: &str, detail: impl Into<String>) -> Self {
        Self {
            severity: "warning".into(),
            ..Self::new(uid, code, detail)
        }
    }
}

/// Python dict[str,str] preserving insertion order where output depends on it.
pub type StrMap = indexmap::IndexMap<String, String>;
pub type SortedStrMap = BTreeMap<String, String>;
