//! Passive capture from Git: conventional commits and trailers become compact,
//! deduplicated memories anchored to the commit and the files it touched.

use crate::db::Db;
use crate::error::CoreResult;
use crate::models::{MemoryKind, SaveMemoryInput};
use chrono::{DateTime, TimeZone, Utc};
use std::path::Path;
use std::process::Command;

/// One commit, read with separators that cannot appear in a subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub sha: String,
    pub at: DateTime<Utc>,
    pub subject: String,
    pub body: String,
    pub files: Vec<String>,
}

impl Commit {
    /// `fix:` and friends become a kind; anything else is a decision note.
    #[must_use]
    pub fn kind(&self) -> MemoryKind {
        let prefix = self.subject.split(':').next().unwrap_or_default().trim();
        // `fix(ui)!` is a fix: neither the scope nor the breaking mark counts.
        let kind = prefix.trim_end_matches('!');
        match kind.split_once('(').map_or(kind, |(kind, _)| kind) {
            "fix" | "hotfix" => MemoryKind::Bugfix,
            "feat" | "feature" | "refactor" | "perf" | "build" => MemoryKind::Decision,
            "docs" => MemoryKind::Discovery,
            _ => MemoryKind::Note,
        }
    }

    /// The lines worth keeping: subject, the `Decision:`/`Gotcha:` trailers
    /// and the files. Boilerplate bodies are dropped.
    #[must_use]
    pub fn memory(&self) -> (String, String) {
        // The prefix is the kind; the title reads better without it.
        let title = self
            .subject
            .split_once(": ")
            .map_or(self.subject.trim(), |(_, rest)| rest.trim())
            .to_string();
        let mut content = String::new();
        for line in self.body.lines() {
            let line = line.trim();
            if let Some(value) = line
                .strip_prefix("Decision:")
                .or_else(|| line.strip_prefix("Gotcha:"))
                .or_else(|| line.strip_prefix("Fix:"))
            {
                let label = line.split(':').next().unwrap_or_default();
                content.push_str(label);
                content.push_str(": ");
                content.push_str(value.trim());
                content.push('\n');
            }
        }
        if !self.files.is_empty() {
            content.push_str("Files: ");
            content.push_str(&self.files.join(", "));
            content.push('\n');
        }
        if content.is_empty() {
            content = format!("Commit {}\n", &self.sha[..self.sha.len().min(12)]);
        }
        (title, content)
    }
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(root).args(args);
    // A Git hook exports these; without clearing them `-C` is ignored and the
    // wrong repository is read. GIT_COMMON_DIR and friends count too.
    for var in crate::git_history::REPO_ENV_VARS {
        command.env_remove(var);
    }
    let out = command.output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Recent commits with their files, newest first. `None` when `root` is not a
/// repository; an empty list when it has no commits yet.
#[must_use]
pub fn recent_commits(root: &Path, limit: usize) -> Option<Vec<Commit>> {
    let log = git(
        root,
        &[
            "--no-pager",
            "log",
            &format!("-{limit}"),
            "--name-only",
            "--pretty=format:%x1e%H%x1f%ct%x1f%s%x1f%b%x1d",
        ],
    )?;
    let mut commits = Vec::new();
    for record in log.split('\u{1e}') {
        let record = record.trim_start_matches('\n');
        if record.trim().is_empty() {
            continue;
        }
        let mut parts = record.split('\u{1f}');
        let (Some(sha), Some(seconds), Some(subject), Some(rest)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Some(at) = seconds
            .trim()
            .parse::<i64>()
            .ok()
            .and_then(|s| Utc.timestamp_opt(s, 0).single())
        else {
            continue;
        };
        let (body, files) = match rest.split_once('\u{1d}') {
            Some((body, files)) => (body.to_string(), files),
            None => (rest.to_string(), ""),
        };
        let files: Vec<String> = files
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        commits.push(Commit {
            sha: sha.trim().to_string(),
            at,
            subject: subject.trim().to_string(),
            body,
            files,
        });
    }
    Some(commits)
}

/// What a capture run did.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CaptureReport {
    pub commits: usize,
    pub saved: usize,
    pub skipped: usize,
}

impl Db {
    /// Ingests recent commits as memories, one per commit, keyed by its sha so
    /// a second run updates instead of duplicating.
    ///
    /// # Errors
    ///
    /// Returns an error if the commits are already stored but cannot be read.
    pub async fn capture_commits(
        &self,
        root: &Path,
        project_id: Option<uuid::Uuid>,
        project_name: Option<&str>,
        limit: usize,
    ) -> CoreResult<CaptureReport> {
        let Some(commits) = recent_commits(root, limit) else {
            return Ok(CaptureReport::default());
        };
        let mut report = CaptureReport::default();
        for commit in commits {
            report.commits += 1;
            if commit.kind() == MemoryKind::Note {
                // Chore and style commits say little; keep the file short.
                report.skipped += 1;
                continue;
            }
            let (title, content) = commit.memory();
            let topic = format!("git/{}", commit.sha);
            let key =
                crate::topic_key::normalize_topic_key(&topic, project_name.unwrap_or_default());
            let known: Option<(uuid::Uuid,)> = sqlx::query_as(
                "SELECT id FROM memories
                 WHERE topic_key = ?1
                   AND (project_id = ?2 OR (?2 IS NULL AND project_id IS NULL AND project_name = ?3))",
            )
            .bind(&key)
            .bind(project_id)
            .bind(project_name.unwrap_or_default())
            .fetch_optional(self.pool())
            .await?;
            if known.is_some() {
                report.skipped += 1;
                continue;
            }
            let memory = self
                .save_memory_at(
                    SaveMemoryInput {
                        project_id,
                        project_name: project_name.map(str::to_string),
                        kind: commit.kind(),
                        title,
                        content,
                        topic_key: Some(topic),
                    },
                    commit.at,
                    Some(commit.at),
                )
                .await?;
            if !commit.files.is_empty() {
                self.set_memory_anchors_at_commit(memory.id, root, &commit.files, &commit.sha)
                    .await?;
            }
            report.saved += 1;
        }
        Ok(report)
    }
}
