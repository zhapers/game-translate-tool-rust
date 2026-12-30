# Handoff — GUI checkpoint (2026-12-30)

Tauri GUI built in `rust/gui/` (vanilla HTML/CSS/JS, no framework;
tauri 2 + tauri-plugin-dialog + serde/serde_json/sha2). Replicates
GtReview P0: tabs, open view.json (schema 2, read-only legacy), create
project (import-folder), scan-confirm, virtualized queue, search/chips/
categories, editor+tokens, save = journal + delta chunked 50 +
apply-edits --view with result verification, retry/recovery reload with
edits backup, export apply with protected-path check, build-archives,
command palette + shortcuts, dark/light amber theme, layouts
focus/split/dock, CLI agent prompt (MCP prompt replaced). GUI never
writes PO/view.json. Portable shape (Sul): GT-Review/ GUI exe +
gtrans-engine/gtrans[.exe] + work/ + target-locale.txt at runtime, no
installer; `scripts/package-portable.sh` assembles Linux folder (19MB),
`.github/workflows/windows-portable.yml` in the private repo
`zhapers/game-translate-tool-rust` (created by Sul 2026-12-30; README/
LICENSE/.gitignore/CONTRIBUTING already on main, commit 6d3757c).
Publish + CI wave approved by Sul: push code, CI builds Windows
portable zip on push to main / dispatch / v* tag (release on tag).
Icon committed as base64 text, decoded in CI. Repak later; simple
import validation accepted for first release. Verified: release build, Tauri window
under Xvfb auto-opening work/view.json relative to exe, frontend
screenshots 1920/820/390, roundtrip export-view->delta->apply-edits OK,
CLI replay 328/328 fallback 0%. Gaps: import/scan validation simplified
vs Avalonia (no symlink/hash identity suite), scan paging/search
dropped, category derivation simplified, engine kill on timeout is
child-only not tree, Windows unverified, repak.exe still missing.
Obligations untouched 910 uncovered.

---

# Handoff — wave 1 checkpoint (2026-12-30)

Wave 1 done, stopped at checkpoint (ADR-010). Core `gt/`+`gt/adapters/`
ported as modules in `rust/app/src/core/` (~24k lines incl. 94 tests),
manual CLI glue + embedded exact help, all 10 commands wired to Rust.
Replay 328/328, fallback 0.0% (0/328). Additive `--json` all commands
(scan keeps original JSON shape incl. errors). Original snapshot
re-verified 226 ok / 0 changed / 2 missing (repak.exe, release/README).
Obligations unchanged 910 uncovered, 0 waived/attested/bound — binding
is Sul's decision. Bench (release, min of 5, startup-dominated):
validate 4.3ms vs py 326ms; scan 2.4 vs 335; translate dry 2.5 vs 325.
Binary 5.8 MB. Deps added: serde_json/indexmap/sha2/regex/zip/flate2
(zlib backend for byte-identical deflate)/unicode-normalization;
clap+serde removed.

Known gaps: repak.exe absent (archive/repak/Windows runner unproven);
Ollama https unsupported (std TcpStream; ureq+rustls if Sul wants);
non-UTF8 filenames lossy in extract sidecar (scan no longer panics);
CJK multibyte PO charsets ASCII-only; Python traceback cases become
clean GAGAL rc2 (Sul decision); terminal-width help fixed 80 cols
(error box follows COLUMNS); program name fixed `gtrans`.
Next step: Sul decisions (obligations binding, traceback fidelity,
https Ollama, repak route), then wave 2 scripts/ or Tauri GUI or
repo creation/publish per ADR-005 — Sul chooses.

---

# Handoff — wave 0 checkpoint (2026-12-30)

Load the rust-anything skill (whole-app.md) and the cli-anything skill
before continuing. Start from [MAP.md](MAP.md), then
[DECISIONS.md](DECISIONS.md) ADR-001…010 and [CLI-DESIGN.md](CLI-DESIGN.md).
Measured state: [PORT_MAP.md](PORT_MAP.md) and
`app-cases/replay-report.md`.

## Where the port stands

- Wave 0 done, awaiting Sul's approval to start wave 1 (ADR-010).
- App recording: 328 CLI cases (25 hand inputs in
  `app-record-inputs.jsonl`, 3 README examples, 300 traps; 57 traps
  dropped by the recorder), fresh fixtures in `record-fixtures/`,
  timestamps normalized, stderr exact. Original replay 328/328.
  Recorded scope is gt/ CLI only via `obligations-source.toml`
  (include `gt/**`, exclude `gt/mcp_server.py`; scripts/ui out).
- Front door `rust/app` (clap, binary `gtrans`) scaffolds translate +
  validate routing; everything falls back to `.venv/bin/gtrans`.
  Replay 328/328, fallback rate 100% (328/328).
- Providers: only `build_prompt` crossed the PyO3 bridge
  (`rust/providers-rs/src/port.rs`). Diff 453/453 exact, bench 1.3x
  faster on a busy machine (load 5.01/4 cores, noisy), gate passed.
  Gate say: "Matches the original on everything tried. Not shown by
  these tests: 22 condition outcomes (such as
  gt/providers/ollama.py:134:13 `except httpx.TransportError as exc`
  never ran)." tested 453 recorded calls + 8 canary + 150 held-out;
  unknown 22 condition outcomes (all in kept OllamaProvider code);
  rests on 5 functions kept in the original.
