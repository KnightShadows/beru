# Changelog

All notable changes to **Beru** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [0.6.12] - 2026-12-29

### ✨ Features
* **Built-in MCP Server (`beru mcp`)**: Added a stdio JSON-RPC 2.0 Model Context Protocol server exposing `beru_build`, `beru_test`, `beru_audit`, `beru_check`, `beru_doctor`, `beru_metadata`, `beru_search`, `beru_add`, `beru_remove`, and `beru_tree` with tracing logs routed to `stderr` so `stdout` stays strictly single-line JSON-RPC.
* **AI Agent & Claude Configs**: Added `CLAUDE.md`, `AGENTS.md`, `.mcp.json`, `.claude/settings.json`, `.agents/rules/beru.md`, and `skills/beru/SKILL.md`.

## [0.6.11] - 2026-12-29

### 🐛 Bug Fixes
* **Rebuild All Targets on `beru test`**: Added internal `exec_all_targets()` in `beru-cli` and switched `beru test` to build with `target = None` so CMake test executables (e.g. `igris_tests`) are always built before running `ctest` instead of skipping them via `--target <package>`.
* **Fingerprint `tests/` Directory**: Included `tests/` alongside `src/` and `include/` in `compute_project_fingerprint()` so editing test files invalidates the `(fresh)` build cache.

## [0.6.10] - 2026-12-28

### 🐛 Bug Fixes & Maintenance
* **Dependency-Change Rebuild Guarantee**: Added `build_project_with_clean(..., clean_first)` and tracked `.beru-deps-fingerprint` in `beru build`. Normal source edits stay incremental, while rebuilt/replaced dependencies pass `--clean-first` to `cmake --build` so Ninja/Make/MSBuild never skip recompilation on same-second filesystem timestamps (fixes macOS CI failure in `test_path_dependency_change_invalidates_cached_build`).
* **Cargo Manifest Warning Cleanup**: Removed unused `workspace.package.homepage` in `Cargo.toml`, removed unused `thiserror` in `beru-recipe`, and moved `tempfile` to `[dev-dependencies]` in `beru-recipe`.

## [0.6.9] - 2026-12-27

### 🛡️ Memory Safety Guard Enhancements
* **New Error `E0110` (`dangling-temp-view`)**: Flags binding a `std::string_view` to a temporary `std::string(...)`, `.str()`, or string concatenation (`a + b`) that is destroyed at the end of the statement.
* **New Warning `W0108` (`c-format-var`)**: Flags passing a non-literal runtime variable as the format string argument to `printf`, `fprintf`, or `snprintf` (format-string vulnerability risk).
* **Explainers & Tests**: Added `beru audit --explain E0110` / `W0108` guides and unit test coverage (`test_dangling_temp_view_and_c_format_var`).

### ⚡ Performance & Windows Reliability
* **5.5× Faster Cold Builds (`nlohmann-json`)**: Added `-DJSON_BuildTests=OFF` to default dependency CMake disables so `nlohmann-json` stops compiling all 168 unit tests (also avoids Windows `cc1plus.exe: out of memory`).
* **Windows Long Paths & Partial Clones**: Passes `-c core.longpaths=true` on Windows `git` operations and uses `--depth 1 --filter=blob:none --no-tags` for smaller/faster git fetches.
* **Cached Dependency Inspection (`.beru-cmake.toml`)**: Persists inspected `CMakeDependency` metadata inside each cached dependency prefix so warm builds skip re-walking `lib/`/`share/` and re-parsing `*Config.cmake`/`*.pc` files.
* **Auto-Detected Compiler Cache & Fast Linker**: Single-pass `PATH` probe (`detect_optional_build_tools`) auto-configures `sccache`/`ccache` and `mold`/`lld` when installed; `which_cached` now caches misses too.
* **Optimized Release Profile**: Added `[profile.release]` with `lto = "thin"`, `codegen-units = 1`, and `strip = true`.

## [0.6.8] - 2026-12-27

### 🐛 Bug Fixes
* **Ad-Hoc Cache Identity & Completion Marker**: `build_adhoc` now prepares dependencies before computing the cache key, hashes each dependency's `source`, `checksum`, and `.beru-meta.json` build key, and requires a `.beru-adhoc-done` marker written after the build succeeds so modified dependencies or interrupted builds are never treated as cache hits.
* **Collision-Free Git Cache Paths**: `BeruCache::git_repo_dir` now appends a short SHA-256 digest of the full URL (`{sanitized}-{hash12}`) so distinct URLs (e.g. `a-b/c` vs `a/b-c`) never collide in `~/.beru/cache/git/`.
* **Duplicate Lockfile Entry Rejection**: `beru_resolve::is_lockfile_consistent` now rejects `Beru.lock` files containing duplicate package names.

