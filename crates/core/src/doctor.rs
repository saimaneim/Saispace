//! Read-only health report shared by `sai doctor` and the MCP `doctor` tool.
//! It opens the database read-only and only stats or reads config files, so
//! running it never changes anything.

use crate::db::Db;
use crate::error::CoreResult;
use crate::mcp_clients::McpClient;
use crate::models::MemoryScope;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub version: String,
    pub db_path: String,
    pub db_bytes: u64,
    pub wal_bytes: u64,
    pub project: Option<String>,
    pub checks: Vec<Check>,
}

impl DoctorReport {
    #[must_use]
    pub fn healthy(&self) -> bool {
        self.checks.iter().all(|c| c.ok)
    }
}

fn check(name: &str, ok: bool, detail: impl Into<String>) -> Check {
    Check {
        name: name.to_string(),
        ok,
        detail: detail.into(),
    }
}

fn file_len(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |m| m.len())
}

fn wal_path(db_path: &Path) -> PathBuf {
    let mut name = db_path.as_os_str().to_owned();
    name.push("-wal");
    PathBuf::from(name)
}

async fn migrations_check(db: &Db) -> Check {
    let applied: HashSet<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success = 1")
            .fetch_all(db.pool())
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();
    let pending = sqlx::migrate!("./migrations")
        .iter()
        .filter(|m| !applied.contains(&m.version))
        .count();
    let newest_known = crate::db::migrations::SCHEMA_VERSION;
    let newer = applied.iter().any(|version| *version > newest_known);
    let usable = db
        .migration_state()
        .await
        .is_ok_and(|state| state.is_newer_but_usable());
    let ahead = newer && !usable;
    check(
        "migrations",
        pending == 0 && !ahead,
        if ahead {
            "written by a newer saispace: run sai upgrade".to_string()
        } else if newer {
            "written by a newer saispace, still compatible".to_string()
        } else if pending == 0 {
            "up to date".to_string()
        } else {
            format!("{pending} pending: applied on next open by sai or the app")
        },
    )
}

/// Builds the report. `deep` runs `integrity_check` instead of `quick_check`.
///
/// # Errors
///
/// Returns an error only if the database file cannot be opened at all; every
/// other problem becomes a failed check.
pub async fn run(
    db_path: &Path,
    version: &str,
    cwd: &Path,
    home: Option<&Path>,
    deep: bool,
) -> CoreResult<DoctorReport> {
    // A fresh machine has no database yet: that is a healthy start, not an
    // error, so doctor reports it and goes on with the agent checks. Any
    // other read error (a folder it cannot traverse) is a failed check.
    match fs::metadata(db_path) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(fresh_report(version, db_path, home));
        }
        Err(err) => {
            return Ok(DoctorReport {
                version: version.to_string(),
                db_path: db_path.display().to_string(),
                db_bytes: 0,
                wal_bytes: 0,
                project: None,
                checks: vec![check(
                    "database",
                    false,
                    format!("cannot inspect {}: {err}", db_path.display()),
                )],
            });
        }
    }
    let mut checks = Vec::new();
    let db = Db::open_read_only(db_path).await?;
    let pool = db.pool();

    let pragma = if deep {
        "PRAGMA integrity_check"
    } else {
        "PRAGMA quick_check"
    };
    let integrity: Vec<String> = sqlx::query_scalar(pragma)
        .fetch_all(pool)
        .await
        .unwrap_or_else(|err| vec![err.to_string()]);
    let ok = integrity.len() == 1 && integrity[0] == "ok";
    checks.push(check(
        "integrity",
        ok,
        if ok {
            "ok".into()
        } else {
            integrity.join("; ")
        },
    ));

    checks.push(migrations_check(&db).await);

    let counts: Result<(i64, i64), _> = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM memories),
                (SELECT COUNT(*) FROM search_index WHERE kind = 'memory')",
    )
    .fetch_one(pool)
    .await;
    checks.push(match counts {
        Ok((rows, indexed)) => check(
            "search index",
            rows == indexed,
            format!("{indexed} of {rows} memories indexed"),
        ),
        Err(err) => check("search index", false, err.to_string()),
    });

    let project = db.find_project_for_path(cwd).await.ok().flatten();
    checks.push(conflicts_check(&db, project.as_ref().map(|p| p.id)).await);
    let project = project.map(|p| p.name);

    if let Some(home) = home {
        checks.extend(integration_checks(home));
    }

    Ok(DoctorReport {
        version: version.to_string(),
        db_path: db_path.display().to_string(),
        db_bytes: file_len(db_path),
        wal_bytes: file_len(&wal_path(db_path)),
        project,
        checks,
    })
}

