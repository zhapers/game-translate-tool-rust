# AGENTS.md — read this first

Guide for AI agents (and humans) working in this repo. This is the Rust
rewrite of `game-translate-tool`: a portable desktop app + CLI that turns
game language files into PO, lets you translate, and writes back in the
game's original format.

## Repository map (exact paths)

```text
README.md / README.id.md     User-facing docs (EN / ID). Keep both in sync.
CONTRIBUTING.md              Contribution rules.
LICENSE                      MIT.
.github/workflows/
  windows-portable.yml       CI: builds Windows portable zip (see below).
rust/
  app/                       CLI engine crate, binary name `gtrans`.
    Cargo.toml / Cargo.lock
    src/main.rs              Entry point + manual argv glue.
    src/help_text.rs         Exact embedded help text (do not regenerate).
    src/units/mod.rs         Command wiring.
    src/core/                Ported core: adapters, PO, pipeline, providers.
  gui/
    ui/                      Frontend: vanilla HTML/CSS/JS, no framework,
                             no bundler, no npm. index.html, style.css, app.js.
    src-tauri/               Tauri 2 shell crate, binary name `gtrans-gui`.
      src/main.rs            Shell + engine spawning (237 lines).
      tauri.conf.json        Window/bundle config.
      capabilities/          Tauri permissions.
      icons/icon.png.b64     GUI icon stored as base64 TEXT (see Icon below).
    scripts/
      package-portable.sh    Assemble portable folder locally (Linux).
      roundtrip-test.mjs     export-view -> delta -> apply-edits check.
      screenshots.mjs        Frontend screenshots 1920/820/390.
    packaging/windows-release.yml   Historical draft; live CI is
                             .github/workflows/windows-portable.yml.
    README.md                GUI contract + portable layout.
  skills/gtrans/SKILL.md     Agent skill for driving the gtrans CLI.
  MAP.md DECISIONS.md GLOSSARY.md CLI-DESIGN.md HANDOFF.md
  PORT_MAP.md RULES.md       Port history, ADRs, CLI design, checkpoint state.
  research/                  polib / pylocres replacement research.
```

Not in this repo (deliberately): the original Python/C# code, recorded
test cases (`app-cases/`), build output (`target/`), portable folders,
zips. `.gitignore` blocks all build artifacts — never commit them.

## Build / test (exact commands)

```bash
# Engine (CLI)
cd rust/app
cargo test --locked            # 94 unit tests
cargo build --release --locked # binary: target/release/gtrans[.exe]

# GUI (Tauri shell + vanilla frontend)
# Icon first: decode the base64 text icon (CI does this automatically)
base64 -d rust/gui/src-tauri/icons/icon.png.b64 > rust/gui/src-tauri/icons/icon.png
cd rust/gui/src-tauri
cargo check --locked
cargo build --release --locked # binary: target/release/gtrans-gui[.exe]

# Frontend alone (demo data, engine actions disabled): open rust/gui/ui/index.html
# Portable folder (Linux): rust/gui/scripts/package-portable.sh
```

Windows `.exe` builds and `cargo test` happen in GitHub Actions
(`windows-portable.yml` step `Test engine`), not on Sul's desktop. On a small
disk / tmpfs `/tmp`, point `TMPDIR` at a real disk before cargo builds.

## Edit → push → build flow (how Sul works)

Sul edits code on her desktop; builds are large, so CI builds:

1. Edit code locally, commit, push to `main`.
2. `.github/workflows/windows-portable.yml` runs automatically on every
   push to `main` (also on `workflow_dispatch` and on tags `v*`).
3. CI builds engine + GUI on `windows-latest`, assembles the portable
   folder `GT-Review/` (`GT-Review.exe`, `gtrans-engine/gtrans.exe`,
   `work/`, `README.md`), zips it as `GT-Review-windows-portable.zip`.
4. Download the zip from the workflow run's **Artifacts** section
   (Actions tab → latest `windows-portable` run).
5. For a permanent download, push a tag like `v0.1.0`: the same workflow
   then also creates a **GitHub Release** with the zip attached.
   Artifact = every push, temporary. Release = tagged, permanent.

Never commit `target/`, `dist-portable/`, `GT-Review/`, or `*.zip`.
The repo stays source-only and small; CI produces the binaries.

## Icon

`rust/gui/src-tauri/icons/icon.png` is binary and is NOT committed.
The committed source is `icon.png.b64` (base64 text). CI and
`package-portable.sh` decode it before building. If you change the icon,
regenerate the `.b64` file; do not commit the PNG.

## Hard rules (do not break)

- **Game source files are read-only and untrusted.** Never write into the
  source folder by default; `--in-place` is the explicit opt-in. Every
  write is atomic, exports keep backups.
- **GUI never writes PO or `view.json`.** It writes edit-delta JSON
  (`gtrans.edits/1`, chunked at 50) plus the `edits/gui-pending.json`
  journal, then spawns the engine (`apply-edits --view`). The
  `view.json` → delta contract is fixed; do not invent a new data path.
- **Byte-for-byte outputs.** Engine stdout/stderr/exit codes and output
  files match the original tool exactly (verified: replay 328/328).
  Changing output bytes is a deliberate, documented decision only.
- **`--json` is additive.** It must never change default human output.
- **MCP is removed, permanently.** Do not revive an MCP server. Agents
  drive the CLI via `--json` + `rust/skills/gtrans/SKILL.md`.
- **PO/POT is canonical.** No lock-in formats for translations.
- **Fixtures are authored from scratch.** Never commit files copied from
  a real game.
- Small, complete changes. No new framework/abstraction without need.

## Known gaps (honest state, 2026-12-30 checkpoint)

- `repak.exe` is absent: Unreal Pak repack path is not proven end-to-end.
  It joins `GT-Review/gtrans-engine/` in a later release.
- GUI import/scan validation is simpler than the old Avalonia GUI
  (symlink/hash/sidecar identity suite not ported). Accepted for the
  first portable release.
- Category derivation is keyword-based; engine timeout kills the child
  process only, not the tree.
- Translation providers: OpenAI-compatible path (OpenAI, OpenRouter, Groq,
  local Ollama/9Router via `--base-url http://localhost:11434/v1`) over
  HTTPS (ureq + rustls); API key only from env var. The dedicated `ollama`
  provider was removed.
- Windows behaviour (file picker, paths) is proven only when Sul runs
  the portable zip on her PC. CI green ≠ Windows verified.
- Obligations ledger: 910 uncovered, 0 waived/attested/bound. Binding
  them is Sul's decision; do not waive or bind unilaterally.

## Status

- ✅ Rust CLI core: 10 commands, replay 328/328, fallback 0%.
- ✅ Tauri GUI: checkpoint done, round-trip verified, portable Linux
  folder assembled and window-tested.
- 🚧 Windows portable zip: built by CI from this repo; first release
  pending Sul's PC test.
- Detail: `rust/HANDOFF.md` (latest checkpoint on top).
