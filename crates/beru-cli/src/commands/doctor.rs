use anyhow::Result;
use clap::Args;
use console::style;
use std::path::Path;

/// Arguments for `beru doctor`.
#[derive(Debug, Args)]
pub struct DoctorArgs {}

/// Execute the `beru doctor` command.
pub fn exec(_args: DoctorArgs) -> Result<()> {
    println!(
        "\n{}\n",
        style("=== Beru Doctor (Environment & Safety Healthcheck) ===")
            .cyan()
            .bold()
    );

    print_tool_check("git", true, beru_core::fs::which_cached("git").ok());
    print_tool_check("cmake", true, beru_core::fs::which_cached("cmake").ok());
    print_tool_check("ctest", false, beru_core::fs::which_cached("ctest").ok());

    match beru_core::toolchain::detect_compiler() {
        Ok(info) => println!(
            "  {:<16} {:<8} {} {} ({}) — {}",
            style("C++ compiler").bold(),
            style("[OK]").green().bold(),
            info.family,
            info.version,
            info.stdlib,
            info.path.display()
        ),
        Err(e) => println!(
            "  {:<16} {:<8} {}",
            style("C++ compiler").bold(),
            style("[FAIL]").red().bold(),
            e
        ),
    }

    print_tool_check("ninja", false, beru_core::fs::which_cached("ninja").ok());
    print_tool_check(
        "clang-format",
        false,
        beru_core::fs::which_cached("clang-format").ok(),
    );
    print_tool_check(
        "clang-tidy",
        false,
        beru_core::fs::which_cached("clang-tidy").ok(),
    );

    // Sanitizer runtime availability probe
    let default_sans = vec!["address".to_string(), "undefined".to_string()];
    match beru_build::probe_sanitizer_support(&default_sans) {
        Ok(()) => println!(
            "  {:<16} {:<8} address,undefined supported",
            style("sanitizers").bold(),
            style("[OK]").green().bold()
        ),
        Err(_) => println!(
            "  {:<16} {:<8} unavailable for active compiler (static checks still active)",
            style("sanitizers").bold(),
            style("[WARN]").yellow().bold()
        ),
    }

    // Global cache & index status
    match beru_core::cache::BeruCache::default_location() {
        Ok(cache) => {
            println!(
                "  {:<16} {:<8} {}",
                style("BERU_HOME").bold(),
                style("[OK]").green().bold(),
                cache.root().display()
            );
            let pkg_count = count_index_packages(&cache.index_dir());
            if pkg_count > 0 {
                println!(
                    "  {:<16} {:<8} {pkg_count} package(s) indexed",
                    style("index").bold(),
                    style("[OK]").green().bold()
                );
            } else {
                println!(
                    "  {:<16} {:<8} empty or missing (run `beru index update`)",
                    style("index").bold(),
                    style("[WARN]").yellow().bold()
                );
            }
        }
        Err(e) => println!(
            "  {:<16} {:<8} {}",
            style("BERU_HOME").bold(),
            style("[FAIL]").red().bold(),
            e
        ),
    }

    println!();
    Ok(())
}

fn print_tool_check(name: &str, required: bool, path: Option<std::path::PathBuf>) {
    match path {
        Some(p) => println!(
            "  {:<16} {:<8} {}",
            style(name).bold(),
            style("[OK]").green().bold(),
            p.display()
        ),
        None => {
            let tag = if required {
                style("[FAIL]").red().bold()
            } else {
                style("[WARN]").yellow().bold()
            };
            let hint = if required {
                "Not found on PATH (required)"
            } else {
                "Not found on PATH (optional)"
            };
            println!("  {:<16} {:<8} {hint}", style(name).bold(), tag);
        }
    }
}

fn count_index_packages(index_dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(index_dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            e.file_type().is_ok_and(|ft| ft.is_dir())
                && !e.file_name().to_string_lossy().starts_with('.')
        })
        .count()
}
