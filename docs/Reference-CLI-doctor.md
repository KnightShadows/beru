# Reference: `beru doctor`

Runs a fast, comprehensive healthcheck of your local C++ toolchain, sanitizer support, optional tooling, cache directory, and package index.

---

## Usage

```bash
beru doctor
```

## What It Checks

| Item | Required | Description |
| :--- | :---: | :--- |
| `git` | Yes | Required for registry index sync and Git dependencies. |
| `cmake` | Yes | Required for project and dependency orchestration. |
| `C++ compiler` | Yes | Detected compiler family, version, stdlib, and path. |
| `ctest` | No | Used by `beru test` to run test suites in parallel. |
| `ninja` | No | Auto-selected by Beru (`-G Ninja`) for faster builds and `compile_commands.json`. |
| `clang-format` | No | Used by `beru fmt` to format C++ sources. |
| `clang-tidy` | No | Used by `beru audit --ast` for AST-level memory analysis. |
| `sanitizers` | No | Probes whether the active compiler can link `address,undefined`. |
| `BERU_HOME` | Yes | Reports the active global cache directory (`~/.beru` or custom `BERU_HOME`). |
| `index` | No | Reports how many packages are present in the local registry index. |

---

## Example

```bash
beru doctor
```

To install missing prerequisites automatically, run [`beru setup --install-prereqs`](Reference-CLI-setup.md).
