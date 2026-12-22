//! Git sync without a server: `export` writes the project's shareable
//! knowledge to `.saispace/sync/*.jsonl.gz` (sorted, so diffs stay small)
//! and `import` merges it back, newest `updated_at` wins.
//!
//! Only `scope = project` memories of that project travel, with their links,
//! triggers and the tech rules of its stack. Personal and global memories never
//! leave the machine.

use crate::db::Db;
use crate::db::memory::MEMORY_COLUMNS;
use crate::db::memory_merge::{
    IncomingMemory, IncomingRef, merge_incoming, shared_with_replacement,
};
use crate::db::shared_file::{create_dir_inside, write_atomic};
use crate::db::tech_rule::CleanRule;
use crate::error::{CoreError, CoreResult};
use crate::models::{Memory, MemoryKind, MemoryRelation, Project};
use chrono::{DateTime, Utc};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const SYNC_DIR: &str = ".saispace/sync";
const MEMORIES: &str = "memories.jsonl.gz";
const LINKS: &str = "links.jsonl.gz";
const TRIGGERS: &str = "triggers.jsonl.gz";
const TECH_RULES: &str = "tech_rules.jsonl.gz";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncMemory {
    pub id: Uuid,
    pub kind: MemoryKind,
    pub title: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic_key: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<Uuid>,
    /// Temporary facts keep their deadline on every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, sqlx::FromRow)]
pub struct SyncLink {
    pub from_id: Uuid,
    pub to_id: Uuid,
    pub relation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, sqlx::FromRow)]
