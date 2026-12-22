//! Read-only access to the database for the TUI. Every call blocks on a
//! private current-thread runtime, so the event loop stays synchronous.

use crate::TuiError;
use crate::app::{Detail, KpiValue, PendingConflict, StatusInfo};
use saispace_core::{
    CoreError, CoreResult, Db, Memory, MemoryScope, Project, SearchKind, TechRule, TimelineDay,
};
use std::path::{Path, PathBuf};
use tokio::runtime::Runtime;
use uuid::Uuid;

const LIST_LIMIT: i64 = 200;
const SEARCH_LIMIT: i64 = 50;
pub const CONFLICT_LIMIT: usize = 20;
const TIMELINE_DAYS: usize = 7;

/// Inputs for the status view's doctor run.
#[derive(Debug, Clone)]
pub struct DoctorTarget {
    pub db_path: PathBuf,
    pub version: String,
    pub cwd: PathBuf,
    pub home: Option<PathBuf>,
}

pub struct Loader {
    runtime: Runtime,
    db: Db,
    project: Option<Project>,
    doctor: Option<DoctorTarget>,
}

impl Loader {
    /// Opens the database read-only and resolves the project of `target.cwd`.
    ///
    /// # Errors
    ///
    /// Returns an error if the database is missing or cannot be opened.
    pub fn open(target: DoctorTarget) -> Result<Self, TuiError> {
        if !target.db_path.exists() {
            return Err(TuiError::MissingDb(target.db_path));
        }
        let runtime = runtime()?;
        let (db, project) = runtime.block_on(async {
            let db = Db::open_read_only(&target.db_path).await?;
            let project = resolve_project(&db, &target.cwd).await?;
            Ok::<_, CoreError>((db, project))
        })?;
        Ok(Self {
            runtime,
            db,
            project,
            doctor: Some(target),
        })
    }

    /// Wraps a database built by `build` (with the project it should show);
    /// the status view then skips doctor.
    ///
    /// # Errors
    ///
    /// Returns an error if the runtime cannot be created or `build` fails.
    pub fn from_db(
        build: impl AsyncFnOnce() -> CoreResult<(Db, Option<Project>)>,
    ) -> Result<Self, TuiError> {
        let runtime = runtime()?;
        let (db, project) = runtime.block_on(build())?;
        Ok(Self {
            runtime,
            db,
            project,
            doctor: None,
        })
    }

    #[must_use]
    pub fn project(&self) -> Option<&Project> {
        self.project.as_ref()
    }

    pub fn set_project(&mut self, project: Option<Project>) {
        self.project = project;
    }

    /// Every project, in the same order the desktop overview shows them.
    ///
    /// # Errors
    ///
    /// Returns an error if the projects cannot be loaded.
    pub fn projects(&self) -> CoreResult<Vec<Project>> {
        self.runtime.block_on(self.db.list_projects())
    }

    /// # Errors
    ///
    /// Returns an error if the memories cannot be loaded.
    pub fn recent(&self, scope: MemoryScope) -> CoreResult<Vec<Memory>> {
        self.runtime
            .block_on(self.db.recent_memories(scope, LIST_LIMIT))
    }

    /// Full-text search, the same one `sai memory search` runs, limited to
    /// memories. A query without letters or digits lists recent memories.
    ///
    /// # Errors
    ///
    /// Returns an error if the search fails.
    pub fn search(&self, query: &str, scope: MemoryScope) -> CoreResult<Vec<Memory>> {
        self.runtime.block_on(async {
            let hits = match self
                .db
                .search_scoped(query, scope, Some(SEARCH_LIMIT))
                .await
            {
                Ok(hits) => hits,
                Err(CoreError::Validation(_)) => {
                    return self.db.recent_memories(scope, LIST_LIMIT).await;
                }
                Err(err) => return Err(err),
            };
            let mut memories = Vec::with_capacity(hits.len());
            for hit in hits.iter().filter(|h| h.kind == SearchKind::Memory) {
                match self.db.get_memory(hit.id).await {
                    Ok(memory) => memories.push(memory),
                    Err(CoreError::NotFound { .. }) => {}
                    Err(err) => return Err(err),
                }
            }
            Ok(memories)
        })
    }

