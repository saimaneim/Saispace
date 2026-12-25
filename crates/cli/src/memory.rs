use crate::{CliError, CliResult};
use clap::Subcommand;
use saispace_core::db::import::{EngramImportOptions, ImportReport};
use saispace_core::db::import_claude_code::{ClaudeCodeImportOptions, default_claude_code_path};
use saispace_core::db::import_claude_mem::{ClaudeMemImportOptions, default_claude_mem_path};
use saispace_core::memory_render::{
    excerpt, kind_label, render_compact_notice, render_context_within, render_memory,
};
use saispace_core::models::{
    ActionKind, Actor, ConsolidateInput, EntityKind, LinkDirection, Memory, MemoryKind,
    MemoryRelation, MemoryScope, Project, RecordActivityInput, SaveMemoryInput, SearchKind,
    UpdateMemoryInput, Visibility,
};
use saispace_core::recall::is_guard;
use saispace_core::{Db, default_db_path, short_id};
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

/// What a lesson forbids in every situation.
#[derive(clap::Args, Default)]
pub struct Forbidden {
    #[arg(
        help = "Shell command that this forbids in every situation, as typed (\"git add -A\"): it gets blocked. Repeatable",
        long = "never-run",
        value_name = "COMMAND"
    )]
    run: Vec<String>,
    #[arg(
        help = "Files that this forbids editing, as a glob inside the project (\"migrations/*.sql\"). Repeatable",
        long = "never-edit",
        value_name = "GLOB"
    )]
    edit: Vec<String>,
    #[arg(
        help = "Code that this forbids writing, as \"<glob>: <code>\" or \"<glob>: /<regex>/\" (\"src/**/*.ts: any\"). Repeatable",
        long = "never-write",
        value_name = "GLOB: CODE"
    )]
    write: Vec<String>,
}

impl Forbidden {
    fn as_core(&self) -> saispace_core::promote::Forbidden<'_> {
        saispace_core::promote::Forbidden {
            lesson: "",
            run: &self.run,
            edit: &self.edit,
            write: &self.write,
        }
    }

    fn guards(&self, kind: MemoryKind, title: &str, content: &str) -> CliResult<Vec<String>> {
        let root = saispace_rules::find_root(&std::env::current_dir()?);
        let forbidden = saispace_core::promote::Forbidden {
            lesson: &format!("{title}\n{content}"),
            ..self.as_core()
        };
        saispace_core::promote::guards_for(kind, forbidden, Some(&root)).map_err(CliError::Usage)
    }
}

#[derive(Subcommand)]
pub enum MemoryCommand {
    #[command(about = "Save or update (same --topic) a memory of the current project")]
    Save {
        #[arg(help = "Memory title", long)]
        title: String,
        #[arg(help = "Content; use \"-\" to read it from stdin", long)]
        content: String,
        #[arg(
            help = "Kind: decision, architecture, bugfix, pattern, config, discovery, preference, session_summary, note (default: note, or preference when it forbids something)",
            long
        )]
        kind: Option<String>,
        #[arg(help = "Topic that groups or updates the memory", long)]
        topic: Option<String>,
        #[arg(help = "Global memory, not tied to the project", long)]
        global: bool,
        #[arg(
            help = "Trigger that recalls it on its own: the error text (\"exit code 144\"), env:t3code / env:opencode, cmd:<regex> to stop a matching shell command, file:<glob> to stop changes to files that exist (cmd-warn: and file-warn: only warn), or forbid:<glob>:<regex> to hear about code right after it is written. Repeatable",
            long = "trigger"
        )]
        triggers: Vec<String>,
        #[arg(
            help = "Expires at this date or after this delay (2026-12-01, 2026-12-01T10:00:00Z, 6h, 3d): temporary facts such as a spent quota",
            long
        )]
        until: Option<String>,
        #[arg(help = "Personal note: never shared by `sai sync export`", long)]
        personal: bool,
        #[arg(
            help = "Memory this one replaces: it stays for audit but leaves search and context",
            long
        )]
        supersedes: Option<String>,
        #[arg(
            help = "File this memory is about (repeatable); its anchored files are checked later for staleness",
            long = "file"
        )]
        files: Vec<String>,
        #[command(flatten)]
        forbidden: Forbidden,
    },
    #[command(about = "List recent project and global memories")]
    List {
        #[arg(
            help = "Filter by kind (decision, architecture, bugfix, pattern, config, discovery, preference, session_summary, note)",
            long
        )]
        kind: Option<String>,
        #[arg(help = "Show memories of every project", long)]
        all: bool,
        #[arg(help = "Maximum memories to show", long, default_value_t = 50, value_parser = clap::value_parser!(i64).range(1..))]
        limit: i64,
        #[arg(help = "Include memories replaced by a newer one", long)]
        include_superseded: bool,
        #[arg(help = "JSON output", long)]
        json: bool,
    },
    #[command(about = "Files a memory is anchored to, and the ones that moved since")]
    Anchors {
        #[arg(help = "Re-anchor this memory at the current commit")]
        #[arg(long)]
        refresh: Option<String>,
        #[arg(help = "Maximum rows to show", long, default_value_t = 30)]
        limit: i64,
        #[arg(help = "JSON output", long)]
        json: bool,
    },
    #[command(about = "Edit an existing memory")]
    Edit {
        #[arg(help = "Memory id (full or the last 8 digits)")]
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(help = "Content; use \"-\" to read it from stdin")]
        #[arg(long)]
        content: Option<String>,
        #[arg(
            help = "decision, architecture, bugfix, pattern, config, discovery, preference, session_summary, note"
        )]
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        topic: Option<String>,
        #[arg(
            help = "Replace the triggers (error text, env:<host>, cmd:<regex>, file:<glob> or forbid:<glob>:<regex>, and cmd-warn: or file-warn:). Repeatable",
            long = "trigger"
        )]
        triggers: Vec<String>,
        #[arg(help = "Remove every trigger", long, conflicts_with = "triggers")]
        no_triggers: bool,
        #[command(flatten)]
        forbidden: Forbidden,
        #[arg(
            help = "Expires at this date or after this delay (2026-12-01, 2026-12-01T10:00:00Z, 6h, 3d): temporary facts such as a spent quota",
            long
        )]
        until: Option<String>,
        #[arg(help = "Remove the expiry", long, conflicts_with = "until")]
        no_until: bool,
        #[arg(help = "Mark it as personal (not exported)", long)]
        personal: bool,
        #[arg(
            help = "Mark it as project memory (exported)",
            long,
            conflicts_with = "personal"
        )]
        shared: bool,
    },
    #[command(about = "FTS5 search over memories, notes and rules")]
    Search {
        #[arg(help = "Search text")]
        query: String,
        #[arg(help = "Search every project", long)]
        all: bool,
        #[arg(help = "Maximum results", long, default_value_t = 10, value_parser = clap::value_parser!(i64).range(1..))]
        limit: i64,
        #[arg(help = "Include memories replaced by a newer one", long)]
        include_superseded: bool,
        #[arg(help = "JSON output", long)]
        json: bool,
    },
    #[command(about = "Memory index of the current project (for session start)")]
    Context {
        #[arg(help = "Maximum memories in the index", long, default_value_t = 12, value_parser = clap::value_parser!(i64).range(1..))]
        limit: i64,
        #[arg(help = "JSON output", long)]
        json: bool,
        #[arg(
            help = "Session origin (startup, resume, clear, compact)",
            long,
            value_parser = ["startup", "resume", "clear", "compact"]
        )]
        source: Option<String>,
        #[arg(
            help = "Maximum size in bytes (default SAISPACE_CONTEXT_BYTES or 8000)",
            long
        )]
        max_bytes: Option<usize>,
        #[command(flatten)]
        hook: HookArgs,
    },
    #[command(about = "Full content of a memory")]
    Get {
        #[arg(help = "Memory id (full or the last 8 digits)")]
        id: String,
        #[arg(help = "JSON output", long)]
        json: bool,
    },
    #[command(about = "Pin a memory")]
    Pin { id: String },
    #[command(about = "Unpin a memory")]
    Unpin { id: String },
    #[command(about = "Delete a memory", visible_alias = "delete")]
    Rm {
        #[arg(help = "Id of the memory to delete")]
        id: String,
    },
    #[command(
        about = "Delete a memory without a trace (index, links, activity and free pages). Irreversible"
    )]
    Purge {
        #[arg(help = "Id of the memory to purge")]
        id: String,
        #[arg(help = "Confirm the irreversible delete", long)]
        yes: bool,
    },
    #[command(about = "Link two memories (related, depends on)")]
    Connect {
        #[arg(help = "Source memory")]
        from: String,
        #[arg(help = "Target memory")]
        to: String,
        #[arg(
            help = "Relation: related, depends_on",
            long,
            default_value = "related"
        )]
        relation: String,
    },
    #[command(about = "Remove the links between two memories")]
    Disconnect { a: String, b: String },
    #[command(
        about = "Merge several memories into one: the survivor gets the new text and the rest are archived"
    )]
    Merge {
        #[arg(help = "Ids of the memories to merge (2 or more)", num_args = 2.., required = true)]
        ids: Vec<String>,
        #[arg(help = "Title of the merged memory", long)]
        title: String,
        #[arg(help = "Merged content; use \"-\" to read it from stdin", long)]
        content: String,
        #[arg(help = "Kind (default: the survivor's)", long)]
        kind: Option<String>,
        #[arg(help = "Topic (default: the one any of them already had)", long)]
        topic: Option<String>,
    },
    #[command(about = "Find likely duplicate memories")]
    Dupes {
        #[arg(help = "Search every project")]
        #[arg(long)]
        all: bool,
    },
    #[command(about = "Review unused memories and surplus session summaries")]
    Stale {
        #[arg(
            help = "Days without use or edit before a memory is flagged",
            long,
            default_value_t = 60,
            value_parser = clap::value_parser!(i64).range(0..)
        )]
        days: i64,
        #[arg(
            help = "Session summaries to keep per project",
            long,
            default_value_t = 3,
            value_parser = clap::value_parser!(i64).range(0..)
        )]
        keep_sessions: i64,
        #[arg(help = "Review every project", long)]
        all: bool,
        #[arg(help = "JSON output", long)]
        json: bool,
        #[arg(help = "Delete only the surplus session summaries", long)]
        prune_sessions: bool,
    },
    #[command(
        about = "Maintenance pass: look-alikes, contradictions, unused, surplus sessions and orphans. Without --apply it only shows the plan"
    )]
    Tidy {
        #[arg(
            help = "Apply the plan: merge look-alikes, archive sessions and link orphans",
            long
        )]
        apply: bool,
        #[arg(
            help = "Days without use before a memory is listed",
            long,
            default_value_t = 60,
            value_parser = clap::value_parser!(i64).range(0..)
        )]
        days: i64,
        #[arg(help = "Review every project", long)]
        all: bool,
        #[arg(help = "JSON output", long)]
        json: bool,
    },
    #[command(about = "Import engram observations and sessions (idempotent, read-only)")]
    ImportEngram(EngramImportArgs),
    #[command(
        about = "Import claude-mem observations and session summaries (idempotent, read-only)"
    )]
    ImportClaudeMem(ClaudeMemImportArgs),
    #[command(
        about = "Import corrections, resolved errors and summaries from Claude Code transcripts (idempotent, read-only)"
    )]
    ImportClaudeCode(ClaudeCodeImportArgs),
    #[command(about = "Link orphan memories to a project")]
    Link {
        project_name: String,
        #[arg(long)]
        path: Option<PathBuf>,
    },
    #[command(about = "List groups of memories without a project")]
    Orphans,
    #[command(about = "Normalize stored topic_keys to the current convention (data migration)")]
    NormalizeTopics,
    #[command(about = "Link existing memories that mention each other (by id or topic)")]
    Relink,
    #[command(about = "Hook that spots corrections and reminds the agent to save lessons")]
    Nudge(HookArgs),
}

