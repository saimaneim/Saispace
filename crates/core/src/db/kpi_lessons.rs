//! Whether saved lessons work: how often the same error came back in a session
//! that had already been shown the fix. A lesson that does not hold needs its
//! cause fixed (a config, an alias, a script), not another reminder.

use super::kpi::read_matching_events;
use crate::error::CoreResult;
use chrono::{DateTime, Duration, SubsecRound as _, Utc};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

const RECORD_DAYS: i64 = 30;
/// Fewer sessions than this say nothing about a lesson.
const MIN_SESSIONS: usize = 5;

/// Calls sent together fail together: an error this close to the first one
/// came before the agent could read the lesson.
const SAME_BATCH_SECONDS: i64 = 10;

/// What the last 30 days of hook events say about one lesson.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct LessonRecord {
    /// Sessions that were shown the lesson after its error.
    pub sessions: usize,
    /// Of those, sessions where the error came back later.
    pub came_back: usize,
    /// Commands its guard stopped.
    pub stopped: usize,
    /// Stopped commands the agent sent again unchanged: the guard was wrong.
    pub sent_anyway: usize,
}

impl LessonRecord {
    /// Shown often enough to judge, and the error came back at least half the
    /// times.
    #[must_use]
    pub fn does_not_hold(&self) -> bool {
        self.sessions >= MIN_SESSIONS && self.came_back * 2 >= self.sessions
    }
}

/// Records by short memory id, from the event log next to the database.
///
/// # Errors
///
/// Returns an error if an existing event log file cannot be opened.
pub fn lesson_records(
    log_path: &Path,
    now: DateTime<Utc>,
) -> CoreResult<BTreeMap<String, LessonRecord>> {
    collect_records(log_path, now, |_| true)
}

/// Like [`lesson_records`], for a hook that needs a few lessons: lines that
/// name none of `ids` are skipped without parsing them.
///
/// # Errors
///
/// Returns an error if an existing event log file cannot be opened.
pub fn lesson_records_of(
    log_path: &Path,
    now: DateTime<Utc>,
    ids: &[String],
) -> CoreResult<BTreeMap<String, LessonRecord>> {
    let mut records = collect_records(log_path, now, |line| {
        ids.iter().any(|id| line.contains(id.as_str()))
    })?;
    records.retain(|id, _| ids.contains(id));
    Ok(records)
}

/// Sessions that sent a call again although the guard of `id` had stopped it,
/// after `since`.
///
/// # Errors
///
/// Returns an error if an existing event log file cannot be opened.
pub fn sessions_that_overruled(
    log_path: &Path,
    id: &str,
    since: DateTime<Utc>,
) -> CoreResult<usize> {
    let mut sessions: HashSet<String> = HashSet::new();
    // The log keeps whole seconds.
    let since = since.trunc_subsecs(0);
    read_matching_events(
        log_path,
        since,
        |line| line.contains("guard_override") && line.contains(id),
        |event| {
            if event.event == "guard_override" && event.memories.iter().any(|m| m == id) {
                sessions.extend(event.session_id);
            }
        },
    )?;
    Ok(sessions.len())
}

fn collect_records(
    log_path: &Path,
    now: DateTime<Utc>,
    wanted: impl Fn(&str) -> bool,
) -> CoreResult<BTreeMap<String, LessonRecord>> {
    let mut seen: HashMap<(String, String), (DateTime<Utc>, DateTime<Utc>)> = HashMap::new();
    let mut records: BTreeMap<String, LessonRecord> = BTreeMap::new();
    let cutoff = now - Duration::days(RECORD_DAYS);
    read_matching_events(log_path, cutoff, wanted, |event| {
        let session = event.session_id.unwrap_or_default();
        for id in event.memories {
            match event.event.as_str() {
                "recall" if !event.logs_repeats => {}
                "recall" | "repeat" => {
                    let span = seen
                        .entry((id, session.clone()))
                        .or_insert((event.ts, event.ts));
                    *span = (span.0.min(event.ts), span.1.max(event.ts));
                }
                "guard" => records.entry(id).or_default().stopped += 1,
                "guard_override" => records.entry(id).or_default().sent_anyway += 1,
                _ => {}
            }
        }
    })?;
    for ((id, _), (first, last)) in seen {
        let record = records.entry(id).or_default();
        record.sessions += 1;
        record.came_back += usize::from(last - first > Duration::seconds(SAME_BATCH_SECONDS));
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_sessions_where_the_error_came_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join("kpi-events.jsonl");
        let now = Utc::now();
        let event = |days: i64, name: &str, session: &str, id: &str| {
            serde_json::json!({
                "ts": (now - Duration::days(days)).to_rfc3339(),
                "event": name,
                "session_id": session,
                "memories": [id],
                "logs_repeats": true,
            })
            .to_string()
        };
        let mut lines = vec![
            event(1, "guard", "s1", "aaaaaaaa"),
            event(1, "guard_override", "s1", "aaaaaaaa"),
            event(40, "recall", "old", "aaaaaaaa"),
            r#"{"ts":"2026-01-01T00:00:00Z","event":"stop"}"#.to_string(),
            event(1, "recall", "s9", "cccccccc").replace("true", "false"),
        ];
        for session in ["s1", "s2", "s3", "s4", "s5"] {
            lines.push(event(2, "recall", session, "aaaaaaaa"));
            lines.push(event(2, "recall", session, "bbbbbbbb"));
            lines.push(event(2, "repeat", session, "bbbbbbbb"));
        }
        for session in ["s1", "s1", "s2", "s3"] {
            lines.push(event(1, "repeat", session, "aaaaaaaa"));
        }
        std::fs::write(&log, lines.join("\n")).expect("write log");

        let records = lesson_records(&log, now).expect("records");
        assert_eq!(
            records["aaaaaaaa"],
            LessonRecord {
                sessions: 5,
                came_back: 3,
                stopped: 1,
                sent_anyway: 1,
            }
        );
        let one = lesson_records_of(&log, now, &["aaaaaaaa".to_string()]).expect("one");
        assert_eq!(one.len(), 1);
        assert_eq!(one["aaaaaaaa"], records["aaaaaaaa"]);
        assert!(records["aaaaaaaa"].does_not_hold());
        assert!(!records["bbbbbbbb"].does_not_hold());
        assert!(
            !records.contains_key("cccccccc"),
            "a recall from a binary that did not log repeats proves nothing"
        );
        assert!(
            !LessonRecord {
                sessions: 2,
                came_back: 2,
                ..LessonRecord::default()
            }
            .does_not_hold(),
            "two sessions are not a trend"
        );
    }
}
