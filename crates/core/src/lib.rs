pub mod anchor;
pub mod claude_code;
pub mod code;
pub mod correction_model;
pub mod db;
pub mod doctor;
pub mod edit_orders;
pub mod error;
pub mod git_history;
pub mod glossary;
pub mod inventory;
pub mod learning;
pub mod mcp_clients;
pub mod memory_render;
pub mod models;
pub mod paths;
pub mod promote;
pub mod recall;
pub mod secret_scrub;
pub mod shell;
pub mod shell_history;
pub mod solved;
pub mod standing_rule;
pub mod tech;
pub mod timeline;
pub mod topic_key;
pub mod written_files;

pub use db::Db;
pub use db::DuplicatePair;
pub use db::StaleReport;
pub use db::kpi::{compute_learning_kpis, kpi_catalog, metric_applies_to_scope};
pub use db::kpi_lessons::{
    LessonRecord, lesson_records, lesson_records_of, sessions_that_overruled,
};
pub use db::memory_graph::{KEEP_SESSIONS, contains_token, short_id};
pub use db::{ConflictReason, MemoryConflict};
pub use error::{CoreError, CoreResult};
pub use models::*;
pub use paths::{
    PROJECT_MARKER, canonical_project_path, default_db_path, detect_agent_name,
    detect_project_root, find_project_marker, home_dir, kpi_events_path_for, project_key,
};
pub use topic_key::normalize_topic_key;
