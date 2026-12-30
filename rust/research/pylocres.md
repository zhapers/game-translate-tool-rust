# pylocres → Rust replacement research

Date: 2026-12-30. Scope: Wave 1 port of `gt/` + `gt/adapters/`, CLI-only,
byte-for-byte outputs vs the Python implementation (not vs the original game
file — the Python adapter is already a semantic rebuild; see README table:
"Semantic rebuild; file version retained, byte identity is not guaranteed").

Sources are primary only: pylocres 0.2's own code (installed copy in
`.venv/lib/*/site-packages/pylocres/`, matching the pinned
`pylocres==0.2` in `requirements.in:6`; PyPI release 0.2 uploaded
2026-06-17, MIT — https://pypi.org/project/pylocres/ , repo
https://github.com/stas96111/pylocres.git ), and docs.rs/crates.io for the
Rust candidate. No GitHub MCP used.

## Recommendation (up front)

**Hand-roll the reader/writer in Rust** (~250–400 lines), porting pylocres
0.2's `locres.py` (272 lines) + `file_io.py` FString (26 lines) +
`crc_hash.py` `str_crc32` + `city_hash.py` CityHash64 (262 lines) semantics
exactly, with a bytes-in/bytes-out API. Optionally use small helper crates
(`cityhasher`, `crc32fast`, `indexmap`) **only after** recorded vectors prove
they match pylocres; the CRC and CityHash folds are trivial to implement
directly and safer to own.

Do **not** adopt the one existing locres crate (`locres-rs`) as-is: it is
path-only (no bytes API, which `gt/sniff.py` needs), its CRC32 diverges from
pylocres for non-ASCII namespace/key strings, its string reader is strict
where pylocres is lossy (`errors="replace"`), and it is low-maintenance /
low-download. Its layout otherwise matches pylocres, so it is a useful
cross-check, not a dependency. Details below.

## 1. Usage inventory in this codebase

Only two production call sites. `gt/unreal.py` does **not** use pylocres
(it shells out to repak for `.pak` handling).

### `gt/adapters/locres.py` (69 lines, whole adapter)

- `from pylocres import LocresFile` — `gt/adapters/locres.py:7`
- `_read(path)`: `LocresFile()` then `locres.read(str(path))`
  (`gt/adapters/locres.py:25-28`); any exception is wrapped as
  `ValueError(f"{path}: .locres rusak atau format tidak dikenal ({exc})")`
  (`gt/adapters/locres.py:29-30`). The embedded `{exc}` text therefore
  leaks pylocres/binsl error messages into CLI-visible output — pin or
  consciously change (see §5).
- `extract(path)`: iterates `for ns in _read(path): for e in ns`,
  `Unit(uid=f"{ns.name}::{e.key}", source=e.translation, kind="locres")`
  (`gt/adapters/locres.py:34-40`). Iteration order = file order.
- `apply(source, translations, out)`: re-reads, and for each entry looks up
  `translations.get(f"{ns.name}::{e.key}")`; replaces `e.translation` only
  `if text and text != e.translation` (empty translation and unknown uid
  are ignored, unchanged text not counted), then `locres.write(str(out))`
  and returns the changed count (`gt/adapters/locres.py:43-56`).
  `e.hash` (source-string hash) is **never recomputed** — preserved
  verbatim from the source file. Version is never set explicitly, so the
  version detected on read is the version written.
- `scan(root)`: `*.locres` rglob with skip-dirs, sorted
  (`gt/adapters/locres.py:15-22`) — no pylocres involvement.
- Adapter id `"locres"`, alias `"unreal_locres"` in
  `gt/adapters/base.py:51-54`.

### `gt/sniff.py`

- `LOCRES_MAGIC = bytes.fromhex("0e147475674a03fc4a15909dc3377f1b")`
  (`gt/sniff.py:19`); `detect()` returns `"locres"` iff head starts with
  the magic and `total_size >= 17` (`gt/sniff.py:25-26`). Consequence:
  **Legacy (v0) files have no magic and are never sniff-detected**; they
  are only reached via the `.locres` extension / explicit adapter.
