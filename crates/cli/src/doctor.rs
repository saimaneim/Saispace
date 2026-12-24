//! `sai doctor`: read-only health report (database, index, agents).

use crate::CliResult;
use saispace_core::default_db_path;
use std::process::ExitCode;

#[derive(clap::Args)]
pub struct DoctorArgs {
    /// Full `integrity_check` instead of the quick one.
    #[arg(long)]
    deep: bool,
    /// JSON output.
    #[arg(long)]
    json: bool,
}

fn mib(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)] // display only
    let value = bytes as f64 / 1_048_576.0;
    format!("{value:.1} MiB")
}

/// # Errors
///
/// Returns an error if the database cannot be opened.
pub fn run(args: &DoctorArgs) -> CliResult<ExitCode> {
    let db_path = default_db_path()?;
    let cwd = std::env::current_dir()?;
    let home = saispace_core::home_dir();
    let mut report = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(saispace_core::doctor::run(
            &db_path,
            crate::VERSION,
            &cwd,
            home.as_deref(),
            args.deep,
        ))?;
    if let Some(home) = &home {
        report
            .checks
            .extend(crate::setup_agents::earlier_hooks(home));
    }
    if args.json {
        crate::out!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        crate::out!("{}", crate::style::bold(format!("sai {}", report.version)));
        crate::out!(
            "database: {} ({}, WAL {})",
            crate::style::dim(&report.db_path),
            mib(report.db_bytes),
            mib(report.wal_bytes)
        );
        crate::out!(
            "project: {}",
            report.project.as_deref().unwrap_or("none in this folder")
        );
        for c in &report.checks {
            crate::out!("{} {}: {}", crate::style::status(c.ok), c.name, c.detail);
        }
    }
    Ok(if report.healthy() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
