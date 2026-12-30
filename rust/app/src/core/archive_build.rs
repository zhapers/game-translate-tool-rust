//! Port of gt/archive_build.py: full ZIP/Unreal rebuild from verified
//! ready-import inventory and saved projects. Returns the result dict;
//! all failures land in result["errors"] like the Python original.
//!
//! Assumed cross-group APIs beyond import_folder's list:
//! - po::{read_sidecar(&Path)->GtResult<Value>,
//!   read_translations(&Path,bool)->GtResult<StrMap>}
//! - apply_edits::require_no_active_journal, polock::po_lock,
//!   adapters_base::get_adapter, project::apply_project(&Path,&Path)
//! - unreal::VERSIONS: &[&str] plus info/members/get/pack (see
//!   import_folder.rs). repak.exe absent => Unreal e2e unknown.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::adapters_base::get_adapter;
use super::apply_edits::require_no_active_journal;
use super::import_folder::{
    Budget, IErr, IResult, ImportLimits, ZipInfo, abspath, archive_entries, check_spelling,
    plain_components, py_str_value, read_json_py, zip_infos,
};
use super::po::{
    export_relative, export_relative_value, path_identity, read_sidecar, read_translations,
};
use super::polock::po_lock;
use super::project::apply_project;
use super::providers::{py_get, py_get_opt, py_truthy};
use super::pycompat::{py_os_error, resolve, sha256_file};
use super::types::GtError;

fn io_ie(e: std::io::Error, path: &Path) -> IErr {
    IErr::Other(GtError::new(py_os_error(&e, Some(path))))
}

/// Python == for JSON values (1 == 1.0 == True, dict/list recursive).
pub(crate) fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(u, v)| py_eq(u, v))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).map(|w| py_eq(v, w)).unwrap_or(false))
        }
        _ => {
            let num = |v: &Value| -> Option<f64> {
                match v {
                    Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
                    Value::Number(n) => n.as_f64(),
                    _ => None,
                }
            };
            match (num(a), num(b)) {
                (Some(x), Some(y)) => x == y,
                _ => a == b,
            }
        }
    }
}

fn get<'a>(v: &'a Value, key: &str) -> IResult<&'a Value> {
    Ok(py_get(v, key)?)
}
fn get_opt<'a>(v: &'a Value, key: &str) -> IResult<Option<&'a Value>> {
    Ok(py_get_opt(v, key)?)
}
fn truthy_opt(v: Option<&Value>) -> bool {
    v.map(py_truthy).unwrap_or(false)
}

fn path_from_value(v: &Value) -> IResult<PathBuf> {
    match v.as_str() {
        Some(s) => Ok(PathBuf::from(s)),
        None => Err(format!(
            "expected str, bytes or os.PathLike object, not {}",
            super::providers::py_type_name(v)
        )
        .into()),
    }
}

/// Sidecar/view paths are written with py_path_str ('/' separators, no
/// `\\?\` marker); the expected side is Path::display(). Identical on
/// POSIX; on Windows fall back to comparing resolved paths.
fn path_value_matches(v: &Value, expected: &Path) -> bool {
    if v == &json!(expected.display().to_string()) {
        return true;
    }
    cfg!(windows)
        && v.as_str()
            .is_some_and(|s| resolve(Path::new(s)) == resolve(expected))
}

fn inside(workspace: &Path, rel: &str) -> IResult<PathBuf> {
    let rel = export_relative(rel)?;
    let path = workspace.join(&rel);
    plain_components(&path)?;
    if !resolve(&path).starts_with(workspace) {
        return Err("workspace provenance path escaped".into());
    }
    Ok(path)
}

fn checked_file(path: &Path, digest: &Value) -> IResult<()> {
    let ok = match digest.as_str() {
        Some(d) if d.chars().count() == 64 && path.is_file() => {
            sha256_file(path).map(|h| h == d).unwrap_or(false)
        }
        _ => false,
    };
    if !ok {
        return Err(format!("file missing or SHA256 changed: {}", path.display()).into());
    }
    Ok(())
}

/// gt.archive_build._zip_inventory
fn zip_inventory(path: &Path, budget: &Budget) -> IResult<Vec<Value>> {
    let mut inventory = Vec::new();
    let mut names: HashMap<String, bool> = HashMap::new();
    let mut spellings: HashMap<String, String> = HashMap::new();
    for entry in archive_entries(path, "zip", budget)? {
        let safe_name = if entry.directory && entry.name.ends_with('/') {
            entry.name[..entry.name.len() - 1].to_string()
        } else {
            entry.name.clone()
        };
        let safe = export_relative(&safe_name)?;
        check_spelling(&safe, &mut spellings)?;
        let key = path_identity(&safe);
        if names.contains_key(&key)
            || names.iter().any(|(k, d)| {
                (key.starts_with(&format!("{k}/")) && !d)
                    || (k.starts_with(&format!("{key}/")) && !entry.directory)
            })
        {
            return Err("ZIP member alias".into());
        }
        names.insert(key, entry.directory);
        if !entry.directory {
            budget.reserve(entry.size)?;
            let mut digest = Sha256::new();
            let mut actual: i64 = 0;
            let mut stream = entry.open()?;
            let mut buf = vec![0u8; 1024 * 1024];
            loop {
                let n = stream
                    .read(&mut buf)
                    .map_err(|e| match e.downcast::<GtError>() {
                        Ok(gt) => IErr::Other(gt),
                        Err(e) => IErr::Other(GtError::new(py_os_error(&e, None))),
                    })?;
                if n == 0 {
                    break;
                }
                budget.tick()?;
                actual += n as i64;
                if actual > entry.size || actual > budget.limits.max_file_bytes {
                    return Err("ZIP expanded size exceeds inventory".into());
                }
                digest.update(&buf[..n]);
            }
            if actual != entry.size {
                return Err("ZIP member size mismatch".into());
            }
            inventory.push(json!({
                "name": safe, "bytes": entry.size,
                "sha256": format!("{:x}", digest.finalize()),
            }));
        }
    }
    Ok(inventory)
}

