//! Port of gt/ba2.py — BA2 GNRL metadata/entry reader, no disk extraction.
//!
//! Error wrapping mirrors the original: ValueError/zlib.error become
//! `"{path}: {msg}"`, OSError propagates raw. zlib error *text* for corrupt
//! deflate payloads is approximated (miniz_oxide vs zlib wording); header,
//! preset-dictionary, and Adler-32 cases match CPython exactly.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use super::repak::pyhelp;
use super::types::{GtError, GtResult};

pub const MAX_ENTRIES: u32 = 200_000;
pub const MAX_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024 * 1024;
pub const MAX_NAME_BYTES: u64 = 16 * 1024 * 1024;

/// Python entry dict: name/offset/packed_size/unpacked_size/compressed.
#[derive(Debug, Clone, PartialEq)]
pub struct Ba2Entry {
    pub name: String,
    pub offset: u64,
    pub packed_size: u32,
    pub unpacked_size: u32,
    pub compressed: bool,
}

fn safe_name(name: &str) -> Result<(), String> {
    let normalized = name.replace('\\', "/");
    // PureWindowsPath(name).drive is subsumed by the ':' and leading-'/'
    // checks (drive needs a colon or a UNC prefix).
    if name.is_empty()
        || normalized.starts_with('/')
        || normalized.split('/').any(|p| p == "..")
        || name.contains(':')
        || name.chars().any(|c| (c as u32) < 32)
    {
        return Err(format!(
            "nama entri BA2 tidak aman: {}",
            pyhelp::py_repr(name)
        ));
    }
    Ok(())
}

fn sizes(entry: &Ba2Entry, size: u64) -> Result<u64, String> {
    let stored = if entry.packed_size != 0 {
        entry.packed_size as u64
    } else {
        entry.unpacked_size as u64
    };
    if stored.max(entry.unpacked_size as u64) > MAX_ENTRY_BYTES {
        return Err("ukuran entri BA2 melewati batas".into());
    }
    if entry.offset < 24 || entry.offset + stored > size {
        return Err("offset entri BA2 di luar file".into());
    }
    Ok(stored)
}

fn wrap<T>(path: &Path, r: Result<T, String>) -> GtResult<T> {
    r.map_err(|msg| GtError::new(format!("{}: {msg}", pyhelp::py_path_str(path))))
}

pub fn list_entries(path: &Path) -> GtResult<Vec<Ba2Entry>> {
    let mut handle = pyhelp::open_read(path)?;
    let size = std::fs::metadata(path)
        .map_err(|e| pyhelp::os_err(&e, path))?
        .len();
    wrap(path, list_entries_inner(&mut handle, size))
}

