# CLAUDE.md

Beru is a modern, declarative C++20 package manager and build orchestrator written in Rust.

## Build & Test (Rust workspace)
```powershell
cargo check --workspace
cargo test -p beru-build
cargo test -p beru
cargo build --release
```

## Using Beru
- C++ project workflows: `beru init`, `beru add`, `beru build`, `beru test`, `beru run`, `beru audit`, `beru doctor`, `beru metadata`.
- Built-in MCP server: `beru mcp` (see `.mcp.json` and `skills/beru/SKILL.md`).

## Workspace Layout
- `crates/beru-cli` (`beru` binary) — CLI commands (`build`, `test`, `audit`, `mcp`, etc.)
- `crates/beru-build` — CMake orchestration, fingerprinting, toolchain generation, static memory-safety analyzer
- `crates/beru-core` — ABI profiles, cache paths, filesystem helpers, compiler detection
- `crates/beru-manifest` — `Beru.toml` and `Beru.lock` parsing
- `crates/beru-recipe` — Package recipe resolution and fetching
- `crates/beru-resolve` — PubGrub dependency solver

## Key Invariants
- Keep `beru mcp` `stdout` strictly single-line JSON-RPC 2.0 (logs go to `stderr`).
- `beru test` calls `build::exec_all_targets()` so all CMake targets (including `tests/`) are rebuilt before `ctest`.
- `compute_project_fingerprint()` must hash `src/`, `include/`, and `tests/`.
- See `.agent/ARCHITECTURE.md` and `.agent/RULES.md` for deeper design conventions.
