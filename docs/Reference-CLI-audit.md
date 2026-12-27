# Reference: `beru audit`

Audits C++ source files (`src/` and `include/`) for common memory safety defects using Beru's built-in static analyzer, emitting Rust-style diagnostics with source spans, notes, and fix suggestions.

---

## Usage

```bash
beru audit [OPTIONS]
```

## Options

| Flag | Description |
| :--- | :--- |
| `--strict`, `--deny-unsafe` | Exit with a non-zero status code if any memory safety finding is reported. |
| `--json` | Shorthand for `--format json`. |
| `--format <FMT>` | Output format: `text` (default), `json`, or `sarif` (SARIF 2.1.0 for GitHub Actions). |
| `--explain <CODE>` | Print a `rustc --explain`-style guide with unsafe vs. safe C++ examples for a rule (e.g. `E0106`, `E0109`, `W0107`). |
| `--fix` | Automatically apply behavior-preserving fixes (`W0105`: initialize raw pointers to `nullptr`), preserving indentation, comments, and line endings. |
| `--dry-run` | Preview fixes without modifying any files (use with `--fix`). |
| `--ast` | Run optional AST-level checks via `clang-tidy` when installed on `PATH` and `compile_commands.json` exists. |

---

## Examples

```bash
# Audit the current project or all workspace members
beru audit

# Fail CI on any memory safety finding
beru audit --strict

# Machine-readable report for editors / CI
beru audit --json

# Learn how to fix a specific rule
beru audit --explain E0109

# Automatically initialize uninitialized raw pointers to nullptr
beru audit --fix --strict

# Run deeper compiler-grade AST analysis when clang-tidy is installed
beru build && beru audit --ast
```

---

## Built-in Rule Reference

### Errors (`E010x`)

| Code | Rule | What It Detects |
| :--- | :--- | :--- |
| `E0101` | `double-free` | Calling `delete` / `delete[]` / `free()` twice on the same pointer in the same branch scope. |
| `E0102` | `use-after-free` | Accessing a pointer after `delete` / `delete[]` / `free()` without reassignment. |
| `E0103` | `alloc-mismatch` | Mismatched allocator/deallocator (`new` vs `delete[]`, `new[]` vs `delete`, `new` vs `free()`, `malloc` vs `delete`). |
| `E0104` | `dangling-return` | Returning `&local_var` for a non-static local stack variable. |
| `E0105` | `dangling-view` | Returning `.c_str()`, `.data()`, `std::string_view`, or `std::span` backed by a local owning variable. |
| `E0106` | `use-after-move` | Reading a variable after `std::move(x)` before reassigning it. |
| `E0107` | `dangling-alias` | Using a raw pointer or reference alias (`int& r = *p;`, `int* q = p;`) after the owner `p` is freed. |
| `E0108` | `delete-managed-ptr` | Calling `delete` / `free()` on `.get()` from a smart pointer (causes double free). |
| `E0109` | `invalidated-ref` | Using a container iterator, pointer, or reference after `push_back`, `emplace_back`, `clear`, `resize`, `erase`, `pop_back`, or `reserve`. |

### Warnings (`W010x`)

| Code | Rule | What It Detects |
| :--- | :--- | :--- |
| `W0101` | `raw-new` | Raw `new` / `new[]` allocation (suggests `std::make_unique`, `std::make_shared`, or `std::vector`). |
| `W0102` | `raw-delete` | Manual `delete` / `delete[]` deallocation. |
| `W0103` | `c-alloc` | C heap APIs (`malloc`, `calloc`, `realloc`, `free`) in C++ code. |
| `W0104` | `unsafe-c-func` | Unbounded C string/input functions (`strcpy`, `strcat`, `sprintf`, `vsprintf`, `gets`). |
| `W0105` | `uninitialized-pointer` | Raw pointer declared without initialization (auto-fixable via `--fix`). |
| `W0106` | `potential-leak` | Local heap allocation with no matching `delete`/`free()`, `return`, `std::move`, or smart-pointer transfer before function exit. |
| `W0107` | `thread-ref-capture` | Spawning `std::thread` with a `[&]` reference capture that risks dangling references or data races. |

---

## Inline Suppressions

Suppress individual rules on a specific line using comments:

```cpp
int* p = new int(42); // beru-allow: raw-new
delete p;             // beru-allow: W0102
```

To suppress all rules on a line:

```cpp
int* raw = new int(1); // beru-allow-unsafe
```

---

## Related Flags on `build`, `check`, and `run`

The static memory analyzer runs automatically on `beru check`, `beru build`, and `beru run` (including ad-hoc `beru run script.cpp`):

- `--deny-unsafe` — fail the command on any finding (same as `strict = true` in `[safety]`).
- `--no-safety` — skip the static analyzer and memory-safety compiler warning flags for this invocation.
- `--sanitize` — enable runtime sanitizers (`address`, `undefined`) in an isolated `build-sanitize/` directory, probing compiler support before invoking CMake.

See the [`[safety]` section of `Beru.toml`](Reference-Manifest-BeruToml.md#6-the-safety-section) for persistent project configuration.
