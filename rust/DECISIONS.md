# Decisions — game-translate-tool Rust rewrite

All decisions below were locked by Sul on 2026-12-30. ADRs are numbered in
order and never renumbered; a changed decision gets a new ADR that
supersedes the old one.

## ADR-001: CLI only, MCP removed entirely
Status: accepted (2026-12-30)
Context: The Python original ships a Typer CLI (`gtrans`) and an MCP stdio
server (`gt/mcp_server.py`) whose tools include status, next_units,
submit_translations, get_unit and search_units with no CLI equivalents.
Decision: The Rust version has no MCP server and does not re-home the
MCP-only functions; they are dropped. The CLI is the only interface, made
agent-native per CLI-Anything (ADR-009) instead of MCP.
Consequences: `gt/mcp_server.py`, the `mcp` dependency and its
starlette/uvicorn transitives, and the opencode.json MCP wiring are out of
scope. Recorded app cases and obligations cover the CLI only.

## ADR-002: Core first, GUI later, full app as end target
Status: accepted (2026-12-30)
Context: `gt/` is the core (PO pipeline + format adapters); `ui/` is an
Avalonia C# review GUI loosely coupled via view.json / delta JSON.
Decision: Port the `gt/` core first in rust-anything waves; the GUI comes
after the core passes its gates. The end target is the full app in Rust.
Consequences: Wave order from `analyze --whole-app`: wave 0
`gt/providers/`, wave 1 `gt/` + `gt/adapters/` as one tangled piece,
wave 2 `scripts/` (ADR-008). `ui/` is not ported until its own wave.

## ADR-003: GUI framework is Tauri
Status: accepted (2026-12-30)
Context: Sul approved Tauri separately on 2026-12-30 ("Oke Tauri").
Decision: When the GUI wave comes, build it with Tauri on the same Rust
core. The Avalonia GUI stays as reference until then.
Consequences: No egui; no keeping Avalonia as the long-term GUI.

## ADR-004: Byte-for-byte equivalence bar
Status: accepted (2026-12-30)
Context: The tool's promise is translating game text without breaking the
original files; outputs are PO files, sidecars, ledgers and rewritten game
files.
Decision: File outputs must be byte-for-byte identical to the Python
original. Error text (stderr) and exit codes are exact too: `app record`
uses exact stderr, no status-only recording, no float tolerance.
Consequences: Any stdout difference introduced by CLI-Anything design
(ADR-009) is a deliberate, recorded divergence, never silent drift, and
never achieved by loosening a gate/replay verdict.

## ADR-005: Result lands in a new private repo, game-translate-tool-rust
Status: accepted (2026-12-30)
Context: The original repo zhapers/game-translate-tool stays untouched as
reference. The Muse GitHub App cannot create repositories, so Sul may
need to create the empty private repo herself and select it for access.
Decision: The finished Rust app is pushed to a new private repo named
`game-translate-tool-rust`. No repo is created or pushed during wave 0.
Consequences: Work happens in this snapshot under `rust/` until the lift;
publishing is a later, separately approved step.

## ADR-006: Windows primary, Linux for development
Status: accepted (2026-12-30)
Context: The tool targets Windows game installs; development and testing
happen on Muse's Linux VM, which produces Linux binaries.
Decision: Windows is the primary release target, built via GitHub Actions
on the new repo; Linux is the dev/test platform on the VM.
Consequences: Code must stay portable (paths, line endings, file locking);
Windows packaging is verified in CI, not on the VM.

## ADR-007: vendor/repak/repak.exe stays a vendor binary
Status: accepted (2026-12-30)
Context: `vendor/repak/repak.exe` (2.2 MB) is a third-party binary, not
Sul's code. It is not in this snapshot yet (GitHub MCP refused it as too
large) and needs another route to fetch.
Decision: Keep repak as a vendored binary as-is; do not reimplement it in
Rust. Fetching it is deferred until a wave actually needs it.
Consequences: Archive-build paths that shell out to repak cannot be
exercised end-to-end on the VM until the binary arrives; recorded cases
must say so honestly instead of faking coverage.

## ADR-008: scripts/ stays Python for now
Status: accepted (2026-12-30)
Context: `scripts/` (selfcheck, build_release, verify_deps,
check_nonlatin, make_large_po; ~2,096 lines) is release/maintenance
tooling, wave 2 in the analysis.
Decision: `scripts/` stays Python during the core port and is ported last,
only if still needed.
Consequences: scripts entry points are out of the recorded CLI scope
(ADR-001 scope); obligations scope excludes them.

