//! `PostToolUse` / `PostToolUseFailure`: when a tool call shows an error (or a
//! command) that a saved lesson names in its triggers, hand that lesson to the
//! agent before it retries. Each lesson shows once per session, and again after
//! a compaction, which takes it out of the agent's context.
//!
//! `PreToolUse`: a shell command that matches a lesson's `cmd:` guard is
//! denied with the fix, before the known mistake runs. A `cmd-warn:` guard
//! lets it run and hands over the lesson, once per session. `file:` guards do
//! the same with a change to a file, by an edit tool or by the shell.
//!
//! A failed command that nothing recalled is remembered for a few minutes: when
//! the same action works done another way, the agent is asked whether that is a
//! lesson.

use crate::edits::{changed_files, is_edit, is_read, new_findings, read_files, rules_of};
use crate::nudge::{
    ASKED_DIR, Dialect, HookPayload, append_kpi_event, now_rfc3339, session_marker_path_in,
};
use saispace_core::anchor::Lang;
use saispace_core::db::memory_triggers::{GuardHits, GuardedCall};
use saispace_core::models::Memory;
use saispace_core::recall::{
    MAX_GUARD_DENIALS, MAX_RECALL_HITS, command_fingerprint, detect_hosts, is_guard,
    normalize_text, render_about_file, render_file_guard, render_guard, render_promotion,
    render_recall, render_warning, warning_guard,
};
use saispace_core::solved::{OpenFailures, render_solved};
use saispace_core::{
    Db, LessonRecord, MemoryScope, contains_token, default_db_path, kpi_events_path_for,
    lesson_records_of, sessions_that_overruled,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use uuid::Uuid;

/// Bytes of tool input and output scanned: the head and the tail, where
/// commands print their errors.
const HAYSTACK_EDGE_BYTES: usize = 16 * 1024;
/// A call on more files is not about any of them.
const MAX_FILES_ABOUT: usize = 10;
const HINTED_DIR: &str = "hinted";
const RECALLED_DIR: &str = "recalled";
const GUARDED_DIR: &str = "guarded";
const SUGGESTED_DIR: &str = "suggested";
const FAILED_DIR: &str = "failed";
const CHECKED_DIR: &str = "checked";

/// Sessions that send a stopped call again on purpose before its guard only
/// warns.
const MAX_OVERRULING_SESSIONS: usize = 3;

/// Calls sent together fail together: this soon after a lesson was shown, the
/// agent could not have read it.
const SAME_BATCH: Duration = Duration::from_secs(10);

/// Shown once per session, when a shell command reads code that `sai code`
/// answers in one call.
const CODE_HINT: &str = "saispace: `sai code <name>` prints a symbol's source, callers, tests and lessons in one call, \
     `sai code <file>` its outline and `sai code <file>:<line>` the symbol there. Shorter than grep plus sed.";
const READERS: &[&str] = &[
    "awk", "bat", "cat", "egrep", "grep", "head", "nl", "rg", "sed", "tail",
];

const MARKER_RETENTION: Duration = Duration::from_hours(7 * 24);

/// Tools whose successful output is file or search content: matching it would
/// recall lessons whenever the agent reads code that mentions an error. In lower
/// case, by the names of every agent.
const CONTENT_TOOLS: &[&str] = &[
    "agent",
    "apply_patch",
    "edit",
    "edit_file",
    "glob",
    "google_web_search",
    "grep",
    "grep_search",
    "list",
    "list_directory",
    "ls",
    "multiedit",
    "notebookedit",
    "notebookread",
    "patch",
    "read",
    "read_file",
    "read_many_files",
    "replace",
    "search_file_content",
    "search_files",
    "task",
    "todoread",
    "todowrite",
    "view_file",
    "web_fetch",
    "web_search",
    "webfetch",
    "websearch",
    "write",
    "write_file",
];

/// Memory tools of any MCP alias: their input and output quote lessons.
const MEMORY_TOOL_SUFFIXES: &[&str] = &[
    "save_memory",
    "search_memory",
    "get_memory",
    "memory_context",
    "consolidate_memories",
    "link_memories",
];

fn collect_strings(value: &Value, out: &mut String) {
    match value {
        Value::String(s) => {
            out.push_str(s);
            out.push('\n');
        }
        Value::Array(items) => items.iter().for_each(|v| collect_strings(v, out)),
        Value::Object(map) => map.values().for_each(|v| collect_strings(v, out)),
        _ => {}
    }
}

fn runs_sai(command: &str) -> bool {
    command
        .split(|c: char| c.is_whitespace() || ";&|()'\"`".contains(c))
        .any(|word| word == "sai" || word.ends_with("/sai"))
}

fn edges(text: &str) -> String {
    if text.len() <= 2 * HAYSTACK_EDGE_BYTES {
        return text.to_string();
    }
    let mut head = HAYSTACK_EDGE_BYTES;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - HAYSTACK_EDGE_BYTES;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{}\n{}", &text[..head], &text[tail..])
}

/// The part of a tool response that can report an error. A command that
/// succeeded printed its stdout on purpose (`grep`, `cat`, `git diff`), so
/// an error it quotes there is content, not the error happening: only its
/// stderr counts. A failed call keeps the whole response.
fn answer_of<'a>(response: &'a Value, event: &str) -> &'a Value {
    match response.get("stderr") {
        Some(stderr) if event == "PostToolUse" => stderr,
        _ => response,
    }
}

