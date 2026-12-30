//! Port of gt/repak.py — pinned Windows repak process runner.
//!
//! Linux behavior is exact: `run_repak` always fails with
//! `RepakError("bundled repak requires Windows")` before any argument
//! validation, mirroring `_windows()` being the first call.
//!
//! Windows path is best-effort (untestable on this VM, repak.exe absent,
//! ADR-007): command whitelist, pinned-tool discovery, symlink/reparse
//! check, manifest schema + SHA-256 verification, argument/limit/path
//! validation, bounded stdout/stderr pipes, timeout kill, and exit-code /
//! stderr error semantics are ported. NOT ported (needs `windows-sys` dep
//! or hand FFI + Windows CI to verify): Job Object memory limits
//! (kill-on-close, process/job memory), CREATE_SUSPENDED launch with
//! assign-before-resume, exact inherited-handle list, descendant-tree
//! termination/accounting, and the pinned read-only handle that prevents
//! tool replacement while the child runs (we hash by reading the file,
//! then spawn by path — a TOCTOU gap vs the original).

use std::fmt;
use std::path::{Path, PathBuf};

use super::pycompat::{py_os_error, sha256_hex};
use super::types::GtError;

/// Python `RepakError(ValueError)` with `.stderr` / `.returncode`.
#[derive(Debug, Clone)]
pub struct RepakError {
    pub message: String,
    pub stderr: Vec<u8>,
    pub returncode: Option<i32>,
}

impl RepakError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            stderr: Vec::new(),
            returncode: None,
        }
    }
}
impl fmt::Display for RepakError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for RepakError {}
impl From<RepakError> for GtError {
    fn from(e: RepakError) -> Self {
        GtError::new(e.message)
    }
}

/// Python `subprocess.CompletedProcess` subset used by gt/unreal.py.
#[derive(Debug, Clone)]
pub struct CompletedProcess {
    pub args: Vec<String>,
    pub returncode: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub type RepakResult<T> = Result<T, RepakError>;

fn windows_only() -> RepakResult<()> {
    if cfg!(windows) {
        Ok(())
    } else {
        Err(RepakError::new("bundled repak requires Windows"))
    }
}

/// `_plain`: reject symlink/reparse component in path or any ancestor that
/// exists (lexists). Reparse check is Windows-only in the original too
/// (`st_file_attributes` absent elsewhere).
pub fn plain(path: &Path) -> RepakResult<()> {
    let mut item: Option<&Path> = Some(path);
    while let Some(p) = item {
        if let Ok(md) = std::fs::symlink_metadata(p) {
            #[cfg(windows)]
            let reparse = {
                use std::os::windows::fs::MetadataExt;
                md.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let reparse = false;
            if md.file_type().is_symlink() || reparse {
                return Err(RepakError::new(format!(
                    "repak path contains symlink/reparse component: {}",
                    pyhelp::py_path_str(p)
                )));
            }
        }
        item = p.parent();
    }
    Ok(())
}

/// `_tool_root`: frozen exe dir's parent, else package parent. In Rust the
/// binary location is the only analogue; the dev-layout equivalence
/// (repo root) is unknown until packaging is decided.
pub fn tool_root() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.parent()
                .and_then(|p| p.parent())
                .map(|p| p.to_path_buf())
        })
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Manifest validation from `_pinned_tool`; returns expected sha256 hex
/// (lowercased). Error text mirrors the wrapped Python messages; JSON
/// syntax-error text comes from serde_json and differs from CPython's.
pub fn validate_manifest(manifest: &Path) -> RepakResult<String> {
    let wrap = |msg: String| RepakError::new(format!("invalid bundled repak manifest: {msg}"));
    let disp = pyhelp::py_path_str(manifest);
    let size = std::fs::metadata(manifest)
        .map_err(|e| wrap(py_os_error(&e, Some(Path::new(&disp)))))?
        .len();
    if size > 64 * 1024 {
        return Err(wrap("manifest too large".into()));
    }
    let bytes =
        std::fs::read(manifest).map_err(|e| wrap(py_os_error(&e, Some(Path::new(&disp)))))?;
    let text = pyhelp::decode_utf8_py(&bytes).map_err(wrap)?;
    let data: serde_json::Value = serde_json::from_str(&text).map_err(|e| wrap(e.to_string()))?;
    let ok = data.is_object()
        && data.get("schema_version") == Some(&serde_json::json!(1))
        && data.get("binary").and_then(|v| v.as_str()) == Some("repak.exe")
        && data
            .get("sha256")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    if !ok {
        return Err(wrap(
            "expected schema_version=1, binary=repak.exe, sha256=64 hex".into(),
        ));
    }
    Ok(data["sha256"].as_str().unwrap().to_lowercase())
}

