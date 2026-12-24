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
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use super::bench_external::percentile_ms;
use super::{count_to_f64, median_ms, setup_bench_db};

const TOP_KS: [usize; 2] = [5, 10];
/// Enough hits that repeated ids still fill the top 10.
const SEARCH_LIMIT: i64 = 50;
const PROJECT_NAME: &str = "locomo";
const PROJECT_PATH: &str = "/bench/locomo";
/// `LoCoMo`'s `category` field, as published with the dataset.
const CATEGORY_MULTI_HOP: u8 = 1;
const CATEGORY_TEMPORAL: u8 = 2;
const CATEGORY_OPEN_DOMAIN: u8 = 3;
const CATEGORY_SINGLE_HOP: u8 = 4;
const CATEGORY_ADVERSARIAL: u8 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub dia_id: String,
    pub speaker: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    /// `dia_id`s the answer depends on, already split and trimmed.
    pub evidence: Vec<String>,
    pub category: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub id: String,
    pub turns: Vec<Turn>,
    pub questions: Vec<Question>,
}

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

#[must_use]
pub fn category_name(category: u8) -> &'static str {
    match category {
        CATEGORY_MULTI_HOP => "multi-hop",
        CATEGORY_TEMPORAL => "temporal",
        CATEGORY_OPEN_DOMAIN => "open-domain",
        CATEGORY_SINGLE_HOP => "single-hop",
        CATEGORY_ADVERSARIAL => "adversarial",
        _ => "other",
    }
}

/// `"D1:3; D2:7"` and `"D1:3, D2:7"` both give `["D1:3", "D2:7"]`.
#[must_use]
pub fn parse_evidence(text: &str) -> Vec<String> {
    text.split(|c: char| c == ';' || c == ',' || c.is_whitespace())
        .filter(|id| !id.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn evidence_from(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) => parse_evidence(text),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .flat_map(parse_evidence)
            .collect(),
        _ => Vec::new(),
    }
}

fn turn_from(value: &Value) -> Option<Turn> {
    let object = value.as_object()?;
    let text = object
        .get("text")
        .and_then(Value::as_str)
        .or_else(|| object.get("content").and_then(Value::as_str))?
        .trim()
        .to_string();
    if text.is_empty() {
        return None;
    }
    let speaker = object
        .get("speaker")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let dia_id = object
        .get("dia_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    Some(Turn {
        dia_id,
        speaker,
        text,
    })
}

/// Turns of one session: the published file stores them as an object keyed by
/// turn number, other exports use a list under `turns` or `dialogue`.
fn turns_from(value: &Value) -> Vec<Turn> {
    let collected: Vec<Turn> = match value {
        Value::Array(items) => items.iter().filter_map(turn_from).collect(),
        Value::Object(object) => {
            let nested = object
                .get("turns")
                .or_else(|| object.get("dialogue"))
                .or_else(|| object.get("turns_data"));
            if let Some(nested) = nested {
                return turns_from(nested);
            }
            let mut turns: Vec<Turn> = object.values().filter_map(turn_from).collect();
            turns.sort_by_key(|turn| dia_sort_key(&turn.dia_id));
            turns
        }
        _ => Vec::new(),
    };
    collected
}

/// `D12:3` sorts after `D2:9`, by session then turn number.
fn dia_sort_key(dia_id: &str) -> (u64, u64) {
    let mut parts = dia_id.trim_start_matches('D').split(':');
    let session = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let turn = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    (session, turn)
}

/// Sessions of one conversation. The published file keys them `session_1`,
/// `session_2`, ... inside an object; a list of session objects is accepted
/// too.
fn conversation_turns(conversation: &Value) -> Vec<Turn> {
    let mut turns = Vec::new();
    match conversation {
        Value::Object(object) => {
            // The published file stores each session as a list of turns and
            // keeps `session_N_date_time` next to it.
            let mut sessions: Vec<(&String, &Value)> = object
                .iter()
                .filter(|(key, value)| {
                    key.starts_with("session_")
                        && !key.ends_with("_date_time")
                        && (value.is_object() || value.is_array())
                })
                .collect();
            sessions.sort_by_key(|(key, _)| session_key(key));
            if sessions.is_empty() {
                // A single session object with numeric turn keys.
                turns = turns_from(conversation);
            }
            for (_, session) in sessions {
                turns.extend(turns_from(session));
            }
        }
        Value::Array(items) => {
            for item in items {
                turns.extend(turns_from(item));
            }
        }
        _ => {}
    }
    turns
}

