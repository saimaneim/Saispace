//! The table and the summary, made only from the records: whoever has the
//! JSONL gets the same ones.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::cases::ADVERSARIAL;
use crate::dataset::{count_to_f64, median_ms, percentile_ms};
use crate::provenance::Provenance;

/// One question to one tool. Flat, for whoever reads the lines with `jq`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub dataset: String,
    pub case: String,
    pub question: usize,
    pub arm: String,
    pub category: String,
    pub text: String,
    pub evidence: Vec<String>,
    /// The first ten different memories.
    pub found: Vec<String>,
    /// How many results the tool gave, of the 50 asked for.
    pub returned: usize,
    pub any_hit_at_5: bool,
    pub any_hit_at_10: bool,
    pub recall_all_at_5: bool,
    pub recall_all_at_10: bool,
    pub latency_ms: Option<f64>,
    /// By meaning or by words, in the tool that has both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Why the tool gave no answer. It counts as a miss.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub haystack: Haystack,
    /// Haystacks at once while it was asked.
    pub jobs: usize,
    pub provenance: Provenance,
}

/// What belongs to the whole haystack: the same in all its questions.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Haystack {
    pub memories: usize,
    pub ingest_ms: f64,
    /// Until the tool says that all of it is indexed.
    pub index_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
    pub database_bytes: u64,
    pub peak_rss_bytes: u64,
    pub background_usd: f64,
    pub background_tokens: u64,
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub dataset: String,
    pub arm: String,
    pub questions: usize,
    pub haystacks: usize,
    pub any_hit_at_5: f64,
    pub any_hit_at_10: f64,
    pub recall_all_at_5: f64,
    pub recall_all_at_10: f64,
    pub latency_ms_p50: f64,
    pub latency_ms_p95: f64,
    pub ingest_ms_per_memory: f64,
    pub index_ms_p50: f64,
    pub database_bytes_p50: f64,
    pub peak_rss_bytes_max: u64,
    pub background_usd: f64,
    pub background_tokens: u64,
    /// Searches that the tool answered by words because it could not by meaning.
    pub words_only: usize,
    pub errors: usize,
    /// Apart, because there is nothing right to find.
    pub adversarial_questions: usize,
    pub adversarial_any_hit_at_5: f64,
}

fn share(records: &[&Record], hit: impl Fn(&Record) -> bool) -> f64 {
    let hits = records.iter().filter(|record| hit(record)).count();
    count_to_f64(hits) / count_to_f64(records.len().max(1))
}

pub fn summarize(records: &[Record]) -> Vec<Summary> {
    let mut groups: BTreeMap<(&str, &str), Vec<&Record>> = BTreeMap::new();
    for record in records {
        groups
            .entry((&record.dataset, &record.arm))
            .or_default()
            .push(record);
    }
    groups
        .into_iter()
        .map(|((dataset, arm), all)| summary(dataset, arm, &all))
        .collect()
}

#[allow(clippy::cast_precision_loss)]
fn summary(dataset: &str, arm: &str, all: &[&Record]) -> Summary {
    let haystacks: Vec<&Haystack> = all
        .iter()
        .map(|record| (&record.case, &record.haystack))
        .collect::<BTreeMap<_, _>>()
        .into_values()
        .collect();
    let (adversarial, scored): (Vec<&Record>, Vec<&Record>) = all
        .iter()
        .partition(|record| record.category == ADVERSARIAL);
    let mut latencies: Vec<f64> = all.iter().filter_map(|record| record.latency_ms).collect();
    let latency_ms_p50 = median_ms(&mut latencies);
    let median_of = |value: fn(&Haystack) -> f64| {
        median_ms(&mut haystacks.iter().map(|held| value(held)).collect::<Vec<_>>())
    };
    let memories: usize = haystacks.iter().map(|held| held.memories).sum();
    let ingest: f64 = haystacks.iter().map(|held| held.ingest_ms).sum();
    Summary {
        dataset: dataset.to_string(),
        arm: arm.to_string(),
        questions: scored.len(),
        haystacks: haystacks.len(),
        any_hit_at_5: share(&scored, |record| record.any_hit_at_5),
        any_hit_at_10: share(&scored, |record| record.any_hit_at_10),
        recall_all_at_5: share(&scored, |record| record.recall_all_at_5),
        recall_all_at_10: share(&scored, |record| record.recall_all_at_10),
        latency_ms_p50,
        latency_ms_p95: percentile_ms(&latencies, 0.95),
        ingest_ms_per_memory: ingest / count_to_f64(memories.max(1)),
        index_ms_p50: median_of(|held| held.index_ms),
        database_bytes_p50: median_of(|held| held.database_bytes as f64),
        peak_rss_bytes_max: haystacks
            .iter()
            .map(|held| held.peak_rss_bytes)
            .max()
            .unwrap_or(0),
        background_usd: haystacks.iter().map(|held| held.background_usd).sum(),
        background_tokens: haystacks.iter().map(|held| held.background_tokens).sum(),
        words_only: all
            .iter()
            .filter(|record| record.mode.as_deref() == Some("words"))
            .count(),
        errors: all.iter().filter(|record| record.error.is_some()).count(),
        adversarial_questions: adversarial.len(),
        adversarial_any_hit_at_5: share(&adversarial, |record| record.any_hit_at_5),
    }
}

