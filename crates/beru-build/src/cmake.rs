use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::Command;
use tracing::{debug, info};

fn cached_cmake_path() -> Result<std::path::PathBuf> {
    beru_core::fs::which_cached("cmake")
        .context("cmake not found on PATH. Install CMake (https://cmake.org) to use Beru.")
}

fn run_inherited(mut cmd: Command, action: &str) -> Result<()> {
    let status = cmd
        .status()
        .with_context(|| format!("failed to run {action}"))?;

    if !status.success() {
        bail!("{action} failed (exit code: {:?})", status.code());
    }
    Ok(())
}

/// Invoke CMake to configure a project.
///
/// Runs: `cmake -S <source_dir> -B <build_dir> [extra_args...]`
pub fn cmake_configure(
    source_dir: &Path,
    build_dir: &Path,
    install_prefix: &Path,
    extra_args: &[String],
    toolchain_file: Option<&Path>,
) -> Result<()> {
    let cmake = cached_cmake_path()?;

    let mut pass_toolchain_flag = toolchain_file.is_some();
    let cache_file = build_dir.join("CMakeCache.txt");
    let mut is_fresh_configure = !cache_file.exists();
    if cache_file.exists() {
        if is_cmake_cache_valid(&cache_file, source_dir, toolchain_file) {
            pass_toolchain_flag = false;
        } else {
            let _ = std::fs::remove_file(&cache_file);
            let cmake_files = build_dir.join("CMakeFiles");
            if cmake_files.exists() {
                let _ = std::fs::remove_dir_all(&cmake_files);
            }
            is_fresh_configure = true;
        }
    }

    let mut cmd = Command::new(&cmake);
    cmd.arg("-S").arg(source_dir);
    cmd.arg("-B").arg(build_dir);

    let caller_set_generator = extra_args.iter().any(|a| a == "-G" || a.starts_with("-G"))
        || std::env::var_os("CMAKE_GENERATOR").is_some();
    if is_fresh_configure && !caller_set_generator && should_auto_use_ninja() {
        cmd.arg("-G").arg("Ninja");
    }

    cmd.arg(format!(
        "-DCMAKE_INSTALL_PREFIX={}",
        install_prefix.display()
    ));

    if pass_toolchain_flag && let Some(tc) = toolchain_file {
        cmd.arg(format!("-DCMAKE_TOOLCHAIN_FILE={}", tc.display()));
    }

    for arg in extra_args {
        cmd.arg(arg);
    }

    info!(
        "configuring: cmake -S {} -B {}",
        source_dir.display(),
        build_dir.display()
    );
    debug!("full command: {:?}", cmd);

    run_inherited(cmd, "cmake configure")
}

/// Invoke CMake to build a configured project.
///
/// Runs: `cmake --build <build_dir> --parallel [--config <build_type>]`
pub fn cmake_build(build_dir: &Path, target: Option<&str>, build_type: Option<&str>) -> Result<()> {
    cmake_build_with_jobs(build_dir, target, build_type, None)
}

/// Invoke CMake to build a configured project with an optional parallel job cap.
pub fn cmake_build_with_jobs(
    build_dir: &Path,
    target: Option<&str>,
    build_type: Option<&str>,
    jobs_override: Option<usize>,
) -> Result<()> {
    cmake_build_inner(build_dir, target, build_type, jobs_override, false)
}

fn cmake_build_inner(
    build_dir: &Path,
    target: Option<&str>,
    build_type: Option<&str>,
    jobs_override: Option<usize>,
    clean_first: bool,
) -> Result<()> {
    let cmake = cached_cmake_path()?;

    info!("building: cmake --build {}", build_dir.display());

    let mut cmd = Command::new(&cmake);
    cmd.arg("--build").arg(build_dir);

    if clean_first {
        cmd.arg("--clean-first");
    }

    if let Some(j) = jobs_override {
        cmd.arg("--parallel").arg(j.max(1).to_string());
    } else if let Ok(jobs) = std::env::var("BERU_JOBS") {
        cmd.arg("--parallel").arg(jobs);
    } else {
        cmd.arg("--parallel");
    }

    if let Some(t) = target {
        cmd.arg("--target").arg(t);
    }
    if let Some(bt) = build_type {
        cmd.arg("--config").arg(bt);
    }

    run_inherited(cmd, "cmake build")
}