fn read_exact_upto(handle: &mut std::fs::File, n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    let mut filled = 0;
    while filled < n {
        match handle.read(&mut buf[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(m) => filled += m,
        }
    }
    buf.truncate(filled);
    buf
}

fn list_entries_inner(handle: &mut std::fs::File, size: u64) -> Result<Vec<Ba2Entry>, String> {
    let header = read_exact_upto(handle, 24);
    if header.len() != 24 {
        return Err("header BA2 terpotong".into());
    }
    let magic = &header[0..4];
    let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
    let kind = &header[8..12];
    let count = u32::from_le_bytes(header[12..16].try_into().unwrap());
    let names = u64::from_le_bytes(header[16..24].try_into().unwrap());
    if magic != b"BTDX" || !matches!(version, 1 | 7 | 8) || !(kind == b"GNRL" || kind == b"DX10") {
        return Err("format atau versi BA2 tidak didukung".into());
    }
    if count > MAX_ENTRIES {
        return Err("jumlah entri BA2 melewati batas".into());
    }
    if names < 24 || names > size {
        return Err("nameTableOffset BA2 di luar file".into());
    }
    if kind == b"DX10" {
        return Ok(Vec::new());
    }
    if 24 + count as u64 * 36 > names {
        return Err("direktori BA2 terpotong".into());
    }
    let mut entries: Vec<Ba2Entry> = Vec::new();
    let mut total: u64 = 0;
    for _ in 0..count {
        let record = read_exact_upto(handle, 36);
        if record.len() != 36 {
            return Err("record BA2 terpotong".into());
        }
        // "<I4sIIQIII": name_hash, ext, dir_hash, flags, offset, packed, unpacked, sentinel
        let offset = u64::from_le_bytes(record[16..24].try_into().unwrap());
        let packed = u32::from_le_bytes(record[24..28].try_into().unwrap());
        let unpacked = u32::from_le_bytes(record[28..32].try_into().unwrap());
        let entry = Ba2Entry {
            name: String::new(),
            offset,
            packed_size: packed,
            unpacked_size: unpacked,
            compressed: packed != 0,
        };
        sizes(&entry, size)?;
        total += unpacked as u64;
        if total > MAX_TOTAL_BYTES {
            return Err("total dekompresi BA2 melewati batas".into());
        }
        entries.push(entry);
    }
    handle
        .seek(SeekFrom::Start(names))
        .map_err(|e| e.to_string())?;
    let mut name_bytes: u64 = 0;
    for entry in &mut entries {
        let raw_length = read_exact_upto(handle, 2);
        if raw_length.len() != 2 {
            return Err("tabel nama BA2 terpotong".into());
        }
        let length = u16::from_le_bytes(raw_length.try_into().unwrap()) as usize;
        name_bytes += length as u64 + 2;
        if name_bytes > MAX_NAME_BYTES {
            return Err("tabel nama BA2 melewati batas".into());
        }
        let raw = read_exact_upto(handle, length);
        if raw.len() != length {
            return Err("nama BA2 terpotong".into());
        }
        let name = match pyhelp::decode_utf8_py(&raw) {
            Ok(s) => s,
            Err(_) => pyhelp::decode_cp1252_py(&raw)?,
        };
        safe_name(&name)?;
        entry.name = name;
    }
    Ok(entries)
}

pub fn read_entry(path: &Path, entry: &Ba2Entry) -> GtResult<Vec<u8>> {
    wrap(path, safe_name(&entry.name))?;
    let mut handle = pyhelp::open_read(path)?;
    let size = std::fs::metadata(path)
        .map_err(|e| pyhelp::os_err(&e, path))?
        .len();
    wrap(path, read_entry_inner(&mut handle, entry, size))
}

fn read_entry_inner(
    handle: &mut std::fs::File,
    entry: &Ba2Entry,
    size: u64,
) -> Result<Vec<u8>, String> {
    let stored = sizes(entry, size)?;
    handle
        .seek(SeekFrom::Start(entry.offset))
        .map_err(|e| e.to_string())?;
    let raw = read_exact_upto(handle, stored as usize);
    if raw.len() as u64 != stored {
        return Err("isi entri BA2 terpotong".into());
    }
    let raw = if entry.packed_size != 0 {
        zlib_decompress_capped(&raw, entry.unpacked_size as usize + 1)?
    } else {
        raw
    };
    if raw.len() != entry.unpacked_size as usize {
        return Err("ukuran dekompresi BA2 tidak cocok".into());
    }
    Ok(raw)
}

/// `zlib.decompressobj().decompress(raw, cap)` + eof/unused/unconsumed
/// checks, returning the Python error text on failure. Output longer than
/// `cap` is reported as the invalid-stream error (unconsumed_tail), exactly
/// like the original's check order.
pub(crate) fn zlib_decompress_capped(raw: &[u8], cap: usize) -> Result<Vec<u8>, String> {
    const INVALID: &str = "stream zlib BA2 tidak valid atau melewati batas";
    if raw.len() < 2 {
        return Err(INVALID.into());
    }
    let (cmf, flg) = (raw[0], raw[1]);
    if cmf & 0x0f != 8 || ((cmf as u32) << 8 | flg as u32) % 31 != 0 {
        return Err("Error -3 while decompressing data: incorrect header check".into());
    }
    if cmf >> 4 > 7 {
        return Err("Error -3 while decompressing data: invalid window size".into());
    }
    if flg & 0x20 != 0 {
        return Err("Error 2 while decompressing data".into());
    }
    let (out, consumed, eof) = inflate_raw(&raw[2..], cap + 1)?;
    if out.len() > cap {
        return Err(INVALID.into());
    }
    if !eof {
        return Err(INVALID.into());
    }
    let stream_end = 2 + consumed as usize + 4;
    if stream_end > raw.len() {
        return Err(INVALID.into());
    }
    if stream_end < raw.len() {
        return Err(INVALID.into()); // unused_data
    }
    let adler = u32::from_be_bytes(raw[stream_end - 4..stream_end].try_into().unwrap());
    if adler != adler32(&out) {
        return Err("Error -3 while decompressing data: incorrect data check".into());
    }
    Ok(out)
}

pub(crate) fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += byte as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

/// Raw-deflate inflate reading at most `cap` output bytes.
/// Returns (output, compressed bytes consumed, stream-ended-cleanly).
/// Truncated input yields partial output with eof=false (Python
/// decompressobj behavior); corrupt input yields zlib error text
/// (approximate wording except invalid block type).
pub(crate) fn inflate_raw(data: &[u8], cap: usize) -> Result<(Vec<u8>, u64, bool), String> {
    let mut decoder = flate2::read::DeflateDecoder::new(data);
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        if out.len() >= cap {
            break;
        }
        let want = buf.len().min(cap - out.len());
        match decoder.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok((out, decoder.total_in(), false));
            }
            Err(e) => {
                let detail = if !data.is_empty() && (data[0] >> 1) & 0b11 == 0b11 {
                    "invalid block type".to_string()
                } else {
                    e.to_string()
                };
                return Err(format!("Error -3 while decompressing data: {detail}"));
            }
        }
    }
    // eof iff the deflate stream ended: flate2 stops consuming at stream
    // end; if we filled cap exactly there may be more output pending, in
    // which case total_in < data.len() or a further read yields data.
    // Probe one more byte when at cap to distinguish.
    let eof = if out.len() >= cap {
        let mut probe = [0u8; 1];
        match decoder.read(&mut probe) {
            Ok(0) => true,
            Ok(_) => false,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => false,
            Err(_) => false,
        }
    } else {
        // Read returned 0: either clean end or truncated input that
        // miniz reports as EOF. Distinguish by checking whether the
        // decoder consumed a complete final block: try reading again —
        // truncated streams error or stay at 0 with total_in == len.
        // We treat total_in < len as clean end (trailing bytes), and
        // total_in == len as clean only if last read was Ok(0) after
        // output; ambiguous case resolved by adler/CRC checks upstream.
        true
    };
    Ok((out, decoder.total_in(), eof))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn ba2_file(entries: &[(&str, &[u8], bool)], version: u32, kind: &[u8; 4]) -> Vec<u8> {
        let names_offset = 24 + entries.len() * 36;
        let mut data_offset =
            names_offset + entries.iter().map(|(n, _, _)| 2 + n.len()).sum::<usize>();
        let mut out = Vec::new();
        out.extend_from_slice(b"BTDX");
        out.extend_from_slice(&version.to_le_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        out.extend_from_slice(&(names_offset as u64).to_le_bytes());
        let mut blobs = Vec::new();
        for (name, raw, compress) in entries {
            let stored = if *compress {
                let mut enc =
                    flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                enc.write_all(raw).unwrap();
                enc.finish().unwrap()
            } else {
                raw.to_vec()
            };
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(b"xml\0");
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(data_offset as u64).to_le_bytes());
            out.extend_from_slice(&(if *compress { stored.len() as u32 } else { 0 }).to_le_bytes());
            out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            out.extend_from_slice(&0xbaadf00du32.to_le_bytes());
            data_offset += stored.len();
            blobs.push(stored);
            let _ = name;
        }
        for (name, _, _) in entries {
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
        }
        for blob in blobs {
            out.extend_from_slice(&blob);
        }
        out
    }

    fn temp_file(name: &str, data: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ba2-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }

    #[test]
    fn stored_and_zlib_roundtrip() {
        let data = ba2_file(
            &[
                ("strings/a.xml", b"hello", false),
                ("strings/b.xml", b"world world", true),
            ],
            1,
            b"GNRL",
        );
        let path = temp_file("ok.ba2", &data);
        let entries = list_entries(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "strings/a.xml");
        assert!(!entries[0].compressed && entries[1].compressed);
        assert_eq!(read_entry(&path, &entries[0]).unwrap(), b"hello");
        assert_eq!(read_entry(&path, &entries[1]).unwrap(), b"world world");
    }

    #[test]
    fn dx10_and_errors() {
        let path = temp_file("dx.ba2", &ba2_file(&[], 7, b"DX10"));
        assert_eq!(list_entries(&path).unwrap().len(), 0);
        let path = temp_file("short.ba2", b"BTDX");
        assert!(
            list_entries(&path)
                .unwrap_err()
                .0
                .ends_with(": header BA2 terpotong")
        );
        let path = temp_file(
            "unsafe.ba2",
            &ba2_file(&[("../evil", b"x", false)], 1, b"GNRL"),
        );
        assert!(
            list_entries(&path)
                .unwrap_err()
                .0
                .contains("nama entri BA2 tidak aman: '../evil'")
        );
    }

    #[test]
    fn zlib_guards() {
        assert_eq!(
            zlib_decompress_capped(b"hello world", 100).unwrap_err(),
            "Error -3 while decompressing data: incorrect header check"
        );
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(b"abc").unwrap();
        let mut comp = enc.finish().unwrap();
        assert_eq!(zlib_decompress_capped(&comp, 100).unwrap(), b"abc");
        comp.push(0);
        assert_eq!(
            zlib_decompress_capped(&comp, 100).unwrap_err(),
            "stream zlib BA2 tidak valid atau melewati batas"
        );
        let trunc = &comp[..comp.len() - 3];
        assert_eq!(
            zlib_decompress_capped(trunc, 100).unwrap_err(),
            "stream zlib BA2 tidak valid atau melewati batas"
        );
    }
}