/// `_pinned_tool` minus the pinned handle (see module docs).
pub fn pinned_tool() -> RepakResult<PathBuf> {
    windows_only()?;
    let root = tool_root();
    let candidates = [
        root.join("tools/repak/repak.exe"),
        root.join("vendor/repak/repak.exe"),
    ];
    let tool = candidates.into_iter().find(|p| p.is_file()).ok_or_else(|| {
        RepakError::new(
            "bundled repak unavailable; expected tools/repak/repak.exe or vendor/repak/repak.exe",
        )
    })?;
    plain(&tool)?;
    let manifest = tool.with_file_name("manifest.json");
    plain(&manifest)?;
    let expected = validate_manifest(&manifest)?;
    let bytes = std::fs::read(&tool).map_err(|e| {
        RepakError::new(format!(
            "open pinned repak failed: {}",
            py_os_error(&e, Some(Path::new(&pyhelp::py_path_str(&tool))))
        ))
    })?;
    if sha256_hex(&bytes) != expected {
        return Err(RepakError::new(
            "bundled repak SHA256 mismatch; invocation refused",
        ));
    }
    Ok(tool)
}

/// `subprocess.list2cmdline` (Windows quoting), used for the 32767 check.
pub fn list2cmdline(args: &[String]) -> String {
    let mut result = String::new();
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            result.push(' ');
        }
        let mut bs_buf = String::new();
        // CPython: quote only for empty/space/tab, not for '"' itself.
        let needquote = arg.is_empty() || arg.contains([' ', '\t']);
        if needquote {
            result.push('"');
        }
        for c in arg.chars() {
            match c {
                '\\' => bs_buf.push('\\'),
                '"' => {
                    result.push_str(&bs_buf);
                    result.push_str(&bs_buf);
                    bs_buf.clear();
                    result.push_str("\\\"");
                }
                _ => {
                    if !bs_buf.is_empty() {
                        result.push_str(&bs_buf);
                        bs_buf.clear();
                    }
                    result.push(c);
                }
            }
        }
        if !bs_buf.is_empty() {
            result.push_str(&bs_buf);
        }
        if needquote {
            result.push_str(&bs_buf);
            result.push('"');
        }
    }
    result
}

/// Validation half of `_run_windows`, shared so it is testable on Linux.
/// `memory_limit` upper bound in Python is `2 ** (8 * sizeof(SIZE_T))`;
/// typed u64 already excludes negatives/bools/non-ints.
pub fn validate_run(
    executable: &Path,
    args: &[String],
    cwd: &Path,
    stdout_limit: usize,
    stderr_limit: usize,
    timeout: f64,
    memory_limit: u64,
) -> RepakResult<String> {
    let _ = (stdout_limit, stderr_limit);
    if memory_limit == 0 || !(timeout > 0.0 && timeout < f64::INFINITY) {
        return Err(RepakError::new("invalid process resource limits"));
    }
    if args.iter().any(|a| a.contains('\0')) {
        return Err(RepakError::new("invalid process arguments"));
    }
    if !executable.is_absolute() || !executable.is_file() || !cwd.is_absolute() || !cwd.is_dir() {
        return Err(RepakError::new(
            "executable and workspace cwd must be existing absolute paths",
        ));
    }
    plain(cwd)?;
    let mut full = vec![executable.to_string_lossy().into_owned()];
    full.extend(args.iter().cloned());
    let command = list2cmdline(&full);
    if command.chars().count() >= 32767 {
        return Err(RepakError::new("process command line too long"));
    }
    Ok(command)
}

/// Port of `run_repak(args, *, cwd, stdout_limit, stderr_limit, timeout,
/// memory_limit)`.
pub fn run_repak(
    args: &[String],
    cwd: &Path,
    stdout_limit: usize,
    stderr_limit: usize,
    timeout: f64,
    memory_limit: u64,
) -> RepakResult<CompletedProcess> {
    windows_only()?;
    if args.is_empty()
        || !matches!(
            args[0].as_str(),
            "info" | "list" | "get" | "hash-list" | "pack"
        )
    {
        return Err(RepakError::new(
            "repak command must be info/list/get/hash-list/pack",
        ));
    }
    let tool = pinned_tool()?;
    run_windows(
        &tool,
        args,
        cwd,
        stdout_limit,
        stderr_limit,
        timeout,
        memory_limit,
    )
}

