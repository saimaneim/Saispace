//! Traces of failing `.agents/checks` rules: enough to see a rule that keeps
//! firing, deduplicated per file, and to surface the memory that explains it.

use crate::db::Db;
use crate::error::CoreResult;
use chrono::Utc;
use uuid::Uuid;

/// One recorded failure row.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CheckFailure {
    pub check_id: String,
    pub file_path: String,
    pub failures: i64,
    pub last_seen: String,
}

impl Db {
    /// Counts the findings by rule and file. Repeat runs add up, so a rule
    /// that keeps failing stands out without storing every occurrence.
    ///
    /// # Errors
    ///
    /// Returns an error if the counts cannot be stored.
    pub async fn record_check_failures(&self, findings: &[(String, String)]) -> CoreResult<()> {
        let now = Utc::now();
        let mut tx = self.pool.begin().await?;
        for (check_id, file_path) in findings {
            sqlx::query(
                "INSERT INTO check_failures (check_id, file_path, failures, first_seen, last_seen)
                 VALUES (?1, ?2, 1, ?3, ?3)
                 ON CONFLICT(check_id, file_path) DO UPDATE SET
                   failures = check_failures.failures + 1,
                   last_seen = excluded.last_seen",
            )
            .bind(check_id)
            .bind(file_path)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Active memories about a symbol: the ones anchored to its file first,
    /// then the ones that name it. A short plain word (`run`) is too common
    /// to search by name.
    ///
    /// # Errors
    ///
    /// Returns an error if the memories cannot be read.
    pub async fn memories_about_symbol(
        &self,
        repo_root: &std::path::Path,
        file_path: &str,
        symbol: &str,
    ) -> CoreResult<Vec<(Uuid, String)>> {
        let project = self.find_project_for_path(repo_root).await?;
        let distinctive = symbol.len() >= 6
            && (symbol.contains('_') || symbol.chars().skip(1).any(char::is_uppercase));
        Ok(sqlx::query_as(
            "SELECT m.id, m.title,
                    EXISTS (SELECT 1 FROM memory_anchors a
                            WHERE a.memory_id = m.id AND a.file_path = ?1 AND a.repo_root = ?2
                              AND a.origin <> 'backfill')
                    OR EXISTS (SELECT 1 FROM symbol_anchors sa
                               JOIN symbols s ON s.id = sa.symbol_id
                               WHERE sa.memory_id = m.id AND s.file_path = ?1
                                 AND s.repo_root = ?2) AS anchored,
                    ?3 <> '' AND instr(m.title || ' ' || m.content, ?3) > 0
                    AND (m.project_id IS NULL OR m.project_id = ?4) AS named
             FROM memories m
             WHERE m.superseded_by IS NULL
               AND (anchored OR named)
               AND NOT EXISTS (SELECT 1 FROM memory_expiry e
                               WHERE e.memory_id = m.id
                                 AND julianday(e.expires_at) <= julianday('now'))
             ORDER BY anchored DESC, named DESC, m.updated_at DESC
             LIMIT 5",
        )
        .bind(file_path)
        .bind(crate::db::memory_anchors::root_key(repo_root))
        .bind(if distinctive { symbol } else { "" })
        .bind(project.map(|project| project.id))
        .fetch_all(self.pool())
        .await?
        .into_iter()
        .map(|(id, title, _, _): (Uuid, String, bool, bool)| (id, title))
        .collect())
    }

    /// The memory anchored to `file_path` that best explains a failure there.
    ///
    /// # Errors
    ///
    /// Returns an error if the memory cannot be read.
    pub async fn memory_for_file(
        &self,
        repo_root: &std::path::Path,
        file_path: &str,
    ) -> CoreResult<Option<String>> {
        // Anchors are repository-relative: two repos can name the same file.
        let root = crate::db::memory_anchors::root_key(repo_root);
        let rows: Vec<(String, Uuid, i64, i64, i64)> = sqlx::query_as(
            "SELECT m.title, m.id,
                    EXISTS (SELECT 1 FROM memory_anchors a
                            WHERE a.memory_id = m.id AND a.file_path = ?1
                              AND a.repo_root = ?2
                              AND a.origin <> 'backfill') AS file_match,
                    EXISTS (SELECT 1 FROM memory_anchors a
                            WHERE a.memory_id = m.id AND a.file_path = ?1
                              AND a.repo_root = ?2
                              AND a.origin = 'backfill') AS backfill_match,
                    EXISTS (SELECT 1 FROM symbol_anchors sa
                            JOIN symbols s ON s.id = sa.symbol_id
                            WHERE sa.memory_id = m.id AND s.file_path = ?1
                              AND s.repo_root = ?2) AS symbol_match
             FROM memories m
             WHERE m.superseded_by IS NULL
               AND NOT EXISTS (SELECT 1 FROM memory_expiry e
                               WHERE e.memory_id = m.id
                                 AND julianday(e.expires_at) <= julianday('now'))
               AND (
                 EXISTS (SELECT 1 FROM memory_anchors a
                         WHERE a.memory_id = m.id AND a.file_path = ?1
                           AND a.repo_root = ?2)
                 OR EXISTS (SELECT 1 FROM symbol_anchors sa
                            JOIN symbols s ON s.id = sa.symbol_id
                            WHERE sa.memory_id = m.id AND s.file_path = ?1
                              AND s.repo_root = ?2)
               )
             ORDER BY file_match DESC, m.updated_at DESC",
        )
        .bind(file_path)
        .bind(&root)
        .fetch_all(self.pool())
        .await?;
        let mut orphaned = None;
        let mut backfill = None;
        for (title, memory_id, file_match, backfill_match, symbol_match) in rows {
            // The candidate query and the status read are separate: a memory
            // superseded in between must not explain the finding.
            let active: Option<bool> =
                sqlx::query_scalar("SELECT superseded_by IS NULL FROM memories WHERE id = ?1")
                    .bind(memory_id)
                    .fetch_optional(self.pool())
                    .await?;
            if active != Some(true) {
                continue;
            }
            if file_match != 0 {
                return Ok(Some(title));
            }
            // A symbol row survives its deletion until the next index: only a
            // live orphaned verdict proves the explanation is gone. This
            // evaluates every anchor of the candidate memory, including other
            // checkouts, before filtering for this file; the reader bounds and
            // caches each read. Keep the correctness check and profile before
            // narrowing it with a per-file query.
            let statuses = self.symbol_anchor_status(memory_id).await?;
            // The status read is a separate snapshot from the candidate query:
            // a memory superseded in between must not explain the finding.
            let active: Option<bool> =
                sqlx::query_scalar("SELECT superseded_by IS NULL FROM memories WHERE id = ?1")
                    .bind(memory_id)
                    .fetch_optional(self.pool())
                    .await?;
            if active != Some(true) {
                continue;
            }
            if statuses.iter().any(|status| {
                status.repo_root == root
                    && status.file_path == file_path
                    && status.verdict != "orphaned"
            }) {
                return Ok(Some(title));
            }
            // A promoted symbol that is now orphaned keeps no backfill row;
            // hold it as a fallback so a live symbol still wins.
            if symbol_match != 0 && orphaned.is_none() {
                orphaned = Some(title.clone());
            }
            // Status keeps a backfill row when its symbol is confirmed gone;
            // the file title is the only explanation left for that memory.
            if backfill_match != 0 && backfill.is_none() {
                backfill = Some(title);
            }
        }
        Ok(orphaned.or(backfill))
    }

    /// The rules that fail most often, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error if the counts cannot be read.
    pub async fn frequent_check_failures(&self, limit: i64) -> CoreResult<Vec<CheckFailure>> {
        let rows: Vec<(String, String, i64, String)> = sqlx::query_as(
            "SELECT check_id, file_path, failures, last_seen FROM check_failures
             ORDER BY failures DESC, last_seen DESC LIMIT ?1",
        )
        .bind(limit)
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|(check_id, file_path, failures, last_seen)| CheckFailure {
                check_id,
                file_path,
                failures,
                last_seen,
            })
            .collect())
    }
}