/// Invoke CMake to install built artifacts.
///
/// Runs: `cmake --install <build_dir> [--config <build_type>]`
pub fn cmake_install(build_dir: &Path, build_type: Option<&str>) -> Result<()> {
    let cmake = cached_cmake_path()?;

    info!("installing: cmake --install {}", build_dir.display());

    let mut cmd = Command::new(&cmake);
    cmd.arg("--install").arg(build_dir);
    if let Some(bt) = build_type {
        cmd.arg("--config").arg(bt);
    }

    run_inherited(cmd, "cmake install")
}

/// Full build pipeline for a dependency using CMake:
/// configure → build → install into the cache.
pub fn build_dependency_cmake(
    source_dir: &Path,
    install_prefix: &Path,
    cmake_args: &[String],
    toolchain_file: Option<&Path>,
    profile: &str,
) -> Result<()> {
    build_dependency_cmake_with_jobs(
        source_dir,
        install_prefix,
        cmake_args,
        toolchain_file,
        profile,
        None,
    )
}

/// Full build pipeline for a dependency using CMake with an optional parallel job cap.
pub fn build_dependency_cmake_with_jobs(
    source_dir: &Path,
    install_prefix: &Path,
    cmake_args: &[String],
    toolchain_file: Option<&Path>,
    profile: &str,
    jobs_override: Option<usize>,
) -> Result<()> {
    // Use an isolated temporary build directory so concurrent builds of the same
    // source (e.g. different ABIs or separate processes) never clobber each other
    // and vendored/path dependency trees stay clean.
    let temp_build = tempfile::Builder::new()
        .prefix("beru-dep-build-")
        .tempdir()
        .context("failed to create temporary dependency build directory")?;
    let build_dir = temp_build.path();

    let cmake_build_type = match profile {
        "debug" => "Debug",
        "release" => "Release",
        "relwithdebinfo" => "RelWithDebInfo",
        "minsizerel" => "MinSizeRel",
        other => other,
    };

    let mut extra_args = cmake_args.to_vec();
    extra_args.push(format!("-DCMAKE_BUILD_TYPE={}", cmake_build_type));

    // Ensure dependency builds use the same detected C++ compiler (respecting CXX)
    // as the project's AbiProfile unless caller explicitly configured one.
    if toolchain_file.is_none()
        && !extra_args
            .iter()
            .any(|arg| arg.starts_with("-DCMAKE_CXX_COMPILER"))
        && let Ok(compiler) = beru_core::toolchain::detect_compiler()
    {
        let comp_path = compiler.path.to_string_lossy().replace('\\', "/");
        extra_args.push(format!("-DCMAKE_CXX_COMPILER={comp_path}"));
    }

    // Disable test suites, examples, and docs for dependencies by default
    let default_disables = [
        "-DBUILD_TESTING=OFF",
        "-DBUILD_TESTS=OFF",
        "-DFMT_TEST=OFF",
        "-DFMT_DOC=OFF",
        "-DJSON_BuildTests=OFF",
        "-DSPDLOG_BUILD_TESTS=OFF",
        "-DSPDLOG_BUILD_EXAMPLE=OFF",
        "-DCATCH_BUILD_TESTING=OFF",
        "-Dgtest_build_tests=OFF",
        "-Dgmock_build_tests=OFF",
    ];
    for flag in &default_disables {
        let key = flag.split('=').next().unwrap();
        if !extra_args.iter().any(|arg| arg.starts_with(key)) {
            extra_args.push(flag.to_string());
        }
    }

    cmake_configure(
        source_dir,
        build_dir,
        install_prefix,
        &extra_args,
        toolchain_file,
    )?;

    cmake_build_with_jobs(build_dir, None, Some(cmake_build_type), jobs_override)?;
    cmake_install(build_dir, Some(cmake_build_type))?;

    Ok(())
}

