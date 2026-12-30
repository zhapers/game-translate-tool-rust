//! Port of gt/adapters/locres.py with a hand-rolled pylocres 0.2
//! reader/writer (see rust/research/pylocres.md): FString, CRC32
//! code-point variant, CityHash64 UTF-16 fold, string-table rebuild.

use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use super::adapters_base::*;
use super::pycompat::py_os_error;
use super::types::{GtError, GtResult, StrMap, Unit};

pub const ADAPTER_ID: &str = "locres";
pub const LOCRES_MAGIC: [u8; 16] = [
    0x0e, 0x14, 0x74, 0x75, 0x67, 0x4a, 0x03, 0xfc, 0x4a, 0x15, 0x90, 0x9d, 0xc3, 0x37, 0x7f, 0x1b,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LocresVersion {
    Legacy = 0,
    Compact = 1,
    Optimized = 2,
    CityHash = 3,
}

#[derive(Debug, Clone)]
pub struct LocresEntry {
    pub key: String,
    pub translation: String,
    pub hash: u32,
}

#[derive(Debug, Clone)]
pub struct LocresNamespace {
    pub name: String,
    pub entries: IndexMap<String, LocresEntry>,
}

#[derive(Debug, Clone)]
pub struct LocresFile {
    pub version: LocresVersion,
    pub namespaces: IndexMap<String, LocresNamespace>,
}

pub fn scan(root: &Path) -> GtResult<Vec<PathBuf>> {
    let root = py_path(root);
    let found: Vec<PathBuf> = rglob_suffixes(&root, &[".locres"])
        .into_iter()
        .filter(|p| !in_skip_dir(&root, p))
        .collect();
    Ok(sorted_set(found))
}

// ---------- binsl BinReader semantics / error text ----------

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn read(&mut self, size: usize) -> GtResult<&'a [u8]> {
        if self.pos + size > self.data.len() {
            return Err(GtError::new(format!(
                "Attempt to read {size} beyond the end of the file."
            )));
        }
        let out = &self.data[self.pos..self.pos + size];
        self.pos += size;
        Ok(out)
    }
    fn check(&self, size: usize) -> GtResult<()> {
        if self.pos + size > self.data.len() {
            return Err(GtError::new("Read beyond end"));
        }
        Ok(())
    }
    fn uint8(&mut self) -> GtResult<u8> {
        self.check(1)?;
        let v = self.data[self.pos];
        self.pos += 1;
        Ok(v)
    }
    fn uint32(&mut self) -> GtResult<u32> {
        self.check(4)?;
        let v = u32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        Ok(v)
    }
    fn int32(&mut self) -> GtResult<i32> {
        Ok(self.uint32()? as i32)
    }
    fn uint64(&mut self) -> GtResult<u64> {
        self.check(8)?;
        let v = u64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;
        Ok(v)
    }
    fn set_pos(&mut self, pos: u64) -> GtResult<()> {
        if pos > self.data.len() as u64 {
            return Err(GtError::new("Position out of bounds."));
        }
        self.pos = pos as usize;
        Ok(())
    }
    /// FString.read
    fn fstring(&mut self) -> GtResult<String> {
        let length = self.int32()?;
        if length > 0 {
            let data = self.read(length as usize)?;
            // decode("ascii", errors="replace").rstrip("\0")
            let mut s: String = data
                .iter()
                .map(|&b| if b < 0x80 { b as char } else { '\u{fffd}' })
                .collect();
            while s.ends_with('\0') {
                s.pop();
            }
            Ok(s)
        } else if length < 0 {
            let size = (length as i64 * -2) as usize;
            let data = self.read(size)?;
            // decode("utf-16le", errors="replace").rstrip("\0")
            let mut units: Vec<u16> = data
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let odd = data.len() % 2 == 1;
            let mut s = String::from_utf16_lossy(&units);
            if odd {
                s.push('\u{fffd}');
            }
            let _ = &mut units;
            while s.ends_with('\0') {
                s.pop();
            }
            Ok(s)
        } else {
            Ok(String::new())
        }
    }
}

fn write_fstring(out: &mut Vec<u8>, value: &str, use_unicode: bool) {
    let with_nul = format!("{value}\0");
    if !use_unicode && with_nul.is_ascii() {
        out.extend_from_slice(&(with_nul.len() as u32).to_le_bytes());
        out.extend_from_slice(with_nul.as_bytes());
    } else {
        let units: Vec<u16> = with_nul.encode_utf16().collect();
        out.extend_from_slice(&(-(units.len() as i32)).to_le_bytes());
        for u in units {
            out.extend_from_slice(&u.to_le_bytes());
        }
    }
}

