use anyhow::{Context, Result, bail};
use clap::Args;
use console::style;
use std::path::Path;
use tracing::{debug, info};

use beru_build::{generate_toolchain_cmake_with_config, prepare_locked_dependencies};
use beru_core::cache::BeruCache;
use beru_core::toolchain;
use beru_manifest::BeruManifest;

/// Arguments for `beru build`.
#[derive(Debug, Args, Clone)]
pub struct BuildArgs {
    /// Build profile to use
    #[arg(long, default_value = "debug")]
    pub profile: String,

    /// Optional target filename (e.g., day1.cpp)
    pub target: Option<String>,

    /// Specific package to build in a workspace
    #[arg(short, long)]
    pub package: Option<String>,

    /// Fail the build if the built-in memory safety analyzer finds any issue
    #[arg(long = "deny-unsafe")]
    pub deny_unsafe: bool,

    /// Skip the built-in static memory safety analyzer for this invocation
    #[arg(long = "no-safety")]
    pub no_safety: bool,

    /// Enable runtime memory sanitizers (AddressSanitizer + UBSan)
    #[arg(long)]
    pub sanitize: bool,
}

pub fn exec(args: BuildArgs) -> Result<()> {
    let project_dir = std::env::current_dir().context("failed to get current directory")?;
    exec_in_dir(&project_dir, args)
}

/// Build all CMake targets (including test executables) for `beru test`.
pub(crate) fn exec_all_targets(args: BuildArgs) -> Result<()> {
    let project_dir = std::env::current_dir().context("failed to get current directory")?;
    let cache = BeruCache::default_location()?;
    cache.ensure_dirs()?;
    exec_in_dir_with_cache(&project_dir, args, &cache, true)
}

pub fn exec_in_dir(project_dir: &Path, args: BuildArgs) -> Result<()> {
    let cache = BeruCache::default_location()?;
    cache.ensure_dirs()?;
    exec_in_dir_with_cache(project_dir, args, &cache, false)
}

