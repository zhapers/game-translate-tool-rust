//! Port of gt/adapters/w3strings.py — Witcher 3 `.w3strings`, id `w3strings`.
//!
//! Lone surrogates: Python `bytes.decode("utf-16-le")` strict *rejects*
//! unpaired surrogates (verified by probe), so no lossy replacement is
//! needed — Rust String holds exactly what Python accepts, and the three
//! CPython error texts are reproduced (`unexpected end of data` for a
//! trailing high surrogate, `illegal encoding` for a lone low surrogate,
//! `illegal UTF-16 surrogate` for high followed by non-low). Python
//! defines no read_targets here; the Adapter trait default applies.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::adapters_base::{
    Adapter, SKIP_DIRS, atomic_replace, control_bad, py_lower, rglob_suffixes, write_bytes_fsync,
};
use super::repak::pyhelp;
use super::types::{GtError, GtResult, StrMap, Unit};

pub const ADAPTER_ID: &str = "w3strings";
const MAGIC: &[u8; 4] = b"RTSW";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct W3Language {
    pub key: u32,
    pub magic: u32,
    pub handle: &'static str,
}

impl W3Language {
    pub fn key1(&self) -> u16 {
        (self.key >> 16) as u16
    }
    pub fn key2(&self) -> u16 {
        self.key as u16
    }
}

pub const LANGUAGES: [W3Language; 16] = [
    W3Language {
        key: 0x00000000,
        magic: 0x00000000,
        handle: "ar",
    },
    W3Language {
        key: 0x00000000,
        magic: 0x00000000,
        handle: "br",
    },
    W3Language {
        key: 0x00000000,
        magic: 0x00000000,
        handle: "esMX",
    },
    W3Language {
        key: 0x00000000,
        magic: 0x00000000,
        handle: "kr",
    },
    W3Language {
        key: 0x00000000,
        magic: 0x00000000,
        handle: "tr",
    },
    W3Language {
        key: 0x83496237,
        magic: 0x73946816,
        handle: "pl",
    },
    W3Language {
        key: 0x43975139,
        magic: 0x79321793,
        handle: "en",
    },
    W3Language {
        key: 0x75886138,
        magic: 0x42791159,
        handle: "de",
    },
    W3Language {
        key: 0x45931894,
        magic: 0x12375973,
        handle: "it",
    },
    W3Language {
        key: 0x23863176,
        magic: 0x75921975,
        handle: "fr",
    },
    W3Language {
        key: 0x24987354,
        magic: 0x21793217,
        handle: "cz",
    },
    W3Language {
        key: 0x18796651,
        magic: 0x42387566,
        handle: "es",
    },
    W3Language {
        key: 0x18632176,
        magic: 0x16875467,
        handle: "zh",
    },
    W3Language {
        key: 0x63481486,
        magic: 0x42386347,
        handle: "ru",
    },
    W3Language {
        key: 0x42378932,
        magic: 0x67823218,
        handle: "hu",
    },
    W3Language {
        key: 0x54834893,
        magic: 0x59825646,
        handle: "jp",
    },
];

