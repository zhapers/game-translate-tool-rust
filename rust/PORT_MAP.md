# Port map: game-translate-tool

1 of 3 units have a Rust port; no original changed since it was recorded.

| Stage | Done | Progress |
| --- | ---: | --- |
| Ported | 1 of 3 units | `███████░░░░░░░░░░░░░` 33% |
| Recorded | 1 of 1 port | `████████████████████` 100% |
| Matching the original | 1 of 1 port | `████████████████████` 100% |
| Gate passed | 1 of 1 port | `████████████████████` 100% |
| Switched on | 0 of 1 port | `░░░░░░░░░░░░░░░░░░░░` 0% |

**Next:** `gt/providers/` (gate passed): switch it on with `rust-anything enable rust/providers-rs`.

## Ports

| Unit | Crate | Status | Cases | Last diff | Last gate | Next step |
| --- | --- | --- | ---: | ---: | --- | --- |
| [`gt/providers/`](../gt/providers/) | [`rust/providers-rs`](../rust/providers-rs) | gate passed | 453 | 453/453 | passed | switch it on with `rust-anything enable rust/providers-rs` |

## Not ported yet

In the order `analyze` suggests.

| Unit | Status | Lines | Exports | Readiness |
| --- | --- | ---: | ---: | ---: |
| [`gt/`](../gt/) | caution | 6088 | 138 | 0 |
| [`scripts/`](../scripts/) | caution | 2096 | 49 | 0 |

## Port details

### `gt/providers/` in `rust/providers-rs`

- **Status:** gate passed
- **Next step:** switch it on with `rust-anything enable rust/providers-rs`
- **Source:** [`gt/providers/__init__.py`](../gt/providers/__init__.py), [`gt/providers/base.py`](../gt/providers/base.py), [`gt/providers/fake.py`](../gt/providers/fake.py), [`gt/providers/ollama.py`](../gt/providers/ollama.py)
- **Crate:** [`rust/providers-rs`](../rust/providers-rs), Python (`pyo3`): [`src/port.rs`](../rust/providers-rs/src/port.rs), [`cases.jsonl`](../rust/providers-rs/cases.jsonl), [`rust-anything.json`](../rust/providers-rs/rust-anything.json)
- **Recording:** 453 cases, 480.9 KB
- **Original:** unchanged
- **Last diff:** 453/453 cases match, 2026-12-30
- **Last gate:** passed, 453/453 cases match, 2026-12-30
- **Speed:** not measured (`rust-anything report` measures it)
- **In Rust:** `build_prompt`
- **Kept in the original:** `ProviderError`, `Provider`, `FakeProvider`, `OllamaProvider`, `make_provider`
- **Switched on:** no
- **Last change:** none

Regenerate with `rust-anything map --write`. Commit this file: when the original changes upstream, the next map marks every port whose recording it outdated.