fn exec_in_dir_with_cache(
    project_dir: &Path,
    args: BuildArgs,
    cache: &BeruCache,
    build_all_targets: bool,
) -> Result<()> {
    let manifest = BeruManifest::from_dir(project_dir)
        .context("failed to parse Beru.toml (are you in a Beru project directory?)")?;

    // Handle workspace root
    if let Some(ref ws) = manifest.workspace {
        if let Some(ref pkg_name) = args.package {
            let mut found = false;
            for member in &ws.members {
                let member_dir = project_dir.join(member);
                if !member_dir.exists() {
                    continue;
                }
                let member_manifest = BeruManifest::from_dir(&member_dir)?;
                if &member_manifest.package.name == pkg_name {
                    found = true;
                    let mut member_args = args.clone();
                    member_args.package = None;
                    exec_in_dir_with_cache(&member_dir, member_args, cache, build_all_targets)?;
                    break;
                }
            }
            if !found {
                bail!("Package '{}' not found in workspace members", pkg_name);
            }
            return Ok(());
        } else if !ws.members.is_empty() {
            println!(
                "{} workspace with {} member(s)...",
                style("Building").green().bold(),
                ws.members.len()
            );
            for member in &ws.members {
                let member_dir = project_dir.join(member);
                if !member_dir.exists() {
                    bail!("Workspace member directory '{}' does not exist", member);
                }
                let mut member_args = args.clone();
                member_args.package = None;
                exec_in_dir_with_cache(&member_dir, member_args, cache, build_all_targets)?;
            }
            return Ok(());
        }
    }

    let mut resolved_target_name = manifest.package.name.clone();

    let cmakelists_path = project_dir.join("CMakeLists.txt");
    if !cmakelists_path.exists() {
        let cmake_content = match manifest.package.package_type {
            beru_manifest::PackageType::Executable => {
                let (target_stem, show_warning) =
                    resolve_target(project_dir, args.target.as_deref())?;
                if target_stem != "main" {
                    resolved_target_name = target_stem.clone();
                }
                if show_warning {
                    println!(
                        "{} Multiple files found but no 'main.cpp'. Defaulting to '{}.cpp'.",
                        style("Warning:").yellow().bold(),
                        target_stem
                    );
                }
                format!(
                    "cmake_minimum_required(VERSION 3.20)\nproject({} LANGUAGES CXX)\n\nadd_executable({} src/{}.cpp)\nif(COMMAND beru_link_dependencies)\n    beru_link_dependencies({})\nendif()\n",
                    resolved_target_name, resolved_target_name, target_stem, resolved_target_name
                )
            }
            beru_manifest::PackageType::HeaderOnly => {
                format!(
                    "cmake_minimum_required(VERSION 3.20)\nproject({0} LANGUAGES CXX)\n\nadd_library({0} INTERFACE)\ntarget_include_directories({0} INTERFACE include)\nif(EXISTS \"${{CMAKE_CURRENT_SOURCE_DIR}}/include\")\n    install(DIRECTORY include/ DESTINATION include)\nendif()\n",
                    resolved_target_name
                )
            }
            beru_manifest::PackageType::Library => {
                format!(
                    "cmake_minimum_required(VERSION 3.20)\nproject({0} LANGUAGES CXX)\n\nfile(GLOB_RECURSE SOURCES src/*.cpp src/*.cxx src/*.cc)\nif(SOURCES)\n    add_library({0} ${{SOURCES}})\n    target_include_directories({0} PUBLIC include)\n    if(COMMAND beru_link_dependencies)\n        beru_link_dependencies({0})\n    endif()\n    install(TARGETS {0} ARCHIVE DESTINATION lib LIBRARY DESTINATION lib RUNTIME DESTINATION bin)\nelse()\n    add_library({0} INTERFACE)\n    target_include_directories({0} INTERFACE include)\nendif()\nif(EXISTS \"${{CMAKE_CURRENT_SOURCE_DIR}}/include\")\n    install(DIRECTORY include/ DESTINATION include)\nendif()\n",
                    resolved_target_name
                )
            }
        };
        std::fs::write(cmakelists_path, cmake_content)
            .context("failed to write dynamic CMakeLists.txt")?;
    } else if manifest.package.package_type == beru_manifest::PackageType::Executable {
        let (target_stem, _) = resolve_target(project_dir, args.target.as_deref())?;
        if target_stem != "main" {
            resolved_target_name = target_stem;
        }
    }

    println!(
        "{} {} v{} ({})",
        style("Building").green().bold(),
        resolved_target_name,
        manifest.package.version,
        manifest.package.cxx_std,
    );

    run_memory_safety_check(project_dir, &manifest, args.deny_unsafe, args.no_safety)?;

    let toolchain_path = prepare_project_toolchain(
        project_dir,
        &manifest,
        cache,
        &args.profile,
        true,
        args.sanitize,
        args.no_safety,
    )?;

    let build_target = if build_all_targets {
        None
    } else {
        Some(resolved_target_name.as_str())
    };
    let build_dir = project_build_dir(project_dir, &manifest, &args.profile, args.sanitize);
    let fingerprint_path = build_dir.join(".beru-fingerprint");
    let deps_fingerprint_path = build_dir.join(".beru-deps-fingerprint");
    let mut fingerprint = beru_build::compute_project_fingerprint(
        project_dir,
        &toolchain_path,
        &args.profile,
        build_target,
    );
    let mut deps_fingerprint = String::new();
    // Include cached dependency `.beru-meta.json` build keys so rebuilding a
    // dependency (e.g. a modified path dependency) always invalidates `(fresh)`
    // and forces recompilation even when filesystem timestamps match.
    if let Ok(lock) = beru_manifest::BeruLock::from_dir(project_dir)
        && let Ok(abi) = toolchain::build_abi_profile(
            &manifest.package.cxx_std,
            &args.profile,
            manifest.build.shared_libs,
            vec![],
        )
    {
        let abi_hash = abi.hash();
        for pkg in &lock.packages {
            let meta_path = cache.build_meta_path(&abi_hash, &pkg.name, &pkg.version);
            if let Ok(meta) = std::fs::read_to_string(meta_path) {
                let meta_trimmed = meta.trim();
                deps_fingerprint.push_str(meta_trimmed);
                deps_fingerprint.push('\n');
                fingerprint.push(':');
                fingerprint.push_str(meta_trimmed);
            }
        }
    }
    let deps_changed = deps_fingerprint_path.exists()
        && std::fs::read_to_string(&deps_fingerprint_path)
            .is_ok_and(|stored| stored.trim() != deps_fingerprint.trim());
    let is_fresh = !deps_changed
        && build_dir.join("CMakeCache.txt").exists()
        && std::fs::read_to_string(&fingerprint_path)
            .is_ok_and(|stored| stored.trim() == fingerprint);

    if is_fresh {
        println!(
            "  {} {} built successfully (fresh)",
            style("Finished").green().bold(),
            resolved_target_name,
        );
        return Ok(());
    }

    println!("{} project...", style("Compiling").green().bold(),);
    beru_build::build_project_with_clean(
        project_dir,
        &build_dir,
        &toolchain_path,
        &args.profile,
        build_target,
        &[],
        deps_changed,
    )?;
    let _ = beru_core::fs::write_str_if_changed(&fingerprint_path, &fingerprint);
    let _ = beru_core::fs::write_str_if_changed(&deps_fingerprint_path, &deps_fingerprint);

    println!(
        "  {} {} built successfully",
        style("Finished").green().bold(),
        resolved_target_name,
    );

    Ok(())
}