fn session_key(key: &str) -> u64 {
    key.rsplit('_')
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

fn questions_from(items: &[Value]) -> Vec<Question> {
    items
        .iter()
        .filter_map(|item| {
            let object = item.as_object()?;
            let question = object
                .get("question")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if question.is_empty() {
                return None;
            }
            let evidence = object.get("evidence").map_or_else(Vec::new, evidence_from);
            let category = object
                .get("category")
                .and_then(Value::as_i64)
                .and_then(|value| u8::try_from(value).ok())
                .unwrap_or(CATEGORY_SINGLE_HOP);
            Some(Question {
                text: question,
                evidence,
                category,
            })
        })
        .collect()
}

/// Parses `locomo10.json`: a JSON array of conversations, each with its
/// sessions and its `qa` list.
///
/// # Errors
///
/// Returns a message pointing at the shape it expected.
pub fn parse_file(text: &str) -> Result<Vec<Conversation>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|err| format!("invalid LoCoMo JSON: {err}"))?;
    let items = value
        .as_array()
        .ok_or("expected a JSON array of conversations (as in locomo10.json)")?;
    let mut conversations = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let object: &Map<String, Value> = item
            .as_object()
            .ok_or("every conversation must be a JSON object")?;
        let id = object
            .get("sample_id")
            .and_then(Value::as_str)
            .map_or_else(|| format!("conversation_{index}"), ToString::to_string);
        let turns = object
            .get("conversation")
            .map_or_else(Vec::new, conversation_turns);
        if turns.is_empty() {
            continue;
        }
        let questions = object
            .get("qa")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |qa| questions_from(qa));
        conversations.push(Conversation {
            id,
            turns,
            questions,
        });
    }
    if conversations.is_empty() {
        return Err("no conversation with turns was found".to_string());
    }
    Ok(conversations)
}