#[derive(Debug, Clone, PartialEq)]
pub struct StringEntry {
    pub str_id: u32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct W3StringFile {
    pub version: u32,
    pub key1: u16,
    pub key2: u16,
    pub language: W3Language,
    pub block1: Vec<StringEntry>,
    pub block2: Vec<(u32, u32)>,
    pub block3count: u64,
    pub utf8: bool,
}

fn language_from_key(key: u32) -> GtResult<W3Language> {
    LANGUAGES
        .iter()
        .find(|lang| lang.key == key)
        .copied()
        .ok_or_else(|| GtError::new(format!("bahasa TW3 tidak dikenal: key=0x{key:08X}")))
}

fn read_bit6(data: &[u8], mut pos: usize) -> GtResult<(u64, usize)> {
    let mut result: u64 = 0;
    let mut shift: u32 = 0;
    let mut i = 1u32;
    loop {
        if pos >= data.len() {
            return Err(GtError::new("VLQ TW3 terpotong"));
        }
        let b = data[pos];
        pos += 1;
        let (mut s, mut mask) = (6u32, 0xffu64);
        if b > 127 {
            mask = 0x7f;
            s = 7;
        } else if b > 63 && i == 1 {
            mask = 0x3f;
        }
        if shift < 32 {
            result |= ((b as u64) & mask) << shift;
        }
        shift += s;
        if b < 64 || b == 0x80 || (i >= 3 && b < 128) {
            break;
        }
        i += 1;
    }
    Ok((result, pos))
}

fn write_bit6(out: &mut Vec<u8>, value: u64) -> GtResult<()> {
    if value > 0xffff_ffff {
        return Err(GtError::new(format!(
            "nilai VLQ TW3 di luar jangkauan: {value}"
        )));
    }
    let value = value as u32;
    if value == 0 {
        out.push(0x80);
        return Ok(());
    }
    if value < 64 {
        out.push(value as u8);
        return Ok(());
    }
    out.push(0x40 | (value & 0x3f) as u8);
    let mut left = value >> 6;
    let mut i = 2;
    loop {
        if left < if i == 2 { 64 } else { 128 } {
            out.push(left as u8);
            return Ok(());
        }
        out.push(0x80 | (left & 0x7f) as u8);
        left >>= 7;
        i += 1;
    }
}

fn rotate_key(key: u16) -> u16 {
    (key << 1) | (key >> 15)
}

fn decrypt_string(
    data: &[u8],
    offset: usize,
    length: usize,
    magic: u32,
    utf8: bool,
) -> GtResult<String> {
    let mut string_key = ((magic >> 8) & 0xffff) as u16;
    if utf8 {
        let end = offset.checked_add(length).filter(|&e| e <= data.len());
        let Some(end) = end else {
            return Err(GtError::new("offset string TW3 keluar dari file"));
        };
        let mut buf = Vec::with_capacity(length);
        for &byte in &data[offset..end] {
            let char_key = ((length as u64 + 1) * string_key as u64 & 0xffff) as u16;
            buf.push(byte ^ (char_key & 0xff) as u8);
            string_key = rotate_key(string_key);
        }
        return pyhelp::decode_utf8_py(&buf)
            .map_err(|e| GtError::new(format!("string TW3 bukan UTF-8 valid: {e}")));
    }
    let end = offset
        .checked_add(length.saturating_mul(2))
        .filter(|&e| e <= data.len());
    let Some(end) = end else {
        return Err(GtError::new("offset string TW3 keluar dari file"));
    };
    let mut units: Vec<u16> = Vec::with_capacity(length);
    for pair in data[offset..end].chunks_exact(2) {
        let char_key = ((length as u64 + 1) * string_key as u64 & 0xffff) as u16;
        let b1 = pair[0] ^ (char_key & 0xff) as u8;
        let b2 = pair[1] ^ (char_key >> 8) as u8;
        string_key = rotate_key(string_key);
        units.push(b1 as u16 | ((b2 as u16) << 8));
    }
    decode_utf16le_py(&units)
        .map_err(|e| GtError::new(format!("string TW3 bukan UTF-16 valid: {e}")))
}

/// CPython `struct.pack("<H"*n).decode("utf-16-le")` strict, incl. errors.
fn decode_utf16le_py(units: &[u16]) -> Result<String, String> {
    let mut out = String::new();
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        let pos = i * 2;
        match u {
            0xd800..=0xdbff => {
                if i + 1 >= units.len() {
                    return Err(format!(
                        "'utf-16-le' codec can't decode bytes in position {pos}-{}: unexpected end of data",
                        pos + 1
                    ));
                }
                let v = units[i + 1];
                if !(0xdc00..=0xdfff).contains(&v) {
                    return Err(format!(
                        "'utf-16-le' codec can't decode bytes in position {pos}-{}: illegal UTF-16 surrogate",
                        pos + 1
                    ));
                }
                let cp = 0x10000 + (((u as u32 - 0xd800) << 10) | (v as u32 - 0xdc00));
                out.push(char::from_u32(cp).unwrap());
                i += 2;
            }
            0xdc00..=0xdfff => {
                return Err(format!(
                    "'utf-16-le' codec can't decode bytes in position {pos}-{}: illegal encoding",
                    pos + 1
                ));
            }
            _ => {
                out.push(char::from_u32(u as u32).unwrap());
                i += 1;
            }
        }
    }
    Ok(out)
}