#[derive(clap::Args, Clone, Copy)]
pub struct HookArgs {
    #[arg(
        help = "Answer in this agent's JSON (SAISPACE_HOOK_DIALECT, for a shell that cannot set it inline)",
        long,
        value_enum,
        hide = true
    )]
    dialect: Option<crate::nudge::Dialect>,
}

#[derive(clap::Args)]
pub struct EngramImportArgs {
    #[arg(
        help = "Path to the engram database (default ~/.engram/engram.db)",
        long = "path",
        visible_alias = "db"
    )]
    path: Option<PathBuf>,
    #[arg(
        help = "Only the engram project with this name (case-insensitive)",
        long
    )]
    project: Option<String>,
    #[arg(help = "Compute the report without writing anything to saispace", long)]
    dry_run: bool,
    #[arg(help = "JSON output", long)]
    json: bool,
}

#[derive(clap::Args)]
pub struct ClaudeMemImportArgs {
    #[arg(
        help = "Path to the claude-mem database (default $CLAUDE_MEM_DATA_DIR/claude-mem.db or ~/.claude-mem/claude-mem.db)",
        long = "path",
        visible_alias = "db"
    )]
    path: Option<PathBuf>,
    #[arg(
        help = "Only the claude-mem project with this name (case-insensitive)",
        long
    )]
    project: Option<String>,
    #[arg(help = "Compute the report without writing anything to saispace", long)]
    dry_run: bool,
    #[arg(help = "JSON output", long)]
    json: bool,
}

#[derive(clap::Args)]
pub struct ClaudeCodeImportArgs {
    #[arg(
        help = "Directory with the transcripts, or one .jsonl file (default $CLAUDE_CONFIG_DIR/projects or ~/.claude/projects)",
        long = "path"
    )]
    path: Option<PathBuf>,
    #[arg(help = "Only the project with this name (case-insensitive)", long)]
    project: Option<String>,
    #[arg(help = "Compute the report without writing anything to saispace", long)]
    dry_run: bool,
    #[arg(help = "JSON output", long)]
    json: bool,
}

fn actor() -> Actor {
    Actor::Agent {
        name: saispace_core::detect_agent_name("sai-cli"),
    }
}

/// Project for the current directory. `register` creates it on first save;
/// reads only pick up folders that imported memories already name.
pub(crate) async fn current_project(db: &Db, register: bool) -> CliResult<Option<Project>> {
    current_project_at(db, register, std::env::current_dir()?).await
}

/// Project for an explicit directory, used when Claude Code's hook passes a
/// `cwd` that overrides the process working directory.
pub(crate) async fn current_project_at(
    db: &Db,
    register: bool,
    cwd: PathBuf,
) -> CliResult<Option<Project>> {
    let cwd = cwd.canonicalize().unwrap_or(cwd);
    Ok(db.project_for_path(&cwd, register).await?)
}

/// Upper bound on how much stdin we read when sniffing for the Claude Code
/// hook payload, so a stray pipe can't feed us unbounded data.
const STDIN_MAX_BYTES: u64 = 64 * 1024;

/// How long we wait for the hook payload before starting without it. Hooks
/// write it immediately, but a pipe whose writer stays open and silent would
/// otherwise block the command forever inside an agent's session.
const STDIN_TIMEOUT: Duration = Duration::from_secs(1);

struct HookInput {
    source: Option<String>,
    session: Option<String>,
    cwd: Option<PathBuf>,
    /// Each agent reads the index in its own shape (plain text, JSON envelope).
    dialect: crate::nudge::Dialect,
}

