//! `LoCoMo` retrieval benchmark.
//!
//! `sai bench --dataset locomo --input locomo10.json` parses the multi-session
//! conversations, indexes every turn with its `dia_id` (e.g. `D1:3`) as the
//! memory title, and scores each question's `evidence` ids against the top 5
//! and top 10 results. Metrics are split by `LoCoMo` category, with the
//! adversarial questions (no evidence to retrieve) reported apart.
//!
//! The file has to be passed with `--input`: the dataset is not shipped.

use crate::{CliError, CliResult};
use saispace_core::models::{MemoryKind, SaveMemoryInput};
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use super::bench_dataset::{
    CATEGORY_ADVERSARIAL, Conversation, SEARCH_LIMIT, category_name, count_to_f64, median_ms,
    parse_file, percentile_ms, score_top, unique_top,
};
use super::setup_bench_db;

const TOP_KS: [usize; 2] = [5, 10];
const PROJECT_NAME: &str = "locomo";
const PROJECT_PATH: &str = "/bench/locomo";
#[derive(Debug, Serialize)]
pub struct BucketReport {
    pub category: &'static str,
    pub questions: usize,
    pub any_hit_at_5: f64,
    pub recall_all_at_5: f64,
    pub any_hit_at_10: f64,
    pub recall_all_at_10: f64,
}

#[derive(Debug, Serialize)]
pub struct LocomoReport {
    pub dataset: &'static str,
    /// File name only, never the full path.
    pub file: String,
    pub conversations: usize,
    pub questions: usize,
    pub skipped: usize,
    pub top_k: Vec<usize>,
    pub any_hit_at_5: f64,
    pub recall_all_at_5: f64,
    pub any_hit_at_10: f64,
    pub recall_all_at_10: f64,
    pub latency_ms_p50: f64,
    pub latency_ms_p95: f64,
    pub categories: Vec<BucketReport>,
    /// Category 5: no evidence to find, so it never joins the aggregate.
    pub adversarial: BucketReport,
}

/// One `(any-hit, recall-all)` pair per question, at 5 and at 10.
#[derive(Default, Clone)]
struct Bucket {
    at_5: Vec<(bool, bool)>,
    at_10: Vec<(bool, bool)>,
}

impl Bucket {
    fn add(&mut self, at_5: (bool, bool), at_10: (bool, bool)) {
        self.at_5.push(at_5);
        self.at_10.push(at_10);
    }

    fn ratio(hits: &[(bool, bool)], pick: fn(&(bool, bool)) -> bool) -> f64 {
        if hits.is_empty() {
            return 0.0;
        }
        count_to_f64(hits.iter().filter(|hit| pick(hit)).count()) / count_to_f64(hits.len())
    }

    fn report(&self, category: &'static str) -> BucketReport {
        BucketReport {
            category,
            questions: self.at_5.len(),
            any_hit_at_5: Self::ratio(&self.at_5, |hit| hit.0),
            recall_all_at_5: Self::ratio(&self.at_5, |hit| hit.1),
            any_hit_at_10: Self::ratio(&self.at_10, |hit| hit.0),
            recall_all_at_10: Self::ratio(&self.at_10, |hit| hit.1),
        }
    }
}

#[derive(Default)]
struct Totals {
    questions: usize,
    skipped: usize,
    latencies: Vec<f64>,
    overall: Bucket,
    buckets: HashMap<u8, Bucket>,
    adversarial: Bucket,
}

fn bucket_mut(buckets: &mut HashMap<u8, Bucket>, category: u8) -> &mut Bucket {
    buckets.entry(category).or_default()
}

fn build_report(file: String, conversations: usize, totals: &mut Totals) -> LocomoReport {
    let mut latencies = std::mem::take(&mut totals.latencies);
    latencies.sort_by(f64::total_cmp);
    let mut categories: Vec<BucketReport> = totals
        .buckets
        .iter()
        .filter(|(category, _)| **category != CATEGORY_ADVERSARIAL)
        .map(|(category, bucket)| bucket.report(category_name(*category)))
        .collect();
    categories.sort_by_key(|bucket| bucket.category);
    let overall = totals.overall.report("all");
    LocomoReport {
        dataset: "locomo",
        file,
        conversations,
        questions: totals.questions,
        skipped: totals.skipped,
        top_k: TOP_KS.to_vec(),
        any_hit_at_5: overall.any_hit_at_5,
        recall_all_at_5: overall.recall_all_at_5,
        any_hit_at_10: overall.any_hit_at_10,
        recall_all_at_10: overall.recall_all_at_10,
        latency_ms_p50: median_ms(&mut latencies),
        latency_ms_p95: percentile_ms(&latencies, 0.95),
        categories,
        adversarial: totals.adversarial.report("adversarial"),
    }
}