pub struct SyncTrigger {
    pub memory_id: Uuid,
    pub pattern: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncTechRule {
    pub technology: String,
    #[serde(default)]
    pub version: String,
    pub rule: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct SyncCounts {
    pub memories: usize,
    pub links: usize,
    pub triggers: usize,
    pub tech_rules: usize,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    /// Left out: empty, repeated, or owned by another project or person.
    pub skipped: usize,
    pub links: u64,
    pub triggers: u64,
    pub tech_rules: usize,
}

/// What one file may hold. A gzip of a few kilobytes can unpack to gigabytes,
/// and these come with a `git pull`; the limits are far above a real export.
#[derive(Clone, Copy)]
struct Limits {
    bytes: u64,
    rows: usize,
    /// A memory of the maximum length with every character escaped fits.
    line_bytes: u64,
}

const LIMITS: Limits = Limits {
    bytes: 128 * 1024 * 1024,
    rows: 200_000,
    line_bytes: 1024 * 1024,
};

fn write_jsonl<T: Serialize>(path: &Path, rows: &[T]) -> CoreResult<()> {
    let io = |e: std::io::Error| CoreError::Validation(format!("{}: {e}", path.display()));
    // Default gzip header has mtime 0: same data, same bytes.
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    for row in rows {
        serde_json::to_writer(&mut gz, row)?;
        gz.write_all(b"\n").map_err(io)?;
    }
    write_atomic(path, &gz.finish().map_err(io)?)
}

fn read_jsonl<T: DeserializeOwned>(path: &Path) -> CoreResult<Vec<T>> {
    read_jsonl_within(path, LIMITS)
}

fn read_jsonl_within<T: DeserializeOwned>(path: &Path, limits: Limits) -> CoreResult<Vec<T>> {
    let invalid =
        |e: &dyn std::fmt::Display| CoreError::Validation(format!("{}: {e}", path.display()));
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(invalid(&e)),
    };
    let mut reader = BufReader::new(GzDecoder::new(file));
    let mut rows = Vec::new();
    let mut line = Vec::new();
    let mut total = 0;
    for number in 1_usize.. {
        line.clear();
        let read = (&mut reader)
            .take(limits.line_bytes + 1)
            .read_until(b'\n', &mut line)
            .map_err(|e| invalid(&e))? as u64;
        if read == 0 {
            break;
        }
        total += read;
        if read > limits.line_bytes {
            let limit = limits.line_bytes;
            return Err(invalid(&format!("line {number}: over {limit} bytes")));
        }
        if total > limits.bytes {
            let limit = limits.bytes;
            return Err(invalid(&format!("over {limit} bytes uncompressed")));
        }
        if line.trim_ascii().is_empty() {
            continue;
        }
        if rows.len() == limits.rows {
            return Err(invalid(&format!("over {} rows", limits.rows)));
        }
        rows.push(
            serde_json::from_slice(&line).map_err(|e| invalid(&format!("line {number}: {e}")))?,
        );
    }
    Ok(rows)
}

#[must_use]
pub fn sync_dir(project: &Project) -> PathBuf {
    Path::new(&project.path).join(SYNC_DIR)
}

impl Db {
    /// Writes the project's shareable knowledge under `dir`.
    ///
    /// The database's write lock is held meanwhile, so another process never
    /// mixes its files with these, nor imports half of them.
    ///
    /// # Errors
    ///
    /// Returns an error if the data cannot be read or the files written.
    pub async fn sync_export(&self, project: &Project, dir: &Path) -> CoreResult<SyncCounts> {
        create_dir_inside(Path::new(&project.path), dir)?;
        let mut rules: Vec<SyncTechRule> = self
            .tech_rules_for_project(project.id)
            .await?
            .into_iter()
            .map(|r| SyncTechRule {
                technology: r.technology,
                version: r.version_req.unwrap_or_default(),
                rule: r.rule,
                updated_at: r.updated_at,
            })
            .collect();
        rules.sort_by(|a, b| (&a.technology, &a.version).cmp(&(&b.technology, &b.version)));

        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let memories = shareable_memories(&mut tx, project.id).await?;
        let ids = shared_with_replacement(memories.iter().map(|m| (m.id, m.superseded_by)));
        let expiries: HashMap<Uuid, DateTime<Utc>> =
            sqlx::query_as("SELECT memory_id, expires_at FROM memory_expiry")
                .fetch_all(&mut *tx)
                .await?
                .into_iter()
                .collect();
        let rows: Vec<SyncMemory> = memories
            .into_iter()
            .filter(|m| ids.contains(&m.id))
            .map(|m| SyncMemory {
                expires_at: expiries.get(&m.id).copied(),
                id: m.id,
                kind: m.kind,
                title: m.title,
                content: m.content,
                topic_key: m.topic_key,
                pinned: m.pinned,
                created_at: m.created_at,
                updated_at: m.updated_at,
                superseded_by: m.superseded_by,
            })
            .collect();

        let links: Vec<SyncLink> = sqlx::query_as(
            "SELECT from_id, to_id, relation FROM memory_links ORDER BY from_id, to_id, relation",
        )
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .filter(|l: &SyncLink| ids.contains(&l.from_id) && ids.contains(&l.to_id))
        .collect();
        let triggers: Vec<SyncTrigger> = sqlx::query_as(
            "SELECT memory_id, pattern FROM memory_triggers ORDER BY memory_id, pattern",
        )
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .filter(|t: &SyncTrigger| ids.contains(&t.memory_id))
        .collect();
        write_jsonl(&dir.join(MEMORIES), &rows)?;
        write_jsonl(&dir.join(LINKS), &links)?;
        write_jsonl(&dir.join(TRIGGERS), &triggers)?;
        write_jsonl(&dir.join(TECH_RULES), &rules)?;
        tx.rollback().await?;
        Ok(SyncCounts {
            memories: rows.len(),
            links: links.len(),
            triggers: triggers.len(),
            tech_rules: rules.len(),
        })
    }

    /// Memories in the files under `dir` that an import into `project` would
    /// bring in: exporting over them would lose what somebody else saved.
    ///
    /// # Errors
    ///
    /// Returns an error if a file is malformed or the ids cannot be read.
    pub async fn sync_unseen(&self, project: &Project, dir: &Path) -> CoreResult<usize> {
        let rows: Vec<IncomingRef> = read_jsonl::<SyncMemory>(&dir.join(MEMORIES))?
            .iter()
            .map(|m| IncomingRef {
                id: m.id,
                superseded_by: m.superseded_by,
                expires_at: m.expires_at,
            })
            .collect();
        Ok(self.unseen_memory_ids(project.id, &rows).await?.len())
    }

