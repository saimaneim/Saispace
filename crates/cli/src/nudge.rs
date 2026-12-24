use crate::recall::claim;
use chrono::{SecondsFormat, Utc};
use saispace_core::learning::{
    CORRECTION_REMINDER, CORRECTION_REMINDER_AGAIN, PromptReading, RULE_REMINDER, STOP_REMINDER,
    analyze_transcript, read_prompt, repeated_errors,
};
use saispace_core::standing_rule::sets_standing_rule;
use saispace_core::{default_db_path, kpi_events_path_for};
use serde::Deserialize;
use std::fs;
use std::io::{IsTerminal, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const STDIN_MAX_BYTES: u64 = 4 * 1024 * 1024;
const TRANSCRIPT_TAIL_BYTES: u64 = 4 * 1024 * 1024;
const KPI_EVENTS_MAX_BYTES: u64 = 5 * 1024 * 1024;
const KPI_EVENTS_RETENTION_SECS: u64 = 35 * 86_400;

static ROTATE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Deserialize)]
pub struct HookPayload {
    #[serde(default)]
    hook_event_name: Option<String>,
    /// Antigravity names the event in camelCase.
    #[serde(default, rename = "hookEventName")]
    hook_event_name_camel: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    /// Antigravity's prompt in `PreInvocation`.
    #[serde(default, rename = "lastUserInput")]
    last_user_input: Option<String>,
    #[serde(default)]
    transcript_path: Option<String>,
    /// Antigravity names the transcript in camelCase.
    #[serde(default, rename = "transcriptPath")]
    transcript_path_camel: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    /// Cursor's stable id for the conversation (Claude Code sends `session_id`).
    #[serde(default)]
    conversation_id: Option<String>,
    /// Antigravity's conversation id.
    #[serde(default, rename = "conversationId")]
    conversation_id_camel: Option<String>,
    /// Set in a subagent, which shares its parent's session id but not its
    /// context.
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    stop_hook_active: Option<bool>,
    /// Antigravity's flag for a turn already continued by a `Stop` hook.
    #[serde(default, rename = "continuationActive")]
    continuation_active: Option<bool>,
    /// Cursor's follow-ups already sent by a `stop` hook.
    #[serde(default)]
    loop_count: Option<u64>,
    /// Cursor identifies its hook payload with this version; Claude Code does not.
    #[serde(default)]
    cursor_version: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Cursor's workspace folders, the project root first.
    #[serde(default)]
    workspace_roots: Vec<String>,
    /// Antigravity's mounted workspaces.
    #[serde(default, rename = "workspacePaths")]
    workspace_paths: Vec<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub tool_input: Option<serde_json::Value>,
    #[serde(default)]
    pub tool_response: Option<serde_json::Value>,
    /// Cursor's command in `beforeShellExecution`.
    #[serde(default)]
    command: Option<String>,
    /// Cursor's tool result (a JSON string), where errors show up.
    #[serde(default)]
    pub tool_output: Option<serde_json::Value>,
    #[serde(default)]
    pub error: Option<serde_json::Value>,
    /// Cursor's failure message for `postToolUseFailure`.
    #[serde(default)]
    pub error_message: Option<String>,
    /// Set by Claude Code when the user stopped the call.
    #[serde(default)]
    is_interrupt: Option<bool>,
    /// Antigravity's tool call (`name`, `args`) in `PostToolUse`.
    #[serde(default, rename = "toolCall")]
    tool_call: Option<serde_json::Value>,
    /// Antigravity's tool output in `PostToolUse`.
    #[serde(default)]
    pub result: Option<String>,
    /// Antigravity's model call within the turn: `PreInvocation` fires for
    /// each one, the user's prompt only arrives with the first.
    #[serde(default, rename = "invocationNum")]
    invocation_num: Option<u64>,
}

/// Which agent's hook schema the output must follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Dialect {
    Claude,
    Cursor,
    Gemini,
    Antigravity,
    Copilot,
}

static PINNED: OnceLock<Dialect> = OnceLock::new();

pub(crate) fn pin_dialect(dialect: Dialect) {
    let _ = PINNED.set(dialect);
}