/// Normalized text a trigger is matched against, or `None` when the call must
/// not recall anything (saispace's own tools, saving a lesson, reading files).
pub(crate) fn haystack(payload: &HookPayload) -> Option<String> {
    let tool = payload.tool_name.as_deref().unwrap_or_default();
    if tool.contains("saispace") || MEMORY_TOOL_SUFFIXES.iter().any(|s| tool.ends_with(s)) {
        return None;
    }
    let content_tool = CONTENT_TOOLS.contains(&tool.to_ascii_lowercase().as_str());
    // `sai` prints the lessons and the errors they are about.
    if payload.shell_command().is_some_and(runs_sai) {
        return None;
    }
    // Only what the tool answered counts: the input is text the agent wrote
    // (a heredoc, a test fixture) and may quote any error. A content tool's
    // output is file or search content, so only its error counts.
    let mut text = String::new();
    if !content_tool {
        if let Some(v) = &payload.tool_response {
            collect_strings(answer_of(v, payload.event()), &mut text);
        }
        if let Some(v) = &payload.tool_output {
            collect_strings(v, &mut text);
        }
        if let Some(result) = &payload.result {
            text.push_str(result);
            text.push('\n');
        }
    }
    if let Some(v) = &payload.error {
        collect_strings(v, &mut text);
    }
    if let Some(message) = &payload.error_message {
        text.push_str(message);
        text.push('\n');
    }
    let text = normalize_text(&edges(&text));
    (!text.is_empty()).then_some(text)
}

fn shown_ids(path: &PathBuf) -> Vec<Uuid> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| Uuid::parse_str(l.trim()).ok())
        .collect()
}

fn append_marker_lines(
    path: &Path,
    lines: impl IntoIterator<Item = String>,
) -> std::io::Result<()> {
    let dir = path.parent().ok_or(std::io::ErrorKind::NotFound)?;
    fs::create_dir_all(dir)?;
    prune_old_markers(dir);
    let mut text = String::new();
    for line in lines {
        text.push_str(&line);
        text.push('\n');
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(text.as_bytes())
}

/// The guards a session already raised: one `<memory id> <command fingerprint>`
/// line per denial (a bare id, from older binaries, counts as a denial too).
/// `None` when the marker exists but cannot be read.
fn guard_denials(path: &Path) -> Option<Vec<(Uuid, String)>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return None,
    };
    let denials = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let id = Uuid::parse_str(parts.next()?).ok()?;
            Some((id, parts.next().unwrap_or_default().to_string()))
        })
        .collect();
    Some(denials)
}

/// What earlier sessions say about `ids`; empty when there is no log.
fn records(ids: &[Uuid]) -> BTreeMap<String, LessonRecord> {
    let ids: Vec<String> = ids.iter().copied().map(saispace_core::short_id).collect();
    default_db_path()
        .ok()
        .map(|db_path| kpi_events_path_for(&db_path))
        .and_then(|log| lesson_records_of(&log, chrono::Utc::now(), &ids).ok())
        .unwrap_or_default()
}

fn log_lesson_event(
    event: &str,
    session: &str,
    payload: &HookPayload,
    ids: impl IntoIterator<Item = Uuid>,
) {
    append_kpi_event(&serde_json::json!({
        "ts": now_rfc3339(),
        "event": event,
        "session_id": session,
        "tool": payload.tool_name,
        "memories": ids.into_iter().map(saispace_core::short_id).collect::<Vec<_>>(),
        "logs_repeats": true,
    }));
}