/// Build the user's project using CMake.
///
/// This generates a toolchain file in the project's build directory,
/// then runs configure + build.
pub fn build_project(
    project_dir: &Path,
    build_dir: &Path,
    toolchain_file: &Path,
    profile: &str,
    target: Option<&str>,
    extra_args: &[String],
) -> Result<()> {
    build_project_with_clean(
        project_dir,
        build_dir,
        toolchain_file,
        profile,
        target,
        extra_args,
        false,
    )
}

/// Build the user's project using CMake, optionally cleaning targets first.
///
/// Passing `clean_first = true` forces recompilation against updated dependency
/// artifacts even when filesystem timestamps fall within the same second.
pub fn build_project_with_clean(
    project_dir: &Path,
    build_dir: &Path,
    toolchain_file: &Path,
    profile: &str,
    target: Option<&str>,
    extra_args: &[String],
    clean_first: bool,
) -> Result<()> {
    cmake_configure(
        project_dir,
        build_dir,
        build_dir,
        extra_args,
        Some(toolchain_file),
    )?;
    let cmake_build_type = match profile {
        "debug" => "Debug",
        "release" => "Release",
        "relwithdebinfo" => "RelWithDebInfo",
        "minsizerel" => "MinSizeRel",
        other => other,
    };
    cmake_build_inner(build_dir, target, Some(cmake_build_type), None, clean_first)?;

    // Export compile_commands.json to project root for clangd / LSP editors
    let compile_commands = build_dir.join("compile_commands.json");
    if compile_commands.exists() {
        let dest = project_dir.join("compile_commands.json");
        let _ = std::fs::copy(&compile_commands, &dest);
    }

    Ok(())
}

/// Compute a fast SHA-256 fingerprint of a project's build inputs (manifest,
/// lockfile, CMakeLists, toolchain, profile, target, and `src/` + `include/` file metadata).
///
/// Used to skip spawning `cmake` entirely on unchanged no-op rebuilds (similar to
/// Cargo's `.fingerprint` files).
pub fn compute_project_fingerprint(
    project_dir: &Path,
    toolchain_file: &Path,
    profile: &str,
    target: Option<&str>,
) -> String {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(b"profile:");
    hasher.update(profile.as_bytes());
    hasher.update(b"\ntarget:");
    hasher.update(target.unwrap_or("").as_bytes());
    hasher.update(b"\n");

    for fixed in [
        project_dir.join("Beru.toml"),
        project_dir.join("Beru.lock"),
        project_dir.join("CMakeLists.txt"),
        toolchain_file.to_path_buf(),
    ] {
        hash_file_meta(&mut hasher, &fixed, project_dir);
    }

    let mut source_files = Vec::new();
    for subdir in ["src", "include", "tests"] {
        let dir = project_dir.join(subdir);
        if dir.is_dir() {
            collect_fingerprint_files(&dir, 0, 8, &mut source_files);
        }
    }
    source_files.sort();
    for path in source_files {
        hash_file_meta(&mut hasher, &path, project_dir);
    }

    beru_core::fs::hex_encode(&hasher.finalize()[..16])
}

fn collect_fingerprint_files(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<std::path::PathBuf>,
) {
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
            collect_fingerprint_files(&path, depth + 1, max_depth, out);
        } else if ft.is_file() {
            out.push(path);
        }
    }
}

fn hash_file_meta(hasher: &mut sha2::Sha256, path: &Path, base: &Path) {
    use sha2::Digest;

    let rel = path.strip_prefix(base).unwrap_or(path);
    hasher.update(rel.to_string_lossy().as_bytes());
    hasher.update(b":");
    if let Ok(bytes) = std::fs::read(path) {
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    } else {
        hasher.update(b"missing");
    }
    hasher.update(b"\n");
}

fn should_auto_use_ninja() -> bool {
    if beru_core::fs::which_cached("ninja").is_err() {
        return false;
    }
    if !cfg!(windows) {
        return true;
    }
    // On Windows, Ninja with MSVC requires a Developer Command Prompt (INCLUDE/LIB).
    // Only auto-select Ninja when GCC/Clang is active or VSINSTALLDIR is already set.
    if std::env::var_os("VSINSTALLDIR").is_some() {
        return true;
    }
    beru_core::toolchain::detect_compiler()
        .is_ok_and(|c| c.family != beru_core::toolchain::CompilerFamily::Msvc)
}