/// The dialect the installer asked for (`--dialect`, or the variable), so agents whose payloads look like
/// Claude's (Gemini, Qwen, Copilot) can still answer with their own JSON.
pub(crate) fn pinned_dialect() -> Option<Dialect> {
    if let Some(dialect) = PINNED.get() {
        return Some(*dialect);
    }
    match std::env::var("SAISPACE_HOOK_DIALECT").as_deref() {
        Ok("cursor") => Some(Dialect::Cursor),
        Ok("gemini") => Some(Dialect::Gemini),
        Ok("antigravity") => Some(Dialect::Antigravity),
        Ok("copilot") => Some(Dialect::Copilot),
        _ => None,
    }
}

impl HookPayload {
    /// Antigravity's tool fields in the names every other agent uses: its
    /// `toolCall` and `result`, and a non-empty `error` as a failed call.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        let Some(call) = self.tool_call.take() else {
            return self;
        };
        if self.tool_name.is_none() {
            self.tool_name = call
                .get("name")
                .and_then(|n| n.as_str())
                .map(str::to_string);
        }
        if self.tool_input.is_none() {
            self.tool_input = call.get("args").cloned();
        }
        let failed = self
            .error
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .is_some_and(|e| !e.trim().is_empty());
        if failed {
            self.hook_event_name_camel = Some("PostToolUseFailure".to_string());
            self.hook_event_name = None;
        } else {
            self.error = None;
        }
        self
    }

    /// Whether this is a later model call of a turn already seen (Antigravity).
    #[must_use]
    pub fn is_follow_up_invocation(&self) -> bool {
        self.invocation_num.is_some_and(|n| n > 0)
    }

    /// Claude Code's event name, also for each agent's own spelling.
    #[must_use]
    pub fn event(&self) -> &str {
        match self
            .hook_event_name
            .as_deref()
            .or(self.hook_event_name_camel.as_deref())
            .unwrap_or_default()
        {
            "sessionStart" => "SessionStart",
            "beforeSubmitPrompt" | "BeforeAgent" | "PreInvocation" => "UserPromptSubmit",
            "stop" | "AfterAgent" => "Stop",
            "beforeShellExecution" | "preToolUse" | "BeforeTool" => "PreToolUse",
            "postToolUse" | "AfterTool" => "PostToolUse",
            "postToolUseFailure" => "PostToolUseFailure",
            other => other,
        }
    }

    #[must_use]
    pub fn session(&self) -> Option<&str> {
        [
            &self.session_id,
            &self.conversation_id,
            &self.conversation_id_camel,
        ]
        .into_iter()
        .filter_map(|id| id.as_deref().map(str::trim))
        .find(|id| is_single_normal_component(id))
    }

    /// What tells apart the contexts that read a lesson: the session, and the
    /// subagent inside it.
    #[must_use]
    pub fn reader(&self) -> Option<String> {
        let session = self.session()?;
        Some(
            self.agent_id
                .as_deref()
                .filter(|id| is_single_normal_component(id))
                .map_or_else(|| session.to_string(), |id| format!("{session}.{id}")),
        )
    }

    /// The hook's project directory: `cwd`, or the agent's first workspace.
    #[must_use]
    pub fn project_dir(&self) -> Option<&str> {
        self.cwd
            .as_deref()
            .filter(|dir| !dir.is_empty())
            .or_else(|| {
                self.workspace_roots
                    .iter()
                    .chain(&self.workspace_paths)
                    .map(String::as_str)
                    .find(|dir| !dir.is_empty())
            })
    }

    /// The shell command of the call, under the name each agent gives it.
    #[must_use]
    pub fn shell_command(&self) -> Option<&str> {
        let input = self.tool_input.as_ref();
        ["command", "CommandLine"]
            .iter()
            .find_map(|key| input?.get(key)?.as_str())
            .or(self.command.as_deref())
            .filter(|command| !command.trim().is_empty())
    }

    #[must_use]
    pub fn transcript(&self) -> Option<&str> {
        self.transcript_path
            .as_deref()
            .or(self.transcript_path_camel.as_deref())
            .filter(|path| !path.is_empty())
    }

    /// Whether a previous stop hook already continued this turn.
    pub(crate) fn followed_up(&self) -> bool {
        self.stop_hook_active
            .or(self.continuation_active)
            .unwrap_or(self.loop_count.is_some_and(|count| count > 0))
    }

    pub(crate) fn is_interrupted(&self) -> bool {
        self.is_interrupt.unwrap_or(false)
    }

    /// Whether the payload comes from Cursor, whose hooks answer a different schema.
    #[must_use]
    pub fn is_cursor(&self) -> bool {
        self.cursor_version.is_some() || self.conversation_id.is_some()
    }

    /// The output schema to answer with.
    #[must_use]
    pub fn dialect(&self) -> Dialect {
        pinned_dialect().unwrap_or_else(|| {
            if self.is_cursor() {
                Dialect::Cursor
            } else if self.conversation_id_camel.is_some() {
                Dialect::Antigravity
            } else {
                Dialect::Claude
            }
        })
    }
}