/// Lets a session see its lessons again, and its guards stop commands again: a
/// compaction dropped both from the agent's context.
pub(crate) fn forget_shown(session: &str) {
    for dir in [RECALLED_DIR, GUARDED_DIR, HINTED_DIR, ASKED_DIR] {
        if let Some(path) = session_marker_path_in(dir, session) {
            let _ = fs::remove_file(path);
        }
    }
}

fn prune_old_markers(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > MARKER_RETENTION);
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Shorter titles are too common to tell a quote from a coincidence.
const MIN_QUOTED_TITLE_CHARS: usize = 16;

/// Output that names the lesson lists it (`sai memory list`): the short id has
/// to stand alone, a longer hash can hold the same digits.
fn names_lesson(haystack: &str, id: Uuid) -> bool {
    contains_token(haystack, &saispace_core::short_id(id)) || haystack.contains(&id.to_string())
}

fn quotes_title(haystack: &str, title: &str) -> bool {
    let title = normalize_text(title);
    title.chars().count() >= MIN_QUOTED_TITLE_CHARS && haystack.contains(&title)
}

/// The database, opened once per call: several of its questions read it.
type Opened = tokio::sync::OnceCell<Option<(Db, MemoryScope)>>;

async fn open_project_scope(payload: &HookPayload, opened: &Opened) -> Option<(Db, MemoryScope)> {
    opened
        .get_or_init(|| find_project_scope(payload))
        .await
        .clone()
}

async fn find_project_scope(payload: &HookPayload) -> Option<(Db, MemoryScope)> {
    let db_path = default_db_path().ok()?;
    // Never create the database from a hook: no database, no lessons.
    if !db_path.exists() {
        return None;
    }
    let db = Db::open(&db_path).await.ok()?;
    let project = match payload
        .project_dir()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
    {
        Some(cwd) => crate::memory::current_project_at(&db, false, cwd).await,
        None => crate::memory::current_project(&db, false).await,
    };
    let scope = MemoryScope::for_project(project.ok().flatten().map(|p| p.id));
    Some((db, scope))
}

/// The lessons that guard what a call is about to do.
#[derive(Default)]
struct Guarded {
    stop: Vec<Memory>,
    warn: Vec<Memory>,
    /// The file that a lesson protects, when no command guard stops the call.
    file: Option<String>,
    /// Lessons saved about a file that the call opens or changes.
    about: Vec<Memory>,
}

impl Guarded {
    fn add(&mut self, hits: GuardHits, file: Option<&str>) {
        if self.stop.is_empty() && !hits.stop.is_empty() {
            self.file = file.map(str::to_string);
        }
        for (list, found) in [(&mut self.stop, hits.stop), (&mut self.warn, hits.warn)] {
            for memory in found {
                if list.iter().all(|m| m.id != memory.id) {
                    list.push(memory);
                }
            }
        }
    }

    fn reason(&self, hits: &[Memory]) -> String {
        self.file
            .as_deref()
            .map_or_else(|| render_guard(hits), |file| render_file_guard(file, hits))
    }
}

async fn guarded(payload: &HookPayload, db: &Db, scope: MemoryScope) -> Option<Guarded> {
    let mut found = Guarded::default();
    // What an edit writes may hold any command: nothing runs it.
    if let Some(command) = payload.shell_command().filter(|_| !is_edit(payload)) {
        let dir = payload
            .project_dir()
            .map_or_else(|| PathBuf::from("."), PathBuf::from);
        let hits = db
            .guarded_memories(scope, GuardedCall::Command(command, &dir))
            .await;
        found.add(hits.ok()?, None);
    }
    let mut files = changed_files(payload);
    for file in &files {
        let hits = db
            .guarded_memories(scope, GuardedCall::File(&file.in_project))
            .await;
        found.add(hits.ok()?, Some(&file.in_project));
    }
    files.extend(read_files(payload));
    if let MemoryScope::Project(project) = scope {
        for file in files.iter().take(MAX_FILES_ABOUT) {
            for memory in db
                .memories_about_file(project, &file.in_project)
                .await
                .ok()?
            {
                if found.about.iter().all(|m| m.id != memory.id) {
                    found.about.push(memory);
                }
            }
        }
    }
    Some(found)
}

