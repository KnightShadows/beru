use anyhow::Result;
use console::style;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Severity of a built-in memory safety diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafetySeverity {
    /// High-confidence memory bug (e.g. double free, use-after-free, allocation mismatch, dangling return).
    Error,
    /// Potentially unsafe memory pattern (e.g. raw `new`/`delete`, C allocation, unsafe C string function, uninitialized pointer).
    Warning,
}

/// A single Rust-style memory safety diagnostic emitted by Beru's static analyzer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafetyDiagnostic {
    /// Short diagnostic code (e.g. `"E0102"`, `"W0101"`).
    pub code: &'static str,
    /// Human-readable rule slug (e.g. `"use-after-free"`, `"raw-new"`).
    pub rule: &'static str,
    /// Diagnostic severity.
    pub severity: SafetySeverity,
    /// Primary error or warning message.
    pub message: String,
    /// Source file path.
    pub file: PathBuf,
    /// 1-indexed line number.
    pub line: usize,
    /// 1-indexed byte column on that line.
    pub column: usize,
    /// Original source line text for snippet rendering.
    pub line_text: String,
    /// Caret underline length.
    pub span_len: usize,
    /// Optional explanatory note (rendered as `= note: ...`).
    pub note: Option<String>,
    /// Optional remediation hint (rendered as `= help: ...`).
    pub help: Option<String>,
}

/// Aggregated results of scanning a C++ project for memory safety issues.
#[derive(Debug, Clone, Default)]
pub struct SafetyReport {
    /// Number of C++ source/header files scanned.
    pub files_scanned: usize,
    /// Collected diagnostics ordered by file and line number.
    pub diagnostics: Vec<SafetyDiagnostic>,
}

impl SafetyReport {
    /// Count of [`SafetySeverity::Error`] diagnostics.
    pub fn error_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == SafetySeverity::Error)
            .count()
    }

    /// Count of [`SafetySeverity::Warning`] diagnostics.
    pub fn warning_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == SafetySeverity::Warning)
            .count()
    }

    /// Whether any error or warning was reported.
    pub fn has_findings(&self) -> bool {
        !self.diagnostics.is_empty()
    }
}

/// Configuration passed into Beru's static memory safety analyzer.
#[derive(Debug, Clone, Default)]
pub struct SafetyOptions<'a> {
    /// Rule codes or slugs to suppress (e.g. `["W0101", "raw-new"]`).
    pub ignore: &'a [String],
}

impl SafetyOptions<'_> {
    fn is_ignored(&self, code: &str, rule: &str) -> bool {
        self.ignore
            .iter()
            .any(|item| item.eq_ignore_ascii_case(code) || item.eq_ignore_ascii_case(rule))
    }
}

const CXX_SAFETY_EXTENSIONS: &[&str] = &["cpp", "cc", "cxx", "hpp", "hxx", "h", "ixx"];

/// Scan `src/` and `include/` inside `project_dir` for C++ memory safety issues.
///
/// Uses a bounded recursive walk over project source directories only, skipping
/// generated build outputs, vendored dependencies, and hidden directories.
pub fn analyze_project_memory_safety(
    project_dir: &Path,
    options: &SafetyOptions<'_>,
) -> Result<SafetyReport> {
    let mut files = Vec::new();
    for subdir in ["src", "include"] {
        let dir = project_dir.join(subdir);
        if dir.is_dir() {
            collect_project_cxx_files(&dir, 0, 8, &mut files);
        }
    }
    files.sort();
    files.dedup();

    let mut report = SafetyReport {
        files_scanned: files.len(),
        diagnostics: Vec::new(),
    };

    for file in files {
        let Ok(content) = std::fs::read_to_string(&file) else {
            continue;
        };
        let mut file_diags = analyze_cpp_source(&file, &content, options);
        report.diagnostics.append(&mut file_diags);
    }

    Ok(report)
}

