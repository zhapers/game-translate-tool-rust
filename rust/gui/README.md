# GT Review — Tauri GUI

Port of Avalonia `ui/GtReview` to Tauri (ADR-003). Vanilla HTML/CSS/JS
frontend, no framework, no bundler. The GUI never writes PO or view.json:
it writes edit-delta JSON (`gtrans.edits/1`, chunked at 50) plus
`edits/gui-pending.json` journal, then spawns the `gtrans` engine
(`export-view`, `apply-edits --view`, `import-folder`, `scan`, `apply`,
`build-archives`) with `--json` where available — same contract as the
Avalonia GUI.

Engine discovery: `$GTRANS_ENGINE`, then `gtrans-engine/gtrans[.exe]`
beside/above the GUI binary, then beside it, then dev layout
`rust/app/target/{release,debug}/gtrans`, then `PATH`.

## Run (dev, Linux VM)

```sh
export PATH=$HOME/.cargo/bin:$PATH
export TMPDIR=$HOME/workspace/.tmp-cargo   # /tmp is 512MB tmpfs here
cd rust/app && cargo build --release      # engine
cd ../gui/src-tauri && cargo tauri dev     # or: cargo run
```

Frontend alone (demo data, engine actions disabled): open `ui/index.html`.

## Verify

```sh
node scripts/roundtrip-test.mjs   # export-view -> delta -> apply-edits
CHROME=/path/to/chrome node scripts/screenshots.mjs  # 1920/820/390
```

Windows build runs in GitHub Actions (`.github/workflows/windows-portable.yml`,
on push to `main`, manual dispatch, and `v*` tags); not verified on a real
Windows PC yet.

## Portable layout (release shape, Sul 2026-12-30)

```
GT-Review/
  GT-Review.exe        (gtrans-gui on Linux)
  gtrans-engine/
    gtrans.exe         (engine; repak.exe joins here later)
  work/                (created at runtime; scan workspaces, view.json)
  target-locale.txt    (created at runtime)
  README.md
```

No installer, no .NET. GUI finds engine and `work/` relative to its own
exe; auto-opens `work/view.json` if present. Assemble Linux folder with
`scripts/package-portable.sh`. Windows zip builds in GitHub Actions from
`.github/workflows/windows-portable.yml` in `game-translate-tool-rust`
(`packaging/windows-release.yml` is the historical draft). Icon: committed
as `src-tauri/icons/icon.png.b64` text, decoded before build (see AGENTS.md).

`ai-provider.json` in the portable folder (beside the exe) stores the AI Base
URL, model, and API key (encrypted with DPAPI on Windows). Do not share or
commit this file. Created from Provider AI in the GUI.

Icons: UIcons Solid Rounded oleh Flaticon (https://www.flaticon.com/uicons),
dibundel lokal, lisensi Flaticon Free License.

AI translate: one click on Translate runs on the rows currently shown by the
active category/filter. Results are drafts saved to `work/ai-drafts.json` (never
to PO/journal). Review each sentence (checkbox per row or in the editor), then
Save applies only the approved rows through the normal journal -> delta path.
Tombol "Setujui semua" menyetujui semua draft di tampilan filter aktif sekaligus.

Stop & progress: "Hentikan" kills the running `gtrans ai-translate` child
process immediately (`cancel_engine` Tauri command, keyed by a per-run
`cancelKey` passed to `run_engine`). Partial drafts already received are saved.
The progress overlay can be closed with Esc/backdrop while running; a live
indicator (`#translate-status`) in the status bar shows `AI done/total (%)`
and reopens the progress/summary overlay on click. Optional extra prompt
`instruction` is stored in `ai-provider.json` and sent as `--instruction`.
