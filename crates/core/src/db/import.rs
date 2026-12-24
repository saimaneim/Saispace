//! Imports an engram database into saispace memory. The source is opened
//! read-only and never written; re-running the import is a no-op.

use crate::db::Db;
use crate::db::memory::{MAX_MEMORY_CONTENT_CHARS, MAX_MEMORY_TITLE_CHARS};
use crate::db::validation::one_line;
use crate::error::{CoreError, CoreResult};
use crate::models::{MemoryKind, SaveMemoryInput};
use crate::paths::project_key;
use crate::secret_scrub::{has_credential_assignment, scrub};
use crate::topic_key::normalize_topic_key;
use chrono::{DateTime, NaiveDateTime, Utc};
use serde::Serialize;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, Clone, Default)]
pub struct EngramImportOptions {
    /// Only rows whose engram project matches this name (case-insensitive).
    pub project: Option<String>,
    /// Compute the report without writing anything to saispace.
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ImportReport {
    pub dry_run: bool,
    pub read: usize,
    pub imported: usize,
    /// Already in saispace with the same content.
    pub omitted: usize,
    /// Secrets redacted in the imported memories.
    pub redacted: usize,
    pub linked_to_projects: usize,
    pub skipped: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct Observation {
    id: i64,
    kind: Option<String>,
    title: Option<String>,
    content: Option<String>,
    session_id: Option<String>,
    project: Option<String>,
    scope: Option<String>,
    topic_key: Option<String>,
    created_at: Option<String>,
    updated_at: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Session {
    id: String,
    project: Option<String>,
    summary: String,
    started_at: Option<String>,
    ended_at: Option<String>,
}

/// One source row ready to become a saispace memory.
pub(crate) struct Candidate {
    pub(crate) source: String,
    pub(crate) kind: MemoryKind,
    pub(crate) title: String,
    pub(crate) content: String,
    pub(crate) project: Option<String>,
    pub(crate) topic_key: String,
    pub(crate) created_at: Option<DateTime<Utc>>,
    /// `None` when the source has no usable date: such a row never replaces one
    /// already in saispace.
    pub(crate) updated_at: Option<DateTime<Utc>>,
    /// Recall triggers set after the memory is stored (error signatures).
    pub(crate) triggers: Vec<String>,
}

pub(crate) fn parse_time(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|t| t.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            // engram writes "2026-11-19 20:53:03" and "2026-11-19 20:53:03.723582085"
            ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f"]
                .into_iter()
                .find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok())
                .map(|t| t.and_utc())
        })
}

pub(crate) fn parse_optional_time(raw: Option<&str>) -> Option<DateTime<Utc>> {
    raw.and_then(parse_time)
}

fn kind_name(kind: MemoryKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

pub(crate) fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Scrubs, trims and caps `text` exactly as it will be stored.
pub(crate) fn clean_text(text: &str, max_chars: usize) -> (String, usize) {
    let (scrubbed, redactions) = scrub(text);
    let capped: String = scrubbed.trim().chars().take(max_chars).collect();
    (capped.trim().to_string(), redactions)
}

pub(crate) async fn table_columns(source: &SqlitePool, table: &str) -> CoreResult<HashSet<String>> {
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?1)")
        .bind(table)
        .fetch_all(source)
        .await?;
    Ok(names.into_iter().collect())
}

/// `column` when the table has it, `NULL AS column` otherwise.
pub(crate) fn column_or_null(columns: &HashSet<String>, column: &str, alias: &str) -> String {
    if columns.contains(column) {
        format!("{column} AS {alias}")
    } else {
        format!("NULL AS {alias}")
    }
}

