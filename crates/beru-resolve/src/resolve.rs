use anyhow::Result;
use beru_core::cache::BeruCache;
use beru_manifest::{BeruLock, BeruManifest, LockedPackage};
use pubgrub::Reporter;
use pubgrub::SemanticVersion;
use pubgrub::resolve;
use std::error::Error;
use std::path::PathBuf;

fn format_error_chain(prefix: &str, err: &(dyn Error + 'static)) -> String {
    let mut parts = vec![format!("{}: {}", prefix, err)];
    let mut current = err.source();
    while let Some(cause) = current {
        let cause_str = cause.to_string();
        if !parts.iter().any(|p| p.contains(&cause_str)) {
            parts.push(cause_str);
        }
        current = cause.source();
    }
    parts.join(": ")
}

fn format_pubgrub_error(err: &pubgrub::PubGrubError<crate::BeruProvider>) -> String {
    match err {
        pubgrub::PubGrubError::NoSolution(tree) => pubgrub::DefaultStringReporter::report(tree),
        pubgrub::PubGrubError::ErrorChoosingVersion { package, source } => format_error_chain(
            &format!("Choosing a version for {} failed", package),
            source,
        ),
        pubgrub::PubGrubError::ErrorRetrievingDependencies {
            package,
            version,
            source,
        } => format_error_chain(
            &format!(
                "Retrieving dependencies for {} v{} failed",
                package, version
            ),
            source,
        ),
        pubgrub::PubGrubError::ErrorInShouldCancel(source) => {
            format_error_chain("Resolution was cancelled", source)
        }
    }
}

/// Compute the full dependency graph for a manifest using PubGrub.
pub fn resolve_graph(
    manifest: &BeruManifest,
    cache: &BeruCache,
    project_dir: &std::path::Path,
    beru_exe_dir: Option<PathBuf>,
) -> Result<BeruLock> {
    let provider = crate::BeruProvider::new(cache, project_dir, beru_exe_dir.clone());

    for (name, dep) in &manifest.dependencies {
        provider.add_source(name, dep);
    }

    let root_pkg = "root".to_string();
    let root_version = SemanticVersion::new(0, 0, 0);

    let mut root_deps = Vec::new();
    for (name, dep) in &manifest.dependencies {
        let range = match dep.version_string() {
            Some(vs) => crate::try_version_req_to_range(vs).map_err(|e| {
                anyhow::anyhow!(
                    "Invalid version constraint for dependency '{}': {}",
                    name,
                    e
                )
            })?,
            None => pubgrub::Range::full(),
        };
        root_deps.push((name.clone(), range));
    }

    provider.deps_cache.borrow_mut().insert(
        (root_pkg.clone(), root_version),
        pubgrub::Dependencies::Available(root_deps.into_iter().collect()),
    );

    let solution = match resolve(&provider, root_pkg, root_version) {
        Ok(s) => s,
        Err(err) => {
            anyhow::bail!(
                "Dependency resolution failed: {}",
                format_pubgrub_error(&err)
            );
        }
    };

    let mut locked_packages = Vec::new();
    for (name, version) in solution {
        if name == "root" {
            continue;
        }

        let source_str = if let Some(dep) = provider.sources.borrow().get(&name) {
            dep.source_display()
        } else {
            "bundled".to_string()
        };

        let deps_cache = provider.deps_cache.borrow();
        let deps_keys: Vec<String> = if let Some(pubgrub::Dependencies::Available(deps)) =
            deps_cache.get(&(name.clone(), version))
        {
            deps.iter().map(|(k, _)| k.clone()).collect()
        } else {
            Vec::new()
        };

        let mut checksum = None;
        if let Some(beru_manifest::Dependency::Git(g)) = provider.sources.borrow().get(&name) {
            let pin = g
                .rev
                .as_deref()
                .or(g.tag.as_deref())
                .or(g.branch.as_deref());
            if let Some(p) = pin {
                if let Ok(sha) = resolve_git_tag_to_sha(&g.git, p) {
                    checksum = Some(sha);
                }
            }
        } else {
            let cached_recipe = provider
                .recipes_cache
                .borrow()
                .get(&(name.clone(), version))
                .cloned();
            let resolved_recipe = if cached_recipe.is_some() {
                cached_recipe
            } else if let Ok(Some((r, _))) = beru_recipe::resolve_recipe(
                &name,
                Some(&version.to_string()),
                project_dir,
                beru_exe_dir.as_deref(),
                Some(&cache.recipes_dir()),
                Some(&cache.index_dir()),
            ) {
                Some(r)
            } else {
                None
            };

            if let Some(recipe) = resolved_recipe {
                if let Some(sha) = &recipe.source.sha256 {
                    checksum = Some(sha.clone());
                } else if let (Some(git_url), Some(git_tag)) =
                    (&recipe.source.git, &recipe.source.tag)
                {
                    if let Ok(sha) = resolve_git_tag_to_sha(git_url, git_tag) {
                        checksum = Some(sha);
                    } else {
                        tracing::warn!(
                            "Failed to resolve git tag {} for {} to a commit SHA",
                            git_tag,
                            name
                        );
                    }
                }
            }
        }

        locked_packages.push(LockedPackage {
            name,
            version: version.to_string(),
            source: source_str,
            checksum,
            dependencies: deps_keys,
        });
    }

    locked_packages.sort_by(|a, b| a.name.cmp(&b.name));

    Ok(BeruLock {
        version: 1,
        packages: locked_packages,
    })
}

fn resolve_git_tag_to_sha(url: &str, tag: &str) -> Result<String> {
    if beru_recipe::is_git_commit_sha(tag) {
        return Ok(tag.to_string());
    }

    if std::env::var("BERU_OFFLINE").is_ok() {
        anyhow::bail!("cannot query remote git tags for '{}' in offline mode", url);
    }

    let output = std::process::Command::new("git")
        .arg("ls-remote")
        .arg(url)
        .arg(tag)
        .output()
        .map_err(|e| anyhow::anyhow!("Failed to run git ls-remote: {}", e))?;

    if !output.status.success() {
        anyhow::bail!(
            "git ls-remote failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    // git ls-remote output format: "<sha> \t refs/tags/<tag>"
    // we want the first word.
    let sha = stdout
        .split_whitespace()
        .next()
        .ok_or_else(|| anyhow::anyhow!("No sha found for tag {} at {}", tag, url))?;

    Ok(sha.to_string())
}

/// Check whether `lockfile` is consistent with `manifest`:
/// - Every direct dependency in `manifest` exists in `lockfile`.
/// - Its locked `source` matches the manifest's source declaration.
/// - If the manifest specifies a version constraint, the locked version satisfies it.
/// - Every package in `lockfile` is reachable from `manifest.dependencies` (no stale removed deps).
pub fn is_lockfile_consistent(manifest: &BeruManifest, lockfile: &BeruLock) -> bool {
    use std::collections::{HashMap, HashSet, VecDeque};

    let pkg_map: HashMap<&str, &LockedPackage> = lockfile
        .packages
        .iter()
        .map(|p| (p.name.as_str(), p))
        .collect();

    // Reject duplicate package entries in Beru.lock.
    if pkg_map.len() != lockfile.packages.len() {
        return false;
    }

    for (name, dep) in &manifest.dependencies {
        let Some(locked) = pkg_map.get(name.as_str()) else {
            return false;
        };
        if locked.source != dep.source_display() {
            return false;
        }
        if let beru_manifest::Dependency::Git(g) = dep
            && let Some(ref rev) = g.rev
            && beru_recipe::is_git_commit_sha(rev)
            && locked.checksum.as_deref() != Some(rev.as_str())
        {
            return false;
        }
        if let Some(vs) = dep.version_string() {
            let Ok(range) = crate::try_version_req_to_range(vs) else {
                return false;
            };
            let Ok(locked_ver) = crate::parse_version(&locked.version) else {
                return false;
            };
            if !range.contains(&locked_ver) {
                return false;
            }
        }
    }

    // Verify all locked packages are still reachable from the manifest's direct dependencies.
    let mut reachable = HashSet::new();
    let mut queue: VecDeque<&str> = manifest.dependencies.keys().map(|s| s.as_str()).collect();
    while let Some(name) = queue.pop_front() {
        if !reachable.insert(name) {
            continue;
        }
        if let Some(pkg) = pkg_map.get(name) {
            for child in &pkg.dependencies {
                if !reachable.contains(child.as_str()) {
                    queue.push_back(child.as_str());
                }
            }
        }
    }

    lockfile
        .packages
        .iter()
        .all(|p| reachable.contains(p.name.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_lockfile_consistent_detects_manifest_drift() {
        let manifest = BeruManifest::parse_toml(
            r#"
            [package]
            name = "app"
            version = "0.1.0"

            [dependencies]
            fmt = "11.0.2"
            "#,
        )
        .unwrap();

        let valid_lock = BeruLock {
            version: 1,
            packages: vec![LockedPackage {
                name: "fmt".to_string(),
                version: "11.0.2".to_string(),
                source: "registry @ 11.0.2".to_string(),
                checksum: None,
                dependencies: vec![],
            }],
        };
        assert!(is_lockfile_consistent(&manifest, &valid_lock));

        // Wrong locked version
        let wrong_ver = BeruLock {
            version: 1,
            packages: vec![LockedPackage {
                name: "fmt".to_string(),
                version: "10.2.1".to_string(),
                source: "registry @ 11.0.2".to_string(),
                checksum: None,
                dependencies: vec![],
            }],
        };
        assert!(!is_lockfile_consistent(&manifest, &wrong_ver));

        // Stale extra package left behind after removal
        let extra_pkg = BeruLock {
            version: 1,
            packages: vec![
                LockedPackage {
                    name: "fmt".to_string(),
                    version: "11.0.2".to_string(),
                    source: "registry @ 11.0.2".to_string(),
                    checksum: None,
                    dependencies: vec![],
                },
                LockedPackage {
                    name: "spdlog".to_string(),
                    version: "1.14.1".to_string(),
                    source: "registry @ 1.14.1".to_string(),
                    checksum: None,
                    dependencies: vec![],
                },
            ],
        };
        assert!(!is_lockfile_consistent(&manifest, &extra_pkg));

        // Changed source (path instead of registry)
        let wrong_source = BeruLock {
            version: 1,
            packages: vec![LockedPackage {
                name: "fmt".to_string(),
                version: "11.0.2".to_string(),
                source: "path: ../fmt".to_string(),
                checksum: None,
                dependencies: vec![],
            }],
        };
        assert!(!is_lockfile_consistent(&manifest, &wrong_source));
    }
}