fn collect_project_cxx_files(dir: &Path, depth: usize, max_depth: usize, out: &mut Vec<PathBuf>) {
    if depth > max_depth {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str.starts_with('.')
                || matches!(
                    name_str,
                    "build" | "_beru_build" | "target" | "vendor" | "recipes" | "node_modules"
                )
            {
                continue;
            }
            collect_project_cxx_files(&path, depth + 1, max_depth, out);
        } else if ft.is_file()
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
            && CXX_SAFETY_EXTENSIONS
                .iter()
                .any(|cand| ext.eq_ignore_ascii_case(cand))
        {
            out.push(path);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AllocKind {
    NewScalar,
    NewArray,
    CApi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FreeKind {
    DeleteScalar,
    DeleteArray,
    CFree,
}

impl FreeKind {
    fn label(self) -> &'static str {
        match self {
            FreeKind::DeleteScalar => "delete",
            FreeKind::DeleteArray => "delete[]",
            FreeKind::CFree => "free()",
        }
    }
}

#[derive(Debug, Clone)]
struct AllocRecord {
    kind: AllocKind,
    line: usize,
    column: usize,
    line_text: String,
    depth: usize,
    freed: bool,
    escaped: bool,
    suppressed_leak: bool,
}

#[derive(Debug, Clone)]
struct FreedRecord {
    kind: FreeKind,
    line: usize,
    depth: usize,
}

#[derive(Debug, Clone)]
struct MovedRecord {
    line: usize,
    depth: usize,
}

#[derive(Debug, Clone)]
struct AliasRecord {
    source: String,
    depth: usize,
}

#[derive(Debug, Clone)]
struct ContainerBorrowRecord {
    container: String,
    depth: usize,
}

#[derive(Debug, Clone)]
struct InvalidatedRecord {
    container: String,
    mutation: &'static str,
    line: usize,
    depth: usize,
}

#[derive(Debug, Clone)]
struct LocalVar {
    is_static: bool,
    is_pointer_or_ref: bool,
    is_node_container: bool,
    depth: usize,
}

#[derive(Default)]
struct ScopeTracker {
    brace_depth: usize,
    allocs: HashMap<String, AllocRecord>,
    freed: HashMap<String, FreedRecord>,
    moved: HashMap<String, MovedRecord>,
    aliases: HashMap<String, AliasRecord>,
    borrows: HashMap<String, ContainerBorrowRecord>,
    invalidated: HashMap<String, InvalidatedRecord>,
    locals: HashMap<String, LocalVar>,
}

impl ScopeTracker {
    fn on_brace_close(&mut self, file: &Path, diagnostics: &mut Vec<SafetyDiagnostic>) {
        let closing_depth = self.brace_depth;
        self.locals.retain(|_, v| v.depth < closing_depth);
        self.freed.retain(|_, v| v.depth < closing_depth);
        self.moved.retain(|_, v| v.depth < closing_depth);
        self.aliases.retain(|_, v| v.depth < closing_depth);
        self.borrows.retain(|_, v| v.depth < closing_depth);
        self.invalidated.retain(|_, v| v.depth < closing_depth);
        if closing_depth <= 1 {
            // Leaving a top-level scope: report any remaining unfreed non-escaping allocations.
            let mut leaked: Vec<(String, AllocRecord)> = self
                .allocs
                .drain()
                .filter(|(_, rec)| !rec.freed && !rec.escaped && !rec.suppressed_leak)
                .collect();
            leaked.sort_by_key(|(_, rec)| rec.line);
            for (var, rec) in leaked {
                diagnostics.push(make_leak_diagnostic(file, var, rec));
            }
            self.freed.clear();
            self.moved.clear();
            self.aliases.clear();
            self.borrows.clear();
            self.invalidated.clear();
        } else {
            // Leaving an inner scope (including functions inside namespaces or `if`/`for` blocks):
            // report allocations declared inside this scope that never escaped or got freed.
            let mut leaked: Vec<(String, AllocRecord)> = Vec::new();
            self.allocs.retain(|var, rec| {
                if rec.depth >= closing_depth {
                    if !rec.freed && !rec.escaped && !rec.suppressed_leak {
                        leaked.push((var.clone(), rec.clone()));
                    }
                    false
                } else {
                    true
                }
            });
            leaked.sort_by_key(|(_, rec)| rec.line);
            for (var, rec) in leaked {
                diagnostics.push(make_leak_diagnostic(file, var, rec));
            }
        }
        self.brace_depth = self.brace_depth.saturating_sub(1);
    }

    fn apply_braces(&mut self, line: &str, file: &Path, diagnostics: &mut Vec<SafetyDiagnostic>) {
        // Walk braces in source order so lines like `} else {` close the previous
        // branch scope before opening the next one.
        for b in line.bytes() {
            match b {
                b'{' => self.brace_depth += 1,
                b'}' => self.on_brace_close(file, diagnostics),
                _ => {}
            }
        }
    }
}

/// Analyze a single C++ source file string for common memory safety defects.
pub fn analyze_cpp_source(
    file: &Path,
    source: &str,
    options: &SafetyOptions<'_>,
) -> Vec<SafetyDiagnostic> {
    let mut diagnostics = Vec::new();
    let mut tracker = ScopeTracker::default();
    let mut in_block_comment = false;
    let mut raw_string_delim: Option<String> = None;

    for (idx, raw_line) in source.lines().enumerate() {
        let line_no = idx + 1;
        let sanitized =
            strip_comments_and_literals(raw_line, &mut in_block_comment, &mut raw_string_delim);
        let trimmed = sanitized.trim();

        if trimmed.is_empty() || trimmed.starts_with('#') {
            tracker.apply_braces(&sanitized, file, &mut diagnostics);
            continue;
        }

        let line_lower = raw_line.to_ascii_lowercase();
        let allow_all = line_lower.contains("beru-allow-unsafe");
        let is_suppressed = |code: &str, rule: &str| -> bool {
            options.is_ignored(code, rule)
                || allow_all
                || is_inline_allowed(&line_lower, code, rule)
        };

        // 1. Track simple local variable declarations for dangling return checks.
        if let Some((var_name, local)) = parse_local_var_decl(trimmed, tracker.brace_depth) {
            tracker.locals.insert(var_name, local);
        }

        // 2. Detect returning address of a local non-static variable (`return &x;`).
        if let Some((col, var_name)) = find_dangling_return(&sanitized, &tracker)
            && !is_suppressed("E0104", "dangling-return")
        {
            diagnostics.push(SafetyDiagnostic {
                code: "E0104",
                rule: "dangling-return",
                severity: SafetySeverity::Error,
                message: format!("cannot return reference to local variable `{var_name}`"),
                file: file.to_path_buf(),
                line: line_no,
                column: col,
                line_text: raw_line.to_string(),
                span_len: var_name.len() + 1,
                note: Some(format!(
                    "`{var_name}` is destroyed when the current function returns"
                )),
                help: Some(
                    "return by value, return a smart pointer (`std::unique_ptr`), or pass an output parameter"
                        .to_string(),
                ),
            });
        }

        // 2b. Detect returning a dangling view/pointer into a local container (`return s.c_str();`, `return vec.data();`, `return std::string_view(s);`).
        if let Some((col, var_name, view_desc)) = find_dangling_view_return(&sanitized, &tracker)
            && !is_suppressed("E0105", "dangling-view")
        {
            diagnostics.push(SafetyDiagnostic {
                code: "E0105",
                rule: "dangling-view",
                severity: SafetySeverity::Error,
                message: format!("returning {view_desc} backed by local variable `{var_name}`"),
                file: file.to_path_buf(),
                line: line_no,
                column: col,
                line_text: raw_line.to_string(),
                span_len: var_name.len(),
                note: Some(format!(
                    "`{var_name}` is destroyed when the function returns, leaving the returned view/pointer dangling"
                )),
                help: Some(
                    "return the owning `std::string` or `std::vector` by value instead"
                        .to_string(),
                ),
            });
        }

        // Mark allocations returned directly or transferred to owning containers/smart pointers as escaped.
        for (var, rec) in &mut tracker.allocs {
            if is_alloc_escape_line(&sanitized, var) {
                rec.escaped = true;
            }
        }

        // 3. Detect allocations (`new`, `new[]`, `malloc`, `calloc`, `realloc`).
        let assigned_var = parse_assigned_ident(trimmed);
        let has_new_array = find_new_expr(&sanitized, true);
        let has_new_scalar = if has_new_array.is_some() {
            None
        } else {
            find_new_expr(&sanitized, false)
        };

        if let Some(col) = has_new_array {
            if let Some(ref var) = assigned_var {
                let var_col = sanitized.find(var.as_str()).map(|p| p + 1).unwrap_or(col);
                tracker.allocs.insert(
                    var.clone(),
                    AllocRecord {
                        kind: AllocKind::NewArray,
                        line: line_no,
                        column: var_col,
                        line_text: raw_line.to_string(),
                        depth: tracker.brace_depth,
                        freed: false,
                        escaped: false,
                        suppressed_leak: is_suppressed("W0106", "potential-leak"),
                    },
                );
                tracker.freed.remove(var);
                tracker.moved.remove(var);
            }
            if !is_suppressed("W0101", "raw-new") {
                diagnostics.push(SafetyDiagnostic {
                    code: "W0101",
                    rule: "raw-new",
                    severity: SafetySeverity::Warning,
                    message: "manual heap allocation with `new[]` detected".to_string(),
                    file: file.to_path_buf(),
                    line: line_no,
                    column: col,
                    line_text: raw_line.to_string(),
                    span_len: 3,
                    note: Some(
                        "raw `new[]` transfers manual ownership and risks memory leaks on early returns or exceptions"
                            .to_string(),
                    ),
                    help: Some(
                        "prefer `std::vector<T>` or `std::make_unique<T[]>(n)` for automatic cleanup"
                            .to_string(),
                    ),
                });
            }
        } else if let Some(col) = has_new_scalar {
            if let Some(ref var) = assigned_var {
                let var_col = sanitized.find(var.as_str()).map(|p| p + 1).unwrap_or(col);
                tracker.allocs.insert(
                    var.clone(),
                    AllocRecord {
                        kind: AllocKind::NewScalar,
                        line: line_no,
                        column: var_col,
                        line_text: raw_line.to_string(),
                        depth: tracker.brace_depth,
                        freed: false,
                        escaped: false,
                        suppressed_leak: is_suppressed("W0106", "potential-leak"),
                    },
                );
                tracker.freed.remove(var);
                tracker.moved.remove(var);
            }
            if !is_suppressed("W0101", "raw-new") {
                diagnostics.push(SafetyDiagnostic {
                    code: "W0101",
                    rule: "raw-new",
                    severity: SafetySeverity::Warning,
                    message: "manual heap allocation with `new` detected".to_string(),
                    file: file.to_path_buf(),
                    line: line_no,
                    column: col,
                    line_text: raw_line.to_string(),
                    span_len: 3,
                    note: Some(
                        "raw `new` transfers manual ownership and risks memory leaks if not deleted on every path"
                            .to_string(),
                    ),
                    help: Some(
                        "prefer `std::make_unique<T>(...)` or `std::make_shared<T>(...)`"
                            .to_string(),
                    ),
                });
            }
        }

        // Track reassignment to non-alloc expression (e.g. `p = nullptr;`, `it = other;`)
        // as clearing freed/moved/invalidated/alias state.
        if has_new_array.is_none()
            && has_new_scalar.is_none()
            && let Some(ref var) = assigned_var
            && find_c_alloc_call(&sanitized).is_none()
            && !is_rhs_using_ident(trimmed, var)
        {
            tracker.freed.remove(var);
            tracker.moved.remove(var);
            tracker.invalidated.remove(var);
            tracker.aliases.remove(var);
            if trimmed.contains("nullptr") || trimmed.contains("NULL") {
                tracker.allocs.remove(var);
            }
        }

        // 4. Detect C allocation / deallocation functions (`malloc`, `calloc`, `realloc`, `free`).
        if let Some((col, func_name)) = find_c_alloc_call(&sanitized) {
            if let Some(ref var) = assigned_var {
                let var_col = sanitized.find(var.as_str()).map(|p| p + 1).unwrap_or(col);
                tracker.allocs.insert(
                    var.clone(),
                    AllocRecord {
                        kind: AllocKind::CApi,
                        line: line_no,
                        column: var_col,
                        line_text: raw_line.to_string(),
                        depth: tracker.brace_depth,
                        freed: false,
                        escaped: false,
                        suppressed_leak: is_suppressed("W0106", "potential-leak"),
                    },
                );
                tracker.freed.remove(var);
                tracker.moved.remove(var);
            }
            if !is_suppressed("W0103", "c-alloc") {
                diagnostics.push(SafetyDiagnostic {
                    code: "W0103",
                    rule: "c-alloc",
                    severity: SafetySeverity::Warning,
                    message: format!("unsafe C heap allocation `{func_name}(...)` in C++ code"),
                    file: file.to_path_buf(),
                    line: line_no,
                    column: col,
                    line_text: raw_line.to_string(),
                    span_len: func_name.len(),
                    note: Some(
                        "C allocation skips constructors/destructors and requires manual `free()`"
                            .to_string(),
                    ),
                    help: Some(
                        "prefer `std::vector<T>`, `std::string`, or `std::make_unique<T>(...)`"
                            .to_string(),
                    ),
                });
            }
        }

        // 5. Detect `delete`, `delete[]`, and `free(...)` — including double-free and alloc-mismatch.
        let free_event = find_delete_stmt(&sanitized).or_else(|| find_free_call(&sanitized));
        if let Some((col, free_kind, target_var)) = free_event {
            if free_kind == FreeKind::CFree && !is_suppressed("W0103", "c-alloc") {
                diagnostics.push(SafetyDiagnostic {
                    code: "W0103",
                    rule: "c-alloc",
                    severity: SafetySeverity::Warning,
                    message: format!("manual C deallocation `free({target_var})` in C++ code"),
                    file: file.to_path_buf(),
                    line: line_no,
                    column: col,
                    line_text: raw_line.to_string(),
                    span_len: 4,
                    note: Some(
                        "manual `free()` does not run destructors and risks double-free or leaks"
                            .to_string(),
                    ),
                    help: Some("prefer RAII containers or smart pointers".to_string()),
                });
            } else if free_kind != FreeKind::CFree && !is_suppressed("W0102", "raw-delete") {
                diagnostics.push(SafetyDiagnostic {
                    code: "W0102",
                    rule: "raw-delete",
                    severity: SafetySeverity::Warning,
                    message: format!(
                        "manual deallocation `{} {target_var}` detected",
                        free_kind.label()
                    ),
                    file: file.to_path_buf(),
                    line: line_no,
                    column: col,
                    line_text: raw_line.to_string(),
                    span_len: free_kind.label().len(),
                    note: Some(
                        "manual `delete` is error-prone across branches and exceptions".to_string(),
                    ),
                    help: Some(
                        "let `std::unique_ptr` or `std::shared_ptr` manage ownership automatically"
                            .to_string(),
                    ),
                });
            }

            if let Some(prev_free) = tracker.freed.get(&target_var) {
                if !is_suppressed("E0101", "double-free") {
                    diagnostics.push(SafetyDiagnostic {
                        code: "E0101",
                        rule: "double-free",
                        severity: SafetySeverity::Error,
                        message: format!("double free of pointer `{target_var}`"),
                        file: file.to_path_buf(),
                        line: line_no,
                        column: col,
                        line_text: raw_line.to_string(),
                        span_len: free_kind.label().len().max(target_var.len()),
                        note: Some(format!(
                            "`{target_var}` was already freed with `{}` on line {}",
                            prev_free.kind.label(),
                            prev_free.line
                        )),
                        help: Some(format!(
                            "set `{target_var} = nullptr;` after freeing, or switch to `std::unique_ptr`"
                        )),
                    });
                }
            } else {
                if let Some(alloc) = tracker.allocs.get(&target_var)
                    && let Some(mismatch_msg) = alloc_mismatch_message(alloc.kind, free_kind)
                    && !is_suppressed("E0103", "alloc-mismatch")
                {
                    diagnostics.push(SafetyDiagnostic {
                        code: "E0103",
                        rule: "alloc-mismatch",
                        severity: SafetySeverity::Error,
                        message: format!(
                            "mismatched deallocation for `{target_var}`: {mismatch_msg}"
                        ),
                        file: file.to_path_buf(),
                        line: line_no,
                        column: col,
                        line_text: raw_line.to_string(),
                        span_len: free_kind.label().len(),
                        note: Some(format!(
                            "`{target_var}` was allocated on line {}",
                            alloc.line
                        )),
                        help: Some(
                            "match `new` with `delete`, `new[]` with `delete[]`, and `malloc` with `free` — or use smart pointers"
                                .to_string(),
                        ),
                    });
                }
                if let Some(alloc) = tracker.allocs.get_mut(&target_var) {
                    alloc.freed = true;
                }
                tracker.freed.insert(
                    target_var.clone(),
                    FreedRecord {
                        kind: free_kind,
                        line: line_no,
                        depth: tracker.brace_depth,
                    },
                );
                // Any alias/reference bound to `target_var` is now dangling too (E0107).
                let mut dangling_aliases = Vec::new();
                for (alias, rec) in &tracker.aliases {
                    if rec.source == target_var && alias != &target_var {
                        dangling_aliases.push((alias.clone(), rec.depth));
                    }
                }
                for (alias, _) in dangling_aliases {
                    tracker.freed.insert(
                        alias,
                        FreedRecord {
                            kind: free_kind,
                            line: line_no,
                            depth: tracker.brace_depth,
                        },
                    );
                }
            }
        } else if !tracker.freed.is_empty() {
            // 6. Detect use-after-free / dangling-alias of previously freed pointers.
            let mut reported_uaf = Vec::new();
            for (var, freed) in &tracker.freed {
                if freed.line == line_no {
                    continue;
                }
                if let Some(col) = find_identifier_usage(&sanitized, var) {
                    let is_alias = tracker.aliases.contains_key(var);
                    let (code, rule) = if is_alias {
                        ("E0107", "dangling-alias")
                    } else {
                        ("E0102", "use-after-free")
                    };
                    if !is_suppressed(code, rule) {
                        reported_uaf.push((var.clone(), col, freed.kind, freed.line, is_alias));
                    }
                }
            }
            for (var, col, kind, freed_line, is_alias) in reported_uaf {
                if is_alias {
                    let src = tracker
                        .aliases
                        .get(&var)
                        .map(|a| a.source.as_str())
                        .unwrap_or("owner");
                    diagnostics.push(SafetyDiagnostic {
                        code: "E0107",
                        rule: "dangling-alias",
                        severity: SafetySeverity::Error,
                        message: format!("dangling alias `{var}` used after `{src}` was freed"),
                        file: file.to_path_buf(),
                        line: line_no,
                        column: col,
                        line_text: raw_line.to_string(),
                        span_len: var.len(),
                        note: Some(format!(
                            "`{src}` was freed with `{}` on line {freed_line}",
                            kind.label()
                        )),
                        help: Some(
                            "do not retain raw pointer/reference aliases past the owner's lifetime"
                                .to_string(),
                        ),
                    });
                } else {
                    diagnostics.push(SafetyDiagnostic {
                        code: "E0102",
                        rule: "use-after-free",
                        severity: SafetySeverity::Error,
                        message: format!("use of freed pointer `{var}` after `{}`", kind.label()),
                        file: file.to_path_buf(),
                        line: line_no,
                        column: col,
                        line_text: raw_line.to_string(),
                        span_len: var.len(),
                        note: Some(format!(
                            "`{var}` was freed with `{}` on line {freed_line}",
                            kind.label()
                        )),
                        help: Some(format!(
                            "do not access `{var}` after freeing it; set `{var} = nullptr;` or use `std::unique_ptr`"
                        )),
                    });
                }
            }
        }

        // 7. Detect buffer-overflow-prone C string/input functions.
        if let Some((col, func_name, replacement)) = find_unsafe_c_func(&sanitized)
            && !is_suppressed("W0104", "unsafe-c-func")
        {
            diagnostics.push(SafetyDiagnostic {
                code: "W0104",
                rule: "unsafe-c-func",
                severity: SafetySeverity::Warning,
                message: format!("unsafe C function `{func_name}` can cause buffer overflows"),
                file: file.to_path_buf(),
                line: line_no,
                column: col,
                line_text: raw_line.to_string(),
                span_len: func_name.len(),
                note: Some(
                    "this function does not bound writes to the destination buffer size"
                        .to_string(),
                ),
                help: Some(format!("prefer {replacement}")),
            });
        }

        // 8. Detect uninitialized raw pointer declarations (`int* p;`).
        if let Some((col, ptr_name)) = find_uninitialized_pointer(trimmed, &sanitized)
            && !is_suppressed("W0105", "uninitialized-pointer")
        {
            diagnostics.push(SafetyDiagnostic {
                code: "W0105",
                rule: "uninitialized-pointer",
                severity: SafetySeverity::Warning,
                message: format!("raw pointer `{ptr_name}` declared without initialization"),
                file: file.to_path_buf(),
                line: line_no,
                column: col,
                line_text: raw_line.to_string(),
                span_len: ptr_name.len(),
                note: Some(
                    "dereferencing an uninitialized pointer causes undefined behavior".to_string(),
                ),
                help: Some(format!(
                    "initialize explicitly: e.g. `{ptr_name} = nullptr;` or use a smart pointer"
                )),
            });
        }

        // 9. Detect use-after-`std::move` (Rust-like moved value check).
        if !tracker.moved.is_empty() {
            let mut reported_uam = Vec::new();
            for (var, moved) in &tracker.moved {
                if moved.line == line_no {
                    continue;
                }
                if let Some(col) = find_identifier_usage(&sanitized, var)
                    && !is_suppressed("E0106", "use-after-move")
                {
                    reported_uam.push((var.clone(), col, moved.line));
                }
            }
            for (var, col, moved_line) in reported_uam {
                diagnostics.push(SafetyDiagnostic {
                    code: "E0106",
                    rule: "use-after-move",
                    severity: SafetySeverity::Error,
                    message: format!("use of moved value `{var}`"),
                    file: file.to_path_buf(),
                    line: line_no,
                    column: col,
                    line_text: raw_line.to_string(),
                    span_len: var.len(),
                    note: Some(format!(
                        "`{var}` was moved with `std::move({var})` on line {moved_line}"
                    )),
                    help: Some(format!(
                        "do not read `{var}` after moving from it, or assign a new value to `{var}` first"
                    )),
                });
            }
        }

        if let Some(moved_var) = find_std_move_var(&sanitized) {
            if let Some(alloc) = tracker.allocs.get_mut(&moved_var) {
                alloc.escaped = true;
            }
            tracker.moved.insert(
                moved_var,
                MovedRecord {
                    line: line_no,
                    depth: tracker.brace_depth,
                },
            );
        }

        // 10. Detect `delete p.get();` / `free(p.get());` on smart-pointer-owned memory (E0108).
        if let Some((col, owner)) = find_delete_managed_get(&sanitized)
            && !is_suppressed("E0108", "delete-managed-ptr")
        {
            diagnostics.push(SafetyDiagnostic {
                code: "E0108",
                rule: "delete-managed-ptr",
                severity: SafetySeverity::Error,
                message: format!("deleting raw pointer obtained from `{owner}.get()`"),
                file: file.to_path_buf(),
                line: line_no,
                column: col,
                line_text: raw_line.to_string(),
                span_len: owner.len() + 6,
                note: Some(
                    "the smart pointer still owns this allocation and will free it again on destruction (double free)"
                        .to_string(),
                ),
                help: Some(format!("call `{owner}.reset()` instead of deleting `.get()`")),
            });
        }

        // 11. Detect use of invalidated container iterator/pointer/reference (E0109, Rust E0502 analogue).
        if !tracker.invalidated.is_empty() {
            let mut reported_inv = Vec::new();
            for (var, inv) in &tracker.invalidated {
                if inv.line == line_no {
                    continue;
                }
                if let Some(col) = find_identifier_usage(&sanitized, var)
                    && !is_suppressed("E0109", "invalidated-ref")
                {
                    reported_inv.push((
                        var.clone(),
                        col,
                        inv.container.clone(),
                        inv.mutation,
                        inv.line,
                    ));
                }
            }
            for (var, col, container, mutation, inv_line) in reported_inv {
                diagnostics.push(SafetyDiagnostic {
                    code: "E0109",
                    rule: "invalidated-ref",
                    severity: SafetySeverity::Error,
                    message: format!(
                        "use of `{var}` invalidated by `{container}.{mutation}(...)`"
                    ),
                    file: file.to_path_buf(),
                    line: line_no,
                    column: col,
                    line_text: raw_line.to_string(),
                    span_len: var.len(),
                    note: Some(format!(
                        "`{container}` was mutated with `{mutation}()` on line {inv_line}, which may reallocate or invalidate borrows"
                    )),
                    help: Some(format!(
                        "re-acquire `{var}` from `{container}` after mutating it, or store an index instead"
                    )),
                });
            }
        }

        // 11b. Detect `std::thread([&...` capturing local stack references across threads (W0107).
        if let Some(col) = find_thread_ref_capture(&sanitized)
            && !is_suppressed("W0107", "thread-ref-capture")
        {
            diagnostics.push(SafetyDiagnostic {
                code: "W0107",
                rule: "thread-ref-capture",
                severity: SafetySeverity::Warning,
                message: "thread lambda captures local variables by reference (`[&]`)".to_string(),
                file: file.to_path_buf(),
                line: line_no,
                column: col,
                line_text: raw_line.to_string(),
                span_len: 3,
                note: Some(
                    "if the thread outlives the current scope or detaches, captured references dangle and cause data races"
                        .to_string(),
                ),
                help: Some(
                    "prefer capturing by value (`[=]`), moving owned values, or joining before scope exit"
                        .to_string(),
                ),
            });
        }

        // 11c. Detect `std::string_view` bound to a temporary `std::string` (E0110).
        if let Some((col, view_var, desc)) = find_dangling_temp_view(&sanitized)
            && !is_suppressed("E0110", "dangling-temp-view")
        {
            diagnostics.push(SafetyDiagnostic {
                code: "E0110",
                rule: "dangling-temp-view",
                severity: SafetySeverity::Error,
                message: format!("`{view_var}` borrows from a temporary object ({desc})"),
                file: file.to_path_buf(),
                line: line_no,
                column: col,
                line_text: raw_line.to_string(),
                span_len: view_var.len(),
                note: Some(
                    "the temporary object is destroyed at the end of this statement, leaving the view dangling"
                        .to_string(),
                ),
                help: Some(
                    "store the owning `std::string` in a named variable first, or change the variable type to `std::string`"
                        .to_string(),
                ),
            });
        }

        // 11d. Detect non-literal format string passed to C printf-family functions (W0108).
        if let Some((col, func_name, arg_name)) = find_c_format_var(&sanitized)
            && !is_suppressed("W0108", "c-format-var")
        {
            diagnostics.push(SafetyDiagnostic {
                code: "W0108",
                rule: "c-format-var",
                severity: SafetySeverity::Warning,
                message: format!(
                    "format string argument `{arg_name}` to `{func_name}` is not a string literal"
                ),
                file: file.to_path_buf(),
                line: line_no,
                column: col,
                line_text: raw_line.to_string(),
                span_len: func_name.len(),
                note: Some(
                    "passing untrusted runtime strings as a format string risks arbitrary reads/writes or crashes"
                        .to_string(),
                ),
                help: Some(format!(
                    "use `{func_name}(\"%s\", {arg_name})`, `std::cout`, or `std::format`/`fmt::print`"
                )),
            });
        }

        // Track mutations that can invalidate iterators/pointers/references into containers.
        if let Some((container, mutation)) = find_container_mutation(&sanitized) {
            let is_node_container = tracker
                .locals
                .get(&container)
                .is_some_and(|l| l.is_node_container);
            // Node-based containers (`std::list`, `std::map`, `std::set`, ...) keep existing
            // iterators/references valid on `push_back`/`emplace_back`/`reserve`.
            let invalidates_existing =
                !is_node_container || matches!(mutation, "clear" | "erase" | "resize" | "pop_back");
            if invalidates_existing {
                let mut newly_invalidated = Vec::new();
                for (borrow_var, b) in &tracker.borrows {
                    if b.container == container {
                        newly_invalidated.push(borrow_var.clone());
                    }
                }
                for borrow_var in newly_invalidated {
                    tracker.invalidated.insert(
                        borrow_var,
                        InvalidatedRecord {
                            container: container.clone(),
                            mutation,
                            line: line_no,
                            depth: tracker.brace_depth,
                        },
                    );
                }
            }
        }

        // Track new container borrows (`auto it = v.begin();`, `auto& r = v[0];`, `auto* p = v.data();`).
        if let Some((borrow_var, container)) = find_container_borrow(&sanitized) {
            tracker.borrows.insert(
                borrow_var.clone(),
                ContainerBorrowRecord {
                    container,
                    depth: tracker.brace_depth,
                },
            );
            tracker.invalidated.remove(&borrow_var);
        }

        // Track simple pointer/reference aliases (`int& r = *p;`, `int* q = p;`, `auto q = p;`).
        if let Some((alias_var, source_var)) = find_ptr_or_ref_alias(trimmed, &tracker) {
            tracker.aliases.insert(
                alias_var,
                AliasRecord {
                    source: source_var,
                    depth: tracker.brace_depth,
                },
            );
        }

        tracker.apply_braces(&sanitized, file, &mut diagnostics);
    }

    diagnostics
}

fn is_inline_allowed(line_lower: &str, code: &str, rule: &str) -> bool {
    let Some(pos) = line_lower.find("beru-allow:") else {
        return false;
    };
    let rest = &line_lower[pos + "beru-allow:".len()..];
    let code_low = code.to_ascii_lowercase();
    let rule_low = rule.to_ascii_lowercase();
    rest.split([',', ' ', '\t', '*'])
        .map(str::trim)
        .any(|tok| tok == code_low || tok == rule_low)
}

fn alloc_mismatch_message(alloc: AllocKind, free: FreeKind) -> Option<&'static str> {
    match (alloc, free) {
        (AllocKind::NewScalar, FreeKind::DeleteArray) => {
            Some("allocated with `new` but freed with `delete[]`")
        }
        (AllocKind::NewArray, FreeKind::DeleteScalar) => {
            Some("allocated with `new[]` but freed with `delete`")
        }
        (AllocKind::NewScalar | AllocKind::NewArray, FreeKind::CFree) => {
            Some("allocated with `new` but freed with `free()`")
        }
        (AllocKind::CApi, FreeKind::DeleteScalar | FreeKind::DeleteArray) => {
            Some("allocated with C allocator but freed with `delete`")
        }
        _ => None,
    }
}

fn make_leak_diagnostic(file: &Path, var: String, rec: AllocRecord) -> SafetyDiagnostic {
    SafetyDiagnostic {
        code: "W0106",
        rule: "potential-leak",
        severity: SafetySeverity::Warning,
        message: format!("allocated pointer `{var}` may leak when scope exits"),
        file: file.to_path_buf(),
        line: rec.line,
        column: rec.column,
        line_text: rec.line_text,
        span_len: var.len(),
        note: Some(
            "no matching `delete`, `free()`, `return`, or smart-pointer transfer was found in this scope"
                .to_string(),
        ),
        help: Some(
            "wrap the allocation in `std::unique_ptr` / `std::vector`, or free it on every exit path"
                .to_string(),
        ),
    }
}

/// Replace comments and string/character literals with spaces while preserving byte offsets
/// and valid UTF-8 sequences outside comments/literals.
fn strip_comments_and_literals(
    line: &str,
    in_block_comment: &mut bool,
    raw_string_delim: &mut Option<String>,
) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;

    while i < bytes.len() {
        if let Some(delim) = raw_string_delim.as_deref() {
            let close_pat = format!("){delim}\"");
            if let Some(rel) = line[i..].find(&close_pat) {
                let end = i + rel + close_pat.len();
                for _ in i..end {
                    out.push(' ');
                }
                i = end;
                *raw_string_delim = None;
            } else {
                for _ in i..bytes.len() {
                    out.push(' ');
                }
                break;
            }
            continue;
        }

        if *in_block_comment {
            if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                out.push(' ');
                out.push(' ');
                i += 2;
                *in_block_comment = false;
            } else {
                out.push(' ');
                i += 1;
            }
            continue;
        }

        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            for _ in i..bytes.len() {
                out.push(' ');
            }
            break;
        }

        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            out.push(' ');
            out.push(' ');
            i += 2;
            *in_block_comment = true;
            continue;
        }

        // Skip single-line and multi-line C++ raw string literals like R"(...)" or R"delim(...)delim".
        if bytes[i] == b'R'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'"'
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
            && let Some(open_paren_rel) = line[i + 2..].find('(')
        {
            let delim = &line[i + 2..i + 2 + open_paren_rel];
            let content_start = i + 2 + open_paren_rel + 1;
            let close_pat = format!("){delim}\"");
            if let Some(rel) = line[content_start..].find(&close_pat) {
                let end = content_start + rel + close_pat.len();
                for _ in i..end {
                    out.push(' ');
                }
                i = end;
            } else {
                for _ in i..bytes.len() {
                    out.push(' ');
                }
                *raw_string_delim = Some(delim.to_string());
                break;
            }
            continue;
        }

        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            out.push(' ');
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    out.push(' ');
                    i += 1;
                    break;
                }
                out.push(' ');
                i += 1;
            }
            continue;
        }

        let ch = line[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn find_word(line: &str, word: &str) -> Option<usize> {
    let h = line.as_bytes();
    let n = word.as_bytes();
    let mut start = 0;
    while start + n.len() <= h.len() {
        let rel = line[start..].find(word)?;
        let pos = start + rel;
        let left_ok = pos == 0 || !is_ident_byte(h[pos - 1]);
        let right_idx = pos + n.len();
        let right_ok = right_idx >= h.len() || !is_ident_byte(h[right_idx]);
        if left_ok && right_ok {
            return Some(pos);
        }
        start = pos + 1;
    }
    None
}

fn find_new_expr(line: &str, array_form: bool) -> Option<usize> {
    let pos = find_word(line, "new")?;
    // Ignore `operator new`, placement `new (buf)`, and `::new` declarations.
    if line[..pos].trim_end().ends_with("operator") {
        return None;
    }
    let after = line[pos + 3..].trim_start();
    if after.is_empty()
        || after.starts_with('(')
        || after.starts_with(';')
        || after.starts_with(')')
    {
        return None;
    }
    // Check for top-level `[` before constructor `(`, `{`, or statement end `;`
    // so `new int(arr[0])` is classified as scalar `new`, not `new[]`.
    let mut is_arr = false;
    let mut angle_depth = 0usize;
    for b in after.bytes() {
        match b {
            b'<' => angle_depth += 1,
            b'>' => angle_depth = angle_depth.saturating_sub(1),
            b'(' | b'{' | b';' | b',' if angle_depth == 0 => break,
            b'[' if angle_depth == 0 => {
                is_arr = true;
                break;
            }
            _ => {}
        }
    }
    if is_arr == array_form {
        Some(pos + 1)
    } else {
        None
    }
}

fn parse_assigned_ident(trimmed: &str) -> Option<String> {
    let eq_pos = trimmed.find('=')?;
    // Ignore `==`, `!=`, `<=`, `>=`.
    let prev = trimmed.as_bytes().get(eq_pos.wrapping_sub(1)).copied();
    let next = trimmed.as_bytes().get(eq_pos + 1).copied();
    if next == Some(b'=') || matches!(prev, Some(b'!' | b'<' | b'>' | b'=')) {
        return None;
    }
    let lhs = trimmed[..eq_pos].trim();
    // Ignore member/subscript assignments (`obj.p = ...`, `this->p = ...`, `arr[i] = ...`)
    // so they are not misclassified as local variable declarations or leaks.
    if lhs.contains('.') || lhs.contains("->") || lhs.contains('[') {
        return None;
    }
    lhs.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .rfind(|s| !s.is_empty())
        .map(str::to_string)
}

fn is_rhs_using_ident(trimmed: &str, ident: &str) -> bool {
    let Some(eq_pos) = trimmed.find('=') else {
        return false;
    };
    find_word(&trimmed[eq_pos + 1..], ident).is_some()
}

fn find_c_alloc_call(line: &str) -> Option<(usize, &'static str)> {
    for func in ["malloc", "calloc", "realloc"] {
        if let Some(pos) = find_word(line, func) {
            let after = line[pos + func.len()..].trim_start();
            if after.starts_with('(') {
                return Some((pos + 1, func));
            }
        }
    }
    None
}

fn find_delete_stmt(line: &str) -> Option<(usize, FreeKind, String)> {
    let pos = find_word(line, "delete")?;
    if line[..pos].trim_end().ends_with("operator") {
        return None;
    }
    // Ignore `= delete;` deleted special member functions.
    if line[..pos].trim_end().ends_with('=') {
        return None;
    }
    let after = line[pos + "delete".len()..].trim_start();
    let (kind, rest) = if let Some(stripped) = after.strip_prefix("[]") {
        (FreeKind::DeleteArray, stripped.trim_start())
    } else {
        (FreeKind::DeleteScalar, after)
    };
    let ident_len = rest.bytes().take_while(|&b| is_ident_byte(b)).count();
    if ident_len == 0 {
        return None;
    }
    let var = rest[..ident_len].to_string();
    Some((pos + 1, kind, var))
}

fn find_free_call(line: &str) -> Option<(usize, FreeKind, String)> {
    let pos = find_word(line, "free")?;
    let after = line[pos + 4..].trim_start();
    let inner = after.strip_prefix('(')?;
    let close = inner.find(')')?;
    let arg = inner[..close].trim();
    if arg.is_empty() || !arg.bytes().all(is_ident_byte) {
        return None;
    }
    Some((pos + 1, FreeKind::CFree, arg.to_string()))
}

fn find_identifier_usage(line: &str, var: &str) -> Option<usize> {
    // Skip simple `var = nullptr;` re-nulling lines.
    let trimmed = line.trim();
    if let Some(eq_pos) = trimmed.find('=')
        && let Some(lhs) = parse_assigned_ident(trimmed)
        && lhs == var
        && !is_rhs_using_ident(trimmed, var)
        && (trimmed[eq_pos + 1..].contains("nullptr") || trimmed[eq_pos + 1..].contains("NULL"))
    {
        return None;
    }

    let h = line.as_bytes();
    let mut start = 0;
    while start + var.len() <= h.len() {
        let rel = line[start..].find(var)?;
        let pos = start + rel;
        let left_ok = pos == 0 || !is_ident_byte(h[pos - 1]);
        let right_idx = pos + var.len();
        let right_ok = right_idx >= h.len() || !is_ident_byte(h[right_idx]);
        if left_ok && right_ok {
            let before = line[..pos].trim_end();
            // Skip member/scope accesses like `obj.p`, `ptr->p`, or `ns::p`,
            // and unevaluated contexts like `sizeof(p)` or `decltype(p)`.
            let in_unevaluated = before
                .strip_suffix('(')
                .map(str::trim_end)
                .is_some_and(|b| b.ends_with("sizeof") || b.ends_with("decltype"));
            if !(before.ends_with('.')
                || before.ends_with("->")
                || before.ends_with("::")
                || in_unevaluated)
            {
                return Some(pos + 1);
            }
        }
        start = pos + 1;
    }
    None
}

fn find_unsafe_c_func(line: &str) -> Option<(usize, &'static str, &'static str)> {
    const RULES: [(&str, &str); 7] = [
        ("strcpy", "`std::string` assignment or `strncpy`"),
        ("strcat", "`std::string::append` or `strncat`"),
        ("wcscpy", "`std::wstring` assignment or `wcsncpy`"),
        ("wcscat", "`std::wstring::append` or `wcsncat`"),
        ("sprintf", "`snprintf` or `std::format`"),
        ("vsprintf", "`vsnprintf`"),
        ("gets", "`std::getline` or `fgets`"),
    ];
    for (func, replacement) in RULES {
        if let Some(pos) = find_word(line, func) {
            let after = line[pos + func.len()..].trim_start();
            if after.starts_with('(') {
                return Some((pos + 1, func, replacement));
            }
        }
    }
    None
}

fn parse_local_var_decl(trimmed: &str, depth: usize) -> Option<(String, LocalVar)> {
    if depth == 0 || !trimmed.ends_with(';') || trimmed.starts_with("return ") {
        return None;
    }
    let before_semi = trimmed.trim_end_matches(';').trim();
    let decl_part = before_semi.split('=').next()?.trim();
    // Skip function prototypes / calls ending with `)` unless constructor-like.
    if decl_part.contains('(') || decl_part.contains("->") || decl_part.contains('.') {
        return None;
    }
    let tokens: Vec<&str> = decl_part.split_whitespace().collect();
    if tokens.len() < 2 {
        return None;
    }
    let is_static = tokens.contains(&"static");
    let first = tokens[0];
    if matches!(
        first,
        "return"
            | "delete"
            | "if"
            | "for"
            | "while"
            | "switch"
            | "case"
            | "using"
            | "typedef"
            | "namespace"
            | "class"
            | "struct"
            | "enum"
    ) {
        return None;
    }
    let is_pointer_or_ref = decl_part.contains('*') || decl_part.contains('&');
    let is_node_container = is_node_based_container_decl(decl_part);
    let raw_name = tokens.last()?;
    let clean = raw_name
        .trim_start_matches(['*', '&'])
        .split('[')
        .next()?
        .trim();
    if clean.is_empty() || !clean.bytes().all(is_ident_byte) || clean.as_bytes()[0].is_ascii_digit()
    {
        return None;
    }
    Some((
        clean.to_string(),
        LocalVar {
            is_static,
            is_pointer_or_ref,
            is_node_container,
            depth,
        },
    ))
}

fn is_node_based_container_decl(decl_part: &str) -> bool {
    const NODE_CONTAINERS: [&str; 6] =
        ["list", "forward_list", "set", "map", "multiset", "multimap"];
    NODE_CONTAINERS.iter().any(|c| {
        find_word(decl_part, c).is_some_and(|pos| {
            let before = decl_part[..pos].trim_end();
            before.is_empty() || before.ends_with("std::") || before.ends_with("::")
        })
    })
}

fn find_dangling_return(line: &str, tracker: &ScopeTracker) -> Option<(usize, String)> {
    let pos = find_word(line, "return")?;
    let after = line[pos + "return".len()..].trim_start();
    let rest = after.strip_prefix('&')?.trim_start();
    let ident_len = rest.bytes().take_while(|&b| is_ident_byte(b)).count();
    if ident_len == 0 {
        return None;
    }
    let var = &rest[..ident_len];
    let local = tracker.locals.get(var)?;
    if local.is_static || local.is_pointer_or_ref {
        return None;
    }
    // Also catch `return &local.field;` and `return &local[idx];` (not `return &local->field;`
    // which could point into heap memory).
    let tail = rest[ident_len..].trim_start();
    if tail.starts_with("->") {
        return None;
    }
    Some((
        pos + "return".len() + 1 + (line[pos + "return".len()..].len() - after.len()),
        var.to_string(),
    ))
}

fn find_uninitialized_pointer(trimmed: &str, sanitized: &str) -> Option<(usize, String)> {
    if !trimmed.ends_with(';')
        || trimmed.contains('=')
        || trimmed.contains('(')
        || trimmed.contains('{')
        || trimmed.contains("->")
        || trimmed.starts_with("return ")
        || trimmed.starts_with("using ")
        || trimmed.starts_with("typedef ")
        || trimmed.starts_with("extern ")
        || trimmed.starts_with("static ")
        || trimmed.starts_with("thread_local ")
        || trimmed.starts_with("inline ")
        || trimmed.starts_with("constexpr ")
        || trimmed.starts_with("delete ")
    {
        return None;
    }
    let body = trimmed.trim_end_matches(';').trim();
    let star_pos = body.find('*')?;
    let lhs = body[..star_pos].trim();
    if lhs.is_empty() || !lhs.bytes().any(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    // Avoid misclassifying multiplication expressions like `a * b;`.
    let first_tok = lhs.split_whitespace().next()?;
    if matches!(
        first_tok,
        "if" | "for" | "while" | "return" | "case" | "else" | "throw" | "co_return"
    ) {
        return None;
    }
    let after_raw = &body[star_pos + 1..];
    let after_star = after_raw.trim_start_matches(['*', ' ']);
    if after_star.is_empty() || after_star.contains(' ') {
        return None;
    }
    if !after_star.bytes().all(is_ident_byte) || after_star.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    let star_adjacent_left = star_pos > 0 && !body.as_bytes()[star_pos - 1].is_ascii_whitespace();
    let star_adjacent_right = after_raw
        .as_bytes()
        .first()
        .is_some_and(|b| !b.is_ascii_whitespace());
    if !star_adjacent_left && !star_adjacent_right && !is_plausible_cpp_type(lhs) {
        return None;
    }
    let col = sanitized.find(after_star).map(|p| p + 1).unwrap_or(1);
    Some((col, after_star.to_string()))
}

fn is_plausible_cpp_type(lhs: &str) -> bool {
    if lhs.contains("::") || lhs.ends_with('>') {
        return true;
    }
    let last = lhs.split_whitespace().last().unwrap_or("");
    matches!(
        last,
        "void"
            | "bool"
            | "char"
            | "wchar_t"
            | "char8_t"
            | "char16_t"
            | "char32_t"
            | "short"
            | "int"
            | "long"
            | "float"
            | "double"
            | "signed"
            | "unsigned"
            | "const"
            | "volatile"
            | "auto"
            | "size_t"
            | "ssize_t"
            | "ptrdiff_t"
            | "intptr_t"
            | "uintptr_t"
    ) || (last.starts_with("int") && last.ends_with("_t"))
        || (last.starts_with("uint") && last.ends_with("_t"))
        || last.starts_with(|c: char| c.is_ascii_uppercase())
}

/// Format a [`SafetyReport`] into Rust-compiler-style diagnostics with
/// inline secondary labeled spans when a diagnostic references an earlier line.
pub fn format_safety_report(report: &SafetyReport, project_dir: &Path) -> String {
    let mut out = String::with_capacity(report.diagnostics.len() * 300);
    let mut file_lines_cache: HashMap<&Path, Option<String>> = HashMap::new();

    for d in &report.diagnostics {
        let (label, code_styled) = match d.severity {
            SafetySeverity::Error => (
                style("error").red().bold().to_string(),
                style(format!("[{}]", d.code)).red().bold().to_string(),
            ),
            SafetySeverity::Warning => (
                style("warning").yellow().bold().to_string(),
                style(format!("[{}]", d.code)).yellow().bold().to_string(),
            ),
        };
        let display_path = d
            .file
            .strip_prefix(project_dir)
            .unwrap_or(&d.file)
            .to_string_lossy()
            .replace('\\', "/");

        let secondary = d
            .note
            .as_deref()
            .and_then(parse_note_line_number)
            .filter(|&ln| ln != d.line && ln > 0)
            .and_then(|ln| {
                let text = file_lines_cache
                    .entry(d.file.as_path())
                    .or_insert_with(|| std::fs::read_to_string(&d.file).ok())
                    .as_deref()?
                    .lines()
                    .nth(ln - 1)?
                    .to_string();
                Some((ln, text, secondary_label_for_code(d.code)))
            });

        let max_line = secondary
            .as_ref()
            .map(|(ln, _, _)| (*ln).max(d.line))
            .unwrap_or(d.line);
        let gutter_width = max_line.to_string().len();
        let gutter_pad = " ".repeat(gutter_width);
        let caret_pad = " ".repeat(d.column.saturating_sub(1));
        let carets = "^".repeat(d.span_len.max(1));
        let carets_styled = match d.severity {
            SafetySeverity::Error => style(carets).red().bold().to_string(),
            SafetySeverity::Warning => style(carets).yellow().bold().to_string(),
        };

        out.push_str(&format!("{label}{code_styled}: {}\n", d.message));
        out.push_str(&format!(
            " {gutter_pad}--> {display_path}:{}:{}\n",
            d.line, d.column
        ));
        out.push_str(&format!(" {gutter_pad} |\n"));

        if let Some((sec_line, ref sec_text, sec_label)) = secondary
            && sec_line < d.line
        {
            let indent = sec_text.len() - sec_text.trim_start().len();
            let under_len = sec_text.trim().len().max(1);
            let under = style("-".repeat(under_len)).blue().bold();
            let lbl = style(sec_label).blue().bold();
            out.push_str(&format!(" {sec_line:>gutter_width$} | {sec_text}\n"));
            out.push_str(&format!(
                " {gutter_pad} | {}{under} {lbl}\n",
                " ".repeat(indent)
            ));
        }

        out.push_str(&format!(" {:>gutter_width$} | {}\n", d.line, d.line_text));
        out.push_str(&format!(" {gutter_pad} | {caret_pad}{carets_styled}\n"));

        if let Some((sec_line, ref sec_text, sec_label)) = secondary
            && sec_line > d.line
        {
            let indent = sec_text.len() - sec_text.trim_start().len();
            let under_len = sec_text.trim().len().max(1);
            let under = style("-".repeat(under_len)).blue().bold();
            let lbl = style(sec_label).blue().bold();
            out.push_str(&format!(" {sec_line:>gutter_width$} | {sec_text}\n"));
            out.push_str(&format!(
                " {gutter_pad} | {}{under} {lbl}\n",
                " ".repeat(indent)
            ));
        }

        if let Some(ref note) = d.note {
            out.push_str(&format!(" {gutter_pad} = note: {note}\n"));
        }
        if let Some(ref help) = d.help {
            out.push_str(&format!(" {gutter_pad} = help: {help}\n"));
        }
        out.push('\n');
    }

    let errs = report.error_count();
    let warns = report.warning_count();
    if errs > 0 || warns > 0 {
        out.push_str(&format!(
            "beru safety: {errs} error(s), {warns} warning(s) across {} file(s)\n",
            report.files_scanned
        ));
    }

    out
}

fn parse_note_line_number(note: &str) -> Option<usize> {
    let pos = note.find("on line ")?;
    let rest = &note[pos + "on line ".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn secondary_label_for_code(code: &str) -> &'static str {
    match code {
        "E0101" => "previously freed here",
        "E0102" => "freed here",
        "E0103" => "allocated here",
        "E0106" => "value moved here",
        "E0107" => "owner freed here",
        "E0109" => "container mutated here",
        _ => "related here",
    }
}

/// Merge profile sanitizers with `[safety]` sanitizer settings (and CLI override).
pub fn effective_sanitizers(
    profile_sanitizers: &[String],
    safety_sanitize: bool,
    safety_sanitizers: &[String],
) -> Vec<String> {
    let mut merged = profile_sanitizers.to_vec();
    if safety_sanitize {
        if safety_sanitizers.is_empty() {
            for default_san in ["address", "undefined"] {
                if !merged.iter().any(|s| s == default_san) {
                    merged.push(default_san.to_string());
                }
            }
        } else {
            for s in safety_sanitizers {
                if !merged.iter().any(|existing| existing == s) {
                    merged.push(s.clone());
                }
            }
        }
    }
    merged
}

/// Inspect stderr output from a sanitized binary run and return a Rust-style
/// explanation when AddressSanitizer, LeakSanitizer, or UBSan reports a violation.
pub fn explain_sanitizer_output(stderr: &str) -> Option<String> {
    if stderr.contains("ERROR: AddressSanitizer: heap-use-after-free") {
        return Some(
            "error[runtime/use-after-free]: memory was accessed after being freed\n  = help: use `std::unique_ptr` / `std::shared_ptr` or clear dangling pointers after freeing\n"
                .to_string(),
        );
    }
    if stderr.contains("ERROR: AddressSanitizer: heap-buffer-overflow") {
        return Some(
            "error[runtime/heap-buffer-overflow]: out-of-bounds read or write on heap memory\n  = help: prefer `std::vector::at()` / `std::span` and verify loop bounds\n"
                .to_string(),
        );
    }
    if stderr.contains("ERROR: AddressSanitizer: stack-buffer-overflow") {
        return Some(
            "error[runtime/stack-buffer-overflow]: out-of-bounds read or write on stack array\n  = help: prefer `std::array` / `std::string` instead of fixed C arrays\n"
                .to_string(),
        );
    }
    if stderr.contains("attempting double-free") {
        return Some(
            "error[runtime/double-free]: the same heap allocation was freed twice\n  = help: give each allocation a single owner via `std::unique_ptr`\n"
                .to_string(),
        );
    }
    if stderr.contains("alloc-dealloc-mismatch") {
        return Some(
            "error[runtime/alloc-mismatch]: allocation and deallocation functions do not match\n  = help: pair `new`/`delete`, `new[]`/`delete[]`, and `malloc`/`free` (or use smart pointers)\n"
                .to_string(),
        );
    }
    if stderr.contains("ERROR: LeakSanitizer: detected memory leaks") {
        return Some(
            "error[runtime/memory-leak]: heap memory was allocated and never freed before exit\n  = help: wrap heap allocations in `std::unique_ptr`, `std::shared_ptr`, or standard containers\n"
                .to_string(),
        );
    }
    if stderr.contains("runtime error:") {
        return Some(
            "error[runtime/ub]: undefined behavior detected by UndefinedBehaviorSanitizer\n  = help: inspect the line printed above for null dereference, signed overflow, or invalid shift\n"
                .to_string(),
        );
    }
    None
}

fn find_dangling_view_return(
    line: &str,
    tracker: &ScopeTracker,
) -> Option<(usize, String, &'static str)> {
    let pos = find_word(line, "return")?;
    let after = line[pos + "return".len()..].trim_start();
    let after_offset = pos + "return".len() + (line[pos + "return".len()..].len() - after.len());

    // Pattern 1: `return local.c_str();` or `return local.data();`
    for method in [".c_str()", ".data()"] {
        if let Some(dot_pos) = after.find(method) {
            let ident = after[..dot_pos].trim();
            if !ident.is_empty()
                && ident.bytes().all(is_ident_byte)
                && let Some(local) = tracker.locals.get(ident)
                && !local.is_static
                && !local.is_pointer_or_ref
            {
                let desc = if method == ".c_str()" {
                    "`.c_str()` pointer"
                } else {
                    "`.data()` pointer"
                };
                return Some((after_offset + 1, ident.to_string(), desc));
            }
        }
    }

    // Pattern 2: `return std::string_view(local);`, `std::string_view{local};`, `std::span(local);`, `std::span{local};`
    for view_ty in ["string_view", "span"] {
        if let Some(vpos) = find_word(after, view_ty) {
            let rest = after[vpos + view_ty.len()..].trim_start();
            let inner_and_close = if let Some(inner) = rest.strip_prefix('(') {
                inner.find(')').map(|close| &inner[..close])
            } else if let Some(inner) = rest.strip_prefix('{') {
                inner.find('}').map(|close| &inner[..close])
            } else {
                None
            };
            if let Some(inner) = inner_and_close {
                let arg = inner.trim();
                if !arg.is_empty()
                    && arg.bytes().all(is_ident_byte)
                    && let Some(local) = tracker.locals.get(arg)
                    && !local.is_static
                    && !local.is_pointer_or_ref
                {
                    let desc = if view_ty == "string_view" {
                        "`std::string_view`"
                    } else {
                        "`std::span`"
                    };
                    let col = after_offset + vpos + 1;
                    return Some((col, arg.to_string(), desc));
                }
            }
        }
    }

    None
}

fn is_alloc_escape_line(line: &str, var: &str) -> bool {
    let trimmed = line.trim();
    if let Some(pos) = find_word(trimmed, "return") {
        let after = trimmed[pos + "return".len()..].trim_start();
        if find_word(after, var).is_some() {
            return true;
        }
    }
    // Ownership transfer into a member field or array slot: `this->m = p;`, `obj.m = p;`, `arr[i] = p;`.
    if let Some(eq_pos) = trimmed.find('=') {
        let prev = trimmed.as_bytes().get(eq_pos.wrapping_sub(1)).copied();
        let next = trimmed.as_bytes().get(eq_pos + 1).copied();
        if next != Some(b'=') && !matches!(prev, Some(b'!' | b'<' | b'>' | b'=')) {
            let lhs = trimmed[..eq_pos].trim();
            let rhs = trimmed[eq_pos + 1..].trim();
            if (lhs.contains('.') || lhs.contains("->") || lhs.contains('['))
                && find_word(rhs, var).is_some()
            {
                return true;
            }
        }
    }
    for sink in [
        "unique_ptr",
        "shared_ptr",
        "reset",
        "push_back",
        "emplace_back",
        "insert",
        "release",
    ] {
        if find_word(trimmed, sink).is_some() && find_word(trimmed, var).is_some() {
            return true;
        }
    }
    false
}

fn find_std_move_var(line: &str) -> Option<String> {
    let pos = find_word(line, "move")?;
    let before = line[..pos].trim_end();
    if !before.ends_with("std::") && !before.ends_with("::") {
        return None;
    }
    let after = line[pos + "move".len()..].trim_start();
    let inner = after.strip_prefix('(')?;
    let close = inner.find(')')?;
    let var = inner[..close].trim();
    if var.is_empty() || !var.bytes().all(is_ident_byte) || var.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    Some(var.to_string())
}

/// Return a detailed `rustc --explain`-style guide for a Beru memory safety rule code.
pub fn explain_safety_code(code: &str) -> Option<&'static str> {
    match code.to_ascii_uppercase().as_str() {
        "E0101" | "DOUBLE-FREE" => Some(
            "E0101 (double-free): Freeing the same heap pointer more than once corrupts the allocator.\n\n\
             Unsafe:\n  int* p = new int(1);\n  delete p;\n  delete p; // E0101\n\n\
             Safe:\n  auto p = std::make_unique<int>(1); // freed once automatically\n",
        ),
        "E0102" | "USE-AFTER-FREE" => Some(
            "E0102 (use-after-free): Reading or writing a pointer after it has been freed is undefined behavior.\n\n\
             Unsafe:\n  int* p = new int(1);\n  delete p;\n  return *p; // E0102\n\n\
             Safe:\n  auto p = std::make_unique<int>(1);\n  return *p;\n",
        ),
        "E0103" | "ALLOC-MISMATCH" => Some(
            "E0103 (alloc-mismatch): Deallocation must match allocation (`new`/`delete`, `new[]`/`delete[]`, `malloc`/`free`).\n\n\
             Unsafe:\n  int* a = new int[4];\n  delete a; // E0103\n\n\
             Safe:\n  std::vector<int> a(4);\n",
        ),
        "E0104" | "DANGLING-RETURN" => Some(
            "E0104 (dangling-return): Returning the address of a local stack variable leaves the caller with a dangling pointer.\n\n\
             Unsafe:\n  int* bad() { int x = 7; return &x; } // E0104\n\n\
             Safe:\n  int good() { int x = 7; return x; }\n",
        ),
        "E0105" | "DANGLING-VIEW" => Some(
            "E0105 (dangling-view): Returning `.c_str()`, `.data()`, `std::string_view`, or `std::span` backed by a local owning object leaves a dangling view.\n\n\
             Unsafe:\n  const char* bad() { std::string s = \"hi\"; return s.c_str(); } // E0105\n\n\
             Safe:\n  std::string good() { return \"hi\"; }\n",
        ),
        "E0106" | "USE-AFTER-MOVE" => Some(
            "E0106 (use-after-move): After `std::move(x)`, `x` is left in a valid-but-unspecified moved-from state and should not be read before reassignment.\n\n\
             Unsafe:\n  auto b = std::move(a);\n  use(a); // E0106\n\n\
             Safe:\n  auto b = std::move(a);\n  use(b);\n",
        ),
        "E0107" | "DANGLING-ALIAS" => Some(
            "E0107 (dangling-alias): A raw pointer or reference alias outlived the owner it pointed to.\n\n\
             Unsafe:\n  int* p = new int(1);\n  int& r = *p;\n  delete p;\n  return r; // E0107\n\n\
             Safe:\n  auto p = std::make_unique<int>(1);\n  return *p;\n",
        ),
        "E0108" | "DELETE-MANAGED-PTR" => Some(
            "E0108 (delete-managed-ptr): Calling `delete` or `free()` on `.get()` from a smart pointer causes a double free when the smart pointer is destroyed.\n\n\
             Unsafe:\n  auto p = std::make_unique<int>(1);\n  delete p.get(); // E0108\n\n\
             Safe:\n  p.reset();\n",
        ),
        "E0109" | "INVALIDATED-REF" => Some(
            "E0109 (invalidated-ref): Mutating a container can reallocate its storage and invalidate existing iterators, pointers, or references (similar to Rust's E0502 borrow checker error).\n\n\
             Unsafe:\n  auto it = v.begin();\n  v.push_back(42);\n  return *it; // E0109\n\n\
             Safe:\n  size_t idx = 0;\n  v.push_back(42);\n  return v[idx];\n",
        ),
        "E0110" | "DANGLING-TEMP-VIEW" => Some(
            "E0110 (dangling-temp-view): Binding a `std::string_view` to a temporary `std::string` (or `.str()` / `a + b`) leaves the view dangling after the statement ends.\n\n\
             Unsafe:\n  std::string_view sv = std::string(\"hi\"); // E0110\n  std::string_view s2 = a + b; // E0110\n\n\
             Safe:\n  std::string owner = \"hi\";\n  std::string_view sv = owner;\n",
        ),
        "W0101" | "RAW-NEW" => Some(
            "W0101 (raw-new): Raw `new`/`new[]` requires manual cleanup on every control-flow and exception path.\n\n\
             Safe:\n  auto p = std::make_unique<T>(args...);\n  std::vector<T> arr(n);\n",
        ),
        "W0102" | "RAW-DELETE" => Some(
            "W0102 (raw-delete): Manual `delete`/`delete[]` is error-prone. Prefer RAII smart pointers or standard containers.\n",
        ),
        "W0103" | "C-ALLOC" => Some(
            "W0103 (c-alloc): C heap functions (`malloc`/`calloc`/`realloc`/`free`) bypass C++ constructors and destructors.\n",
        ),
        "W0104" | "UNSAFE-C-FUNC" => Some(
            "W0104 (unsafe-c-func): Unbounded C functions (`strcpy`, `strcat`, `sprintf`, `vsprintf`, `gets`) risk buffer overflows.\n",
        ),
        "W0105" | "UNINITIALIZED-POINTER" => Some(
            "W0105 (uninitialized-pointer): Uninitialized raw pointers contain indeterminate garbage addresses.\n\n\
             Safe:\n  int* p = nullptr;\n",
        ),
        "W0106" | "POTENTIAL-LEAK" => Some(
            "W0106 (potential-leak): A heap allocation in this function has no matching `delete`/`free()`, `return`, or smart-pointer transfer before exit.\n\n\
             Safe:\n  auto p = std::make_unique<int>(42);\n",
        ),
        "W0107" | "THREAD-REF-CAPTURE" => Some(
            "W0107 (thread-ref-capture): Spawning a `std::thread` with a `[&]` reference capture risks dangling references and data races if the thread outlives local variables.\n\n\
             Unsafe:\n  std::thread t([&] { work(x); }); // W0107\n\n\
             Safe:\n  std::thread t([x] { work(x); });\n",
        ),
        "W0108" | "C-FORMAT-VAR" => Some(
            "W0108 (c-format-var): Passing a runtime variable instead of a string literal as the format string to `printf`/`fprintf`/`snprintf` can cause format-string vulnerabilities.\n\n\
             Unsafe:\n  printf(user_msg); // W0108\n\n\
             Safe:\n  printf(\"%s\", user_msg);\n",
        ),
        _ => None,
    }
}

/// Format a [`SafetyReport`] as a JSON string without adding extra dependencies.
pub fn format_safety_report_json(report: &SafetyReport, project_dir: &Path) -> String {
    let mut out = String::with_capacity(report.diagnostics.len() * 200 + 96);
    out.push_str("{\n");
    out.push_str(&format!("  \"files_scanned\": {},\n", report.files_scanned));
    out.push_str(&format!("  \"errors\": {},\n", report.error_count()));
    out.push_str(&format!("  \"warnings\": {},\n", report.warning_count()));
    out.push_str("  \"diagnostics\": [");
    for (idx, d) in report.diagnostics.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let rel = d
            .file
            .strip_prefix(project_dir)
            .unwrap_or(&d.file)
            .to_string_lossy()
            .replace('\\', "/");
        let sev = match d.severity {
            SafetySeverity::Error => "error",
            SafetySeverity::Warning => "warning",
        };
        out.push_str(&format!(
            "\n    {{\"code\":\"{}\",\"rule\":\"{}\",\"severity\":\"{}\",\"file\":\"{}\",\"line\":{},\"column\":{},\"message\":\"{}\"}}",
            json_escape(d.code),
            json_escape(d.rule),
            sev,
            json_escape(&rel),
            d.line,
            d.column,
            json_escape(&d.message),
        ));
    }
    if !report.diagnostics.is_empty() {
        out.push_str("\n  ");
    }
    out.push_str("]\n}\n");
    out
}

/// Format a [`SafetyReport`] as a SARIF 2.1.0 JSON document for GitHub Actions
/// and IDE code-scanning integrations.
pub fn format_safety_report_sarif(report: &SafetyReport, project_dir: &Path) -> String {
    let mut out = String::with_capacity(report.diagnostics.len() * 260 + 256);
    out.push_str("{\n  \"version\": \"2.1.0\",\n  \"$schema\": \"https://json.schemastore.org/sarif-2.1.0.json\",\n  \"runs\": [\n    {\n      \"tool\": {\n        \"driver\": {\n          \"name\": \"beru-safety\"\n        }\n      },\n      \"results\": [");
    for (idx, d) in report.diagnostics.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let rel = d
            .file
            .strip_prefix(project_dir)
            .unwrap_or(&d.file)
            .to_string_lossy()
            .replace('\\', "/");
        let level = match d.severity {
            SafetySeverity::Error => "error",
            SafetySeverity::Warning => "warning",
        };
        out.push_str(&format!(
            "\n        {{\"ruleId\":\"{}\",\"level\":\"{}\",\"message\":{{\"text\":\"{}\"}},\"locations\":[{{\"physicalLocation\":{{\"artifactLocation\":{{\"uri\":\"{}\"}},\"region\":{{\"startLine\":{},\"startColumn\":{}}}}}}}]}}",
            json_escape(d.code),
            level,
            json_escape(&d.message),
            json_escape(&rel),
            d.line,
            d.column,
        ));
    }
    if !report.diagnostics.is_empty() {
        out.push_str("\n      ");
    }
    out.push_str("]\n    }\n  ]\n}\n");
    out
}

