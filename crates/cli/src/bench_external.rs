//! Opt-in retrieval benchmarks on local datasets.
//!
//! `sai bench --dataset longmemeval-s|longmemeval-m --input <json>` reuses the
//! bench database setup, search and latency helpers, and runs in isolated
//! databases: it never touches the real `saispace.db`, the fixtures or
//! `bench/history.jsonl`. `locomo` lives next door in `bench_locomo`.

use crate::{CliError, CliResult};
use saispace_core::models::{MemoryKind, SaveMemoryInput, SearchKind};
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use super::bench_dataset::{
    LongMemEvalItem, SEARCH_LIMIT, chunks, count_to_f64, median_ms, percentile_ms, score_top,
    unique_top,
};
use super::setup_bench_db;

const TOP_K: usize = 5;
const PROJECT_NAME: &str = "longmemeval";
const PROJECT_PATH: &str = "/bench/longmemeval";
/// The datasets `--dataset` accepts.
pub const DATASET_NAMES: &str = "longmemeval-s, longmemeval-m, locomo";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dataset {
    LongMemEvalS,
    LongMemEvalM,
    Locomo,
}

impl Dataset {
    /// Parses the `--dataset` value, accepting underscores and the bare
    /// `longmemeval` alias for the small set.
    ///
    /// # Errors
    ///
    /// Returns the list of valid names when the value is unknown.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "longmemeval" | "longmemeval-s" => Ok(Self::LongMemEvalS),
            "longmemeval-m" => Ok(Self::LongMemEvalM),
            "locomo" => Ok(Self::Locomo),
            other => Err(format!(
                "unknown dataset '{other}': expected one of {DATASET_NAMES}"
            )),
        }
    }

    /// Human-readable name for the table header.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::LongMemEvalS => "LongMemEval-S",
            Self::LongMemEvalM => "LongMemEval-M",
            Self::Locomo => "LoCoMo",
        }
    }

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::LongMemEvalS => "longmemeval-s",
            Self::LongMemEvalM => "longmemeval-m",
            Self::Locomo => "locomo",
        }
    }
}

/// Dispatches an external dataset run: no recording, no comparison.
pub fn run(dataset: Dataset, path: &Path, json: bool, limit: Option<usize>) -> CliResult<ExitCode> {
    match dataset {
        Dataset::LongMemEvalS => run_longmemeval(Dataset::LongMemEvalS, path, json, limit),
        Dataset::LongMemEvalM => run_longmemeval(Dataset::LongMemEvalM, path, json, limit),
        Dataset::Locomo => super::bench_locomo::run(path, json, limit),
    }
}

#[derive(Debug, Serialize)]
pub struct LongMemEvalReport {
    pub dataset: &'static str,
    /// File name only, never the full path.
    pub file: String,
    pub questions: usize,
    pub skipped: usize,
    pub top_k: usize,
    pub any_hit_at_5: f64,
    pub recall_all_at_5: f64,
    pub latency_ms_p50: f64,
    pub latency_ms_p95: f64,
    /// LongMemEval-M only: indexing time per question, and the file size a
    /// ~500-session haystack leaves behind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms_mean: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ingest_ms_p50: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database_bytes: Option<u64>,
}

#[derive(Default)]
struct Totals {
    evaluated: usize,
    skipped: usize,
    any_hit: usize,
    recall_all: usize,
    latencies: Vec<f64>,
    ingest: Vec<f64>,
    database_bytes: Option<u64>,
}

/// Seeds a repository for one question with one batched transaction and maps
/// every stored memory back to the session it came from.
async fn ingest(
    db: &saispace_core::Db,
    item: &LongMemEvalItem,
    project_id: uuid::Uuid,
) -> CliResult<HashMap<uuid::Uuid, String>> {
    let mut inputs = Vec::new();
    let mut sessions = Vec::new();
    for (session_id, text) in item.haystack() {
        for content in chunks(&text) {
            inputs.push(SaveMemoryInput {
                project_id: Some(project_id),
                project_name: None,
                kind: MemoryKind::Note,
                title: session_id.clone(),
                content,
                topic_key: None,
            });
            sessions.push(session_id.clone());
        }
    }
    let saved = db.save_memories_batch(inputs).await?;
    Ok(saved.into_iter().map(|m| m.id).zip(sessions).collect())
}

