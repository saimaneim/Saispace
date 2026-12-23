use crate::db::Db;
use crate::db::validation::text_with_limit;
use crate::error::{CoreError, CoreResult};
use crate::models::{TechRule, UpsertTechRuleInput};
use crate::secret_scrub::scrub;
use chrono::{DateTime, Utc};
use sqlx::SqliteConnection;
use uuid::Uuid;

pub const MAX_TECHNOLOGY_CHARS: usize = 100;
pub const MAX_VERSION_CHARS: usize = 40;
pub const MAX_RULE_CHARS: usize = 500;

const RULE_COLUMNS: &str =
    "id, technology, NULLIF(version_req, '') AS version_req, rule, created_at, updated_at";

/// A rule as it is stored: trimmed, within the limits and without credentials.
pub(crate) struct CleanRule {
    pub technology: String,
    /// Empty when the rule holds for every version.
    pub version_req: String,
    pub rule: String,
}

impl CleanRule {
    pub(crate) fn new(technology: &str, version: Option<&str>, rule: &str) -> CoreResult<Self> {
        let version_req = match version.map(str::trim) {
            None | Some("") => String::new(),
            Some(version) => text_with_limit("version", version, MAX_VERSION_CHARS)?,
        };
        Ok(Self {
            technology: text_with_limit("technology", technology, MAX_TECHNOLOGY_CHARS)?
                .to_lowercase(),
            version_req,
            rule: text_with_limit("rule", &scrub(rule).0, MAX_RULE_CHARS)?,
        })
    }

    pub(crate) async fn upsert(
        &self,
        conn: &mut SqliteConnection,
        updated_at: DateTime<Utc>,
    ) -> CoreResult<TechRule> {
        let sql = format!(
            r"
            INSERT INTO tech_rules (id, technology, version_req, rule, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?5)
            ON CONFLICT (technology, version_req)
            DO UPDATE SET rule = excluded.rule, updated_at = excluded.updated_at
            RETURNING {RULE_COLUMNS}
            "
        );
        Ok(
            sqlx::query_as::<_, TechRule>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(Uuid::now_v7())
                .bind(&self.technology)
                .bind(&self.version_req)
                .bind(&self.rule)
                .bind(updated_at)
                .fetch_one(conn)
                .await?,
        )
    }

    /// Stores a rule that came with the project's repository, unless the
    /// project already has a newer one. Dated as in the file: stamped with the
    /// import time, it would win over an edit made elsewhere before it.
    pub(crate) async fn upsert_shared(
        &self,
        conn: &mut SqliteConnection,
        project_id: Uuid,
        updated_at: DateTime<Utc>,
    ) -> CoreResult<bool> {
        let own: Option<DateTime<Utc>> = sqlx::query_scalar(
            "SELECT updated_at FROM tech_rules WHERE technology = ?1 AND version_req = ?2",
        )
        .bind(&self.technology)
        .bind(&self.version_req)
        .fetch_optional(&mut *conn)
        .await?;
        if own.is_some_and(|at| at >= updated_at) {
            return Ok(false);
        }
        let written = sqlx::query(
            r"
            INSERT INTO shared_tech_rules
                (id, project_id, technology, version_req, rule, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
            ON CONFLICT (project_id, technology, version_req)
            DO UPDATE SET rule = excluded.rule, updated_at = excluded.updated_at
            WHERE excluded.updated_at > shared_tech_rules.updated_at
            ",
        )
        .bind(Uuid::now_v7())
        .bind(project_id)
        .bind(&self.technology)
        .bind(&self.version_req)
        .bind(&self.rule)
        .bind(updated_at)
        .execute(conn)
        .await?
        .rows_affected();
        Ok(written > 0)
    }
}

impl Db {
    /// # Errors
    ///
    /// Returns an error if the input is invalid or the rule cannot be stored.
    pub async fn upsert_tech_rule(&self, input: UpsertTechRuleInput) -> CoreResult<TechRule> {
        let rule = CleanRule::new(&input.technology, input.version.as_deref(), &input.rule)?;
        rule.upsert(&mut *self.pool.acquire().await?, Utc::now())
            .await
    }

    /// # Errors
    ///
    /// Returns an error if the rules cannot be loaded.
    pub async fn list_tech_rules(&self, technology: Option<&str>) -> CoreResult<Vec<TechRule>> {
        let filter = technology.map(|t| t.trim().to_lowercase());
        let sql = format!(
            r"
            SELECT {RULE_COLUMNS}
            FROM tech_rules
            WHERE (?1 IS NULL OR technology = ?1)
            ORDER BY technology, version_req
            "
        );
        let rules = sqlx::query_as::<_, TechRule>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(filter)
            .fetch_all(&self.pool)
            .await?;
        Ok(rules)
    }

    /// # Errors
    ///
    /// Returns an error if the rule does not exist or the delete fails.
    pub async fn delete_tech_rule(&self, id: Uuid) -> CoreResult<()> {
        let mut deleted = 0;
        for sql in [
            "DELETE FROM tech_rules WHERE id = ?1",
            "DELETE FROM shared_tech_rules WHERE id = ?1",
        ] {
            deleted += sqlx::query(sql)
                .bind(id)
                .execute(&self.pool)
                .await?
                .rows_affected();
        }
        if deleted == 0 {
            return Err(CoreError::NotFound {
                entity: "tech_rule",
                id,
            });
        }
        Ok(())
    }

    /// The user's rules and the ones the project's repository brought, for the
    /// project's stack. When both have one for the same technology and
    /// version, the newest holds.
    ///
    /// # Errors
    ///
    /// Returns an error if the stack or its rules cannot be loaded.
    pub async fn tech_rules_for_project(&self, project_id: Uuid) -> CoreResult<Vec<TechRule>> {
        let stack = self.list_technologies(project_id).await?;
        let sql = format!(
            r"
            SELECT {RULE_COLUMNS} FROM shared_tech_rules WHERE project_id = ?1
            UNION ALL
            SELECT {RULE_COLUMNS} FROM tech_rules
            ORDER BY technology, version_req, updated_at DESC
            "
        );
        let mut rules = sqlx::query_as::<_, TechRule>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .fetch_all(&self.pool)
            .await?;
        rules.dedup_by(|a, b| a.technology == b.technology && a.version_req == b.version_req);
        rules.retain(|r| r.matches(&stack));
        Ok(rules)
    }
}