// ---- zipfile writer mirror ----

fn encode_filename(name: &str) -> (Vec<u8>, u16) {
    if name.is_ascii() {
        (name.as_bytes().to_vec(), 0)
    } else {
        (name.as_bytes().to_vec(), 0x800)
    }
}

fn strip_extra(extra: &[u8], drop_types: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = extra;
    while rest.len() >= 4 {
        let tp = u16::from_le_bytes([rest[0], rest[1]]);
        let ln = u16::from_le_bytes([rest[2], rest[3]]) as usize;
        if ln + 4 > rest.len() {
            break;
        }
        if !drop_types.contains(&tp) {
            out.extend_from_slice(&rest[..ln + 4]);
        }
        rest = &rest[ln + 4..];
    }
    out
}

const ZIP64_LIMIT: u64 = (1 << 31) - 1;

/// Rewrite `built` from original infos, reading member bytes from
/// `mirror` (dirs get b""), preserving comment/info fields exactly as
/// zipfile.ZipFile(built, "w") + writestr/open(info, "w") does.
/// Zero entries => 0-byte file (zipfile _didModify stays False).
fn write_rebuilt_zip(
    built: &Path,
    comment: &[u8],
    infos: &[ZipInfo],
    mirror: &Path,
    budget: &Budget,
) -> IResult<()> {
    let mut out = File::create(built).map_err(|e| io_ie(e, built))?;
    if infos.is_empty() {
        return Ok(());
    }
    struct Written {
        info: ZipInfo,
        crc: u32,
        compress_size: u64,
        file_size: u64,
        header_offset: u64,
        external_attr: u32,
        filename: Vec<u8>,
        flag_bits: u16,
    }
    let mut written: Vec<Written> = Vec::new();
    for info in infos {
        let _ = budget;
        // _open_to_write
        let flag_bits_base = 0u16;
        let external_attr = if info.external_attr == 0 {
            0o600 << 16
        } else {
            info.external_attr
        };
        let zip64 = (info.file_size as f64) * 1.05 > ZIP64_LIMIT as f64;
        let header_offset = out.stream_position().map_err(|e| io_ie(e, built))?;
        let (filename, utf_flag) = encode_filename(&info.filename);
        let flag_bits = flag_bits_base | utf_flag;
        let min_version = if zip64 { 45 } else { 0 };
        let extract_version = info.extract_version.max(min_version);
        let mut extra = info.extra.clone();
        if zip64 {
            extra.extend_from_slice(&1u16.to_le_bytes());
            extra.extend_from_slice(&16u16.to_le_bytes());
            extra.extend_from_slice(&info.file_size.to_le_bytes());
            extra.extend_from_slice(&0u64.to_le_bytes());
        }
        // Local header placeholder; CRC/sizes patched after data,
        // exactly like _ZipWriteFile.close rewriting FileHeader.
        let write_header = |out: &mut File,
                            crc: u32,
                            compress_size: u64,
                            file_size: u64,
                            extra: &[u8]|
         -> IResult<()> {
            let (cs, fs) = if zip64 {
                (0xffff_ffffu32, 0xffff_ffffu32)
            } else {
                (compress_size as u32, file_size as u32)
            };
            let mut header = Vec::with_capacity(30);
            header.extend_from_slice(b"PK\x03\x04");
            header.push(extract_version as u8);
            header.push(info.reserved as u8);
            header.extend_from_slice(&flag_bits.to_le_bytes());
            header.extend_from_slice(&info.compress_type.to_le_bytes());
            header.extend_from_slice(&info.dostime.to_le_bytes());
            header.extend_from_slice(&info.dosdate.to_le_bytes());
            header.extend_from_slice(&crc.to_le_bytes());
            header.extend_from_slice(&cs.to_le_bytes());
            header.extend_from_slice(&fs.to_le_bytes());
            header.extend_from_slice(&(filename.len() as u16).to_le_bytes());
            header.extend_from_slice(&(extra.len() as u16).to_le_bytes());
            out.write_all(&header).map_err(|e| io_ie(e, built))?;
            out.write_all(&filename).map_err(|e| io_ie(e, built))?;
            out.write_all(extra).map_err(|e| io_ie(e, built))?;
            Ok(())
        };
        write_header(&mut out, 0, 0, info.file_size, &extra)?;
        let data_start = out.stream_position().map_err(|e| io_ie(e, built))?;
        let mut crc = 0u32;
        let mut file_size = 0u64;
        if info.is_dir() {
            // writestr(info, b"")
        } else {
            let src = mirror.join(export_relative(&info.filename)?);
            let mut reader = File::open(&src).map_err(|e| io_ie(e, &src))?;
            let mut buf = vec![0u8; 1024 * 1024];
            match info.compress_type {
                0 => loop {
                    let n = reader.read(&mut buf).map_err(|e| io_ie(e, &src))?;
                    if n == 0 {
                        break;
                    }
                    crc = crc32_update(&buf[..n], crc);
                    file_size += n as u64;
                    out.write_all(&buf[..n]).map_err(|e| io_ie(e, built))?;
                },
                8 => {
                    // Python zlib level Z_DEFAULT_COMPRESSION (6),
                    // wbits=-15. flate2/miniz bytes may differ.
                    let mut encoder =
                        flate2::write::DeflateEncoder::new(&mut out, flate2::Compression::new(6));
                    loop {
                        let n = reader.read(&mut buf).map_err(|e| io_ie(e, &src))?;
                        if n == 0 {
                            break;
                        }
                        crc = crc32_update(&buf[..n], crc);
                        file_size += n as u64;
                        encoder.write_all(&buf[..n]).map_err(|e| io_ie(e, built))?;
                    }
                    encoder.finish().map_err(|e| io_ie(e, built))?;
                }
                other => {
                    return Err(format!("Unknown compression method {other}").into());
                }
            }
        }
        let data_end = out.stream_position().map_err(|e| io_ie(e, built))?;
        let compress_size = data_end - data_start;
        // Patch local header with final values (zip64 extra rebuilt
        // with actual sizes, same length as placeholder).
        let mut final_extra = info.extra.clone();
        if zip64 {
            final_extra.extend_from_slice(&1u16.to_le_bytes());
            final_extra.extend_from_slice(&16u16.to_le_bytes());
            final_extra.extend_from_slice(&file_size.to_le_bytes());
            final_extra.extend_from_slice(&compress_size.to_le_bytes());
        }
        out.seek(SeekFrom::Start(header_offset))
            .map_err(|e| io_ie(e, built))?;
        write_header(&mut out, crc, compress_size, file_size, &final_extra)?;
        out.seek(SeekFrom::Start(data_end))
            .map_err(|e| io_ie(e, built))?;
        written.push(Written {
            info: info.clone(),
            crc,
            compress_size,
            file_size,
            header_offset,
            external_attr,
            filename,
            flag_bits,
        });
    }
    let start_dir = out.stream_position().map_err(|e| io_ie(e, built))?;
    for w in &written {
        let mut extra_values: Vec<u64> = Vec::new();
        let (mut fs, mut cs) = (w.file_size, w.compress_size);
        if w.file_size > ZIP64_LIMIT || w.compress_size > ZIP64_LIMIT {
            extra_values.push(w.file_size);
            extra_values.push(w.compress_size);
            fs = 0xffff_ffff;
            cs = 0xffff_ffff;
        }
        let mut header_offset = w.header_offset;
        if w.header_offset > ZIP64_LIMIT {
            extra_values.push(w.header_offset);
            header_offset = 0xffff_ffff;
        }
        let mut extra_data = w.info.extra.clone();
        let mut min_version = 0u16;
        if !extra_values.is_empty() {
            let stripped = strip_extra(&extra_data, &[1]);
            let mut rebuilt = Vec::new();
            rebuilt.extend_from_slice(&1u16.to_le_bytes());
            rebuilt.extend_from_slice(&((8 * extra_values.len()) as u16).to_le_bytes());
            for v in &extra_values {
                rebuilt.extend_from_slice(&v.to_le_bytes());
            }
            rebuilt.extend_from_slice(&stripped);
            extra_data = rebuilt;
            min_version = 45;
        }
        let extract_version = w.info.extract_version.max(min_version);
        let create_version = w.info.create_version.max(min_version);
        let mut centdir = Vec::with_capacity(46);
        centdir.extend_from_slice(b"PK\x01\x02");
        centdir.push(create_version as u8);
        centdir.push(w.info.create_system as u8);
        centdir.push(extract_version as u8);
        centdir.push(w.info.reserved as u8);
        centdir.extend_from_slice(&w.flag_bits.to_le_bytes());
        centdir.extend_from_slice(&w.info.compress_type.to_le_bytes());
        centdir.extend_from_slice(&w.info.dostime.to_le_bytes());
        centdir.extend_from_slice(&w.info.dosdate.to_le_bytes());
        centdir.extend_from_slice(&w.crc.to_le_bytes());
        centdir.extend_from_slice(&(cs as u32).to_le_bytes());
        centdir.extend_from_slice(&(fs as u32).to_le_bytes());
        centdir.extend_from_slice(&(w.filename.len() as u16).to_le_bytes());
        centdir.extend_from_slice(&(extra_data.len() as u16).to_le_bytes());
        centdir.extend_from_slice(&(w.info.comment.len() as u16).to_le_bytes());
        centdir.extend_from_slice(&0u16.to_le_bytes()); // disk start
        centdir.extend_from_slice(&w.info.internal_attr.to_le_bytes());
        centdir.extend_from_slice(&w.external_attr.to_le_bytes());
        centdir.extend_from_slice(&(header_offset as u32).to_le_bytes());
        out.write_all(&centdir).map_err(|e| io_ie(e, built))?;
        out.write_all(&w.filename).map_err(|e| io_ie(e, built))?;
        out.write_all(&extra_data).map_err(|e| io_ie(e, built))?;
        out.write_all(&w.info.comment)
            .map_err(|e| io_ie(e, built))?;
    }
    let pos2 = out.stream_position().map_err(|e| io_ie(e, built))?;
    let cent_dir_count = written.len() as u64;
    let cent_dir_size = pos2 - start_dir;
    let cent_dir_offset = start_dir;
    let (mut eocd_count, mut eocd_size, mut eocd_offset) =
        (cent_dir_count, cent_dir_size, cent_dir_offset);
    if cent_dir_count > 0xffff || cent_dir_offset > ZIP64_LIMIT || cent_dir_size > ZIP64_LIMIT {
        let mut rec = Vec::new();
        rec.extend_from_slice(b"PK\x06\x06");
        rec.extend_from_slice(&44u64.to_le_bytes());
        rec.extend_from_slice(&45u16.to_le_bytes());
        rec.extend_from_slice(&45u16.to_le_bytes());
        rec.extend_from_slice(&0u32.to_le_bytes());
        rec.extend_from_slice(&0u32.to_le_bytes());
        rec.extend_from_slice(&cent_dir_count.to_le_bytes());
        rec.extend_from_slice(&cent_dir_count.to_le_bytes());
        rec.extend_from_slice(&cent_dir_size.to_le_bytes());
        rec.extend_from_slice(&cent_dir_offset.to_le_bytes());
        out.write_all(&rec).map_err(|e| io_ie(e, built))?;
        let mut loc = Vec::new();
        loc.extend_from_slice(b"PK\x06\x07");
        loc.extend_from_slice(&0u32.to_le_bytes());
        loc.extend_from_slice(&pos2.to_le_bytes());
        loc.extend_from_slice(&1u32.to_le_bytes());
        out.write_all(&loc).map_err(|e| io_ie(e, built))?;
        eocd_count = eocd_count.min(0xffff);
        eocd_size = eocd_size.min(0xffff_ffff);
        eocd_offset = eocd_offset.min(0xffff_ffff);
    }
    let mut endrec = Vec::with_capacity(22);
    endrec.extend_from_slice(b"PK\x05\x06");
    endrec.extend_from_slice(&0u16.to_le_bytes());
    endrec.extend_from_slice(&0u16.to_le_bytes());
    endrec.extend_from_slice(&(eocd_count as u16).to_le_bytes());
    endrec.extend_from_slice(&(eocd_count as u16).to_le_bytes());
    endrec.extend_from_slice(&(eocd_size as u32).to_le_bytes());
    endrec.extend_from_slice(&(eocd_offset as u32).to_le_bytes());
    endrec.extend_from_slice(&(comment.len() as u16).to_le_bytes());
    out.write_all(&endrec).map_err(|e| io_ie(e, built))?;
    out.write_all(comment).map_err(|e| io_ie(e, built))?;
    out.flush().map_err(|e| io_ie(e, built))?;
    Ok(())
}