- `sample_unit("locres", ...)`: `from pylocres import LocresFile;
  resource.read(data)` where `data: bytes` (`gt/sniff.py:139-143`), then
  collects `entry.translation` for all namespaces/entries. Any exception →
  `([], 0, {})` (`gt/sniff.py:163-165`). This is the call site that
  requires a **bytes API**, not just paths.

### Non-production usage

- `scripts/selfcheck.py:1508-1587` (`check_locres`): the only place using
  `Entry`, `Namespace`, `LocresVersion`, `lf.version = ...`, `lf.add(...)`,
  `ns.add(...)`, `e.hash`. Builds synthetic CityHash (v3) and Legacy (v0)
  files (namespaces `""` and `"UI"`, keys `k1/k2/k3`, hashes 111/222/333/444),
  asserts extract uids/sources, apply changed-count = 2 (empty + unknown
  ignored), version and entry hashes unchanged after apply, junk bytes →
  `ValueError` containing "locres". **Semantic assertions only — no byte
  comparison.**
- `tests/`: **no `.locres` fixture exists at all** (`tests/fixtures/` holds
  only `kcd/sample_xml.pak` and `larian/loca_mini.xml`; note the 2 missing
  larian `.loca` fixtures are a separate gap). Locres appears in tests only
  as: magic-byte detect case (`tests/test_sniff.py:16`), corrupt-sample
  case (`tests/test_sniff.py:52`), containment filename list
  (`tests/test_apply_containment.py:108-111`), fake-locres member in a
  vendor archive fixture (`tests/test_archive_build.py:64-69`), and path
  strings (`tests/test_triage.py:25`).
- Not used anywhere: `LocmetaFile`/`.locmeta`, `entry_hash`, pylocres CLI,
  CSV/PO conversion. The Rust port does not need locmeta.