/// Reads the agent hook JSON from stdin. Claude Code and Cursor run
/// `sai memory context` on session start (including after compaction) and
/// always close stdin once the hook payload is written. When stdin is a TTY
/// (an interactive shell) we skip it entirely. A pipe that stays open without
/// writing is abandoned after [`STDIN_TIMEOUT`] instead of hanging the whole
/// command. A missing, empty or non-JSON payload is ignored silently.
fn read_hook_input() -> Option<HookInput> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return None;
    }
    // Reading in a thread lets us give up on a silent pipe; the reader stays
    // blocked until the process exits, which is fine for a one-shot command.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let read = stdin.lock().take(STDIN_MAX_BYTES).read_to_end(&mut buf);
        let _ = tx.send(read.map(|_| buf));
    });
    let buf = rx.recv_timeout(STDIN_TIMEOUT).ok()?.ok()?;
    if buf.is_empty() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&buf).ok()?;
    let source = value
        .get("source")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    // Cursor names the project with its first workspace folder, Antigravity
    // with `workspacePaths`.
    let cwd = value
        .get("cwd")
        .and_then(serde_json::Value::as_str)
        .or_else(|| first_path(&value, "workspace_roots"))
        .or_else(|| first_path(&value, "workspacePaths"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir());
    let dialect = crate::nudge::pinned_dialect().unwrap_or_else(|| {
        if value.get("cursor_version").is_some() || value.get("conversation_id").is_some() {
            crate::nudge::Dialect::Cursor
        } else if value.get("conversationId").is_some() {
            crate::nudge::Dialect::Antigravity
        } else {
            crate::nudge::Dialect::Claude
        }
    });
    let session = value
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    Some(HookInput {
        source,
        session,
        cwd,
        dialect,
    })
}

fn first_path<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(serde_json::Value::as_array)
        .and_then(|paths| paths.first())
        .and_then(serde_json::Value::as_str)
}

fn local_time(at: chrono::DateTime<chrono::Utc>) -> String {
    at.with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M %:z")
        .to_string()
}

/// `1 memory`, `2 memories`.
pub(crate) fn memories(count: u64) -> String {
    format!("{count} {}", if count == 1 { "memory" } else { "memories" })
}

fn print_memory_line(m: &Memory) {
    let scope = m.project_name.as_deref().unwrap_or("global");
    crate::out!(
        "{}  {}  {} {}  {}",
        crate::style::cyan(short_id(m.id)),
        crate::style::dim(
            m.updated_at
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d")
        ),
        crate::style::dim(format!("[{:?}]", m.kind)),
        crate::style::bold(&m.title),
        crate::style::dim(format!("({scope})"))
    );
}

pub fn run(cmd: MemoryCommand) -> CliResult<()> {
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
    };
    if let MemoryCommand::Nudge(HookArgs { dialect })
    | MemoryCommand::Context {
        hook: HookArgs { dialect },
        ..
    } = &cmd
        && let Some(dialect) = dialect
    {
        crate::nudge::pin_dialect(*dialect);
    }
    if matches!(cmd, MemoryCommand::Nudge(_)) {
        // Tool events need the database; the other hooks answer from stdin.
        if let Some(event) = crate::nudge::run() {
            if event.event() == "PreToolUse" {
                runtime()?.block_on(crate::recall::guard(event));
            } else {
                runtime()?.block_on(crate::recall::run(event));
            }
        }
        return Ok(());
    }
    runtime()?.block_on(run_async(cmd))
}

/// Anchors the memory to its files after saving; a Git failure is reported
/// but never undoes the save.
async fn anchor_saved(
    db: &Db,
    saved: &saispace_core::Memory,
    project: Option<&Project>,
    files: &[String],
) {
    let root = project.map_or_else(
        || std::env::current_dir().unwrap_or_default(),
        |p| PathBuf::from(&p.path),
    );
    if let Err(err) = db.anchor_memory(saved.id, &root, files).await {
        eprintln!("anchors not saved: {err}");
        return;
    }
    let anchored = db.memory_anchors(saved.id).await.map_or(0, |a| a.len());
    if anchored < files.len() {
        eprintln!(
            "warning: {anchored} of {} files anchored: --file takes files inside the Git repository of {} with at least one commit",
            files.len(),
            root.display()
        );
    }
}

struct SaveRequest {
    title: String,
    content: String,
    kind: Option<String>,
    topic: Option<String>,
    global: bool,
    personal: bool,
    triggers: Vec<String>,
    supersedes: Option<Uuid>,
    files: Vec<String>,
    forbidden: Forbidden,
}

