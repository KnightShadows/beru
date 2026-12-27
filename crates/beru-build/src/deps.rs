use anyhow::{Context, Result, bail};
use console::style;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use beru_core::cache::BeruCache;
use beru_manifest::{BeruLock, BeruManifest, Dependency, LockedPackage};
use beru_recipe::{Recipe, beru_exe_dir, resolve_recipe};

static INSTALL_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
static BUILD_STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

fn install_lock(path: &Path) -> Arc<Mutex<()>> {
    let map = INSTALL_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        guard
            .entry(path.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

/// Compute a deterministic cache-identity key for a dependency build.
///
/// Includes lockfile metadata (name, version, source, checksum), profile, recipe build
/// configuration, and (for path dependencies) sorted relative file paths + contents.
pub fn compute_dep_build_key(
    pkg: &LockedPackage,
    opt_dep: Option<&Dependency>,
    recipe: Option<&Recipe>,
    project_dir: &Path,
    profile: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"name:");
    hasher.update(pkg.name.as_bytes());
    hasher.update(b"\nversion:");
    hasher.update(pkg.version.as_bytes());
    hasher.update(b"\nsource:");
    hasher.update(pkg.source.as_bytes());
    hasher.update(b"\nchecksum:");
    hasher.update(pkg.checksum.as_deref().unwrap_or("").as_bytes());
    hasher.update(b"\nprofile:");
    hasher.update(profile.as_bytes());
    hasher.update(b"\n");

    if let Some(r) = recipe {
        hasher.update(b"build_system:");
        hasher.update(r.build.system.as_bytes());
        hasher.update(b"\n");
        for arg in &r.build.cmake_args {
            hasher.update(b"cmake_arg:");
            hasher.update(arg.as_bytes());
            hasher.update(b"\n");
        }
        for cmd in &r.build.commands {
            hasher.update(b"cmd:");
            hasher.update(cmd.as_bytes());
            hasher.update(b"\n");
        }
    }

    let mut sorted_deps = pkg.dependencies.clone();
    sorted_deps.sort();
    for dep_name in &sorted_deps {
        hasher.update(b"dep:");
        hasher.update(dep_name.as_bytes());
        hasher.update(b"\n");
    }

    if let Some(Dependency::Path(p)) = opt_dep {
        let dir = if p.path.is_absolute() {
            p.path.clone()
        } else {
            project_dir.join(&p.path)
        };
        if dir.is_dir() {
            let mut files = Vec::new();
            collect_dep_source_files(&dir, 0, 8, &mut files);
            files.sort();
            for path in files {
                let rel = path.strip_prefix(&dir).unwrap_or(&path);
                hasher.update(b"path_file:");
                hasher.update(rel.to_string_lossy().replace('\\', "/").as_bytes());
                hasher.update(b":");
                if let Ok(bytes) = std::fs::read(&path) {
                    hasher.update((bytes.len() as u64).to_le_bytes());
                    hasher.update(&bytes);
                }
                hasher.update(b"\n");
            }
        }
    }

    beru_core::fs::hex_encode(&hasher.finalize()[..16])
}

fn collect_dep_source_files(dir: &Path, depth: usize, max_depth: usize, out: &mut Vec<PathBuf>) {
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
                    "build" | "_beru_build" | "target" | "vendor" | "node_modules"
                )
            {
                continue;
            }
            collect_dep_source_files(&path, depth + 1, max_depth, out);
        } else if ft.is_file() {
            out.push(path);
        }
    }
}

struct PackagePrep<'a> {
    pkg: &'a LockedPackage,
    opt_dep: Option<&'a Dependency>,
    install_prefix: PathBuf,
    build_key: String,
    recipe: Option<(Recipe, PathBuf)>,
    is_cached: bool,
    vendored_dir: Option<PathBuf>,
}

