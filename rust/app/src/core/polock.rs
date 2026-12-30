//! Port of gt/polock.py: lock file antar-proses untuk PO: <po>.lock.
//! Python context manager becomes an RAII guard: drop unlocks+closes.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::po::py_path_str;
use super::pycompat::io_err;
use super::types::{GtError, GtResult};

/// Sidik ringan PO: (inode, mtime_ns, size).
pub fn po_fingerprint(path: &Path) -> GtResult<(u64, i128, u64)> {
    let meta = std::fs::metadata(path).map_err(|e| io_err(e, path))?;
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    };
    #[cfg(not(unix))]
    let ino = 0u64;
    let mtime_ns: i128 = match meta.modified() {
        Ok(t) => match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i128,
            Err(e) => -(e.duration().as_nanos() as i128),
        },
        Err(_) => 0,
    };
    Ok((ino, mtime_ns, meta.len()))
}

pub struct PoLock {
    file: File,
    pub lock_path: PathBuf,
}

impl std::fmt::Debug for PoLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PoLock")
            .field("lock_path", &self.lock_path)
            .finish_non_exhaustive()
    }
}

impl Drop for PoLock {
    fn drop(&mut self) {
        // flock LOCK_UN / LockFileEx unlock; closing also releases.
        let _ = self.file.unlock();
    }
}

/// Kunci eksklusif <po>.lock; ValueError kalau timeout.
/// Python default timeout=10 (detik).
pub fn po_lock(path: &Path, timeout: f64) -> GtResult<PoLock> {
    let lock_path = PathBuf::from(format!("{}.lock", path.display()));
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o644);
    }
    let file = opts.open(&lock_path).map_err(|e| io_err(e, &lock_path))?;
    let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(0.0));
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(PoLock { file, lock_path }),
            Err(std::fs::TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(GtError::new(format!(
                        "PO sedang dikunci proses lain: {}",
                        py_path_str(path)
                    )));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                // Python _try_lock swallows OSError and retries until
                // timeout; mirror that.
                if Instant::now() >= deadline {
                    let _ = e;
                    return Err(GtError::new(format!(
                        "PO sedang dikunci proses lain: {}",
                        py_path_str(path)
                    )));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_excludes_and_releases() {
        let dir = std::env::temp_dir().join(format!("gt-polock-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let po = dir.join("project.po");
        std::fs::write(&po, "x").unwrap();
        let guard = po_lock(&po, 1.0).unwrap();
        let err = po_lock(&po, 0.0).unwrap_err();
        assert_eq!(
            err.0,
            // py_path_str renders Windows paths with '/'.
            format!(
                "PO sedang dikunci proses lain: {}",
                po.display().to_string().replace('\\', "/")
            )
        );
        drop(guard);
        let guard2 = po_lock(&po, 0.0).unwrap();
        drop(guard2);
        let (ino, mtime_ns, size) = po_fingerprint(&po).unwrap();
        // po_fingerprint has no inode off Unix (always 0 there).
        assert!((cfg!(not(unix)) || ino > 0) && mtime_ns > 0 && size == 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