## ADR-009: CLI-Anything agent-native CLI design
Status: accepted (2026-12-30)
Context: Sul ordered HKUDS/CLI-Anything installed and used for this work.
With MCP gone (ADR-001), agents drive the tool through the CLI.
Decision: Apply CLI-Anything's agent-facing design to the Rust CLI:
structured `--json` output on commands alongside human output,
deterministic exit codes and error shapes, and a generated SKILL.md for
`gtrans` shipped with the Rust version so agents can drive it via CLI
alone. The port itself is governed by rust-anything; CLI-Anything governs
the CLI surface.
Consequences: `--json` is additive: default human stdout, stderr, exit
codes and all file outputs stay byte-identical to the Python original
(ADR-004). Any future stdout change is recorded here as its own ADR
before it ships. A draft SKILL.md plan lives in
`rust/CLI-DESIGN.md`.

## ADR-010: Checkpoint per wave
Status: accepted (2026-12-30)
Context: This is a multi-wave whole-app port; silent progress until the
end is not acceptable.
Decision: Stop and report at each wave checkpoint: units done, gate
results, replay results, fallback rate, obligations blockers, what is
left. Wave 0 is `gt/providers/` plus recording and the front door.
Consequences: The tangled wave-1 piece does not start until Sul approves
the wave-0 checkpoint.

## ADR-011: OpenAI-compatible provider replaces dedicated Ollama

Status: accepted (2026-12-31)
Context: The dedicated Ollama provider was HTTP-only (std TcpStream), so
cloud providers and any HTTPS endpoint were out of reach. The review GUI
needs one provider path for OpenAI, OpenRouter, Groq and local servers
(Ollama/9Router via `/v1`).
Decision: Replace `OllamaProvider` with `OpenAiCompatProvider` (ureq 2.12
+ rustls, https; gzip). Provider names `openai`, `openai-compatible`,
`openrouter`, `groq` map to it; `ollama` now raises `provider tidak dikenal:
ollama`. API keys come only from an env var (`--api-key-env`, default
`GTRANS_API_KEY`), never argv or logs. `gtrans translate` for openai
providers requires explicit `--base-url` and `--model`; `ai-provider` and
`ai-translate` are new commands for the GUI. The delta schema
`gtrans.edits/1` gains an optional boolean `fuzzy` field per edit: when true
the edit bypasses validator rejection and sets the `fuzzy` PO flag; when
absent or false behavior is unchanged. This is additive, so existing deltas
still validate. The existing `translate` help text (help_text::TRANSLATE) is
left untouched; the new `--api-key-env` option is documented only in
README/SKILL and the new commands' help.
Consequences: Behavior change for `--provider ollama` is deliberate and
documented. Any delta consumer that emits `fuzzy` must send a JSON boolean.
Provider error texts are new (`API key ditolak (HTTP 401): ...`, `model
'...' tidak ditemukan di provider (HTTP 404): ...`); recorded replay cases
for the old ollama provider no longer apply.

### Extra prompt instruction (`--instruction`, `--instruction-file`)

`translate` and `ai-translate` accept an optional free-text extra instruction
(max 4000 characters; `--instruction-file` is read as UTF-8 and joined with
`--instruction` by a newline). `OpenAiCompatProvider` stores it in
`Arc<Mutex<String>>` (trait methods `set_extra_instruction` /
`extra_instruction`, plus inherent methods with the same names) and
`build_prompt_with_extra` inserts it after "Produce only the ...
without any additional explanations or commentary." and before the strict
placeholder rule. When the instruction is empty or whitespace, the result is
byte-for-byte identical to `build_prompt`, so default behavior is unchanged.
`build_prompt` itself is unchanged. `ai-translate --json` includes
`"instruction"` only when the instruction is non-empty. `help_text::TRANSLATE`
is extended with two option lines for these flags (the earlier
"left untouched" note applies only to `--api-key-env`).

### Language names in prompts and plural forms

`providers::language_name` now maps ~80 ISO-639-1 codes to human-readable
English names (case-insensitive, `_` or `-`) and resolves common variants
(`pt-BR`, `pt-PT`, `zh-Hans`/`zh-CN`/`zh-SG`, `zh-Hant`/`zh-TW`/`zh-HK`,
`es-419`, `en-US`/`en-GB`/`en-AU`, `fr-CA`, `sr-Latn`/`sr-Cyrl`) before
falling back to the language prefix and finally the raw code. `PLURAL_FORMS`
in `po.rs` gains CLDR entries for `jv`, `su`, `ms`, `fil`, `tl`, `hi`, `bn`,
`ur`, `fa`, `he`, `uk`, `sr`, `hr`, `bs`, `cs`, `sk`, `hu`, `ro`, `bg`,
`el`, `sv`, `da`, `fi`, `nb`, `no`, `ca`, `ta`, `te`, `ml`, `kn`; index 1
stays `en` because unknown locales fall back to it. Prompt text for `en`/`id`
is unchanged; other codes now get named in the prompt instead of raw codes.