// ---------- hashes ----------

/// pylocres str_crc32: CRC32 fed 4 LE bytes per code point.
pub fn str_crc32(value: &str) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 {
                    0xedb88320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    let mut crc: u32 = !0;
    for ch in value.chars() {
        let mut cp = ch as u32;
        for _ in 0..4 {
            crc = (crc >> 8) ^ TABLE[((crc ^ cp) & 0xff) as usize];
            cp >>= 8;
        }
    }
    !crc
}

/// CityHash64 (pylocres city_hash.py port) over UTF-16LE bytes.
mod city {
    const K0: u64 = 0xc3a5c85c97cb3127;
    const K1: u64 = 0xb492b66fbe98f273;
    const K2: u64 = 0x9ae16a3b2f90404f;
    const HASH_MUL: u64 = 0x9ddfea08eb382d69;

    fn fetch64(data: &[u8], i: usize) -> u64 {
        u64::from_le_bytes(data[i..i + 8].try_into().unwrap())
    }
    fn fetch32(data: &[u8], i: usize) -> u64 {
        u32::from_le_bytes(data[i..i + 4].try_into().unwrap()) as u64
    }
    fn rotate(v: u64, shift: u32) -> u64 {
        if shift == 0 {
            v
        } else {
            (v >> shift) | (v << (64 - shift))
        }
    }
    fn shift_mix(v: u64) -> u64 {
        v ^ (v >> 47)
    }
    fn hash_len16(u: u64, v: u64) -> u64 {
        hash_len16_mul(u, v, HASH_MUL)
    }
    fn hash_len16_mul(u: u64, v: u64, mul: u64) -> u64 {
        let mut a = (u ^ v).wrapping_mul(mul);
        a ^= a >> 47;
        let mut b = (v ^ a).wrapping_mul(mul);
        b ^= b >> 47;
        b.wrapping_mul(mul)
    }
    fn hash_len0_to_16(data: &[u8]) -> u64 {
        let length = data.len();
        if length >= 8 {
            let mul = K2.wrapping_add((length as u64) * 2);
            let a = fetch64(data, 0).wrapping_add(K2);
            let b = fetch64(data, length - 8);
            let c = rotate(b, 37).wrapping_mul(mul).wrapping_add(a);
            let d = rotate(a, 25).wrapping_add(b).wrapping_mul(mul);
            return hash_len16_mul(c, d, mul);
        }
        if length >= 4 {
            let mul = K2.wrapping_add((length as u64) * 2);
            let a = fetch32(data, 0);
            return hash_len16_mul(
                (length as u64).wrapping_add(a << 3),
                fetch32(data, length - 4),
                mul,
            );
        }
        if length > 0 {
            let a = data[0] as u64;
            let b = data[length >> 1] as u64;
            let c = data[length - 1] as u64;
            let y = a + (b << 8);
            let z = length as u64 + (c << 2);
            return shift_mix(y.wrapping_mul(K2) ^ z.wrapping_mul(K0)).wrapping_mul(K2);
        }
        K2
    }
    fn hash_len17_to_32(data: &[u8]) -> u64 {
        let length = data.len();
        let mul = K2.wrapping_add((length as u64) * 2);
        let a = fetch64(data, 0).wrapping_mul(K1);
        let b = fetch64(data, 8);
        let c = fetch64(data, length - 8).wrapping_mul(mul);
        let d = fetch64(data, length - 16).wrapping_mul(K2);
        hash_len16_mul(
            rotate(a.wrapping_add(b), 43)
                .wrapping_add(rotate(c, 30))
                .wrapping_add(d),
            a.wrapping_add(rotate(b.wrapping_add(K2), 18))
                .wrapping_add(c),
            mul,
        )
    }
    fn hash_len33_to_64(data: &[u8]) -> u64 {
        let length = data.len();
        let mul = K2.wrapping_add((length as u64) * 2);
        let a = fetch64(data, 0).wrapping_mul(K2);
        let b = fetch64(data, 8);
        let c = fetch64(data, length - 24);
        let d = fetch64(data, length - 32);
        let e = fetch64(data, 16).wrapping_mul(K2);
        let f = fetch64(data, 24).wrapping_mul(9);
        let g = fetch64(data, length - 8);
        let h = fetch64(data, length - 16).wrapping_mul(mul);
        let u = rotate(a.wrapping_add(g), 43)
            .wrapping_add(rotate(b, 30).wrapping_add(c).wrapping_mul(9));
        let v = (a.wrapping_add(g) ^ d).wrapping_add(f).wrapping_add(1);
        let w = (u.wrapping_add(v).wrapping_mul(mul))
            .swap_bytes()
            .wrapping_add(h);
        let x = rotate(e.wrapping_add(f), 42).wrapping_add(c);
        let y = (v.wrapping_add(w).wrapping_mul(mul))
            .swap_bytes()
            .wrapping_add(g)
            .wrapping_mul(mul);
        let z = e.wrapping_add(f).wrapping_add(c);
        let a2 = (x.wrapping_add(z).wrapping_mul(mul).wrapping_add(y))
            .swap_bytes()
            .wrapping_add(b);
        let b2 = shift_mix(
            z.wrapping_add(a2)
                .wrapping_mul(mul)
                .wrapping_add(d)
                .wrapping_add(h),
        )
        .wrapping_mul(mul);
        b2.wrapping_add(x)
    }
    fn weak_hash32(w: u64, x: u64, y: u64, z: u64, mut a: u64, mut b: u64) -> [u64; 2] {
        a = a.wrapping_add(w);
        b = rotate(b.wrapping_add(a).wrapping_add(z), 21);
        let c = a;
        a = a.wrapping_add(x);
        a = a.wrapping_add(y);
        b = b.wrapping_add(rotate(a, 44));
        [a.wrapping_add(z), b.wrapping_add(c)]
    }
    fn weak_from_bytes(data: &[u8], offset: usize, a: u64, b: u64) -> [u64; 2] {
        weak_hash32(
            fetch64(data, offset),
            fetch64(data, offset + 8),
            fetch64(data, offset + 16),
            fetch64(data, offset + 24),
            a,
            b,
        )
    }