fn encrypt_string(text: &str, magic: u32, utf8: bool) -> Vec<u8> {
    // Rust String is always encodable; Python's UnicodeEncodeError path
    // ("teks TW3 tidak valid: ...") is unreachable for typed input.
    let mut string_key = ((magic >> 8) & 0xffff) as u16;
    let mut out = Vec::new();
    if utf8 {
        let encoded = text.as_bytes();
        let length = encoded.len();
        for &byte in encoded {
            let char_key = ((length as u64 + 1) * string_key as u64 & 0xffff) as u16;
            out.push(byte ^ (char_key & 0xff) as u8);
            string_key = rotate_key(string_key);
        }
        out.push(0);
    } else {
        let units: Vec<u16> = text.encode_utf16().collect();
        let length = units.len();
        for unit in units {
            let char_key = ((length as u64 + 1) * string_key as u64 & 0xffff) as u16;
            out.push((unit & 0xff) as u8 ^ (char_key & 0xff) as u8);
            out.push((unit >> 8) as u8 ^ (char_key >> 8) as u8);
            string_key = rotate_key(string_key);
        }
        out.extend_from_slice(&[0, 0]);
    }
    out
}

fn u32_at(raw: &[u8], pos: usize) -> u32 {
    u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap())
}

pub fn read_w3strings(path: &Path) -> GtResult<W3StringFile> {
    let raw = pyhelp::read_bytes_py(path)?;
    parse_w3strings(&raw, &pyhelp::py_path_str(path))
}

pub fn parse_w3strings(raw: &[u8], label: &str) -> GtResult<W3StringFile> {
    if raw.len() < 10 {
        return Err(GtError::new(format!("{label}: file TW3 terlalu pendek")));
    }
    if &raw[..4] != MAGIC {
        return Err(GtError::new(format!("{label}: magic TW3 tidak valid")));
    }
    let version = u32_at(raw, 4);
    let key1 = u16::from_le_bytes(raw[8..10].try_into().unwrap());
    let key2 = u16::from_le_bytes(raw[raw.len() - 2..].try_into().unwrap());
    let key = ((key1 as u32) << 16) | key2 as u32;
    let language = language_from_key(key)?;

    let mut pos = 10usize;
    let (block1_count, next) = read_bit6(raw, pos)?;
    pos = next;
    // (str_id, offset, strlen)
    let mut headers: Vec<(u32, u32, u32)> = Vec::new();
    for _ in 0..block1_count {
        if pos + 12 > raw.len() {
            return Err(GtError::new(format!(
                "{label}: header block1 TW3 terpotong"
            )));
        }
        let str_id = u32_at(raw, pos) ^ language.magic;
        let offset = u32_at(raw, pos + 4);
        let strlen = u32_at(raw, pos + 8);
        pos += 12;
        headers.push((str_id, offset, strlen));
    }
    let (block2_count, next) = read_bit6(raw, pos)?;
    pos = next;
    let mut block2: Vec<(u32, u32)> = Vec::new();
    for _ in 0..block2_count {
        if pos + 8 > raw.len() {
            return Err(GtError::new(format!(
                "{label}: header block2 TW3 terpotong"
            )));
        }
        let str_key_hex = u32_at(raw, pos);
        let str_id = u32_at(raw, pos + 4) ^ language.magic;
        pos += 8;
        block2.push((str_key_hex, str_id));
    }
    let (block3count, next) = read_bit6(raw, pos)?;
    let str_start = next;

    let mut seen = HashSet::new();
    for (str_id, _, _) in &headers {
        if !seen.insert(*str_id) {
            return Err(GtError::new(format!(
                "{label}: str_id TW3 duplikat: {str_id}"
            )));
        }
    }

    let mut utf8 = true;
    for (_, offset, strlen) in &headers {
        let p = str_start + *offset as usize;
        let slen = *strlen as usize;
        if p + slen + 1 > raw.len() || raw[p + slen] != 0 {
            utf8 = false;
            break;
        }
        if decrypt_string(raw, p, slen, language.magic, true).is_err() {
            utf8 = false;
            break;
        }
    }

    let mut block1: Vec<StringEntry> = Vec::new();
    for (str_id, offset, strlen) in &headers {
        let text = if utf8 {
            decrypt_string(
                raw,
                str_start + *offset as usize,
                *strlen as usize,
                language.magic,
                true,
            )?
        } else {
            decrypt_string(
                raw,
                str_start + *offset as usize * 2,
                *strlen as usize,
                language.magic,
                false,
            )?
        };
        block1.push(StringEntry {
            str_id: *str_id,
            text,
        });
    }

    block1.sort_by_key(|e| e.str_id ^ language.magic);
    block2.sort_by_key(|item| item.0);

    Ok(W3StringFile {
        version,
        key1,
        key2,
        language,
        block1,
        block2,
        block3count,
        utf8,
    })
}