/// Resolve, build (if not cached), and inspect all dependencies in a lockfile.
///
/// Concurrent phases overlap network/git fetches for uncached packages and
/// prefix introspection for cached packages while keeping deterministic order
/// and clean build output.
///
/// Returns `(prefix_paths, cmake_dependencies)` ready to pass into toolchain
/// generation.
pub fn prepare_locked_dependencies(
    lockfile: &BeruLock,
    manifest: &BeruManifest,
    cache: &BeruCache,
    abi_hash: &str,
    project_dir: &Path,
    profile: &str,
) -> Result<(Vec<PathBuf>, Vec<crate::CMakeDependency>)> {
    let n = lockfile.packages.len();
    if n == 0 {
        return Ok((Vec::new(), Vec::new()));
    }

    let exe_dir = beru_exe_dir();
    let mut preps = Vec::with_capacity(n);
    let mut cached_indices = Vec::new();
    let mut fetch_indices = Vec::new();

    for (idx, pkg) in lockfile.packages.iter().enumerate() {
        let opt_dep = manifest.dependencies.get(&pkg.name);
        let install_prefix = cache.build_dir(abi_hash, &pkg.name, &pkg.version);
        let recipe = find_dep_recipe_with_exe(
            &pkg.name,
            &pkg.version,
            project_dir,
            cache,
            exe_dir.as_deref(),
        )?;
        let build_key = compute_dep_build_key(
            pkg,
            opt_dep,
            recipe.as_ref().map(|(r, _)| r),
            project_dir,
            profile,
        );
        let is_cached = cache.has_build_with_key(abi_hash, &pkg.name, &pkg.version, &build_key);

        let vendored_dir = if is_cached {
            println!(
                "  {} {} ({}) — cached",
                style("Using").blue().bold(),
                pkg.name,
                pkg.version,
            );
            cached_indices.push(idx);
            None
        } else {
            println!(
                "  {} {} ({})",
                style("Fetching").yellow().bold(),
                pkg.name,
                pkg.source,
            );
            let vend = project_dir
                .join("vendor")
                .join(format!("{}-{}", pkg.name, pkg.version));
            if vend.exists() {
                Some(vend)
            } else {
                fetch_indices.push(idx);
                None
            }
        };

        preps.push(PackagePrep {
            pkg,
            opt_dep,
            install_prefix,
            build_key,
            recipe,
            is_cached,
            vendored_dir,
        });
    }

    let mut fetched_sources: Vec<Option<PathBuf>> = vec![None; n];
    if fetch_indices.len() == 1 {
        let idx = fetch_indices[0];
        let p = &preps[idx];
        let src = resolve_package_source(
            &p.pkg.name,
            &p.pkg.version,
            p.opt_dep,
            p.pkg,
            p.recipe.as_ref(),
            cache,
            project_dir,
        )?;
        fetched_sources[idx] = Some(src);
    } else if fetch_indices.len() > 1 {
        let results: Vec<(usize, Result<PathBuf>)> = std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(fetch_indices.len());
            for &idx in &fetch_indices {
                let p = &preps[idx];
                handles.push(s.spawn(move || {
                    let res = resolve_package_source(
                        &p.pkg.name,
                        &p.pkg.version,
                        p.opt_dep,
                        p.pkg,
                        p.recipe.as_ref(),
                        cache,
                        project_dir,
                    );
                    (idx, res)
                }));
            }
            handles
                .into_iter()
                .map(|h| h.join().expect("dependency fetch worker panicked"))
                .collect()
        });

        for (idx, res) in results {
            fetched_sources[idx] = Some(res?);
        }
    }

    let mut cmake_deps_slots: Vec<Option<crate::CMakeDependency>> = vec![None; n];

    if cached_indices.len() == 1 {
        let idx = cached_indices[0];
        let p = &preps[idx];
        cmake_deps_slots[idx] = Some(load_or_inspect_dependency(
            &p.pkg.name,
            &p.install_prefix,
            p.recipe.as_ref().map(|(r, _)| r),
        ));
    } else if cached_indices.len() > 1 {
        let inspected: Vec<(usize, crate::CMakeDependency)> = std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(cached_indices.len());
            for &idx in &cached_indices {
                let p = &preps[idx];
                handles.push(s.spawn(move || {
                    let dep = load_or_inspect_dependency(
                        &p.pkg.name,
                        &p.install_prefix,
                        p.recipe.as_ref().map(|(r, _)| r),
                    );
                    (idx, dep)
                }));
            }
            handles
                .into_iter()
                .map(|h| h.join().expect("dependency inspect worker panicked"))
                .collect()
        });
        for (idx, dep) in inspected {
            cmake_deps_slots[idx] = Some(dep);
        }
    }

    let mut remaining: Vec<usize> = preps
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.is_cached)
        .map(|(idx, _)| idx)
        .collect();
    let mut built_names: std::collections::HashSet<&str> = preps
        .iter()
        .filter(|p| p.is_cached)
        .map(|p| p.pkg.name.as_str())
        .collect();

    while !remaining.is_empty() {
        // Partition unbuilt packages whose dependencies are already built/cached.
        let mut ready = Vec::new();
        let mut deferred = Vec::new();
        for idx in remaining {
            let deps_ready = preps[idx].pkg.dependencies.iter().all(|dep_name| {
                built_names.contains(dep_name.as_str())
                    || !preps.iter().any(|other| other.pkg.name == *dep_name)
            });
            if deps_ready {
                ready.push(idx);
            } else {
                deferred.push(idx);
            }
        }
        // Guard against cycles in metadata by draining deferred if no progress is possible.
        if ready.is_empty() {
            ready = std::mem::take(&mut deferred);
        }

        let mut layer_sources: Vec<(usize, PathBuf)> = Vec::with_capacity(ready.len());
        for &idx in &ready {
            let p = &preps[idx];
            let source_dir = if let Some(ref vend) = p.vendored_dir {
                println!(
                    "  {} {} ({}) — vendored",
                    style("Using").cyan().bold(),
                    p.pkg.name,
                    p.pkg.version
                );
                vend.clone()
            } else {
                fetched_sources[idx]
                    .take()
                    .expect("uncached non-vendored dependency must have resolved source")
            };
            println!("  {} {}...", style("Building").green().bold(), p.pkg.name);
            layer_sources.push((idx, source_dir));
        }

        if layer_sources.len() == 1 {
            let (idx, source_dir) = &layer_sources[0];
            let p = &preps[*idx];
            build_resolved_dep(
                source_dir,
                &p.install_prefix,
                &p.pkg.name,
                &p.pkg.version,
                &p.build_key,
                p.recipe.as_ref().map(|(r, _)| r),
                profile,
                None,
            )?;
            cmake_deps_slots[*idx] = Some(load_or_inspect_dependency(
                &p.pkg.name,
                &p.install_prefix,
                p.recipe.as_ref().map(|(r, _)| r),
            ));
        } else {
            let total_jobs = std::env::var("BERU_JOBS")
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&j| j > 0)
                .unwrap_or_else(|| {
                    std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(1)
                });
            let per_dep_jobs = (total_jobs / layer_sources.len()).max(1);
            let results: Vec<(usize, Result<crate::CMakeDependency>)> = std::thread::scope(|s| {
                let mut handles = Vec::with_capacity(layer_sources.len());
                for (idx, source_dir) in &layer_sources {
                    let idx = *idx;
                    let p = &preps[idx];
                    handles.push(s.spawn(move || {
                        let res = build_resolved_dep(
                            source_dir,
                            &p.install_prefix,
                            &p.pkg.name,
                            &p.pkg.version,
                            &p.build_key,
                            p.recipe.as_ref().map(|(r, _)| r),
                            profile,
                            Some(per_dep_jobs),
                        )
                        .map(|()| {
                            load_or_inspect_dependency(
                                &p.pkg.name,
                                &p.install_prefix,
                                p.recipe.as_ref().map(|(r, _)| r),
                            )
                        });
                        (idx, res)
                    }));
                }
                handles
                    .into_iter()
                    .map(|h| h.join().expect("dependency build worker panicked"))
                    .collect()
            });

            for (idx, res) in results {
                cmake_deps_slots[idx] = Some(res?);
            }
        }

        for idx in ready {
            built_names.insert(preps[idx].pkg.name.as_str());
        }
        remaining = deferred;
    }

    let mut prefix_paths = Vec::with_capacity(n);
    let mut cmake_deps = Vec::with_capacity(n);
    for (p, dep_opt) in preps.into_iter().zip(cmake_deps_slots) {
        prefix_paths.push(p.install_prefix);
        cmake_deps.push(dep_opt.expect("every dependency must have inspected metadata"));
    }

    Ok((prefix_paths, cmake_deps))
}