const MIB: f64 = 1_048_576.0;

#[allow(clippy::cast_precision_loss)]
pub fn markdown(records: &[Record]) -> String {
    let summaries = summarize(records);
    let mut text = String::new();
    let datasets: BTreeSet<&str> = summaries.iter().map(|row| row.dataset.as_str()).collect();
    for dataset in datasets {
        let rows: Vec<&Summary> = summaries
            .iter()
            .filter(|row| row.dataset == dataset)
            .collect();
        let _ = writeln!(
            text,
            "### {dataset}\n\n\
             | Tool | Questions | any-hit@5 | any-hit@10 | recall-all@5 | Search p50 | Search p95 \
             | Save, each | Index, p50 | Database, p50 | Peak memory | Background | By words only | Errors |\n\
             |---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|"
        );
        for row in &rows {
            let _ = writeln!(
                text,
                "| {} | {} | {:.3} | {:.3} | {:.3} | {:.1} ms | {:.1} ms | {:.1} ms | {:.1} s \
                 | {:.1} MiB | {:.0} MiB | {:.4} $, {} tokens | {} | {} |",
                row.arm,
                row.questions,
                row.any_hit_at_5,
                row.any_hit_at_10,
                row.recall_all_at_5,
                row.latency_ms_p50,
                row.latency_ms_p95,
                row.ingest_ms_per_memory,
                row.index_ms_p50 / 1000.0,
                row.database_bytes_p50 / MIB,
                row.peak_rss_bytes_max as f64 / MIB,
                row.background_usd,
                row.background_tokens,
                row.words_only,
                row.errors,
            );
        }
        for row in rows.iter().filter(|row| row.adversarial_questions > 0) {
            let _ = writeln!(
                text,
                "\n{}: any-hit@5 {:.3} in {} adversarial questions, not in the table.",
                row.arm, row.adversarial_any_hit_at_5, row.adversarial_questions
            );
        }
        let asked: BTreeSet<(usize, usize)> = rows
            .iter()
            .map(|row| (row.questions, row.adversarial_questions))
            .collect();
        if asked.len() > 1 {
            text.push_str(
                "\n**The tools did not answer the same questions: this table is unfinished.**\n",
            );
        }
        if records
            .iter()
            .any(|record| record.dataset == dataset && record.jobs > 1)
        {
            text.push_str("\nSeveral haystacks ran at once: compare the times with `--jobs 1`.\n");
        }
        text.push('\n');
    }
    let stamps: BTreeSet<(&str, &BTreeMap<String, String>)> = records
        .iter()
        .map(|record| {
            (
                record.provenance.commit.as_str(),
                &record.provenance.versions,
            )
        })
        .collect();
    for (commit, versions) in stamps {
        let versions: Vec<String> = versions
            .iter()
            .map(|(name, version)| format!("{name} `{version}`"))
            .collect();
        let _ = writeln!(text, "Commit `{commit}`: {}.", versions.join(", "));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(arm: &str, question: usize, hit: bool) -> Record {
        Record {
            dataset: "locomo".to_string(),
            case: "c".to_string(),
            question,
            arm: arm.to_string(),
            category: "single-hop".to_string(),
            text: "Which dog?".to_string(),
            evidence: vec!["D1:1".to_string()],
            found: Vec::new(),
            returned: 0,
            any_hit_at_5: hit,
            any_hit_at_10: true,
            recall_all_at_5: hit,
            recall_all_at_10: true,
            latency_ms: Some(count_to_f64(question)),
            mode: None,
            error: None,
            haystack: Haystack {
                memories: 10,
                ingest_ms: 50.0,
                background_tokens: 7,
                ..Haystack::default()
            },
            jobs: 1,
            provenance: Provenance::default(),
        }
    }

    #[test]
    fn a_haystack_with_many_questions_is_counted_once() {
        let mut trick = record("engram", 3, true);
        trick.category = ADVERSARIAL.to_string();
        let mut broken = record("engram", 4, false);
        broken.error = Some("exit 1".to_string());
        let rows = summarize(&[
            record("engram", 1, true),
            record("engram", 2, false),
            trick,
            broken,
        ]);
        let row = &rows[0];
        assert_eq!((row.questions, row.haystacks, row.errors), (3, 1, 1));
        assert_eq!(row.adversarial_questions, 1);
        assert_eq!(row.background_tokens, 7);
        assert!((row.any_hit_at_5 - 1.0 / 3.0).abs() < 1e-9);
        assert!((row.ingest_ms_per_memory - 5.0).abs() < 1e-9);
    }

    #[test]
    fn a_table_says_when_an_arm_answered_less() {
        let whole = [record("engram", 1, true), record("saispace", 1, true)];
        assert!(!markdown(&whole).contains("unfinished"));
        let short = [
            whole[0].clone(),
            whole[1].clone(),
            record("engram", 2, true),
        ];
        assert!(markdown(&short).contains("unfinished"));
    }

    #[test]
    fn a_record_is_read_as_it_was_written() {
        let line = serde_json::to_string(&record("saispace", 1, true)).expect("json");
        let read: Record = serde_json::from_str(&line).expect("json");
        assert_eq!(serde_json::to_string(&read).expect("json"), line);
    }
}