async fn score_question(
    db: &saispace_core::Db,
    item: &LongMemEvalItem,
    project_id: uuid::Uuid,
    id_to_session: &HashMap<uuid::Uuid, String>,
) -> CliResult<(bool, bool, f64)> {
    let start = Instant::now();
    let hits = match db
        .search(&item.question, Some(project_id), Some(SEARCH_LIMIT))
        .await
    {
        Ok(hits) => hits,
        Err(saispace_core::CoreError::Validation(_)) => Vec::new(),
        Err(err) => return Err(err.into()),
    };
    let latency_ms = start.elapsed().as_secs_f64() * 1000.0;

    let found = hits
        .into_iter()
        .filter(|hit| hit.kind == SearchKind::Memory)
        .filter_map(|hit| id_to_session.get(&hit.id).cloned());
    let top = unique_top(found, TOP_K);

    let (any_hit, recall_all) = score_top(&item.answers(), &top, TOP_K);
    Ok((any_hit, recall_all, latency_ms))
}

/// Empties the haystack of the previous question, keeping the project and the
/// schema: deleting a memory drops its search row through the trigger.
async fn clear_haystack(db: &saispace_core::Db) -> CliResult<()> {
    sqlx::query("DELETE FROM memories")
        .execute(db.pool())
        .await
        .map_err(saispace_core::CoreError::from)?;
    Ok(())
}

