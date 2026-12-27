use anyhow::{Context, Result};
use clap::Args;
use serde::Serialize;
use std::path::PathBuf;

/// Arguments for `beru metadata`.
#[derive(Debug, Args)]
pub struct MetadataArgs {
    /// Metadata schema version (currently only `1` is supported)
    #[arg(long = "format-version", default_value_t = 1)]
    pub format_version: u32,
}

#[derive(Debug, Serialize)]
struct MetadataOutput {
    format_version: u32,
    workspace_root: String,
    workspace_members: Vec<String>,
    packages: Vec<MetadataPackage>,
    locked_packages: Vec<MetadataLockedPackage>,
}

#[derive(Debug, Serialize)]
struct MetadataPackage {
    name: String,
    version: String,
    package_type: String,
    cxx_std: String,
    manifest_path: String,
    dependencies: Vec<String>,
    safety_strict: bool,
    safety_enabled: bool,
}

#[derive(Debug, Serialize)]
struct MetadataLockedPackage {
    name: String,
    version: String,
    source: String,
    checksum: Option<String>,
    dependencies: Vec<String>,
}

/// Execute the `beru metadata` command (inspired by `cargo metadata`).
pub fn exec(args: MetadataArgs) -> Result<()> {
    if args.format_version != 1 {
        anyhow::bail!(
            "unsupported --format-version {}; only format version 1 is supported",
            args.format_version
        );
    }

    let project_dir = std::env::current_dir().context("failed to get current directory")?;
    let manifest = beru_manifest::BeruManifest::from_dir(&project_dir)
        .context("failed to parse Beru.toml (are you in a Beru project directory?)")?;

    let mut member_dirs: Vec<PathBuf> = Vec::new();
    let mut workspace_members = Vec::new();
    if let Some(ref ws) = manifest.workspace
        && !ws.members.is_empty()
    {
        for member in &ws.members {
            let member_dir = project_dir.join(member);
            if member_dir.join("Beru.toml").exists() {
                workspace_members.push(member.clone());
                member_dirs.push(member_dir);
            }
        }
    } else {
        workspace_members.push(manifest.package.name.clone());
        member_dirs.push(project_dir.clone());
    }

    let mut packages = Vec::with_capacity(member_dirs.len());
    for dir in member_dirs {
        let m = beru_manifest::BeruManifest::from_dir(&dir)?;
        let manifest_path = dir.join("Beru.toml").to_string_lossy().replace('\\', "/");
        let deps: Vec<String> = m.dependencies.keys().cloned().collect();
        packages.push(MetadataPackage {
            name: m.package.name,
            version: m.package.version,
            package_type: m.package.package_type.to_string(),
            cxx_std: m.package.cxx_std,
            manifest_path,
            dependencies: deps,
            safety_strict: m.safety.strict,
            safety_enabled: m.safety.enabled,
        });
    }

    let locked_packages = beru_manifest::BeruLock::from_dir(&project_dir)
        .map(|lock| {
            lock.packages
                .into_iter()
                .map(|p| MetadataLockedPackage {
                    name: p.name,
                    version: p.version,
                    source: p.source,
                    checksum: p.checksum,
                    dependencies: p.dependencies,
                })
                .collect()
        })
        .unwrap_or_default();

    let output = MetadataOutput {
        format_version: args.format_version,
        workspace_root: project_dir.to_string_lossy().replace('\\', "/"),
        workspace_members,
        packages,
        locked_packages,
    };

    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}