fn find_dangling_temp_view(line: &str) -> Option<(usize, String, &'static str)> {
    let trimmed = line.trim();
    let sv_pos = find_word(trimmed, "string_view")?;
    let eq_pos = trimmed.find('=')?;
    if sv_pos > eq_pos {
        return None;
    }
    let next = trimmed.as_bytes().get(eq_pos + 1).copied();
    if next == Some(b'=') {
        return None;
    }
    let view_var = parse_assigned_ident(trimmed)?;
    let rhs = trimmed[eq_pos + 1..].trim().trim_end_matches(';').trim();
    let desc = if find_word(rhs, "string").is_some_and(|p| {
        let after = rhs[p + "string".len()..].trim_start();
        after.starts_with('(') || after.starts_with('{')
    }) {
        "temporary `std::string`"
    } else if rhs.contains(".str()") {
        "temporary returned by `.str()`"
    } else if rhs.contains('+') {
        "temporary string concatenation"
    } else {
        return None;
    };
    let col = line.find(&view_var).map(|p| p + 1).unwrap_or(1);
    Some((col, view_var, desc))
}

fn find_c_format_var(line: &str) -> Option<(usize, &'static str, String)> {
    // Check `printf(arg)`, `fprintf(stream, arg)`, `snprintf(buf, n, arg)`.
    const SPECS: [(&str, usize); 3] = [("printf", 0), ("fprintf", 1), ("snprintf", 2)];
    for (func, fmt_idx) in SPECS {
        if let Some(pos) = find_word(line, func) {
            let after = line[pos + func.len()..].trim_start();
            let Some(inner) = after.strip_prefix('(') else {
                continue;
            };
            let Some(close) = inner.find(')') else {
                continue;
            };
            let args: Vec<&str> = inner[..close].split(',').collect();
            let Some(fmt_arg) = args.get(fmt_idx).map(|s| s.trim()) else {
                continue;
            };
            // String literals are replaced with spaces by `strip_comments_and_literals`, so `fmt_arg` is empty.
            if !fmt_arg.is_empty()
                && fmt_arg.bytes().all(is_ident_byte)
                && !fmt_arg.as_bytes()[0].is_ascii_digit()
            {
                return Some((pos + 1, func, fmt_arg.to_string()));
            }
        }
    }
    None
}

