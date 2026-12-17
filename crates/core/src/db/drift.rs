//! Coherence reviews opened by `.agents/links` drift links: "this input
//! changed, does the target still say the truth?".
//!
//! A drift is kept until the target is updated in the
//! same diff (closed as `updated`) or a human/agent acknowledges that the
//! target is still accurate (`acked`, storing the new hash so a pure refactor
//! never asks twice).

use crate::db::Db;
use crate::error::CoreResult;
use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

/// One coherence review.
#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct Drift {
    pub id: Uuid,
    pub link_id: String,
    pub source_hash: String,
    pub target_ref: String,
    pub status: String,
    pub ack_reason: Option<String>,
    pub updated_at: DateTime<Utc>,
}

const COLUMNS: &str = "id, link_id, source_hash, target_ref, status, ack_reason, updated_at";

impl Db {
    /// The stored state of one link, if it was ever evaluated in this project.
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails.
    pub async fn drift_for(&self, project_id: Uuid, link_id: &str) -> CoreResult<Option<Drift>> {
        let drift = sqlx::query_as::<_, Drift>(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM drifts WHERE project_id = ?1 AND link_id = ?2"
        )))
        .bind(project_id)
        .bind(link_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(drift)
    }

    /// Open (or all) drifts for a project.
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails.
    pub async fn list_drifts(
        &self,
        project_id: Uuid,
        status: Option<&str>,
    ) -> CoreResult<Vec<Drift>> {
        let drifts = if let Some(status) = status {
            sqlx::query_as::<_, Drift>(sqlx::AssertSqlSafe(format!(
                "SELECT {COLUMNS} FROM drifts WHERE project_id = ?1 AND status = ?2 ORDER BY updated_at DESC"
            )))
            .bind(project_id)
            .bind(status)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query_as::<_, Drift>(sqlx::AssertSqlSafe(format!(
                "SELECT {COLUMNS} FROM drifts WHERE project_id = ?1 ORDER BY updated_at DESC"
            )))
            .bind(project_id)
            .fetch_all(&self.pool)
            .await?
        };
        Ok(drifts)
    }

    /// Stores the state of a link (baseline, open, updated or acked).
    ///
    /// # Errors
    ///
    /// Returns an error if the row cannot be written.
    pub async fn save_drift(
        &self,
        project_id: Uuid,
        link_id: &str,
        source_hash: &str,
        target_ref: &str,
        status: &str,
        ack_reason: Option<&str>,
    ) -> CoreResult<()> {
        sqlx::query(
            "INSERT INTO drifts (id, project_id, link_id, source_hash, target_ref, status, ack_reason, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(project_id, link_id) DO UPDATE SET
               source_hash = excluded.source_hash,
               target_ref = excluded.target_ref,
               status = excluded.status,
               ack_reason = excluded.ack_reason,
               updated_at = excluded.updated_at",
        )
        .bind(Uuid::now_v7())
        .bind(project_id)
        .bind(link_id)
        .bind(source_hash)
        .bind(target_ref)
        .bind(status)
        .bind(ack_reason)
        .bind(Utc::now())
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
