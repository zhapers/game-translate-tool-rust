//! Port of gt/unreal.py — no-Oodle repak v0.2.3 adapter. All reads run
//! under runner Job Object limits (see repak.rs for the Windows gap).
//!
//! `export_relative`/`path_identity` are copied from gt/po.py (group A
//! owns po.rs; coordinator may dedupe). `path_identity` NFC normalization
//! is NOT reproduced — no unicode-normalization dep in Cargo.toml — so
//! canonically-equivalent but differently-composed names compare unequal
//! here where Python treats them as aliases. Casefold uses
//! adapters_base::py_casefold.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Instant;

use super::adapters_base::{py_casefold, py_splitlines};
use super::pycompat::py_strip;
use super::repak::{RepakError, pyhelp, run_repak};
use super::types::{GtError, GtResult};

pub const MEMORY_LIMIT: u64 = 512 * 1024 * 1024;
pub const VERSIONS: [&str; 12] = [
    "V0", "V1", "V2", "V3", "V4", "V5", "V6", "V7", "V8A", "V8B", "V10", "V11",
];

pub fn has_footer(path: &Path) -> GtResult<bool> {
    let mut stream = pyhelp::open_read(path)?;
    let size = std::fs::metadata(path)
        .map_err(|e| pyhelp::os_err(&e, path))?
        .len();
    stream
        .seek(SeekFrom::Start(size.saturating_sub(4096)))
        .map_err(|e| pyhelp::os_err(&e, path))?;
    let mut tail = Vec::new();
    stream
        .by_ref()
        .take(4096)
        .read_to_end(&mut tail)
        .map_err(|e| pyhelp::os_err(&e, path))?;
    let magic = 0x5a6f12e1u32.to_le_bytes();
    Ok(tail
        .windows(4)
        .enumerate()
        .any(|(pos, w)| w == magic && tail.len() - pos >= 44))
}

/// Python `call(args, cwd, limit, deadline)`; deadline is a monotonic
/// instant (Python: `time.monotonic()` float).
pub fn call(args: &[String], cwd: &Path, limit: usize, deadline: Instant) -> GtResult<Vec<u8>> {
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .as_secs_f64();
    if remaining <= 0.0 {
        return Err(GtError::new("max_seconds"));
    }
    match run_repak(args, cwd, limit, 64 * 1024, remaining, MEMORY_LIMIT) {
        Ok(done) => Ok(done.stdout),
        Err(exc) => Err(repak_failed(&exc)),
    }
}

fn repak_failed(exc: &RepakError) -> GtError {
    // stderr.decode("utf-8", "replace")[:2048].strip()
    let diagnostic: String = String::from_utf8_lossy(&exc.stderr)
        .chars()
        .take(2048)
        .collect();
    GtError::new(format!(
        "Unreal repak failed (encrypted/unsupported data or resource limit): {exc}; {}",
        py_strip(&diagnostic)
    ))
}

/// Python info() dict as a struct.
#[derive(Debug, Clone, PartialEq)]
pub struct UnrealInfo {
    pub version: String,
    pub mount: String,
    pub path_hash_seed: Option<u64>,
    pub compression: Vec<String>,
    pub encrypted_index: bool,
    pub encryption_guid: String,
    pub count: usize,
}

pub fn info(path: &Path, cwd: &Path, deadline: Instant) -> GtResult<UnrealInfo> {
    let bytes = call(
        &["info".into(), path.to_string_lossy().into_owned()],
        cwd,
        64 * 1024,
        deadline,
    )?;
    let text = pyhelp::decode_utf8_py(&bytes).map_err(GtError::new)?;
    parse_info(&text)
}

fn parse_info(text: &str) -> GtResult<UnrealInfo> {
    let lines = py_splitlines(text);
    let keys = [
        "mount point",
        "version",
        "version major",
        "encrypted index",
        "encrytion guid",
        "compression",
        "path hash seed",
    ];
    if lines.len() != 8
        || keys
            .iter()
            .zip(&lines)
            .any(|(key, line)| !line.starts_with(&format!("{key}: ")))
    {
        return Err(GtError::new("unexpected repak info schema"));
    }
    let fields: HashMap<&str, &str> = keys
        .iter()
        .zip(&lines[..7])
        .map(|(key, line)| (*key, line.split_once(": ").unwrap().1))
        .collect();
    let count = parse_count_line(lines[7]);
    let seed = parse_seed(fields["path hash seed"]);
    if count.is_none() || seed.is_none() || !matches!(fields["encrypted index"], "false" | "true") {
        return Err(GtError::new("invalid repak info fields"));
    }
    if fields["encrypted index"] != "false" {
        return Err(GtError::new(
            "encrypted Unreal PAK index unsupported; no AES keys accepted",
        ));
    }
    let compression: Vec<String> = fields["compression"]
        .split(" ,")
        .map(|s| s.to_string())
        .collect();
    if compression
        .iter()
        .any(|c| !matches!(c.as_str(), "None" | "Zlib" | "Gzip" | "Zstd" | "LZ4"))
    {
        return Err(GtError::new(
            "unsupported Unreal compression (Oodle disabled)",
        ));
    }
    let mount = fields["mount point"];
    if mount.is_empty()
        || mount.contains('\\')
        || !mount.ends_with('/')
        || mount.chars().any(|c| (c as u32) < 32)
    {
        return Err(GtError::new("unsupported Unreal mount spelling"));
    }
    // Mount is metadata only, never an output path.
    Ok(UnrealInfo {
        version: fields["version"].to_string(),
        mount: mount.to_string(),
        path_hash_seed: seed.unwrap(),
        compression,
        encrypted_index: false,
        encryption_guid: fields["encrytion guid"].to_string(),
        count: count.unwrap(),
    })
}