fn find_thread_ref_capture(line: &str) -> Option<usize> {
    let pos = find_word(line, "thread")?;
    let before = line[..pos].trim_end();
    if !before.ends_with("std::") && !before.ends_with("::") {
        return None;
    }
    let after = line[pos + "thread".len()..].trim_start();
    let cap_pos = after.find("[&")?;
    Some(pos + "thread".len() + (line[pos + "thread".len()..].len() - after.len()) + cap_pos + 1)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// Probe whether the detected C++ compiler can compile and link with the given sanitizers.
///
/// Results are cached in memory per `(compiler_path, sanitizers)` so repeated checks
/// within a workspace build pay at most one tiny link probe.
pub fn probe_sanitizer_support(sanitizers: &[String]) -> std::result::Result<(), String> {
    if sanitizers.is_empty() {
        return Ok(());
    }

    type SanCacheMap = HashMap<(PathBuf, String), std::result::Result<(), String>>;
    static SAN_CACHE: std::sync::OnceLock<std::sync::Mutex<SanCacheMap>> =
        std::sync::OnceLock::new();

    let compiler = beru_core::toolchain::detect_compiler()
        .map_err(|e| format!("cannot probe sanitizer support: {e}"))?;
    let san_list = sanitizers.join(",");
    let key = (compiler.path.clone(), san_list.clone());

    let cache = SAN_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(res) = guard.get(&key)
    {
        return res.clone();
    }

    let dir = std::env::temp_dir().join("beru_sanitizer_probe");
    let _ = std::fs::create_dir_all(&dir);
    let pid = std::process::id();
    let src = dir.join(format!("probe_{pid}.cpp"));
    let exe = dir.join(if cfg!(windows) {
        format!("probe_{pid}.exe")
    } else {
        format!("probe_{pid}")
    });

    if std::fs::write(&src, "int main() { return 0; }\n").is_err() {
        return Ok(());
    }

    let mut cmd = std::process::Command::new(&compiler.path);
    if compiler.family == beru_core::toolchain::CompilerFamily::Msvc {
        cmd.arg("/fsanitize=address")
            .arg(&src)
            .arg(format!("/Fe{}", exe.display()));
    } else {
        cmd.arg(format!("-fsanitize={san_list}"))
            .arg(&src)
            .arg("-o")
            .arg(&exe);
    }

    let result = match cmd.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let hint = if cfg!(windows) {
                "Hint: MinGW/UCRT64 GCC on Windows typically does not ship libasan/libubsan.\n  Use MSVC (with `/fsanitize=address`), LLVM Clang, or run sanitizers on Linux/macOS/WSL."
            } else {
                "Hint: Install sanitizer runtime libraries (e.g. `libasan` / `libubsan`) or disable `--sanitize`."
            };
            Err(format!(
                "compiler `{}` cannot link with sanitizers `{}`:\n{}\n{hint}",
                compiler.path.display(),
                san_list,
                stderr.trim()
            ))
        }
        Err(e) => Err(format!(
            "failed to invoke compiler for sanitizer probe: {e}"
        )),
    };

    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_file(&exe);

    if let Ok(mut guard) = cache.lock() {
        guard.insert(key, result.clone());
    }
    result
}