#[cfg(not(windows))]
fn run_windows(
    _executable: &Path,
    _args: &[String],
    _cwd: &Path,
    _stdout_limit: usize,
    _stderr_limit: usize,
    _timeout: f64,
    _memory_limit: u64,
) -> RepakResult<CompletedProcess> {
    unreachable!("windows_only() gates run_repak")
}

/// Best-effort `_run_windows` via std::process; see module docs for what
/// Job Object / suspended-launch semantics are missing.
#[cfg(windows)]
fn run_windows(
    executable: &Path,
    args: &[String],
    cwd: &Path,
    stdout_limit: usize,
    stderr_limit: usize,
    timeout: f64,
    memory_limit: u64,
) -> RepakResult<CompletedProcess> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    validate_run(
        executable,
        args,
        cwd,
        stdout_limit,
        stderr_limit,
        timeout,
        memory_limit,
    )?;
    let mut child = Command::new(executable)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| RepakError::new(format!("CreateProcessW(suspended) failed: {e}")))?;

    fn reader<R: Read + Send + 'static>(
        mut pipe: R,
        limit: usize,
        kind: &'static str,
        tx: mpsc::Sender<Result<Vec<u8>, RepakError>>,
    ) {
        std::thread::spawn(move || {
            let mut kept: Vec<u8> = Vec::new();
            let mut buf = [0u8; 64 * 1024];
            let result = loop {
                match pipe.read(&mut buf) {
                    Ok(0) => break Ok(kept),
                    Ok(n) => {
                        let remaining = limit.saturating_sub(kept.len());
                        kept.extend_from_slice(&buf[..remaining.min(n)]);
                        if n > remaining {
                            let mut e = RepakError::new(format!("{kind} limit exceeded"));
                            if kind == "stderr" {
                                e.stderr = kept;
                            }
                            break Err(e);
                        }
                    }
                    Err(err) => {
                        break Err(RepakError::new(format!("read child pipe failed: {err}")));
                    }
                }
            };
            let _ = tx.send(result);
        });
    }
    let (tx_out, rx_out) = mpsc::channel();
    let (tx_err, rx_err) = mpsc::channel();
    reader(child.stdout.take().unwrap(), stdout_limit, "stdout", tx_out);
    reader(child.stderr.take().unwrap(), stderr_limit, "stderr", tx_err);

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed().as_secs_f64() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let stderr = rx_err.recv().ok().and_then(|r| r.ok()).unwrap_or_default();
                    let mut e = RepakError::new("repak process timeout");
                    e.stderr = stderr;
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(RepakError::new(format!("wait process failed: {e}"))),
        }
    };
    let stdout = rx_out.recv().unwrap_or_else(|_| Ok(Vec::new()))?;
    let stderr = rx_err.recv().unwrap_or_else(|_| Ok(Vec::new()))?;
    let code = status.code().unwrap_or(1);
    if code != 0 {
        let mut e = RepakError::new(format!("repak exited with code {code}"));
        e.stderr = stderr;
        e.returncode = Some(code);
        return Err(e);
    }
    let mut full = vec![executable.to_string_lossy().into_owned()];
    full.extend(args.iter().cloned());
    Ok(CompletedProcess {
        args: full,
        returncode: code,
        stdout,
        stderr,
    })
}

/// Shared Python-semantics helpers for group C modules not already in
/// adapters_base/pycompat. Coordinator may lift into pycompat.rs.
pub(crate) mod pyhelp {
    use std::fs::File;
    use std::io::Read;
    use std::path::{Path, PathBuf};

    use super::super::pycompat::py_os_error;
    use super::super::types::{GtError, GtResult};

