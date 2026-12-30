---
name: gtrans
description: Translate game text via the gtrans CLI — scan a game folder, extract strings to a PO file, translate, validate, and apply back without breaking original files. Use when asked to translate/localize game files (Larian loca, Witcher w3strings, KCD XML, Fallout strings, Unreal locres, CSV/JSON/Lua/PO) or to run the extract → translate → validate → apply workflow. There is no MCP server; drive the CLI with --json.
---

# gtrans

One binary, twelve subcommands, `--json` on every command. Default output is
human text (Indonesian); with `--json`, stdout is one JSON object and
errors also emit `{"state":"error","error":"<message>"}` on stdout while
stderr keeps the `GAGAL: <message>` line. Usage errors (bad flags/paths)
stay Click-style text on stderr with exit `2`, even with `--json`.

Exit codes: `0` success; `1` validation/rejected/stale/not-ready;
`2` errors (`GAGAL:`) and usage errors.

## Workflow

```sh
gtrans scan <game-dir> --out scan-report.json --json   # inventory, read-only
gtrans stage scan-report.json --dest <project-dir> --json
gtrans extract <game-dir> -o work/project.po --adapter larian_contentlist --json
gtrans translate work/project.po --provider fake --json        # offline
gtrans translate work/project.po --provider openai \
  --base-url https://api.openai.com/v1 --model gpt-4o-mini --json
gtrans ai-provider --base-url http://localhost:11434/v1 --json
gtrans ai-translate request.json --base-url https://api.openai.com/v1 \
  --model gpt-4o-mini --json
gtrans validate work/project.po --json
gtrans export-view work/project.po -o work/view.json --json
gtrans apply work/project.po -o <out-dir> --json
gtrans apply-edits work/project.po edits/<batch>.json --json
gtrans import-folder <source> --project <workspace> --json
gtrans build-archives <workspace> --out <out-dir> --json
```

Adapters: `larian_contentlist`, `w3strings`, `kcd_xml`, `f4_strings`,
`csv`, `json`, `lua`, `po`, `locres` (aliases accepted).

## Providers

OpenAI-compatible only: `--provider openai` (aliases `openai-compatible`,
`openrouter`, `groq`) with explicit `--base-url` and `--model`. HTTPS is
supported; local servers use `--base-url http://localhost:11434/v1`. API key
comes from the env var named by `--api-key-env` (default `GTRANS_API_KEY`),
never argv/logs. The old `ollama` provider is removed (`provider tidak
dikenal: ollama`). `ai-provider` lists models (`GET {base-url}/models`);
`ai-translate` takes `{"items":[{"uid","source"}]}` JSON and returns
`results` + `errors`.

## Safety rules

- Game folder is read-only: never write scan reports or outputs inside it.
- `apply --in-place` overwrites source files; prefer `-o <out-dir>` and
  only use `--in-place` when the user explicitly asks.
- `translate` resumes from `<po>.ledger.tsv`; re-running after a provider
  failure is safe. `--force` retranslates everything.
- A PO file travels with its sidecar `<po>.meta.json`; keep them together.
- `validate` before `apply`. Exit `1` means violations were printed
  (tab-separated `severity, code, uid, detail`, or JSON with `--json`).

## Introspection

No MCP status/search tools exist. Inspect state with
`validate --json`, `export-view` + `view.json`, and the scan report JSON.