/// The index as this agent reads it: plain text, or its JSON envelope.
pub(crate) fn context_response(dialect: Dialect, text: &str) -> String {
    match dialect {
        Dialect::Claude => text.to_string(),
        Dialect::Cursor => serde_json::json!({ "additional_context": text }).to_string(),
        Dialect::Gemini => {
            serde_json::json!({ "hookSpecificOutput": { "additionalContext": text } }).to_string()
        }
        Dialect::Antigravity => serde_json::json!({
            "injectSteps": [{ "systemMessage": { "systemMessage": text } }]
        })
        .to_string(),
        Dialect::Copilot => serde_json::json!({ "additionalContext": text }).to_string(),
    }
}

fn reminder_response(dialect: Dialect, reminder: &str) -> String {
    match dialect {
        Dialect::Claude => reminder.to_string(),
        // Cursor's prompt hook can only allow or block: the correction is counted.
        Dialect::Cursor => serde_json::json!({ "continue": true }).to_string(),
        Dialect::Gemini => {
            serde_json::json!({ "hookSpecificOutput": { "additionalContext": reminder } })
                .to_string()
        }
        Dialect::Antigravity => serde_json::json!({
            "injectSteps": [{ "systemMessage": { "systemMessage": reminder } }]
        })
        .to_string(),
        // Copilot drops command-hook output on prompt submission: allow it.
        Dialect::Copilot => "{}".to_string(),
    }
}

fn read_payload() -> Option<HookPayload> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return None;
    }
    let mut buf = Vec::new();
    stdin
        .lock()
        .take(STDIN_MAX_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.is_empty() {
        return None;
    }
    serde_json::from_slice::<HookPayload>(&buf)
        .ok()
        .map(HookPayload::normalized)
}

fn is_single_normal_component(id: &str) -> bool {
    if id.is_empty() || id.contains(['/', '\\', '\0']) {
        return false;
    }
    let mut components = Path::new(id).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

pub(crate) fn session_marker_path_in(dir: &str, session_id: &str) -> Option<PathBuf> {
    if !is_single_normal_component(session_id) {
        return None;
    }
    let db_path = default_db_path().ok()?;
    Some(db_path.with_file_name(dir).join(session_id))
}

fn session_marker_path(session_id: Option<&str>) -> Option<PathBuf> {
    let session_id = session_id
        .map(str::trim)
        .filter(|id| is_single_normal_component(id))?;
    let db_path = default_db_path().ok()?;
    Some(db_path.with_file_name("nudged").join(session_id))
}

fn read_tail(path: &Path, max: u64) -> Option<String> {
    use std::io::{Seek, SeekFrom};
    let mut file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if start == 0 {
        return Some(text);
    }
    Some(
        text.split_once('\n')
            .map_or_else(String::new, |(_, rest)| rest.to_string()),
    )
}

pub(crate) fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn is_rotated_kpi_log(name: &str) -> bool {
    if name == "kpi-events.jsonl" {
        return false;
    }
    let has_jsonl_ext = Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"));
    (name.starts_with("kpi-events.") && has_jsonl_ext) || name == "kpi-events.jsonl.1"
}

fn parse_rotated_unix_ms(name: &str) -> Option<u128> {
    let rest = name.strip_prefix("kpi-events.")?.strip_suffix(".jsonl")?;
    rest.split('.').next()?.parse::<u128>().ok()
}

fn unique_rotated_path(log_path: &Path, now_ms: u128) -> PathBuf {
    let pid = std::process::id();
    let seq = ROTATE_SEQ.fetch_add(1, Ordering::Relaxed);
    let first = if seq == 0 {
        log_path.with_file_name(format!("kpi-events.{now_ms}.{pid}.jsonl"))
    } else {
        log_path.with_file_name(format!("kpi-events.{now_ms}.{pid}.{seq}.jsonl"))
    };
    if !first.exists() {
        return first;
    }
    for attempt in 1_u64..1_000 {
        let candidate =
            log_path.with_file_name(format!("kpi-events.{now_ms}.{pid}.{seq}.{attempt}.jsonl"));
        if !candidate.exists() {
            return candidate;
        }
    }
    log_path.with_file_name(format!("kpi-events.{now_ms}.{pid}.{seq}.extra.jsonl"))
}

fn cleanup_old_rotated_logs(dir: &Path, now_sys: SystemTime, now_ms: u128) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let retention = Duration::from_secs(KPI_EVENTS_RETENTION_SECS);
    let retention_ms = u128::from(KPI_EVENTS_RETENTION_SECS) * 1_000;
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !is_rotated_kpi_log(&name) {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let expired_by_name =
            parse_rotated_unix_ms(&name).is_some_and(|ms| now_ms.saturating_sub(ms) > retention_ms);
        let expired_by_mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|mtime| now_sys.duration_since(mtime).ok())
            .is_some_and(|age| age > retention);
        if expired_by_name || expired_by_mtime {
            let _ = fs::remove_file(path);
        }
    }
}