fn mean_ms(samples: &[f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.iter().sum::<f64>() / count_to_f64(samples.len())
}

fn build_report(
    dataset: Dataset,
    file: String,
    totals: &mut Totals,
    large: bool,
) -> LongMemEvalReport {
    let questions = totals.evaluated;
    let ratio = |hits: usize| {
        if questions == 0 {
            0.0
        } else {
            count_to_f64(hits) / count_to_f64(questions)
        }
    };
    totals.latencies.sort_by(f64::total_cmp);
    let latency_ms_p50 = median_ms(&mut totals.latencies);
    let latency_ms_p95 = percentile_ms(&totals.latencies, 0.95);
    let mut ingest = std::mem::take(&mut totals.ingest);
    ingest.sort_by(f64::total_cmp);
    LongMemEvalReport {
        dataset: dataset.name(),
        file,
        questions,
        skipped: totals.skipped,
        top_k: TOP_K,
        any_hit_at_5: ratio(totals.any_hit),
        recall_all_at_5: ratio(totals.recall_all),
        latency_ms_p50,
        latency_ms_p95,
        latency_ms_mean: large.then(|| mean_ms(&totals.latencies)),
        ingest_ms_p50: large.then(|| median_ms(&mut ingest)),
        database_bytes: totals.database_bytes,
    }
}

fn print_table(report: &LongMemEvalReport, label: &str) {
    crate::out!("{} retrieval · {}", label, report.file);
    crate::out!("");
    crate::out!("{:<20} {:>14}", "Metric", "Value");
    crate::out!("{}", "─".repeat(36));
    let row = |label: &str, value: String| {
        crate::out!("{:<20} {:>14}", label, value);
    };
    row(
        &format!("any-hit@{}", report.top_k),
        format!("{:.3}", report.any_hit_at_5),
    );
    row(
        &format!("recall-all@{}", report.top_k),
        format!("{:.3}", report.recall_all_at_5),
    );
    row("latency p50", format!("{:.2} ms", report.latency_ms_p50));
    row("latency p95", format!("{:.2} ms", report.latency_ms_p95));
    if let Some(mean) = report.latency_ms_mean {
        row("latency mean", format!("{mean:.2} ms"));
    }
    if let Some(ingest) = report.ingest_ms_p50 {
        row("ingest p50", format!("{ingest:.2} ms"));
    }
    if let Some(bytes) = report.database_bytes {
        #[allow(clippy::cast_precision_loss)]
        row("database", format!("{:.1} MB", bytes as f64 / 1_048_576.0));
    }
    crate::out!("");
    crate::out!(
        "{} questions evaluated, {} skipped",
        report.questions,
        report.skipped
    );
}

/// Runs the `LongMemEval` evaluation: no recording, no comparison.
///
/// `longmemeval-s` keeps one in-memory database per question. `longmemeval-m`
/// (hundreds of sessions, ~1.5M tokens per haystack) indexes into one file
/// database reused across questions, so the run reports the size a haystack
/// leaves on disk.
fn run_longmemeval(
    dataset: Dataset,
    path: &Path,
    json: bool,
    limit: Option<usize>,
) -> CliResult<ExitCode> {
    let content = fs::read_to_string(path).map_err(|err| {
        CliError::Usage(format!(
            "cannot read {} file {}: {err}",
            dataset.name(),
            path.display()
        ))
    })?;
    let mut items: Vec<LongMemEvalItem> = serde_json::from_str(&content).map_err(|err| {
        CliError::Usage(format!(
            "invalid {} JSON in {}: {err}",
            dataset.name(),
            path.display()
        ))
    })?;
    if items.is_empty() {
        return Err(CliError::Usage(format!(
            "the {} file {} has no questions",
            dataset.name(),
            path.display()
        )));
    }
    if let Some(limit) = limit {
        items.truncate(limit.max(1));
    }

    let large = dataset == Dataset::LongMemEvalM;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut totals = runtime.block_on(evaluate_all(&items, large))?;
    let file = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("longmemeval.json")
        .to_string();
    let report = build_report(dataset, file, &mut totals, large);

    if json {
        crate::out!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_table(&report, dataset.label());
    }
    Ok(ExitCode::SUCCESS)
}

async fn evaluate_all(items: &[LongMemEvalItem], large: bool) -> CliResult<Totals> {
    let mut totals = Totals::default();
    if large {
        let temp = tempfile::tempdir()?;
        let path: PathBuf = temp.path().join("longmemeval-m.db");
        let db = saispace_core::Db::open(&path).await?;
        let project = db
            .create_project(saispace_core::models::CreateProjectInput {
                name: PROJECT_NAME.to_string(),
                path: PROJECT_PATH.to_string(),
            })
            .await?;
        for item in items {
            if item.answers().is_empty() {
                totals.skipped += 1;
                continue;
            }
            clear_haystack(&db).await?;
            let start = Instant::now();
            let map = ingest(&db, item, project.id).await?;
            totals.ingest.push(start.elapsed().as_secs_f64() * 1000.0);
            let (any_hit, recall_all, latency_ms) =
                score_question(&db, item, project.id, &map).await?;
            totals.evaluated += 1;
            totals.any_hit += usize::from(any_hit);
            totals.recall_all += usize::from(recall_all);
            totals.latencies.push(latency_ms);
        }
        totals.database_bytes = Some(database_bytes(&db, &path).await);
        return Ok(totals);
    }

    for item in items {
        if item.answers().is_empty() {
            totals.skipped += 1;
            continue;
        }
        let (db, project_id) = setup_bench_db(PROJECT_NAME, PROJECT_PATH).await?;
        let map = ingest(&db, item, project_id).await?;
        let (any_hit, recall_all, latency_ms) = score_question(&db, item, project_id, &map).await?;
        totals.evaluated += 1;
        totals.any_hit += usize::from(any_hit);
        totals.recall_all += usize::from(recall_all);
        totals.latencies.push(latency_ms);
    }
    Ok(totals)
}

/// Size of the database file plus its write-ahead log after a checkpoint, so
/// the number is the haystack's, not a pending transaction's.
async fn database_bytes(db: &saispace_core::Db, path: &Path) -> u64 {
    let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(db.pool())
        .await;
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let wal_bytes = std::fs::metadata(wal).map_or(0, |meta| meta.len());
    std::fs::metadata(path).map_or(0, |meta| meta.len()) + wal_bytes
}

#[cfg(test)]
mod tests {
    use super::Dataset;

    #[test]
    fn datasets_parse_their_names_and_reject_others() {
        assert_eq!(Dataset::parse("longmemeval-s"), Ok(Dataset::LongMemEvalS));
        assert_eq!(Dataset::parse("LongMemEval_M"), Ok(Dataset::LongMemEvalM));
        assert_eq!(Dataset::parse("locomo"), Ok(Dataset::Locomo));
        assert_eq!(Dataset::parse(" longmemeval "), Ok(Dataset::LongMemEvalS));
        let err = Dataset::parse("squad").expect_err("unknown");
        assert!(err.contains("longmemeval-m"), "{err}");
    }
}