Dependency footprint being removed: `pylocres==0.2` (`requirements.in:6`),
which pulls `binsl==0.1.2`, `click>=8.2`, `polib>=1.2` (pylocres 0.2
dist-info `Requires-Dist`; https://pypi.org/project/pylocres/ ).

## 2. `.locres` format as pylocres 0.2 implements it

pylocres claims support for "all known versions of Locres, including the
latest" (https://pypi.org/project/pylocres/ ). Its code
(`.venv/.../pylocres/locres.py`, `file_io.py`, `crc_hash.py`,
`city_hash.py`) defines exactly four versions
(`locres.py:14-18`): `Legacy=0, Compact=1, Optimized=2, CityHash=3`.
New `LocresFile()` defaults to CityHash (`locres.py:63`); `read()` sets
`version` from the file, so read-modify-write preserves version.

All integers little-endian (binsl `BinReader`/`BinWriter` default
`Endian.LITTLE`).

### Header / version detection (`locres.py:112-118`)

- Read 16 bytes. If equal to `LOCRES_MAGIC`
  `0e 14 74 75 67 4a 03 fc 4a 15 90 9d c3 37 7f 1b` (`locres.py:11`):
  version = next **u8** (`LocresVersion(BR.uint8())` — values >3 raise
  `ValueError`), then string-table offset = **u64** at byte 17.
  Body starts at byte 25 (`locres.py:133-134` seeks to 25).
- Else: Legacy (v0), body starts at byte 0 (`locres.py:130-131`).
  Note: binsl `read(16)` raises `EOFError` if the file is <16 bytes, so
  even a tiny valid Legacy file (<16 B) fails to read in pylocres.
  Magic + version byte `0` is a degenerate case: version becomes Legacy
  but the offset is still consumed, then `read_keys` seeks to 0 and parses
  the magic itself as a namespace count — garbage/error, not a real format.

### Body layout

Common: `namespace_count: u32`, then per namespace: [ns hash], name
FString, `key_count: u32`, per entry: [key hash], key FString,
`source_hash: u32`, then translation (inline FString for v0, u32
string-table index for v1+). Source: `locres.py:129-165` (read),
`locres.py:216-268` (write).

| | v0 Legacy | v1 Compact | v2 Optimized | v3 CityHash |
|---|---|---|---|---|
| Magic+ver+offset header | no | yes | yes | yes |
| String table at offset (dedup) | no, inline | yes | yes | yes |
| Total entry count u32 before ns count | no | no | yes | yes |
| Namespace hash u32 / key hash u32 | no | no | CRC32 variant | CityHash fold |
| Usage count u32 after each table string | n/a | no | yes | yes |
| Namespace name encoding on write | forced UTF-16LE | ASCII-or-UTF16 | ASCII-or-UTF16 | ASCII-or-UTF16 |

String table (v1+): at header offset, `string_count: u32`, then each
string as FString (+ `reference_count: u32` for v2+, read and discarded,
`locres.py:119-127`). On write, the table is rebuilt from scratch:
deduplicated by translation text, **first-occurrence order** across
namespace/entry iteration, usage count = number of referencing entries,
index assigned in that order (`locres.py:198-214`, `245-257`); header
offset backpatched at byte 17 (`locres.py:246-248`). Unused strings in the
source table are dropped; source table order is not preserved.

### FString encoding (`file_io.py:3-27`)

- Read: `length: i32`. `>0`: read `length` bytes, decode **ASCII with
  `errors="replace"`**, strip all trailing `\0`. `<0`: read `-length*2`
  bytes, decode **UTF-16LE with `errors="replace"`**, strip trailing
  `\0`. `=0`: empty string, no bytes follow.
- Write: append `\0` first. If not forced-unicode and the result
  `.isascii()`: write `u32 len` (chars incl. NUL) + ASCII bytes. Else:
  write `i32 -(utf16_units incl. NUL)` + UTF-16LE bytes.
  So empty string writes as length `1` + `\0` normally, but as `-1` +
  `00 00` when forced unicode (Legacy namespace names,
  `locres.py:263` — even for ASCII/empty names).
- Lengths are in bytes (ASCII branch) / UTF-16 code units (unicode
  branch, astral chars = surrogate pair = 2 units), always including the
  NUL terminator. There is no UTF-8 branch: any non-ASCII → UTF-16LE.

### Hashes

- Entry `source_hash`: stored u32 in every version, read/written verbatim
  (`locres.py:154, 242, 267`). pylocres only computes it if you construct
  `Entry(..., is_hash=False)` (then CRC32 variant, `locres.py:24`) or call
  `entry_hash()` (CityHash fold, `locres.py:271-272`). **gt never computes
  it** — port must preserve, not recompute.
- Namespace/key hashes (v2/v3 only): read and **discarded**
  (`locres.py:143, 151`), recomputed on write. These must match pylocres
  byte-for-byte:
  - v2 `str_crc32` (`crc_hash.py:51-62` in the sdist layout; installed
    copy lines 77-88): standard CRC32 table (poly `0xEDB88320`), init/final
    `~CRC & 0xFFFFFFFF`, but fed **4 bytes per Python character**: the
    little-endian bytes of `ord(ch)`. For ASCII that's `[b,0,0,0]`; for
    BMP non-ASCII e.g. `é` it's `[0xE9,0x00,0x00,0x00]`; for astral
    characters it's the 4-byte LE of the code point (surrogate pairs are
    *not* split — Python iterates code points).
  - v3 `CityHash.city_hash_64_utf16_to_uint32` (`city_hash.py:204-211`):
    empty string → `0`; else CityHash64 over the UTF-16LE bytes (no NUL),
    folded: `(h & 0xFFFFFFFF) + ((h >> 32) * 23)`, truncated to u32.
    `city_hash.py` is a port of Google CityHash64 (length dispatch
    0–16 / 17–32 / 33–64 / >64 bytes of UTF-16LE data,
    `city_hash.py:214-262`).