pub(crate) fn append_kpi_event(event: &serde_json::Value) {
    let Ok(db_path) = default_db_path() else {
        return;
    };
    let log_path = kpi_events_path_for(&db_path);
    let Some(parent) = log_path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let now_sys = SystemTime::now();
    let now_ms = now_sys
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    cleanup_old_rotated_logs(parent, now_sys, now_ms);
    if let Ok(meta) = fs::metadata(&log_path)
        && meta.len() > KPI_EVENTS_MAX_BYTES
    {
        let rotated = unique_rotated_path(&log_path, now_ms);
        if !rotated.exists() {
            let _ = fs::rename(&log_path, rotated);
        }
    }
    let Ok(mut line) = serde_json::to_string(event) else {
        return;
    };
    line.push('\n');
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Whether the session has not been asked since it started or was compacted.
/// Without a marker nobody knows, so it gets the whole question.
fn is_first_question(payload: &HookPayload) -> bool {
    payload
        .session()
        .and_then(|session| session_marker_path_in(ASKED_DIR, session))
        .filter(|_| default_db_path().is_ok_and(|path| path.exists()))
        .is_none_or(|marker| claim(&marker) || !marker.exists())
}

fn handle_user_prompt(payload: &HookPayload) {
    let Some(prompt) = payload
        .prompt
        .as_deref()
        .or(payload.last_user_input.as_deref())
    else {
        return;
    };
    if payload.is_follow_up_invocation() {
        return;
    }
    let reading = read_prompt(prompt);
    let rule = sets_standing_rule(prompt);
    let correction = || {
        if is_first_question(payload) {
            CORRECTION_REMINDER
        } else {
            CORRECTION_REMINDER_AGAIN
        }
    };
    let reminder = match (reading, rule) {
        (PromptReading::Other, false) => return,
        (PromptReading::Other, true) => RULE_REMINDER.to_string(),
        // The agent may see no complaint in it, and the rule would be lost.
        (PromptReading::Maybe, true) => format!("{}\n{RULE_REMINDER}", correction()),
        _ => correction().to_string(),
    };
    crate::out!("{}", reminder_response(payload.dialect(), &reminder));
    if reading != PromptReading::Correction {
        return;
    }
    let mut event = serde_json::json!({
        "ts": now_rfc3339(),
        "event": "correction",
    });
    if let (Some(session_id), Some(obj)) = (payload.session(), event.as_object_mut()) {
        obj.insert(
            "session_id".to_string(),
            serde_json::Value::String(session_id.to_string()),
        );
    }
    append_kpi_event(&event);
}

/// Sessions that already read the whole question about a correction.
pub(crate) const ASKED_DIR: &str = "asked";

/// The verification gate needs no transcript, the reminder to save lessons
/// does. What both have to say goes in one answer.
fn handle_stop(payload: &HookPayload) {
    let Some(session) = payload.session() else {
        return;
    };
    let reasons: Vec<String> = [
        crate::verify_gate::unverified(payload, session),
        unsaved_lessons(payload, session),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !reasons.is_empty() {
        let answer = continuation(payload.dialect(), &reasons.join("\n\n"));
        crate::out!("{answer}");
    }
}

/// The answer that keeps the agent working, with `reason` for it.
fn continuation(dialect: Dialect, reason: &str) -> serde_json::Value {
    match dialect {
        Dialect::Claude | Dialect::Copilot => {
            serde_json::json!({ "decision": "block", "reason": reason })
        }
        // Cursor continues with the reason as the next user message.
        Dialect::Cursor => serde_json::json!({ "followup_message": reason }),
        // Gemini rejects the response and retries with the reason.
        Dialect::Gemini => serde_json::json!({ "decision": "deny", "reason": reason }),
        Dialect::Antigravity => serde_json::json!({ "decision": "continue", "reason": reason }),
    }
}

/// The reminder to save what the session learned, once per session.
fn unsaved_lessons(payload: &HookPayload, session: &str) -> Option<String> {
    let marker = session_marker_path(Some(session))?;
    let jsonl = read_tail(Path::new(payload.transcript()?), TRANSCRIPT_TAIL_BYTES)?;
    let signals = analyze_transcript(&jsonl);
    let errors = repeated_errors(&jsonl);
    let needs_block = (!signals.saved_after_last_correction
        && (signals.corrections > 0 || signals.failed_tools >= 3))
        || !errors.unsaved.is_empty();
    let blocked = !payload.followed_up()
        && needs_block
        && marker
            .parent()
            .is_none_or(|parent| fs::create_dir_all(parent).is_ok())
        && fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
            .is_ok();
    append_kpi_event(&serde_json::json!({
        "ts": now_rfc3339(),
        "event": "stop",
        "session_id": session,
        "corrections": signals.corrections,
        "failed_tools": signals.failed_tools,
        "saved": signals.saved_after_last_correction,
        "repeated_errors": errors.repeated.len(),
        "blocked": blocked,
    }));
    blocked.then(|| stop_reason(&errors.unsaved))
}

/// The Stop reminder, naming errors that repeated so the agent can save their
/// fix with a trigger (it comes back on its own the next time).
fn stop_reason(repeated: &[(String, usize)]) -> String {
    if repeated.is_empty() {
        return STOP_REMINDER.to_string();
    }
    let list: Vec<String> = repeated
        .iter()
        .take(3)
        .map(|(sig, n)| format!("`{sig}` ({n} times)"))
        .collect();
    format!(
        "{STOP_REMINDER} Repeated errors: {}. If you found the fix, save it as a `bugfix` with `--trigger \"<signature>\"` (or `triggers` in save_memory) so it comes back on its own next time.",
        list.join(", ")
    )
}

/// Handles hooks that need no database. Tool events are returned to the
/// caller, which opens the database to recall lessons.
pub fn run() -> Option<HookPayload> {
    let payload = read_payload()?;
    match payload.event() {
        "UserPromptSubmit" => handle_user_prompt(&payload),
        "Stop" => handle_stop(&payload),
        "PreToolUse" | "PostToolUse" | "PostToolUseFailure" => return Some(payload),
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{is_single_normal_component, read_tail};

    #[test]
    fn tail_starts_at_a_line_boundary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("t.jsonl");
        std::fs::write(&path, "first line\nsecond\nthird\n").expect("write");
        assert_eq!(read_tail(&path, 9).as_deref(), Some("third\n"));
        assert_eq!(
            read_tail(&path, 1000).as_deref(),
            Some("first line\nsecond\nthird\n")
        );
    }

    #[test]
    fn rejects_invalid_session_ids() {
        assert!(is_single_normal_component("sess-1_abc"));
        assert!(!is_single_normal_component(""));
        assert!(!is_single_normal_component("."));
        assert!(!is_single_normal_component(".."));
        assert!(!is_single_normal_component("../escape"));
        assert!(!is_single_normal_component("a/b"));
        assert!(!is_single_normal_component("a\\b"));
    }
}
