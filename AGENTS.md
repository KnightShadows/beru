# AGENTS.md

Instructions for AI coding agents working in **Beru**.

## Toolchain
- Rust workspace (edition 2024): `cargo check --workspace`, `cargo test -p beru-build`, `cargo build --release`.
- Built-in MCP server: `beru mcp` (configured in `.mcp.json`).

## Rules
- Keep `beru mcp` `stdout` strictly single-line JSON-RPC 2.0; route tracing logs to `stderr`.
- Ensure `beru test` always builds all CMake targets (via `exec_all_targets()`) and fingerprints `tests/`.
- Follow existing architecture docs in `.agent/ARCHITECTURE.md` and `.agent/RULES.md`.