/// `(\d+) file entries` fullmatch. Python \d also matches non-ASCII
/// decimal digits and int() parses them; ASCII-only here (noted gap).
fn parse_count_line(line: &str) -> Option<usize> {
    let digits = line.strip_suffix(" file entries")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// `Some\(([0-9A-Fa-f]+)\)|None` fullmatch -> seed value.
fn parse_seed(s: &str) -> Option<Option<u64>> {
    if s == "None" {
        return Some(None);
    }
    let hex = s.strip_prefix("Some(")?.strip_suffix(')')?;
    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(hex, 16).ok().map(Some)
}

pub fn members(
    path: &Path,
    metadata: &UnrealInfo,
    cwd: &Path,
    deadline: Instant,
    max_files: usize,
) -> GtResult<Vec<String>> {
    if metadata.count > max_files {
        return Err(GtError::new("max_files"));
    }
    let limit = (16 * 1024 * 1024).min(max_files.saturating_mul(4096));
    let data = call(
        &[
            "list".into(),
            "--strip-prefix".into(),
            metadata.mount.clone(),
            path.to_string_lossy().into_owned(),
        ],
        cwd,
        limit,
        deadline,
    )?;
    let text = pyhelp::decode_utf8_py(&data).map_err(GtError::new)?;
    let names: Vec<String> = py_splitlines(&text)
        .into_iter()
        .map(|s| s.to_string())
        .collect();
    validate_members(names, metadata.count, max_files)
}

fn validate_members(names: Vec<String>, count: usize, max_files: usize) -> GtResult<Vec<String>> {
    if names.len() != count || names.len() > max_files {
        return Err(GtError::new("Unreal member count mismatch/limit"));
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut spellings: HashMap<String, String> = HashMap::new();
    for name in &names {
        if name.contains('\\') || export_relative(name).map(|n| n != *name).unwrap_or(true) {
            return Err(GtError::new("unsafe Unreal member path"));
        }
        let key = path_identity(name);
        if seen.contains(&key)
            || seen
                .iter()
                .any(|k| key.starts_with(&format!("{k}/")) || k.starts_with(&format!("{key}/")))
        {
            return Err(GtError::new("Unreal member duplicate/path alias"));
        }
        seen.insert(key);
        let parts: Vec<&str> = name.split('/').collect();
        for index in 1..=parts.len() {
            let prefix = parts[..index].join("/");
            let pkey = path_identity(&prefix);
            if let Some(existing) = spellings.get(&pkey) {
                if *existing != prefix {
                    return Err(GtError::new("Unreal directory case alias"));
                }
            }
            spellings.insert(pkey, prefix);
        }
    }
    let mut sorted = names;
    sorted.sort_by(|a, b| (path_identity(a), a).cmp(&(path_identity(b), b)));
    Ok(sorted)
}

pub fn get(
    path: &Path,
    name: &str,
    metadata: &UnrealInfo,
    cwd: &Path,
    deadline: Instant,
    limit: usize,
) -> GtResult<Vec<u8>> {
    export_relative(name)?;
    call(
        &[
            "get".into(),
            "--strip-prefix".into(),
            metadata.mount.clone(),
            path.to_string_lossy().into_owned(),
            name.to_string(),
        ],
        cwd,
        limit,
        deadline,
    )
}

pub fn pack(
    folder: &Path,
    output: &Path,
    metadata: &UnrealInfo,
    cwd: &Path,
    deadline: Instant,
) -> GtResult<()> {
    if !VERSIONS.contains(&metadata.version.as_str()) {
        return Err(GtError::new(
            "Unreal PAK writable version unsupported (V9 frozen index unavailable)",
        ));
    }
    let args = vec![
        "pack".into(),
        "--quiet".into(),
        "--version".into(),
        metadata.version.clone(),
        "--mount-point".into(),
        metadata.mount.clone(),
        "--path-hash-seed".into(),
        metadata
            .path_hash_seed
            .filter(|s| *s != 0)
            .unwrap_or(0)
            .to_string(),
        folder.to_string_lossy().into_owned(),
        output.to_string_lossy().into_owned(),
    ];
    call(&args, cwd, 64 * 1024, deadline)?;
    Ok(())
}

// ----- copied from gt/po.py (group A owns po.rs) -----

fn bad_rel(rel: &str) -> bool {
    if rel.is_empty() {
        return true;
    }
    // PureWindowsPath: absolute, drive, or root; ".." in parts.
    let normalized = rel.replace('\\', "/");
    if normalized.starts_with('/') {
        return true;
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    normalized.split('/').any(|p| p == "..")
}

pub fn export_relative(value: &str) -> GtResult<String> {
    if bad_rel(value) {
        return Err(GtError::new(format!(
            "export_path tidak aman: {}",
            pyhelp::py_repr(value)
        )));
    }
    let normalized = value.replace('\\', "/");
    for part in normalized.split('/') {
        let reserved = {
            let upper = part.to_uppercase();
            let stem = upper.split('.').next().unwrap_or("");
            matches!(stem, "CON" | "PRN" | "AUX" | "NUL")
                || (stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit()
                    && stem.as_bytes()[3] != b'0')
        };
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.trim_end_matches([' ', '.']) != part
            || reserved
            || part
                .chars()
                .any(|c| "<>:\"|?*".contains(c) || (c as u32) < 32 || (c as u32) == 127)
        {
            return Err(GtError::new(format!(
                "export_path tidak aman: {}",
                pyhelp::py_repr(value)
            )));
        }
    }
    Ok(normalized)
}

pub fn path_identity(value: &str) -> String {
    py_casefold(&super::po::nfc(&value.replace('\\', "/")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const INFO: &str = "mount point: ../../../Game/Content/\nversion: V11\nversion major: 11\nencrypted index: false\nencrytion guid: 00000000-0000-0000-0000-000000000000\ncompression: None ,Zlib\npath hash seed: Some(1A2B)\n3 file entries\n";

    #[test]
    fn parse_info_ok_and_errors() {
        let info = parse_info(INFO).unwrap();
        assert_eq!(info.version, "V11");
        assert_eq!(info.mount, "../../../Game/Content/");
        assert_eq!(info.path_hash_seed, Some(0x1a2b));
        assert_eq!(info.compression, ["None", "Zlib"]);
        assert_eq!(info.count, 3);
        assert_eq!(
            parse_info("junk").unwrap_err().0,
            "unexpected repak info schema"
        );
        let encrypted = INFO.replace("encrypted index: false", "encrypted index: true");
        assert!(
            parse_info(&encrypted)
                .unwrap_err()
                .0
                .contains("encrypted Unreal PAK")
        );
        let oodle = INFO.replace("None ,Zlib", "Oodle");
        assert!(
            parse_info(&oodle)
                .unwrap_err()
                .0
                .contains("unsupported Unreal compression")
        );
        let seed_none = INFO.replace("Some(1A2B)", "None");
        assert_eq!(parse_info(&seed_none).unwrap().path_hash_seed, None);
    }

    #[test]
    fn members_validation() {
        let names = vec!["b/two.locres".into(), "a/one.locres".into()];
        assert_eq!(
            validate_members(names, 2, 10).unwrap(),
            ["a/one.locres", "b/two.locres"]
        );
        let dup = vec!["A/x".into(), "a/x".into()];
        assert!(
            validate_members(dup, 2, 10)
                .unwrap_err()
                .0
                .contains("duplicate/path alias")
        );
        let alias = vec!["Dir/a".into(), "dir/b".into()];
        assert!(
            validate_members(alias, 2, 10)
                .unwrap_err()
                .0
                .contains("directory case alias")
        );
        let unsafe_name = vec!["../evil".into()];
        assert!(
            validate_members(unsafe_name, 1, 10)
                .unwrap_err()
                .0
                .contains("unsafe Unreal")
        );
        assert!(
            validate_members(vec![], 1, 10)
                .unwrap_err()
                .0
                .contains("count mismatch")
        );
    }

    #[test]
    fn has_footer_and_deadline() {
        let dir = std::env::temp_dir().join(format!("unreal-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.pak");
        let mut data = vec![0u8; 100];
        data.extend_from_slice(&0x5a6f12e1u32.to_le_bytes());
        data.extend_from_slice(&[0u8; 40]);
        std::fs::write(&path, &data).unwrap();
        assert!(has_footer(&path).unwrap());
        std::fs::write(&path, b"no footer here").unwrap();
        assert!(!has_footer(&path).unwrap());
        let past = Instant::now() - Duration::from_secs(1);
        assert_eq!(
            call(&["info".into()], &dir, 10, past).unwrap_err().0,
            "max_seconds"
        );
        // On Linux, repak refusal surfaces through the Unreal wrapper.
        if !cfg!(windows) {
            let err = info(&path, &dir, Instant::now() + Duration::from_secs(5)).unwrap_err();
            assert_eq!(
                err.0,
                "Unreal repak failed (encrypted/unsupported data or resource limit): bundled repak requires Windows; "
            );
        }
    }

    #[test]
    fn export_relative_checks() {
        assert_eq!(export_relative("a/b.txt").unwrap(), "a/b.txt");
        for bad in [
            "", "../x", "/x", "C:/x", "a//b", "a/./b", "CON.txt", "a/b.", "a/b ", "a<b",
        ] {
            assert!(export_relative(bad).is_err(), "{bad}");
        }
        assert_eq!(path_identity("A\\B.TXT"), "a/b.txt");
    }
}