pub fn build_w3strings(wf: &W3StringFile) -> GtResult<Vec<u8>> {
    let magic = wf.language.magic;
    let mut sorted_block1: Vec<&StringEntry> = wf.block1.iter().collect();
    sorted_block1.sort_by_key(|e| e.str_id ^ magic);
    let mut sorted_block2 = wf.block2.clone();
    sorted_block2.sort_by_key(|item| item.0);

    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&wf.version.to_le_bytes());
    out.extend_from_slice(&wf.key1.to_le_bytes());

    let nul_len = if wf.utf8 { 1 } else { 2 };
    let mut string_buffer: Vec<u8> = Vec::new();
    let mut offsets: Vec<(u32, u32)> = Vec::new();
    for entry in &sorted_block1 {
        let encoded = encrypt_string(&entry.text, magic, wf.utf8);
        let text_bytes = &encoded[..encoded.len() - nul_len];
        let (entry_offset, strlen) = if wf.utf8 {
            (string_buffer.len(), text_bytes.len())
        } else {
            (string_buffer.len() / 2, text_bytes.len() / 2)
        };
        offsets.push((entry_offset as u32, strlen as u32));
        string_buffer.extend_from_slice(text_bytes);
        string_buffer.extend(std::iter::repeat_n(0u8, nul_len));
    }
    write_bit6(&mut out, sorted_block1.len() as u64)?;
    for (entry, (offset, strlen)) in sorted_block1.iter().zip(&offsets) {
        out.extend_from_slice(&(entry.str_id ^ magic).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&strlen.to_le_bytes());
    }
    write_bit6(&mut out, sorted_block2.len() as u64)?;
    for (str_key_hex, str_id) in &sorted_block2 {
        out.extend_from_slice(&str_key_hex.to_le_bytes());
        out.extend_from_slice(&(str_id ^ magic).to_le_bytes());
    }
    let block3count = if wf.utf8 {
        string_buffer.len()
    } else {
        string_buffer.len() / 2
    };
    write_bit6(&mut out, block3count as u64)?;
    out.extend_from_slice(&string_buffer);
    out.extend_from_slice(&wf.key2.to_le_bytes());
    Ok(out)
}

pub fn write_w3strings(path: &Path, wf: &W3StringFile) -> GtResult<()> {
    let data = build_w3strings(wf)?;
    atomic_replace(
        path,
        false,
        |tmp| {
            pyhelp::chmod_0600(tmp)?;
            write_bytes_fsync(tmp, &data)
        },
        |_| Ok(()),
    )
}

pub fn scan(root: &Path) -> GtResult<Vec<PathBuf>> {
    let mut found = Vec::new();
    for path in rglob_suffixes(root, &[""]) {
        if !path.is_file() {
            continue;
        }
        if py_lower(&pyhelp::py_suffix(&path)) != ".w3strings" {
            continue;
        }
        if py_lower(&pyhelp::py_name(&path)).ends_with(".translated.w3strings") {
            continue;
        }
        // SKIP check covers every relative part, filename included, and is
        // case-sensitive in the original.
        if super::adapters_base::rel_parts(root, &path)
            .iter()
            .any(|p| SKIP_DIRS.contains(&p.as_str()))
        {
            continue;
        }
        found.push(path);
    }
    pyhelp::sort_paths(&mut found);
    Ok(found)
}

pub fn extract(path: &Path) -> GtResult<Vec<Unit>> {
    let wf = read_w3strings(path)?;
    Ok(wf
        .block1
        .into_iter()
        .map(|entry| {
            let mut unit = Unit::new(entry.str_id.to_string(), entry.text);
            unit.kind = ADAPTER_ID.into();
            unit
        })
        .collect())
}