## [0.6.7] - 2026-12-27

### 🛡️ Correctness, Cache Identity & Lockfile Reliability
* **Verified Binary Cache Identity (`E010`/stale-cache audit fix)**: Added `compute_dep_build_key` (hashing package identity, checksum, profile, recipe build system/args/commands, sorted dependency names, and path dependency file contents) and `BeruCache::has_build_with_key` checking `.beru-meta.json`. Partial/interrupted installs and modified path dependencies can no longer be served as stale cache hits.
* **Lockfile Consistency Validation**: Added `beru_resolve::is_lockfile_consistent` checking presence, matching `source_display()`, git commit SHA `rev` checksum match, version constraint satisfaction, and reachability (pruning removed deps). In `--offline` mode, `beru build` now rejects inconsistent lockfiles instead of silently proceeding.
* **Strict Version Constraint Validation**: Added `try_version_req_to_range` so invalid constraints (`not-a-version`, `=abc`, `^xyz`, `~bad`, `>=nope`, `<nope`, empty compound segments, or extra segments like `1.2.3.4`) fail loudly instead of silently resolving to the latest version.
* **Dependency Toolchain Propagation**: `build_dependency_cmake_with_jobs` now explicitly passes `-DCMAKE_CXX_COMPILER` from the detected compiler (respecting `CXX`) when no toolchain file or explicit compiler flag is provided.
* **Content-Based Incremental Fingerprints**: `compute_project_fingerprint` now hashes file contents (not just size/mtime), appends cached dependency `.beru-meta.json` build keys in `beru build`, and `beru check` removes `.beru-fingerprint` before configuring so failed/completed syntax-only checks never leave a stale `(fresh)` marker.
* **Concurrent Cache Safety**: Dependency builds run in isolated `tempfile::Builder` build directories instead of shared `source_dir/_beru_build`; both dependency installs and tarball extractions stage into unique sibling `.staging-*` directories and publish atomically under per-destination locks.

### 🧠 Memory Safety Analyzer Accuracy
* **False Positives Fixed**: Added multi-line C++ raw string literal (`R"delim(...)delim"`) tracking, `sizeof`/`decltype` unevaluated operand skipping, `is_plausible_cpp_type` filtering to stop flagging `a * b;` as `W0105`, zero-initialized storage exclusions (`static`/`thread_local`/`inline`/`constexpr`), member/subscript assignment filtering (`this->m = ...`, `arr[i] = ...`) with ownership escape detection, idiomatic `it = v.erase(it);` re-borrowing, and node-based container (`std::list`, `std::map`, `std::set`, etc.) iterator stability rules.
* **New Bugs Caught**: Scoped `W0106` leak detection inside `namespace` functions and inner blocks, `E0104` dangling field/element returns (`&local.field`, `&local[idx]`), `E0105` braced-init dangling views (`std::string_view{s}`, `std::span{v}`), and `W0104` `wcscpy`/`wcscat`.

### 🐛 CLI Bug Fixes
* **`beru setup`**: Fixed Windows user `PATH` quoting/escaping, exact entry matching instead of substring `-notlike`, empty `PATH` leading semicolon, and `PSModulePath` isolation.
* **`beru remove`**: Avoided creating empty `Beru.lock` when none existed and warned explicitly when lockfile refresh fails.
* **`beru vendor`**: Validated lockfile consistency before vendoring, passed `beru_exe_dir` for bundled recipe lookup, and skipped `_beru_build`.
* **`beru update`**: Reported all packages updated/added in `Beru.lock` instead of hiding non-target changes when passed `<pkg>`.
* **`beru install`**: Replaced global `set_current_dir` with `exec_in_dir`, used `project_build_dir` (`build-sanitize/` support), and used exact `PATH` entry matching.
* **`beru test`**: Used `project_build_dir` (`build-sanitize/` support) and fixed CMake multi-config casing (`RelWithDebInfo`, `MinSizeRel`).
* **`beru add`**: Validated version constraints via `try_version_req_to_range` before modifying `Beru.toml`.
* **`beru outdated`**: Reported `Unknown (not found in index)` instead of falsely claiming `Up to date` when version lookup fails.

## [0.6.6] - 2026-12-27

