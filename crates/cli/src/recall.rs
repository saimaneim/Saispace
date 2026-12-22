//! `PostToolUse` / `PostToolUseFailure`: when a tool call shows an error (or a
//! command) that a saved lesson names in its triggers, hand that lesson to the
//! agent before it retries. Each lesson shows once per session.
//!
//! `PreToolUse`: a shell command that matches a lesson's `cmd:` guard is
//! denied with the fix, before the known mistake runs.

use crate::nudge::{
    Dialect, HookPayload, TRANSCRIPT_TAIL_BYTES, append_kpi_event, now_rfc3339,
    session_marker_path_in,
};
use saispace_core::recall::{
    MAX_GUARD_DENIALS, MAX_RECALL_HITS, command_fingerprint, detect_hosts, normalize_text,
    render_guard, render_recall, render_unseen_guard,
};
use saispace_core::{Db, Memory, MemoryScope, default_db_path};
use serde_json::Value;
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};
use uuid::Uuid;

/// Bytes of tool input and output scanned: the head and the tail, where
/// commands print their errors.
const HAYSTACK_EDGE_BYTES: usize = 16 * 1024;
const MARKER_RETENTION: Duration = Duration::from_hours(7 * 24);

/// Tools whose successful output is file or search content: matching it would
/// recall lessons whenever the agent reads code that mentions an error.
const CONTENT_TOOLS: &[&str] = &[
    "Read",
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
    "NotebookRead",
    "Grep",
    "Glob",
    "LS",
    "TodoWrite",
    "Task",
    "Agent",
    "WebFetch",
    "WebSearch",
    "read",
    "edit",
    "write",
    "grep",
    "glob",
    "list",
    "todowrite",
    "todoread",
    "webfetch",
    "websearch",
    "task",
    "patch",
    "apply_patch",
    "multiedit",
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
    let mut input = String::new();
    if let Some(v) = &payload.tool_input {
        collect_strings(v, &mut input);
    }
    let content_tool = CONTENT_TOOLS.contains(&tool);
    // Saving or editing a lesson repeats its trigger text: never self-recall.
    if !content_tool && input.contains("sai memory") {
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

fn remember_shown(path: &PathBuf, ids: &[Uuid]) {
    append_marker_lines(path, ids.iter().map(Uuid::to_string));
}

fn append_marker_lines(path: &PathBuf, lines: impl IntoIterator<Item = String>) {
    let Some(dir) = path.parent() else { return };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    prune_old_markers(dir);
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        for line in lines {
            let _ = writeln!(file, "{line}");
        }
    }
}

/// The guards a session already raised: one `<memory id> <command fingerprint>`
/// line per denial (a bare id, from older binaries, counts as a denial too).
fn guard_denials(path: &PathBuf) -> Vec<(Uuid, String)> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let id = Uuid::parse_str(parts.next()?).ok()?;
            Some((id, parts.next().unwrap_or_default().to_string()))
        })
        .collect()
}

fn prune_old_markers(dir: &std::path::Path) {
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

fn quotes_title(haystack: &str, title: &str) -> bool {
    let title = normalize_text(title);
    title.chars().count() >= MIN_QUOTED_TITLE_CHARS && haystack.contains(&title)
}

/// The shell command of a `PreToolUse` call, when the tool runs one.
fn shell_command(payload: &HookPayload) -> Option<&str> {
    payload
        .tool_input
        .as_ref()?
        .get("command")?
        .as_str()
        .filter(|command| !command.trim().is_empty())
}

async fn open_project_scope(payload: &HookPayload) -> Option<(Db, MemoryScope)> {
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

/// Denies a call that repeats a known mistake: a shell command matching a
/// lesson's `cmd:` guard, or a tool call whose `seen:` field holds a value no
/// earlier tool result showed. The same call sent again is taken as intended
/// and goes through; another call that repeats the mistake is stopped again,
/// up to `MAX_GUARD_DENIALS` times per lesson and session, so a guard that is
/// too broad cannot stall a session.
pub async fn guard(payload: HookPayload) {
    // Only Claude's schema (Claude Code, Codex) can deny a call with a reason.
    if payload.dialect() != Dialect::Claude {
        return;
    }
    let Some(session) = payload.session() else {
        return;
    };
    let Some((db, scope)) = open_project_scope(&payload).await else {
        return;
    };
    match shell_command(&payload) {
        Some(command) => {
            let Ok(found) = db.guarded_memories(scope, command).await else {
                return;
            };
            let fingerprint = command_fingerprint(command);
            deny_once(&payload, session, &db, found, &fingerprint, render_guard).await;
        }
        None => unseen_guard(&payload, session, &db, scope).await,
    }
}

/// `seen:` guards: the transcript is read only when one names this tool.
async fn unseen_guard(payload: &HookPayload, session: &str, db: &Db, scope: MemoryScope) {
    let (Some(tool), Some(input)) = (payload.tool_name.as_deref(), payload.tool_input.as_ref())
    else {
        return;
    };
    let transcript = std::cell::OnceCell::new();
    let seen = |value: &str| {
        transcript
            .get_or_init(|| payload.transcript().and_then(shown_to_agent))
            // No readable transcript: nothing can be called made up.
            .as_ref()
            .is_none_or(|text: &String| contains_token(text, value))
    };
    let Ok((found, Some((field, values)))) =
        db.unseen_guarded_memories(scope, tool, input, seen).await
    else {
        return;
    };
    let fingerprint = command_fingerprint(&format!("{tool} {input}"));
    deny_once(payload, session, db, found, &fingerprint, |hits| {
        render_unseen_guard(&field, &values, hits)
    })
    .await;
}

/// What tools and the user showed the agent in this session: tool results,
/// user messages and queued notices of a Claude Code transcript. The agent's
/// own turns may hold the value it made up, and injected listings (skills,
/// prompts) hold any word. `None` when the transcript is missing or in another
/// format.
fn shown_to_agent(path: &str) -> Option<String> {
    let jsonl = crate::nudge::read_tail(std::path::Path::new(path), TRANSCRIPT_TAIL_BYTES)?;
    let mut shown = String::new();
    let mut recognised = false;
    for line in jsonl.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let kind = entry
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let attachment = entry.pointer("/attachment/type").and_then(Value::as_str);
        recognised |= matches!(kind, "user" | "assistant");
        if matches!(kind, "user" | "queue-operation") || attachment == Some("queued_command") {
            shown.push_str(line);
            shown.push('\n');
        }
    }
    recognised.then_some(shown)
}

/// `value` as a whole token of `text`: `b6s` is not in `b6s3e2235`.
fn contains_token(text: &str, value: &str) -> bool {
    let part_of_token = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    text.match_indices(value).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(part_of_token)
            && !text[at + value.len()..]
                .chars()
                .next()
                .is_some_and(part_of_token)
    })
}

