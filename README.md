<div align="center">

# 🎮 game-translate-tool-rust

### Translate any game's text — without breaking its original files.

**Extract → translate your way → write back in the game's own format.**

[![Rust](https://img.shields.io/badge/Rust-1.101-orange?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/GUI-Tauri%202-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Status](https://img.shields.io/badge/status-in%20development-blue)](#-status)
[![Portable](https://img.shields.io/badge/distribution-portable%20folder-success)](#-portable-first)

**English** · [Bahasa Indonesia](README.id.md)

</div>

---

> [!NOTE]
> This is the **Rust rewrite** of [game-translate-tool](https://github.com/zhapers/game-translate-tool).
> Same idea, same file formats, same safety rules — one fast native binary,
> no Python, no .NET, no installer. The desktop app ships as a **portable folder**:
> unzip it, run it, done.

## ✨ Why it exists

Most game translation projects die somewhere between *"I extracted the strings"*
and *"the game still loads"*. This tool is built around that gap:

- 🔒 **Your game files are read-only.** The source is treated as untrusted input
  and is never modified unless you explicitly ask for `--in-place`.
- ⚛️ **Every write is atomic.** A crash mid-export cannot leave you with a
  half-written file.
- 📒 **Resumable by design.** An append-only ledger means an 80,000-line project
  can stop today and continue next week, exactly where it left off.
- 🗂️ **No lock-in.** Translations live in standard gettext **PO/POT** files.
  Translate by hand, in Poedit, Weblate, Crowdin — or let an AI agent drive
  the CLI through `--json`.
- 🎯 **Byte-for-byte faithful.** The Rust core reproduces the original tool's
  outputs exactly, verified against 328 recorded CLI cases.

## 🔄 How it works

```mermaid
flowchart LR
    A[🎮 Game files] -->|extract| B[📄 PO / POT + sidecar]
    B -->|translate| C[✍️ Your translation]
    C -->|validate| D{✅ Tokens OK?}
    D -->|fix| C
    D -->|apply| E[📦 Original format,<br/>ready to load]
```

1. **`extract`** — game language files become a plain `.po` file
   (`msgid` = source, `msgctxt` = stable uid, `msgstr` = your translation).
2. **Translate however you like** — manual editing, a TMS, the built-in
   `translate` command (local Ollama), the desktop review GUI, or an AI agent
   using the agent-native CLI.
3. **`validate`** — placeholders and tokens (`{name}`, `%s`, `<color>`…) are
   checked before anything is written back.
4. **`apply`** — translations are written back in the game's original format,
   atomically, with backups.

## 🤖 AI translate (OpenAI-compatible)

`gtrans` talks to any OpenAI-compatible provider over HTTPS (OpenAI,
OpenRouter, Groq, or a local server such as Ollama / 9Router at
`http://localhost:11434/v1`). API key is read from an environment variable,
never from argv or logs (`--api-key-env`, default `GTRANS_API_KEY`).

```sh
gtrans ai-provider --base-url https://api.openai.com/v1 --json
gtrans ai-translate request.json --base-url https://api.openai.com/v1 \
  --model gpt-4o-mini --api-key-env OPENAI_API_KEY --json
gtrans translate work/project.po --provider openai \
  --base-url http://localhost:11434/v1 --model llama3.1 --json
```

The dedicated `ollama` provider was removed; use `--provider openai` with
`--base-url http://localhost:11434/v1` instead. Provider aliases:
`openai`, `openai-compatible`, `openrouter`, `groq`.

Extra translation guidance: `translate` and `ai-translate` accept
`--instruction "<text>"` or `--instruction-file <path>` (max 4000 chars).
The text is inserted into the AI prompt after the base instruction and
before the strict placeholder rule. Both can be combined (file first, then
`--instruction`). Empty or omitted means the prompt is unchanged:

```sh
gtrans ai-translate request.json --base-url https://api.openai.com/v1 \
  --model gpt-4o-mini --instruction "Pakai istilah menu game santai" --json
gtrans translate work/project.po --provider openai \
  --base-url http://localhost:11434/v1 --model llama3.1 \
  --instruction-file prompt-extra.txt --json
```

## 🧩 Supported formats

| Format | Game / engine | Write-back |
|---|---|---|
| `.loca` | Larian (Divinity: Original Sin 2) | Byte-preserving |
| `.w3strings` | The Witcher 3 | Rebuilt |
| `.locres` | Unreal Engine | Rebuilt |
| `*_xml.pak` | Kingdom Come: Deliverance | Rebuilt |
| `.csv` | Generic | Rebuilt |
| `.json` | Generic | Rebuilt |
| `.lua` | Generic (Lua string tables, e.g. `strings.lua` DST / Balatro localization) | Rebuilt (string literals only) |
| `.po` | Native gettext | Rebuilt |

Archives (ZIP, ZIP-based PAK, BA2 GNRL, supported Unreal Pak via
[repak](https://github.com/trumank/repak)) can be imported and rebuilt too.
Adding a format means writing one adapter.

> The long-term goal is simple and ambitious: **make every game translatable.**
> Eight adapters today. It should be seventy.

## 🖥️ Two interfaces, one engine

- **CLI (`gtrans`)** — `scan`, `stage`, `extract`, `apply`, `apply-edits`,
  `validate`, `export-view`, `translate`, `import-folder`, `build-archives`.
  Every command supports additive `--json` output with deterministic exit codes,
  so scripts and AI agents can drive it reliably.
- **Desktop GUI (Tauri)** — a review window for reading source and translation
  side by side and fixing entries in place. It talks to the same engine
  through the `view.json` → delta JSON contract, never its own data path.

## 📦 Portable first

No installer. No Python. No .NET runtime. The release is one folder:

```text
GTrans/
  GTrans.exe        ← desktop app, double-click this
  gtrans.exe        ← CLI engine
  work/             ← your projects, created at runtime
  README.txt
```

Project data lives beside the executable, not scattered through your system.
Delete the folder and it's gone.

## 🚀 Quick start (from source)

```bash
git clone https://github.com/zhapers/game-translate-tool-rust.git
cd game-translate-tool-rust

# CLI engine
cargo build --release
./target/release/gtrans --help
```

```powershell
# Basic workflow (the game folder must already be unpacked)
gtrans extract path\to\game -o work\project.po
# translate work\project.po — by hand, TMS, GUI, or agent
gtrans validate work\project.po
gtrans apply work\project.po -o work\project-out
```

> [!WARNING]
> `extract` refuses to overwrite an existing PO, and normal exports refuse to
> write into the source folder. That is deliberate. Writing directly to the
> source requires `--in-place` — don't use it without a backup.

## 🛠️ Development

AI agents: read [AGENTS.md](AGENTS.md) first — repo map, exact build
commands, and the hard rules live there.

```text
rust/app/        CLI engine (gtrans)
rust/gui/ui/     Frontend, vanilla HTML/CSS/JS
rust/gui/src-tauri/  Tauri 2 desktop shell
rust/skills/     Agent skill for driving the CLI
rust/*.md        Port map, decisions (ADRs), CLI design, handoff
```

**Edit on your desktop, build in CI.** Build output is large, so this
repo is source-only (`target/` and zips are gitignored, never commit
them):

1. Clone, edit, push to `main`.
2. GitHub Actions (`windows-portable`) builds the Windows portable zip
   automatically on every push to `main`.
3. Download `GT-Review-windows-portable.zip` from the run's **Artifacts**
   (Actions tab → latest run). Unzip, run `GT-Review.exe`.
4. Push a tag (`v0.1.0`) for a permanent **GitHub Release** with the zip
   attached. Artifact = every push, temporary. Release = tagged, kept.

Local build: `cargo test` in `rust/app`, `cargo build --release` in
`rust/app` and `rust/gui/src-tauri` (decode the icon first — see
[AGENTS.md](AGENTS.md#icon)).

## 📊 Status

Honest status, no marketing:

- ✅ **Rust CLI core** — all 10 commands ported and wired; replay of the
  original tool's 328 recorded cases passes **328/328** with 0% fallback.
- ✅ **`--json` on every command** — the agent-native replacement for the old
  MCP server (removed in this rewrite, on purpose).
- 🚧 **Tauri desktop GUI** — in development.
- 🚧 **Windows portable release** — CI builds the zip on every push to
  `main` (Actions → Artifacts); tagged builds become GitHub Releases.
  First zip awaits a real-PC test.
- ⏳ **Not yet:** more adapters (Unity, Bethesda, RPG Maker, Ren'Py…),
  in-game confirmation across real titles.

## 🤖 Built with AI, honestly

This project was designed and written together with AI agents — architecture,
adapters, safety hardening, and regression tests — with a human deciding scope,
reviewing every result, and refusing anything that could not be verified.
Test fixtures are authored from scratch, never copied from a game.

That is also the honest limitation: a second pair of human eyes is genuinely
valuable.

## 🤝 Contributing

Useful contributions, in order of impact:

1. **A new adapter** for a format GT can't read yet.
2. **In-game confirmation** that `apply` output loads in a game you own.
3. **Bug reports** with the format name and a minimal reproduction.
4. **Translation quality** — glossaries, style rules, Indonesian output.

See [CONTRIBUTING.md](CONTRIBUTING.md) to get started. Rough patches welcome;
so is a one-line report that an adapter broke.

## 📄 License

[MIT](LICENSE) © 2026 zhapers. Third-party components (including repak)
keep their own licenses — see `THIRD_PARTY_NOTICES.txt` in release packages.

<div align="center">

**Make every game translatable.** 🎮🌍

</div>