/// Summary of automatic safe memory fixes applied by [`apply_safe_fixes`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FixReport {
    /// Number of source files modified.
    pub files_modified: usize,
    /// Number of individual diagnostics automatically rewritten.
    pub fixes_applied: usize,
}

/// Automatically apply behavior-preserving memory safety fixes across `src/` and `include/`.
///
/// Currently rewrites unambiguous uninitialized raw pointer declarations (`W0105`):
/// `int* p;` -> `int* p = nullptr;`, preserving indentation, inline comments, and line endings.
pub fn apply_safe_fixes(project_dir: &Path, options: &SafetyOptions<'_>) -> Result<FixReport> {
    apply_safe_fixes_with_options(project_dir, options, false)
}

/// Apply or preview (`dry_run = true`) behavior-preserving memory safety fixes.
pub fn apply_safe_fixes_with_options(
    project_dir: &Path,
    options: &SafetyOptions<'_>,
    dry_run: bool,
) -> Result<FixReport> {
    if options.is_ignored("W0105", "uninitialized-pointer") {
        return Ok(FixReport::default());
    }

    let mut files = Vec::new();
    for subdir in ["src", "include"] {
        let dir = project_dir.join(subdir);
        if dir.is_dir() {
            collect_project_cxx_files(&dir, 0, 8, &mut files);
        }
    }
    files.sort();
    files.dedup();

    let mut report = FixReport::default();

    for file in files {
        let Ok(content) = std::fs::read_to_string(&file) else {
            continue;
        };
        let (updated, count) = fix_cpp_source(&content);
        if count > 0 && (dry_run || beru_core::fs::write_str_if_changed(&file, &updated)?) {
            report.files_modified += 1;
            report.fixes_applied += count;
        }
    }

    Ok(report)
}