/// What identifies a call sent again: its command, or all that its tool says.
fn call_fingerprint(payload: &HookPayload) -> Option<String> {
    if is_edit(payload) || is_read(payload) {
        return Some(command_fingerprint(
            &payload.tool_input.as_ref()?.to_string(),
        ));
    }
    payload.shell_command().map(command_fingerprint)
}

/// Denies a call that matches a lesson's `cmd:` or `file:` guard. The same
/// call sent again is taken as intended and goes through; another one that
/// repeats the mistake is stopped again, up to `MAX_GUARD_DENIALS` times
/// per lesson and session, so a guard that is too broad cannot stall a session.
/// Both limits live in the session's marker: when it cannot be read or written
/// the call goes through, or it would be denied forever.
pub async fn guard(payload: HookPayload) {
    let Some(fingerprint) = call_fingerprint(&payload) else {
        return;
    };
    let (Some(session), Some(reader)) = (payload.session(), payload.reader()) else {
        return;
    };
    let Some((db, scope)) = open_project_scope(&payload, &Opened::new()).await else {
        return;
    };
    let Some(mut found) = guarded(&payload, &db, scope).await else {
        return;
    };
    let Some(marker) = session_marker_path_in(GUARDED_DIR, &reader) else {
        return;
    };
    let Some(denials) = guard_denials(&marker) else {
        return;
    };
    let (sent_again, stop): (Vec<_>, Vec<_>) =
        std::mem::take(&mut found.stop).into_iter().partition(|m| {
            denials
                .iter()
                .any(|(id, fp)| *id == m.id && *fp == fingerprint)
        });
    let mut lowered = Vec::new();
    if !sent_again.is_empty() {
        let ids = sent_again.iter().map(|m| m.id);
        log_lesson_event("guard_override", session, &payload, ids);
        lowered = lower_overruled(&db, sent_again).await;
    }
    let hits: Vec<_> = stop
        .into_iter()
        .filter(|m| denials.iter().filter(|(id, _)| *id == m.id).count() < MAX_GUARD_DENIALS)
        .take(MAX_RECALL_HITS)
        .collect();
    if hits.is_empty() {
        if !warns_before(payload.dialect()) {
            return;
        }
        if lowered.is_empty() {
            warn(&payload, session, &db, found).await;
        } else {
            print_context(&payload, &render_lowered(&lowered));
        }
        return;
    }
    let ids: Vec<Uuid> = hits.iter().map(|m| m.id).collect();
    let lines = ids.iter().map(|id| format!("{id} {fingerprint}"));
    if append_marker_lines(&marker, lines).is_err() {
        return;
    }
    crate::out!("{}", denial(payload.dialect(), &found.reason(&hits)));
    let _ = db.touch_memories(&ids).await;
    log_lesson_event("guard", session, &payload, ids);
}

/// A guard that sessions keep overruling is wrong more often than right: from
/// then on it only warns. Editing its lesson or its pattern counts from zero.
async fn lower_overruled(db: &Db, sent_again: Vec<Memory>) -> Vec<Memory> {
    let Some(log) = default_db_path()
        .ok()
        .map(|path| kpi_events_path_for(&path))
    else {
        return Vec::new();
    };
    let mut lowered = Vec::new();
    for lesson in sent_again {
        let id = saispace_core::short_id(lesson.id);
        let sessions = sessions_that_overruled(&log, &id, lesson.updated_at).unwrap_or_default();
        if sessions < MAX_OVERRULING_SESSIONS {
            continue;
        }
        let Ok(triggers) = db.memory_triggers(lesson.id).await else {
            continue;
        };
        let warns: Vec<String> = triggers.iter().map(|t| warning_guard(t)).collect();
        if db.set_memory_triggers(lesson.id, &warns).await.is_ok() {
            lowered.push(lesson);
        }
    }
    lowered
}

fn render_lowered(lessons: &[Memory]) -> String {
    let ids: Vec<String> = lessons
        .iter()
        .map(|m| format!("\"{}\" [{}]", m.title, saispace_core::short_id(m.id)))
        .collect();
    format!(
        "saispace: {MAX_OVERRULING_SESSIONS} sessions sent a call again that the guard of {} had stopped, so from now on it only warns. \
         Tell the user in one line. If its pattern is too wide, narrow it in the triggers of the lesson.",
        ids.join(", ")
    )
}