pub fn apply(source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
    let mut wf = read_w3strings(source)?;
    let mut expected: HashMap<u32, String> = wf
        .block1
        .iter()
        .map(|e| (e.str_id, e.text.clone()))
        .collect();
    let expected_block2 = wf.block2.clone();
    let mut touched = 0usize;
    let index: HashMap<String, usize> = wf
        .block1
        .iter()
        .enumerate()
        .map(|(i, e)| (e.str_id.to_string(), i))
        .collect();
    for (uid, text) in translations {
        let Some(&i) = index.get(uid) else { continue };
        if text.is_empty() {
            continue;
        }
        if let Some(bad) = control_bad(text) {
            return Err(GtError::new(format!(
                "{}: uid {uid}: karakter kontrol U+{:04X} ditolak",
                pyhelp::py_path_str(source),
                bad as u32
            )));
        }
        wf.block1[i].text = text.clone();
        expected.insert(wf.block1[i].str_id, text.clone());
        touched += 1;
    }

    let data = build_w3strings(&wf)?;
    let out_disp = pyhelp::py_path_str(out);
    atomic_replace(
        out,
        false,
        |tmp| {
            pyhelp::chmod_0600(tmp)?;
            write_bytes_fsync(tmp, &data)
        },
        |tmp| {
            let check = read_w3strings(tmp).map_err(|exc| {
                GtError::new(format!(
                    "{out_disp}: verifikasi gagal, output tidak terbaca: {exc}"
                ))
            })?;
            let got: HashMap<u32, String> = check
                .block1
                .iter()
                .map(|e| (e.str_id, e.text.clone()))
                .collect();
            if check.block1.len() != expected.len() || got != expected {
                // Python bad_ids order = expected dict order (block1 order).
                let bad_ids: Vec<u32> = wf
                    .block1
                    .iter()
                    .map(|e| e.str_id)
                    .filter(|id| got.get(id) != expected.get(id))
                    .collect();
                return Err(GtError::new(format!(
                    "{out_disp}: verifikasi gagal, {} entri tidak cocok{}",
                    bad_ids.len(),
                    bad_ids
                        .first()
                        .map(|id| format!(" (mis. uid {id})"))
                        .unwrap_or_default()
                )));
            }
            let mut sorted_block2 = expected_block2.clone();
            sorted_block2.sort_by_key(|item| item.0);
            if check.version != wf.version
                || check.key1 != wf.key1
                || check.key2 != wf.key2
                || check.block2 != sorted_block2
            {
                return Err(GtError::new(format!(
                    "{out_disp}: verifikasi gagal, header/block2 tidak cocok"
                )));
            }
            Ok(())
        },
    )?;
    Ok(touched)
}

pub struct W3StringsAdapter;

