---
trigger: always_on
---

# Beru Workspace Rules

- Use `beru` (`beru build`, `beru test`, `beru audit`, `beru run`, `beru init`) for all C++ project workflows instead of invoking raw `cmake` / `ninja` directly.
- Keep `beru mcp` `stdout` strictly single-line JSON-RPC 2.0 (logs routed to `stderr`).
- Run `cargo check --workspace` and relevant `cargo test` crates after editing Rust code.