    /// `str(Path(p))` POSIX normalization: collapse separators, drop `.`
    /// components, keep `..`, exactly-two leading slashes preserved,
    /// empty becomes `.`. Non-UTF8 names lossy (Python surrogateescape
    /// differs; noted gap). Windows separator spelling not reproduced.
    pub fn py_path_str(path: &Path) -> String {
        let s = path.to_string_lossy();
        if s.is_empty() {
            return ".".into();
        }
        let (root, rest) = if let Some(r) = s.strip_prefix("//") {
            if r.starts_with('/') {
                ("/", s.trim_start_matches('/'))
            } else {
                ("//", r)
            }
        } else if s.starts_with('/') {
            ("/", s.trim_start_matches('/'))
        } else {
            ("", &*s)
        };
        let parts: Vec<&str> = rest
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .collect();
        if parts.is_empty() {
            if root.is_empty() {
                ".".into()
            } else {
                root.into()
            }
        } else {
            format!("{root}{}", parts.join("/"))
        }
    }

    /// `Path.name`: final component, `""` for root/`.`; `..` stays `..`.
    pub fn py_name(path: &Path) -> String {
        let s = py_path_str(path);
        if s == "/" || s == "//" || s == "." {
            return String::new();
        }
        // Windows paths keep '\' separators here; on POSIX '\' is a
        // legal name character, so only split on it under Windows.
        #[cfg(windows)]
        const SEPS: &[char] = &['/', '\\'];
        #[cfg(not(windows))]
        const SEPS: &[char] = &['/'];
        s.rsplit(SEPS).next().unwrap_or("").to_string()
    }

    /// `Path.suffix`.
    pub fn py_suffix(path: &Path) -> String {
        let name = py_name(path);
        match name.rfind('.') {
            Some(i) if i > 0 && i + 1 < name.len() => name[i..].to_string(),
            _ => String::new(),
        }
    }

