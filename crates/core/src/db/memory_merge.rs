//! The merge behind `sai sync import` and `sai sync import-jsonl`: rows that
//! come from a file in the repository join the project's memories.
//!
//! A file is written by someone else's machine, so its rows go through the
//! same doors as a local save: secrets are redacted, texts are capped and
//! triggers validated. A row never touches another project or a personal
//! memory, and a local edit newer than the file is kept.

use crate::db::Db;
use crate::db::import::clean_text;
use crate::db::memory::{MAX_MEMORY_CONTENT_CHARS, MAX_MEMORY_TITLE_CHARS};
use crate::db::validation::one_line;
use crate::error::CoreResult;
use crate::models::{MemoryKind, Visibility};
use crate::recall::{MAX_TRIGGERS, is_guard, normalize_triggers, shared_guard, warning_guard};
use crate::secret_scrub::has_known_token;
use chrono::{DateTime, Utc};
use sqlx::SqliteConnection;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Replacement chains longer than this are treated as a loop.
const MAX_CHAIN: usize = 64;
const ID_BATCH: usize = 500;

/// One memory as a shared file carries it.
#[derive(Debug, Clone)]
pub(crate) struct IncomingMemory {
    pub id: Uuid,
    pub kind: MemoryKind,
    pub title: String,
    pub content: String,
    pub topic_key: String,
    pub pinned: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub superseded_by: Option<Uuid>,
    pub expires_at: Option<DateTime<Utc>>,
    pub triggers: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Merged {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    /// Rows left out: empty, repeated, or owned by another project or person.
    pub skipped: usize,
    pub triggers: u64,
    /// Of the triggers, command guards.
    pub guards: u64,
    /// Id in the file -> id here (they differ when matched by topic).
    pub local_ids: HashMap<Uuid, Uuid>,
}

/// What decides whether a row of a shared file would be brought in.
#[derive(Debug, Clone, Copy)]
pub(crate) struct IncomingRef {
    pub id: Uuid,
    pub superseded_by: Option<Uuid>,
    pub expires_at: Option<DateTime<Utc>>,
}

impl From<&IncomingMemory> for IncomingRef {
    fn from(row: &IncomingMemory) -> Self {
        Self {
            id: row.id,
            superseded_by: row.superseded_by,
            expires_at: row.expires_at,
        }
    }
}

/// Of `(id, superseded_by)` rows, the ids whose whole chain of replacements is
/// there too. A memory whose replacement stays home (personal, expired) is
/// outdated for everybody else, and naming the replacement would leak it.
pub(crate) fn shared_with_replacement(
    rows: impl Iterator<Item = (Uuid, Option<Uuid>)>,
) -> HashSet<Uuid> {
    let mut kept: HashMap<Uuid, Option<Uuid>> = rows.collect();
    loop {
        let orphans: Vec<Uuid> = kept
            .iter()
            .filter(|(_, target)| target.is_some_and(|t| !kept.contains_key(&t)))
            .map(|(id, _)| *id)
            .collect();
        if orphans.is_empty() {
            return kept.into_keys().collect();
        }
        for id in orphans {
            kept.remove(&id);
        }
    }
}

pub(crate) type Tx<'t> = sqlx::Transaction<'t, sqlx::Sqlite>;

#[derive(sqlx::FromRow)]
struct LocalRow {
    id: Uuid,
    project_id: Option<Uuid>,
    scope: Visibility,
    updated_at: DateTime<Utc>,
}

async fn row_by_id(conn: &mut SqliteConnection, id: Uuid) -> CoreResult<Option<LocalRow>> {
    Ok(
        sqlx::query_as("SELECT id, project_id, scope, updated_at FROM memories WHERE id = ?1")
            .bind(id)
            .fetch_optional(conn)
            .await?,
    )
}

async fn is_in_project(
    conn: &mut SqliteConnection,
    id: Uuid,
    project_id: Uuid,
) -> CoreResult<bool> {
    Ok(row_by_id(conn, id)
        .await?
        .is_some_and(|row| row.project_id == Some(project_id)))
}

/// Rows new to this machine that an import does not bring in: facts already
/// expired, and memories whose replacement was not shared, which would show
/// outdated knowledge as current.
async fn left_out(
    conn: &mut SqliteConnection,
    project_id: Uuid,
    rows: &[IncomingRef],
) -> CoreResult<HashSet<Uuid>> {
    let now = Utc::now();
    let in_file: HashSet<Uuid> = rows.iter().map(|row| row.id).collect();
    let mut left_out = HashSet::new();
    let mut replaced = Vec::new();
    for row in rows {
        let target = row.superseded_by.filter(|target| *target != row.id);
        let expired = row.expires_at.is_some_and(|at| at <= now);
        if (!expired && target.is_none()) || row_by_id(conn, row.id).await?.is_some() {
            continue;
        }
        if expired {
            left_out.insert(row.id);
        } else if let Some(target) = target
            && !is_in_project(conn, target, project_id).await?
        {
            replaced.push((row.id, target));
        }
    }
    // Leaving one out can leave out the memories it replaced.
    loop {
        let before = left_out.len();
        for (id, target) in &replaced {
            if !in_file.contains(target) || left_out.contains(target) {
                left_out.insert(*id);
            }
        }
        if left_out.len() == before {
            return Ok(left_out);
        }
    }
}

async fn topic_owner_row(
    tx: &mut Tx<'_>,
    project_id: Uuid,
    topic: &str,
) -> CoreResult<Option<LocalRow>> {
    if topic.is_empty() {
        return Ok(None);
    }
    Ok(sqlx::query_as(
        "SELECT id, project_id, scope, updated_at FROM memories
         WHERE project_id = ?1 AND topic_key = ?2 AND superseded_by IS NULL",
    )
    .bind(project_id)
    .bind(topic)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn insert(
    tx: &mut Tx<'_>,
    project_id: Uuid,
    project_name: &str,
    row: &IncomingMemory,
    topic: &str,
) -> CoreResult<()> {
    sqlx::query(
        "INSERT INTO memories (id, project_id, project_name, kind, title, content, topic_key,
                pinned, created_at, updated_at, scope)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'project')",
    )
    .bind(row.id)
    .bind(project_id)
    .bind(project_name)
    .bind(row.kind)
    .bind(&row.title)
    .bind(&row.content)
    .bind(topic)
    .bind(row.pinned)
    .bind(row.created_at)
    .bind(row.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// `topic` `None` keeps the stored one: another memory owns the incoming one.
async fn overwrite(
    tx: &mut Tx<'_>,
    id: Uuid,
    row: &IncomingMemory,
    topic: Option<&str>,
) -> CoreResult<()> {
    sqlx::query(
        "UPDATE memories SET kind = ?2, title = ?3, content = ?4, pinned = ?5, updated_at = ?6,
                topic_key = COALESCE(?7, topic_key)
         WHERE id = ?1",
    )
    .bind(id)
    .bind(row.kind)
    .bind(&row.title)
    .bind(&row.content)
    .bind(row.pinned)
    .bind(row.updated_at)
    .bind(topic)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Triggers and expiry of a row that was just written. A command guard only
/// warns until somebody here makes it stop commands: the file may come from
/// anyone who can push to the repository.
async fn write_details(
    tx: &mut Tx<'_>,
    id: Uuid,
    row: &IncomingMemory,
    merged: &mut Merged,
) -> CoreResult<()> {
    sqlx::query("DELETE FROM memory_expiry WHERE memory_id = ?1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    if let Some(at) = row.expires_at {
        sqlx::query("INSERT INTO memory_expiry (memory_id, expires_at) VALUES (?1, ?2)")
            .bind(id)
            .bind(at)
            .execute(&mut **tx)
            .await?;
    }
    let stored: Vec<String> =
        sqlx::query_scalar("SELECT pattern FROM memory_triggers WHERE memory_id = ?1")
            .bind(id)
            .fetch_all(&mut **tx)
            .await?;
    let now = Utc::now();
    let mut room = MAX_TRIGGERS.saturating_sub(stored.len());
    for raw in &row.triggers {
        // One bad trigger never costs the memory or its other triggers.
        let Ok(patterns) = normalize_triggers(std::slice::from_ref(raw)) else {
            continue;
        };
        for pattern in patterns {
            let pattern = warning_guard(&pattern);
            if room == 0 || stored.contains(&pattern) || stored.contains(&shared_guard(&pattern)) {
                continue;
            }
            let added = sqlx::query(
                "INSERT OR IGNORE INTO memory_triggers (memory_id, pattern, created_at)
                 VALUES (?1, ?2, ?3)",
            )
            .bind(id)
            .bind(&pattern)
            .bind(now)
            .execute(&mut **tx)
            .await?
            .rows_affected();
            merged.triggers += added;
            if is_guard(&pattern) {
                merged.guards += added;
            }
            room -= 1;
        }
    }
    Ok(())
}

/// Whether archiving `from` into `to` would leave a loop with no live memory.
async fn closes_loop(tx: &mut Tx<'_>, from: Uuid, to: Uuid) -> CoreResult<bool> {
    let mut current = to;
    for _ in 0..MAX_CHAIN {
        if current == from {
            return Ok(true);
        }
        let next: Option<Option<Uuid>> =
            sqlx::query_scalar("SELECT superseded_by FROM memories WHERE id = ?1")
                .bind(current)
                .fetch_optional(&mut **tx)
                .await?;
        match next.flatten() {
            Some(id) => current = id,
            None => return Ok(false),
        }
    }
    Ok(true)
}

fn cleaned(row: &IncomingMemory) -> Option<IncomingMemory> {
    let title = clean_text(&one_line(&row.title), MAX_MEMORY_TITLE_CHARS).0;
    let content = clean_text(&row.content, MAX_MEMORY_CONTENT_CHARS).0;
    // A topic is matched verbatim: redacting it would break it, so one that
    // carries a token is dropped. `normalize_triggers` does it for triggers.
    let topic_key = Some(row.topic_key.clone())
        .filter(|topic| !has_known_token(topic))
        .unwrap_or_default();
    (!title.is_empty() && !content.is_empty()).then(|| IncomingMemory {
        title,
        content,
        topic_key,
        ..row.clone()
    })
}

/// Archives each replaced memory into its replacement and gives it back the
/// topic it let go of.
async fn archive_replaced(
    tx: &mut Tx<'_>,
    archived: &[(&IncomingMemory, Uuid)],
    local_ids: &HashMap<Uuid, Uuid>,
) -> CoreResult<()> {
    for &(row, target) in archived {
        let Some(&id) = local_ids.get(&row.id) else {
            continue;
        };
        let target = local_ids.get(&target).copied().unwrap_or(target);
        let present = row_by_id(tx, target).await?.is_some();
        if present && !closes_loop(tx, id, target).await? {
            sqlx::query(
                "UPDATE memories SET superseded_by = ?2, superseded_at = ?3
                 WHERE id = ?1 AND superseded_by IS NULL AND updated_at <= ?3",
            )
            .bind(id)
            .bind(target)
            .bind(row.updated_at)
            .execute(&mut **tx)
            .await?;
        }
        sqlx::query(
            "UPDATE OR IGNORE memories SET topic_key = ?2 WHERE id = ?1 AND topic_key = ''",
        )
        .bind(id)
        .bind(&row.topic_key)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Merges `rows` into the project inside `tx`, newest `updated_at` wins.
pub(crate) async fn merge_incoming(
    tx: &mut Tx<'_>,
    project_id: Uuid,
    project_name: &str,
    rows: &[IncomingMemory],
) -> CoreResult<Merged> {
    let mut merged = Merged::default();
    let mut seen = HashSet::new();
    let mut accepted = Vec::with_capacity(rows.len());
    for row in rows {
        match cleaned(row).filter(|_| seen.insert(row.id)) {
            Some(row) => accepted.push(row),
            None => merged.skipped += 1,
        }
    }

    let refs: Vec<IncomingRef> = accepted.iter().map(IncomingRef::from).collect();
    let left_out = left_out(tx, project_id, &refs).await?;
    merged.skipped += left_out.len();

    // A memory the file archives lets go of its topic first: its replacement
    // usually holds the same one and must not be mistaken for it.
    let mut archived = Vec::new();
    for row in accepted.iter().filter(|row| !left_out.contains(&row.id)) {
        let Some(target) = row.superseded_by.filter(|t| *t != row.id) else {
            continue;
        };
        let coming = seen.contains(&target) && !left_out.contains(&target);
        if !coming && !is_in_project(tx, target, project_id).await? {
            continue;
        }
        sqlx::query(
            "UPDATE memories SET topic_key = ''
             WHERE id = ?1 AND project_id = ?2 AND scope = 'project'
               AND superseded_by IS NULL AND updated_at <= ?3",
        )
        .bind(row.id)
        .bind(project_id)
        .bind(row.updated_at)
        .execute(&mut **tx)
        .await?;
        archived.push((row, target));
    }
    let is_archived = |id: Uuid| archived.iter().any(|(row, _)| row.id == id);

    for row in accepted.iter().filter(|row| !left_out.contains(&row.id)) {
        let topic = if is_archived(row.id) {
            ""
        } else {
            row.topic_key.as_str()
        };
        let by_id = row_by_id(tx, row.id).await?;
        let owner = topic_owner_row(tx, project_id, topic).await?;
        let shared = |local: &LocalRow| {
            local.project_id == Some(project_id) && local.scope == Visibility::Project
        };
        let (local, topic) = match (by_id, owner) {
            (Some(local), owner) => {
                let free = owner.is_none_or(|o| o.id == local.id);
                (local, free.then_some(topic))
            }
            (None, Some(owner)) if shared(&owner) => (owner, None),
            (None, owner) => {
                let topic = if owner.is_some() { "" } else { topic };
                insert(tx, project_id, project_name, row, topic).await?;
                write_details(tx, row.id, row, &mut merged).await?;
                merged.local_ids.insert(row.id, row.id);
                merged.added += 1;
                continue;
            }
        };
        if !shared(&local) {
            merged.skipped += 1;
            continue;
        }
        merged.local_ids.insert(row.id, local.id);
        if local.updated_at >= row.updated_at {
            merged.unchanged += 1;
            continue;
        }
        overwrite(tx, local.id, row, topic).await?;
        write_details(tx, local.id, row, &mut merged).await?;
        merged.updated += 1;
    }

    archive_replaced(tx, &archived, &merged.local_ids).await?;
    Ok(merged)
}

impl Db {
    /// Ids of the rows this database has never seen, neither stored nor
    /// deleted here, and that an import would bring in. A shared file that
    /// holds some was not imported yet, so writing over it would lose what
    /// somebody else saved.
    ///
    /// # Errors
    ///
    /// Returns an error if the ids cannot be read.
    pub(crate) async fn unseen_memory_ids(
        &self,
        project_id: Uuid,
        rows: &[IncomingRef],
    ) -> CoreResult<Vec<Uuid>> {
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let mut known: HashSet<Uuid> = HashSet::new();
        for batch in ids.chunks(ID_BATCH) {
            for (prefix, suffix) in [
                ("SELECT id FROM memories WHERE id IN (", ")"),
                (
                    "SELECT entity_id FROM activity_events WHERE entity_id IN (",
                    ") AND entity = 'memory' AND action = 'delete'",
                ),
            ] {
                let mut query = sqlx::QueryBuilder::<sqlx::Sqlite>::new(prefix);
                let mut separated = query.separated(", ");
                for id in batch {
                    separated.push_bind(*id);
                }
                separated.push_unseparated(suffix);
                known.extend(
                    query
                        .build_query_scalar::<Uuid>()
                        .fetch_all(self.pool())
                        .await?,
                );
            }
        }
        let left_out = left_out(&mut *self.pool.acquire().await?, project_id, rows).await?;
        Ok(ids
            .into_iter()
            .filter(|id| !known.contains(id) && !left_out.contains(id))
            .collect())
    }
}