/// The answer that stops the command, with `reason` for the agent.
fn denial(dialect: Dialect, reason: &str) -> Value {
    match dialect {
        // Codex rejects any field it does not know.
        Dialect::Claude => serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason,
            }
        }),
        Dialect::Gemini | Dialect::Antigravity => {
            serde_json::json!({ "decision": "deny", "reason": reason })
        }
        Dialect::Cursor => serde_json::json!({
            "permission": "deny",
            "user_message": reason,
            "agent_message": reason,
        }),
        Dialect::Copilot => serde_json::json!({
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }),
    }
}

/// Whether the agent takes context for a command it is about to run. The
/// others get the warning with the command's result.
fn warns_before(dialect: Dialect) -> bool {
    dialect == Dialect::Claude
}

/// Whether a warning was printed for a call that already ran.
async fn late_warning(payload: &HookPayload, opened: &Opened) -> bool {
    if warns_before(payload.dialect()) {
        return false;
    }
    let Some(session) = payload.session() else {
        return false;
    };
    let Some((db, scope)) = open_project_scope(payload, opened).await else {
        return false;
    };
    let Some(found) = guarded(payload, &db, scope).await else {
        return false;
    };
    warn(payload, session, &db, found).await
}

/// Whether the call left something that a check of the project forbids. Only
/// what `HEAD` had not, and once per session.
async fn broken_checks(payload: &HookPayload, opened: &Opened) -> bool {
    if payload.event() != "PostToolUse" {
        return false;
    }
    let files = changed_files(payload);
    if files.is_empty() {
        return false;
    }
    let Some((db, scope)) = open_project_scope(payload, opened).await else {
        return false;
    };
    let Some(marker) = payload
        .reader()
        .and_then(|reader| session_marker_path_in(CHECKED_DIR, &reader))
    else {
        return false;
    };
    let lessons = db.code_guards(scope).await.unwrap_or_default();
    let mut found = new_findings(&files, &rules_of(&lessons));
    if found.is_empty() {
        return false;
    }
    let told = fs::read_to_string(&marker).unwrap_or_default();
    found.retain(|(id, _)| told.lines().all(|line| line != id));
    let findings: Vec<_> = found.iter().map(|(_, finding)| finding).collect();
    let ids = found.iter().map(|(id, _)| id.clone());
    if findings.is_empty() || append_marker_lines(&marker, ids).is_err() {
        return false;
    }
    print_context(payload, &crate::edits::render(&findings));
    true
}

/// Hands over the lessons that the session has not seen: those whose guard
/// only warns, and those about the file.
async fn warn(payload: &HookPayload, session: &str, db: &Db, found: Guarded) -> bool {
    let Some(marker) = payload
        .reader()
        .and_then(|reader| session_marker_path_in(RECALLED_DIR, &reader))
    else {
        return false;
    };
    let already = shown_ids(&marker);
    let Guarded { warn, about, .. } = found;
    let warned: Vec<_> = warn
        .into_iter()
        .filter(|m| !already.contains(&m.id))
        .take(MAX_RECALL_HITS)
        .collect();
    let ids: Vec<Uuid> = warned.iter().map(|m| m.id).collect();
    let about: Vec<_> = about
        .into_iter()
        .filter(|m| !already.contains(&m.id) && !ids.contains(&m.id))
        // Another call will warn again, but this may be the only one on the file.
        .take((MAX_RECALL_HITS - warned.len()).max(1))
        .collect();
    let shown = warned.iter().chain(&about).map(|m| m.id.to_string());
    if warned.is_empty() && about.is_empty() || append_marker_lines(&marker, shown).is_err() {
        return false;
    }
    let mut parts = Vec::new();
    if !warned.is_empty() {
        parts.push(render_warning(&warned));
    }
    if !about.is_empty() {
        parts.push(render_about_file(&about));
    }
    print_context(payload, &parts.join("\n"));
    // A lesson about the file is not a mistake that came back.
    if !ids.is_empty() {
        let _ = db.touch_memories(&ids).await;
        log_lesson_event("recall", session, payload, ids);
    }
    true
}

pub async fn run(payload: HookPayload) {
    let opened = &Opened::new();
    if !recall(&payload, opened).await
        && !broken_checks(&payload, opened).await
        && !late_warning(&payload, opened).await
        && !solved(&payload, opened).await
    {
        code_hint(&payload);
    }
}

