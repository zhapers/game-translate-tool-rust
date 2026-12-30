# polib replacement in Rust — research

Scope: Wave 1 port of `gt/` + `gt/adapters/`, CLI-only, byte-for-byte file
outputs. Python pin: `polib==1.2.0` (`requirements.in:1`). Research only;
nothing installed, no project code modified. External claims cite primary
sources (polib's own docs/code/changelog, docs.rs, crates.io, project sites).

**Caveat on polib source version:** polib's published API docs/source on
Read the Docs are for 1.0.2
(https://polib.readthedocs.io/en/1.0.2/api.html ,
https://polib.readthedocs.io/en/1.0.2/_modules/polib.html#POFile), while the
project pins 1.2.0 (2023-02-23, per polib's own changelog:
https://raw.githubusercontent.com/izimobil/polib/master/CHANGELOG ). The
1.2.0 changelog lists behavior changes vs older versions that matter here:
escape/unescape of `\v`, `\b`, `\f`; empty previous values saved properly;
fixed relative ordering of comments and translator comments; fuzzy property
setter. 1.1.1 added stripping a UTF-16 BOM (U+FEFF). So the 1.0.2 source
below describes the *shape* of the algorithms, but recorded cases must be
generated against **1.2.0 exactly** — several details (comment order,
previous-value emptiness, header emission) changed between 1.0.2 and 1.2.0.

## 1. Usage inventory in this codebase (`gt/` + `gt/adapters/`)

The directly-used API surface is very small. No `wrapwidth`, `encoding`,
`check_for_duplicates`, `merge`, `find`, `translated()`, `percent_translated`,
MO functions, or `escape`/`unescape` are used anywhere in `gt/`.

### Entry points

| API | Where |
|---|---|
| `polib.pofile(str(path))` — parse from path, encoding auto-detected | `gt/po.py:103`, `gt/po.py:273`, `gt/apply_edits.py:167`, `gt/review.py:112`, `gt/translate.py:80`, `gt/project.py:256`, `gt/adapters/po_native.py:47,65,73,108` |
| `polib.pofile(content_str)` — parse from string | `gt/export.py:23` (after `detect_encoding`), `gt/sniff.py:138` (after `decode("utf-8-sig")`) |
| `polib.detect_encoding(snapshot)` | `gt/export.py:23` only |
| `polib.POFile()` + `.metadata = {...}` + `.append(entry)` | `gt/po.py:78-95` (`write_po`, the canonical working-PO writer) |
| `polib.POEntry(msgid=, msgctxt=, msgstr=)` | `gt/po.py:88-92` only |
| `po.save(path)` (via `save_po_atomic` → `_replace_atomic(path, po.save)`) | `gt/po.py:146-149`; callers `gt/po.py:97`, `gt/review.py:317`, `gt/translate.py:252` |
| `po.save(tmp)` direct | `gt/apply_edits.py:256`, `gt/adapters/po_native.py:104` |
| Iteration `for entry in po`, `len(po)` | everywhere; `gt/translate.py:84` (`total=len(po)`) |

### Attributes read / written

- `entry.msgctxt` — the uid. Read in every module (e.g. `gt/po.py:109-119`,
  `gt/review.py:117,130,352-355`, `gt/translate.py:91`, `gt/export.py:30`,
  `gt/adapters/po_native.py:38`). Falsy (`None` or `""`) means "no uid".
- `entry.msgid` — source text (`gt/po.py:284,293,297`, `gt/review.py:127`,
  `gt/export.py:39`, `gt/status.py:13`, `gt/sniff.py:138`,
  `gt/adapters/po_native.py:36,57`).
- `entry.msgstr` — read (`gt/po.py:115,119,297`, `gt/export.py:40`,
  `gt/status.py:17`, `gt/adapters/po_native.py:68,108`) and **assigned** in
  the three mutation paths: `gt/apply_edits.py:245`, `gt/review.py:309`,
  `gt/translate.py:122,217`, `gt/adapters/po_native.py:91`.
- `entry.msgid_plural` — truthiness only, to skip/reject plural entries:
  `gt/adapters/po_native.py:54,84`. `msgstr_plural` is never touched.
- `entry.flags` — list membership for `"no-translate"` and `"fuzzy"`
  (`gt/po.py:94,113,117`, `gt/status.py:15,19`, `gt/review.py:133,146,198,282`,
  `gt/export.py:41`, `gt/translate.py:102`), `flags.append("no-translate")`
  (`gt/po.py:94`), `flags.remove("fuzzy")` after a successful edit
  (`gt/apply_edits.py:246-247`, `gt/review.py:310-311`,
  `gt/adapters/po_native.py:92-93`). Note: `translate.py` does **not** remove
  `fuzzy`. `list(entry.flags)` is exported to JSON (`gt/export.py:41`,
  `gt/review.py:133`), so flag *order and duplicates* are observable output.
- `entry.obsolete` — skipped everywhere (`gt/po.py:107,279`,
  `gt/review.py:115,142,159,191,352`, `gt/translate.py:89`,
  `gt/export.py:28`, `gt/apply_edits.py:171`,
  `gt/adapters/po_native.py:36`).
- `po.metadata.get("Language") or "id"` — the only metadata key read
  (`gt/po.py:274`, `gt/review.py:164,241,319`, `gt/translate.py:81`,
  `gt/export.py:54`, `gt/apply_edits.py:154,168`, `gt/project.py:256`).
- `po.metadata = {6 keys}` written once in `write_po` (`gt/po.py:79-86`):
  `Project-Id-Version: gt`, `Language`, `MIME-Version: 1.0`,
  `Content-Type: text/plain; charset=UTF-8`,
  `Content-Transfer-Encoding: 8bit`, `Plural-Forms` (from the local
  `PLURAL_FORMS` table, `gt/po.py:20-44` — polib never evaluates it).

### The implicit, load-bearing usage: whole-file round-trip

The critical dependency is not the attribute reads — it is that three
mutation paths parse a PO, change only `msgstr`/`flags` on some entries, and
`po.save()` the **entire file**: `gt/apply_edits.py:167,245-256`,
`gt/review.py:112,309-317`, `gt/translate.py:80,122,252`, and
`gt/adapters/po_native.py:73,91-104` (foreign `.po`/`.pot` from a game).
Everything polib parsed but the code never looks at — translator comments
(`#`), extracted comments (`#.`), occurrences (`#:`), previous-msgid lines
(`#|`), unknown flags, unknown metadata keys, header comments, obsolete
entries, plural forms, entry order, file encoding — is silently preserved
*as polib re-renders it*, not as the original bytes. Byte-for-byte parity
therefore means replicating polib's parser **and** its renderer, including
its normalizations and bugs, for arbitrary input PO files (working PO
produced by `write_po`, plus foreign PO/POT via `po_native`).

Two distinct write shapes must both match:

1. **Fresh canonical PO** (`write_po`): empty header, 6 metadata keys,
   entries with only `msgctxt`/`msgid`/`msgstr` (+ optional `no-translate`
   flag), UTF-8.
2. **Round-tripped PO** (mutate + save): full-fidelity re-render of whatever
   was parsed, in the file's detected encoding.

## 2. What polib actually does (the behavior to replicate)

From polib's own source (1.0.2 rendering; see version caveat above)
https://polib.readthedocs.io/en/1.0.2/_modules/polib.html#POFile and API docs
https://polib.readthedocs.io/en/1.0.2/api.html :

- `pofile(arg)`: if `arg` is an existing path it reads that file, otherwise
  treats `arg` as file *content*. `wrapwidth` defaults to 78, `encoding`
  defaults to auto-detection, `check_for_duplicates` defaults to `False`
  (https://polib.readthedocs.io/en/1.0.2/api.html). This codebase always
  uses the defaults.
- `detect_encoding`: regex-searches for the first
  `Content-Type: ... charset=<name>` anywhere in the file/content; if the
  charset is a valid Python codec name it wins, else `utf-8`
  (source, `detect_encoding`). `save()` writes with
  `codecs.open(fpath, 'w', self.encoding)` — i.e. a parsed ISO-8859-15 file
  is written back as ISO-8859-15, and text mode means `\n` becomes `\r\n`
  on Windows. A fresh `POFile()` has encoding `utf-8`.
- Metadata: the first entry with `msgid == ""` is removed from the entry
  list and its `msgstr` parsed as `Key: Value` lines into a dict (value
  stripped; a line without `:` is appended to the previous value with
  `\n`; duplicate keys: last wins). Its flags become `metadata_is_fuzzy`.
  On save, metadata is re-emitted as a synthetic `msgid ""` entry, keys in
  polib's fixed `ordered_metadata` order (known keys first in a hardcoded
  sequence, remaining keys alphabetically), `#, fuzzy` first if
  `metadata_is_fuzzy`. For the 6 keys `write_po` sets, the emitted order is
  `Project-Id-Version`, `Language`, `MIME-Version`, `Content-Type`,
  `Content-Transfer-Encoding`, `Plural-Forms` under both the old and new
  known-key orderings — but foreign files with e.g. `Report-Msgid-Bugs-To`,
  `X-*` keys, or no `Language` exercise the full ordering rule.
- Header comments (translator comments before the metadata entry) are kept
  as `po.header` and re-emitted as `# <line>` (or `#<line>` if the line
  starts with `,` or `:`). In the 1.0.2 source an empty header still emits
  one `# ` line; whether 1.2.0 does this for `write_po` output must be
  pinned by a recorded case (see §5).
- Entry rendering order: comments, occurrences, flags, previous-* lines,
  then `msgctxt`, `msgid`, `msgid_plural`, `msgstr`/`msgstr[n]`. In 1.0.2
  extracted comment (`#.`) precedes translator comment (`#`); the 1.2.0
  changelog says relative comment ordering was *fixed*
  (https://raw.githubusercontent.com/izimobil/polib/master/CHANGELOG ), so
  1.2.0 order must be recorded, not assumed. Occurrences are space-joined
  `path:line` and wrapped with a hyphen-protection hack; flags are one
  `#, flag1, flag2` line, never wrapped; previous lines use `#| ` prefix
  (obsolete: `#~| ` in later versions).
- Obsolete entries are **moved to the end of the file** on save (non-obsolete
  first, then obsolete, relative order preserved within each group), rendered
  with `#~ ` prefix on `msgctxt`/`msgid`/`msgstr` lines. In 1.0.2 their
  comments/occurrences/flags are dropped entirely; 1.2.0 additionally
  preserves previous-* values for obsolete entries (changelog above).
  `len(po)` and iteration still include obsolete entries in parse order —
  only the rendering regroups them.
- Field wrapping (`_str_field`, wrapwidth 78): if the value contains a line
  break (`splitlines(True)` — this splits on `\n`, `\r`, `\v`, `\f`,
  `\x1c`–`\x1e`, `\x85`, `\u2028`, `\u2029`, not just `\n`), it is emitted as
  `field ""` plus one quoted continuation per segment, **unwrapped** however
  long each segment is. Otherwise, if `len(value) > 78 - (len(fieldname)+3)
  - len(plural_index) + count(special chars)`, the *escaped* value is wrapped
  with Python `textwrap` at width 76, `drop_whitespace=False`,
  `break_long_words=False` (hyphen breaking left at textwrap's default:
  on), then each chunk is unescaped and re-escaped. Length is counted in
  Unicode code points (`len`), not display width and not bytes. This is
  the single hardest behavior to match: it is Python-`textwrap` chunking
  semantics (whitespace chunks preserved, breaks after hyphens, long words
  overflow) applied to the escaped string.
- Escaping: only `\\`, `\t`, `\r`, `\n`, `\"` (plus `\v`, `\b`, `\f` in
  1.2.0 per its changelog) are escaped/unescaped. Unknown escapes (`\a`,
  `\x41`, `\101`) pass through untouched in both directions; other control
  characters are written raw.
- Plural: `msgstr_plural` is a dict keyed by index; on save indices are
  sorted and, if the dict is non-empty, the singular `msgstr` is **not**
  written even if set. The parser reads the index as a single character
  (`msgstr[10]` is misparsed). In this codebase a plural entry in the
  working PO can receive `entry.msgstr = target` via translate/review and
  the assignment is silently lost on save — parity requires reproducing
  that, not fixing it.
- `msgctxt`: `None` (absent) vs `""` (present but empty) are distinct;
  the writer emits `msgctxt ""` for the latter. `write_po` always sets
  `msgctxt=uid`, so an empty uid produces `msgctxt ""`.
- Parser leniency/errors: blank lines ignored; entries need no blank-line
  separator (a comment/`msgctxt`/`msgid` after `msgstr` starts a new
  entry); lines are stripped; unescaped `"` inside a string, unknown
  `#|` keywords, and unrecognized lines raise `IOError` with the line
  number. Flags are split on exactly `", "`; occurrences split on
  whitespace and `path:line` on the first `:` (non-numeric line is glued
  back onto the path). `#~|` lines are skipped. Duplicate entries are
  **not** checked (default off); the codebase does its own duplicate-uid
  checks (`gt/po.py:109-112`, `gt/review.py:119-121`,
  `gt/translate.py:92-95`, `gt/apply_edits.py:175-177`,
  `gt/adapters/po_native.py:39-40`).

## 3. Candidate crates

### 3.1 `rspolib` — explicit Rust port of Python polib

- Latest 0.2.0; the project's PyPI page shows 0.2.0 files uploaded
  2026-12-20 (https://pypi.org/project/rspolib/0.2.0/ ). Docs:
  https://docs.rs/crate/rspolib/latest/source/src/entry/mod.rs . It
  describes itself as "Port to Rust of the Python library polib" with
  `pofile(...)`, `POFile`, `POEntry`, `save()` mirroring the Python API
  (https://docs.rs/rspolib/0.1.0/x86_64-apple-darwin/rspolib/index.html).
- Model matches polib field-for-field: `POEntry { msgid, msgstr: Option,
  msgid_plural: Option, msgstr_plural: Vec, msgctxt: Option, obsolete,
  comment: Option, tcomment: Option, occurrences: Vec<(String,String)>,
  flags: Vec<String>, previous_msgid, previous_msgid_plural,
  previous_msgctxt, linenum }`
  (https://docs.rs/rspolib/latest/aarch64-unknown-linux-gnu/src/rspolib/entry/poentry.rs.html)
  and `POFile { entries, header: Option<String>, metadata: HashMap,
  metadata_is_fuzzy, options }`
  (https://docs.rs/rspolib/0.1.1/rspolib/struct.POFile.html). It advertises
  Unicode line-breaking formatting and correct empty-vs-absent field
  handling (index page above). Actively maintained (0.2.0 in Dec 2026;
  used by Slint's extractor, per the same docs.rs source listings).
- **Divergences from polib 1.2.0 that break byte-parity:**
  - Wrapping measures **display width** (`unicode_width`) of the escaped
    value plus field name, wrapping when `width + fieldname + 1 > 78`
    (entry/mod.rs source above), whereas polib counts code points with a
    different threshold (`len > 78 - (fieldname+3) + specials`). Even pure
    ASCII long lines wrap at different points / single-vs-multi-line
    boundary; CJK/emoji text (wide chars) diverges much more. Game text
    makes this likely, not theoretical.
  - Comment wrapping also uses display width and its own wrapper
    (poentry.rs source above).
  - `metadata` is a `HashMap`; emission order depends on its internal
    ordering logic, which must be verified against polib's
    `ordered_metadata` for unknown keys — not documented as identical.
  - No `detect_encoding` equivalent is documented; `pofile` takes a path
    or content string, i.e. UTF-8 in/out. A foreign PO in ISO-8859-1 /
    Shift_JIS / windows-1252 (plausible for game files via `po_native`)
    cannot round-trip byte-for-byte through it, and `gt/export.py:23`'s
    `detect_encoding` behavior has no counterpart.
  - `msgstr_plural: Vec` vs polib's sparse dict (e.g. only `msgstr[2]`
    present) and `Option` vs `""` for comment/tcomment/msgstr need a
    mapping layer; sparse/empty cases will differ unless handled.
  - Previous-* rendering in the source writes `previous_msgid_plural`
    with field name `msgid` (not `msgid_plural`) plus an extra blank line
    (poentry.rs source above) — a bug relative to polib, visible in
    round-tripped foreign files.

### 3.2 `polib` (Rust, BrettDong) — independent implementation

- Latest 0.3.0 on docs.rs (https://docs.rs/crate/polib/latest ): "A Rust
  library to read, manipulate and write GNU gettext translation data in
  `.po` format", `Catalog`/`Message` model, `po_file::parse`,
  `po_file::write_to_file`, MO compilation. Release date of 0.3.0 was not
  verified from a primary source in this pass; the crate is small and
  slow-moving (0.3.x line).
- **Structural mismatches:** metadata is a fixed struct
  (`project_id_version`, `pot_creation_date`, …, `language`,
  `plural_rules`) with no room for unknown keys like `Report-Msgid-Bugs-To`
  or `X-*` (https://docs.rs/polib/latest/polib/metadata/struct.CatalogMetadata.html);
  `Catalog::append` *replaces* an existing message with the same
  msgctxt/msgid/msgid_plural instead of appending a duplicate
  (https://docs.rs/polib/latest/polib/catalog/struct.Catalog.html) — the
  codebase relies on duplicates surviving parse so its own checks can
  fire. The writer
  (https://docs.rs/crate/polib/latest/source/src/po_file/po_file_writer.rs)
  always emits a header entry, wraps by splitting only on spaces with a
  77-column segment budget and a `field + escaped <= 78` single-line test,
  writes translator comments before extracted comments, and has **no
  obsolete (`#~`) or previous-* (`#|`) handling at all** in the writer.
  Not viable for byte-parity; also loses data.

### 3.3 `ferrocat-po` — actively developed catalog engine

- Current line is 4.x: its own upgrading guide instructs
  `ferrocat-po = "4"` and lockstep versions across the workspace crates
  (https://ferrocat.dev/guide/upgrading/ ); exact latest patch/date not
  verified from crates.io in this pass (a 3.0.1 page exists at
  https://crates.io/crates/ferrocat-po/3.0.1 ). Docs:
  https://docs.rs/ferrocat-po/latest/ferrocat_po/ — owned/borrowed parsers,
  byte-oriented **UTF-8** parser, `parse_po`/`stringify_po` with
  `SerializeOptions` (fold length configurable, `with_fold_length(0)`
  disables folding: https://ferrocat.dev/reference/api-overview/ ).
  `default-features = false` gives the low-level parser/serializer without
  the catalog layer (docs.rs page above).
- It is the most actively maintained and conformance-tested option — its
  conformance page lists `po-polib` cases covering comment ordering, BOM,
  wrapping, merge semantics (https://ferrocat.dev/quality/conformance/ ) —
  but it is a *canonicalizing* engine, not a polib clone: headerless files
  are normalized by emitting an explicit empty header (conformance page),
  the catalog layer sorts entries, `PoItem` has no previous-* fields, and
  its serializer's flag joining / obsolete-comment prefixing differ from
  polib's. UTF-8-only parsing also fails the non-UTF-8 round-trip.
  Adopting it means accepting output changes everywhere; only viable if
  byte-parity is relaxed for PO.

### 3.4 Excluded

- `include-po` (0.2.1): parse-only, generates Rust code from PO; no PO
  writer (https://docs.rs/crate/include-po/latest/source/src/lib.rs).
- `gettext` (0.4.0): MO-file runtime lookup only
  (https://docs.rs/gettext/0.4.0/gettext/ ).

## 4. Feature comparison (against what this codebase needs)

| Requirement | polib 1.2.0 (target) | rspolib 0.2.0 | polib (Rust) 0.3.0 | ferrocat-po 4.x |
|---|---|---|---|---|
| Parse PO/POT from path & string | yes / yes | yes / yes | path | string/bytes (UTF-8) |
| Write PO | yes | yes | yes | yes (`stringify_po`) |
| Wrap width 78, polib threshold + textwrap chunking | reference | width 78 but display-width, different threshold | space-split, 77 budget | configurable fold, own algorithm |
| Comments `#` / `#.` preserved + order | yes (1.2.0 order TBD by recording) | yes, tcomment first | yes, tcomment first | yes, own order |
| Occurrences `#:` | yes, wrapped, hyphen hack | yes, own wrapping | as raw `source` string | references, own rendering |
| Flags order/duplicates, `#, a, b` | preserved | preserved | set-like `MessageFlags` | preserved, join differs |
| Previous-* `#\|` / `#~\|` | yes | yes (plural field-name bug) | **no** | **no** (low-level) |
| Obsolete `#~`, regrouped to end | yes | obsolete flag yes; regrouping unverified | **no** | obsolete yes, own placement |
| Plural `msgid_plural`/`msgstr[n]` | dict, sparse, sorted | Vec | yes | yes |
| Metadata unknown keys + ordering | dict, fixed known order + alpha | HashMap, order unverified | **dropped** (fixed struct) | headers list preserved |
| Header comments / `metadata_is_fuzzy` | yes | yes / yes | preheader / no | comments / — |
| Non-UTF-8 charset detect + write-back | yes (`detect_encoding`) | **no** | no | **no** (UTF-8 bytes) |
| Duplicate entries survive parse | yes | yes (Vec) | **no** (append replaces) | yes |
| `msgctxt` absent vs `""` | distinct | distinct (`Option`) | `Option` in views | distinct (`Option`) |
| Maintenance | — | active (0.2.0, 2026-12) | slow, 0.3.x | very active, major-version churn |

Sources: §3 links. "Unverified" = not established from primary docs in this
pass; would need a spike against recorded cases.

## 5. Semantic traps for byte-for-byte PO output

1. **Wrapping is Python `textwrap` on the escaped string**, width 76,
   `drop_whitespace=False`, `break_long_words=False`, hyphen breaks on,
   code-point length. Any crate using display width (rspolib) or
   space-only splitting (Rust polib) diverges on long lines, hyphenated
   words, runs of spaces, tabs (escaped `\t` is 2 chars), and all
   wide-char text. The single-line/multi-line threshold formula
   (`len > 78-(field+3)+specials`) is itself a trap.
2. **Multiline values are never wrapped** and split on Python
   `splitlines` boundaries (`\v`, `\f`, `\x85`, `\u2028`, …), each segment
   a separate quoted line; a trailing newline yields a final segment
   ending in `\n` inside quotes. A value with exactly one trailing `\n`
   is multiline; without it, single-line.
3. **Header emission**: empty-header `# ` line (1.0.2) vs 1.2.0 behavior;
   header comments re-prefixed `# `/`#,`/`#:` quirks; `#, fuzzy` metadata
   flag; metadata entry always synthesized on save even if the input had
   none (then `msgid ""`/`msgstr ""`); first `msgid ""` entry anywhere is
   eaten as metadata.
4. **Metadata ordering & loss**: known-key order, unknown keys alphabetical,
   duplicate keys last-wins, values stripped, continuation lines folded
   into the previous value. `Language` position relative to `MIME-Version`
   differs between polib versions (foreign files only; `write_po`'s 6 keys
   are stable).
5. **Comment/flag/occurrence ordering** within an entry, and comment
   wrapping at 78 with prefix on each wrapped line (1.2.0 fixed ordering —
   record it). Flags never wrap; flag split is exactly `", "` (so
   `#,fuzzy` and `#, fuzzy,python-format` parse differently than expected);
   removing `fuzzy` removes only the first occurrence.
6. **Obsolete regrouping**: obsolete entries move to EOF on every save,
   losing comments/occurrences/flags (1.0.2) but keeping previous-*
   (1.2.0). `po_native.apply` on a foreign file with interleaved obsolete
   entries therefore reorders the file — parity means reproducing this.
7. **Plural traps**: `msgstr` assignment on a plural entry is dropped on
   save; sparse `msgstr[n]` indices sorted; `msgstr[10]`+ misparsed;
   `msgid_plural` present but `msgstr_plural` empty writes singular
   `msgstr`.
8. **Charset**: detection regex takes the *first* `charset=` in the file
   (even inside a msgid); invalid/`CHARSET` placeholder → UTF-8; save
   re-encodes in the detected charset and can fail mid-write on
   unencodable characters (atomic-replace in `gt/po.py:123-149` and
   `gt/adapters/po_native.py:97-120` protects the original — keep that).
   BOM handling differs by entry point: `sniff.py` strips UTF-8 BOM via
   `utf-8-sig`; `pofile(path)` relies on polib (UTF-16 BOM strip since
   1.1.1). `export.py` passes raw bytes to `detect_encoding`.
9. **Newlines/platform**: parser strips lines (CRLF/CR input normalized);
   `codecs.open(..., 'w')` writes `\r\n` on Windows, `\n` elsewhere.
   Recorded cases must state platform; the Rust writer must match the
   *recorded* convention, and Windows parity may require explicit CRLF.
10. **Escaping set**: only `\\ \t \r \n \" \v \b \f`; unknown escapes and
    raw control chars pass through. `po_native` additionally rejects
    control chars in new translations (`gt/adapters/po_native.py:14,85-90`)
    but existing file content is not checked.
11. **Parser acceptance**: no blank line needed between entries; stripped
    lines (leading whitespace ignored); `#~|` lines skipped; syntax errors
    are `IOError` with line numbers — error *text* parity for CLI output
    needs recording too if stderr is compared.
12. **Entry identity**: duplicates preserved by parser; codebase checks
    duplicate `msgctxt` itself in most paths but `po_native._entries`
    falls back to positional uid `str(i)` when `msgctxt` is absent
    (`gt/adapters/po_native.py:38`), where `i` counts *all* entries
    including obsolete/header-removed ones as enumerated — index base
    must match polib's entry list (metadata entry already removed).

## 6. Recommendation: hand-roll, with rspolib as differential oracle only

**Hand-roll a small PO parser/writer in the Rust codebase** (own
`PoFile`/`PoEntry` mirroring polib's fields), plus a charset
decode/encode layer for `detect_encoding` parity (e.g. `encoding_rs` —
not evaluated here; any WHATWG-encoding crate needs checking against
Python codec names/aliases like `iso-8859-15`, `windows-1252`, `shift_jis`,
and Python's strict error behavior on encode).

Rationale:

- The used surface is tiny (§1) and the renderer is a well-defined,
  if quirky, algorithm (§2). The hard part — Python-`textwrap` chunking —
  must be reimplemented exactly regardless of crate choice, because no
  candidate reproduces it (rspolib: display width + different threshold;
  Rust polib: space-split; ferrocat: own folding). Once the writer is
  hand-rolled for parity, a crate parser only adds a mapping layer with
  its own divergences (sparse plurals, `Option` vs `""`, metadata order,
  charset) — the parser is the easier half to hand-roll faithfully
  (line state machine mirroring polib's transitions and error cases).
- rspolib is the closest crate and actively maintained, but its wrapping
  divergence hits exactly this project's data (long game strings, CJK),
  it cannot do non-UTF-8 round-trip for `po_native`, and it has at least
  one rendering bug (previous-plural field name). Adopting it behind a
  facade still requires a custom writer + charset layer, i.e. most of
  the hand-roll, plus dependency risk.
- Rust `polib` loses data (unknown metadata, previous-*, obsolete,
  duplicates) — disqualifying. `ferrocat-po` is strong but canonicalizes;
  adopting it is a decision to abandon byte-parity for PO, and its
  major-version churn is a maintenance cost for a CLI that needs stability.
- Hybrid worth doing: hand-rolled runtime code, with **rspolib as a
  dev-dependency differential oracle** in tests (parse recorded inputs
  with both, compare entry models) to catch parser misunderstandings.
  Not a runtime dependency.

Estimated shape: ~400–700 lines parser+writer+wrap, driven entirely by
recorded cases from Python polib 1.2.0.

## 7. Recorded cases that must pin this down

Generate with Python `polib==1.2.0` (the pin), capturing input bytes,
operation, output bytes, and platform/newline convention. Minimum set:

**Fresh write (`write_po` shape)**
1. Empty unit list; one short unit; `no-translate` flag; each locale's
   `Plural-Forms` (at least `id`, `en`, `ru`, `ar`, unknown locale).
   Pins: header `# ` line or not, metadata order, trailing blank line/EOF.
2. Long msgid/msgstr/msgctxt at lengths 69–80 (threshold boundary per
   field name), with spaces, hyphenated words, runs of spaces, leading/
   trailing spaces, one very long unbreakable word, tabs/quotes/backslash
   (special-char count), CJK + emoji (code-point vs width).
3. Values with embedded `\n` (middle, trailing, double, only-`\n`),
   `\r\n`, `\v`, `\f`, `\x85`, `\u2028`; empty msgid, empty msgstr,
   empty uid (`msgctxt ""`).

**Round-trip mutate+save (working PO and foreign PO)**
4. Header comments (incl. lines starting `,`/`:`), `#, fuzzy` metadata,
   unknown metadata keys, duplicate metadata keys, metadata continuation
   lines, no metadata entry, metadata entry not first.
5. Entry with all comment kinds in scrambled input order, long comments
   (>78), long occurrence lists with hyphens and non-numeric lines,
   multiple flag lines, `#,fuzzy` (no space), duplicate flags, unknown
   flags; remove-`fuzzy` with duplicates.
6. Previous-* lines (incl. empty previous values, multiline previous),
   obsolete entries interleaved with comments/flags/previous-*,
   `#~|` lines, obsolete plural.
7. Plural entries: normal, sparse indices (`msgstr[2]` only),
   `msgstr[10]`, plural + singular msgstr set then mutated (dropped
   assignment), `msgid_plural` with empty `msgstr_plural`.
8. Duplicate msgctxt / duplicate msgid entries (parser preserves;
   codebase errors), entries without blank-line separators, leading
   whitespace, CRLF and CR inputs, no trailing newline, BOM (UTF-8,
   UTF-16), `msgctxt ""` vs absent.
9. Charsets: ISO-8859-1, ISO-8859-15, windows-1252, Shift_JIS,
   `charset=CHARSET` (POT), invalid charset name, charset only inside a
   msgid, unencodable character introduced by an edit (save failure),
   UTF-8 with BOM via `pofile(path)` vs `export`/`sniff` paths.
10. Escapes: `\a`, `\x41`, `\101`, `\v \b \f`, raw control chars,
    unescaped quote (error text + line number), unknown `#|` keyword,
    garbage line — record exception type/message for CLI stderr parity.
11. `po_native` specifics: POT with empty msgstrs, positional-uid fallback
    numbering with obsolete/header entries present, plural skip/reject,
    verify-after-save reparse.
12. `detect_encoding` on bytes (`export.py` path) for each charset case
    in (9), plus content-string-that-is-an-existing-path ambiguity for
    `pofile(content)` (`sniff.py`/`export.py`).
