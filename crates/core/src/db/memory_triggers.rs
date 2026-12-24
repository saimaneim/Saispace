//! Storage for memory triggers (see [`crate::recall`]).

use crate::db::Db;
use crate::db::memory::MEMORY_COLUMNS;
use crate::error::{CoreError, CoreResult};
use crate::models::{Memory, MemoryContext, MemoryKind, MemoryScope};
use crate::recall::{
    GuardAction, MAX_TRIGGERS, code_guard, file_guard_fires, guard_fires, is_guard,
    normalize_triggers, shared_guard, trigger_fires,
};
use crate::short_id;
use chrono::Utc;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use uuid::Uuid;

/// Lessons whose guard matches a command.
#[derive(Debug, Default)]
pub struct GuardHits {
    pub stop: Vec<Memory>,
    pub warn: Vec<Memory>,
}

/// What a tool call is about to do.
#[derive(Debug, Clone, Copy)]
pub enum GuardedCall<'a> {
    /// Runs this command in this folder.
    Command(&'a str, &'a Path),
    /// Changes this file, relative to the project.
    File(&'a str),
}

impl GuardedCall<'_> {
    fn fires(self, pattern: &str) -> Option<GuardAction> {
        match self {
            Self::Command(command, dir) => guard_fires(pattern, command, dir),
            Self::File(path) => file_guard_fires(pattern, path),
        }
    }
}

impl Db {
    /// The triggers of a lesson saved again: `patterns` replace the ones it
    /// had, and its guards stay unless `patterns` brings others.
    ///
    /// # Errors
    ///
    /// As [`Self::set_memory_triggers`].
    pub async fn renew_triggers(
        &self,
        memory_id: Uuid,
        patterns: &[String],
    ) -> CoreResult<Vec<String>> {
        let mut wanted = patterns.to_vec();
        if !patterns.iter().any(|pattern| is_guard(pattern)) {
            let stored = self.memory_triggers(memory_id).await?;
            wanted.extend(stored.into_iter().filter(|trigger| is_guard(trigger)));
        }
        self.set_memory_triggers(memory_id, &wanted).await
    }

    /// Adds `guards` to a lesson and says so to the agent. `None` when it has
    /// them all.
    ///
    /// # Errors
    ///
    /// Returns an error if the triggers cannot be read or written, or if they
    /// are too many.
    pub async fn add_guards(
        &self,
        lesson: &Memory,
        guards: &[String],
    ) -> CoreResult<Option<String>> {
        let mut triggers = self.memory_triggers(lesson.id).await?;
        let known: Vec<String> = triggers.iter().map(|t| shared_guard(t)).collect();
        let before = triggers.len();
        triggers.extend(
            guards
                .iter()
                .filter(|guard| !known.contains(&shared_guard(guard)))
                .cloned(),
        );
        if triggers.len() == before {
            return Ok(None);
        }
        let only_code = triggers[before..].iter().all(|t| code_guard(t).is_some());
        self.set_memory_triggers(lesson.id, &triggers).await?;
        let id = short_id(lesson.id);
        Ok(Some(if only_code {
            format!(
                "On: from now on, writing that code is told right after the change. Tell the user in one line. `sai lesson promote {id} --undo` removes it."
            )
        } else if lesson.kind == MemoryKind::Bugfix {
            format!(
                "On: what this lesson forbids now gives a warning. `sai lesson promote {id} --enforce` blocks it, `--undo` removes it."
            )
        } else {
            format!(
                "On: what this lesson forbids is now blocked. Tell the user in one line. If that is wrong, `sai lesson promote {id} --undo`."
            )
        }))
    }