fn crc32_update(data: &[u8], mut crc: u32) -> u32 {
    crc = !crc;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

/// gt.archive_build.build_archives
/// Default-limits form as the CLI glue calls it.
pub fn build_archives(workspace: &Path, output: &Path) -> Value {
    build_archives_with_limits(workspace, output, ImportLimits::default())
}

pub fn build_archives_with_limits(workspace: &Path, output: &Path, limits: ImportLimits) -> Value {
    let workspace_abs = abspath(workspace);
    let output_abs = abspath(output);
    let mut result = json!({
        "state": "failed",
        "workspace": workspace_abs.display().to_string(),
        "output": output_abs.display().to_string(),
        "archives": [],
        "warnings": [],
        "errors": [],
    });
    let mut published: Vec<PathBuf> = Vec::new();
    let mut temp: Option<PathBuf> = None;
    let mut workspace_cur = workspace_abs.clone();
    let outcome = build_inner(
        &workspace_abs,
        &output_abs,
        limits,
        &mut result,
        &mut published,
        &mut temp,
        &mut workspace_cur,
    );
    if let Err(exc) = outcome {
        for path in published.iter().rev() {
            let _ = std::fs::remove_file(path);
        }
        result["archives"] = json!([]);
        if let Value::Array(errors) = &mut result["errors"] {
            errors.push(json!({
                "path": workspace_cur.display().to_string(),
                "reason": exc.msg(),
            }));
        }
    }
    if let Some(temp) = temp {
        // Python finally: shutil.rmtree(temp); failure would raise.
        if let Err(e) = std::fs::remove_dir_all(&temp) {
            if result["state"] == json!("ready") {
                result["state"] = json!("failed");
                if let Value::Array(errors) = &mut result["errors"] {
                    errors.push(json!({
                        "path": workspace_cur.display().to_string(),
                        "reason": py_os_error(&e, Some(&temp)),
                    }));
                }
            }
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn build_inner(
    workspace_abs: &Path,
    output_abs: &Path,
    limits: ImportLimits,
    result: &mut Value,
    published: &mut Vec<PathBuf>,
    temp: &mut Option<PathBuf>,
    workspace_cur: &mut PathBuf,
) -> IResult<()> {
    plain_components(workspace_abs)?;
    plain_components(output_abs)?;
    let workspace = resolve(workspace_abs);
    let output = resolve(output_abs);
    *workspace_cur = workspace.clone();
    let imported = read_json_py(&workspace.join("import.json"), "utf-8")?;
    let stage = read_json_py(&workspace.join("staged/stage.meta.json"), "ascii")?;
    let identity_ok = get_opt(&imported, "schema_version")?
        .map(|v| py_eq(v, &json!(1)))
        .unwrap_or(false)
        && get_opt(&imported, "state")? == Some(&json!("ready"))
        && get_opt(&imported, "workspace")? == Some(&json!(workspace.display().to_string()))
        && truthy_opt(get_opt(&stage, "complete")?)
        && !truthy_opt(get_opt(&stage, "errors")?)
        && !truthy_opt(get_opt(&stage, "limits_reached")?)
        && get_opt(&stage, "import_workspace")? == Some(&json!(workspace.display().to_string()))
        && match (get_opt(&stage, "root")?, get_opt(&imported, "source_root")?) {
            (Some(a), Some(b)) => py_eq(a, b),
            (None, None) => true,
            _ => false,
        };
    if !identity_ok {
        return Err("ready import identity/stage required".into());
    }
    let source_root = resolve(&path_from_value(get(&imported, "source_root")?)?);
    for root in [&workspace, &source_root] {
        if output.starts_with(root) || root.starts_with(&output) {
            return Err("output overlaps workspace or original source".into());
        }
    }
    let protected_files = get_opt(&stage, "protected_source_files")?
        .cloned()
        .unwrap_or(json!([]));
    let protected_list: Vec<String> = match &protected_files {
        Value::Array(items)
            if items.iter().all(|p| {
                p.as_str()
                    .map(|s| Path::new(s).is_absolute())
                    .unwrap_or(false)
            }) =>
        {
            items
                .iter()
                .map(|p| p.as_str().unwrap().to_string())
                .collect()
        }
        _ => return Err("invalid protected source inventory".into()),
    };
    for p in &protected_list {
        let resolved = resolve(Path::new(p));
        if resolved.starts_with(&output) || output.starts_with(&resolved) {
            return Err("output overlaps resolved original source files".into());
        }
    }
    if output.exists()
        && (!output.is_dir()
            || std::fs::read_dir(&output)
                .map_err(|e| io_ie(e, &output))?
                .next()
                .is_some())
    {
        return Err("output must be empty/nonexistent".into());
    }
    let archives = get_opt(&stage, "archives")?.cloned().unwrap_or(Value::Null);
    let imported_archives = get_opt(&imported, "archives")?
        .cloned()
        .unwrap_or(Value::Null);
    let Value::Array(archive_list) = &archives else {
        return Err("archive inventory absent/mismatched; reimport required".into());
    };
    if archive_list.is_empty() || !py_eq(&archives, &imported_archives) {
        return Err("archive inventory absent/mismatched; reimport required".into());
    }
    let mut budget = Budget::new(limits)?;
    let mut archive_names: HashMap<String, String> = HashMap::new();
    let mut archive_ids: HashSet<String> = HashSet::new();
    let mut original_members: HashMap<String, HashMap<String, Value>> = HashMap::new();
    let inputs = get(&stage, "inputs")?.clone();
    let Value::Array(input_list) = &inputs else {
        return Err("input inventory limit".into());
    };
    if input_list.len() as i64 > limits.max_files {
        return Err("input inventory limit".into());
    }
    for item in input_list {
        let rel = export_relative_value(Some(get(item, "path")?))?;
        let path = inside(&workspace, &format!("inputs/{rel}"))?;
        let size = std::fs::metadata(&path).map_err(|e| io_ie(e, &path))?.len() as i64;
        budget.reserve(size)?;
        budget.files += 1;
        budget.bytes += size;
        checked_file(&path, get(item, "sha256")?)?;
    }
    for archive in archive_list {
        let source = export_relative_value(Some(get(archive, "source")?))?;
        check_spelling(&source, &mut archive_names)?;
        let identity = path_identity(&source);
        if archive_ids.contains(&identity)
            || archive_ids.iter().any(|k| {
                identity.starts_with(&format!("{k}/")) || k.starts_with(&format!("{identity}/"))
            })
        {
            return Err("duplicate/alias archive output".into());
        }
        archive_ids.insert(identity);
        let format = get(archive, "format")?.clone();
        match format.as_str() {
            Some("zip") | Some("unreal") => {}
            Some(_) => {
                return Err(
                    "BA2/unsupported archive rebuild unavailable; use loose apply export".into(),
                );
            }
            None => {
                if format.is_array() || format.is_object() {
                    return Err(format!(
                        "unhashable type: '{}'",
                        super::providers::py_type_name(&format)
                    )
                    .into());
                }
                return Err(
                    "BA2/unsupported archive rebuild unavailable; use loose apply export".into(),
                );
            }
        }
        if truthy_opt(get_opt(archive, "signed")?) || truthy_opt(get_opt(archive, "iostore")?) {
            return Err("signed/.sig or IoStore archive rebuild unsupported".into());
        }
        if get(archive, "copied_path")? != &json!(format!("inputs/{source}")) {
            return Err("archive copied path mismatch".into());
        }
        let copied = inside(
            &workspace,
            get(archive, "copied_path")?.as_str().unwrap_or_default(),
        )?;
        checked_file(&copied, get(archive, "sha256")?)?;
        let mut stored: HashMap<String, Value> = HashMap::new();
        let members = get(archive, "members")?.clone();
        let Value::Array(member_list) = &members else {
            return Err("archive member inventory limit".into());
        };
        if member_list.len() as i64 > limits.max_files {
            return Err("archive member inventory limit".into());
        }
        for member in member_list {
            let name = export_relative_value(Some(get(member, "name")?))?;
            let expected_path = format!(
                "unpacked/{}/{name}",
                super::pycompat::sha256_hex(source.as_bytes())
            );
            if get(member, "path")? != &json!(expected_path) || stored.contains_key(&name) {
                return Err("archive member path/identity mismatch".into());
            }
            let member_file = inside(&workspace, &expected_path)?;
            let size = std::fs::metadata(&member_file)
                .map_err(|e| io_ie(e, &member_file))?
                .len() as i64;
            budget.reserve(size)?;
            budget.files += 1;
            budget.bytes += size;
            checked_file(&member_file, get(member, "sha256")?)?;
            if get(member, "bytes")?.as_i64() != Some(size)
                && !py_eq(get(member, "bytes")?, &json!(size))
            {
                return Err("archive member byte count mismatch".into());
            }
            stored.insert(
                name.clone(),
                json!({"name": name, "bytes": get(member, "bytes")?.clone(),
                       "sha256": get(member, "sha256")?.clone()}),
            );
        }
        let actual: HashMap<String, Value> = if format.as_str() == Some("zip") {
            zip_inventory(&copied, &budget)?
                .into_iter()
                .map(|m| (m["name"].as_str().unwrap_or_default().to_string(), m))
                .collect()
        } else {
            let deadline = budget.deadline();
            let metadata = super::unreal::info(&copied, &workspace, deadline)?;
            let expected_meta = get(archive, "unreal")?.clone();
            let version_ok = super::unreal::VERSIONS.contains(&metadata.version.as_str());
            if !py_eq(
                &super::import_folder::unreal_info_value(&metadata),
                &expected_meta,
            ) || !version_ok
            {
                return Err("Unreal metadata changed or unsupported writable version".into());
            }
            let mut actual = HashMap::new();
            for name in super::unreal::members(
                &copied,
                &metadata,
                &workspace,
                deadline,
                limits.max_files.max(0) as usize,
            )? {
                let raw = super::unreal::get(
                    &copied,
                    &name,
                    &metadata,
                    &workspace,
                    deadline,
                    limits.max_file_bytes.max(0) as usize,
                )?;
                actual.insert(
                    name.clone(),
                    json!({"name": name, "bytes": raw.len(),
                           "sha256": super::pycompat::sha256_hex(&raw)}),
                );
            }
            actual
        };
        let stored_value = Value::Object(stored.clone().into_iter().collect());
        let actual_value = Value::Object(actual.into_iter().collect());
        if !py_eq(&actual_value, &stored_value) {
            return Err("original archive/member inventory mismatch".into());
        }
        original_members.insert(source, stored);
    }
    std::fs::create_dir_all(&output).map_err(|e| io_ie(e, &output))?;
    let temp_dir = super::import_folder::mkstemp_dir(&output, ".gtrans-archives-")?;
    *temp = Some(temp_dir.clone());
    let loose = temp_dir.join("rendered");
    let mut replacements: HashMap<(String, String), PathBuf> = HashMap::new();
    let mut locks = Vec::new();

    let projects = get_opt(&imported, "projects")?
        .cloned()
        .unwrap_or(Value::Null);
    let Value::Array(project_list) = &projects else {
        return Err("import projects missing".into());
    };
    if project_list.is_empty() {
        return Err("import projects missing".into());
    }
    let stage_files = get(&stage, "files")?.clone();
    let Value::Array(stage_file_list) = &stage_files else {
        return Err(format!(
            "'{}' object is not iterable",
            super::providers::py_type_name(&stage_files)
        )
        .into());
    };
    let mut expected_adapters: HashSet<String> = HashSet::new();
    for item in stage_file_list {
        let adapter_id = get(item, "adapter_id")?;
        match adapter_id.as_str() {
            Some(s) => {
                expected_adapters.insert(s.to_string());
            }
            None => {
                return Err(format!(
                    "unhashable type: '{}'",
                    super::providers::py_type_name(adapter_id)
                )
                .into());
            }
        }
    }
    let mut project_adapter_ids: HashSet<String> = HashSet::new();
    for project in project_list {
        if let Some(s) = get(project, "adapter_id")?.as_str() {
            project_adapter_ids.insert(s.to_string());
        }
    }
    if project_adapter_ids != expected_adapters || project_list.len() != expected_adapters.len() {
        return Err("project inventory mismatch".into());
    }
    let mut sorted_projects: Vec<&Value> = project_list.iter().collect();
    sorted_projects.sort_by(|a, b| {
        let ka = a.get("adapter_id").and_then(|v| v.as_str()).unwrap_or("");
        let kb = b.get("adapter_id").and_then(|v| v.as_str()).unwrap_or("");
        ka.cmp(kb)
    });
    for project in sorted_projects {
        let adapter = export_relative_value(Some(get(project, "adapter_id")?))?;
        if adapter.contains('/') {
            return Err("invalid adapter directory".into());
        }
        let po = inside(&workspace, &format!("projects/{adapter}/project.po"))?;
        let view = inside(&workspace, &format!("projects/{adapter}/view.json"))?;
        if get(project, "po_path")? != &json!(po.display().to_string())
            || get(project, "view_path")? != &json!(view.display().to_string())
        {
            return Err("project paths differ from canonical workspace layout".into());
        }
        locks.push(po_lock(&po, 10.0)?);
        require_no_active_journal(&po)?;
        let edits = po.parent().unwrap().join("edits");
        if edits.exists() {
            let mut pending_edits = false;
            if let Ok(entries) = std::fs::read_dir(&edits) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if !name.ends_with(".json") {
                        continue;
                    }
                    let p = entry.path();
                    if name == "gui-pending.json"
                        || (!name.ends_with(".result.json")
                            && !PathBuf::from(format!("{}.done", p.display())).exists()
                            && !PathBuf::from(format!("{}.discarded", p.display())).exists())
                    {
                        pending_edits = true;
                    }
                }
            }
            if pending_edits {
                return Err("pending GUI edits; save/discard before Build archive".into());
            }
        }
        let meta = read_sidecar(&po)?;
        if get_opt(&meta, "import_workspace")? != Some(&json!(workspace.display().to_string()))
            || !path_value_matches(get(&meta, "source_root")?, &workspace.join("staged"))
            || match (
                get_opt(&meta, "original_source_root")?,
                get_opt(&imported, "source_root")?,
            ) {
                (Some(a), Some(b)) => !py_eq(a, b),
                (None, None) => false,
                _ => true,
            }
        {
            return Err("project source identity mismatch".into());
        }
        if !py_eq(
            get_opt(&meta, "protected_source_files")?.unwrap_or(&Value::Null),
            &protected_files,
        ) {
            return Err("project protected source inventory mismatch".into());
        }
        let selected: Vec<&Value> = stage_file_list
            .iter()
            .filter(|f| f.get("adapter_id").and_then(|v| v.as_str()) == Some(adapter.as_str()))
            .collect();
        let mut expected: HashMap<String, &Value> = HashMap::new();
        for f in &selected {
            if let Some(p) = f.get("staged_path").and_then(|v| v.as_str()) {
                expected.insert(p.to_string(), f);
            }
        }
        let meta_files = get(&meta, "files")?.clone();
        let Value::Array(meta_file_list) = &meta_files else {
            return Err(format!(
                "object of type '{}' has no len()",
                super::providers::py_type_name(&meta_files)
            )
            .into());
        };
        if meta_file_list.len() != expected.len() {
            return Err("project staged inventory mismatch".into());
        }
        for file in meta_file_list {
            let staged = file
                .get("path")
                .and_then(|v| v.as_str())
                .and_then(|p| expected.get(p));
            let Some(staged) = staged else {
                return Err("project file provenance mismatch".into());
            };
            for key in ["sha256", "export_path", "origin"] {
                let a = get_opt(file, key)?.cloned().unwrap_or(Value::Null);
                let b = get_opt(staged, key)?.cloned().unwrap_or(Value::Null);
                if !py_eq(&a, &b) {
                    return Err("project file provenance mismatch".into());
                }
            }
            let file_path = get(file, "path")?.as_str().unwrap_or_default();
            checked_file(
                &inside(&workspace, &format!("staged/{file_path}"))?,
                get(file, "sha256")?,
            )?;
            let origin = get_opt(file, "origin")?.cloned().unwrap_or(json!({}));
            if truthy_opt(get_opt(&origin, "archive")?) {
                let archive_name = get(&origin, "archive")?.clone();
                let member_name = get_opt(&origin, "member")?.cloned().unwrap_or(Value::Null);
                let member = archive_name
                    .as_str()
                    .and_then(|a| original_members.get(a))
                    .and_then(|members| member_name.as_str().and_then(|m| members.get(m)));
                let export_ok = match (
                    archive_name.as_str(),
                    member_name.as_str(),
                    get(file, "export_path")?.as_str(),
                ) {
                    (Some(a), Some(m), Some(e)) => e == format!("archives/{a}/{m}"),
                    _ => false,
                };
                if member.is_none()
                    || !py_eq(get(file, "sha256")?, get(member.unwrap(), "sha256")?)
                    || !export_ok
                {
                    return Err(
                        "staged replacement differs from original archive provenance".into(),
                    );
                }
            }
        }
        let snapshot = std::fs::read(&po).map_err(|e| io_ie(e, &po))?;
        let view_data = read_json_py(&view, "utf-8")?;
        if !get_opt(&view_data, "po")?.is_some_and(|v| path_value_matches(v, &po))
            || get_opt(&view_data, "po_sha256")?
                != Some(&json!(super::pycompat::sha256_hex(&snapshot)))
        {
            return Err("saved view/PO snapshot mismatch; refresh/save project".into());
        }
        let translations = read_translations(&po, false)?;
        if translations.is_empty() {
            if let Value::Array(warnings) = &mut result["warnings"] {
                warnings.push(json!(format!(
                    "{adapter}: no saved translated units; original members retained"
                )));
            }
            continue;
        }
        apply_project(&po, Some(&loose), None, false, false, false, false)?;
        for file in meta_file_list {
            let file_path = get(file, "path")?.as_str().unwrap_or_default();
            let prefix = if get_opt(&meta, "uid_scheme")? == Some(&json!("path")) {
                format!("{file_path}::")
            } else {
                String::new()
            };
            let adapter_name = get(&meta, "adapter")?.clone();
            let Some(adapter_name) = adapter_name.as_str() else {
                return Err(
                    format!("adapter tidak dikenal: {}", py_str_value(&adapter_name)).into(),
                );
            };
            let units =
                get_adapter(adapter_name)?.extract(&workspace.join("staged").join(file_path))?;
            if !units
                .iter()
                .any(|unit| translations.contains_key(&format!("{prefix}{}", unit.uid)))
            {
                continue;
            }
            let origin = get_opt(file, "origin")?.cloned().unwrap_or(json!({}));
            if !truthy_opt(get_opt(&origin, "archive")?) {
                continue;
            }
            let source = get(&origin, "archive")?.clone();
            let member = get(&origin, "member")?.clone();
            let known = match (source.as_str(), member.as_str()) {
                (Some(s), Some(m)) => original_members
                    .get(s)
                    .map(|members| members.contains_key(m))
                    .unwrap_or(false),
                _ => false,
            };
            if !known {
                return Err("replacement archive/member unknown".into());
            }
            let key = (
                source.as_str().unwrap().to_string(),
                member.as_str().unwrap().to_string(),
            );
            if replacements.contains_key(&key) {
                return Err("multiple project replacements for archive member".into());
            }
            let export_path = export_relative_value(Some(get(file, "export_path")?))?;
            replacements.insert(key, loose.join(export_path));
        }
    }

    let mut prepared: Vec<(PathBuf, PathBuf, Value)> = Vec::new();
    for archive in archive_list {
        budget.tick()?;
        let source = get(archive, "source")?
            .as_str()
            .unwrap_or_default()
            .to_string();
        let mirror = temp_dir
            .join("mirrors")
            .join(super::pycompat::sha256_hex(source.as_bytes()));
        let mut expected_hashes: HashMap<String, String> = HashMap::new();
        let member_list = get(archive, "members")?
            .as_array()
            .cloned()
            .unwrap_or_default();
        for member in &member_list {
            budget.tick()?;
            let name = get(member, "name")?
                .as_str()
                .unwrap_or_default()
                .to_string();
            let src = replacements
                .get(&(source.clone(), name.clone()))
                .cloned()
                .unwrap_or_else(|| {
                    workspace.join(
                        get(member, "path")
                            .ok()
                            .and_then(|v| v.as_str())
                            .unwrap_or_default(),
                    )
                });
            let dst = mirror.join(&name);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).map_err(|e| io_ie(e, parent))?;
            }
            {
                let mut reader = File::open(&src).map_err(|e| io_ie(e, &src))?;
                let mut writer = File::create(&dst).map_err(|e| io_ie(e, &dst))?;
                let mut buf = vec![0u8; 1024 * 1024];
                loop {
                    let n = reader.read(&mut buf).map_err(|e| io_ie(e, &src))?;
                    if n == 0 {
                        break;
                    }
                    budget.tick()?;
                    writer.write_all(&buf[..n]).map_err(|e| io_ie(e, &dst))?;
                }
            }
            expected_hashes.insert(name, sha256_file(&dst)?);
        }
        let built = temp_dir.join("built").join(&source);
        if let Some(parent) = built.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io_ie(e, parent))?;
        }
        let format = get(archive, "format")?
            .as_str()
            .unwrap_or_default()
            .to_string();
        let got: HashMap<String, String> = if format == "zip" {
            let copied = workspace.join(get(archive, "copied_path")?.as_str().unwrap_or_default());
            let (infos, comment) = zip_infos(&copied)?;
            write_rebuilt_zip(&built, &comment, &infos, &mirror, &budget)?;
            zip_inventory(&built, &budget)?
                .into_iter()
                .map(|m| {
                    (
                        m["name"].as_str().unwrap_or_default().to_string(),
                        m["sha256"].as_str().unwrap_or_default().to_string(),
                    )
                })
                .collect()
        } else {
            let deadline = budget.deadline();
            let unreal_meta = get(archive, "unreal")?.clone();
            let unreal_info = super::import_folder::unreal_info_from_value(&unreal_meta)?;
            super::unreal::pack(&mirror, &built, &unreal_info, &temp_dir, deadline)?;
            let check = super::unreal::info(&built, &temp_dir, deadline)?;
            let check_value = super::import_folder::unreal_info_value(&check);
            for key in ["version", "mount", "path_hash_seed"] {
                if !py_eq(get(&check_value, key)?, get(&unreal_meta, key)?) {
                    return Err("rebuilt Unreal version/mount/seed mismatch".into());
                }
            }
            let mut got = HashMap::new();
            for name in super::unreal::members(
                &built,
                &check,
                &temp_dir,
                deadline,
                limits.max_files.max(0) as usize,
            )? {
                let raw = super::unreal::get(
                    &built,
                    &name,
                    &check,
                    &temp_dir,
                    deadline,
                    limits.max_file_bytes.max(0) as usize,
                )?;
                got.insert(name, super::pycompat::sha256_hex(&raw));
            }
            if let Value::Array(warnings) = &mut result["warnings"] {
                warnings.push(json!(format!(
                    "{source}: normalized uncompressed Unreal output; compression/order/signatures not preserved; game acceptance unverified"
                )));
            }
            got
        };
        if got != expected_hashes {
            return Err("rebuilt archive member SHA256/set mismatch".into());
        }
        let final_path = output.join(&source);
        plain_components(&final_path)?;
        prepared.push((
            built,
            final_path.clone(),
            json!({"source": source, "path": final_path.display().to_string(),
                   "format": format, "members": got.len()}),
        ));
    }
    budget.tick()?;
    for (built, final_path, record) in prepared {
        if let Some(parent) = final_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io_ie(e, parent))?;
        }
        std::fs::hard_link(&built, &final_path).map_err(|e| io_ie(e, &final_path))?;
        published.push(final_path);
        if let Value::Array(archives) = &mut result["archives"] {
            archives.push(record);
        }
    }
    drop(locks);
    result["state"] = json!("ready");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_workspace_fails_with_reason() {
        let dir = std::env::temp_dir().join(format!("gtrans-e-test-{}", std::process::id()));
        let result = build_archives(&dir.join("nope"), &dir.join("out"));
        assert_eq!(result["state"], json!("failed"));
        let reason = result["errors"][0]["reason"].as_str().unwrap();
        assert!(reason.contains("No such file or directory"), "{reason}");
        assert!(reason.contains("import.json"), "{reason}");
    }

    #[test]
    fn py_eq_numbers() {
        assert!(py_eq(&json!(1), &json!(1.0)));
        assert!(py_eq(&json!(true), &json!(1)));
        assert!(!py_eq(&json!({"a": 1}), &json!({"a": 2})));
    }
}
