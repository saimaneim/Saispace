//! `OpenCode` v2 keeps each tool call as a row of its `SQLite` database, which is
//! opened read-only.

use super::{ShellCall, ShellHistory, judge, of_project};
use crate::db::import_claude_code::text_blocks;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};
use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// The command, its state, its exit code, its output or its error, and the
/// session with its folder. A subagent has a session of its own: it counts as
/// the one that started it.
type Row = (
    String,
    String,
    Option<i64>,
    Option<String>,
    Option<String>,
    String,
    String,
);

const SHELL_CALLS: &str = "SELECT json_extract(part.data, '$.state.input.command'),
        json_extract(part.data, '$.state.status'),
        json_extract(part.data, '$.state.metadata.exit'),
        json_extract(part.data, '$.state.content'),
        json_extract(part.data, '$.state.error.message'),
        COALESCE(session.parent_id, session.id),
        session.directory
 FROM session_part AS part
 JOIN session_v2 AS session ON session.id = part.session_id
 WHERE part.type = 'tool'
   AND part.time_created >= ?
   AND json_extract(part.data, '$.name') IN ('shell', 'bash')
   AND json_type(part.data, '$.state.input.command') = 'text'";

pub(super) async fn calls(
    database: &Path,
    oldest: SystemTime,
    project: Option<&str>,
    triggers: &[String],
) -> sqlx::Result<ShellHistory> {
    let since = oldest.duration_since(UNIX_EPOCH).unwrap_or_default();
    let mut connection = SqliteConnectOptions::new()
        .filename(database)
        .read_only(true)
        .connect()
        .await?;
    let rows: Vec<Row> = sqlx::query_as(SHELL_CALLS)
        .bind(i64::try_from(since.as_millis()).unwrap_or(0))
        .fetch_all(&mut connection)
        .await?;
    connection.close().await?;

    let mut history = ShellHistory::default();
    let mut sessions: HashMap<String, usize> = HashMap::new();
    let mut wanted: HashMap<String, bool> = HashMap::new();
    for (command, status, exit, content, error, session, directory) in rows {
        let is_wanted = *wanted
            .entry(directory)
            .or_insert_with_key(|directory| of_project(Some(directory), project));
        let failed = match (status.as_str(), exit) {
            ("error", _) => true,
            ("completed", Some(code)) => code != 0,
            // Still running, or sent to the background.
            _ => continue,
        };
        if !is_wanted {
            continue;
        }
        let printed = content
            .and_then(|content| serde_json::from_str(&content).ok())
            .map(|content| text_blocks(&content));
        let answer = [error, printed].into_iter().flatten().collect::<Vec<_>>();
        if let Some(call) = judge(command, &answer.join("\n"), "", failed, triggers) {
            let next = sessions.len();
            let session = *sessions.entry(session).or_insert(next);
            history.calls.push(ShellCall { session, ..call });
        }
    }
    history.sessions = sessions.len();
    Ok(history)
}