### 🐛 Bug Fixes
* **Windows `beru self-update` Zip Extraction**: Replaced PowerShell `Expand-Archive` (which broke when `pwsh` passed its `PSModulePath` to Windows PowerShell 5.1) with built-in `tar -xf` and a safe `powershell -NoProfile` (`PSModulePath` cleared) `[System.IO.Compression.ZipFile]::ExtractToDirectory` 2-arg fallback with single-quote path escaping.
* **Duplicate Log Output**: Removed the duplicate `Downloading` word in `beru self-update` output.
* **Regression Test**: Added Windows `.zip` override test (`test_beru_self_update_override_zip_source`).

## [0.6.5] - 2026-12-27

### 🐛 Bug Fixes & Maintenance
* **Consistent CMake Ninja Auto-Selection**: Tracked fresh configure state separately from `pass_toolchain_flag` in `cmake_configure` so dependencies (`toolchain_file = None`) and root/ad-hoc projects always select the same generator/compiler on hosts with both MSVC and MinGW installed. Fixes `vendor` linking errors (`undefined reference`) and `fmt` flag mismatches (`/utf-8` passed to MinGW `c++.exe`) on Windows CI.
* **Cargo Manifest Cleanup**: Removed unused workspace dependency `tokio`, redundant `homepage.workspace = true` fields across crates, unused `thiserror` in `beru-core`, unused `beru-manifest` in `beru-recipe`, and moved `tempfile` to `[dev-dependencies]` in `beru-core`.

## [0.6.4] - 2026-12-27

### 🚀 Performance, Cargo/Rust Parity & Tooling
* **No-Op Build Fingerprinting**: Added `.beru-fingerprint` tracking (`compute_project_fingerprint`) over `profile`, `target`, `Beru.toml`, `Beru.lock`, `CMakeLists.txt`, `beru-toolchain.cmake`, and `src/` + `include/` metadata. Unchanged rebuilds print `(fresh)` and skip spawning CMake entirely.
* **Ninja Auto-Selection**: Automatically passes `-G Ninja` on fresh configures when `ninja` is available (and skips auto-selection on Windows MSVC without `VSINSTALLDIR` to avoid missing `vcvars64` environments).
* **Topological Parallel Dependency Builds with Job Budget**: Builds independent dependency DAG layers concurrently via `std::thread::scope` with a capped per-package job budget (`max(1, total_jobs / layer_len)`) to prevent CPU/RAM oversubscription.
* **`rustc`-Style Secondary Labeled Spans**: Renders inline secondary spans (`----- freed here`, `allocated here`, `value moved here`, `owner freed here`, `container mutated here`, `previously freed here`) in `format_safety_report`.
* **New Safety Rule `W0107` (`thread-ref-capture`)**: Flags `std::thread([&...` capturing local stack references across threads.
* **SARIF 2.1.0 & Fix Preview**: Added `beru audit --format sarif|json|text` (keeping `--json` shorthand) and `beru audit --fix --dry-run`.
* **`beru new --strict-safety`**: Scaffolds projects with `[safety] strict = true` enabled by default.
* **`beru doctor`**: Unified healthcheck for `git`, `cmake`, `ctest`, C++ compiler, `ninja`, `clang-format`, `clang-tidy`, sanitizer link support, `BERU_HOME`, and local index package count.
* **`beru metadata --format-version 1`**: Outputs canonical JSON metadata for the project or workspace (inspired by `cargo metadata`).
* **Documentation**: Added [docs/Reference-CLI-doctor.md](docs/Reference-CLI-doctor.md) and updated `README.md`, `docs/SUMMARY.md`, `docs/Reference-CLI.md`, `docs/Reference-CLI-audit.md`, and `docs/Reference-CLI-new.md`.

## [0.6.3] - 2026-12-27

### 🛡️ Built-in Memory Safety Guard
* **Static C++ Memory & Borrow Analyzer**: Zero-dependency analyzer running automatically on `beru check`, `beru build`, and `beru run` (including ad-hoc scripts) with Rust-style diagnostics (`error[E010x]`, `warning[W010x]`, source spans, `= note:`, `= help:`).
  * **Errors**: `E0101` (`double-free`), `E0102` (`use-after-free`), `E0103` (`alloc-mismatch`), `E0104` (`dangling-return`), `E0105` (`dangling-view`), `E0106` (`use-after-move`), `E0107` (`dangling-alias`), `E0108` (`delete-managed-ptr`), `E0109` (`invalidated-ref`).
  * **Warnings**: `W0101` (`raw-new`), `W0102` (`raw-delete`), `W0103` (`c-alloc`), `W0104` (`unsafe-c-func`), `W0105` (`uninitialized-pointer`), `W0106` (`potential-leak`).
  * Supports branch-scoped `alloc`/`free` tracking (`} else {`), raw string literals (`R"(...)"`), member access filtering, UTF-8 preservation, and inline suppressions (`// beru-allow: <code>`, `// beru-allow-unsafe`).