async fn read_observations(
    source: &SqlitePool,
    skipped: &mut Vec<String>,
) -> CoreResult<Vec<Observation>> {
    let columns = table_columns(source, "observations").await?;
    if columns.is_empty() {
        skipped.push("no observations table".to_string());
        return Ok(Vec::new());
    }
    if let Some(missing) = ["id", "type", "title", "content"]
        .into_iter()
        .find(|c| !columns.contains(*c))
    {
        skipped.push(format!("observations has no {missing} column"));
        return Ok(Vec::new());
    }
    let optional = [
        "session_id",
        "project",
        "scope",
        "topic_key",
        "created_at",
        "updated_at",
    ]
    .map(|c| column_or_null(&columns, c, c))
    .join(", ");
    let live = if columns.contains("deleted_at") {
        "WHERE deleted_at IS NULL"
    } else {
        ""
    };
    let sql = format!(
        "SELECT id, type AS kind, title, content, {optional} FROM observations {live} ORDER BY id"
    );
    Ok(
        sqlx::query_as::<_, Observation>(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(source)
            .await?,
    )
}

async fn read_sessions(source: &SqlitePool) -> CoreResult<Vec<Session>> {
    let columns = table_columns(source, "sessions").await?;
    if !columns.contains("id") || !columns.contains("summary") {
        return Ok(Vec::new());
    }
    let optional = ["project", "started_at", "ended_at"]
        .map(|c| column_or_null(&columns, c, c))
        .join(", ");
    let sql = format!(
        "SELECT CAST(id AS TEXT) AS id, summary, {optional} FROM sessions
         WHERE summary IS NOT NULL AND trim(summary) <> '' ORDER BY id"
    );
    Ok(
        sqlx::query_as::<_, Session>(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(source)
            .await?,
    )
}

/// Sessions whose summary engram also saved as a `session_summary`
/// observation: importing both would duplicate it.
fn summarized_sessions(observations: &[Observation]) -> HashSet<String> {
    observations
        .iter()
        .filter(|o| o.kind.as_deref() == Some("session_summary"))
        .filter(|o| {
            let filled =
                |text: &Option<String>| text.as_deref().is_some_and(|t| !t.trim().is_empty());
            filled(&o.title) && filled(&o.content)
        })
        .filter_map(|o| o.session_id.clone())
        .collect()
}

fn observation_candidate(row: Observation) -> Candidate {
    let global = row.scope.as_deref().is_some_and(|s| s != "project");
    let project = if global { None } else { non_empty(row.project) };
    let topic_key = non_empty(row.topic_key)
        .filter(|t| !normalize_topic_key(t, "").is_empty())
        // Stable and non-empty after topic_key normalization, so
        // re-importing upserts instead of duplicating.
        .unwrap_or_else(|| format!("engram-obs-{}", row.id));
    let updated_at = parse_optional_time(row.updated_at.as_deref())
        .or_else(|| parse_optional_time(row.created_at.as_deref()));
    Candidate {
        source: format!("#{}", row.id),
        kind: row
            .kind
            .as_deref()
            .and_then(MemoryKind::parse)
            .unwrap_or(MemoryKind::Note),
        title: row.title.unwrap_or_default(),
        content: row.content.unwrap_or_default(),
        project,
        topic_key,
        created_at: parse_optional_time(row.created_at.as_deref()),
        updated_at,
        triggers: Vec::new(),
    }
}

fn session_candidate(row: Session) -> Candidate {
    let started = parse_optional_time(row.started_at.as_deref());
    let updated_at = parse_optional_time(row.ended_at.as_deref()).or(started);
    let project = non_empty(row.project);
    let title = match (&project, started) {
        (Some(p), Some(at)) => format!("Session summary: {p} · {}", at.format("%Y-%m-%d")),
        (Some(p), None) => format!("Session summary: {p}"),
        (None, Some(at)) => format!("Session summary · {}", at.format("%Y-%m-%d")),
        (None, None) => "Session summary".to_string(),
    };
    Candidate {
        source: format!("session {}", row.id),
        kind: MemoryKind::SessionSummary,
        title,
        content: row.summary,
        project,
        topic_key: format!("engram-session-{}", row.id),
        created_at: started,
        updated_at,
        triggers: Vec::new(),
    }
}

fn matches_project(candidate: &Candidate, filter: Option<&str>) -> bool {
    filter.is_none_or(|wanted| {
        candidate
            .project
            .as_deref()
            .is_some_and(|p| p.to_lowercase() == wanted.trim().to_lowercase())
    })
}

pub(crate) async fn open_read_only(path: &Path, tool: &str) -> CoreResult<SqlitePool> {
    if !path.is_file() {
        return Err(CoreError::Validation(format!(
            "{tool} database not found: {}",
            path.display()
        )));
    }
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .create_if_missing(false);
    Ok(SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?)
}

#[derive(sqlx::FromRow)]
struct ExistingMemory {
    id: Uuid,
    kind: String,
    title: String,
    content: String,
    updated_at: DateTime<Utc>,
    archived: bool,
}

/// Candidate triggers with the ones that carry a credential dropped: an
/// imported trigger is never a secret lifted from a transcript.
fn importable_triggers(candidate_triggers: &[String]) -> Vec<String> {
    candidate_triggers
        .iter()
        .filter(|t| scrub(t).1 == 0 && !has_credential_assignment(t))
        .cloned()
        .collect()
}

/// Where a candidate lands in saispace: a registered project (matched by
/// name, ignoring case), an orphan project name, or global (`""`).
struct Target {
    project_id: Option<Uuid>,
    project_name: String,
}

impl Target {
    fn resolve(
        source_project: Option<&str>,
        projects: &HashMap<String, (Uuid, String)>,
        orphan_names: &HashMap<String, String>,
    ) -> Self {
        let Some(lowered) = source_project.map(str::to_lowercase) else {
            return Self {
                project_id: None,
                project_name: String::new(),
            };
        };
        if let Some((id, name)) = projects.get(&project_key(&lowered)) {
            return Self {
                project_id: Some(*id),
                project_name: name.clone(),
            };
        }
        Self {
            project_id: None,
            project_name: orphan_names.get(&lowered).cloned().unwrap_or(lowered),
        }
    }
}

impl Db {
    /// # Errors
    ///
    /// Returns an error if the engram database cannot be opened or read, or
    /// saispace cannot be queried.
    pub async fn import_engram(
        &self,
        engram_db: &Path,
        options: &EngramImportOptions,
    ) -> CoreResult<ImportReport> {
        let mut report = ImportReport {
            dry_run: options.dry_run,
            ..ImportReport::default()
        };
        let source = open_read_only(engram_db, "engram").await?;
        let observations = read_observations(&source, &mut report.skipped).await;
        let sessions = read_sessions(&source).await;
        source.close().await;

        let observations = observations?;
        let summarized = summarized_sessions(&observations);
        let sessions = sessions?
            .into_iter()
            .filter(|s| !summarized.contains(&s.id));
        let candidates: Vec<Candidate> = observations
            .into_iter()
            .map(observation_candidate)
            .chain(sessions.map(session_candidate))
            .collect();
        self.import_candidates(candidates, options.project.as_deref(), report)
            .await
    }

    /// Stores `candidates` (optionally only those of project `filter`):
    /// newest first per topic, secrets redacted, never overwriting a memory
    /// edited later in saispace. Shared by every importer.
    pub(crate) async fn import_candidates(
        &self,
        candidates: Vec<Candidate>,
        filter: Option<&str>,
        mut report: ImportReport,
    ) -> CoreResult<ImportReport> {
        let filter = filter.filter(|p| !p.trim().is_empty());
        let mut candidates: Vec<Candidate> = candidates
            .into_iter()
            .filter(|c| matches_project(c, filter))
            .collect();
        report.read = candidates.len();
        // Newest first: when two rows share a topic, the latest one wins.
        candidates.sort_by_key(|c| std::cmp::Reverse(c.updated_at));

        let projects: HashMap<String, (Uuid, String)> = self
            .list_projects()
            .await?
            .into_iter()
            .map(|p| (project_key(&p.name), (p.id, p.name)))
            .collect();
        let orphan_names = self.orphan_spellings(&candidates).await?;

        let mut seen = HashSet::new();
        for candidate in candidates {
            let target = Target::resolve(candidate.project.as_deref(), &projects, &orphan_names);
            self.import_candidate(candidate, target, &mut seen, &mut report)
                .await?;
        }
        Ok(report)
    }

    /// One spelling per unregistered source project, ignoring case, so
    /// `Alpha` and `alpha` land in the same orphan group on every run: the
    /// spelling saispace already stores wins, else the smallest one.
    async fn orphan_spellings(
        &self,
        candidates: &[Candidate],
    ) -> CoreResult<HashMap<String, String>> {
        let stored: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT project_name FROM memories
             WHERE project_id IS NULL AND project_name <> '' ORDER BY project_name",
        )
        .fetch_all(self.pool())
        .await?;
        let mut spellings: HashMap<String, String> = HashMap::new();
        for name in stored {
            spellings.entry(name.to_lowercase()).or_insert(name);
        }
        let mut incoming: Vec<&str> = candidates
            .iter()
            .filter_map(|c| c.project.as_deref())
            .collect();
        incoming.sort_unstable();
        for name in incoming {
            spellings
                .entry(name.to_lowercase())
                .or_insert_with(|| name.to_string());
        }
        Ok(spellings)
    }

    /// Adds the candidate's triggers to a memory that has none, in one
    /// transaction, so a list edited by hand is never replaced. Triggers
    /// that carry a credential are dropped, and a failure is reported
    /// instead of hidden: the next run retries.
    async fn install_triggers(
        &self,
        memory_id: Uuid,
        candidate_triggers: &[String],
        source: &str,
        report: &mut ImportReport,
    ) {
        let triggers = importable_triggers(candidate_triggers);
        if triggers.is_empty() {
            return;
        }
        if let Err(err) = self.add_memory_triggers_if_none(memory_id, &triggers).await {
            report
                .skipped
                .push(format!("{source}: triggers not set: {err}"));
        }
    }

    #[allow(clippy::too_many_lines)] // one linear pipeline: normalize, dedupe, compare, store
    async fn import_candidate(
        &self,
        candidate: Candidate,
        Target {
            project_id,
            project_name,
        }: Target,
        seen: &mut HashSet<(String, String)>,
        report: &mut ImportReport,
    ) -> CoreResult<()> {
        // Same normalization `save_memory_at` applies to the raw key, so the
        // lookup below finds the row a previous run stored.
        let topic_key = normalize_topic_key(&candidate.topic_key, &project_name);
        if topic_key.is_empty() {
            report
                .skipped
                .push(format!("{}: empty topic", candidate.source));
            return Ok(());
        }
        let (title, title_redactions) =
            clean_text(&one_line(&candidate.title), MAX_MEMORY_TITLE_CHARS);
        let (content, content_redactions) =
            clean_text(&candidate.content, MAX_MEMORY_CONTENT_CHARS);
        if title.is_empty() || content.is_empty() {
            report
                .skipped
                .push(format!("{}: no title or content", candidate.source));
            return Ok(());
        }
        if !seen.insert((project_name.clone(), topic_key.clone())) {
            report.skipped.push(format!(
                "{}: older version of {topic_key}",
                candidate.source
            ));
            return Ok(());
        }

        let existing: Option<ExistingMemory> = sqlx::query_as(
            "SELECT id, kind, title, content, updated_at, superseded_by IS NOT NULL AS archived
             FROM memories
             WHERE topic_key = ?3
               AND (project_id = ?1 OR (?1 IS NULL AND project_id IS NULL AND project_name = ?2))
             ORDER BY archived LIMIT 1",
        )
        .bind(project_id)
        .bind(&project_name)
        .bind(&topic_key)
        .fetch_optional(self.pool())
        .await?;
        if let Some(existing) = existing {
            // Merged or replaced here since: importing it again would bring the
            // duplicate back.
            if existing.archived {
                report.omitted += 1;
                return Ok(());
            }
            if existing.kind == kind_name(candidate.kind)
                && existing.title == title
                && existing.content == content
            {
                // A previous run may have stored the memory but not its triggers.
                if !report.dry_run {
                    self.install_triggers(
                        existing.id,
                        &candidate.triggers,
                        &candidate.source,
                        report,
                    )
                    .await;
                }
                report.omitted += 1;
                return Ok(());
            }
            let Some(updated_at) = candidate.updated_at else {
                report.skipped.push(format!(
                    "{}: no date in source, keeping the saispace one",
                    candidate.source
                ));
                return Ok(());
            };
            if existing.updated_at > updated_at {
                report.skipped.push(format!(
                    "{}: edited later in saispace, kept",
                    candidate.source
                ));
                return Ok(());
            }
        }

        if !report.dry_run {
            let input = SaveMemoryInput {
                project_id,
                project_name: (project_id.is_none() && !project_name.is_empty())
                    .then_some(project_name),
                kind: candidate.kind,
                title,
                content,
                topic_key: Some(candidate.topic_key),
            };
            match self
                .save_memory_if_newer(input, candidate.updated_at, candidate.created_at)
                .await
            {
                Ok(Some(memory)) => {
                    self.install_triggers(
                        memory.id,
                        &candidate.triggers,
                        &candidate.source,
                        report,
                    )
                    .await;
                }
                Ok(None) => {
                    report.skipped.push(format!(
                        "{}: edited later in saispace, kept",
                        candidate.source
                    ));
                    return Ok(());
                }
                Err(err) => {
                    report.skipped.push(format!("{}: {err}", candidate.source));
                    return Ok(());
                }
            }
        }
        report.imported += 1;
        report.redacted += title_redactions + content_redactions;
        if project_id.is_some() {
            report.linked_to_projects += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{importable_triggers, parse_time};

    #[test]
    fn short_credential_assignments_never_become_triggers() {
        let short = vec![
            "login failed password=hunter2".to_string(),
            r#""password":"hunter2""#.to_string(),
            "password='hunter2'".to_string(),
        ];
        let kept = importable_triggers(&short);
        assert_eq!(kept.len(), 0, "{kept:?}");
        let benign = vec!["Permission denied (publickey)".to_string()];
        assert_eq!(
            importable_triggers(&benign),
            vec!["Permission denied (publickey)"]
        );
    }

    #[test]
    fn parses_engram_timestamps_with_and_without_fraction() {
        let plain = parse_time("2026-11-19 20:53:03").expect("plain");
        let fraction = parse_time("2026-11-19 20:53:03.723582085").expect("fraction");
        assert_eq!(plain.timestamp(), fraction.timestamp());
        assert!(parse_time("2026-11-19T20:53:03+00:00").is_some());
        assert!(parse_time("ayer").is_none());
    }
}