fn find_dep_recipe_with_exe(
    name: &str,
    version: &str,
    project_dir: &Path,
    cache: &BeruCache,
    exe_dir: Option<&Path>,
) -> Result<Option<(Recipe, PathBuf)>> {
    let mut recipe = resolve_recipe(
        name,
        Some(version),
        project_dir,
        exe_dir,
        Some(&cache.recipes_dir()),
        Some(&cache.index_dir()),
    )?;

    let vendored_recipe = project_dir
        .join("vendor")
        .join(format!("{name}-{version}"))
        .join("recipe.toml");
    if recipe.is_none()
        && vendored_recipe.exists()
        && let Ok(r) = Recipe::from_file(&vendored_recipe)
    {
        recipe = Some((r, vendored_recipe));
    }

    Ok(recipe)
}

#[allow(clippy::too_many_arguments)]
fn build_resolved_dep(
    source_dir: &Path,
    install_prefix: &Path,
    pkg_name: &str,
    pkg_version: &str,
    build_key: &str,
    recipe: Option<&Recipe>,
    profile: &str,
    jobs_override: Option<usize>,
) -> Result<()> {
    let lock = install_lock(install_prefix);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    // Re-check inside lock in case another worker just published the matching build.
    if meta_matches_key(install_prefix, build_key) {
        return Ok(());
    }

    let parent = install_prefix
        .parent()
        .context("dependency install prefix has no parent directory")?;
    std::fs::create_dir_all(parent)?;

    let seq = BUILD_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let staging_prefix = parent.join(format!(
        ".staging-{pkg_name}-{pkg_version}-{}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&staging_prefix)?;

    let build_res = (|| -> Result<()> {
        if let Some(r) = recipe {
            if r.build.system == "custom" {
                crate::build_dependency_custom(source_dir, &staging_prefix, &r.build.commands)?;
            } else {
                crate::build_dependency_cmake_with_jobs(
                    source_dir,
                    &staging_prefix,
                    &r.build.cmake_args,
                    None,
                    profile,
                    jobs_override,
                )?;
            }
        } else {
            crate::build_dependency_cmake_with_jobs(
                source_dir,
                &staging_prefix,
                &[],
                None,
                profile,
                jobs_override,
            )?;
        }

        // Inspect once inside staging and persist `.beru-cmake.toml` so warm builds
        // skip directory walks and CMake config parsing completely.
        let inspected = crate::inspect_installed_dependency(pkg_name, &staging_prefix, recipe);
        // Remap staging prefix paths to the final install_prefix before persisting.
        let remapped = crate::CMakeDependency {
            package_name: inspected.package_name,
            targets: inspected.targets,
            link_libs: inspected.link_libs,
            include_dirs: inspected
                .include_dirs
                .into_iter()
                .map(|d| match d.strip_prefix(&staging_prefix) {
                    Ok(rel) => install_prefix.join(rel),
                    Err(_) => d,
                })
                .collect(),
        };
        if let Ok(serialized) = toml::to_string(&remapped) {
            let _ = std::fs::write(staging_prefix.join(".beru-cmake.toml"), serialized);
        }

        // Write completion and identity marker last so partial installs are never cache hits.
        let meta = format!(
            "{{\"package\":\"{}\",\"version\":\"{}\",\"build_key\":\"{}\"}}\n",
            pkg_name, pkg_version, build_key
        );
        std::fs::write(staging_prefix.join(".beru-meta.json"), meta)?;

        // Atomically replace any stale/partial install_prefix.
        if install_prefix.exists() {
            if meta_matches_key(install_prefix, build_key) {
                let _ = std::fs::remove_dir_all(&staging_prefix);
                return Ok(());
            }
            let backup = parent.join(format!(
                ".old-{pkg_name}-{pkg_version}-{}-{seq}",
                std::process::id()
            ));
            let _ = std::fs::rename(install_prefix, &backup);
            let rename_res = std::fs::rename(&staging_prefix, install_prefix);
            let _ = std::fs::remove_dir_all(&backup);
            rename_res.with_context(|| {
                format!(
                    "failed to publish built dependency into {}",
                    install_prefix.display()
                )
            })?;
        } else if let Err(e) = std::fs::rename(&staging_prefix, install_prefix) {
            if meta_matches_key(install_prefix, build_key) {
                let _ = std::fs::remove_dir_all(&staging_prefix);
            } else {
                return Err(e).with_context(|| {
                    format!(
                        "failed to publish built dependency into {}",
                        install_prefix.display()
                    )
                });
            }
        }
        Ok(())
    })();

    if let Err(e) = build_res {
        let _ = std::fs::remove_dir_all(&staging_prefix);
        return Err(e);
    }

    Ok(())
}

fn load_or_inspect_dependency(
    pkg_name: &str,
    install_prefix: &Path,
    recipe: Option<&Recipe>,
) -> crate::CMakeDependency {
    let meta_path = install_prefix.join(".beru-cmake.toml");
    if let Ok(content) = std::fs::read_to_string(&meta_path)
        && let Ok(dep) = toml::from_str::<crate::CMakeDependency>(&content)
    {
        return dep;
    }
    let dep = crate::inspect_installed_dependency(pkg_name, install_prefix, recipe);
    if let Ok(serialized) = toml::to_string(&dep) {
        let _ = std::fs::write(&meta_path, serialized);
    }
    dep
}

fn meta_matches_key(prefix: &Path, expected_key: &str) -> bool {
    let Ok(content) = std::fs::read_to_string(prefix.join(".beru-meta.json")) else {
        return false;
    };
    content.contains(&format!("\"build_key\":\"{expected_key}\""))
        || content.contains(&format!("\"build_key\": \"{expected_key}\""))
}

/// Resolve a single dependency: find its source, build it, cache the result.
/// Returns the install prefix path for the built dependency.
pub fn resolve_and_build_locked_dep(
    pkg: &LockedPackage,
    opt_dep: Option<&Dependency>,
    cache: &BeruCache,
    abi_hash: &str,
    project_dir: &Path,
    profile: &str,
) -> Result<PathBuf> {
    let name = &pkg.name;
    let version = &pkg.version;
    let install_prefix = cache.build_dir(abi_hash, name, version);

    let exe_dir = beru_exe_dir();
    let recipe = find_dep_recipe_with_exe(name, version, project_dir, cache, exe_dir.as_deref())?;
    let build_key = compute_dep_build_key(
        pkg,
        opt_dep,
        recipe.as_ref().map(|(r, _)| r),
        project_dir,
        profile,
    );

    if cache.has_build_with_key(abi_hash, name, version, &build_key) {
        println!(
            "  {} {} ({}) — cached",
            style("Using").blue().bold(),
            name,
            version,
        );
        return Ok(install_prefix);
    }

    println!(
        "  {} {} ({})",
        style("Fetching").yellow().bold(),
        name,
        pkg.source,
    );

    let vendored_dir = project_dir.join("vendor").join(format!("{name}-{version}"));

    let source_dir = if vendored_dir.exists() {
        println!(
            "  {} {} ({}) — vendored",
            style("Using").cyan().bold(),
            name,
            version
        );
        vendored_dir
    } else {
        resolve_package_source(
            name,
            version,
            opt_dep,
            pkg,
            recipe.as_ref(),
            cache,
            project_dir,
        )?
    };

    println!("  {} {}...", style("Building").green().bold(), name);
    build_resolved_dep(
        &source_dir,
        &install_prefix,
        name,
        version,
        &build_key,
        recipe.as_ref().map(|(r, _)| r),
        profile,
        None,
    )?;

    Ok(install_prefix)
}

/// Resolve the source directory for a locked dependency package.
pub fn resolve_package_source(
    name: &str,
    version: &str,
    opt_dep: Option<&Dependency>,
    pkg: &LockedPackage,
    recipe: Option<&(Recipe, PathBuf)>,
    cache: &BeruCache,
    project_dir: &Path,
) -> Result<PathBuf> {
    match opt_dep {
        Some(Dependency::Git(_)) | Some(Dependency::Path(_)) => {
            fetch_dependency_source(name, opt_dep.unwrap(), pkg, cache, project_dir)
        }
        Some(Dependency::Registry(_)) | Some(Dependency::Version(_)) | None => {
            if let Some((r, _)) = recipe {
                let src = &r.source;
                if let Some(url) = &src.url {
                    if url.ends_with(".tar.gz") || url.ends_with(".tgz") {
                        let sha = pkg
                            .checksum
                            .clone()
                            .or_else(|| src.sha256.clone())
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "sha256 checksum missing for tarball of package '{}' ({})",
                                    name,
                                    url
                                )
                            })?;
                        let extracted = beru_recipe::fetch_tarball(cache, url, &sha)?;
                        beru_recipe::find_source_root(&extracted)
                    } else {
                        let pin = pkg
                            .checksum
                            .as_deref()
                            .or(src.tag.as_deref())
                            .or(Some(version));
                        beru_recipe::fetch_git(cache, url, pin)
                    }
                } else if let Some(git) = &src.git {
                    let pin = pkg
                        .checksum
                        .as_deref()
                        .or(src.tag.as_deref())
                        .or(Some(version));
                    beru_recipe::fetch_git(cache, git, pin)
                } else {
                    bail!("Recipe for {} has no source", name);
                }
            } else {
                bail!(
                    "Could not find source or recipe for transitive dependency {}",
                    name
                );
            }
        }
    }
}