    pub fn city_hash_64(data: &[u8]) -> u64 {
        let length = data.len();
        if length <= 32 {
            if length <= 16 {
                return hash_len0_to_16(data);
            }
            return hash_len17_to_32(data);
        }
        if length <= 64 {
            return hash_len33_to_64(data);
        }
        let mut x = fetch64(data, length - 40);
        let mut y = fetch64(data, length - 16).wrapping_add(fetch64(data, length - 56));
        let mut z = hash_len16(
            fetch64(data, length - 48).wrapping_add(length as u64),
            fetch64(data, length - 24),
        );
        let mut v = weak_from_bytes(data, length - 64, length as u64, z);
        let mut w = weak_from_bytes(data, length - 32, y.wrapping_add(K1), x);
        x = x.wrapping_mul(K1).wrapping_add(fetch64(data, 0));
        let mut chunk_length = (length - 1) & !63;
        let mut offset = 0;
        while chunk_length != 0 {
            x = rotate(
                x.wrapping_add(y)
                    .wrapping_add(v[0])
                    .wrapping_add(fetch64(data, offset + 8)),
                37,
            )
            .wrapping_mul(K1);
            y = rotate(
                y.wrapping_add(v[1])
                    .wrapping_add(fetch64(data, offset + 48)),
                42,
            )
            .wrapping_mul(K1);
            x ^= w[1];
            y = y
                .wrapping_add(v[0])
                .wrapping_add(fetch64(data, offset + 40));
            z = rotate(z.wrapping_add(w[0]), 33).wrapping_mul(K1);
            v = weak_from_bytes(data, offset, v[1].wrapping_mul(K1), x.wrapping_add(w[0]));
            w = weak_from_bytes(
                data,
                offset + 32,
                z.wrapping_add(w[1]),
                y.wrapping_add(fetch64(data, offset + 16)),
            );
            std::mem::swap(&mut z, &mut x);
            offset += 64;
            chunk_length -= 64;
        }
        hash_len16(
            hash_len16(v[0], w[0])
                .wrapping_add(shift_mix(y).wrapping_mul(K1))
                .wrapping_add(z),
            hash_len16(v[1], w[1]).wrapping_add(x),
        )
    }
}

/// CityHash.city_hash_64_utf16_to_uint32; empty string -> 0.
pub fn city_hash_utf16_to_uint32(s: &str) -> u32 {
    if s.is_empty() {
        return 0;
    }
    let data: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let h = city::city_hash_64(&data);
    ((h & 0xffffffff) as u32).wrapping_add(((h >> 32) as u32).wrapping_mul(23))
}

// ---------- read / write ----------