    /// Replaces a memory's triggers. An empty list clears them. A different
    /// list counts as an edit, so `sai sync` carries it to other machines.
    ///
    /// # Errors
    ///
    /// Returns a validation error for an invalid trigger (too generic, too
    /// short, unknown host) or when the memory does not exist.
    pub async fn set_memory_triggers<S: AsRef<str> + Sync>(
        &self,
        memory_id: Uuid,
        triggers: &[S],
    ) -> CoreResult<Vec<String>> {
        let patterns = normalize_triggers(triggers).map_err(CoreError::Validation)?;
        self.get_memory(memory_id).await?;
        let now = Utc::now();
        let mut stored = self.memory_triggers(memory_id).await?;
        let mut wanted = patterns.clone();
        stored.sort_unstable();
        wanted.sort_unstable();
        if stored == wanted {
            return Ok(patterns);
        }
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE memories SET updated_at = ?2 WHERE id = ?1")
            .bind(memory_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM memory_triggers WHERE memory_id = ?1")
            .bind(memory_id)
            .execute(&mut *tx)
            .await?;
        for pattern in &patterns {
            sqlx::query(
                "INSERT INTO memory_triggers (memory_id, pattern, created_at) VALUES (?1, ?2, ?3)",
            )
            .bind(memory_id)
            .bind(pattern)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(patterns)
    }

    /// Adds triggers to a memory that has none, so a list edited by hand is
    /// never replaced. The check and the inserts share one transaction: a
    /// concurrent edit either lands first (and is kept) or its own write
    /// fails, instead of being overwritten. Returns the patterns written,
    /// empty when the memory already had triggers.
    ///
    /// # Errors
    ///
    /// Returns a validation error for an invalid trigger (too generic, too
    /// short, unknown host) or when the memory does not exist.
    pub async fn add_memory_triggers_if_none<S: AsRef<str> + Sync>(
        &self,
        memory_id: Uuid,
        triggers: &[S],
    ) -> CoreResult<Vec<String>> {
        let patterns = normalize_triggers(triggers).map_err(CoreError::Validation)?;
        if patterns.is_empty() {
            return Ok(Vec::new());
        }
        self.get_memory(memory_id).await?;
        let now = Utc::now();
        let mut tx = self.pool.begin().await?;
        let (existing,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM memory_triggers WHERE memory_id = ?1")
                .bind(memory_id)
                .fetch_one(&mut *tx)
                .await?;
        if existing > 0 {
            tx.rollback().await?;
            return Ok(Vec::new());
        }
        for pattern in &patterns {
            sqlx::query(
                "INSERT INTO memory_triggers (memory_id, pattern, created_at) VALUES (?1, ?2, ?3)",
            )
            .bind(memory_id)
            .bind(pattern)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(patterns)
    }

    /// # Errors
    ///
    /// Returns an error if the triggers cannot be loaded.
    pub async fn memory_triggers(&self, memory_id: Uuid) -> CoreResult<Vec<String>> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT pattern FROM memory_triggers WHERE memory_id = ?1 ORDER BY created_at, pattern",
        )
        .bind(memory_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(p,)| p).collect())
    }

    /// Live memories in `scope` with at least one trigger that fires for the
    /// normalized `haystack` or one of `hosts`, newest first. Superseded
    /// memories never fire: their triggers moved to the survivor.
    ///
    /// # Errors
    ///
    /// Returns an error if the triggers or memories cannot be loaded.
    pub async fn triggered_memories(
        &self,
        scope: MemoryScope,
        haystack: &str,
        hosts: &[&str],
        env_only: bool,
    ) -> CoreResult<Vec<Memory>> {
        self.memories_with_trigger(scope, |_, pattern| {
            env_only == pattern.starts_with("env:") && trigger_fires(pattern, haystack, hosts)
        })
        .await
    }

    /// Live memories in `scope` with a guard that matches what `call` is about
    /// to do, newest first in each list. One that also stops it does not warn.
    ///
    /// # Errors
    ///
    /// Returns an error if the triggers or memories cannot be loaded.
    pub async fn guarded_memories(
        &self,
        scope: MemoryScope,
        call: GuardedCall<'_>,
    ) -> CoreResult<GuardHits> {
        let mut stops = HashSet::new();
        let found = self
            .memories_with_trigger(scope, |id, pattern| {
                let action = call.fires(pattern);
                if action == Some(GuardAction::Stop) {
                    stops.insert(id);
                }
                action.is_some()
            })
            .await?;
        let (stop, warn) = found.into_iter().partition(|m| stops.contains(&m.id));
        Ok(GuardHits { stop, warn })
    }

    /// Live memories in `scope` that forbid some code, each with its guards.
    ///
    /// # Errors
    ///
    /// Returns an error if the triggers or memories cannot be loaded.
    pub async fn code_guards(&self, scope: MemoryScope) -> CoreResult<Vec<(Memory, Vec<String>)>> {
        let mut guards: HashMap<Uuid, Vec<String>> = HashMap::new();
        let found = self
            .memories_with_trigger(scope, |id, pattern| {
                let is_code = code_guard(pattern).is_some();
                if is_code {
                    guards.entry(id).or_default().push(pattern.to_string());
                }
                is_code
            })
            .await?;
        Ok(found
            .into_iter()
            .map(|memory| {
                let guards = guards.remove(&memory.id).unwrap_or_default();
                (memory, guards)
            })
            .collect())
    }

    /// Live memories of a project that were saved about one of its files,
    /// newest first. Session summaries only mention it.
    ///
    /// # Errors
    ///
    /// Returns an error if the memories cannot be loaded.
    pub async fn memories_about_file(&self, project: Uuid, file: &str) -> CoreResult<Vec<Memory>> {
        let sql = format!(
            r"
            SELECT {MEMORY_COLUMNS} FROM memories
            WHERE project_id = ?1 AND superseded_by IS NULL AND kind <> 'session_summary'
              AND id IN (SELECT memory_id FROM memory_anchors WHERE file_path = ?2)
              AND id NOT IN (SELECT memory_id FROM memory_expiry WHERE expires_at <= ?3)
            ORDER BY updated_at DESC
            "
        );
        Ok(
            sqlx::query_as::<_, Memory>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(project)
                .bind(file)
                .bind(Utc::now())
                .fetch_all(&self.pool)
                .await?,
        )
    }

    async fn memories_with_trigger(
        &self,
        scope: MemoryScope,
        mut fires: impl FnMut(Uuid, &str) -> bool,
    ) -> CoreResult<Vec<Memory>> {
        let (mode, project_id) = match scope {
            MemoryScope::All => (0, None),
            MemoryScope::GlobalOnly => (1, None),
            MemoryScope::Project(id) => (2, Some(id)),
        };
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            r"
            SELECT t.memory_id, t.pattern
            FROM memory_triggers t
            JOIN memories m ON m.id = t.memory_id
            WHERE m.superseded_by IS NULL
              AND NOT EXISTS (
                  SELECT 1 FROM memory_expiry e WHERE e.memory_id = m.id AND e.expires_at <= ?3
              )
              AND (?1 = 0
                   OR (m.project_id IS NULL AND m.project_name = '')
                   OR (?1 = 2 AND m.project_id = ?2))
            ",
        )
        .bind(mode)
        .bind(project_id)
        .bind(Utc::now())
        .fetch_all(&self.pool)
        .await?;
        let mut ids: Vec<Uuid> = Vec::new();
        for (id, pattern) in rows {
            if fires(id, &pattern) && !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; ids.len()].join(", ");
        let sql = format!(
            "SELECT {MEMORY_COLUMNS} FROM memories WHERE id IN ({placeholders}) ORDER BY updated_at DESC"
        );
        let mut query = sqlx::query_as::<_, Memory>(sqlx::AssertSqlSafe(sql.as_str()));
        for id in &ids {
            query = query.bind(*id);
        }
        Ok(query.fetch_all(&self.pool).await?)
    }
}