/// Return whether sanitizers are active for the given manifest/profile/CLI override.
pub(crate) fn sanitizers_are_active(
    manifest: &BeruManifest,
    profile: &str,
    sanitize_override: bool,
) -> bool {
    sanitize_override
        || manifest.safety.sanitize
        || manifest
            .profile
            .get(profile)
            .is_some_and(|p| !p.sanitizers.is_empty())
}

/// Return `build-sanitize` when sanitizers are active so normal `build/` caches
/// are never clobbered or forced to reconfigure, otherwise `build`.
pub(crate) fn project_build_dir(
    project_dir: &Path,
    manifest: &BeruManifest,
    profile: &str,
    sanitize_override: bool,
) -> std::path::PathBuf {
    if sanitizers_are_active(manifest, profile, sanitize_override) {
        project_dir.join("build-sanitize")
    } else {
        project_dir.join("build")
    }
}

/// Run Beru's built-in static C++ memory safety analyzer when enabled.
///
/// Prints Rust-style diagnostics to stderr and fails the command if
/// `manifest.safety.strict` or `deny_unsafe` is set and findings are present.
pub(crate) fn run_memory_safety_check(
    project_dir: &Path,
    manifest: &BeruManifest,
    deny_unsafe: bool,
    no_safety: bool,
) -> Result<()> {
    if no_safety || !manifest.safety.enabled {
        return Ok(());
    }

    let options = beru_build::SafetyOptions {
        ignore: &manifest.safety.ignore,
    };
    let report = beru_build::analyze_project_memory_safety(project_dir, &options)?;
    if !report.has_findings() {
        return Ok(());
    }

    let formatted = beru_build::format_safety_report(&report, project_dir);
    eprint!("{formatted}");

    if manifest.safety.strict || deny_unsafe {
        bail!(
            "memory safety check failed: {} error(s), {} warning(s)",
            report.error_count(),
            report.warning_count()
        );
    }

    Ok(())
}

