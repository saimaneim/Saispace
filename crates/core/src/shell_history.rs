//! The shell commands the agents already ran, read from what Claude Code,
//! Codex and `OpenCode` keep, so a guard is tried on real commands before it is
//! proposed. Their files are only read, and nothing of them is stored.

mod codex;
mod opencode;

use crate::audit::error_kind;
use crate::db::import_claude_code::{
    REFUSALS, default_claude_code_path, project_of, transcript_files,
};
use crate::learning::{failed_result_text, is_failed_result};
use crate::recall::{is_guard_denial, normalize_text, trigger_fires};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const HISTORY_DAYS: u64 = 30;
/// Newest transcripts first: past this many bytes the older ones are left out.
const MAX_HISTORY_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Worked,
    /// The output holds the error the lesson is about.
    HitTheError,
    FailedOtherwise,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCall {
    pub command: String,
    pub outcome: Outcome,
    /// What went wrong, without what changes from one time to the next.
    pub error: Option<String>,
    /// Which of the sessions of the history ran it.
    pub session: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ShellHistory {
    pub calls: Vec<ShellCall>,
    pub sessions: usize,
    /// The agents that ran them.
    pub agents: Vec<&'static str>,
    /// Transcripts that were left out, the oldest: they are too many.
    pub left_out: usize,
}

/// Where each agent keeps what it ran.
#[derive(Debug, Clone, Default)]
pub struct HistorySources {
    /// Claude Code's transcripts.
    pub claude_code: Option<PathBuf>,
    /// Codex's session rollouts.
    pub codex: Option<PathBuf>,
    /// The database of `OpenCode` v2.
    pub opencode: Option<PathBuf>,
}

impl HistorySources {
    /// The places the agents use on this machine, for those that exist.
    #[must_use]
    pub fn of_user(home: Option<&Path>) -> Self {
        let dir = |variable: &str, default: &str| {
            std::env::var_os(variable)
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from)
                .or_else(|| home.map(|home| home.join(default)))
        };
        Self {
            claude_code: default_claude_code_path(home).filter(|path| path.is_dir()),
            codex: dir("CODEX_HOME", ".codex")
                .map(|dir| dir.join("sessions"))
                .filter(|path| path.is_dir()),
            opencode: dir("XDG_DATA_HOME", ".local/share")
                .map(|dir| dir.join("opencode").join("opencode.db"))
                .filter(|path| path.is_file()),
        }
    }

    /// The size of the transcripts to read, for whoever has to wait.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        recent_transcripts(self).iter().map(|found| found.len).sum()
    }
}

/// Commands of the last [`HISTORY_DAYS`] days, those of `project` or of every
/// project. `triggers` tell the lesson's error from the rest. What cannot be
/// read is left out.
pub async fn shell_history(
    sources: &HistorySources,
    project: Option<&str>,
    triggers: &[String],
) -> ShellHistory {
    let mut history = ShellHistory::default();
    if let Some(database) = &sources.opencode
        && let Ok(found) = opencode::calls(database, oldest(), project, triggers).await
        && found.sessions > 0
    {
        history = found;
        history.agents.push("OpenCode");
    }
    let mut seen = HashSet::new();
    let mut bytes = 0;
    let since = oldest().into();
    let mut sessions: HashMap<String, usize> = HashMap::new();
    for transcript in recent_transcripts(sources) {
        let (cwd, id) = match transcript.agent {
            Agent::ClaudeCode => origin(&transcript.path),
            Agent::Codex => (codex::cwd(&transcript.path), None),
        };
        if !of_project(cwd.as_deref(), project) {
            continue;
        }
        bytes += transcript.len;
        if bytes > MAX_HISTORY_BYTES {
            history.left_out += 1;
            continue;
        }
        let before = history.calls.len();
        let name = match transcript.agent {
            Agent::ClaudeCode => {
                read_calls(
                    &transcript.path,
                    since,
                    triggers,
                    &mut seen,
                    &mut history.calls,
                );
                "Claude Code"
            }
            Agent::Codex => {
                codex::read_calls(
                    &transcript.path,
                    since,
                    triggers,
                    &mut seen,
                    &mut history.calls,
                );
                "Codex"
            }
        };
        if history.calls.len() > before {
            // A subagent writes its own transcript, with the id of its session.
            let id = id.unwrap_or_else(|| transcript.path.display().to_string());
            let session = *sessions.entry(id).or_insert(history.sessions);
            history.sessions = history.sessions.max(session + 1);
            for call in &mut history.calls[before..] {
                call.session = session;
            }
            if !history.agents.contains(&name) {
                history.agents.push(name);
            }
        }
    }
    history.agents.sort_unstable();
    history
}

fn of_project(cwd: Option<&str>, project: Option<&str>) -> bool {
    project.is_none_or(|name| {
        cwd.and_then(project_of)
            .is_some_and(|found| found.eq_ignore_ascii_case(name))
    })
}