/// The message of a failed call, line by line as the tool wrote it.
fn error_text(payload: &HookPayload) -> String {
    let mut text = String::new();
    if let Some(error) = &payload.error {
        collect_strings(error, &mut text);
    }
    if let Some(message) = &payload.error_message {
        text.push_str(message);
    }
    text
}

/// Whether the question about an error that was just solved was printed.
async fn solved(payload: &HookPayload, opened: &Opened) -> bool {
    if is_edit(payload) {
        return false;
    }
    let (Some(command), Some(reader)) = (payload.shell_command(), payload.reader()) else {
        return false;
    };
    let Some(marker) = session_marker_path_in(FAILED_DIR, &reader) else {
        return false;
    };
    let mut open: OpenFailures = fs::read(&marker)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let now = chrono::Utc::now().timestamp();
    if payload.event() == "PostToolUseFailure" {
        let has_database = default_db_path().is_ok_and(|path| path.exists());
        if has_database && open.failed(command, &error_text(payload), now) {
            let _ = write_marker(&marker, &open);
        }
        return false;
    }
    let Some(signature) = open.solved_by(command, now) else {
        return false;
    };
    let is_new = has_no_lesson(payload, opened, &signature).await;
    if is_new {
        open.ask(&signature);
    }
    // Not written down, the question would come back with every command.
    if write_marker(&marker, &open).is_err() || !is_new {
        return false;
    }
    print_context(payload, &render_solved(&signature));
    true
}

async fn has_no_lesson(payload: &HookPayload, opened: &Opened, signature: &str) -> bool {
    let Some((db, scope)) = open_project_scope(payload, opened).await else {
        return false;
    };
    let hosts = detect_hosts(|key| std::env::var(key).ok());
    db.triggered_memories(scope, signature, &hosts, false)
        .await
        .is_ok_and(|lessons| lessons.is_empty())
}

fn write_marker(marker: &Path, open: &OpenFailures) -> std::io::Result<()> {
    let dir = marker.parent().ok_or(std::io::ErrorKind::NotFound)?;
    fs::create_dir_all(dir)?;
    prune_old_markers(dir);
    fs::write(marker, serde_json::to_vec(open)?)
}

/// A command that prints or searches a source file `sai code` can parse.
fn reads_code(command: &str) -> bool {
    let command = command.replace("2>/dev/null", "").replace("2>&1", "");
    command.split(['|', ';', '&', '\n']).any(|part| {
        let mut words = part.split_whitespace();
        let program = words.next().unwrap_or_default();
        let program = program.rsplit('/').next().unwrap_or(program);
        let writes = part.contains('>') || (program == "sed" && part.contains(" -i"));
        READERS.contains(&program)
            && !writes
            && words
                .any(|word| Lang::from_path(Path::new(word.trim_matches(['"', '\'']))).is_some())
    })
}

/// Creates the marker; `false` when it exists or cannot be written, so a hint
/// that would repeat is not shown at all.
pub(crate) fn claim(marker: &Path) -> bool {
    let Some(dir) = marker.parent() else {
        return false;
    };
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    prune_old_markers(dir);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(marker)
        .is_ok()
}

fn code_hint(payload: &HookPayload) {
    // Antigravity replaces the tool's output with what the hook returns.
    if payload.event() != "PostToolUse" || payload.dialect() == Dialect::Antigravity {
        return;
    }
    let (Some(command), Some(reader)) = (payload.shell_command(), payload.reader()) else {
        return;
    };
    let has_database = default_db_path().is_ok_and(|path| path.exists());
    let Some(marker) = session_marker_path_in(HINTED_DIR, &reader) else {
        return;
    };
    if has_database && !marker.exists() && reads_code(command) && claim(&marker) {
        print_context(payload, CODE_HINT);
    }
}

/// Hands `context` to the agent in the shape its hook reads.
fn print_context(payload: &HookPayload, context: &str) {
    let output = match payload.dialect() {
        Dialect::Cursor => serde_json::json!({ "additional_context": context }),
        Dialect::Claude | Dialect::Gemini => serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": payload.event(),
                "additionalContext": context,
            }
        }),
        // Antigravity replaces the tool's output with what the hook returns.
        Dialect::Antigravity => serde_json::json!({
            "overwriteResult": format!("{}\n\n{context}", payload.result.as_deref().unwrap_or_default()),
        }),
        Dialect::Copilot => serde_json::json!({ "additionalContext": context }),
    };
    crate::out!("{output}");
}