fn fix_cpp_source(source: &str) -> (String, usize) {
    let line_ending = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let trailing_newline = source.ends_with('\n');
    let mut in_block_comment = false;
    let mut raw_string_delim: Option<String> = None;
    let mut fixes = 0usize;
    let mut out_lines = Vec::new();

    for raw_line in source.lines() {
        let sanitized =
            strip_comments_and_literals(raw_line, &mut in_block_comment, &mut raw_string_delim);
        let trimmed = sanitized.trim();
        let line_lower = raw_line.to_ascii_lowercase();
        let suppressed = line_lower.contains("beru-allow-unsafe")
            || is_inline_allowed(&line_lower, "W0105", "uninitialized-pointer");

        if !suppressed
            && find_uninitialized_pointer(trimmed, &sanitized).is_some()
            && let Some(semi_pos) = sanitized.rfind(';')
        {
            let mut fixed = String::with_capacity(raw_line.len() + 10);
            fixed.push_str(&raw_line[..semi_pos]);
            fixed.push_str(" = nullptr;");
            fixed.push_str(&raw_line[semi_pos + 1..]);
            out_lines.push(fixed);
            fixes += 1;
        } else {
            out_lines.push(raw_line.to_string());
        }
    }

    let mut out = out_lines.join(line_ending);
    if trailing_newline && !source.is_empty() {
        out.push_str(line_ending);
    }
    (out, fixes)
}