/// Rejects a supersede that would fail after the replacement's visibility is
/// already written.
async fn validate_supersede(
    db: &Db,
    old: Uuid,
    replacement: &Memory,
    personal: bool,
) -> CliResult<()> {
    let previous = db.get_memory(old).await?;
    if previous.superseded_by.is_some() {
        return Err(CliError::Usage(format!(
            "memory {} was already superseded",
            short_id(old)
        )));
    }
    let scope = if personal {
        Visibility::Personal
    } else {
        replacement.scope
    };
    if previous.project_id != replacement.project_id || previous.scope != scope {
        return Err(CliError::Usage(
            "superseded and replacement must share project and visibility".to_string(),
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // one linear save: scope, anchors, activity, supersede.
async fn save(db: &Db, request: SaveRequest) -> CliResult<Uuid> {
    let SaveRequest {
        title,
        content,
        kind,
        topic,
        global,
        personal,
        triggers,
        supersedes,
        files,
        forbidden,
    } = request;
    // Validate before saving, so a bad trigger never leaves a half-saved memory.
    saispace_core::recall::normalize_triggers(&triggers).map_err(CliError::Usage)?;
    let kind = match kind {
        Some(raw) => MemoryKind::parse(&raw)
            .ok_or_else(|| CliError::Usage(format!("unknown memory kind '{raw}'")))?,
        None => forbidden.as_core().default_kind(),
    };
    let content = if content == "-" {
        std::io::read_to_string(std::io::stdin())?
    } else {
        content
    };
    let guards = forbidden.guards(kind, &title, &content)?;
    let project = if global {
        None
    } else {
        let project = current_project(db, true).await?;
        if project.is_none() {
            return Err(CliError::Usage(
                "this directory cannot be a project (home, ~/Dev, temporary and cache folders never are): cd into the project folder or use --global for cross-project knowledge".to_string(),
            ));
        }
        project
    };
    let saved = db
        .save_memory(SaveMemoryInput {
            project_id: project.as_ref().map(|p| p.id),
            project_name: None,
            kind,
            title,
            content,
            topic_key: topic,
        })
        .await?;
    // Apply the scope before superseding: the old and replacement memories
    // must share it, and a failed supersede must not leave the replacement
    // exportable.
    if personal {
        db.set_memory_scope(saved.id, Visibility::Personal).await?;
    }
    // The row is committed at this point, so its activity must be recorded
    // even when the supersede check rejects the replacement.
    // The save is committed, so its anchors must match the stored content even
    // when the activity record or the supersede check fails.
    anchor_saved(db, &saved, project.as_ref(), &files).await;
    let action = if saved.created_at == saved.updated_at {
        ActionKind::Create
    } else {
        ActionKind::Update
    };
    db.record_activity(RecordActivityInput {
        project_id: saved.project_id,
        actor: actor(),
        action,
        entity: EntityKind::Memory,
        entity_id: Some(saved.id),
        details: Some(serde_json::json!({ "title": saved.title })),
    })
    .await?;
    // Print before the supersede check: a rejected save still tells the caller
    // which committed row to reconcile.
    print_memory_line(&saved);
    if let Some(old) = supersedes
        && old != saved.id
    {
        validate_supersede(db, old, &saved, personal).await?;
    }
    // Replacing a topic updates that row, so only a different id is archived.
    if let Some(old) = supersedes
        && old != saved.id
    {
        db.supersede_memory(old, saved.id).await?;
        crate::out!("replaced {} (kept for audit)", short_id(old));
    }
    if !triggers.is_empty() {
        let set = db.renew_triggers(saved.id, &triggers).await?;
        crate::out!("triggers: {}", set.join(" · "));
    }
    let has_new_guard = add_guards(db, &saved, &guards, &forbidden).await?;
    if !has_new_guard
        && action == ActionKind::Create
        && guards.is_empty()
        && triggers.iter().all(|trigger| !is_guard(trigger))
        && matches!(kind, MemoryKind::Preference | MemoryKind::Bugfix)
    {
        crate::out!(
            "guard: none. Does it always forbid a command, a file or some code? Then run `sai memory edit {} --never-run '<command>'` (`'git commit on main'` for one branch, `--never-edit '<glob>'`, `--never-write '<glob>: <code>'`).",
            short_id(saved.id)
        );
    }
    let linked: Vec<String> = db
        .memory_links(saved.id)
        .await?
        .iter()
        .filter(|l| l.direction == LinkDirection::Out && l.relation == MemoryRelation::Related)
        .map(|l| format!("{} {}", short_id(l.id), l.title))
        .collect();
    if !linked.is_empty() {
        crate::out!("linked with: {}", linked.join(" · "));
    }
    let similar = db.similar_memories(&saved, 3).await?;
    if !similar.is_empty() {
        crate::out!(
            "look-alikes (update with the same --topic or merge them with `sai memory merge <id> <id>`):"
        );
        for s in &similar {
            // Reusing a topic only updates within the same scope: a global
            // memory's key saved from a project would create a new row.
            if s.topic_key.is_empty() || s.hit.project_id != saved.project_id {
                crate::out!("  {}  {}", short_id(s.hit.id), s.hit.title);
            } else {
                crate::out!(
                    "  {}  {}  (use --topic {} to update it)",
                    short_id(s.hit.id),
                    s.hit.title,
                    s.topic_key
                );
            }
        }
    }
    Ok(saved.id)
}

async fn list(
    db: &Db,
    kind: Option<String>,
    all: bool,
    limit: i64,
    include_superseded: bool,
    json: bool,
) -> CliResult<()> {
    let target_kind = match kind.as_deref() {
        Some(raw) => Some(
            MemoryKind::parse(raw)
                .ok_or_else(|| CliError::Usage(format!("unknown memory kind '{raw}'")))?,
        ),
        None => None,
    };
    let project = current_project(db, false).await?;
    let scope = if all {
        MemoryScope::All
    } else {
        MemoryScope::for_project(project.as_ref().map(|p| p.id))
    };
    let memories = db
        .recent_memories_with(scope, target_kind, limit, include_superseded)
        .await?;
    if json {
        crate::out!("{}", serde_json::to_string_pretty(&memories)?);
        return Ok(());
    }
    if memories.is_empty() {
        crate::out!("{}", crate::style::dim("No memories."));
        return Ok(());
    }
    let header = if all {
        format!("# Memories of every project · {}", memories.len())
    } else if let Some(p) = &project {
        format!("# {} memories · {}", p.name, memories.len())
    } else {
        format!("# Global memories · {}", memories.len())
    };
    crate::out!("{header}");
    let mut groups: Vec<(MemoryKind, Vec<&Memory>)> = Vec::new();
    for m in &memories {
        if let Some((_, list)) = groups.iter_mut().find(|(k, _)| *k == m.kind) {
            list.push(m);
        } else {
            groups.push((m.kind, vec![m]));
        }
    }
    for (kind, items) in groups {
        crate::out!("\n## {}", kind_label(kind));
        for m in items {
            print_memory_line(m);
        }
    }
    Ok(())
}

async fn touch_memories_or_warn(db: &Db, ids: &[Uuid]) {
    if let Err(err) = db.touch_memories(ids).await {
        eprintln!("warning: could not update memory usage: {err}");
    }
}

async fn search(
    db: &Db,
    query: &str,
    all: bool,
    limit: i64,
    include_superseded: bool,
    json: bool,
) -> CliResult<()> {
    let scope = if all {
        MemoryScope::All
    } else {
        MemoryScope::for_project(current_project(db, false).await?.map(|p| p.id))
    };
    let hits = db
        .search_scoped_with(query, scope, Some(limit), include_superseded)
        .await?;
    let memory_ids: Vec<Uuid> = hits
        .iter()
        .filter(|h| h.kind == SearchKind::Memory)
        .map(|h| h.id)
        .collect();
    touch_memories_or_warn(db, &memory_ids).await;
    if json {
        crate::out!("{}", serde_json::to_string_pretty(&hits)?);
    } else {
        for h in &hits {
            // Memories print their short id; rules keep the full
            // one, which their own commands expect.
            let id = if h.kind == SearchKind::Memory {
                short_id(h.id)
            } else {
                h.id.to_string()
            };
            let anchor = match h.anchor.as_deref() {
                Some("orphaned") => format!("  {}", crate::style::red("orphaned file")),
                Some("stale") => format!("  {}", crate::style::yellow("stale file")),
                _ => String::new(),
            };
            crate::out!(
                "{}  {}  {}{}\n    {}",
                crate::style::dim(format!("[{:?}]", h.kind)),
                crate::style::cyan(id),
                crate::style::bold(&h.title),
                anchor,
                crate::style::dim(excerpt(&h.snippet, 200))
            );
        }
        if hits.is_empty() {
            crate::out!("{}", crate::style::dim("no results"));
        }
    }
    Ok(())
}

async fn merge(
    db: &Db,
    raw_ids: &[String],
    title: String,
    content: String,
    kind: Option<&str>,
    topic: Option<String>,
) -> CliResult<()> {
    let mut ids = Vec::with_capacity(raw_ids.len());
    for raw in raw_ids {
        ids.push(db.resolve_memory_id(raw).await?);
    }
    let kind = kind
        .map(|k| {
            MemoryKind::parse(k)
                .ok_or_else(|| CliError::Usage(format!("unknown memory kind '{k}'")))
        })
        .transpose()?;
    let content = if content == "-" {
        std::io::read_to_string(std::io::stdin())?
    } else {
        content
    };
    let merged = db
        .consolidate_memories(ConsolidateInput {
            ids: ids.clone(),
            title,
            content,
            kind,
            topic_key: topic,
        })
        .await?;
    db.record_activity(RecordActivityInput {
        project_id: merged.project_id,
        actor: actor(),
        action: ActionKind::Update,
        entity: EntityKind::Memory,
        entity_id: Some(merged.id),
        details: Some(serde_json::json!({ "title": merged.title, "consolidated": ids.len() })),
    })
    .await?;
    print_memory_line(&merged);
    crate::out!(
        "archived into it: {}",
        ids.iter()
            .filter(|id| **id != merged.id)
            .map(|id| short_id(*id))
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(())
}

fn print_tidy_plan(plan: &saispace_core::db::memory_tidy::TidyPlan, days: i64, apply: bool) {
    let done = |what: &'static str| if apply { what } else { "" };
    if !plan.duplicates.is_empty() {
        crate::out!(
            "# Look-alikes{} · {}",
            done(", merged"),
            plan.duplicates.len()
        );
        for pair in &plan.duplicates {
            crate::out!(
                "- {} {} ≈ {} {}",
                short_id(pair.a.id),
                excerpt(&pair.a.title, 60),
                short_id(pair.b.id),
                excerpt(&pair.b.title, 60)
            );
        }
    }
    if !plan.conflicts.is_empty() {
        crate::out!(
            "# Contradictions, keep the valid one: `sai memory rm <wrong id>`, or save it with `supersedes` · {}",
            plan.conflicts.len()
        );
        for conflict in &plan.conflicts {
            crate::out!(
                "- {} {} ≠ {} {} ({})",
                short_id(conflict.a.id),
                excerpt(&conflict.a.title, 60),
                short_id(conflict.b.id),
                excerpt(&conflict.b.title, 60),
                conflict.reason.label()
            );
        }
    }
    if !plan.surplus_sessions.is_empty() {
        crate::out!(
            "# Surplus session summaries{} · {}",
            done(", archived"),
            plan.surplus_sessions.len()
        );
        for m in &plan.surplus_sessions {
            print_memory_line(m);
        }
    }
    if !plan.orphans.is_empty() {
        crate::out!("# Orphans with a project{}", done(", linked"));
        for (group, project) in &plan.orphans {
            crate::out!(
                "- {} ({}) → {}",
                group.project_name,
                group.count,
                project.name
            );
        }
    }
    if !plan.stale.is_empty() {
        crate::out!(
            "# Unused for {days} days, review only · {}",
            plan.stale.len()
        );
        for m in &plan.stale {
            print_memory_line(m);
        }
    }
}

async fn tidy(db: &Db, apply: bool, days: i64, all: bool, json: bool) -> CliResult<()> {
    let scope = if all {
        MemoryScope::All
    } else {
        MemoryScope::for_project(current_project(db, false).await?.map(|p| p.id))
    };
    let plan = db
        .tidy_plan(
            scope,
            days,
            i64::try_from(saispace_core::KEEP_SESSIONS).unwrap_or(3),
        )
        .await?;
    let result = if apply {
        Some(db.apply_tidy(&plan).await?)
    } else {
        None
    };
    if json {
        crate::out!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "plan": plan, "applied": result }))?
        );
        return Ok(());
    }
    if plan.is_empty() {
        crate::out!("all good");
        return Ok(());
    }
    print_tidy_plan(&plan, days, apply);
    if let Some(r) = result {
        crate::out!(
            "\ndone: {} merged, {} sessions archived, {} orphans linked",
            r.merged,
            r.archived_sessions,
            r.attached_orphans
        );
    } else {
        crate::out!("\nNothing changed. Apply with: sai memory tidy --apply");
    }
    Ok(())
}

async fn rm(db: &Db, id: Uuid) -> CliResult<()> {
    let memory = db.get_memory(id).await?;
    db.delete_memory(id).await?;
    db.record_activity(RecordActivityInput {
        project_id: memory.project_id,
        actor: actor(),
        action: ActionKind::Delete,
        entity: EntityKind::Memory,
        entity_id: Some(id),
        details: Some(serde_json::json!({ "title": memory.title })),
    })
    .await?;
    crate::out!("deleted {}  {}", short_id(memory.id), memory.title);
    Ok(())
}

async fn stale(
    db: &Db,
    days: i64,
    keep_sessions: i64,
    all: bool,
    json: bool,
    prune_sessions: bool,
) -> CliResult<()> {
    let scope = if all {
        MemoryScope::All
    } else {
        MemoryScope::for_project(current_project(db, false).await?.map(|p| p.id))
    };
    let mut report = db.stale_report(scope, days, keep_sessions).await?;
    if prune_sessions {
        for m in &report.surplus_sessions {
            db.delete_memory(m.id).await?;
            db.record_activity(RecordActivityInput {
                project_id: m.project_id,
                actor: actor(),
                action: ActionKind::Delete,
                entity: EntityKind::Memory,
                entity_id: Some(m.id),
                details: Some(serde_json::json!({ "title": m.title })),
            })
            .await?;
            if !json {
                crate::out!("deleted {}  {}", short_id(m.id), m.title);
            }
        }
        report.surplus_sessions.clear();
    }
    if json {
        crate::out!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if report.stale.is_empty() && report.surplus_sessions.is_empty() {
        crate::out!("nothing to review");
        return Ok(());
    }
    crate::out!("# Unused for {days} days · {}", report.stale.len());
    if report.stale.is_empty() {
        crate::out!("none");
    } else {
        for m in &report.stale {
            print_memory_line(m);
        }
        crate::out!("review it with `sai memory get <id>` or delete it with `sai memory rm <id>`");
    }
    crate::out!(
        "\n# Surplus session summaries · {}",
        report.surplus_sessions.len()
    );
    if report.surplus_sessions.is_empty() {
        crate::out!("none");
    } else {
        for m in &report.surplus_sessions {
            print_memory_line(m);
        }
    }
    Ok(())
}

async fn edit(
    db: &Db,
    id: Uuid,
    title: Option<String>,
    content: Option<String>,
    kind: Option<&str>,
    topic: Option<String>,
    triggers: Option<&[String]>,
) -> CliResult<()> {
    let fields_changed = title.is_some() || content.is_some() || kind.is_some() || topic.is_some();
    if !fields_changed && triggers.is_none() {
        return Err(CliError::Usage(
            "pass at least one field to change (--title, --content, --kind, --topic, --trigger, --no-triggers)"
                .to_string(),
        ));
    }
    if let Some(list) = triggers {
        saispace_core::recall::normalize_triggers(list).map_err(CliError::Usage)?;
    }
    if !fields_changed {
        let memory = db.get_memory(id).await?;
        if let Some(list) = triggers {
            let set = db.set_memory_triggers(id, list).await?;
            db.record_activity(RecordActivityInput {
                project_id: memory.project_id,
                actor: actor(),
                action: ActionKind::Update,
                entity: EntityKind::Memory,
                entity_id: Some(id),
                details: Some(serde_json::json!({ "title": memory.title, "triggers": set.len() })),
            })
            .await?;
            print_memory_line(&memory);
            crate::out!(
                "triggers: {}",
                if set.is_empty() {
                    "none".to_string()
                } else {
                    set.join(" · ")
                }
            );
        }
        return Ok(());
    }
    let parsed_kind = match kind {
        Some(k) => Some(
            MemoryKind::parse(k)
                .ok_or_else(|| CliError::Usage(format!("unknown memory kind '{k}'")))?,
        ),
        None => None,
    };
    let content = match content {
        Some(c) if c == "-" => Some(std::io::read_to_string(std::io::stdin())?),
        Some(c) => Some(c),
        None => None,
    };
    let updated = db
        .update_memory(
            id,
            UpdateMemoryInput {
                title,
                content,
                kind: parsed_kind,
                topic_key: topic,
            },
        )
        .await?;
    db.record_activity(RecordActivityInput {
        project_id: updated.project_id,
        actor: actor(),
        action: ActionKind::Update,
        entity: EntityKind::Memory,
        entity_id: Some(updated.id),
        details: Some(serde_json::json!({ "title": updated.title })),
    })
    .await?;
    print_memory_line(&updated);
    if let Some(list) = triggers {
        let set = db.set_memory_triggers(id, list).await?;
        crate::out!(
            "triggers: {}",
            if set.is_empty() {
                "none".to_string()
            } else {
                set.join(" · ")
            }
        );
    }
    Ok(())
}

/// Whether the lesson got a guard that it had not.
async fn add_guards(
    db: &Db,
    lesson: &Memory,
    guards: &[String],
    forbidden: &Forbidden,
) -> CliResult<bool> {
    let told = db.add_guards(lesson, guards).await?;
    if let Some(told) = &told {
        crate::out!("guard: {told}");
        if let Some(note) = forbidden.as_core().literal_note() {
            crate::out!("note: {note}");
        }
    }
    Ok(told.is_some())
}

async fn list_orphans(db: &Db) -> CliResult<()> {
    let groups = db.orphan_memory_groups().await?;
    if groups.is_empty() {
        crate::out!("no orphan memories");
    } else {
        for g in &groups {
            crate::out!(
                "{}  ({} {})  {}",
                g.project_name,
                g.count,
                if g.count == 1 { "memory" } else { "memories" },
                g.last_updated.format("%Y-%m-%d %H:%M")
            );
        }
    }
    Ok(())
}

async fn link_orphans(db: &Db, project_name: &str, path: Option<PathBuf>) -> CliResult<()> {
    let target = match path {
        Some(p) => p,
        None => std::env::current_dir()?,
    };
    let target = target.canonicalize().unwrap_or(target);
    if !target.is_dir() {
        return Err(CliError::Usage(format!(
            "{} is not a folder",
            target.display()
        )));
    }
    let project = db.project_for_path(&target, true).await?.ok_or_else(|| {
        CliError::Usage(
            "this directory is not a project: it could not be resolved or registered".to_string(),
        )
    })?;
    let linked = db.link_orphans_to_project(project_name, project.id).await?;
    db.record_activity(RecordActivityInput {
        project_id: Some(project.id),
        actor: actor(),
        action: ActionKind::Update,
        entity: EntityKind::Memory,
        entity_id: None,
        details: Some(serde_json::json!({
            "project_name": project_name,
            "linked": linked,
        })),
    })
    .await?;
    crate::out!("{} linked to {}", memories(linked), project.name);
    Ok(())
}

async fn set_pinned(db: &Db, id: Uuid, pinned: bool) -> CliResult<()> {
    let memory = db.set_memory_pinned(id, pinned).await?;
    db.record_activity(RecordActivityInput {
        project_id: memory.project_id,
        actor: actor(),
        action: ActionKind::Update,
        entity: EntityKind::Memory,
        entity_id: Some(id),
        details: Some(serde_json::json!({ "title": memory.title, "pinned": pinned })),
    })
    .await?;
    crate::out!(
        "{} {}",
        if pinned { "pinned" } else { "unpinned" },
        short_id(id)
    );
    Ok(())
}

fn spawn_kpi_snapshot(db_path: &Path) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["kpi", "snapshot", "--existing-only"])
        .env("SAISPACE_DB_PATH", db_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
    }
    let _ = cmd.spawn();
}