/// Whether a lesson was printed.
async fn recall(payload: &HookPayload, opened: &Opened) -> bool {
    // Antigravity sends one text for output and error: a call that worked
    // printed it on purpose, so only a failed call recalls a lesson.
    if payload.dialect() == Dialect::Antigravity && payload.event() == "PostToolUse" {
        return false;
    }
    let Some(haystack) = haystack(payload) else {
        return false;
    };
    // Without a session the once-per-session guard cannot work.
    let (Some(session), Some(reader)) = (payload.session(), payload.reader()) else {
        return false;
    };
    let Some((db, scope)) = open_project_scope(payload, opened).await else {
        return false;
    };
    let hosts = detect_hosts(|key| std::env::var(key).ok());
    let Ok(found) = db.triggered_memories(scope, &haystack, &hosts, false).await else {
        return false;
    };
    let marker = session_marker_path_in(RECALLED_DIR, &reader);
    let already = marker.as_ref().map_or_else(Vec::new, shown_ids);
    let had_time = marker.as_deref().is_some_and(older_than_a_batch);
    let (again, hits): (Vec<_>, Vec<_>) = found
        .into_iter()
        // Output that names the memory's id or quotes its title is a listing
        // of the lesson itself (`sai memory list`, a seed script), not the
        // error happening again.
        .filter(|m| !names_lesson(&haystack, m.id))
        .filter(|m| !quotes_title(&haystack, &m.title))
        .partition(|m| already.contains(&m.id));
    if !again.is_empty() {
        log_lesson_event("repeat", session, payload, again.iter().map(|m| m.id));
    }
    let promotion = match again.first() {
        Some(lesson) if had_time => suggest_promotion(&db, session, lesson).await,
        _ => None,
    };
    let hits: Vec<_> = hits.into_iter().take(MAX_RECALL_HITS).collect();
    if hits.is_empty() {
        if let Some(promotion) = &promotion {
            print_context(payload, promotion);
        }
        return promotion.is_some();
    }
    let ids: Vec<Uuid> = hits.iter().map(|m| m.id).collect();
    let mut context = render_recall(&hits, &records(&ids));
    if let Some(promotion) = promotion {
        context.push('\n');
        context.push_str(&promotion);
    }
    print_context(payload, &context);
    if let Some(path) = &marker {
        // Not remembered, the lesson shows once more: nothing is blocked.
        let _ = append_marker_lines(path, ids.iter().map(Uuid::to_string));
    }
    let _ = db.touch_memories(&ids).await;
    log_lesson_event("recall", session, payload, ids);
    true
}

fn older_than_a_batch(marker: &Path) -> bool {
    marker
        .metadata()
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|shown| SystemTime::now().duration_since(shown).ok())
        .is_some_and(|age| age > SAME_BATCH)
}

/// Once per session, and never for a lesson that already has a guard: the
/// lesson was read and its error came back, so reading it is not enough.
async fn suggest_promotion(db: &Db, session: &str, lesson: &Memory) -> Option<String> {
    let triggers = db.memory_triggers(lesson.id).await.ok()?;
    let marker = session_marker_path_in(SUGGESTED_DIR, session)?;
    if triggers.iter().any(|t| is_guard(t)) || !claim(&marker) {
        return None;
    }
    Some(render_promotion(lesson))
}

#[cfg(test)]
mod tests {
    use super::reads_code;

    #[test]
    fn only_commands_that_read_source_files_get_the_code_hint() {
        for command in [
            "cat src/main.rs",
            "cd app && sed -n '10,40p' src/api.ts 2>/dev/null",
            "grep -rn save --include='*.py' .",
            "rg -i 'fn open' \"crates/core/src/db.rs\" 2>&1 | head -5",
        ] {
            assert!(reads_code(command), "{command}");
        }
        for command in [
            "cat README.md",
            "sed -i 's/a/b/' src/main.rs",
            "cat > src/new.rs",
            "rustfmt src/main.rs",
            "cargo test 2>&1 | tail -20",
            "",
        ] {
            assert!(!reads_code(command), "{command}");
        }
    }
}