/// Resolve lockfile (updating if missing or stale), prepare cached dependencies,
/// and synthesize `beru-toolchain.cmake` in `project_dir`.
pub(crate) fn prepare_project_toolchain(
    project_dir: &Path,
    manifest: &BeruManifest,
    cache: &BeruCache,
    profile: &str,
    print_deps_banner: bool,
    sanitize_override: bool,
    no_safety: bool,
) -> Result<std::path::PathBuf> {
    let abi_profile = toolchain::build_abi_profile(
        &manifest.package.cxx_std,
        profile,
        manifest.build.shared_libs,
        vec![],
    )?;

    let abi_hash = abi_profile.hash();
    info!("ABI profile: {}", abi_profile);
    debug!("ABI hash: {}", abi_hash);

    let lock_path = project_dir.join("Beru.lock");
    let lockfile = if lock_path.exists() {
        let existing =
            beru_manifest::BeruLock::from_dir(project_dir).context("Failed to parse Beru.lock")?;
        if !beru_resolve::is_lockfile_consistent(manifest, &existing) {
            if std::env::var("BERU_OFFLINE").is_ok() {
                bail!(
                    "Beru.lock is inconsistent with Beru.toml and cannot be updated in offline mode. Run `beru resolve` while online."
                );
            }
            info!("Beru.lock is out of date, resolving dependencies...");
            let beru_exe = std::env::current_exe().ok();
            let generated = beru_resolve::resolve_graph(manifest, cache, project_dir, beru_exe)?;
            beru_core::fs::write_str_if_changed(&lock_path, &generated.to_string()?)
                .context("Failed to write Beru.lock")?;
            generated
        } else {
            existing
        }
    } else {
        info!("Beru.lock not found, resolving dependencies...");
        let beru_exe = std::env::current_exe().ok();
        let generated = beru_resolve::resolve_graph(manifest, cache, project_dir, beru_exe)?;
        beru_core::fs::write_str_if_changed(&lock_path, &generated.to_string()?)
            .context("Failed to write Beru.lock")?;
        generated
    };

    if print_deps_banner && !lockfile.packages.is_empty() {
        println!("{} dependencies...", style("Building").cyan().bold());
    }

    let (prefix_paths, cmake_deps) =
        prepare_locked_dependencies(&lockfile, manifest, cache, &abi_hash, project_dir, profile)?;

    let profile_cfg = manifest.profile.get(profile);
    let opt_str = profile_cfg.and_then(|p| p.optimization.as_ref().map(|o| o.to_string()));
    let warnings = profile_cfg.and_then(|p| p.warnings.as_deref());
    let lto = profile_cfg.map(|p| p.lto).unwrap_or(false);
    let profile_sanitizers = profile_cfg.map(|p| p.sanitizers.as_slice()).unwrap_or(&[]);
    let sanitizers = beru_build::effective_sanitizers(
        profile_sanitizers,
        sanitize_override || manifest.safety.sanitize,
        &manifest.safety.sanitizers,
    );
    if !sanitizers.is_empty()
        && let Err(msg) = beru_build::probe_sanitizer_support(&sanitizers)
    {
        bail!("{msg}");
    }
    let flags = profile_cfg.map(|p| p.flags.as_slice()).unwrap_or(&[]);

    let sys_deps: Vec<beru_build::SystemCMakeDependency> = manifest
        .system_dependencies
        .iter()
        .map(|(name, dep)| beru_build::SystemCMakeDependency {
            package_name: dep.cmake_package(),
            targets: dep.cmake_targets(name),
            pkg_config: dep.pkg_config().map(|s| s.to_string()),
            required: dep.is_required(),
        })
        .collect();

    let toolchain_config = beru_build::ToolchainConfig {
        optimization: opt_str.as_deref(),
        warnings,
        lto,
        sanitizers: &sanitizers,
        flags,
        system_deps: &sys_deps,
        memory_safety_warnings: manifest.safety.enabled
            && manifest.safety.compiler_warnings
            && !no_safety,
    };

    let toolchain_path = project_dir.join("beru-toolchain.cmake");
    let prefix_refs: Vec<&Path> = prefix_paths.iter().map(|p| p.as_path()).collect();
    generate_toolchain_cmake_with_config(
        &toolchain_path,
        &manifest.package.cxx_std,
        profile,
        &prefix_refs,
        &cmake_deps,
        &toolchain_config,
    )?;

    Ok(toolchain_path)
}

/// Resolve the correct target executable file from the src/ directory.
pub fn resolve_target(project_dir: &Path, target_arg: Option<&str>) -> Result<(String, bool)> {
    let src_dir = project_dir.join("src");
    if !src_dir.exists() {
        bail!("src/ directory not found in project");
    }

    let mut cpp_files = Vec::new();
    for entry in std::fs::read_dir(&src_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file()
            && path.extension().and_then(|s| s.to_str()) == Some("cpp")
            && let Some(name) = path.file_stem().and_then(|s| s.to_str())
        {
            cpp_files.push(name.to_string());
        }
    }

    if cpp_files.is_empty() {
        bail!("no .cpp files found in src/");
    }

    // Scenario B: User explicitly requested a target
    if let Some(t) = target_arg {
        let stem = t.strip_suffix(".cpp").unwrap_or(t);
        if cpp_files.contains(&stem.to_string()) {
            return Ok((stem.to_string(), false));
        } else {
            bail!("target file '{}.cpp' not found in src/", stem);
        }
    }

    // Scenario A: No arguments
    if cpp_files.len() == 1 {
        // Exactly 1 file
        return Ok((cpp_files[0].clone(), false));
    }

    if cpp_files.contains(&"main".to_string()) {
        // Multiple files, main.cpp exists
        return Ok(("main".to_string(), false));
    }

    // Multiple files, no main.cpp
    cpp_files.sort();
    let default_target = cpp_files[0].clone();

    Ok((default_target, true))
}
