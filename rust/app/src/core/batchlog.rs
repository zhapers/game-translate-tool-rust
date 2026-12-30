//! Port of gt/batchlog.py: append-only batch log untuk GUI write-back.

use std::io::Write;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use super::po::{py_parent, py_path_str};
use super::polib::decode_bytes;
use super::pycompat::io_err;
use super::types::{GtError, GtResult};

pub const HEADER: &str = "batch_id\tpayload_hash\tcreated_at\tpo_hash";

#[derive(Debug, Clone)]
pub struct BatchLog {
    pub path: PathBuf,
}

impl BatchLog {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
        }
    }

    pub fn load(&self) -> GtResult<IndexMap<String, String>> {
        if !self.path.exists() {
            return Ok(IndexMap::new());
        }
        let bytes = std::fs::read(&self.path).map_err(|e| io_err(e, &self.path))?;
        let text = decode_bytes(&bytes, "utf-8")?;
        let mut entries: IndexMap<String, String> = IndexMap::new();
        let mut start = 0usize;
        let mut raw_lines: Vec<&str> = Vec::new();
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                raw_lines.push(&text[start..=i]);
                start = i + 1;
            }
        }
        if start < text.len() {
            raw_lines.push(&text[start..]);
        }
        for (idx, raw) in raw_lines.into_iter().enumerate() {
            let lineno = idx + 1;
            let line = if let Some(s) = raw.strip_suffix("\r\n") {
                s
            } else if let Some(s) = raw.strip_suffix('\n') {
                s
            } else {
                return Err(GtError::new(format!(
                    "{}: baris {lineno} tidak lengkap (tanpa newline)",
                    py_path_str(&self.path)
                )));
            };
            if lineno == 1 {
                if line != HEADER {
                    return Err(GtError::new(format!(
                        "{}: header '{HEADER}' tidak ditemukan",
                        py_path_str(&self.path)
                    )));
                }
                continue;
            }
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() != 4 {
                return Err(GtError::new(format!(
                    "{}: baris {lineno} format tidak valid",
                    py_path_str(&self.path)
                )));
            }
            entries.insert(parts[0].to_string(), parts[1].to_string());
        }
        Ok(entries)
    }

    pub fn is_applied(&self, batch_id: &str) -> GtResult<bool> {
        Ok(self.load()?.contains_key(batch_id))
    }

    pub fn append(
        &self,
        batch_id: &str,
        payload_hash: &str,
        created_at: &str,
        po_hash: &str,
    ) -> GtResult<()> {
        if batch_id.is_empty() {
            return Err(GtError::new("batch_id tidak boleh kosong"));
        }
        let parent = py_parent(&self.path);
        std::fs::create_dir_all(&parent).map_err(|e| io_err(e, &parent))?;
        let needs_header = !self.path.exists()
            || std::fs::metadata(&self.path)
                .map(|m| m.len() == 0)
                .unwrap_or(true);
        if !needs_header {
            let bytes = std::fs::read(&self.path).map_err(|e| io_err(e, &self.path))?;
            if bytes.last() != Some(&b'\n') {
                return Err(GtError::new(format!(
                    "{}: byte terakhir bukan newline; batch log tidak lengkap",
                    py_path_str(&self.path)
                )));
            }
        }
        let mut handle = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&self.path)
            .map_err(|e| io_err(e, &self.path))?;
        if needs_header {
            handle
                .write_all(format!("{HEADER}\n").as_bytes())
                .map_err(|e| io_err(e, &self.path))?;
        }
        handle
            .write_all(format!("{batch_id}\t{payload_hash}\t{created_at}\t{po_hash}\n").as_bytes())
            .map_err(|e| io_err(e, &self.path))?;
        handle.flush().map_err(|e| io_err(e, &self.path))?;
        handle.sync_all().map_err(|e| io_err(e, &self.path))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join(format!("gt-batchlog-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.batches.tsv");
        let log = BatchLog::new(&path);
        assert!(!log.is_applied("b1").unwrap());
        log.append("b1", "hash1", "2026-12-30T00:00:00Z", "pohash")
            .unwrap();
        assert!(log.is_applied("b1").unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "batch_id\tpayload_hash\tcreated_at\tpo_hash\nb1\thash1\t2026-12-30T00:00:00Z\tpohash\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
