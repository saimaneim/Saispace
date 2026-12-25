//! The external datasets as every tool sees them: how they are read, cut in
//! memories and scored. `sai bench --dataset` and the comparison with other
//! tools (`examples/external_rivals`) share it, so it depends on nothing else
//! of this program.

use serde::Deserialize;
use serde_json::{Map, Value};

/// Below the memory content cap: longer sessions are stored in pieces.
pub const CHUNK_CHARS: usize = 15_000;
/// Enough hits that a session split in pieces still fills the top 5.
pub const SEARCH_LIMIT: i64 = 50;

/// `LoCoMo`'s `category` field, as published with the dataset.
const CATEGORY_MULTI_HOP: u8 = 1;
const CATEGORY_TEMPORAL: u8 = 2;
const CATEGORY_OPEN_DOMAIN: u8 = 3;
const CATEGORY_SINGLE_HOP: u8 = 4;
pub const CATEGORY_ADVERSARIAL: u8 = 5;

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

/// Missing and `null` both fall back to the type default, so partial items
/// from hand-trimmed datasets still load.
fn null_or_missing_is_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Deserialize)]
pub struct SessionTurn {
    #[serde(default, deserialize_with = "null_or_missing_is_default")]
    role: String,
    #[serde(default, deserialize_with = "null_or_missing_is_default")]
    content: String,
}

#[derive(Debug, Deserialize)]
pub struct LongMemEvalItem {
    pub question: String,
    #[serde(default, deserialize_with = "null_or_missing_is_default")]
    answer_session_ids: Vec<String>,
    #[serde(default, deserialize_with = "null_or_missing_is_default")]
    haystack_session_ids: Vec<String>,
    #[serde(default, deserialize_with = "null_or_missing_is_default")]
    haystack_sessions: Vec<Vec<SessionTurn>>,
}

impl LongMemEvalItem {
    /// One `(session id, text)` pair per haystack session, with a synthetic id
    /// when the parallel id list is missing or shorter than the sessions.
    pub fn haystack(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.haystack_sessions
            .iter()
            .enumerate()
            .map(|(idx, turns)| {
                let id = self
                    .haystack_session_ids
                    .get(idx)
                    .map(|id| id.trim().to_string())
                    .filter(|id| !id.is_empty())
                    .unwrap_or_else(|| format!("session_{idx}"));
                (id, render_session(turns))
            })
    }

    /// Answer ids, ignoring blank entries.
    #[must_use]
    pub fn answers(&self) -> Vec<String> {
        self.answer_session_ids
            .iter()
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .collect()
    }
}

/// `text` in pieces of at most [`CHUNK_CHARS`] characters, split at line ends
/// when possible. Blank text gives no pieces.
#[must_use]
pub fn chunks(text: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let mut line = line;
        while line.chars().count() > CHUNK_CHARS {
            let cut = line
                .char_indices()
                .nth(CHUNK_CHARS)
                .map_or(line.len(), |(i, _)| i);
            if !current.is_empty() {
                pieces.push(std::mem::take(&mut current));
            }
            pieces.push(line[..cut].to_string());
            line = &line[cut..];
        }
        if current.chars().count() + line.chars().count() + 1 > CHUNK_CHARS {
            pieces.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
    }
    pieces.push(current);
    pieces.retain(|piece| !piece.trim().is_empty());
    pieces
}

fn render_session(turns: &[SessionTurn]) -> String {
    turns
        .iter()
        .map(|turn| {
            if turn.role.is_empty() {
                turn.content.clone()
            } else {
                format!("{}: {}", turn.role, turn.content)
            }
        })
        .collect::<Vec<String>>()
        .join("\n")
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

/// The first `k` different titles, in order: a memory cut in pieces counts once.
pub fn unique_top(titles: impl IntoIterator<Item = String>, k: usize) -> Vec<String> {
    let mut top: Vec<String> = Vec::new();
    for title in titles {
        if !top.contains(&title) {
            top.push(title);
        }
        if top.len() == k {
            break;
        }
    }
    top
}

#[must_use]
pub fn count_to_f64(count: usize) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let value = count as f64;
    value
}

pub fn median_ms(samples: &mut [f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(f64::total_cmp);
    let mid = samples.len() / 2;
    if samples.len() % 2 == 1 {
        samples[mid]
    } else {
        f64::midpoint(samples[mid - 1], samples[mid])
    }
}

/// Nearest-rank percentile over already sorted samples.
#[must_use]
pub fn percentile_ms(sorted: &[f64], ratio: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (ratio.clamp(0.0, 1.0) * count_to_f64(sorted.len())).ceil();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let index = (rank as usize)
        .saturating_sub(1)
        .min(sorted.len().saturating_sub(1));
    sorted[index]
}

#[cfg(test)]
mod tests {
    use super::{
        CHUNK_CHARS, category_name, chunks, parse_evidence, parse_file, score_top, unique_top,
    };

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

    #[test]
    fn long_sessions_are_split_and_blank_ones_dropped() {
        let pieces = chunks(&"word ".repeat(10_000));
        assert!(pieces.len() >= 3, "{}", pieces.len());
        assert!(pieces.iter().all(|p| p.chars().count() <= CHUNK_CHARS));
        assert_eq!(chunks("  \n ").len(), 0);
        assert_eq!(chunks("a\nb"), ["a\nb"]);
    }

    #[test]
    fn a_session_in_pieces_takes_one_place() {
        let found = ["a", "a", "b", "a", "c", "d"].map(ToString::to_string);
        assert_eq!(unique_top(found, 3), ["a", "b", "c"]);
    }
}