/// The report of a machine that has not saved anything yet.
fn fresh_report(version: &str, db_path: &Path, home: Option<&Path>) -> DoctorReport {
    let mut checks = vec![check(
        "database",
        true,
        "not created yet: the first save creates it (sai demo uses a throwaway one)",
    )];
    if let Some(home) = home {
        checks.extend(integration_checks(home));
    }
    DoctorReport {
        version: version.to_string(),
        db_path: db_path.display().to_string(),
        db_bytes: 0,
        wal_bytes: 0,
        project: None,
        checks,
    }
}

/// Conflicts counted at most this far: past it the number stops helping.
const MAX_CONFLICTS_COUNTED: usize = 100;

/// Contradicting memories in the current project (all of them outside one).
/// Informational: they need a human decision, so they never make the
/// report unhealthy.
async fn conflicts_check(db: &Db, project_id: Option<uuid::Uuid>) -> Check {
    let scope = project_id.map_or(MemoryScope::All, MemoryScope::Project);
    match db.memory_conflicts(scope, MAX_CONFLICTS_COUNTED).await {
        Ok(found) if found.is_empty() => check("memory conflicts", true, "none"),
        Ok(found) => check(
            "memory conflicts",
            true,
            match found.len() {
                1 => "1 pair contradicts itself: review it with sai memory tidy".to_string(),
                MAX_CONFLICTS_COUNTED => format!(
                    "{MAX_CONFLICTS_COUNTED} or more pairs contradict each other: review them with sai memory tidy"
                ),
                pairs => {
                    format!("{pairs} pairs contradict each other: review them with sai memory tidy")
                }
            },
        ),
        Err(err) => check("memory conflicts", false, err.to_string()),
    }
}

fn contains(path: &Path, needle: &str) -> bool {
    fs::read_to_string(path).is_ok_and(|text| text.contains(needle))
}

/// One check per installed agent: is saispace wired in? Agents whose config
/// dir is missing are skipped.
fn integration_checks(home: &Path) -> Vec<Check> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map_or_else(|| home.join(".config"), PathBuf::from);
    let claude = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map_or_else(|| home.join(".claude"), PathBuf::from);
    let opencode = xdg.join("opencode");
    let mcp = "saispace-mcp";
    let mut agents: Vec<(&str, &str, PathBuf, bool)> = vec![
        (
            "Claude Code",
            "claude",
            claude.clone(),
            // The plugin brings its own hooks and MCP server.
            contains(&claude.join("settings.json"), "\"saispace@")
                || (contains(&claude.join("settings.json"), "sai memory context")
                    && (contains(&home.join(".claude.json"), mcp)
                        || contains(&claude.join(".claude.json"), mcp))),
        ),
        (
            "OpenCode",
            "opencode",
            opencode.clone(),
            opencode.join("plugins/saispace.ts").exists()
                && (contains(&opencode.join("opencode.json"), mcp)
                    || contains(&opencode.join("opencode.jsonc"), mcp)),
        ),
    ];
    agents.extend(McpClient::ALL.into_iter().map(|client| {
        (
            client.label(),
            client.agent_name(),
            client.install_dir(home),
            client.is_wired(home),
        )
    }));
    let detected: Vec<(&str, &str, PathBuf, bool)> = agents
        .into_iter()
        .filter(|(_, _, dir, _)| dir.is_dir())
        .collect();
    let mut checks: Vec<Check> = detected
        .iter()
        .filter(|(_, _, _, wired)| *wired)
        .map(|(name, _, dir, _)| check(name, true, format!("connected in {}", dir.display())))
        .collect();
    // Agents whose folder exists but have no saispace entry are noise in a
    // short report: one line says how many, without naming what is not set up.
    let missing = detected.iter().filter(|(_, _, _, wired)| !wired).count();
    if missing > 0 {
        checks.push(check(
            "agents",
            true,
            format!("{missing} detected without saispace: run sai setup <agent>"),
        ));
    } else if checks.is_empty() {
        checks.push(check(
            "agents",
            true,
            "no agent detected yet: run sai setup <agent>",
        ));
    }
    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_fresh_machine_has_a_healthy_report() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("nada.db");
        let report = run(&missing, "0.0.0", dir.path(), None, false)
            .await
            .expect("report");
        assert!(report.healthy(), "{report:?}");
        assert!(report.checks.iter().any(|c| c.name == "database"));
        assert_eq!(report.db_bytes, 0);
    }

    #[tokio::test]
    async fn healthy_database_passes_and_reports_project() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("saispace.db");
        let db = Db::open(&db_path).await.expect("open");
        db.create_project(crate::models::CreateProjectInput {
            name: "demo".into(),
            path: dir.path().display().to_string(),
        })
        .await
        .expect("project");
        drop(db);

        let report = run(&db_path, "0.1.0", &dir.path().join("src"), None, false)
            .await
            .expect("report");
        assert!(report.healthy(), "{:?}", report.checks);
        assert_eq!(report.project.as_deref(), Some("demo"));
        assert!(report.db_bytes > 0);
    }
}