/// Lets one process per day start the snapshot: sessions that start together
/// (startup + compact, or two projects) would otherwise each run a full
/// computation. Claims from earlier days are removed on the way.
fn claim_snapshot_day(db_path: &Path, day: &str) -> bool {
    let Some(dir) = db_path.parent() else {
        return false;
    };
    let claim = dir.join(format!("kpi-snapshot.{day}.claim"));
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("kpi-snapshot.")
                && name.ends_with(".claim")
                && entry.path() != claim
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&claim)
        .is_ok()
}

async fn context(
    db: &Db,
    db_path: &Path,
    limit: i64,
    json: bool,
    source: Option<String>,
    max_bytes: Option<usize>,
) -> CliResult<()> {
    let budget = max_bytes.unwrap_or_else(saispace_core::memory_render::context_budget_from_env);
    // An explicit --source flag wins; otherwise sniff the hook payload that
    // Claude Code pipes on stdin.
    let hook = if source.is_some() {
        None
    } else {
        read_hook_input()
    };
    let source = source.or_else(|| hook.as_ref().and_then(|h| h.source.clone()));
    // A resumed or forked session replays its transcript, index included:
    // printing it again only pays for a second copy.
    if matches!(source.as_deref(), Some("resume" | "fork")) && !json {
        return Ok(());
    }
    let is_compact = source.as_deref() == Some("compact");
    if is_compact && let Some(session) = hook.as_ref().and_then(|h| h.session.as_deref()) {
        crate::recall::forget_shown(session);
    }
    let project = match hook.as_ref().and_then(|h| h.cwd.clone()) {
        Some(cwd) => current_project_at(db, false, cwd).await?,
        None => current_project(db, false).await?,
    };
    let scope = MemoryScope::for_project(project.as_ref().map(|p| p.id));
    let mut context = db.memory_context(scope, limit).await?;
    let hosts = saispace_core::recall::detect_hosts(|key| std::env::var(key).ok());
    db.attach_environment(&mut context, scope, &hosts).await?;
    db.attach_temporary(&mut context, chrono::Utc::now())
        .await?;
    if json {
        let mut value = serde_json::to_value(&context)?;
        if is_compact && let Some(obj) = value.as_object_mut() {
            obj.insert(
                "notice".to_string(),
                serde_json::Value::String(render_compact_notice().trim_end().to_string()),
            );
        }
        crate::out!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        // The compact notice is printed on top, so it is paid for out of the
        // budget and the complete text is capped again: a tiny budget must not
        // be overrun by the notice itself.
        let notice = is_compact.then(render_compact_notice);
        let reserve = notice.as_ref().map_or(0, |text| text.len() + 1);
        let index =
            render_context_within(project.as_ref(), &context, budget.saturating_sub(reserve));
        let text = match notice {
            Some(notice) => {
                let composed = format!("{notice}\n{}", index.trim_end());
                saispace_core::memory_render::cap_bytes(&composed, budget)
            }
            None => index.trim_end().to_string(),
        };
        // Each agent reads the index in its own shape; Claude is plain text.
        // The installer can pin the dialect (`--dialect`), and a
        // hook whose stdin timed out must still honour that choice.
        let dialect = crate::nudge::pinned_dialect()
            .or_else(|| hook.as_ref().map(|h| h.dialect))
            .unwrap_or(crate::nudge::Dialect::Claude);
        crate::out!("{}", crate::nudge::context_response(dialect, &text));
    }
    let _ = std::io::stdout().flush();

    let now = chrono::Utc::now();
    let day = now.format("%Y-%m-%d").to_string();
    let scope_id = project
        .as_ref()
        .map_or_else(|| "global".to_string(), |p| p.id.to_string());
    if matches!(db.has_snapshot_for_day(&day, &scope_id).await, Ok(false))
        && claim_snapshot_day(db_path, &day)
    {
        spawn_kpi_snapshot(db_path);
    }
    Ok(())
}