fn find_delete_managed_get(line: &str) -> Option<(usize, String)> {
    if let Some(pos) = find_word(line, "delete") {
        let after = line[pos + "delete".len()..].trim_start();
        let rest = after
            .strip_prefix("[]")
            .map(str::trim_start)
            .unwrap_or(after);
        if let Some(get_pos) = rest.find(".get()") {
            let owner = rest[..get_pos].trim();
            if !owner.is_empty() && owner.bytes().all(is_ident_byte) {
                return Some((pos + 1, owner.to_string()));
            }
        }
    }
    if let Some(pos) = find_word(line, "free") {
        let after = line[pos + 4..].trim_start();
        if let Some(inner) = after.strip_prefix('(')
            && let Some(close) = inner.find(')')
        {
            let arg = inner[..close].trim();
            if let Some(owner) = arg.strip_suffix(".get()") {
                let owner = owner.trim();
                if !owner.is_empty() && owner.bytes().all(is_ident_byte) {
                    return Some((pos + 1, owner.to_string()));
                }
            }
        }
    }
    None
}

fn find_container_mutation(line: &str) -> Option<(String, &'static str)> {
    const MUTATIONS: [&str; 7] = [
        "push_back",
        "emplace_back",
        "clear",
        "resize",
        "erase",
        "pop_back",
        "reserve",
    ];
    for method in MUTATIONS {
        if let Some(pos) = find_word(line, method) {
            let before = line[..pos].trim_end();
            let after = line[pos + method.len()..].trim_start();
            if after.starts_with('(')
                && let Some(obj_part) = before.strip_suffix('.')
            {
                let obj = obj_part
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .rfind(|s| !s.is_empty())?;
                return Some((obj.to_string(), method));
            }
        }
    }
    None
}

fn find_container_borrow(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    let eq_pos = trimmed.find('=')?;
    let next = trimmed.as_bytes().get(eq_pos + 1).copied();
    if next == Some(b'=') {
        return None;
    }
    let rhs = trimmed[eq_pos + 1..].trim();
    let lhs_var = parse_assigned_ident(trimmed)?;

    // Check `obj.begin()`, `obj.cbegin()`, `obj.end()`, `obj.data()`, `obj.front()`, `obj.back()`,
    // and idiomatic re-borrow `it = obj.erase(it);`.
    for method in [
        "begin", "cbegin", "end", "cend", "data", "front", "back", "erase",
    ] {
        if let Some(pos) = find_word(rhs, method) {
            let before = rhs[..pos].trim_end();
            let after = rhs[pos + method.len()..].trim_start();
            if after.starts_with('(')
                && let Some(obj_part) = before.strip_suffix('.')
            {
                let obj = obj_part
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .rfind(|s| !s.is_empty())?;
                return Some((lhs_var, obj.to_string()));
            }
        }
    }

    // Check reference/pointer borrow from element access: `auto& r = v[0];` or `T* p = &v[0];`.
    let lhs_raw = trimmed[..eq_pos].trim();
    if (lhs_raw.contains('&') || lhs_raw.contains('*'))
        && let Some(bracket_pos) = rhs.find('[')
    {
        let obj_part = rhs[..bracket_pos].trim().trim_start_matches('&');
        if !obj_part.is_empty() && obj_part.bytes().all(is_ident_byte) {
            return Some((lhs_var, obj_part.to_string()));
        }
    }

    None
}

