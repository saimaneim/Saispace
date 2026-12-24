//! `sai drift`: the coherence review queue behind `.agents/links` drift links.

use crate::{CliError, CliResult};
use clap::{Args, Subcommand};
use saispace_core::{Db, default_db_path};
use saispace_rules::{drift_inputs, find_root, load_links};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use std::process::ExitCode;

#[derive(Args)]
pub struct DriftArgs {
    #[command(subcommand)]
    pub command: Option<DriftCommand>,
    #[arg(long, global = true, help = "JSON output for agents")]
    pub json: bool,
}

#[derive(Subcommand)]
pub enum DriftCommand {
    #[command(about = "List the reviews opened for this project")]
    List {
        #[arg(long, help = "Include acknowledged and updated ones")]
        all: bool,
    },
    #[command(about = "Compare watched inputs with the last verified state")]
    Check {
        #[arg(
            long,
            help = "Only files changed in the working tree (still counts target updates)"
        )]
        changed: bool,
        #[arg(long, help = "Fail while an unacknowledged review is open")]
        strict: bool,
        #[arg(long, help = "Print nothing when there is nothing to review")]
        quiet: bool,
    },
    #[command(about = "Close a review whose target is still accurate")]
    Ack {
        link_id: String,
        #[arg(long, help = "Why the target is still accurate")]
        reason: String,
    },
}

pub fn run(args: &DriftArgs) -> CliResult<ExitCode> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run_async(args))
}