async fn get(db: &Db, id: &str, json: bool) -> CliResult<()> {
    let memory = db.get_memory(db.resolve_memory_id(id).await?).await?;
    let links = db.memory_links(memory.id).await?;
    let triggers = db.memory_triggers(memory.id).await?;
    let anchors = db.memory_anchors(memory.id).await?;
    let expires_at = db.memory_expiry(memory.id).await?;
    touch_memories_or_warn(db, &[memory.id]).await;
    if json {
        let anchored: Vec<serde_json::Value> = anchors
            .iter()
            .map(|a| serde_json::json!({ "file": a.file_path, "state": a.state.as_str() }))
            .collect();
        let value = serde_json::json!({
            "memory": memory,
            "links": links,
            "triggers": triggers,
            "anchors": anchored,
            "expires_at": expires_at,
        });
        crate::out!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        crate::out!("{}", render_memory(&memory, &links).trim_end());
        if let Some(at) = expires_at {
            crate::out!(
                "\n{} {}",
                if at <= chrono::Utc::now() {
                    "Expired:"
                } else {
                    "Expires:"
                },
                local_time(at)
            );
        }
        if !triggers.is_empty() {
            crate::out!("\nTriggers: {}", triggers.join(" · "));
        }
        if !anchors.is_empty() {
            let list: Vec<String> = anchors
                .iter()
                .map(|a| format!("{} ({})", a.file_path, a.state.as_str()))
                .collect();
            crate::out!("Anchors: {}", list.join(" · "));
        }
    }
    Ok(())
}