fn find_ptr_or_ref_alias(trimmed: &str, tracker: &ScopeTracker) -> Option<(String, String)> {
    let eq_pos = trimmed.find('=')?;
    let next = trimmed.as_bytes().get(eq_pos + 1).copied();
    if next == Some(b'=') {
        return None;
    }
    let lhs_raw = trimmed[..eq_pos].trim();
    let rhs_raw = trimmed[eq_pos + 1..].trim().trim_end_matches(';').trim();

    let alias_var = parse_assigned_ident(trimmed)?;
    let source_cand = rhs_raw.strip_prefix('*').map(str::trim).unwrap_or(rhs_raw);
    if source_cand.is_empty() || !source_cand.bytes().all(is_ident_byte) {
        return None;
    }
    if alias_var == source_cand {
        return None;
    }
    if !tracker.allocs.contains_key(source_cand) {
        return None;
    }
    if lhs_raw.contains('*') || lhs_raw.contains('&') || lhs_raw.starts_with("auto") {
        return Some((alias_var, source_cand.to_string()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detects_double_free_and_use_after_free() {
        let src = r#"
void bad() {
    int* p = new int(5);
    delete p;
    std::cout << *p;
    delete p;
}
"#;
        let diags = analyze_cpp_source(Path::new("src/main.cpp"), src, &SafetyOptions::default());
        let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();
        assert!(codes.contains(&"W0101"), "expected raw-new: {codes:?}");
        assert!(codes.contains(&"W0102"), "expected raw-delete: {codes:?}");
        assert!(
            codes.contains(&"E0102"),
            "expected use-after-free: {codes:?}"
        );
        assert!(codes.contains(&"E0101"), "expected double-free: {codes:?}");
    }

    #[test]
    fn test_detects_alloc_mismatch_and_dangling_return() {
        let src = r#"
int* dangling() {
    int local = 42;
    return &local;
}
void mismatch() {
    int* arr = new int[10];
    delete arr;
}
"#;
        let diags = analyze_cpp_source(Path::new("src/bad.cpp"), src, &SafetyOptions::default());
        let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();
        assert!(
            codes.contains(&"E0104"),
            "expected dangling-return: {codes:?}"
        );
        assert!(
            codes.contains(&"E0103"),
            "expected alloc-mismatch: {codes:?}"
        );
    }

    #[test]
    fn test_detects_c_alloc_unsafe_func_and_uninit_ptr() {
        let src = r#"
void c_style(char* dst, const char* src) {
    int* uninit;
    void* buf = malloc(32);
    strcpy(dst, src);
    free(buf);
}
"#;
        let diags = analyze_cpp_source(Path::new("src/c.cpp"), src, &SafetyOptions::default());
        let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();
        assert!(
            codes.contains(&"W0105"),
            "expected uninitialized-pointer: {codes:?}"
        );
        assert!(codes.contains(&"W0103"), "expected c-alloc: {codes:?}");
        assert!(
            codes.contains(&"W0104"),
            "expected unsafe-c-func: {codes:?}"
        );
    }

    #[test]
    fn test_ignores_comments_strings_and_suppressions() {
        let src = r#"
#include <memory>
int* safe_static() {
    static int x = 1;
    return &x;
}
int main() {
    // new int(1); delete p; malloc(4); strcpy(a, b);
    const char* msg = "delete p; malloc(8);";
    auto p = std::make_unique<int>(42);
    int* ok = new int(1); // beru-allow: raw-new
    delete ok; // beru-allow: W0102
    ok = nullptr;
    return *p;
}
"#;
        let diags = analyze_cpp_source(Path::new("src/ok.cpp"), src, &SafetyOptions::default());
        assert!(diags.is_empty(), "expected no findings, got: {diags:#?}");
    }

    #[test]
    fn test_format_safety_report_rust_style() {
        let src = "void f() {\n    int* p = new int(1);\n}\n";
        let diags = analyze_cpp_source(
            Path::new("/proj/src/main.cpp"),
            src,
            &SafetyOptions::default(),
        );
        let report = SafetyReport {
            files_scanned: 1,
            diagnostics: diags,
        };
        let rendered = format_safety_report(&report, Path::new("/proj"));
        assert!(rendered.contains("W0101"));
        assert!(rendered.contains("--> src/main.cpp:2:"));
        assert!(rendered.contains("= help:"));
        assert!(rendered.contains("std::make_unique"));
    }

    #[test]
    fn test_effective_sanitizers_and_explainer() {
        let empty: Vec<String> = Vec::new();
        assert_eq!(
            effective_sanitizers(&empty, true, &empty),
            vec!["address", "undefined"]
        );
        let msg = explain_sanitizer_output(
            "==123==ERROR: AddressSanitizer: heap-use-after-free on address",
        );
        assert!(msg.unwrap().contains("use-after-free"));
    }

    #[test]
    fn test_no_false_positive_branches_member_access_or_scalar_new_with_subscript() {
        let src = r#"
void branch_free(bool cond, int* p) {
    if (cond) {
        delete p; // beru-allow: W0102
    } else {
        delete p; // beru-allow: W0102
    }
}
void scalar_new_subscript(int* arr) {
    int* x = new int(arr[0]); // beru-allow: W0101
    delete x; // beru-allow: W0102
    int val = obj.x;
    const char* raw = R"(delete x; malloc(10); strcpy(a, b);)";
    (void)val;
    (void)raw;
}
"#;
        let diags = analyze_cpp_source(Path::new("src/clean.cpp"), src, &SafetyOptions::default());
        assert!(
            diags.is_empty(),
            "expected no false positives, got: {diags:#?}"
        );
    }

    #[test]
    fn test_scalar_new_with_subscript_still_flags_mismatch_on_delete_array() {
        let src = r#"
void bad(int* arr) {
    int* x = new int(arr[0]);
    delete[] x;
}
"#;
        let diags = analyze_cpp_source(Path::new("src/bad.cpp"), src, &SafetyOptions::default());
        let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();
        assert!(
            codes.contains(&"E0103"),
            "expected alloc-mismatch for new int(arr[0]) + delete[] x: {codes:?}"
        );
    }

    #[test]
    fn test_detects_dangling_view_use_after_move_and_potential_leak() {
        let src = r#"
const char* bad_view() {
    std::string s = "hello";
    return s.c_str();
}
void moved_use() {
    std::string a = "abc";
    auto b = std::move(a);
    use(a);
}
void leak_fn() {
    int* leaked = new int(99);
}
void no_leak_returned() {
    int* p = new int(1);
    return p;
}
"#;
        let diags = analyze_cpp_source(Path::new("src/adv.cpp"), src, &SafetyOptions::default());
        let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();
        assert!(
            codes.contains(&"E0105"),
            "expected dangling-view: {codes:?}"
        );
        assert!(
            codes.contains(&"E0106"),
            "expected use-after-move: {codes:?}"
        );
        assert!(
            codes.contains(&"W0106"),
            "expected potential-leak: {codes:?}"
        );
        let leak_count = diags.iter().filter(|d| d.code == "W0106").count();
        assert_eq!(
            leak_count, 1,
            "returned pointer should not be flagged as leaked"
        );
    }

    #[test]
    fn test_explain_safety_code_and_json_output() {
        assert!(explain_safety_code("E0106").unwrap().contains("std::move"));
        assert!(
            explain_safety_code("w0106")
                .unwrap()
                .contains("potential-leak")
        );
        assert!(explain_safety_code("UNKNOWN").is_none());

        let src = "void f() {\n    int* p = new int(1);\n}\n";
        let diags = analyze_cpp_source(
            Path::new("/proj/src/main.cpp"),
            src,
            &SafetyOptions::default(),
        );
        let report = SafetyReport {
            files_scanned: 1,
            diagnostics: diags,
        };
        let json = format_safety_report_json(&report, Path::new("/proj"));
        assert!(json.contains("\"files_scanned\": 1"));
        assert!(json.contains("\"code\":\"W0101\""));
        assert!(json.contains("\"code\":\"W0106\""));
    }

    #[test]
    fn test_detects_dangling_alias_delete_managed_and_invalidated_ref() {
        let src = r#"
void alias_bug() {
    int* p = new int(5);
    int& r = *p;
    delete p;
    use(r);
}
void managed_bug() {
    auto sp = std::make_unique<int>(10);
    delete sp.get();
}
void borrow_invalidation() {
    std::vector<int> v = {1, 2};
    auto it = v.begin();
    v.push_back(3);
    use(*it);
}
"#;
        let diags = analyze_cpp_source(
            Path::new("src/rustlike.cpp"),
            src,
            &SafetyOptions::default(),
        );
        let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();
        assert!(
            codes.contains(&"E0107"),
            "expected dangling-alias: {codes:?}"
        );
        assert!(
            codes.contains(&"E0108"),
            "expected delete-managed-ptr: {codes:?}"
        );
        assert!(
            codes.contains(&"E0109"),
            "expected invalidated-ref: {codes:?}"
        );
    }

    #[test]
    fn test_fix_cpp_source_initializes_raw_pointers() {
        let input = "void f() {\n    int* p; // raw\n    Foo *q;\n    int* ok = nullptr;\n}\n";
        let (fixed, count) = fix_cpp_source(input);
        assert_eq!(count, 2);
        assert!(fixed.contains("    int* p = nullptr; // raw\n"));
        assert!(fixed.contains("    Foo *q = nullptr;\n"));
        assert!(fixed.contains("    int* ok = nullptr;\n"));
    }

    #[test]
    fn test_thread_ref_capture_and_sarif_output() {
        let src = r#"
void spawn(int x) {
    std::thread t([&] { work(x); });
    t.join();
}
"#;
        let diags =
            analyze_cpp_source(Path::new("/proj/src/t.cpp"), src, &SafetyOptions::default());
        assert!(
            diags.iter().any(|d| d.code == "W0107"),
            "expected W0107 thread-ref-capture: {diags:#?}"
        );
        assert!(
            explain_safety_code("W0107")
                .unwrap()
                .contains("std::thread")
        );

        let report = SafetyReport {
            files_scanned: 1,
            diagnostics: diags,
        };
        let sarif = format_safety_report_sarif(&report, Path::new("/proj"));
        assert!(sarif.contains("\"version\": \"2.1.0\""));
        assert!(sarif.contains("\"ruleId\":\"W0107\""));
        assert!(sarif.contains("\"uri\":\"src/t.cpp\""));
    }

    #[test]
    fn test_secondary_span_rendered_for_uaf() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("src/main.cpp");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let src = "void f() {\n    int* p = new int(1);\n    delete p;\n    int x = *p;\n    (void)x;\n}\n";
        std::fs::write(&file, src).unwrap();

        let diags = analyze_cpp_source(&file, src, &SafetyOptions::default());
        let report = SafetyReport {
            files_scanned: 1,
            diagnostics: diags,
        };
        let rendered = format_safety_report(&report, dir.path());
        assert!(
            rendered.contains("freed here"),
            "expected secondary span label `freed here` in:\n{rendered}"
        );
    }

    #[test]
    fn test_accuracy_eliminates_false_positives() {
        let src = r#"
void clean_cases(int a, int b) {
    a * b;
    static int* sp;
    thread_local int* tlp;
    const char* multiline = R"delim(
        int* fake = new int(1);
        delete fake;
        strcpy(a, b);
    )delim";
    (void)multiline;
    (void)sp;
    (void)tlp;

    int* p = new int(5); // beru-allow: W0101
    delete p; // beru-allow: W0102
    auto sz = sizeof(p);
    (void)sz;

    std::list<int> lst = {1, 2};
    auto lit = lst.begin();
    lst.push_back(3);
    use(*lit);

    std::vector<int> v = {1, 2, 3};
    auto it = v.begin();
    it = v.erase(it);
    use(*it);
}

struct Holder {
    int* member = nullptr;
    void store() {
        int* owned = new int(7); // beru-allow: W0101
        this->member = owned;
    }
    void direct_assign(int* arr[]) {
        arr[0] = new int(1); // beru-allow: W0101
        this->member = new int(2); // beru-allow: W0101
    }
};
"#;
        let diags = analyze_cpp_source(
            Path::new("src/accurate_clean.cpp"),
            src,
            &SafetyOptions::default(),
        );
        assert!(
            diags.is_empty(),
            "expected zero false positives, got:\n{diags:#?}"
        );
    }

    #[test]
    fn test_accuracy_catches_new_true_positives() {
        let src = r#"
namespace app {
void inner_leak(bool cond) {
    if (cond) {
        int* p = new int(42);
    }
}
}
int* dangling_field() {
    Pair p;
    return &p.first;
}
std::string_view dangling_braced_view() {
    std::string s = "hello";
    return std::string_view{s};
}
void wide_copy(wchar_t* dst, const wchar_t* src) {
    wcscpy(dst, src);
}
"#;
        let diags = analyze_cpp_source(
            Path::new("src/accurate_bugs.cpp"),
            src,
            &SafetyOptions::default(),
        );
        let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();
        assert!(
            codes.contains(&"W0106"),
            "expected W0106 leak in namespace/if scope: {codes:?}"
        );
        assert!(
            codes.contains(&"E0104"),
            "expected E0104 dangling field return: {codes:?}"
        );
        assert!(
            codes.contains(&"E0105"),
            "expected E0105 braced string_view dangling return: {codes:?}"
        );
        assert!(
            codes.contains(&"W0104"),
            "expected W0104 wcscpy warning: {codes:?}"
        );
    }

    #[test]
    fn test_dangling_temp_view_and_c_format_var() {
        let src = r#"
void bad(const char* user_msg, std::string a, std::string b) {
    std::string_view sv1 = std::string("temp");
    std::string_view sv2 = a + b;
    std::string_view ok = a;
    printf(user_msg);
    printf("hello %s\n", user_msg);
    fprintf(stderr, user_msg);
    snprintf(buf, n, "%s", user_msg);
    (void)sv1;
    (void)sv2;
    (void)ok;
}
"#;
        let diags = analyze_cpp_source(
            Path::new("src/new_rules.cpp"),
            src,
            &SafetyOptions::default(),
        );
        let e0110_count = diags.iter().filter(|d| d.code == "E0110").count();
        let w0108_count = diags.iter().filter(|d| d.code == "W0108").count();
        assert_eq!(e0110_count, 2, "expected 2 E0110 findings: {diags:#?}");
        assert_eq!(w0108_count, 2, "expected 2 W0108 findings: {diags:#?}");
        assert!(explain_safety_code("E0110").is_some());
        assert!(explain_safety_code("W0108").is_some());
    }
}