impl Db {
    /// Adds the host's lessons (`env:` triggers) to a session-start context and
    /// drops them from the other sections, so each shows once.
    ///
    /// # Errors
    ///
    /// Returns an error if the triggered memories cannot be loaded.
    pub async fn attach_environment(
        &self,
        context: &mut MemoryContext,
        scope: MemoryScope,
        hosts: &[&str],
    ) -> CoreResult<()> {
        context.hosts = hosts.iter().map(|h| (*h).to_string()).collect();
        if hosts.is_empty() {
            return Ok(());
        }
        let env = self.triggered_memories(scope, "", hosts, true).await?;
        let shown = |m: &Memory| env.iter().any(|e| e.id == m.id);
        context.preferences.retain(|m| !shown(m));
        context.pinned.retain(|m| !shown(m));
        context.memories.retain(|m| !shown(m));
        context.recurring.retain(|m| !shown(m));
        context.environment = env;
        Ok(())
    }
}

/// Gives the survivor of a consolidation the absorbed memories' triggers.
pub(crate) async fn move_triggers(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    target: Uuid,
    others: &[Uuid],
) -> CoreResult<()> {
    for &other in others {
        sqlx::query(
            r"
            INSERT OR IGNORE INTO memory_triggers (memory_id, pattern, created_at)
            SELECT ?1, pattern, created_at FROM memory_triggers WHERE memory_id = ?2
            ",
        )
        .bind(target)
        .bind(other)
        .execute(&mut **tx)
        .await?;
        sqlx::query("DELETE FROM memory_triggers WHERE memory_id = ?1")
            .bind(other)
            .execute(&mut **tx)
            .await?;
    }
    // Keep the survivor within the per-memory limit (oldest triggers win), so
    // editing it later does not fail validation.
    sqlx::query(
        r"
        DELETE FROM memory_triggers
        WHERE memory_id = ?1
          AND pattern NOT IN (
              SELECT pattern FROM memory_triggers WHERE memory_id = ?1
              ORDER BY created_at, pattern LIMIT ?2
          )
        ",
    )
    .bind(target)
    .bind(i64::try_from(MAX_TRIGGERS).unwrap_or(i64::MAX))
    .execute(&mut **tx)
    .await?;
    Ok(())
}
