//! Deterministic JSONL in the repository: one memory per line, keys in a
//! fixed order, LF endings and sorted by `(created_at, id)`, so a diff shows
//! exactly what changed. Project memories only; personal ones never leave.

use crate::db::Db;
use crate::db::memory_merge::{
    IncomingMemory, IncomingRef, merge_incoming, shared_with_replacement,
};
use crate::db::shared_file::{create_dir_inside, write_atomic};
use crate::error::{CoreError, CoreResult};
use crate::models::{MemoryKind, Project};
use crate::recall::shared_guard;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use uuid::Uuid;

/// File inside the project that holds the shared memories.
pub const JSONL_PATH: &str = ".saispace/memories.jsonl";

/// A row read from `memories` for the export.
type JsonlRow = (
    Uuid,
    MemoryKind,
    String,
    String,
    DateTime<Utc>,
    DateTime<Utc>,
    String,
    bool,
    Option<Uuid>,
    Option<DateTime<Utc>>,
);

/// One line. Field order is the declaration order, which is the diff order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonlMemory {
    pub id: Uuid,
    pub kind: MemoryKind,
    pub title: String,
    pub content: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic_key: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Tombstone: the memory this row was replaced by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<Uuid>,
    /// Temporary facts keep their deadline on every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    /// What brings the lesson back (see `sai memory save --trigger`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<String>,
}

impl JsonlMemory {
    /// Kinds worth versioning with the code. Session chatter stays local.
    #[must_use]
    pub fn is_curated(kind: MemoryKind) -> bool {
        !matches!(kind, MemoryKind::SessionSummary | MemoryKind::Note)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct JsonlReport {
    pub written: usize,
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    /// Left out: empty, repeated, or owned by another project or person.
    pub skipped: usize,
    /// Command guards added, which only warn on this machine.
    pub guards: u64,
}

impl Db {
    /// Renders the project's curated memories as JSONL.
    ///
    /// # Errors
    ///
    /// Returns an error if the memories cannot be read.
    pub async fn memory_jsonl(&self, project_id: Uuid, include_notes: bool) -> CoreResult<String> {
        let rows: Vec<JsonlRow> = sqlx::query_as(
            "SELECT id, kind, title, content, created_at, updated_at,
                        COALESCE(topic_key, ''), pinned, superseded_by,
                        (SELECT e.expires_at FROM memory_expiry e WHERE e.memory_id = memories.id)
                 FROM memories
                 WHERE project_id = ?1 AND scope = 'project'
                   AND id NOT IN (SELECT memory_id FROM memory_expiry WHERE expires_at <= ?2)
                 ORDER BY created_at, id",
        )
        .bind(project_id)
        .bind(Utc::now())
        .fetch_all(self.pool())
        .await?;
        let mut triggers: HashMap<Uuid, Vec<String>> = HashMap::new();
        let stored: Vec<(Uuid, String)> =
            sqlx::query_as("SELECT memory_id, pattern FROM memory_triggers ORDER BY pattern")
                .fetch_all(self.pool())
                .await?;
        for (id, pattern) in stored {
            triggers.entry(id).or_default().push(shared_guard(&pattern));
        }
        let mut out = String::new();
        let rows: Vec<JsonlRow> = rows
            .into_iter()
            .filter(|row| include_notes || JsonlMemory::is_curated(row.1))
            .collect();
        let shared = shared_with_replacement(rows.iter().map(|row| (row.0, row.8)));
        for (id, kind, title, content, created, updated, topic, pinned, superseded, expires) in rows
        {
            if !shared.contains(&id) {
                continue;
            }
            let line = JsonlMemory {
                id,
                kind,
                title,
                content,
                created_at: created,
                updated_at: updated,
                topic_key: (!topic.is_empty()).then_some(topic),
                pinned,
                superseded_by: superseded,
                expires_at: expires,
                triggers: triggers.remove(&id).unwrap_or_default(),
            };
            // Compact JSON keeps one memory on one line; serde writes fields
            // in declaration order, so two exports of the same data match.
            out.push_str(&serde_json::to_string(&line)?);
            out.push('\n');
        }
        Ok(out)
    }

    /// Merges a JSONL file into the project: upsert by id, never overwrite a
    /// newer local edit, never delete a memory the file does not mention. The
    /// whole file is parsed before anything is written and runs in one
    /// transaction, so a bad line changes nothing.
    ///
    /// # Errors
    ///
    /// Returns an error if the text is not valid JSONL or cannot be written.
    pub async fn import_memory_jsonl(
        &self,
        project_id: Uuid,
        project_name: &str,
        text: &str,
        dry_run: bool,
    ) -> CoreResult<JsonlReport> {
        let rows: Vec<IncomingMemory> = parse_jsonl(text)?
            .into_iter()
            .map(|entry| IncomingMemory {
                id: entry.id,
                kind: entry.kind,
                title: entry.title,
                content: entry.content,
                topic_key: entry.topic_key.unwrap_or_default(),
                pinned: entry.pinned,
                created_at: entry.created_at,
                updated_at: entry.updated_at,
                superseded_by: entry.superseded_by,
                expires_at: entry.expires_at,
                triggers: entry.triggers,
            })
            .collect();
        let mut tx = self.pool.begin().await?;
        let merged = merge_incoming(&mut tx, project_id, project_name, &rows).await?;
        if dry_run {
            tx.rollback().await?;
        } else {
            tx.commit().await?;
        }
        Ok(JsonlReport {
            written: merged.added + merged.updated,
            added: merged.added,
            updated: merged.updated,
            unchanged: merged.unchanged,
            skipped: merged.skipped,
            guards: merged.guards,
        })
    }

    /// Ids in `text` that an import would bring in, so an export never replaces
    /// a file it cannot fully reproduce.
    ///
    /// # Errors
    ///
    /// Returns an error if the text is invalid or the ids cannot be read.
    pub async fn jsonl_unknown_ids(&self, project_id: Uuid, text: &str) -> CoreResult<Vec<Uuid>> {
        let rows: Vec<IncomingRef> = parse_jsonl(text)?
            .iter()
            .map(|entry| IncomingRef {
                id: entry.id,
                superseded_by: entry.superseded_by,
                expires_at: entry.expires_at,
            })
            .collect();
        self.unseen_memory_ids(project_id, &rows).await
    }
}

fn parse_jsonl(text: &str) -> CoreResult<Vec<JsonlMemory>> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            serde_json::from_str(line.trim()).map_err(|err| {
                CoreError::Validation(format!("line {}: invalid JSON: {err}", index + 1))
            })
        })
        .collect()
}

/// Writes `text` to `path` only when it changes, and never partially.
///
/// # Errors
///
/// Returns an error if the file cannot be written or renamed.
pub fn write_if_changed(path: &Path, text: &str) -> CoreResult<bool> {
    if std::fs::read_to_string(path).is_ok_and(|current| current == text) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| CoreError::Validation(format!("{}: {e}", parent.display())))?;
    }
    write_atomic(path, text.as_bytes())?;
    Ok(true)
}

/// Writes `text` to the project's own file, never through a linked folder.
///
/// # Errors
///
/// Returns an error if the folder is a link or the file cannot be written.
pub fn write_project_jsonl(project: &Project, text: &str) -> CoreResult<bool> {
    let path = jsonl_path(project);
    if let Some(dir) = path.parent() {
        create_dir_inside(Path::new(&project.path), dir)?;
    }
    write_if_changed(&path, text)
}

/// The repo file for a project.
#[must_use]
pub fn jsonl_path(project: &Project) -> std::path::PathBuf {
    Path::new(&project.path).join(JSONL_PATH)
}