impl Adapter for W3StringsAdapter {
    fn id(&self) -> &str {
        ADAPTER_ID
    }
    fn scan(&self, root: &Path) -> GtResult<Vec<PathBuf>> {
        scan(root)
    }
    fn extract(&self, path: &Path) -> GtResult<Vec<Unit>> {
        extract(path)
    }
    fn apply(&self, source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
        apply(source, translations, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(utf8: bool) -> W3StringFile {
        let language = LANGUAGES
            .iter()
            .find(|l| l.handle == "en")
            .copied()
            .unwrap();
        W3StringFile {
            version: 2,
            key1: language.key1(),
            key2: language.key2(),
            language,
            block1: vec![
                StringEntry {
                    str_id: 100,
                    text: "Hello %s".into(),
                },
                StringEntry {
                    str_id: 5,
                    text: "Halo — dunia 😀".into(),
                },
                StringEntry {
                    str_id: 99999,
                    text: String::new(),
                },
            ],
            block2: vec![(0xdead, 100), (0xbeef, 5)],
            block3count: 0,
            utf8,
        }
    }

    #[test]
    fn vlq_roundtrip() {
        for value in [
            0u64,
            1,
            63,
            64,
            100,
            4095,
            4096,
            16383,
            1_000_000,
            0xffff_ffff,
        ] {
            let mut out = Vec::new();
            write_bit6(&mut out, value).unwrap();
            let (got, pos) = read_bit6(&out, 0).unwrap();
            assert_eq!((got, pos), (value, out.len()), "value {value}");
        }
        assert_eq!(read_bit6(&[], 0).unwrap_err().0, "VLQ TW3 terpotong");
        assert!(write_bit6(&mut Vec::new(), 0x1_0000_0000).is_err());
    }

    #[test]
    fn build_parse_roundtrip_both_encodings() {
        for utf8 in [true, false] {
            let wf = sample(utf8);
            let bytes = build_w3strings(&wf).unwrap();
            let parsed = parse_w3strings(&bytes, "x.w3strings").unwrap();
            assert_eq!(parsed.utf8, utf8);
            let mut want = wf.block1.clone();
            want.sort_by_key(|e| e.str_id ^ wf.language.magic);
            assert_eq!(parsed.block1, want);
            let mut want2 = wf.block2.clone();
            want2.sort_by_key(|i| i.0);
            assert_eq!(parsed.block2, want2);
            // Rebuild is byte-identical.
            assert_eq!(build_w3strings(&parsed).unwrap(), bytes);
        }
    }

    #[test]
    fn parse_errors() {
        assert_eq!(
            parse_w3strings(b"RTS", "a.w3strings").unwrap_err().0,
            "a.w3strings: file TW3 terlalu pendek"
        );
        assert_eq!(
            parse_w3strings(b"XXXX\x02\x00\x00\x00\x00\x00", "a.w3strings")
                .unwrap_err()
                .0,
            "a.w3strings: magic TW3 tidak valid"
        );
        // Unknown language key.
        let mut raw = b"RTSW".to_vec();
        raw.extend_from_slice(&2u32.to_le_bytes());
        raw.extend_from_slice(&0x1234u16.to_le_bytes());
        raw.push(0x80);
        raw.extend_from_slice(&0x5678u16.to_le_bytes());
        assert_eq!(
            parse_w3strings(&raw, "a").unwrap_err().0,
            "bahasa TW3 tidak dikenal: key=0x12345678"
        );
    }

    #[test]
    fn utf16_lone_surrogate_errors() {
        assert_eq!(
            decode_utf16le_py(&[0xd800]).unwrap_err(),
            "'utf-16-le' codec can't decode bytes in position 0-1: unexpected end of data"
        );
        assert_eq!(
            decode_utf16le_py(&[0xdc00]).unwrap_err(),
            "'utf-16-le' codec can't decode bytes in position 0-1: illegal encoding"
        );
        assert_eq!(
            decode_utf16le_py(&[0xd800, 0x0041]).unwrap_err(),
            "'utf-16-le' codec can't decode bytes in position 0-1: illegal UTF-16 surrogate"
        );
        assert_eq!(decode_utf16le_py(&[0xd83d, 0xde00]).unwrap(), "😀");
    }

    #[test]
    fn apply_and_scan() {
        let dir = std::env::temp_dir().join(format!("w3-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("build")).unwrap();
        let src = dir.join("en.w3strings");
        write_w3strings(&src, &sample(true)).unwrap();
        std::fs::write(dir.join("build/x.w3strings"), b"junk").unwrap();
        std::fs::write(dir.join("en.translated.w3strings"), b"junk").unwrap();
        let found = scan(&dir).unwrap();
        assert_eq!(found, vec![src.clone()]);
        let units = extract(&src).unwrap();
        assert_eq!(units.len(), 3);
        assert!(units.iter().all(|u| u.kind == "w3strings"));
        let out = dir.join("out/en.w3strings");
        let mut tr = StrMap::new();
        tr.insert("100".into(), "Halo %s".into());
        tr.insert("424242".into(), "ignored".into());
        tr.insert("5".into(), String::new());
        assert_eq!(apply(&src, &tr, &out).unwrap(), 1);
        let units = extract(&out).unwrap();
        assert!(
            units
                .iter()
                .any(|u| u.uid == "100" && u.source == "Halo %s")
        );
        let mut bad = StrMap::new();
        bad.insert("100".into(), "a\u{1}b".into());
        assert!(
            apply(&src, &bad, &out)
                .unwrap_err()
                .0
                .contains("karakter kontrol U+0001 ditolak")
        );
    }
}