async fn deny_once(
    payload: &HookPayload,
    session: &str,
    db: &Db,
    found: Vec<Memory>,
    fingerprint: &str,
    reason: impl Fn(&[Memory]) -> String,
) {
    let marker = session_marker_path_in("guarded", session);
    let denials = marker.as_ref().map_or_else(Vec::new, guard_denials);
    let hits: Vec<_> = found
        .into_iter()
        .filter(|m| {
            let times = denials.iter().filter(|(id, _)| *id == m.id);
            !times.clone().any(|(_, fp)| fp == fingerprint) && times.count() < MAX_GUARD_DENIALS
        })
        .take(MAX_RECALL_HITS)
        .collect();
    if hits.is_empty() {
        return;
    }
    let output = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason(&hits),
        }
    });
    crate::out!("{output}");
    let ids: Vec<Uuid> = hits.iter().map(|m| m.id).collect();
    if let Some(path) = &marker {
        append_marker_lines(path, ids.iter().map(|id| format!("{id} {fingerprint}")));
    }
    let _ = db.touch_memories(&ids).await;
    append_kpi_event(&serde_json::json!({
        "ts": now_rfc3339(),
        "event": "guard",
        "session_id": session,
        "tool": payload.tool_name,
        "memories": ids.iter().copied().map(saispace_core::short_id).collect::<Vec<_>>(),
    }));
}

pub async fn run(payload: HookPayload) {
    // Antigravity sends one text for output and error: a call that worked
    // printed it on purpose, so only a failed call recalls a lesson.
    if payload.dialect() == Dialect::Antigravity && payload.event() == "PostToolUse" {
        return;
    }
    let Some(haystack) = haystack(&payload) else {
        return;
    };
    // Without a session the once-per-session guard cannot work.
    let Some(session) = payload.session() else {
        return;
    };
    let Some((db, scope)) = open_project_scope(&payload).await else {
        return;
    };
    let hosts = detect_hosts(|key| std::env::var(key).ok());
    let Ok(found) = db.triggered_memories(scope, &haystack, &hosts, false).await else {
        return;
    };
    let marker = session_marker_path_in("recalled", session);
    let already = marker.as_ref().map_or_else(Vec::new, shown_ids);
    let hits: Vec<_> = found
        .into_iter()
        .filter(|m| !already.contains(&m.id))
        // Output that names the memory's id or quotes its title is a listing
        // of the lesson itself (`sai memory list`, a seed script), not the
        // error happening again.
        .filter(|m| !haystack.contains(&saispace_core::short_id(m.id)))
        .filter(|m| !quotes_title(&haystack, &m.title))
        .take(MAX_RECALL_HITS)
        .collect();
    if hits.is_empty() {
        return;
    }
    let context = render_recall(&hits);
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
    let Ok(line) = serde_json::to_string(&output) else {
        return;
    };
    crate::out!("{line}");
    let ids: Vec<Uuid> = hits.iter().map(|m| m.id).collect();
    if let Some(path) = &marker {
        remember_shown(path, &ids);
    }
    let _ = db.touch_memories(&ids).await;
    append_kpi_event(&serde_json::json!({
        "ts": now_rfc3339(),
        "event": "recall",
        "session_id": session,
        "tool": payload.tool_name,
        "memories": ids.iter().copied().map(saispace_core::short_id).collect::<Vec<_>>(),
    }));
}
