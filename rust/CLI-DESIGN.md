# CLI design — gtrans (Rust), CLI-Anything applied

Source methodology: HKUDS/CLI-Anything HARNESS.md (Phase 2 design,
Principles & Rules, agent-facing JSON contract, Phase 6.5 SKILL.md
generation), adapted per ADR-009. This app is already a CLI; nothing here
generates a GUI harness. rust-anything governs the port and the
byte-for-byte bar (ADR-004); this file governs the CLI surface only.

## Current surface (Python original, gt/cli.py)

Commands: scan, stage, extract, apply, apply-edits, validate,
export-view, translate, import-folder, build-archives.
`no_args_is_help=True`, completion disabled, help text in Indonesian.
Exit codes: 0 success; 1 validation/rejected/stale/not-ready outcomes;
2 `_fail` errors and provider-stopped translate; Typer/Click usage errors
keep their own codes. Errors print `GAGAL: <message>` to stderr.

Existing machine output: `scan --json` prints the report JSON;
`import-folder` and `build-archives` print one JSON object to stdout and
errors to stderr. Everything else is human text.

## Design rules for the Rust CLI

1. **Additive `--json` everywhere** (HARNESS: "Every command MUST support
   `--json`"). Each command gains `--json`: one JSON object on stdout
   with stable keys mirroring the human summary fields (counts, paths,
   warnings, state), nothing else on stdout. Default mode (no `--json`)
   keeps stdout, stderr and exit codes byte-identical to the Python
   original. `scan --json`, `import-folder` and `build-archives` keep
   their existing JSON shapes exactly.
2. **Deterministic exit codes**, unchanged from the original (0/1/2 as
   above). With `--json`, the exit code still carries the outcome; the
   JSON object carries `state`/`status` so agents never parse prose.
3. **Fail loudly**: error messages stay exact (ADR-004). In `--json` mode
   a failure additionally emits `{"state":"error","error":"<same
   message>"}` on stdout while stderr keeps the original `GAGAL:` line.
   This is new-mode-only behavior, recorded here per ADR-009; it does not
   change any existing invocation.
4. **Idempotent where the original is**: apply-edits already is
   (already_applied); translate resumes from the ledger. The port keeps
   those semantics; no new state files are introduced.
5. **Introspection without MCP**: the dropped MCP status/next/search
   functions (ADR-001) are NOT re-homed. Agents introspect via
   `validate --json`, `export-view` + view.json, and the scan report.
6. **No REPL default**: HARNESS recommends a REPL as default behavior;
   deliberately not adopted. `gtrans` with no args prints help exactly
   like the original (`no_args_is_help`), which agents and scripts
   already rely on, and one-shot subcommands are the agent contract.
7. **No preview surface**: HARNESS preview norms target GUI harnesses;
   this tool's intermediate state is files (PO, sidecar, view.json)
   that agents read directly. Not applicable, recorded so it is a
   decision, not an omission.

## Generated SKILL.md plan (HARNESS Phase 6.5)

Ship `skills/gtrans/SKILL.md` with the Rust version (in the new repo,
ADR-005), generated from the final clap command metadata following
guides/skill-generation.md + templates/SKILL.md.template:

- YAML frontmatter: name `gtrans`, description with trigger wording
  (translate game text, PO workflow, extract/apply).
- Body: install/prerequisites, the extract → translate → validate →
  apply workflow, per-command syntax with `--json` examples, exit-code
  table, error shapes (`GAGAL:` + JSON error object), safety rules
  (game folder read-only, --in-place warning, ledger resume), and the
  explicit note that there is no MCP server.
- Generated after the wave-1 CLI surface freezes; wave 0 only fixes this
  plan. The skill is documentation, never a behavior change.

## Wave-0 application

The front door (rust/app) mirrors the original surface exactly so replay
stays 100%; `--json` additions land command-by-command as each command is
wired to Rust, each covered by new recorded cases. No `--json` flag is
added to a command still falling back to Python, because the original
would reject it and replay would (correctly) go red.