async fn score_conversation(conversation: &Conversation, totals: &mut Totals) -> CliResult<()> {
    let project_name = format!("{PROJECT_NAME}/{}", conversation.id);
    let (db, project_id) = setup_bench_db(&project_name, PROJECT_PATH).await?;
    let inputs: Vec<SaveMemoryInput> = conversation
        .turns
        .iter()
        .map(|turn| SaveMemoryInput {
            project_id: Some(project_id),
            project_name: None,
            kind: MemoryKind::Note,
            // The dia_id travels as the title, so a hit maps back to the
            // evidence ids without parsing the content.
            title: turn.dia_id.clone(),
            content: format!("{}: {}", turn.speaker, turn.text),
            topic_key: None,
        })
        .collect();
    let saved = db.save_memories_batch(inputs).await?;
    let mut id_to_dia: HashMap<uuid::Uuid, String> = HashMap::new();
    for (memory, turn) in saved.iter().zip(&conversation.turns) {
        id_to_dia.insert(memory.id, turn.dia_id.clone());
    }

    for question in &conversation.questions {
        if question.evidence.is_empty() {
            totals.skipped += 1;
            continue;
        }
        let start = Instant::now();
        let hits = match db
            .search(&question.text, Some(project_id), Some(SEARCH_LIMIT))
            .await
        {
            Ok(hits) => hits,
            Err(saispace_core::CoreError::Validation(_)) => Vec::new(),
            Err(err) => return Err(err.into()),
        };
        totals
            .latencies
            .push(start.elapsed().as_secs_f64() * 1000.0);

        let found = hits
            .into_iter()
            .filter(|hit| hit.kind == saispace_core::models::SearchKind::Memory)
            .filter_map(|hit| id_to_dia.get(&hit.id).cloned());
        let top = unique_top(found, TOP_KS[1]);
        let (any5, all5) = score_top(&question.evidence, &top, TOP_KS[0]);
        let (any10, all10) = score_top(&question.evidence, &top, TOP_KS[1]);
        let at_5 = (any5, all5);
        let at_10 = (any10, all10);
        if question.category == CATEGORY_ADVERSARIAL {
            totals.adversarial.add(at_5, at_10);
        } else {
            totals.questions += 1;
            totals.overall.add(at_5, at_10);
            bucket_mut(&mut totals.buckets, question.category).add(at_5, at_10);
        }
    }
    Ok(())
}

fn print_table(report: &LocomoReport) {
    crate::out!("LoCoMo retrieval · {}", report.file);
    crate::out!("");
    crate::out!(
        "{:<14} {:>6} {:>9} {:>11} {:>10} {:>12}",
        "Category",
        "N",
        "any-hit@5",
        "recall-all@5",
        "any-hit@10",
        "recall-all@10"
    );
    crate::out!("{}", "─".repeat(66));
    let row = |category: &str, questions: usize, any5: f64, all5: f64, any10: f64, all10: f64| {
        crate::out!(
            "{:<14} {:>6} {:>9} {:>11} {:>10} {:>12}",
            category,
            questions,
            format!("{any5:.3}"),
            format!("{all5:.3}"),
            format!("{any10:.3}"),
            format!("{all10:.3}")
        );
    };
    row(
        "all",
        report.questions,
        report.any_hit_at_5,
        report.recall_all_at_5,
        report.any_hit_at_10,
        report.recall_all_at_10,
    );
    for bucket in &report.categories {
        row(
            bucket.category,
            bucket.questions,
            bucket.any_hit_at_5,
            bucket.recall_all_at_5,
            bucket.any_hit_at_10,
            bucket.recall_all_at_10,
        );
    }
    crate::out!("");
    row(
        "adversarial",
        report.adversarial.questions,
        report.adversarial.any_hit_at_5,
        report.adversarial.recall_all_at_5,
        report.adversarial.any_hit_at_10,
        report.adversarial.recall_all_at_10,
    );
    crate::out!("");
    let latency = |label: &str, value: String| crate::out!("{:<16} {:>10}", label, value);
    latency("latency p50", format!("{:.2} ms", report.latency_ms_p50));
    latency("latency p95", format!("{:.2} ms", report.latency_ms_p95));
    crate::out!("");
    crate::out!(
        "{} conversations, {} questions scored, {} skipped (no evidence)",
        report.conversations,
        report.questions + report.adversarial.questions,
        report.skipped
    );
}

/// Runs the `LoCoMo` evaluation: one in-memory database per conversation.
pub fn run(path: &Path, json: bool, limit: Option<usize>) -> CliResult<ExitCode> {
    let content = fs::read_to_string(path).map_err(|err| {
        CliError::Usage(format!("cannot read LoCoMo file {}: {err}", path.display()))
    })?;
    let mut conversations = parse_file(&content).map_err(CliError::Usage)?;
    if let Some(limit) = limit {
        conversations.truncate(limit.max(1));
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut totals = Totals::default();
    runtime.block_on(async {
        for conversation in &conversations {
            score_conversation(conversation, &mut totals).await?;
        }
        CliResult::Ok(())
    })?;
    let file = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("locomo10.json")
        .to_string();
    let report = build_report(file, conversations.len(), &mut totals);
    if json {
        crate::out!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_table(&report);
    }
    Ok(ExitCode::SUCCESS)
}