/// Any and all of `evidence` present in `top[..k]`.
#[must_use]
pub fn score_top(evidence: &[String], top: &[String], k: usize) -> (bool, bool) {
    let window = &top[..top.len().min(k)];
    let any_hit = evidence
        .iter()
        .any(|id| window.iter().any(|found| found == id));
    let recall_all = evidence
        .iter()
        .all(|id| window.iter().any(|found| found == id));
    (any_hit, recall_all)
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

        let mut top: Vec<String> = Vec::new();
        for dia in hits
            .into_iter()
            .filter(|hit| hit.kind == saispace_core::models::SearchKind::Memory)
            .filter_map(|hit| id_to_dia.get(&hit.id).cloned())
        {
            if !top.contains(&dia) {
                top.push(dia);
            }
            if top.len() == TOP_KS[1] {
                break;
            }
        }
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

#[cfg(test)]
mod tests {
    use super::{category_name, parse_evidence, parse_file, score_top};

    const FIXTURE: &str = r#"[
      {
        "sample_id": "conv-1",
        "conversation": {
          "speaker_a": "Ana",
          "speaker_b": "Beto",
          "session_1_date_time": "1 May 2023",
          "session_1": {
            "1": {"speaker": "Ana", "dia_id": "D1:1", "text": "I booked the flight to Lisbon."},
            "2": {"speaker": "Beto", "dia_id": "D1:2", "text": "Great, I will book the hotel."}
          },
          "session_2": {
            "1": {"speaker": "Ana", "dia_id": "D2:1", "text": "The hotel is near the river."}
          }
        },
        "qa": [
          {"question": "Where is the hotel?", "evidence": ["D2:1"], "category": 4},
          {"question": "What did Ana book and where is the hotel?", "evidence": ["D1:1; D2:1"], "category": 1},
          {"question": "When did they talk about the flight?", "evidence": ["D1:1"], "category": 2},
          {"question": "What is the capital of Portugal?", "evidence": [], "category": 3},
          {"question": "What did Ana say about the car?", "adversarial_answer": "She sold it", "evidence": ["D9:1"], "category": 5}
        ]
      },
      {
        "sample_id": "conv-3",
        "conversation": {
          "session_1_date_time": "4 May 2023",
          "session_1": [
            {"speaker": "Dora", "dia_id": "D1:1", "text": "I start the new job on Monday."}
          ],
          "session_2": [
            {"speaker": "Eva", "dia_id": "D2:1", "text": "The new job is downtown."}
          ]
        },
        "qa": []
      },
      {
        "sample_id": "conv-2",
        "conversation": [
          {"date_time": "2 May 2023", "turns": [
            {"speaker": "Carla", "dia_id": "D1:1", "text": "I adopted a dog."}
          ]}
        ],
        "qa": []
      }
    ]"#;

    #[test]
    fn parses_the_published_session_shape_and_keeps_dia_ids() {
        let conversations = parse_file(FIXTURE).expect("parse");
        assert_eq!(conversations.len(), 3);
        let first = &conversations[0];
        assert_eq!(first.id, "conv-1");
        let ids: Vec<&str> = first.turns.iter().map(|t| t.dia_id.as_str()).collect();
        assert_eq!(ids, ["D1:1", "D1:2", "D2:1"]);
        assert_eq!(first.turns[0].speaker, "Ana");
        assert_eq!(first.questions.len(), 5);
        assert_eq!(first.questions[1].evidence, ["D1:1", "D2:1"]);
        assert_eq!(first.questions[1].category, 1);
        assert_eq!(first.questions[3].evidence.len(), 0);
    }

    fn by_id<'a>(conversations: &'a [super::Conversation], id: &str) -> &'a super::Conversation {
        conversations
            .iter()
            .find(|conversation| conversation.id == id)
            .expect("conversation")
    }

    #[test]
    fn parses_a_list_of_sessions_too() {
        let conversations = parse_file(FIXTURE).expect("parse");
        let second = by_id(&conversations, "conv-2");
        assert_eq!(second.turns.len(), 1);
        assert_eq!(second.turns[0].dia_id, "D1:1");
    }

    #[test]
    fn published_sessions_are_lists_of_turns() {
        let conversations = parse_file(FIXTURE).expect("parse");
        let published = by_id(&conversations, "conv-3");
        assert_eq!(published.turns.len(), 2);
        assert_eq!(published.turns[0].dia_id, "D1:1");
        assert_eq!(published.turns[1].dia_id, "D2:1");
    }

    #[test]
    fn evidence_lists_split_on_semicolons_and_commas() {
        assert_eq!(parse_evidence("D1:3; D2:7"), ["D1:3", "D2:7"]);
        assert_eq!(parse_evidence(" D1:3 ,D2:7 , "), ["D1:3", "D2:7"]);
        assert_eq!(parse_evidence("D9:1 D4:4"), ["D9:1", "D4:4"]);
        assert_eq!(parse_evidence(" ").len(), 0);
    }

    #[test]
    fn any_and_all_hits_respect_the_window() {
        let evidence = vec!["D1:1".to_string(), "D2:1".to_string()];
        let top: Vec<String> = vec!["D9:9", "D1:1", "D2:1"]
            .into_iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(score_top(&evidence, &top, 2), (true, false));
        assert_eq!(score_top(&evidence, &top, 3), (true, true));
        assert_eq!(score_top(&evidence, &top, 1), (false, false));
    }

    #[test]
    fn categories_have_readable_names() {
        assert_eq!(category_name(1), "multi-hop");
        assert_eq!(category_name(2), "temporal");
        assert_eq!(category_name(3), "open-domain");
        assert_eq!(category_name(4), "single-hop");
        assert_eq!(category_name(5), "adversarial");
    }

    #[test]
    fn a_file_without_conversations_is_rejected() {
        let err = parse_file("[]").expect_err("empty");
        assert!(err.contains("no conversation"), "{err}");
        let err = parse_file("{}").expect_err("object");
        assert!(err.contains("JSON array"), "{err}");
    }
}