fn is_cmake_cache_valid(
    cache_file: &Path,
    source_dir: &Path,
    toolchain_file: Option<&Path>,
) -> bool {
    let Ok(content) = std::fs::read_to_string(cache_file) else {
        return false;
    };

    let mut home_matches = false;
    let mut toolchain_matches = toolchain_file.is_none();

    for line in content.lines() {
        if let Some(val) = line.strip_prefix("CMAKE_HOME_DIRECTORY:INTERNAL=") {
            home_matches = cmake_paths_match(Path::new(val.trim()), source_dir);
        } else if let Some(tc) = toolchain_file
            && let Some(val) = line
                .strip_prefix("CMAKE_TOOLCHAIN_FILE:FILEPATH=")
                .or_else(|| line.strip_prefix("CMAKE_TOOLCHAIN_FILE:PATH="))
                .or_else(|| line.strip_prefix("CMAKE_TOOLCHAIN_FILE:STRING="))
        {
            toolchain_matches = cmake_paths_match(Path::new(val.trim()), tc);
        }
    }

    home_matches && toolchain_matches
}

fn cmake_paths_match(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| -> String {
        let resolved = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let raw = resolved.to_string_lossy();
        let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        let fwd = stripped
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_string();
        if cfg!(windows) {
            fwd.to_ascii_lowercase()
        } else {
            fwd
        }
    };
    norm(a) == norm(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cmake_cache_validation() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src_proj");
        std::fs::create_dir_all(&src).unwrap();
        let tc = src.join("beru-toolchain.cmake");
        std::fs::write(&tc, "# tc").unwrap();
        let cache = dir.path().join("CMakeCache.txt");

        let norm_src = src.canonicalize().unwrap();
        let norm_src_s = norm_src
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/");
        let norm_tc_s = tc
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/");

        std::fs::write(
            &cache,
            format!(
                "CMAKE_HOME_DIRECTORY:INTERNAL={}\nCMAKE_TOOLCHAIN_FILE:FILEPATH={}\n",
                norm_src_s, norm_tc_s
            ),
        )
        .unwrap();
        assert!(is_cmake_cache_valid(&cache, &src, Some(&tc)));

        std::fs::write(
            &cache,
            format!("CMAKE_HOME_DIRECTORY:INTERNAL={}\n", norm_src_s),
        )
        .unwrap();
        assert!(!is_cmake_cache_valid(&cache, &src, Some(&tc)));
    }

    #[test]
    fn test_fingerprint_changes_on_same_length_content_edit() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("proj");
        std::fs::create_dir_all(proj.join("src")).unwrap();
        let tc = proj.join("beru-toolchain.cmake");
        std::fs::write(&tc, "# tc\n").unwrap();
        let main = proj.join("src/main.cpp");

        std::fs::write(&main, "int main() { return 0; }\n").unwrap();
        let fp1 = compute_project_fingerprint(&proj, &tc, "debug", Some("proj"));

        // Exact same byte length edit
        std::fs::write(&main, "int main() { return 1; }\n").unwrap();
        let fp2 = compute_project_fingerprint(&proj, &tc, "debug", Some("proj"));

        assert_ne!(
            fp1, fp2,
            "fingerprint must change when file contents change even with identical length"
        );
    }

    #[test]
    fn test_fingerprint_includes_tests_dir() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("proj");
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::create_dir_all(proj.join("tests")).unwrap();
        let tc = proj.join("beru-toolchain.cmake");
        std::fs::write(&tc, "# tc\n").unwrap();
        std::fs::write(proj.join("src/main.cpp"), "int main() { return 0; }\n").unwrap();
        let test_file = proj.join("tests/test_main.cpp");

        std::fs::write(&test_file, "int main() { return 0; }\n").unwrap();
        let fp1 = compute_project_fingerprint(&proj, &tc, "debug", None);

        std::fs::write(&test_file, "int main() { return 1; }\n").unwrap();
        let fp2 = compute_project_fingerprint(&proj, &tc, "debug", None);

        assert_ne!(
            fp1, fp2,
            "fingerprint must change when files under tests/ change"
        );
    }
}
