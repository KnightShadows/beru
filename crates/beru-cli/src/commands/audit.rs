use anyhow::{Context, Result, bail};
use clap::Args;
use console::style;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Arguments for `beru audit`.
#[derive(Debug, Args)]
pub struct AuditArgs {
    /// Fail with a non-zero exit code if any memory safety finding is reported
    #[arg(long, alias = "deny-unsafe")]
    pub strict: bool,

    /// Print findings as JSON for CI or editor integration (shorthand for `--format json`)
    #[arg(long)]
    pub json: bool,

    /// Output format for audit diagnostics
    #[arg(long, value_parser = ["text", "json", "sarif"], default_value = "text")]
    pub format: String,

    /// Explain a specific memory safety rule code (e.g. E0102, E0106, E0109, W0107)
    #[arg(long)]
    pub explain: Option<String>,

    /// Automatically apply safe memory fixes (e.g. initialize raw pointers to `nullptr`)
    #[arg(long)]
    pub fix: bool,

    /// Preview safe fixes without modifying any files (use with `--fix`)
    #[arg(long = "dry-run")]
    pub dry_run: bool,

    /// Run optional AST-level analysis via `clang-tidy` when installed
    #[arg(long)]
    pub ast: bool,
}

const CLANG_TIDY_CHECKS: &str = "-*,clang-analyzer-cplusplus.NewDeleteLeaks,clang-analyzer-cplusplus.NewDelete,bugprone-use-after-move,bugprone-dangling-handle,cppcoreguidelines-owning-memory";

/// Execute the `beru audit` command.
pub fn exec(args: AuditArgs) -> Result<()> {
    if let Some(ref code) = args.explain {
        match beru_build::explain_safety_code(code) {
            Some(text) => {
                print!("{text}");
                return Ok(());
            }
            None => {
                bail!("unknown memory safety rule code '{code}'. Try E0101..E0109 or W0101..W0107.")
            }
        }
    }

    let project_dir = std::env::current_dir().context("failed to get current directory")?;
    let manifest = beru_manifest::BeruManifest::from_dir(&project_dir)
        .context("failed to parse Beru.toml (are you in a Beru project directory?)")?;

    let mut targets = Vec::new();
    if let Some(ref ws) = manifest.workspace
        && !ws.members.is_empty()
    {
        for member in &ws.members {
            let member_dir = project_dir.join(member);
            if member_dir.exists() {
                targets.push(member_dir);
            }
        }
    } else {
        targets.push(project_dir.clone());
    }

    if args.fix {
        let mut total_files = 0usize;
        let mut total_fixes = 0usize;
        for dir in &targets {
            let member_ignore = beru_manifest::BeruManifest::from_dir(dir)
                .map(|m| m.safety.ignore)
                .unwrap_or_else(|_| manifest.safety.ignore.clone());
            let opts = beru_build::SafetyOptions {
                ignore: &member_ignore,
            };
            let rep = beru_build::apply_safe_fixes_with_options(dir, &opts, args.dry_run)?;
            total_files += rep.files_modified;
            total_fixes += rep.fixes_applied;
        }
        if args.dry_run {
            println!(
                "{} Would apply {total_fixes} safe fix(es) across {total_files} file(s).",
                style("Dry-run:").cyan().bold()
            );
        } else {
            println!(
                "{} Applied {total_fixes} safe fix(es) across {total_files} file(s).",
                style("Fixed:").green().bold()
            );
        }
    }

    let mut combined = beru_build::SafetyReport::default();
    for dir in &targets {
        let member_ignore = beru_manifest::BeruManifest::from_dir(dir)
            .map(|m| m.safety.ignore)
            .unwrap_or_else(|_| manifest.safety.ignore.clone());
        let opts = beru_build::SafetyOptions {
            ignore: &member_ignore,
        };
        let mut rep = beru_build::analyze_project_memory_safety(dir, &opts)?;
        combined.files_scanned += rep.files_scanned;
        combined.diagnostics.append(&mut rep.diagnostics);
    }

    let effective_format = if args.json {
        "json"
    } else {
        args.format.as_str()
    };
    output_audit_report(
        &combined,
        &project_dir,
        effective_format,
        args.strict || manifest.safety.strict,
    )?;

    if args.ast {
        for dir in &targets {
            run_clang_tidy_ast_audit(dir, args.strict || manifest.safety.strict)?;
        }
    }

    Ok(())
}

fn output_audit_report(
    report: &beru_build::SafetyReport,
    project_dir: &Path,
    format: &str,
    strict: bool,
) -> Result<()> {
    match format {
        "json" => print!(
            "{}",
            beru_build::format_safety_report_json(report, project_dir)
        ),
        "sarif" => print!(
            "{}",
            beru_build::format_safety_report_sarif(report, project_dir)
        ),
        _ => {
            if !report.has_findings() {
                println!(
                    "{} No memory safety issues found across {} file(s).",
                    style("Clean:").green().bold(),
                    report.files_scanned
                );
            } else {
                eprint!("{}", beru_build::format_safety_report(report, project_dir));
            }
        }
    }

    if strict && report.has_findings() {
        bail!(
            "memory safety audit failed: {} error(s), {} warning(s)",
            report.error_count(),
            report.warning_count()
        );
    }

    Ok(())
}

fn run_clang_tidy_ast_audit(project_dir: &Path, strict: bool) -> Result<()> {
    let Ok(clang_tidy) = beru_core::fs::which_cached("clang-tidy") else {
        println!(
            "{} `clang-tidy` not found on PATH; skipping AST-level analysis.\n  Install LLVM/clang-tidy (e.g. `winget install LLVM.LLVM`, `brew install llvm`, or `sudo apt-get install clang-tidy`) to enable `--ast`.",
            style("Notice:").yellow().bold()
        );
        return Ok(());
    };

    let build_db_dir = if project_dir.join("compile_commands.json").exists() {
        project_dir.to_path_buf()
    } else if project_dir
        .join("build")
        .join("compile_commands.json")
        .exists()
    {
        project_dir.join("build")
    } else {
        bail!(
            "`compile_commands.json` not found in {}. Run `beru check` or `beru build` first.",
            project_dir.display()
        );
    };

    let mut cpp_files: Vec<PathBuf> = Vec::new();
    let src_dir = project_dir.join("src");
    if let Ok(entries) = std::fs::read_dir(&src_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("cpp" | "cc" | "cxx")
                )
            {
                cpp_files.push(path);
            }
        }
    }
    cpp_files.sort();

    if cpp_files.is_empty() {
        return Ok(());
    }

    println!(
        "{} Running clang-tidy AST memory analysis on {} file(s)...",
        style("Auditing").cyan().bold(),
        cpp_files.len()
    );

    let status = Command::new(&clang_tidy)
        .arg("-p")
        .arg(&build_db_dir)
        .arg(format!("--checks={CLANG_TIDY_CHECKS}"))
        .args(&cpp_files)
        .status()
        .context("failed to run clang-tidy")?;

    if !status.success() && strict {
        bail!(
            "clang-tidy AST audit failed (exit code: {:?})",
            status.code()
        );
    }

    Ok(())
}