- Kept in Python: Provider, FakeProvider, OllamaProvider,
  ProviderError (async classes) and make_provider (returns those class
  instances; first bridge attempt showed its success return cannot
  cross as a Value marker — 705/708 — so it was explicitly kept with
  reason recorded in the bridge). Not wired into the front door:
  wiring `translate` honestly needs the unported translate_po core.
- Obligations: 911 total in scope, 1 matched, 910 uncovered
  (export 423, command 20, flag 46, env 4, error-path 417) + 6
  families not fully enumerated. 0 waived, 0 attested, 0 bound —
  those are Sul's decisions, none taken.
- Research: `research/polib.md` recommends hand-rolling a PO
  parser/writer mimicking polib 1.2.0 (rspolib only as test oracle);
  `research/pylocres.md` recommends hand-rolling the locres
  reader/writer (~250–400 lines), not adopting locres-rs.
- Original files verified untouched: all 220 present snapshot files
  still match their git blob SHAs; 8 files still missing (6 small
  after GitHub 429, vendor/repak/repak.exe, release/README.txt).
- Python venv at `.venv` (gitignored): polib 1.2.0, httpx 0.28.1,
  pydantic 2.14.1, typer 0.27.3, pylocres 0.2, click 8.5.1,
  anyio 4.17.0; package installed editable --no-deps so
  `.venv/bin/gtrans` works. No mcp installed.
- Environment trap: the VM's no_proxy contains `[::1]`, which makes
  httpx raise InvalidURL when constructing OllamaProvider. Record /
  diff / bench / gate for providers were run with proxy vars unset
  and NO_PROXY=localhost,127.0.0.1. Cargo builds need the proxy vars
  present. An early providers recording captured proxy headers; it
  was discarded and re-recorded clean (verified no proxy strings in
  cases.jsonl).

## Fresh review findings (providers, unresolved)

Core port is clean; all differences are at the PyO3 bridge, and the 453
recorded cases are all `ok` (zero error cases, so exact error text is
untested for this function):
1. Lone-surrogate strings: original returns the prompt, Rust bridge
   raises TypeError. Realistic via w3strings UTF-16 decode. Needs a
   recorded case plus a decision (Python fallback in shadow vs waiver).
2. `strict` non-bool: Python truthiness vs bridge bool-only rejection.
   Fixable in bridge (PyAny + is_truthy), must survive refresh.
3. Non-str argument error text and error ordering differ at the bridge.
   Needs recorded error cases + decision on exactness scope.
4. Introspection metadata wrong (signature defaults show Ellipsis).
5. str-subclass dunder tricks ignored; waiver candidate.
6. Cheap identical-but-uncovered inputs to add as cases: NUL/CRLF/
   placeholders in text, "EN"/"en-US" codes, kwargs form, ~10k text.
Also: `providers-rs/python/providers_rs/__init__.py` exports only
build_prompt; kept classes/make_provider are not re-exported there
despite the bridge note. Nothing is wired yet, so no caller hits this.

## Next step (wave 1, needs Sul approval)

Port the tangled `gt/` + `gt/adapters/` piece (6,088 lines) as one
piece, including provider classes + make_provider + translate core,
hand-rolled PO (polib research) and locres (pylocres research).
Before that: resume the 6 missing clone files when GitHub rate limit
has cooled (script in the rust-plan folder), decide repak.exe route
(ADR-007), and Sul creates/selects the private
`game-translate-tool-rust` repo when publishing is wanted (ADR-005).


## Wave 1 started (2026-12-30, Sul approved)

Snapshot now 226/228 (6 small files resumed; only repak.exe +
release/README.txt missing). Coordinator claimed wave 1 in MAP.md,
scaffolded `rust/app/src/core/` (types.rs, pycompat.rs, module stubs,
Cargo deps serde/serde_json/indexmap/sha2/regex/zip/flate2) and split
the tangled piece into 5 non-overlapping module groups A–E (see MAP).
`gt/review.py` is out of Rust scope (MCP-only consumers). Checkpoint
report will replace this section's status when wave 1 stops.

## Publish state (2026-12-30, after GUI checkpoint)

Code published to private `zhapers/game-translate-tool-rust` main,
commit 11e74b0 (72 files: rust/app, rust/gui, rust/skills, rust docs,
AGENTS.md, README EN/ID, LICENSE, .gitignore, CONTRIBUTING).
Staged tree verified before push: engine cargo test 94/94, GUI
cargo check OK, icon.png.b64 decodes byte-identical to icon.png.
BLOCKED: Muse GitHub App lacks workflows permission (403 on tree
create including .github/workflows/windows-portable.yml; same push
without it succeeded). Sul must add the workflow herself: copy
rust/gui/packaging/windows-portable.yml to
.github/workflows/windows-portable.yml and push. Then CI builds
Windows portable zip on push to main / dispatch / v* tag (release
with zip on tag). No Windows zip exists until that file lands and
a run goes green; Sul then tests GT-Review.exe on her PC.
