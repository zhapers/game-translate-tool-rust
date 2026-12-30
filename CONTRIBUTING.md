# Contributing

Thanks for helping make every game translatable. 🎮

## Most useful contributions

1. **A new adapter** for a format GT can't read yet (Unity, Bethesda,
   RPG Maker, Ren'Py, anything).
2. **In-game confirmation** that `apply` output actually loads in a game
   you own. Byte-preservation and roundtrip tests pass; in-game proof
   needs players.
3. **Bug reports** with the format name and a minimal reproduction.
4. **Translation quality** — glossaries, style rules, Indonesian output.

Rough patches are welcome. So is a one-line report that an adapter broke.

## Ground rules

- **Source files are read-only and untrusted.** Never write to the game
  folder by default; every write is atomic; exports keep backups.
- **Byte-for-byte where the format allows.** If your change alters output
  bytes, say so in the PR and show the diff.
- **Fixtures are authored from scratch.** Never commit files copied from
  a real game.
- **No lock-in.** PO/POT stays the canonical translation format.
- **Small, complete changes** beat large speculative ones.

## Development

AI agents: read [AGENTS.md](AGENTS.md) first (repo map, exact
commands, hard rules). Edit on your desktop, push to `main`, and GitHub
Actions builds the Windows portable zip — download it from the run's
Artifacts. Tagged builds (`v*`) become GitHub Releases. Never commit
`target/`, portable folders, or zips; the repo is source-only.

```bash
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The CLI contract is recorded behaviour: stdout, stderr, exit codes, and
output files must stay identical unless a change is deliberate and
documented. `--json` output is additive only — it must never change the
default human-readable output.

## Reporting bugs

Open an issue with:

- the format / game / engine involved,
- the exact command you ran,
- what you expected vs. what happened,
- a minimal reproduction if you can make one (synthetic files only).

## License

By contributing, you agree your contributions are licensed under the
[MIT License](LICENSE).