/// Reindexes the repository behind a memory's symbol anchors, so a refresh
/// never records hashes from an outdated index.
async fn index_anchored_repo(db: &Db, id: Uuid) -> CliResult<Vec<String>> {
    let symbols = db.symbol_anchor_status(id).await?;
    let file_anchors = db.memory_anchors(id).await?;
    let stored: std::collections::BTreeSet<String> = symbols
        .iter()
        .map(|symbol| symbol.repo_root.clone())
        .chain(file_anchors.iter().map(|anchor| anchor.repo_root.clone()))
        .filter(|root| !root.is_empty())
        .collect();
    let roots: std::collections::BTreeSet<PathBuf> = symbols
        .iter()
        .filter(|symbol| !symbol.repo_root.is_empty())
        .filter_map(|symbol| saispace_core::db::memory_anchors::native_root(&symbol.repo_root))
        .filter(|root| root.is_dir())
        .collect();
    let file_roots: std::collections::BTreeSet<PathBuf> = file_anchors
        .iter()
        .filter_map(|anchor| saispace_core::db::memory_anchors::native_root(&anchor.repo_root))
        .filter(|root| root.is_dir())
        .collect();
    if roots.is_empty() && file_roots.is_empty() {
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        return Err(CliError::Usage(
            "the anchored symbols have no repository; re-anchor them from their checkout"
                .to_string(),
        ));
    }
    // A file-only memory needs no index, so it can refresh from anywhere.
    if !symbols.is_empty() {
        // A workspace without Git still has symbol anchors; run from inside it.
        // A file anchor alone may be the only reachable part of the memory.
        let cwd = std::env::current_dir()?.canonicalize();
        let inside = cwd.as_ref().is_ok_and(|cwd| {
            let git_root = saispace_core::db::memory_anchors::repo_root(cwd);
            roots.iter().chain(file_roots.iter()).any(|root| {
                let root = root.canonicalize().unwrap_or_else(|_| root.clone());
                match &git_root {
                    // A nested checkout has its own root; a prefix match
                    // would let it refresh the parent's baselines.
                    Some(git_root) => git_root == &root || cwd == &root,
                    None => cwd.starts_with(&root),
                }
            })
        });
        if !inside {
            return Err(CliError::Usage(
                "the anchored files are not in this workspace; run the refresh from theirs"
                    .to_string(),
            ));
        }
    }
    let mut first_error = None;
    let mut indexed_any = false;
    for root in &roots {
        match saispace_core::anchor::index_repo(db, root, false).await {
            Ok(_) => indexed_any = true,
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }
    if let Some(err) = &first_error {
        if !indexed_any && file_roots.is_empty() {
            return Err(CliError::Usage(format!(
                "cannot index the anchored checkout: {err}"
            )));
        }
        eprintln!("warning: one anchored checkout could not be indexed: {err}");
    }
    Ok(stored.into_iter().collect())
}

async fn anchors(db: &Db, refresh: Option<String>, limit: i64, json: bool) -> CliResult<()> {
    if refresh.is_none() && limit <= 0 {
        return Err(CliError::Usage(
            "--limit must be greater than zero".to_string(),
        ));
    }
    if let Some(raw) = refresh {
        let id = db.resolve_memory_id(&raw).await?;
        let allowed = index_anchored_repo(db, id).await?;
        let (files, symbols) = db.reanchor_memory_counts_in(id, Some(&allowed)).await?;
        crate::out!(
            "{} re-anchored · {} file{} · {} symbol anchor{}",
            short_id(id),
            files,
            if files == 1 { "" } else { "s" },
            symbols,
            if symbols == 1 { "" } else { "s" }
        );
        return Ok(());
    }
    let stale = db.stale_anchors(limit).await?;
    if json {
        let rows: Vec<serde_json::Value> = stale
            .iter()
            .map(|row| {
                serde_json::json!({
                    "id": row.memory_id,
                    "title": row.title,
                    "file": row.file_path,
                    "state": row.state.as_str(),
                })
            })
            .collect();
        crate::out!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if stale.is_empty() {
        crate::out!(
            "{}",
            crate::style::dim("every anchor still matches its commit")
        );
        return Ok(());
    }
    for row in &stale {
        let label = match row.state {
            saispace_core::AnchorState::Orphaned => crate::style::red("orphaned"),
            _ => crate::style::yellow("stale"),
        };
        crate::out!(
            "{}  {}  {}  {}",
            crate::style::cyan(short_id(row.memory_id)),
            label,
            row.file_path,
            crate::style::dim(&row.title)
        );
    }
    crate::out!("\nAfter checking it: `sai memory anchors --refresh <id>`");
    Ok(())
}

async fn connect(db: &Db, from: &str, to: &str, relation: &str) -> CliResult<()> {
    let relation = MemoryRelation::parse(relation)
        .filter(|r| *r != MemoryRelation::Supersedes)
        .ok_or_else(|| {
            CliError::Usage(format!(
                "invalid relation '{relation}': use related or depends_on (merge creates supersedes)"
            ))
        })?;
    let from = db.resolve_memory_id(from).await?;
    let to = db.resolve_memory_id(to).await?;
    let added = db.link_memories(from, to, relation).await?;
    crate::out!(
        "{} {} → {} ({})",
        if added { "linked" } else { "already linked" },
        short_id(from),
        short_id(to),
        relation.as_str()
    );
    Ok(())
}

async fn dupes(db: &Db, all: bool) -> CliResult<()> {
    let scope = if all {
        MemoryScope::All
    } else {
        MemoryScope::for_project(current_project(db, false).await?.map(|p| p.id))
    };
    let pairs = db.duplicate_pairs(scope, 50).await?;
    if pairs.is_empty() {
        crate::out!("no duplicates");
    } else {
        for pair in &pairs {
            crate::out!("{}  {}", short_id(pair.a.id), pair.a.title);
            crate::out!("  ≈ {}  {}", short_id(pair.b.id), pair.b.title);
        }
        crate::out!("merge them with `sai memory merge <id> <id> --title … --content -`");
    }
    Ok(())
}

fn print_import_report(report: &ImportReport, json: bool) -> CliResult<()> {
    if json {
        crate::out!("{}", serde_json::to_string_pretty(report)?);
        return Ok(());
    }
    if report.dry_run {
        crate::out!("dry run: nothing was written");
    }
    crate::out!("read: {}", report.read);
    crate::out!("imported: {}", report.imported);
    crate::out!("skipped: {} (unchanged)", report.omitted);
    crate::out!("redacted: {} (secrets)", report.redacted);
    crate::out!("linked to projects: {}", report.linked_to_projects);
    if !report.skipped.is_empty() {
        crate::out!("discarded: {}", report.skipped.len());
        for reason in &report.skipped {
            crate::out!("  {reason}");
        }
    }
    Ok(())
}

async fn import_engram(db: &Db, args: EngramImportArgs) -> CliResult<()> {
    let source = match args.path {
        Some(path) => path,
        None => crate::setup::home_dir()?.join(".engram").join("engram.db"),
    };
    let options = EngramImportOptions {
        project: args.project,
        dry_run: args.dry_run,
    };
    let report = db.import_engram(&source, &options).await?;
    print_import_report(&report, args.json)
}

async fn import_claude_mem(db: &Db, args: ClaudeMemImportArgs) -> CliResult<()> {
    let source = if let Some(path) = args.path {
        path
    } else {
        let home = saispace_core::home_dir();
        default_claude_mem_path(home.as_deref())
            .ok_or_else(|| CliError::Usage("HOME is not set".to_string()))?
    };
    let options = ClaudeMemImportOptions {
        project: args.project,
        dry_run: args.dry_run,
    };
    let report = db.import_claude_mem(&source, &options).await?;
    print_import_report(&report, args.json)
}

async fn import_claude_code(db: &Db, args: ClaudeCodeImportArgs) -> CliResult<()> {
    let source = if let Some(path) = args.path {
        path
    } else {
        let home = saispace_core::home_dir();
        default_claude_code_path(home.as_deref())
            .ok_or_else(|| CliError::Usage("HOME is not set".to_string()))?
    };
    let options = ClaudeCodeImportOptions {
        project: args.project,
        dry_run: args.dry_run,
    };
    let report = db.import_claude_code(&source, &options).await?;
    print_import_report(&report, args.json)
}

/// Sets (`Some`) or clears (`None`) a memory's expiry and prints it.
async fn set_until(db: &Db, id: Uuid, until: Option<&str>) -> CliResult<()> {
    let at = until
        .map(|raw| saispace_core::db::memory_expiry::parse_until(raw, chrono::Utc::now()))
        .transpose()?;
    db.set_memory_expiry(id, at).await?;
    crate::out!(
        "expires: {}",
        at.map_or_else(|| "never".to_string(), local_time,)
    );
    Ok(())
}

#[allow(clippy::too_many_lines)] // one arm per subcommand
async fn run_async(cmd: MemoryCommand) -> CliResult<()> {
    let db_path = default_db_path()?;
    let db = Db::open(&db_path).await?;
    match cmd {
        MemoryCommand::Save {
            title,
            content,
            kind,
            topic,
            global,
            triggers,
            until,
            personal,
            supersedes,
            files,
            forbidden,
        } => {
            // Parse first so a bad date never leaves a half-saved memory.
            if let Some(raw) = &until {
                saispace_core::db::memory_expiry::parse_until(raw, chrono::Utc::now())?;
            }
            let supersedes = match supersedes {
                Some(raw) => Some(db.resolve_memory_id(&raw).await?),
                None => None,
            };
            if let Some(old) = supersedes {
                let previous = db.get_memory(old).await?;
                // An explicit --personal wins; only when it is absent does a
                // reused topic keep the scope of the row that owns it.
                let wanted = if personal {
                    Visibility::Personal
                } else {
                    match topic.as_deref() {
                        Some(raw) => {
                            let project = if global {
                                None
                            } else {
                                current_project(&db, true).await?
                            };
                            let project_name = project.as_ref().map_or("", |p| p.name.as_str());
                            let key = saispace_core::normalize_topic_key(raw, project_name);
                            let owner = project.as_ref().map(|p| p.id);
                            match db.memory_id_for_topic(owner, &key).await? {
                                Some(id) => db.get_memory(id).await?.scope,
                                None => Visibility::Project,
                            }
                        }
                        None => Visibility::Project,
                    }
                };
                if previous.superseded_by.is_some() {
                    return Err(CliError::Usage(format!(
                        "memory {} was already superseded",
                        short_id(old)
                    )));
                }
                let owner = if global {
                    None
                } else {
                    current_project(&db, true).await?.map(|p| p.id)
                };
                if previous.project_id != owner {
                    return Err(CliError::Usage(
                        "--supersedes needs a memory of the same project (or both global)"
                            .to_string(),
                    ));
                }
                if previous.scope != wanted {
                    return Err(CliError::Usage(
                        "--supersedes needs the same visibility as the old memory".to_string(),
                    ));
                }
            }
            let id = save(
                &db,
                SaveRequest {
                    title,
                    content,
                    kind,
                    topic,
                    global,
                    personal,
                    triggers,
                    supersedes,
                    files,
                    forbidden,
                },
            )
            .await?;
            // Saving again on a topic without --until makes the fact durable.
            if until.is_some() || db.memory_expiry(id).await?.is_some() {
                set_until(&db, id, until.as_deref()).await?;
            }
        }
        MemoryCommand::List {
            kind,
            all,
            limit,
            include_superseded,
            json,
        } => list(&db, kind, all, limit, include_superseded, json).await?,
        MemoryCommand::Anchors {
            refresh,
            limit,
            json,
        } => anchors(&db, refresh, limit, json).await?,
        MemoryCommand::Edit {
            id,
            title,
            content,
            kind,
            topic,
            triggers,
            no_triggers,
            forbidden,
            until,
            no_until,
            personal,
            shared,
        } => {
            let id = db.resolve_memory_id(&id).await?;
            // Refuse a bad value before the first write: the edit is one change.
            if let Some(raw) = kind.as_deref()
                && MemoryKind::parse(raw).is_none()
            {
                return Err(CliError::Usage(format!("unknown memory kind '{raw}'")));
            }
            saispace_core::recall::normalize_triggers(&triggers).map_err(CliError::Usage)?;
            if let Some(raw) = &until {
                saispace_core::db::memory_expiry::parse_until(raw, chrono::Utc::now())?;
            }
            if personal || shared {
                let scope = if personal {
                    Visibility::Personal
                } else {
                    Visibility::Project
                };
                db.set_memory_scope(id, scope).await?;
            }
            let expiry_only = title.is_none()
                && content.is_none()
                && kind.is_none()
                && topic.is_none()
                && triggers.is_empty()
                && !no_triggers;
            if until.is_some() || no_until {
                set_until(&db, id, until.as_deref()).await?;
            }
            let lesson = db.get_memory(id).await?;
            let guards = forbidden.guards(lesson.kind, &lesson.title, &lesson.content)?;
            if expiry_only
                && (until.is_some() || no_until || personal || shared || !guards.is_empty())
            {
                add_guards(&db, &lesson, &guards, &forbidden).await?;
                return Ok(());
            }
            // --no-triggers conflicts with --trigger, so it means an empty list.
            let triggers = (no_triggers || !triggers.is_empty()).then_some(triggers);
            edit(
                &db,
                id,
                title,
                content,
                kind.as_deref(),
                topic,
                triggers.as_deref(),
            )
            .await?;
            add_guards(&db, &lesson, &guards, &forbidden).await?;
        }
        MemoryCommand::Search {
            query,
            all,
            limit,
            include_superseded,
            json,
        } => search(&db, &query, all, limit, include_superseded, json).await?,
        MemoryCommand::Context {
            limit,
            json,
            source,
            max_bytes,
            hook: _,
        } => context(&db, &db_path, limit, json, source, max_bytes).await?,
        MemoryCommand::Get { id, json } => get(&db, &id, json).await?,
        MemoryCommand::Rm { id } => rm(&db, db.resolve_memory_id(&id).await?).await?,
        MemoryCommand::Purge { id, yes } => {
            let id = db.resolve_memory_id(&id).await?;
            let memory = db.get_memory(id).await?;
            if !yes {
                return Err(CliError::Usage(format!(
                    "purging {} «{}» is irreversible: repeat with --yes",
                    short_id(id),
                    memory.title
                )));
            }
            let report = db.purge_memory(id).await?;
            crate::out!(
                "purged {} ({})",
                short_id(id),
                memories(report.purged as u64)
            );
            if !report.wal_clean {
                crate::out!(
                    "the app or another process has the database open: leftovers leave the WAL when it closes"
                );
            }
        }
        MemoryCommand::Pin { id } => {
            set_pinned(&db, db.resolve_memory_id(&id).await?, true).await?;
        }
        MemoryCommand::Unpin { id } => {
            set_pinned(&db, db.resolve_memory_id(&id).await?, false).await?;
        }
        MemoryCommand::Connect { from, to, relation } => {
            connect(&db, &from, &to, &relation).await?;
        }
        MemoryCommand::Disconnect { a, b } => {
            let a = db.resolve_memory_id(&a).await?;
            let b = db.resolve_memory_id(&b).await?;
            let removed = db.unlink_memories(a, b).await?;
            crate::out!("{removed} links removed");
        }
        MemoryCommand::Merge {
            ids,
            title,
            content,
            kind,
            topic,
        } => merge(&db, &ids, title, content, kind.as_deref(), topic).await?,
        MemoryCommand::Dupes { all } => dupes(&db, all).await?,
        MemoryCommand::Stale {
            days,
            keep_sessions,
            all,
            json,
            prune_sessions,
        } => stale(&db, days, keep_sessions, all, json, prune_sessions).await?,
        MemoryCommand::Tidy {
            apply,
            days,
            all,
            json,
        } => tidy(&db, apply, days, all, json).await?,
        MemoryCommand::ImportEngram(args) => import_engram(&db, args).await?,
        MemoryCommand::ImportClaudeMem(args) => import_claude_mem(&db, args).await?,
        MemoryCommand::ImportClaudeCode(args) => import_claude_code(&db, args).await?,
        MemoryCommand::Orphans => list_orphans(&db).await?,
        MemoryCommand::Link { project_name, path } => {
            link_orphans(&db, &project_name, path).await?;
        }
        MemoryCommand::Relink => {
            let added = db.relink_all().await?;
            crate::out!("{added} new links");
        }
        MemoryCommand::NormalizeTopics => {
            let changed = db.normalize_existing_topic_keys().await?;
            crate::out!("{changed} topic keys normalized");
        }
        MemoryCommand::Nudge(_) => {}
    }
    Ok(())
}