    /// Merges the files under `dir` into `project`. Running it twice changes
    /// nothing the second time; a local edit newer than the file is kept. All
    /// of it lands in one transaction, so a failure changes nothing.
    ///
    /// # Errors
    ///
    /// Returns an error if a file is malformed or a write fails.
    pub async fn sync_import(&self, project: &Project, dir: &Path) -> CoreResult<ImportReport> {
        // Taken before reading: an export of another process has either written
        // every file or none.
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let memories: Vec<SyncMemory> = read_jsonl(&dir.join(MEMORIES))?;
        let links: Vec<SyncLink> = read_jsonl(&dir.join(LINKS))?;
        let triggers: Vec<SyncTrigger> = read_jsonl(&dir.join(TRIGGERS))?;
        let rules: Vec<SyncTechRule> = read_jsonl(&dir.join(TECH_RULES))?;
        let mut patterns: HashMap<Uuid, Vec<String>> = HashMap::new();
        for t in triggers {
            patterns.entry(t.memory_id).or_default().push(t.pattern);
        }
        let rows: Vec<IncomingMemory> = memories
            .into_iter()
            .map(|m| IncomingMemory {
                triggers: patterns.remove(&m.id).unwrap_or_default(),
                id: m.id,
                kind: m.kind,
                title: m.title,
                content: m.content,
                topic_key: m.topic_key.unwrap_or_default(),
                pinned: m.pinned,
                created_at: m.created_at,
                updated_at: m.updated_at,
                superseded_by: m.superseded_by,
                expires_at: m.expires_at,
            })
            .collect();

        let merged = merge_incoming(&mut tx, project.id, &project.name, &rows).await?;
        let mut report = ImportReport {
            added: merged.added,
            updated: merged.updated,
            unchanged: merged.unchanged,
            skipped: merged.skipped,
            triggers: merged.triggers,
            ..ImportReport::default()
        };
        let now = Utc::now();
        for l in &links {
            let (Some(from), Some(to), Some(relation)) = (
                merged.local_ids.get(&l.from_id),
                merged.local_ids.get(&l.to_id),
                MemoryRelation::parse(&l.relation),
            ) else {
                continue;
            };
            if from == to {
                continue;
            }
            report.links += sqlx::query(
                "INSERT OR IGNORE INTO memory_links (from_id, to_id, relation, created_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .bind(from)
            .bind(to)
            .bind(relation)
            .bind(now)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        }
        for r in rules {
            // One bad rule never costs the memories or the other rules.
            let Ok(rule) = CleanRule::new(&r.technology, Some(&r.version), &r.rule) else {
                report.skipped += 1;
                continue;
            };
            let local: Option<DateTime<Utc>> = sqlx::query_scalar(
                "SELECT updated_at FROM tech_rules WHERE technology = ?1 AND version_req = ?2",
            )
            .bind(&rule.technology)
            .bind(&rule.version_req)
            .fetch_optional(&mut *tx)
            .await?;
            if local.is_some_and(|at| at >= r.updated_at) {
                continue;
            }
            // Dated as in the file: stamped with the import time, it would win
            // over an edit made elsewhere before this import.
            rule.upsert(&mut tx, r.updated_at).await?;
            report.tech_rules += 1;
        }
        tx.commit().await?;
        Ok(report)
    }
}

async fn shareable_memories(
    conn: &mut SqliteConnection,
    project_id: Uuid,
) -> CoreResult<Vec<Memory>> {
    let sql = format!(
        "SELECT {MEMORY_COLUMNS} FROM memories
         WHERE project_id = ?1 AND scope = 'project'
           AND id NOT IN (SELECT memory_id FROM memory_expiry WHERE expires_at <= ?2)
         ORDER BY id"
    );
    Ok(
        sqlx::query_as::<_, Memory>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(Utc::now())
            .fetch_all(conn)
            .await?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_unpacks_past_the_limits_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("rows.jsonl.gz");
        write_jsonl(&path, &[1, 2, 3, 4]).expect("write");
        let read = |bytes, rows, line_bytes| {
            read_jsonl_within::<u8>(
                &path,
                Limits {
                    bytes,
                    rows,
                    line_bytes,
                },
            )
        };
        assert_eq!(read(8, 4, 2).expect("exactly at the limits").len(), 4);
        for (limits, reason) in [
            (read(7, 4, 2), "over 7 bytes uncompressed"),
            (read(8, 3, 2), "over 3 rows"),
            (read(8, 4, 1), "line 1: over 1 bytes"),
        ] {
            let err = limits.expect_err(reason).to_string();
            assert!(err.contains(reason), "{err}");
        }
    }
}
