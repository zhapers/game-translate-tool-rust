//! Port of gt/ledger.py: ledger TSV append-only.

use std::io::Write;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use super::po::{
    check_path_aliases, py_parent, py_path_str, py_repr_str, require_import_ready, sidecar_path,
    with_suffix,
};
use super::polib::decode_bytes;
use super::pycompat::{io_err, resolve, sha256_hex};
use super::types::{GtError, GtResult};

pub const HEADER: &str = "# gt-ledger v1";

pub fn default_ledger_path(po_path: &Path) -> PathBuf {
    with_suffix(po_path, ".ledger.tsv")
}

fn hardlink_count(path: &Path) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).map(|m| m.nlink()).unwrap_or(1)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        1
    }
}

pub fn validate_ledger_path(path: &Path, po_path: Option<&Path>) -> GtResult<()> {
    let resolved = resolve(path);
    if let Some(po_path) = po_path {
        require_import_ready(po_path)?;
        check_path_aliases(&[
            ("ledger".to_string(), resolved.clone()),
            ("PO".to_string(), po_path.to_path_buf()),
            ("sidecar".to_string(), sidecar_path(po_path)),
            (
                "journal".to_string(),
                PathBuf::from(format!("{}.apply.journal", po_path.display())),
            ),
            (
                "batchlog".to_string(),
                PathBuf::from(format!("{}.batches.tsv", po_path.display())),
            ),
            (
                "lock".to_string(),
                PathBuf::from(format!("{}.lock", po_path.display())),
            ),
        ])?;
    }
    if resolved.exists() && hardlink_count(&resolved) > 1 {
        return Err(GtError::new(format!(
            "ledger memiliki lebih dari satu hardlink; penulisan ditolak: {}",
            py_path_str(path)
        )));
    }
    Ok(())
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

#[derive(Debug, Clone)]
pub struct Ledger {
    pub path: PathBuf,
    pub po_path: Option<PathBuf>,
}

impl Ledger {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            po_path: None,
        }
    }

    pub fn with_po_path(path: &Path, po_path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            po_path: Some(po_path.to_path_buf()),
        }
    }

    pub fn load(&self) -> GtResult<IndexMap<String, String>> {
        Ok(self
            .load_records()?
            .into_iter()
            .filter(|(_, (target, _, _))| !target.is_empty())
            .map(|(uid, (target, _, _))| (uid, target))
            .collect())
    }

    pub fn load_contextual(
        &self,
        sources: &IndexMap<String, String>,
        locale: &str,
    ) -> GtResult<IndexMap<String, String>> {
        let mut out = IndexMap::new();
        for (uid, (target, source_hash, language)) in self.load_records()? {
            if !target.is_empty()
                && language == locale
                && sources
                    .get(&uid)
                    .is_some_and(|src| sha256_hex(src.as_bytes()) == source_hash)
            {
                out.insert(uid, target);
            }
        }
        Ok(out)
    }

    fn load_records(&self) -> GtResult<IndexMap<String, (String, String, String)>> {
        if !self.path.exists() {
            return Ok(IndexMap::new());
        }
        let bytes = std::fs::read(&self.path).map_err(|e| io_err(e, &self.path))?;
        let text = decode_bytes(&bytes, "utf-8")?;
        let mut entries: IndexMap<String, (String, String, String)> = IndexMap::new();
        // newline="\n": lines split on \n only, endings kept
        let mut start = 0usize;
        let mut lineno = 0usize;
        let raw_lines: Vec<&str> = {
            let mut v = Vec::new();
            for (i, b) in text.bytes().enumerate() {
                if b == b'\n' {
                    v.push(&text[start..=i]);
                    start = i + 1;
                }
            }
            if start < text.len() {
                v.push(&text[start..]);
            }
            v
        };
        for raw in raw_lines {
            lineno += 1;
            let line = if let Some(stripped) = raw.strip_suffix("\r\n") {
                stripped
            } else if let Some(stripped) = raw.strip_suffix('\n') {
                stripped
            } else {
                return Err(self.error(lineno, "baris terakhir tidak lengkap (tanpa newline)"));
            };
            if lineno == 1 {
                if line != HEADER {
                    return Err(self.error(1, &format!("header '{HEADER}' tidak ditemukan")));
                }
                continue;
            }
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() == 5 {
                let (uid_raw, target_raw, source_hash, locale_raw, action) =
                    (fields[0], fields[1], fields[2], fields[3], fields[4]);
                if source_hash.len() != 64
                    || !source_hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    || !matches!(action, "set" | "clear")
                    || locale_raw.is_empty()
                {
                    return Err(self.error(lineno, "konteks ledger tidak valid"));
                }
                if action == "clear" && !target_raw.is_empty() {
                    return Err(self.error(lineno, "clear harus punya target kosong"));
                }
                let parse_target = if action == "set" { target_raw } else { "-" };
                let (uid, target) =
                    self.parse_line(&format!("{uid_raw}\t{parse_target}"), lineno)?;
                entries.insert(
                    uid,
                    (
                        if action == "set" {
                            target
                        } else {
                            String::new()
                        },
                        source_hash.to_string(),
                        self.unescape(locale_raw, lineno)?,
                    ),
                );
            } else {
                let (uid, target) = self.parse_line(line, lineno)?;
                entries.insert(uid, (target, String::new(), String::new()));
            }
        }
        Ok(entries)
    }

    pub fn append_many(&self, pairs: &[(String, String)]) -> GtResult<usize> {
        let mut lines = Vec::with_capacity(pairs.len());
        for (uid, target) in pairs {
            lines.push(self.format_line(uid, target)?);
        }
        if lines.is_empty() {
            return Ok(0);
        }
        self.write_lines(&lines)?;
        Ok(lines.len())
    }

    pub fn append_contextual(
        &self,
        pairs: &[(String, String)],
        sources: &IndexMap<String, String>,
        locale: &str,
    ) -> GtResult<usize> {
        if locale.is_empty() {
            return Err(GtError::new("locale ledger tidak boleh kosong"));
        }
        let mut lines = Vec::with_capacity(pairs.len());
        for (uid, target) in pairs {
            self.format_line(uid, if target.is_empty() { "-" } else { target })?;
            let source = sources.get(uid).ok_or_else(|| {
                // Python KeyError str is repr(key)
                GtError::new(py_repr_str(uid))
            })?;
            let digest = sha256_hex(source.as_bytes());
            let action = if target.is_empty() { "clear" } else { "set" };
            lines.push(format!(
                "{}\t{}\t{digest}\t{}\t{action}\n",
                escape(uid),
                escape(target),
                escape(locale)
            ));
        }
        if !lines.is_empty() {
            self.write_lines(&lines)?;
        }
        Ok(lines.len())
    }

    pub fn count(&self) -> GtResult<usize> {
        Ok(self.load()?.len())
    }

    fn format_line(&self, uid: &str, target: &str) -> GtResult<String> {
        if uid.is_empty() {
            return Err(GtError::new("uid tidak boleh kosong"));
        }
        if uid.contains(['\t', '\n', '\r']) {
            return Err(GtError::new(format!(
                "uid mengandung tab/newline/CR: {}",
                py_repr_str(uid)
            )));
        }
        if uid.starts_with('#') {
            return Err(GtError::new(format!(
                "uid terbaca sebagai komentar ledger: {}",
                py_repr_str(uid)
            )));
        }
        if target.is_empty() {
            return Err(GtError::new(format!(
                "target tidak boleh kosong (uid: {uid})"
            )));
        }
        Ok(format!("{}\t{}\n", escape(uid), escape(target)))
    }

    fn parse_line(&self, line: &str, lineno: usize) -> GtResult<(String, String)> {
        if line.contains('\r') {
            return Err(self.error(lineno, "karakter CR mentah, harus di-escape"));
        }
        let (uid_raw, target_raw) = match line.split_once('\t') {
            Some(pair) => pair,
            None => return Err(self.error(lineno, "baris tidak punya tab pemisah")),
        };
        if target_raw.contains('\t') {
            return Err(self.error(lineno, "target mengandung tab mentah, harus di-escape"));
        }
        let uid = self.unescape(uid_raw, lineno)?;
        let target = self.unescape(target_raw, lineno)?;
        if uid.is_empty() {
            return Err(self.error(lineno, "uid kosong"));
        }
        if uid.contains(['\t', '\n', '\r']) {
            return Err(self.error(lineno, "uid mengandung tab/newline/CR"));
        }
        if target.is_empty() {
            return Err(self.error(lineno, "target kosong"));
        }
        Ok((uid, target))
    }

    fn unescape(&self, raw: &str, lineno: usize) -> GtResult<String> {
        let mut out = String::with_capacity(raw.len());
        let mut chars = raw.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            let code = match chars.next() {
                Some(code) => code,
                None => return Err(self.error(lineno, "escape terpotong di akhir baris")),
            };
            match code {
                '\\' => out.push('\\'),
                't' => out.push('\t'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                _ => return Err(self.error(lineno, &format!("escape tidak dikenal: \\{code}"))),
            }
        }
        Ok(out)
    }

    fn write_lines(&self, lines: &[String]) -> GtResult<()> {
        validate_ledger_path(&self.path, self.po_path.as_deref())?;
        let parent = py_parent(&self.path);
        std::fs::create_dir_all(&parent).map_err(|e| io_err(e, &parent))?;
        let needs_header = !self.path.exists()
            || std::fs::metadata(&self.path)
                .map(|m| m.len() == 0)
                .unwrap_or(true);
        if !needs_header {
            self.check_header()?;
            let bytes = std::fs::read(&self.path).map_err(|e| io_err(e, &self.path))?;
            if bytes.last() != Some(&b'\n') {
                return Err(GtError::new(format!(
                    "{}: byte terakhir bukan newline; ledger tidak lengkap",
                    py_path_str(&self.path)
                )));
            }
        }
        let mut payload = lines.concat();
        if needs_header {
            payload = format!("{HEADER}\n{payload}");
        }
        let mut handle = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&self.path)
            .map_err(|e| io_err(e, &self.path))?;
        if hardlink_count(&self.path) > 1 {
            return Err(GtError::new(format!(
                "ledger memiliki lebih dari satu hardlink; penulisan ditolak: {}",
                py_path_str(&self.path)
            )));
        }
        handle
            .write_all(payload.as_bytes())
            .map_err(|e| io_err(e, &self.path))?;
        handle.flush().map_err(|e| io_err(e, &self.path))?;
        handle.sync_all().map_err(|e| io_err(e, &self.path))?;
        Ok(())
    }

    fn check_header(&self) -> GtResult<()> {
        let bytes = std::fs::read(&self.path).map_err(|e| io_err(e, &self.path))?;
        let text = decode_bytes(&bytes, "utf-8")?;
        let first = text.split('\n').next().unwrap_or("");
        let first = first.strip_suffix('\r').unwrap_or(first);
        if first != HEADER {
            return Err(self.error(1, &format!("header '{HEADER}' tidak ditemukan")));
        }
        Ok(())
    }

    fn error(&self, lineno: usize, message: &str) -> GtError {
        GtError::new(format!("{}:{lineno}: {message}", py_path_str(&self.path)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gt-ledger-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn roundtrip_and_contextual() {
        let dir = tmpdir("rt");
        let path = dir.join("project.ledger.tsv");
        let ledger = Ledger::new(&path);
        assert_eq!(ledger.load().unwrap().len(), 0);
        ledger
            .append_many(&[
                ("u1".into(), "halo\t dunia\n".into()),
                ("u2".into(), "x".into()),
            ])
            .unwrap();
        let loaded = ledger.load().unwrap();
        assert_eq!(loaded["u1"], "halo\t dunia\n");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# gt-ledger v1\nu1\thalo\\t dunia\\n\nu2\tx\n"
        );
        let mut sources = IndexMap::new();
        sources.insert("u1".to_string(), "hello".to_string());
        ledger
            .append_contextual(&[("u1".into(), String::new())], &sources, "id")
            .unwrap();
        assert!(!ledger.load().unwrap().contains_key("u1"));
        assert_eq!(ledger.load_contextual(&sources, "id").unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn errors() {
        let dir = tmpdir("err");
        let path = dir.join("l.tsv");
        std::fs::write(&path, "nope\n").unwrap();
        let ledger = Ledger::new(&path);
        assert_eq!(
            ledger.load().unwrap_err().0,
            format!(
                "{}:1: header '# gt-ledger v1' tidak ditemukan",
                // py_path_str renders Windows paths with '/'.
                path.display().to_string().replace('\\', "/")
            )
        );
        std::fs::write(&path, "# gt-ledger v1\nu1\ttarget").unwrap();
        assert!(
            ledger
                .load()
                .unwrap_err()
                .0
                .contains("baris terakhir tidak lengkap")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