/// Fetch a dependency's source code (from Git or a local path).
pub fn fetch_dependency_source(
    name: &str,
    dep: &Dependency,
    pkg: &LockedPackage,
    cache: &BeruCache,
    project_dir: &Path,
) -> Result<PathBuf> {
    match dep {
        Dependency::Git(g) => {
            let pin = pkg
                .checksum
                .as_deref()
                .or(g.rev.as_deref())
                .or(g.tag.as_deref())
                .or(g.branch.as_deref());
            let repo_dir = beru_recipe::fetch_git(cache, &g.git, pin)?;
            Ok(repo_dir)
        }
        Dependency::Path(p) => {
            let resolved = if p.path.is_absolute() {
                p.path.clone()
            } else {
                project_dir.join(&p.path)
            };
            if !resolved.exists() {
                bail!(
                    "path dependency '{}' does not exist: {}",
                    name,
                    resolved.display()
                );
            }
            Ok(resolved)
        }
        Dependency::Registry(_) | Dependency::Version(_) => {
            bail!(
                "Registry dependencies cannot be fetched via fetch_dependency_source. Use recipes instead."
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_missing_sha256_returns_error_not_panic() {
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("proj");
        let recipe_dir = project_dir.join("recipes").join("no-sha-pkg");
        fs::create_dir_all(&recipe_dir).unwrap();

        fs::write(
            recipe_dir.join("recipe.toml"),
            r#"[package]
name = "no-sha-pkg"
version = "1.0.0"
type = "header-only"

[source]
url = "https://example.com/no-sha-pkg-1.0.0.tar.gz"

[export]
include-dirs = ["include"]
"#,
        )
        .unwrap();

        let cache = BeruCache::with_root(temp.path().join(".beru"));
        cache.ensure_dirs().unwrap();

        let pkg = LockedPackage {
            name: "no-sha-pkg".to_string(),
            version: "1.0.0".to_string(),
            source: "registry".to_string(),
            checksum: None,
            dependencies: vec![],
        };

        let result =
            resolve_and_build_locked_dep(&pkg, None, &cache, "dummy_abi", &project_dir, "debug");

        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("sha256 checksum missing for tarball"));
    }

    #[test]
    fn test_prepare_locked_dependencies_multiple_cached_preserves_order() {
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("proj");
        fs::create_dir_all(&project_dir).unwrap();

        let cache = BeruCache::with_root(temp.path().join(".beru"));
        cache.ensure_dirs().unwrap();

        let abi_hash = "abi123";
        let manifest =
            BeruManifest::parse_toml("[package]\nname = \"app\"\nversion = \"0.1.0\"\n").unwrap();
        let lock = BeruLock {
            version: 1,
            packages: vec![
                LockedPackage {
                    name: "alpha".to_string(),
                    version: "1.0.0".to_string(),
                    source: "registry".to_string(),
                    checksum: None,
                    dependencies: vec![],
                },
                LockedPackage {
                    name: "beta".to_string(),
                    version: "2.0.0".to_string(),
                    source: "registry".to_string(),
                    checksum: None,
                    dependencies: vec![],
                },
            ],
        };

        for pkg in &lock.packages {
            let prefix = cache.build_dir(abi_hash, &pkg.name, &pkg.version);
            fs::create_dir_all(prefix.join("include").join(&pkg.name)).unwrap();
            fs::write(
                prefix.join("include").join(&pkg.name).join("h.hpp"),
                "// hdr",
            )
            .unwrap();
            let key = compute_dep_build_key(pkg, None, None, &project_dir, "debug");
            fs::write(
                prefix.join(".beru-meta.json"),
                format!(
                    "{{\"package\":\"{}\",\"version\":\"{}\",\"build_key\":\"{}\"}}\n",
                    pkg.name, pkg.version, key
                ),
            )
            .unwrap();
        }

        let (prefixes, deps) =
            prepare_locked_dependencies(&lock, &manifest, &cache, abi_hash, &project_dir, "debug")
                .unwrap();

        assert_eq!(prefixes.len(), 2);
        assert_eq!(deps.len(), 2);
        assert!(prefixes[0].ends_with("alpha-1.0.0"));
        assert!(prefixes[1].ends_with("beta-2.0.0"));
    }

    #[test]
    fn test_dep_build_key_changes_with_recipe_args_and_deps() {
        let temp = tempfile::tempdir().unwrap();
        let pkg1 = LockedPackage {
            name: "alpha".to_string(),
            version: "1.0.0".to_string(),
            source: "registry @ 1.0.0".to_string(),
            checksum: Some("aaa".to_string()),
            dependencies: vec!["base".to_string()],
        };
        let mut pkg2 = pkg1.clone();
        pkg2.checksum = Some("bbb".to_string());

        let mut pkg3 = pkg1.clone();
        pkg3.dependencies.push("extra".to_string());

        let k1 = compute_dep_build_key(&pkg1, None, None, temp.path(), "debug");
        let k2 = compute_dep_build_key(&pkg2, None, None, temp.path(), "debug");
        let k3 = compute_dep_build_key(&pkg3, None, None, temp.path(), "debug");
        let k_rel = compute_dep_build_key(&pkg1, None, None, temp.path(), "release");

        assert_ne!(k1, k2, "checksum change must invalidate build key");
        assert_ne!(k1, k3, "dependency graph change must invalidate build key");
        assert_ne!(k1, k_rel, "profile change must invalidate build key");
    }

    #[test]
    fn test_concurrent_dep_builds_do_not_corrupt_cache() {
        let temp = tempfile::tempdir().unwrap();
        let src_dir = temp.path().join("hdr-dep");
        fs::create_dir_all(src_dir.join("include")).unwrap();
        fs::write(
            src_dir.join("CMakeLists.txt"),
            "cmake_minimum_required(VERSION 3.20)\nproject(hdr-dep LANGUAGES NONE)\ninstall(DIRECTORY include/ DESTINATION include)\n",
        )
        .unwrap();
        fs::write(src_dir.join("include/hdr.hpp"), "#pragma once\n").unwrap();

        let cache = BeruCache::with_root(temp.path().join(".beru"));
        cache.ensure_dirs().unwrap();
        let install_prefix = cache.build_dir("abi-race", "hdr-dep", "1.0.0");

        let results: Vec<Result<()>> = std::thread::scope(|s| {
            (0..4)
                .map(|_| {
                    let src_dir = &src_dir;
                    let install_prefix = &install_prefix;
                    s.spawn(move || {
                        build_resolved_dep(
                            src_dir,
                            install_prefix,
                            "hdr-dep",
                            "1.0.0",
                            "race-key-1",
                            None,
                            "debug",
                            Some(1),
                        )
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|h| h.join().expect("worker panicked"))
                .collect()
        });

        for r in results {
            assert!(r.is_ok(), "concurrent build failed: {r:?}");
        }
        assert!(cache.has_build_with_key("abi-race", "hdr-dep", "1.0.0", "race-key-1"));
        assert!(install_prefix.join("include/hdr.hpp").exists());
        assert!(!src_dir.join("_beru_build").exists());

        // No leftover staging/old directories
        let parent = install_prefix.parent().unwrap();
        let leftovers: Vec<_> = fs::read_dir(parent)
            .unwrap()
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with(".staging-") || n.starts_with(".old-")
            })
            .collect();
        assert!(leftovers.is_empty(), "leftover temp dirs: {leftovers:?}");
    }
}