* **`beru audit` Command**: Added dedicated audit command supporting `--strict` (`--deny-unsafe`), `--json`, `--explain <CODE>`, `--fix` (auto-initializes uninitialized raw pointers to `nullptr`), and optional `--ast` (`clang-tidy` integration when installed).
* **Compiler Safety Warnings**: Injects cross-platform memory-safety warning flags into `beru-toolchain.cmake` (`-Wreturn-local-addr`, `-Wuninitialized`, `-Warray-bounds`, `-Wnull-dereference`, `-Wfree-nonheap-object` on GNU, `-Wdangling` on Clang, `/w14172`, `/w14700`, `/w14703` on MSVC).
* **Smarter Sanitizer Integration**: Added cached compiler sanitizer link probing (`probe_sanitizer_support`) with actionable platform hints, isolated `build-sanitize/` directories (cleaned by `beru clean`), and Rust-style ASan/LSan/UBSan runtime crash summaries in `beru run`.
* **`[safety]` Manifest Configuration & CLI Flags**: Added `[safety]` (`enabled`, `strict`, `sanitize`, `sanitizers`, `compiler-warnings`, `ignore`) in `Beru.toml` plus `--deny-unsafe`, `--no-safety`, and `--sanitize` flags on `build`, `check`, and `run`.
* **Documentation**: Added [docs/Reference-CLI-audit.md](docs/Reference-CLI-audit.md) and updated `README.md`, `docs/SUMMARY.md`, `docs/Reference-CLI.md`, `docs/Reference-Manifest-BeruToml.md`, and CLI command references.

## [0.6.2] - 2026-11-10

### ⚡ Performance & Internal Architecture
* **Toolchain & Compiler Probe Caching**: Caches compiler detection (`(CXX, PATH)`) in memory and persists compiler metadata + C++20/23/26 feature probe results under `~/.beru/cache/toolchain-probe.toml` keyed by compiler binary fingerprint to skip redundant subprocess spawns and test compiles.
* **Cached Tool Lookups**: Shared in-memory PATH resolution cache (`which_cached`) eliminates repeated PATH walks for `cmake`, `sh`, and `ctest`.
* **Parallel Dependency Prep & Single-Pass Inspection**: Overlaps uncached non-vendored source fetches, parallelizes cached dependency prefix introspection, reuses already-loaded `recipe.toml` files, skips redundant prefix scans in `generate_toolchain_cmake_with_config`, and skips reading `*ConfigVersion.cmake` files.
* **HTTP Pooling & Immutable Git SHA Short-Circuit**: Reuses a pooled `reqwest::blocking::Client` with per-destination fetch locking and skips remote `git fetch` / `git ls-remote` when an immutable 40-char commit SHA is already present or pinned.
* **Incremental Write-If-Changed**: Avoids rewriting unchanged `beru-toolchain.cmake`, `beru-override.cmake`, `CMakeLists.txt` (ad-hoc), and `Beru.lock` files so CMake preserves timestamps and skips unnecessary reconfigures.
* **Batched `beru fmt`**: Groups `clang-format --check` and `-i` calls into bounded command-line batches instead of spawning one subprocess per source file, with single-file fallback only on failing batches.
* **Faster `beru search`**: Reads only the `[package]` section via `Recipe::read_package_metadata` and inspects only the latest semver directory per package in the registry index.
* **Job Propagation & Shared Helpers**: Propagated `BERU_JOBS` into `beru test` (`ctest -j`), deduplicated build/check toolchain preparation, and added `.agent/` architecture/performance onboarding docs.

## [0.6.1] - 2026-11-10

### 🐛 Bug Fixes & Improvements
* **Automatic CMake/Include Introspection**: Inspects installed dependency prefixes for CMake package configs (`*Config.cmake` / `*-config.cmake`), imported targets (`*Targets.cmake`), `INTERFACE_INCLUDE_DIRECTORIES`, `pkg-config` `.pc` include flags, and compiled libraries on disk—fixing header-only and nested-include packages (such as `eigen` under `include/eigen3` with `Eigen3::Eigen`) even when recipes omit `[export]` metadata.
* **No Bogus Linker Flags for Header-Only Packages**: Avoids emitting fallback raw `-l<pkg>` library links in `beru-toolchain.cmake` when a dependency is header-only or installs no libraries under `lib/`/`lib64/`.
* **Recipe Schema Compatibility**: Added `args` alias for `cmake-args` in `[build]` (plus snake_case `[export]` aliases) to support community index recipes.
* **CMake Cache & Toolchain Reuse**: Validates `build/CMakeCache.txt` before re-configuring to eliminate spurious `CMAKE_TOOLCHAIN_FILE` unused-CLI warnings and reset stale build caches automatically.

