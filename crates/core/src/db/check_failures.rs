//! The memory that explains a file, for a failing rule.

use crate::db::Db;
use crate::error::CoreResult;
use uuid::Uuid;

impl Db {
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
}
