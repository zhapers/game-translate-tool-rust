# Port rules

Behavior the port must keep exactly, learned from corrections. Every agent prompt rust-anything writes includes these rules. Edit them by hand, or add one with `rust-anything rules --add`.

- File outputs byte-for-byte identical to Python original; error text and exit codes exact (ADR-004).
- MCP removed entirely including MCP-only functions; CLI only, agent-native --json additive only (ADR-001, ADR-009).