### Ordering / duplicates

Namespaces and entries are Python dicts keyed by name/key
(`locres.py:32, 64`): insertion order preserved on write. Duplicate
namespace name on read: later namespace **replaces** the earlier one
wholesale (its entries are lost), keeping the first position
(`locres.py:145-146` + dict assignment `locres.py:88`). Duplicate key in a
namespace: later entry replaces earlier, first position kept
(`locres.py:54-55`). Extract therefore never emits duplicate uids from one
file.

## 3. Rust candidates

Searches run: `crates.io locres`, `"locres" site:crates.io`,
`"locres" site:docs.rs`, `locres-rs crate`, `Unreal Engine locres Rust
crate`, `crates.io unreal localization locmeta`. Exactly **one** crate
handles `.locres`:

### `locres-rs` (lib name `locres_rs`)

- "Library for handling `locmeta` and `locres` files", modules
  `error/locio/locmeta/locres` (https://docs.rs/locres-rs/latest/locres_rs/ ).
- Version **1.0.1**, bin+lib, keywords cli-parser/localization/unreal/parser
  (https://lib.rs/internationalization ). crates.io keyword listing
  (crawled 2026-10-28): 362 all-time / 272 recent downloads, "Updated:
  8 months ago" (https://crates.io/keywords/localization?page=8 ) —
  low adoption, slow maintenance; treat as effectively unmaintained for
  planning purposes. License/repository not verified from primary pages
  reached in this research — check before any adoption.
- Coverage: `LocresVer::{Legacy=0, Compact=1, Optimized=2, CityHash=3}`
  (https://docs.rs/locres-rs/latest/locres_rs/locres/enum.LocresVer.html ),
  `Locres { version, namespaces: IndexMap<String, LocresNamespace> }`,
  entries `IndexMap` — insertion order preserved, duplicate insert
  replaces (https://docs.rs/locres-rs/latest/locres_rs/locres/struct.Locres.html ).
- Source read in full:
  https://docs.rs/locres-rs/latest/src/locres_rs/locres.rs.html#15-20 and
  https://docs.rs/locres-rs/latest/src/locres_rs/locio.rs.html#1-115 .
  Layout matches pylocres: same magic, u8 version, u64 offset at 17, body
  at 25, v2+ entry count + ns/key hashes + usage counts, first-occurrence
  string-table dedup with usage counts, Legacy namespace name forced
  UTF-16 (`write_string(&namespace.name, true)`), empty CityHash → 0,
  same CityHash fold `(h as u32) + ((h>>32) as u32)*23` over UTF-16LE via
  the `cityhasher` crate. Deps seen in source: `crc32fast`, `indexmap`,
  `serde`, `cityhasher`.
- **Divergences from pylocres (byte/semantic traps):**
  1. **Path-only API**: `pub fn read(path: &str)`, `pub fn write(path: &str, …)`
     — no bytes/Cursor/`to_binary`. `gt/sniff.py:140-143` needs bytes;
     adopting means temp files or forking.
  2. **CRC32 wrong for non-ASCII**: `hash_crc32` feeds `[b,0,0,0]` per
     **UTF-8 byte** of the string, where pylocres feeds 4-byte LE of
     `ord(ch)` per **code point**. Identical for pure ASCII (the common
     case: UUID keys, ASCII namespaces), different bytes for any
     non-ASCII namespace/key in a v2 file.
  3. **Strict string decode**: positive-length strings decoded as UTF-8
     with error on invalid (pylocres: ASCII `errors="replace"` — note
     locres-rs would *accept and preserve* UTF-8 bytes pylocres mangles
     to U+FFFD, and *reject* bytes pylocres replaces); UTF-16 decode
     strict (pylocres: `errors="replace"`, lone surrogates → U+FFFD).
     Affects extract output and sniff accept/reject on corrupt files.
  4. Short-file behaviour differs in error type only: `read_all(16)`
     errors on <16-byte files (pylocres also errors, via binsl EOFError) —
     parity of outcome, different message.
  5. Robustness: `Vec::with_capacity(string_count/namespace_count)` from
     untrusted u32 counts (huge allocation attempt), `(-length)` on
     `i32::MIN` length overflow, `count*2` overflow — panics/aborts on
     crafted files where pylocres raises a catchable exception. gt treats
     parse failure as data (`sniff` swallows, adapter wraps), so panics
     are a behavioural regression.
  6. `write` truncates/creates the output file up front and relies on
     `BufWriter` drop-flush (flush errors ignored); Legacy path returns
     without explicit flush.

No other locres/Unreal-localization crate surfaced on crates.io/docs.rs.
General-purpose helpers relevant to a hand-roll: `cityhasher` (used by
locres-rs for CityHash64 — verify against pylocres vectors before trusting),
`crc32fast` (standard CRC32; only correct here if fed pylocres's exact
4-bytes-per-code-point stream), `indexmap` (insertion-ordered map matching
Python dict semantics). Avoid C-binding CityHash crates (`cityhash-sys`
etc. — https://docs.rs/cityhash-sys/latest/cityhash_sys/ ) for a Windows
CLI build; CityHash64 is ~200 lines of pure Rust to port from pylocres's
MIT-licensed `city_hash.py` (https://pypi.org/project/pylocres/ ).

## 4. Semantic traps for byte-for-byte output

1. **Version is sticky**: write the version read (v0–v3), never upgrade to
   CityHash. Default-CityHash only matters for newly created files, which
   gt never creates.
2. **Legacy has no magic** and sniff can't detect it; adapter-by-extension
   must still parse it. Legacy namespace names are forced UTF-16LE
   (including empty name → `-1, 00 00`); keys/translations ASCII-or-UTF16.
3. **FString write choice**: ASCII-only (after appending NUL) → positive
   length; any non-ASCII → UTF-16LE negative length. Empty → `1, 00`
   (or `-1, 00 00` forced). No UTF-8 ever. Indonesian translations are
   mostly ASCII, but names/loanwords with `é` etc. flip the whole string
   to UTF-16LE.
4. **FString read lossiness**: trailing NULs all stripped; ASCII branch
   replaces bytes ≥0x80 with U+FFFD; UTF-16 branch replaces lone
   surrogates. Interior NULs survive read, then affect `isascii`/length
   on write. Rust `String` cannot hold lone surrogates — replicate the
   replacement, don't error.
5. **Hashes recomputed only for ns/key (v2 CRC code-point variant, v3
   CityHash UTF-16LE fold, empty → 0)**; entry source hash preserved
   verbatim even when translation changes. Getting CRC "standard" (UTF-8
   bytes, or UTF-16 units) produces different v2 bytes for non-ASCII
   names/keys while passing all ASCII tests.
6. **String-table rebuild**: first-occurrence order, dedup, usage counts
   (v2+), unused source strings dropped, indices reassigned. A no-change
   `apply` is therefore **not** byte-identical to the source file in
   general — byte-for-byte means identical to *pylocres's output*.
7. **Ordering & duplicates**: file order for namespaces/entries;
   duplicate ns replaces wholesale, duplicate key replaces, both keep
   first position. Sorting anything breaks bytes.
8. **Empty entries**: empty translation is a real string-table entry
   (v1+) / inline `1,00` (v0); but `apply` ignores empty *replacement*
   text, so a translation can never be blanked via gt. Empty namespace
   name (`::key` uid) and empty key are representable.
9. **Counts**: v2+ total entry count = sum over namespaces *after*
   duplicate collapse; namespace/key counts likewise post-collapse.
10. **Error surface**: adapter error embeds pylocres/binsl exception text
    (`gt/adapters/locres.py:30`); sniff collapses all errors to
    `([], 0, {})`. Decide explicitly whether Rust error strings must match
    (recorded CLI cases may pin them) — they won't match by accident.
11. **Corrupt-input parity**: version byte >3, offset beyond EOF, string
    index out of range (pylocres: `IndexError`), truncated strings,
    huge counts, `i32::MIN` length, <16-byte file, magic+version-0.
    Python raises catchable exceptions for all of these; Rust must return
    errors, never panic/abort/OOM-allocate on untrusted counts.
12. **CityHash length boundaries**: hash input is UTF-16LE bytes, so
    dispatch boundaries (16/32/64 bytes) hit at 8/16/32 *characters*;
    long namespace/key strings exercise the >64-byte loop. Port the
    algorithm, don't approximate.

## 5. Recorded cases / fixtures that must pin this down

There are currently **zero** `.locres` fixtures; selfcheck builds two
versions in a temp dir and asserts semantics only. Before/with Wave 1,
record oracle cases generated by pylocres 0.2 (Python) — input bytes,
extract output, apply output bytes (hash), changed count, error outcome:

- **All four versions** v0/v1/v2/v3 of the same logical content
  (selfcheck's `""`+`"UI"` namespaces), extract + apply-with-changes +
  apply-no-change, byte-compared. v1/v2 are currently untested anywhere.
- Empty namespace name, empty key, empty translation, empty namespace
  (0 entries), empty file content (0 namespaces) per version.
- Duplicate translations (dedup + usage count ≥2), duplicate key,
  duplicate namespace name (wholesale replacement), source string table
  with unused + out-of-order strings (rebuild normalization).
- Non-ASCII: BMP (`é`, CJK) and astral (emoji) in namespace, key, and
  translation, per version — this is what separates pylocres CRC from
  locres-rs/standard CRC and exercises surrogate pairs.
- Hash vectors: ns/key strings of length 0,1,7,8,9,16,17,32,33,64,65+
  chars for v2 (CRC) and v3 (CityHash), incl. non-ASCII; entry
  `source_hash` extremes `0` and `0xFFFFFFFF` preserved through apply.
- Apply semantics: empty replacement ignored, unknown uid ignored,
  identical text not counted, translation flipped ASCII→non-ASCII and
  back (encoding branch change).
- Corrupt inputs: junk (selfcheck's), truncated at each field boundary,
  version byte 4/255, magic+version 0, offset 0 / beyond EOF / into the
  middle of keys, string index out of range, huge counts, `i32::MIN`
  and other negative FString lengths, positive-length string with
  ≥0x80 bytes, UTF-16 lone surrogate, trailing/interior NULs,
  <16-byte Legacy file, empty file. Pin extract error type/message and
  sniff `([], 0, {})` outcome for each.
- Sniff: Legacy bytes via `sample_unit("locres", …)` (parses despite no
  magic), magic-only header (`detect` true, `sample_unit` fails).

If `cityhasher`/`crc32fast` are used instead of porting the hash code,
the hash-vector cases above are the gate; if any vector differs, port
`city_hash.py`/`crc_hash.py` directly (MIT, https://pypi.org/project/pylocres/ ).

## 6. Bottom line for Wave 1

Hand-roll `locres` module: bytes API (`read(&[u8])`, `write() -> Vec<u8>`)
plus path wrappers in the adapter; `Vec<(String, Vec<Entry>)>` or
`IndexMap` preserving order and replace-on-duplicate; pylocres-exact
FString, CRC, and CityHash; errors as values. Estimated size comparable
to pylocres's own 272+26+62+262 lines, minus locmeta/CLI/CSV/PO. Use
`locres-rs` source only as a layout cross-check
(https://docs.rs/locres-rs/latest/src/locres_rs/locres.rs.html#15-20 ).