/// The folder and the session of a transcript of Claude Code.
fn origin(path: &Path) -> (Option<String>, Option<String>) {
    let Ok(file) = File::open(path) else {
        return (None, None);
    };
    BufReader::new(file)
        .split(b'\n')
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_slice::<Value>(&line).ok())
        .find_map(|entry| {
            let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_string);
            text("cwd").map(|cwd| (Some(cwd), text("sessionId")))
        })
        .unwrap_or_default()
}

/// Whether an entry is from before the days that count: a session may go on for
/// weeks.
fn is_older(entry: &Value, since: DateTime<Utc>) -> bool {
    entry
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .is_some_and(|at| at < since)
}

fn oldest() -> SystemTime {
    SystemTime::now() - Duration::from_hours(HISTORY_DAYS * 24)
}

#[derive(Clone, Copy)]
enum Agent {
    ClaudeCode,
    Codex,
}

struct Transcript {
    agent: Agent,
    path: PathBuf,
    modified: SystemTime,
    len: u64,
}

/// Newest first, whichever agent wrote them.
fn recent_transcripts(sources: &HistorySources) -> Vec<Transcript> {
    let oldest = oldest();
    let mut recent = Vec::new();
    for (agent, root) in [
        (Agent::ClaudeCode, &sources.claude_code),
        (Agent::Codex, &sources.codex),
    ] {
        let Some(root) = root else { continue };
        let files = transcript_files(root, true, &mut Vec::new()).unwrap_or_default();
        recent.extend(files.into_iter().filter_map(|path| {
            let meta = path.metadata().ok()?;
            let modified = meta.modified().ok()?;
            (modified >= oldest).then_some(Transcript {
                agent,
                path,
                modified,
                len: meta.len(),
            })
        }));
    }
    recent.sort_by_key(|transcript| std::cmp::Reverse(transcript.modified));
    recent
}

/// `seen` holds the ids of calls already read: a forked session copies the
/// transcript it comes from.
fn read_calls(
    path: &Path,
    since: DateTime<Utc>,
    triggers: &[String],
    seen: &mut HashSet<String>,
    calls: &mut Vec<ShellCall>,
) {
    let Ok(file) = File::open(path) else {
        return;
    };
    let mut reader = BufReader::new(file);
    let mut buffer = Vec::new();
    let mut running: HashMap<String, String> = HashMap::new();
    loop {
        buffer.clear();
        if !reader
            .read_until(b'\n', &mut buffer)
            .is_ok_and(|read| read > 0)
        {
            return;
        }
        let line = String::from_utf8_lossy(&buffer);
        // Most of a transcript is what other tools printed: it is not parsed.
        let asks = line.contains("\"tool_use\"") && line.contains("\"Bash\"");
        if !asks && !running.keys().any(|id| line.contains(id)) {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let blocks = entry
            .pointer("/message/content")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        for block in blocks {
            let text = |key: &str| block.get(key).and_then(Value::as_str);
            match text("type") {
                Some("tool_use") => {
                    if let (Some("Bash"), Some(id), Some(command)) = (
                        text("name"),
                        text("id"),
                        block.pointer("/input/command").and_then(Value::as_str),
                    ) && !is_older(&entry, since)
                        && seen.insert(id.to_string())
                    {
                        running.insert(id.to_string(), command.to_string());
                    }
                }
                Some("tool_result") => {
                    let command = text("tool_use_id").and_then(|id| running.remove(id));
                    calls.extend(
                        command.and_then(|command| call_of(command, block, &entry, triggers)),
                    );
                }
                _ => {}
            }
        }
    }
}

fn call_of(
    command: String,
    block: &Value,
    entry: &Value,
    triggers: &[String],
) -> Option<ShellCall> {
    let failed = is_failed_result(block, entry);
    let answer = failed_result_text(block, entry).unwrap_or_default();
    let lowered = answer.to_lowercase();
    if failed && REFUSALS.iter().any(|r| lowered.contains(r)) {
        return None;
    }
    // Claude Code keeps the stderr of a command that worked apart.
    let stderr = entry
        .pointer("/toolUseResult/stderr")
        .and_then(Value::as_str)
        .unwrap_or_default();
    judge(command, &answer, stderr, failed, triggers)
}

/// `None` for a command a guard stopped, and for one that worked but printed
/// the error: a step that failed in the middle and a file that quotes the
/// error look the same.
fn judge(
    command: String,
    answer: &str,
    stderr: &str,
    failed: bool,
    triggers: &[String],
) -> Option<ShellCall> {
    if is_guard_denial(answer) {
        return None;
    }
    let shows_the_error = |text: &str| {
        let text = normalize_text(text);
        triggers.iter().any(|t| trigger_fires(t, &text, &[]))
    };
    let outcome = match (failed, shows_the_error(answer)) {
        (true, true) => Outcome::HitTheError,
        (true, false) => Outcome::FailedOtherwise,
        (false, _) if shows_the_error(stderr) => Outcome::HitTheError,
        (false, true) => return None,
        (false, false) => Outcome::Worked,
    };
    Some(ShellCall {
        error: failed.then(|| error_kind(answer)).flatten(),
        command,
        outcome,
        session: 0,
    })
}