impl LocresFile {
    pub fn read_bytes(data: &[u8]) -> GtResult<LocresFile> {
        let mut br = Reader { data, pos: 0 };
        // read_header
        let head = br.read(16)?;
        let (version, offset) = if head == LOCRES_MAGIC {
            let v = br.uint8()?;
            let version = match v {
                0 => LocresVersion::Legacy,
                1 => LocresVersion::Compact,
                2 => LocresVersion::Optimized,
                3 => LocresVersion::CityHash,
                _ => return Err(GtError::new(format!("{v} is not a valid LocresVersion"))),
            };
            let offset = br.uint64()?;
            (version, Some(offset))
        } else {
            (LocresVersion::Legacy, None)
        };
        // read_strings
        let mut strings: Vec<String> = Vec::new();
        if version >= LocresVersion::Compact {
            br.set_pos(offset.unwrap_or(0))?;
            let string_count = br.uint32()?;
            for _ in 0..string_count {
                let string = br.fstring()?;
                if version >= LocresVersion::Optimized {
                    br.uint32()?;
                }
                strings.push(string);
            }
        }
        // read_keys
        if version == LocresVersion::Legacy {
            br.set_pos(0)?;
        }
        if version >= LocresVersion::Compact {
            br.set_pos(25)?;
        }
        if version >= LocresVersion::Optimized {
            br.uint32()?; // entrys_count, discarded
        }
        let namespace_count = br.uint32()?;
        let mut namespaces: IndexMap<String, LocresNamespace> = IndexMap::new();
        for _ in 0..namespace_count {
            if version >= LocresVersion::Optimized {
                br.uint32()?; // namespace hash, discarded
            }
            let name = br.fstring()?;
            let mut namespace = LocresNamespace {
                name: name.clone(),
                entries: IndexMap::new(),
            };
            let key_count = br.uint32()?;
            for _ in 0..key_count {
                if version >= LocresVersion::Optimized {
                    br.uint32()?; // key hash, discarded
                }
                let key = br.fstring()?;
                let hash = br.uint32()?;
                let translation = if version >= LocresVersion::Compact {
                    let index = br.uint32()? as usize;
                    match strings.get(index) {
                        Some(s) => s.clone(),
                        None => return Err(GtError::new("list index out of range")),
                    }
                } else {
                    br.fstring()?
                };
                namespace.entries.insert(
                    key.clone(),
                    LocresEntry {
                        key,
                        translation,
                        hash,
                    },
                );
            }
            // Duplicate namespace replaces wholesale, keeps first position.
            namespaces.insert(name, namespace);
        }
        Ok(LocresFile {
            version,
            namespaces,
        })
    }

    pub fn to_binary(&self) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        if self.version == LocresVersion::Legacy {
            out.extend_from_slice(&(self.namespaces.len() as u32).to_le_bytes());
            for ns in self.namespaces.values() {
                write_fstring(&mut out, &ns.name, true);
                out.extend_from_slice(&(ns.entries.len() as u32).to_le_bytes());
                for e in ns.entries.values() {
                    write_fstring(&mut out, &e.key, false);
                    out.extend_from_slice(&e.hash.to_le_bytes());
                    write_fstring(&mut out, &e.translation, false);
                }
            }
            return out;
        }
        // make_string_dict: first-occurrence order, usage counts
        let mut strings: IndexMap<&str, (u32, u32)> = IndexMap::new();
        for ns in self.namespaces.values() {
            for e in ns.entries.values() {
                match strings.get_mut(e.translation.as_str()) {
                    Some(slot) => slot.0 += 1,
                    None => {
                        let idx = strings.len() as u32;
                        strings.insert(e.translation.as_str(), (1, idx));
                    }
                }
            }
        }
        // write_header
        out.extend_from_slice(&LOCRES_MAGIC);
        out.push(self.version as u8);
        out.extend_from_slice(&[0u8; 8]);
        // write_keys
        let keys_count: usize = self.namespaces.values().map(|ns| ns.entries.len()).sum();
        if self.version >= LocresVersion::Optimized {
            out.extend_from_slice(&(keys_count as u32).to_le_bytes());
        }
        out.extend_from_slice(&(self.namespaces.len() as u32).to_le_bytes());
        for ns in self.namespaces.values() {
            match self.version {
                LocresVersion::CityHash => {
                    out.extend_from_slice(&city_hash_utf16_to_uint32(&ns.name).to_le_bytes())
                }
                LocresVersion::Optimized => {
                    out.extend_from_slice(&str_crc32(&ns.name).to_le_bytes())
                }
                _ => {}
            }
            write_fstring(&mut out, &ns.name, false);
            out.extend_from_slice(&(ns.entries.len() as u32).to_le_bytes());
            for e in ns.entries.values() {
                match self.version {
                    LocresVersion::CityHash => {
                        out.extend_from_slice(&city_hash_utf16_to_uint32(&e.key).to_le_bytes())
                    }
                    LocresVersion::Optimized => {
                        out.extend_from_slice(&str_crc32(&e.key).to_le_bytes())
                    }
                    _ => {}
                }
                write_fstring(&mut out, &e.key, false);
                out.extend_from_slice(&e.hash.to_le_bytes());
                out.extend_from_slice(&strings[e.translation.as_str()].1.to_le_bytes());
            }
        }
        // write_text
        let text_offset = out.len() as u64;
        out[17..25].copy_from_slice(&text_offset.to_le_bytes());
        out.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        for (string, (count, _)) in &strings {
            write_fstring(&mut out, string, false);
            if self.version >= LocresVersion::Optimized {
                out.extend_from_slice(&count.to_le_bytes());
            }
        }
        out
    }
}

