use crate::server::SaiSpaceServer;
use crate::tools::{format_error, format_success};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{tool, tool_router};
use saispace_core::db::memory_tidy::{TidyPlan, TidyResult};
use saispace_core::models::{Memory, MemoryScope, TimelineDay, TimelineItem, TimelineKind};
use saispace_core::{ConflictReason, KEEP_SESSIONS, short_id};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const DEFAULT_TIMELINE_DAYS: i64 = 14;
const DEFAULT_STALE_DAYS: i64 = 60;
/// Longest timeline asked for; larger values would overflow date math.
const MAX_TIMELINE_DAYS: i64 = 36_500;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MemoryTimelineParams {
    pub project_id: Option<String>,
    pub path: Option<String>,
    pub days: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TidyMemoriesParams {
    pub project_id: Option<String>,
    pub path: Option<String>,
    pub all: Option<bool>,
    pub days: Option<i64>,
    pub apply: Option<bool>,
}

#[derive(Debug, Serialize)]
struct TimelineDayView {
    date: String,
    items: Vec<String>,
}

fn timeline_line(item: &TimelineItem) -> String {
    let kind = match item.kind {
        TimelineKind::Release => "release",
        TimelineKind::Commit => "commit",
        TimelineKind::Memory => "decision",
    };
    match item.pr {
        Some(pr) => format!("{kind}: {} (#{pr})", item.title),
        None => format!("{kind}: {}", item.title),
    }
}

fn recent_days(days: Vec<TimelineDay>, limit: i64) -> Vec<TimelineDayView> {
    let since = chrono::Local::now().date_naive()
        - chrono::Duration::days(limit.clamp(1, MAX_TIMELINE_DAYS) - 1);
    days.into_iter()
        .filter(|day| day.date >= since)
        .map(|day| TimelineDayView {
            date: day.date.to_string(),
            items: day.items.iter().map(timeline_line).collect(),
        })
        .collect()
}

fn memory_line(m: &Memory) -> String {
    format!("{} {}", short_id(m.id), m.title)
}

#[derive(Debug, Serialize)]
struct OrphanView {
    name: String,
    count: i64,
    project: String,
}

#[derive(Debug, Serialize)]
struct ConflictView {
    /// The newer of the two.
    a: String,
    b: String,
    reason: ConflictReason,
}

/// The tidy plan with ids and titles only: contents would cost tokens.
#[derive(Debug, Serialize)]
struct TidyView {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    duplicates: Vec<[String; 2]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stale: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    surplus_sessions: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    orphans: Vec<OrphanView>,
    /// Never merged: settle each with `resolve_conflict`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    conflicts: Vec<ConflictView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    applied: Option<TidyResult>,
}

impl TidyView {
    fn new(plan: &TidyPlan, applied: Option<TidyResult>) -> Self {
        Self {
            duplicates: plan
                .duplicates
                .iter()
                .map(|pair| [memory_line(&pair.a), memory_line(&pair.b)])
                .collect(),
            stale: plan.stale.iter().map(memory_line).collect(),
            surplus_sessions: plan.surplus_sessions.iter().map(memory_line).collect(),
            orphans: plan
                .orphans
                .iter()
                .map(|(group, project)| OrphanView {
                    name: group.project_name.clone(),
                    count: group.count,
                    project: project.name.clone(),
                })
                .collect(),
            conflicts: plan
                .conflicts
                .iter()
                .map(|c| ConflictView {
                    a: memory_line(&c.a),
                    b: memory_line(&c.b),
                    reason: c.reason,
                })
                .collect(),
            applied,
        }
    }
}

#[tool_router(router = maintenance_tool_router, vis = "pub")]
impl SaiSpaceServer {
    #[tool(
        name = "memory_timeline",
        description = "Project history by day, last `days` (14): goals, tasks, decisions, releases, merges"
    )]
    async fn memory_timeline(
        &self,
        Parameters(params): Parameters<MemoryTimelineParams>,
    ) -> CallToolResult {
        let project = match self
            .memory_project(params.project_id.as_deref(), params.path.as_deref(), false)
            .await
        {
            Ok(Some(project)) => project,
            Ok(None) => {
                return CallToolResult::error(vec![ContentBlock::text("Project not found")]);
            }
            Err(result) => return *result,
        };
        match self.db.project_timeline(project.id, &chrono::Local).await {
            Ok(days) => format_success(&recent_days(
                days,
                params.days.unwrap_or(DEFAULT_TIMELINE_DAYS),
            )),
            Err(err) => format_error(&err),
        }
    }

    #[tool(
        name = "tidy_memories",
        description = "Memory cleanup plan: duplicates, unused `days` (60), surplus sessions, orphans. apply=true merges/archives/links; all=true every project"
    )]
    async fn tidy_memories(
        &self,
        Parameters(params): Parameters<TidyMemoriesParams>,
    ) -> CallToolResult {
        let scope = if params.all.unwrap_or(false) {
            MemoryScope::All
        } else {
            match self
                .memory_project(params.project_id.as_deref(), params.path.as_deref(), false)
                .await
            {
                Ok(project) => MemoryScope::for_project(project.map(|p| p.id)),
                Err(result) => return *result,
            }
        };
        let keep = i64::try_from(KEEP_SESSIONS).unwrap_or(3);
        let plan = match self
            .db
            .tidy_plan(scope, params.days.unwrap_or(DEFAULT_STALE_DAYS), keep)
            .await
        {
            Ok(plan) => plan,
            Err(err) => return format_error(&err),
        };
        let applied = if params.apply.unwrap_or(false) {
            match self.db.apply_tidy(&plan).await {
                Ok(result) => Some(result),
                Err(err) => return format_error(&err),
            }
        } else {
            None
        };
        format_success(&TidyView::new(&plan, applied))
    }
}