    /// The memory, its graph neighbours and the recent history of its
    /// project (or of the current one for global memories).
    ///
    /// # Errors
    ///
    /// Returns an error if the memory or its links cannot be loaded.
    pub fn detail(&self, id: Uuid) -> CoreResult<Detail> {
        self.runtime.block_on(async {
            let memory = self.db.get_memory(id).await?;
            let links = self.db.memory_links(id).await?;
            let project_id = memory.project_id.or(self.project.as_ref().map(|p| p.id));
            let mut timeline = match project_id {
                Some(project_id) => self
                    .db
                    .project_timeline(project_id, &chrono::Local)
                    .await
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            timeline.truncate(TIMELINE_DAYS);
            Ok(Detail {
                memory,
                links,
                timeline,
            })
        })
    }

    /// The project's full history grouped by day.
    ///
    /// # Errors
    ///
    /// Returns an error if the history cannot be loaded.
    pub fn history(&self, project_id: Uuid) -> CoreResult<Vec<TimelineDay>> {
        self.runtime
            .block_on(self.db.project_timeline(project_id, &chrono::Local))
    }

    /// Doctor checks, memory statistics, open conflicts, a KPI summary and
    /// the stored tech rules.
    ///
    /// # Errors
    ///
    /// Returns an error if the doctor, the statistics or the KPIs fail.
    pub fn status(&self, scope: MemoryScope) -> CoreResult<StatusInfo> {
        self.runtime.block_on(async {
            let checks = match &self.doctor {
                Some(t) => {
                    saispace_core::doctor::run(
                        &t.db_path,
                        &t.version,
                        &t.cwd,
                        t.home.as_deref(),
                        false,
                    )
                    .await?
                    .checks
                }
                None => Vec::new(),
            };
            let stats = self.db.memory_usage_stats().await?;
            let conflicts = pending_conflicts(&self.db, scope).await?;
            let report = self.db.compute_kpis(chrono::Utc::now()).await?;
            let (metrics, kpis_all_projects) = match scope {
                MemoryScope::Project(pid) => {
                    let key = pid.to_string();
                    match report.projects.into_iter().find(|p| p.scope == key) {
                        Some(project_snap) => (project_snap.metrics, false),
                        None => (report.global.metrics, true),
                    }
                }
                MemoryScope::All | MemoryScope::GlobalOnly => (report.global.metrics, true),
            };
            let kpis = metrics
                .into_iter()
                .map(|(name, value)| KpiValue { name, value })
                .collect();
            let tech_rules: Vec<TechRule> = self.db.list_tech_rules(None).await?;
            Ok(StatusInfo {
                checks,
                total_memories: stats.total,
                never_used: stats.never_used,
                conflicts,
                kpis,
                kpis_all_projects,
                tech_rules,
            })
        })
    }
}

/// Memories that contradict each other, shown as their titles.
async fn pending_conflicts(db: &Db, scope: MemoryScope) -> CoreResult<Vec<PendingConflict>> {
    Ok(db
        .memory_conflicts(scope, CONFLICT_LIMIT)
        .await?
        .into_iter()
        .map(|c| PendingConflict {
            left: c.a.title,
            right: c.b.title,
        })
        .collect())
}

fn runtime() -> Result<Runtime, TuiError> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

/// Same lookup as the other read commands, without registering anything.
/// The database is read-only, so a lookup that would register falls back
/// to the projects already known.
async fn resolve_project(db: &Db, cwd: &Path) -> CoreResult<Option<Project>> {
    let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    match db.project_for_path(&cwd, false).await {
        Ok(project) => Ok(project),
        Err(CoreError::Validation(msg)) => Err(CoreError::Validation(msg)),
        Err(_) => db.find_project_for_path(&cwd).await,
    }
}