#[allow(clippy::too_many_lines)]
async fn run_async(args: &DriftArgs) -> CliResult<ExitCode> {
    let db = Db::open(&default_db_path()?).await?;
    let Some(project) = crate::memory::current_project(&db, true).await? else {
        return Err(CliError::Usage(
            "this directory is not a project: cd into the project folder".to_string(),
        ));
    };
    let root = find_root(&std::env::current_dir()?);
    let json = args.json;
    match args
        .command
        .as_ref()
        .unwrap_or(&DriftCommand::List { all: false })
    {
        DriftCommand::List { all } => {
            let status = if *all { None } else { Some("open") };
            let mut drifts = db.list_drifts(project.id, status).await?;
            if !*all {
                // A review whose link was deleted can no longer be answered.
                let links = load_links(&root)?;
                drifts.retain(|drift| links.iter().any(|link| link.id == drift.link_id));
            }
            if json {
                crate::out!("{}", serde_json::to_string_pretty(&drifts)?);
            } else if drifts.is_empty() {
                crate::out!("{}: no open reviews", crate::style::green("ok"));
            } else {
                for drift in drifts {
                    let reason = drift.ack_reason.map_or_else(String::new, |reason| {
                        format!(" · {}", crate::style::dim(reason))
                    });
                    crate::out!(
                        "{}  {:<24} {:<8} {}{reason}",
                        crate::style::bold(drift.link_id),
                        drift.target_ref,
                        drift.status,
                        drift
                            .updated_at
                            .with_timezone(&chrono::Local)
                            .format("%Y-%m-%d")
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        DriftCommand::Check {
            changed,
            strict,
            quiet,
        } => {
            let links = load_links(&root)?;
            let inputs = drift_inputs(&root, &links);
            if inputs.is_empty() {
                if json {
                    crate::out!("[]");
                } else if !quiet {
                    crate::out!(
                        "no drift links in {}",
                        saispace_rules::links_dir(&root).display()
                    );
                }
                return Ok(ExitCode::SUCCESS);
            }
            let watched = inputs.len();
            // Without `--changed` everything `cargo fmt` touched would count as
            // a target update.
            let touched: HashSet<String> = if *changed {
                crate::git::changed_files(&root)?
                    .unwrap_or_default()
                    .into_iter()
                    .collect()
            } else {
                HashSet::new()
            };
            // The committed state is the shared truth for a hash: it can close
            // an `open` row left on another machine. A fresh database takes it
            // even when the hash moved, or the change would become the baseline.
            let states = import_state(&root);
            for input in &inputs {
                let known = db.drift_for(project.id, &input.link_id).await?.is_some();
                if let Some(state) = states.iter().find(|state| {
                    state.link_id == input.link_id && (state.source_hash == input.hash || !known)
                }) {
                    db.save_drift(
                        project.id,
                        &state.link_id,
                        &state.source_hash,
                        &state.target_ref,
                        &state.status,
                        state.ack_reason.as_deref(),
                    )
                    .await?;
                }
            }
            for input in inputs {
                let stored = db.drift_for(project.id, &input.link_id).await?;
                let target = input
                    .target
                    .split("##")
                    .next()
                    .unwrap_or(&input.target)
                    .to_string();
                match stored {
                    Some(drift) if drift.source_hash == input.hash && drift.status != "open" => {}
                    None => {
                        db.save_drift(
                            project.id,
                            &input.link_id,
                            &input.hash,
                            &input.target,
                            "acked",
                            Some("baseline"),
                        )
                        .await?;
                    }
                    Some(_) if touched.contains(&target) => {
                        db.save_drift(
                            project.id,
                            &input.link_id,
                            &input.hash,
                            &input.target,
                            "updated",
                            None,
                        )
                        .await?;
                    }
                    Some(drift) if drift.source_hash == input.hash => {}
                    Some(_) => {
                        db.save_drift(
                            project.id,
                            &input.link_id,
                            &input.hash,
                            &input.target,
                            "open",
                            None,
                        )
                        .await?;
                    }
                }
            }
            let active: HashSet<String> = links.iter().map(|link| link.id.clone()).collect();
            export_state(&root, &db, project.id, &active).await?;
            let open: Vec<_> = db
                .list_drifts(project.id, Some("open"))
                .await?
                .into_iter()
                .filter(|drift| active.contains(&drift.link_id))
                .collect();
            if json {
                crate::out!("{}", serde_json::to_string_pretty(&open)?);
            } else if !open.is_empty() {
                for drift in &open {
                    let link = links.iter().find(|link| link.id == drift.link_id);
                    let prompt = link.map_or("Review the target.", |link| link.prompt.as_str());
                    crate::out!(
                        "{}  [{}] {}  {}",
                        crate::style::yellow("drift"),
                        drift.link_id,
                        drift.target_ref,
                        prompt
                    );
                }
                crate::out!(
                    "{} unacknowledged review(s): update the target or `sai drift ack <link> --reason \"...\"`",
                    open.len()
                );
            } else if !quiet {
                crate::out!(
                    "{}: {watched} drift link(s) in step",
                    crate::style::green("ok")
                );
            }
            Ok(if *strict && !open.is_empty() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            })
        }
        DriftCommand::Ack { link_id, reason } => {
            let links = load_links(&root)?;
            let Some(input) = drift_inputs(&root, &links)
                .into_iter()
                .find(|input| &input.link_id == link_id)
            else {
                return Err(CliError::Usage(format!("link {link_id} not found")));
            };
            db.save_drift(
                project.id,
                link_id,
                &input.hash,
                &input.target,
                "acked",
                Some(reason),
            )
            .await?;
            let active: HashSet<String> = links.iter().map(|link| link.id.clone()).collect();
            export_state(&root, &db, project.id, &active).await?;
            crate::out!("acknowledged {link_id}");
            Ok(ExitCode::SUCCESS)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DriftState {
    link_id: String,
    source_hash: String,
    target_ref: String,
    status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ack_reason: Option<String>,
}

fn state_path(root: &Path) -> std::path::PathBuf {
    root.join(".agents/drift-state.json")
}

/// Seeds the local database from the committed state, so CI and a fresh clone
/// start from the last verified hashes instead of adopting everything.
fn import_state(root: &Path) -> Vec<DriftState> {
    let path = state_path(root);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<DriftState>>(&text) {
        Ok(states) => states,
        Err(err) => {
            // A partial write or a hand edit must not brick every drift
            // command: warn and fall back to the local database.
            eprintln!("warning: ignoring {}: {err}", path.display());
            Vec::new()
        }
    }
}

/// Writes the queue back in a deterministic order, so a change is reviewable
/// in the diff. Entries this database has never seen are kept as committed and
/// links that no longer exist are dropped.
async fn export_state(
    root: &Path,
    db: &Db,
    project_id: uuid::Uuid,
    active: &HashSet<String>,
) -> CliResult<()> {
    let drifts = db.list_drifts(project_id, None).await?;
    let stored: HashSet<String> = drifts.iter().map(|drift| drift.link_id.clone()).collect();
    let mut states: Vec<DriftState> = drifts
        .into_iter()
        .map(|drift| DriftState {
            link_id: drift.link_id,
            source_hash: drift.source_hash,
            target_ref: drift.target_ref,
            status: drift.status,
            ack_reason: drift.ack_reason,
        })
        .chain(
            import_state(root)
                .into_iter()
                .filter(|state| !stored.contains(&state.link_id)),
        )
        .filter(|state| active.contains(&state.link_id))
        .collect();
    states.sort_by(|a, b| a.link_id.cmp(&b.link_id));
    let text = serde_json::to_string_pretty(&states)? + "\n";
    let path = state_path(root);
    if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
        // Write-then-rename: a Stop hook and an editor can race here.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(())
}
