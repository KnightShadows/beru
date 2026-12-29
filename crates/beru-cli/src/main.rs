#![warn(missing_docs)]
//! Beru CLI — The command line interface for the Beru package manager.

use anyhow::Result;
use clap::Parser;
use tracing_subscriber::EnvFilter;

mod commands;

/// Beru — A modern C++ package manager
#[derive(Debug, Parser)]
#[command(name = "beru", version, about = "A modern C++ package manager")]
struct Cli {
    #[command(subcommand)]
    command: commands::Command,

    /// Number of parallel jobs to use for building
    #[arg(short = 'j', long, global = true)]
    jobs: Option<usize>,

    /// Run in offline mode without network access
    #[arg(long, global = true)]
    offline: bool,
}

fn main() -> Result<()> {
    let is_mcp = std::env::args().nth(1).as_deref() == Some("mcp");
    if is_mcp {
        tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_env_filter(
                EnvFilter::try_from_env("BERU_LOG").unwrap_or_else(|_| EnvFilter::new("error")),
            )
            .with_target(false)
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(
                EnvFilter::try_from_env("BERU_LOG")
                    .unwrap_or_else(|_| EnvFilter::new("info,pubgrub=warn")),
            )
            .with_target(false)
            .init();
    }

    let cli = Cli::parse();

    if let Some(jobs) = cli.jobs {
        // SAFETY: This runs at the start of main before any threads are spawned.
        unsafe { std::env::set_var("BERU_JOBS", jobs.to_string()) };
    }

    if cli.offline {
        // SAFETY: This runs at the start of main before any threads are spawned.
        unsafe { std::env::set_var("BERU_OFFLINE", "1") };
    }

    commands::run(cli.command)
}
