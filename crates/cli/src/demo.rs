//! `sai demo`: a 30-second proof of value on a throwaway database. Nothing
//! here touches the real `saispace.db`, the working directory or the network.

use crate::{CliError, CliResult};
use clap::Args;
use saispace_core::recall::normalize_text;
use saispace_core::{CreateProjectInput, Db, MemoryKind, MemoryScope, SaveMemoryInput};
use saispace_rules::{Engine, load_rules};
use serde::Serialize;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

const PROJECT: &str = "demo-app";
const SEARCH_QUERY: &str = "which package manager does this repo use";
const ERROR_OUTPUT: &str = "Error: listen EADDRINUSE: address already in use :::3000";
const ERROR_TRIGGER: &str = "address already in use";
const SEARCH_RUNS: usize = 21;

const RULE: &str = r#"id = "no-console-log"
description = "No console.log in application code: use the logger"
severity = "error"
files = ["src/**/*.ts"]
fix = "Replace console.log with logger.info"

[check]
kind = "forbid"
pattern = 'console\.log\('
"#;

const SAMPLE_SOURCE: &str = "export function start() {\n  console.log(\"server started\");\n}\n";

#[derive(Args)]
pub struct DemoArgs {
    #[arg(help = "JSON output", long)]
    json: bool,
}

#[derive(Serialize)]
struct Step {
    name: &'static str,
    input: String,
    results: Vec<String>,
    ms: f64,
}

#[derive(Serialize)]
struct DemoReport {
    isolated_database: bool,
    memories_seeded: usize,
    triggers_seeded: usize,
    rules_seeded: usize,
    steps: Vec<Step>,
}

fn ms(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 10_000.0).round() / 10.0
}

fn median(mut runs: Vec<Duration>) -> Duration {
    runs.sort_unstable();
    runs[runs.len() / 2]
}

fn memory_inputs(project_id: uuid::Uuid) -> Vec<SaveMemoryInput> {
    let input = |kind, title: &str, content: &str, topic: &str| SaveMemoryInput {
        project_id: Some(project_id),
        project_name: None,
        kind,
        title: title.to_string(),
        content: content.to_string(),
        topic_key: Some(topic.to_string()),
    };
    vec![
        input(
            MemoryKind::Decision,
            "Use bun, never npm, in this repo",
            "What: package manager is bun.\nWhy: bun.lock is committed and npm creates a \
             package-lock.json that breaks the CI cache.\nWhere: every install and script.",
            "package-manager",
        ),
        input(
            MemoryKind::Bugfix,
            "Dev server fails with EADDRINUSE on port 3000",
            "What: a stale dev server keeps port 3000.\nFix: stop it with `bun run dev:stop`, \
             then start again. Do not change the port.",
            "dev-server-port",
        ),
        input(
            MemoryKind::Preference,
            "Commit messages in English, Conventional Commits",
            "Why: the changelog is generated from them.\nHow: `feat(scope): summary`.",
            "commit-style",
        ),
    ]
}

async fn seed(db: &Db, dir: &Path) -> CliResult<uuid::Uuid> {
    let repo = dir.join(PROJECT);
    let checks = repo.join(".agents/checks");
    fs::create_dir_all(&checks)?;
    fs::create_dir_all(repo.join("src"))?;
    fs::write(checks.join("no-console-log.toml"), RULE)?;
    fs::write(repo.join("src/app.ts"), SAMPLE_SOURCE)?;
    let project = db
        .create_project(CreateProjectInput {
            name: PROJECT.to_string(),
            path: repo.display().to_string(),
        })
        .await?;
    for input in memory_inputs(project.id) {
        let saved = db.save_memory(input).await?;
        if saved.kind == MemoryKind::Bugfix {
            db.set_memory_triggers(saved.id, &[ERROR_TRIGGER]).await?;
        }
    }
    Ok(project.id)
}

async fn run_search(db: &Db, project_id: uuid::Uuid) -> CliResult<Step> {
    let mut runs = Vec::with_capacity(SEARCH_RUNS);
    let mut titles = Vec::new();
    for _ in 0..SEARCH_RUNS {
        let started = Instant::now();
        let hits = db.search(SEARCH_QUERY, Some(project_id), Some(3)).await?;
        runs.push(started.elapsed());
        titles = hits.into_iter().map(|h| h.title).collect();
    }
    Ok(Step {
        name: "search",
        input: SEARCH_QUERY.to_string(),
        results: titles,
        ms: ms(median(runs)),
    })
}

async fn run_recall(db: &Db, project_id: uuid::Uuid) -> CliResult<Step> {
    let haystack = normalize_text(ERROR_OUTPUT);
    let started = Instant::now();
    let found = db
        .triggered_memories(MemoryScope::Project(project_id), &haystack, &[], false)
        .await?;
    let elapsed = started.elapsed();
    Ok(Step {
        name: "trigger recall",
        input: ERROR_OUTPUT.to_string(),
        results: found.into_iter().map(|m| m.title).collect(),
        ms: ms(elapsed),
    })
}

fn run_check(dir: &Path) -> CliResult<Step> {
    let repo = dir.join(PROJECT);
    let engine = Engine::new(&load_rules(&repo)?)?;
    let started = Instant::now();
    let report = engine.check_tree(&repo, &[]);
    let elapsed = started.elapsed();
    Ok(Step {
        name: "check",
        input: "src/app.ts".to_string(),
        results: report
            .findings
            .iter()
            .map(|f| format!("{}:{} {}: {}", f.path, f.line, f.rule, f.message))
            .collect(),
        ms: ms(elapsed),
    })
}

async fn demo(args: &DemoArgs) -> CliResult<()> {
    let dir = tempfile::tempdir()?;
    let db = Db::open(&dir.path().join("saispace.db")).await?;
    let project_id = seed(&db, dir.path()).await?;
    let steps = vec![
        run_search(&db, project_id).await?,
        run_recall(&db, project_id).await?,
        run_check(dir.path())?,
    ];
    let report = DemoReport {
        isolated_database: true,
        memories_seeded: 3,
        triggers_seeded: 1,
        rules_seeded: 1,
        steps,
    };
    if args.json {
        crate::out!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    crate::out!(
        "{}",
        crate::style::heading("sai demo: temporary database, your saispace.db is not touched")
    );
    crate::out!(
        "seeded: {} memories, {} error trigger, {} check rule\n",
        report.memories_seeded,
        report.triggers_seeded,
        report.rules_seeded
    );
    for step in &report.steps {
        crate::out!(
            "{} {}: {}  ({:.1} ms)",
            crate::style::dim("$"),
            crate::style::bold(step.name),
            step.input,
            step.ms
        );
        if step.results.is_empty() {
            crate::out!("  no result");
        }
        for line in &step.results {
            crate::out!("  - {line}");
        }
    }
    crate::out!(
        "\nNext: {} connects saispace to your coding agent.",
        crate::style::command("sai setup <agent>")
    );
    Ok(())
}

pub fn run(args: &DemoArgs) -> CliResult<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(CliError::Io)?
        .block_on(demo(args))
}
