# Glossary — game-translate-tool domain terms

Original term → meaning → Rust name (type/module/function). Add terms as
units bring them; every unit names the same thing the same way.

| Term | Meaning | Rust name |
| --- | --- | --- |
| unit | One translatable text segment extracted from a game file | `Unit` |
| uid | Stable identifier of a unit, carried in PO comments/sidecar | `uid: String` (field name kept) |
| PO / POT | gettext portable object file holding msgid/msgstr pairs | `PoFile` |
| msgid / msgstr | Source text / translated text in a PO entry | `msgid`, `msgstr` (field names kept) |
| sidecar | JSON file next to the PO with source hashes, roots and unit metadata | `Sidecar` |
| ledger | TSV record of applied/translated units, used to resume and to avoid re-sending | `Ledger` |
| fuzzy | PO flag: translation needs review; excluded from apply unless `--include-fuzzy` | `fuzzy: bool` |
| adapter | Format plugin that extracts/applies one game file format (larian loca, w3strings, locres, kcd xml pak, csv/json generic, lua table, po_native, f4_strings) | `Adapter` trait |
| provider | Translation backend (`fake` offline, `ollama` local LLM) | `Provider` trait |
| ProviderError | Provider failure that stops the run (not a per-unit problem) | `ProviderError` |
| scan | Inventory of candidate language files in a game folder, read-only | `scan` command / `scan_game` |
| stage | Copy selected candidates into a project folder with hash verification + manifest | `stage` command / `stage_selected` |
| extract | Scan language files and write PO + sidecar | `extract` command / `extract_project` |
| apply | Write PO translations back into game files | `apply` command / `apply_project` |
| apply-edits | Apply a GUI delta JSON (edits/<batch_id>.json) to the PO | `apply-edits` command / `apply_edits` |
| batch_id | Identifier of one GUI edit batch; re-applying is idempotent | `batch_id: String` |
| export-view | Export PO to compact view.json for the review GUI | `export-view` command / `write_view` |
| validate | Check PO invariants: uid, empty target, tokens, forbidden characters | `validate` command / `validate_po` |
| translate | Fill empty msgstr via a provider, saving ledger + PO | `translate` command / `translate_po` |
| import-folder | Copy a source folder/files, unpack archives, parse workspace copies | `import-folder` command / `import_folder` |
| build-archives | Build verified full ZIP/Unreal archives from a workspace | `build-archives` command / `build_archives` |
| locale | Target language code (default `id`) | `locale: String` |
| repak | Vendored third-party binary for Unreal pak handling (ADR-007) | external binary, not ported |