    /// Python `repr(str)` approximation: quote choice + escapes;
    /// printable-unicode determination approximated with is_control.
    pub fn py_repr(s: &str) -> String {
        let quote = if s.contains('\'') && !s.contains('"') {
            '"'
        } else {
            '\''
        };
        let mut out = String::new();
        out.push(quote);
        for c in s.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c == quote => {
                    out.push('\\');
                    out.push(c);
                }
                c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                    out.push_str(&format!("\\x{:02x}", c as u32));
                }
                c if c.is_control() || (('\u{80}'..='\u{a0}').contains(&c) && c != '\u{a0}') => {
                    let cp = c as u32;
                    if cp <= 0xff {
                        out.push_str(&format!("\\x{cp:02x}"));
                    } else if cp <= 0xffff {
                        out.push_str(&format!("\\u{cp:04x}"));
                    } else {
                        out.push_str(&format!("\\U{cp:08x}"));
                    }
                }
                c => out.push(c),
            }
        }
        out.push(quote);
        out
    }

    /// CPython utf-8 decode error message for the first invalid sequence,
    /// including multi-byte spans (`bytes in position a-b`). Note:
    /// adapters_base::utf8_error_msg simplifies spans to the lead byte;
    /// this version matches CPython exactly (verified by probe).
    pub fn utf8_error_msg(b: &[u8]) -> String {
        let msg = |start: usize, end: usize, reason: &str| {
            if start == end {
                format!(
                    "'utf-8' codec can't decode byte 0x{:02x} in position {start}: {reason}",
                    b[start]
                )
            } else {
                format!("'utf-8' codec can't decode bytes in position {start}-{end}: {reason}")
            }
        };
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            if c < 0x80 {
                i += 1;
                continue;
            }
            let (need, lo, hi): (usize, u8, u8) = match c {
                0xc2..=0xdf => (1, 0x80, 0xbf),
                0xe0 => (2, 0xa0, 0xbf),
                0xe1..=0xec => (2, 0x80, 0xbf),
                0xed => (2, 0x80, 0x9f),
                0xee..=0xef => (2, 0x80, 0xbf),
                0xf0 => (3, 0x90, 0xbf),
                0xf1..=0xf3 => (3, 0x80, 0xbf),
                0xf4 => (3, 0x80, 0x8f),
                _ => return msg(i, i, "invalid start byte"),
            };
            for k in 1..=need {
                if i + k >= b.len() {
                    return msg(i, b.len() - 1, "unexpected end of data");
                }
                let (lo_k, hi_k) = if k == 1 { (lo, hi) } else { (0x80, 0xbf) };
                if !(lo_k..=hi_k).contains(&b[i + k]) {
                    return msg(i, i + k - 1, "invalid continuation byte");
                }
            }
            i += need + 1;
        }
        "'utf-8' codec can't decode byte 0x00 in position 0: invalid start byte".into()
    }

    pub fn decode_utf8_py(b: &[u8]) -> Result<String, String> {
        std::str::from_utf8(b)
            .map(|s| s.to_string())
            .map_err(|_| utf8_error_msg(b))
    }

    const CP1252_HIGH: [Option<char>; 32] = [
        Some('\u{20ac}'),
        None,
        Some('\u{201a}'),
        Some('\u{0192}'),
        Some('\u{201e}'),
        Some('\u{2026}'),
        Some('\u{2020}'),
        Some('\u{2021}'),
        Some('\u{02c6}'),
        Some('\u{2030}'),
        Some('\u{0160}'),
        Some('\u{2039}'),
        Some('\u{0152}'),
        None,
        Some('\u{017d}'),
        None,
        None,
        Some('\u{2018}'),
        Some('\u{2019}'),
        Some('\u{201c}'),
        Some('\u{201d}'),
        Some('\u{2022}'),
        Some('\u{2013}'),
        Some('\u{2014}'),
        Some('\u{02dc}'),
        Some('\u{2122}'),
        Some('\u{0161}'),
        Some('\u{203a}'),
        Some('\u{0153}'),
        None,
        Some('\u{017e}'),
        Some('\u{0178}'),
    ];

    /// Python `bytes.decode("cp1252")` incl. undefined-byte error text.
    pub fn decode_cp1252_py(b: &[u8]) -> Result<String, String> {
        let mut out = String::with_capacity(b.len());
        for (i, &byte) in b.iter().enumerate() {
            match byte {
                0x00..=0x7f | 0xa0..=0xff => out.push(byte as char),
                _ => match CP1252_HIGH[(byte - 0x80) as usize] {
                    Some(c) => out.push(c),
                    None => {
                        return Err(format!(
                            "'charmap' codec can't decode byte 0x{byte:02x} in position {i}: character maps to <undefined>"
                        ));
                    }
                },
            }
        }
        Ok(out)
    }

    /// CP437 decode (zip filenames without UTF-8 flag); never fails.
    pub fn decode_cp437(b: &[u8]) -> String {
        const HIGH: [char; 128] = [
            'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É',
            'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í',
            'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓',
            '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├',
            '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘',
            '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ',
            'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±', '≥', '≤', '⌠', '⌡', '÷',
            '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
        ];
        b.iter()
            .map(|&byte| {
                if byte < 0x80 {
                    byte as char
                } else {
                    HIGH[(byte - 0x80) as usize]
                }
            })
            .collect()
    }

    pub fn os_err(e: &std::io::Error, path: &Path) -> GtError {
        GtError::new(py_os_error(e, Some(Path::new(&py_path_str(path)))))
    }

    /// `open(path, "rb")`: directory gives EISDIR like Python (Rust
    /// File::open on a directory succeeds until read).
    pub fn open_read(path: &Path) -> GtResult<File> {
        if path.is_dir() {
            return Err(os_err(&std::io::Error::from_raw_os_error(21), path));
        }
        File::open(path).map_err(|e| os_err(&e, path))
    }

    pub fn read_bytes_py(path: &Path) -> GtResult<Vec<u8>> {
        let mut f = open_read(path)?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).map_err(|e| os_err(&e, path))?;
        Ok(buf)
    }

    /// Read at most `limit` bytes (Python `handle.read(limit)`).
    pub fn read_capped(path: &Path, limit: u64) -> GtResult<Vec<u8>> {
        let mut f = open_read(path)?;
        let mut buf = Vec::new();
        f.by_ref()
            .take(limit)
            .read_to_end(&mut buf)
            .map_err(|e| os_err(&e, path))?;
        Ok(buf)
    }

    /// `sorted(found)` for Paths: string order on POSIX (BTreeSet<PathBuf>
    /// component order differs, e.g. "a-b" vs "a/b").
    pub fn sort_paths(paths: &mut [PathBuf]) {
        paths.sort_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    }

    /// mkstemp file mode 0o600, for use inside adapters_base::atomic_replace
    /// write closures (its temp creation uses default mode).
    pub fn chmod_0600(path: &Path) -> GtResult<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .map_err(|e| os_err(&e, path))?;
        }
        #[cfg(not(unix))]
        let _ = path;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_refused_before_validation() {
        let err = run_repak(&["bogus".into()], Path::new("/tmp"), 1, 1, 1.0, 1).unwrap_err();
        if cfg!(windows) {
            assert_eq!(
                err.message,
                "repak command must be info/list/get/hash-list/pack"
            );
        } else {
            assert_eq!(err.message, "bundled repak requires Windows");
            assert!(err.stderr.is_empty());
            assert_eq!(err.returncode, None);
        }
    }

    #[test]
    fn list2cmdline_matches_cpython() {
        let cases: Vec<(Vec<&str>, &str)> = vec![
            (vec!["a b", "c\"d", "e\\", ""], "\"a b\" c\\\"d e\\ \"\""),
            (vec!["a\\b"], "a\\b"),
            (vec!["plain"], "plain"),
            (vec!["a\tb"], "\"a\tb\""),
            (vec!["\""], "\\\""),
            (vec!["\\"], "\\"),
            (vec!["a\\ b"], "\"a\\ b\""),
        ];
        for (args, want) in cases {
            let args: Vec<String> = args.into_iter().map(String::from).collect();
            assert_eq!(list2cmdline(&args), want, "{args:?}");
        }
    }

    #[test]
    fn validate_run_rejects() {
        let exe = std::env::current_exe().unwrap();
        let cwd = std::env::temp_dir();
        assert_eq!(
            validate_run(&exe, &[], &cwd, 1, 1, 1.0, 0)
                .unwrap_err()
                .message,
            "invalid process resource limits"
        );
        assert_eq!(
            validate_run(&exe, &["a\0b".into()], &cwd, 1, 1, 1.0, 1)
                .unwrap_err()
                .message,
            "invalid process arguments"
        );
        assert_eq!(
            validate_run(Path::new("relative"), &[], &cwd, 1, 1, 1.0, 1)
                .unwrap_err()
                .message,
            "executable and workspace cwd must be existing absolute paths"
        );
        assert!(validate_run(&exe, &["info".into()], &cwd, 1, 1, 1.0, 1).is_ok());
    }

    #[test]
    fn manifest_validation() {
        let dir = std::env::temp_dir().join(format!("repak-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("manifest.json");
        std::fs::write(
            &manifest,
            r#"{"schema_version":1,"binary":"repak.exe","sha256":"AB"}"#,
        )
        .unwrap();
        assert_eq!(
            validate_manifest(&manifest).unwrap_err().message,
            "invalid bundled repak manifest: expected schema_version=1, binary=repak.exe, sha256=64 hex"
        );
        let sha = "a".repeat(64);
        std::fs::write(
            &manifest,
            format!(
                r#"{{"schema_version":1,"binary":"repak.exe","sha256":"{}"}}"#,
                sha.to_uppercase()
            ),
        )
        .unwrap();
        assert_eq!(validate_manifest(&manifest).unwrap(), sha);
        let missing = dir.join("nope.json");
        assert!(
            validate_manifest(&missing)
                .unwrap_err()
                .message
                .contains("No such file or directory")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pyhelp_basics() {
        use pyhelp::*;
        assert_eq!(py_path_str(Path::new("./x")), "x");
        assert_eq!(py_path_str(Path::new("a//b")), "a/b");
        assert_eq!(py_path_str(Path::new("//a")), "//a");
        assert_eq!(py_path_str(Path::new("///a")), "/a");
        assert_eq!(py_path_str(Path::new("")), ".");
        assert_eq!(py_path_str(Path::new("a/../b")), "a/../b");
        assert_eq!(py_suffix(Path::new("a.")), "");
        assert_eq!(py_suffix(Path::new(".w3strings")), "");
        assert_eq!(py_suffix(Path::new("a.W3Strings")), ".W3Strings");
        assert_eq!(py_repr("a'b"), "\"a'b\"");
        assert_eq!(py_repr("a\nb\u{1}\u{7f}"), "'a\\nb\\x01\\x7f'");
        assert_eq!(
            utf8_error_msg(b"\xed\xa0\x80"),
            "'utf-8' codec can't decode byte 0xed in position 0: invalid continuation byte"
        );
        assert_eq!(
            utf8_error_msg(b"ab\xe2\x82"),
            "'utf-8' codec can't decode bytes in position 2-3: unexpected end of data"
        );
        assert_eq!(
            decode_cp1252_py(b"a\x9d").unwrap_err(),
            "'charmap' codec can't decode byte 0x9d in position 1: character maps to <undefined>"
        );
        assert_eq!(decode_cp1252_py(b"\x80\x93").unwrap(), "€“");
    }
}