## [0.6.0] - 2026-11-09

### 🚀 Major New Features & Enhancements

#### Toolchain & Environment Management
* **`beru setup`**: Automated C++ prerequisite healthcheck and configuration tool (similar to `rustup`). Probes and reports status for `git`, `cmake` ($\ge$ 3.20), C++ compilers (`clang++`, `g++`, MSVC `cl.exe`), `ninja`, and user `PATH`. Supports `--check` for CI pipelines and `--install-prereqs` for automated system package manager remediation (`winget`, `brew`, `apt-get`, `dnf`, `pacman`).
* **`beru self-update`**: In-place atomic binary updater querying official GitHub Releases. Implements Windows executable lock resolution via `.old` file swapping and cleanup, Unix atomic permission replacement, and mirror overrides (`BERU_SELF_UPDATE_URL`).
* **Windows & Unix Installers**: Introduced `install.ps1` for PowerShell on Windows (installs to `~/.beru/bin`, sets User `PATH`, runs `beru setup`) and updated `install.sh` for Linux/macOS.

#### Dependency Lifecycle & Discovery
* **`beru vendor [PATH]`**: Packages all locked project dependencies locally into `./vendor/<pkg>-<version>/` with self-contained `recipe.toml` definitions, enabling hermetic, air-gapped enterprise builds via `beru build --offline`.
* **`beru fmt`**: Automatically formats all C++ project and workspace source files (`.cpp`, `.hpp`, `.cc`, `.cxx`, `.h`, `.c`) in place or checks formatting (`--check`) using `clang-format`.
* **`beru search <query>`**: Search for packages by name and description across the local registry index (`~/.beru/index/`), bundled recipes, and embedded fallbacks.
* **`beru remove <pkg>` / `beru rm`**: Cleanly drop dependencies from `Beru.toml` using AST-preserving edits, automatically re-syncing `Beru.lock`.
* **`beru update [pkg]`**: Re-resolve and advance locked dependencies to their highest semver-compatible releases.
* **`beru outdated`**: Aligned comparison table highlighting available package updates across registry, embedded, and local recipes.
* **`beru install` & `beru uninstall`**: Compile executable C++ packages under Release profile and globally link them into `~/.beru/bin` for system-wide availability.

#### Build Ergonomics, Interoperability & IDE Support
* **Monorepo Workspaces (`[workspace]`)**: First-class support for multi-library, multi-executable repositories with a single unified `Beru.lock` and topological compilation.
* **LSP Auto-Export**: Automatically exports `compile_commands.json` to the project root on `beru build`/`run` and cleans it on `beru clean` for out-of-the-box `clangd`, Neovim, and VS Code support.
* **Standalone CMake & Presets**: Guarded `beru_link_dependencies` with `if(COMMAND ...)` and generated `CMakePresets.json` with `CMAKE_EXPORT_COMPILE_COMMANDS=ON` for standalone CMake and IDE compatibility.
* **Global `--offline` Flag**: Strict air-gapped build mode disabling network fetches and failing fast with actionable messages if dependencies are un-cached.
* **Declarative Compiler Profiles & System Dependencies**: Support for `[profile.dev]` / `[profile.release]` (`warnings = "strict"`, `sanitizers`, `opt-level`, `lto`) and `[system-dependencies]` with automatic CMake `find_package` / `pkg-config` probing and fallback recipes.
* **Recipe Authoring Tools**: Added `beru recipe init <pkg>` and `beru recipe lint` to streamline authoring packages for the global index.

### 🐛 Bug Fixes & Reliability
* **Manifest Validation**: Aligned package naming validation in `beru new` and `beru init` to reject invalid characters early with actionable suggestions.
* **Embedded Fallback Recipes**: Embedded core recipes (`fmt`, `gtest`, `nlohmann_json`, `spdlog`) into the binary to ensure offline zero-context builds succeed on fresh installs.
* **Detailed Conflict Proofs**: Formatted PubGrub derivation trees to surface step-by-step human-readable proofs when resolution fails, silencing noisy internal tracing filters.
* **Tarball Safety**: Replaced panicking `.expect()` calls with proper error propagation when tarball SHA-256 checksums are missing or archives are corrupt.
* **Archive & Linker Fixes**: Added `.tgz` archive support, automatic corrupted cache eviction, `lib64` library linking, and deduplicated recipe resolutions.
* **Static Musl Binaries**: Added `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` release targets to release workflows for true statically linked single-binary distribution.

---

## [0.5.6] - Prior Baseline
* Initial baseline version.