fn read_locres(path: &Path) -> GtResult<LocresFile> {
    let path = py_path(path);
    let result = (|| -> GtResult<LocresFile> {
        // BinReader(path): open + mmap; empty file cannot mmap.
        let data = std::fs::read(&path).map_err(|e| GtError::new(py_os_error(&e, Some(&path))))?;
        if data.is_empty() {
            return Err(GtError::new("cannot mmap an empty file"));
        }
        LocresFile::read_bytes(&data)
    })();
    result.map_err(|exc| {
        GtError::new(format!(
            "{}: .locres rusak atau format tidak dikenal ({})",
            path.display(),
            exc.0
        ))
    })
}

pub fn extract(path: &Path) -> GtResult<Vec<Unit>> {
    let path = py_path(path);
    let locres = read_locres(&path)?;
    let mut units = Vec::new();
    for ns in locres.namespaces.values() {
        for e in ns.entries.values() {
            let mut unit = Unit::new(format!("{}::{}", ns.name, e.key), e.translation.clone());
            unit.kind = "locres".into();
            units.push(unit);
        }
    }
    Ok(units)
}

pub fn apply(source: &Path, translations: &StrMap, out: &Path) -> GtResult<usize> {
    let source = py_path(source);
    let mut locres = read_locres(&source)?;
    let mut changed = 0usize;
    for ns in locres.namespaces.values_mut() {
        for e in ns.entries.values_mut() {
            if let Some(text) = translations.get(&format!("{}::{}", ns.name, e.key)) {
                if !text.is_empty() && *text != e.translation {
                    e.translation = text.clone();
                    changed += 1;
                }
            }
        }
    }
    let out = py_path(out);
    mkdir_parent(&out)?;
    // locres.write(str(out)): direct write, no temp/verify.
    let data = locres.to_binary();
    std::fs::write(&out, &data).map_err(|e| GtError::new(py_os_error(&e, Some(&out))))?;
    Ok(changed)
}

pub struct LocresAdapter;
impl Adapter for LocresAdapter {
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

    fn sample(version: LocresVersion) -> LocresFile {
        let mut namespaces = IndexMap::new();
        for (name, entries) in [
            ("", vec![("k1", "Hello", 111u32), ("k2", "World", 222)]),
            ("UI", vec![("k3", "Hello", 333)]),
        ] {
            let mut map = IndexMap::new();
            for (key, translation, hash) in entries {
                map.insert(
                    key.to_string(),
                    LocresEntry {
                        key: key.into(),
                        translation: translation.into(),
                        hash,
                    },
                );
            }
            namespaces.insert(
                name.to_string(),
                LocresNamespace {
                    name: name.into(),
                    entries: map,
                },
            );
        }
        LocresFile {
            version,
            namespaces,
        }
    }

    #[test]
    fn roundtrip_all_versions() {
        for version in [
            LocresVersion::Legacy,
            LocresVersion::Compact,
            LocresVersion::Optimized,
            LocresVersion::CityHash,
        ] {
            let bytes = sample(version).to_binary();
            let back = LocresFile::read_bytes(&bytes).unwrap();
            assert_eq!(back.version, version);
            assert_eq!(back.to_binary(), bytes);
            assert_eq!(back.namespaces[""].entries["k1"].hash, 111);
        }
    }

    #[test]
    fn hash_vectors() {
        // Cross-checked against pylocres in differential tests.
        assert_eq!(city_hash_utf16_to_uint32(""), 0);
        assert_eq!(str_crc32(""), 0);
    }
}
