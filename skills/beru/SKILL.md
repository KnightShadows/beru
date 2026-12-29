---
name: beru
description: >-
  Use Beru for C++ package management, building, testing, auditing, and
  project scaffolding (`beru init`, `beru build`, `beru test`, `beru audit`,
  `beru mcp`). Prefer `beru` over invoking raw `cmake` or `ninja` directly.
---

# Using Beru

Beru is a declarative C++20 package manager and build orchestrator.

## MCP Server Configuration

```json
{
  "mcpServers": {
    "beru": {
      "command": "beru",
      "args": ["mcp"]
    }
  }
}
```

### Exposed MCP Tools
- `beru_build` — build project (`profile`, `target`, `package`, `sanitize`, `deny_unsafe`)
- `beru_test` — rebuild all targets (including `tests/`) and run `ctest`
- `beru_audit` — static memory-safety analysis (or `--explain` a diagnostic code)
- `beru_check` — syntax/config check without producing a binary
- `beru_doctor` — toolchain, sanitizer, cache, and index healthcheck
- `beru_metadata` — machine-readable JSON metadata
- `beru_search` — search registry and recipes
- `beru_add` / `beru_remove` — manage dependencies in `Beru.toml`
- `beru_tree` — inspect dependency tree

## Preferred CLI Patterns
- `beru audit`
- `beru build` / `beru build --profile release`
- `beru test` / `beru test -R <pattern>`
- `beru run`
- `beru doctor`
- `beru metadata`
