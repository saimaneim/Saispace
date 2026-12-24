//! Imports Claude Code session transcripts (`~/.claude/projects/**/*.jsonl`)
//! into saispace memory with no LLM: user corrections become `preference`
//! memories, tool errors that a later call of the same tool fixed become
//! `bugfix` memories with the error as a recall trigger, and session and
//! compaction summaries become `session_summary` memories. Transcripts are
//! only read; topics are stable hashes, so re-running the import is a no-op.

use crate::db::Db;
use crate::db::import::{Candidate, ImportReport, non_empty, parse_optional_time};
use crate::error::{CoreError, CoreResult};
use crate::learning::{
    failed_result_text, is_correction, is_failed_result, is_synthetic_text, strip_ignored_tags,
};
use crate::models::MemoryKind;
use crate::paths::{canonical_project_path, find_project_marker};
use crate::recall::error_signature;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Short enough to be a direct instruction, not a pasted brief.
const MAX_CORRECTION_CHARS: usize = 500;
const MIN_CORRECTION_CHARS: usize = 8;
const MAX_CORRECTIONS_PER_SESSION: usize = 20;
const MAX_ERRORS_PER_SESSION: usize = 10;
/// A fix must come within this many tool results of the failure.
const FIX_WINDOW: usize = 12;
const SNIPPET_CHARS: usize = 240;
/// A refused or interrupted tool call is the user's choice, not an error.
pub(crate) const REFUSALS: [&str; 3] = [
    "doesn't want to proceed",
    "request interrupted",
    "user rejected",
];

#[derive(Debug, Clone, Default)]
pub struct ClaudeCodeImportOptions {
    /// Only sessions whose project matches this name (case-insensitive).
    pub project: Option<String>,
    /// Compute the report without writing anything to saispace.
    pub dry_run: bool,
}

/// `$CLAUDE_CONFIG_DIR/projects`, else `~/.claude/projects`.
#[must_use]
pub fn default_claude_code_path(home: Option<&Path>) -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".claude")))
        .map(|dir| dir.join("projects"))
}

/// Every `*.jsonl` under `root` (or `root` itself when it is one), sorted.
/// Symlinked directories are not followed.
pub(crate) fn transcript_files(
    root: &Path,
    with_subagents: bool,
    skipped: &mut Vec<String>,
) -> CoreResult<Vec<PathBuf>> {
    if root.is_file() {
        return Ok(vec![root.to_path_buf()]);
    }
    if !root.is_dir() {
        return Err(CoreError::Validation(format!(
            "Claude Code projects directory not found: {}",
            root.display()
        )));
    }
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if dir == root => {
                return Err(CoreError::Validation(format!(
                    "cannot read {}: {err}",
                    dir.display()
                )));
            }
            Err(err) => {
                skipped.push(format!("{}: {err}", dir.display()));
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    skipped.push(format!("{}: {err}", dir.display()));
                    continue;
                }
            };
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(err) => {
                    skipped.push(format!("{}: {err}", entry.path().display()));
                    continue;
                }
            };
            let path = entry.path();
            if kind.is_dir() {
                // Subagent transcripts only hold the agent's own prompts.
                if with_subagents || path.file_name().is_some_and(|n| n != "subagents") {
                    pending.push(path);
                }
            } else if kind.is_file() && path.extension().is_some_and(|e| e == "jsonl") {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// 64-bit FNV-1a as 16 hex digits: stable across runs and Rust versions,
/// unlike `DefaultHasher`, so topics survive re-imports.
fn stable_hash(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |acc, byte| {
        (acc ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

fn snippet(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let cut: String = flat.chars().take(max).collect();
    format!("{cut}…")
}

/// The project name of a session's `cwd`: the one its marker declares, else
/// the folder of the nearest ancestor with a `.git` when it still exists on
/// disk, else the folder itself. A linked worktree counts as its repository.
pub(crate) fn project_of(cwd: &str) -> Option<String> {
    let path = canonical_project_path(Path::new(cwd));
    let path = path.as_path();
    if let Some((_, name)) = find_project_marker(path) {
        return Some(name);
    }
    let root = path
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(path);
    non_empty(root.file_name().map(|n| n.to_string_lossy().into_owned()))
}

pub(crate) fn text_blocks(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// What the human typed: each text block is stripped of harness tags and
/// dropped when synthetic on its own, so a caveat next to a correction does
/// not hide it.
fn human_text(content: &Value) -> String {
    let clean = |text: &str| {
        let cleaned = strip_ignored_tags(text);
        let trimmed = cleaned.trim();
        (!trimmed.is_empty() && !is_synthetic_text(trimmed)).then(|| trimmed.to_string())
    };
    match content {
        Value::String(text) => clean(text).unwrap_or_default(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .filter_map(clean)
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn flag(entry: &Value, name: &str) -> bool {
    entry.get(name).and_then(Value::as_bool).unwrap_or(false)
}

/// The program a command line is about: `cd app && FOO=1 cargo test` is
/// `cargo`. Pairing on `cd` would call any later `cd` the fix.
fn main_program(command: &str) -> &str {
    let programs = command.split(['\n', ';', '&', '|']).filter_map(|step| {
        step.split_whitespace()
            .find(|word| !word.contains('=') && *word != "env" && *word != "sudo")
    });
    let mut first = None;
    for program in programs {
        first = first.or(Some(program));
        if !matches!(program, "cd" | "export" | "source" | "set" | ".") {
            return program;
        }
    }
    first.unwrap_or_default()
}

/// What a tool call did, in one line, and the key that pairs a failure with
/// its fix: the command's first word for Bash, the tool name otherwise.
fn call_summary(name: &str, input: &Value) -> (String, String) {
    let field = |key: &str| input.get(key).and_then(Value::as_str).unwrap_or_default();
    if name.eq_ignore_ascii_case("bash") {
        let command = snippet(field("command"), 160);
        let program = main_program(field("command"));
        return (format!("Bash: {command}"), format!("bash:{program}"));
    }
    let target = ["file_path", "path", "pattern", "url"]
        .iter()
        .map(|key| field(key))
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    (
        snippet(&format!("{name} {target}"), 160),
        format!("{}:{target}", name.to_lowercase()),
    )
}

struct FailedCall {
    pair_key: String,
    call: String,
    signature: String,
    output: String,
    at: usize,
}

/// Facts collected from one transcript before they become candidates.
#[derive(Default)]
struct Session {
    id: String,
    project: Option<String>,
    first_at: Option<DateTime<Utc>>,
    branch: Option<String>,
    candidates: Vec<Candidate>,
    corrections: usize,
    errors: usize,
    tool_uses: HashMap<String, (String, String)>,
    open: Vec<FailedCall>,
    results_seen: usize,
    last_assistant_text: String,
}

impl Session {
    fn push(
        &mut self,
        kind: MemoryKind,
        title: String,
        content: String,
        topic_key: String,
        at: Option<DateTime<Utc>>,
    ) -> &mut Candidate {
        self.candidates.push(Candidate {
            source: format!("session {}", self.id),
            kind,
            title,
            content,
            project: self.project.clone(),
            topic_key,
            created_at: at,
            updated_at: at,
            triggers: Vec::new(),
        });
        let last = self.candidates.len() - 1;
        &mut self.candidates[last]
    }

    fn project_key(&self) -> String {
        self.project.as_deref().unwrap_or_default().to_lowercase()
    }

    fn user_entry(&mut self, entry: &Value, at: Option<DateTime<Utc>>) {
        let Some(content) = entry.get("message").and_then(|m| m.get("content")) else {
            return;
        };
        if flag(entry, "isCompactSummary") {
            self.compact_summary(entry, &text_blocks(content), at);
            return;
        }
        if let Value::Array(blocks) = content {
            for block in blocks {
                if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                    self.tool_result(block, entry, at);
                }
            }
        }
        if !flag(entry, "isMeta") {
            self.correction(&human_text(content), at);
        }
    }

    fn compact_summary(&mut self, entry: &Value, text: &str, at: Option<DateTime<Utc>>) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let key = stable_hash(
            entry
                .get("uuid")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .unwrap_or(text),
        );
        let when = at.map_or_else(String::new, |t| t.format(" %Y-%m-%d %H:%M").to_string());
        let title = format!(
            "Session summary: {}{when}",
            self.project.as_deref().unwrap_or_default()
        );
        let topic = format!("claude-code-compact-{key}");
        self.push(
            MemoryKind::SessionSummary,
            title,
            text.to_string(),
            topic,
            at,
        );
    }

    fn correction(&mut self, raw: &str, at: Option<DateTime<Utc>>) {
        if self.corrections >= MAX_CORRECTIONS_PER_SESSION {
            return;
        }
        let cleaned = strip_ignored_tags(raw);
        let text = cleaned.trim();
        let length = text.chars().count();
        if !(MIN_CORRECTION_CHARS..=MAX_CORRECTION_CHARS).contains(&length)
            || is_synthetic_text(text)
            || !is_correction(text)
        {
            return;
        }
        let mut content = format!("The user corrected the agent: {text}\n");
        if !self.last_assistant_text.is_empty() {
            let _ = writeln!(
                content,
                "Agent had just said: {}",
                snippet(&self.last_assistant_text, SNIPPET_CHARS)
            );
        }
        let title = format!("Correction: {}", snippet(text, 80));
        let topic = format!(
            "claude-code-correction-{}",
            stable_hash(&format!("{}\n{}", self.project_key(), text.to_lowercase()))
        );
        self.corrections += 1;
        self.push(MemoryKind::Preference, title, content, topic, at);
    }

    fn assistant_entry(&mut self, entry: &Value) {
        let Some(content) = entry.get("message").and_then(|m| m.get("content")) else {
            return;
        };
        let text = text_blocks(content);
        if !text.trim().is_empty() {
            self.last_assistant_text = text;
        }
        let Value::Array(blocks) = content else {
            return;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            let (Some(id), Some(name)) = (
                block.get("id").and_then(Value::as_str),
                block.get("name").and_then(Value::as_str),
            ) else {
                continue;
            };
            let input = block.get("input").unwrap_or(&Value::Null);
            self.tool_uses
                .insert(id.to_string(), call_summary(name, input));
        }
    }

    fn tool_result(&mut self, block: &Value, entry: &Value, at: Option<DateTime<Utc>>) {
        let Some((call, pair_key)) = block
            .get("tool_use_id")
            .and_then(Value::as_str)
            .and_then(|id| self.tool_uses.get(id))
            .cloned()
        else {
            return;
        };
        self.results_seen += 1;
        if is_failed_result(block, entry) {
            let output = failed_result_text(block, entry).unwrap_or_default();
            let lowered = output.to_lowercase();
            if REFUSALS.iter().any(|r| lowered.contains(r)) {
                return;
            }
            if let Some(signature) = error_signature(&output) {
                self.open.push(FailedCall {
                    pair_key,
                    call,
                    signature,
                    output,
                    at: self.results_seen,
                });
            }
            return;
        }
        let results_seen = self.results_seen;
        self.open.retain(|f| results_seen - f.at <= FIX_WINDOW);
        // Every earlier failure of this tool is settled by the success.
        let (settled, still_open): (Vec<_>, Vec<_>) = std::mem::take(&mut self.open)
            .into_iter()
            .partition(|f| f.pair_key == pair_key);
        self.open = still_open;
        if let Some(failed) = settled.last() {
            self.resolved_error(failed, &call, at);
        }
    }

    fn resolved_error(&mut self, failed: &FailedCall, fixed_by: &str, at: Option<DateTime<Utc>>) {
        if self.errors >= MAX_ERRORS_PER_SESSION {
            return;
        }
        let mut content = format!(
            "Error: {}\nFailed call: {}\nFixed by: {fixed_by}\n",
            snippet(&failed.output, 300),
            failed.call
        );
        if !self.last_assistant_text.is_empty() {
            let _ = writeln!(
                content,
                "Agent said: {}",
                snippet(&self.last_assistant_text, SNIPPET_CHARS)
            );
        }
        let title = format!("Resolved error: {}", snippet(&failed.signature, 80));
        let topic = format!(
            "claude-code-error-{}",
            stable_hash(&format!("{}\n{}", self.project_key(), failed.signature))
        );
        let at = at.or(self.first_at);
        self.errors += 1;
        self.push(MemoryKind::Bugfix, title, content, topic, at)
            .triggers
            .push(failed.signature.clone());
    }

    fn summary_line(&mut self, entry: &Value) {
        let Some(summary) = entry
            .get("summary")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let mut content = format!("Summary: {summary}\nSession: {}\n", self.id);
        if let Some(branch) = &self.branch {
            let _ = writeln!(content, "Branch: {branch}");
        }
        let title = format!("Session summary: {}", snippet(summary, 80));
        let topic = format!(
            "claude-code-summary-{}",
            stable_hash(&format!("{}\n{}\n{summary}", self.project_key(), self.id))
        );
        let at = self.first_at;
        self.push(MemoryKind::SessionSummary, title, content, topic, at);
    }
}

/// Lines of a transcript, decoded lossily so one bad byte does not hide the
/// rest; a read error ends the transcript and is reported.
fn lossy_lines(mut reader: BufReader<File>, path: &Path, report: &mut ImportReport) -> Vec<String> {
    let mut lines = Vec::new();
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) => break,
            Ok(_) => lines.push(String::from_utf8_lossy(&buffer).into_owned()),
            Err(err) => {
                report.skipped.push(format!("{}: {err}", path.display()));
                break;
            }
        }
    }
    lines
}

/// The first `cwd` in a transcript, so every candidate knows its project
/// before any entry is processed.
pub(crate) fn first_cwd(path: &Path) -> Option<String> {
    let mut reader = BufReader::new(File::open(path).ok()?);
    let mut buffer = Vec::new();
    while reader.read_until(b'\n', &mut buffer).ok()? > 0 {
        let line = String::from_utf8_lossy(&buffer).into_owned();
        buffer.clear();
        if let Ok(entry) = serde_json::from_str::<Value>(line.trim())
            && !flag(&entry, "isSidechain")
            && let Some(cwd) = entry.get("cwd").and_then(Value::as_str)
        {
            return Some(cwd.to_string());
        }
    }
    None
}

/// Reads one transcript. Sidechain entries (subagent conversations) are
/// skipped: their "user" turns are the agent's own prompts, not the human's.
fn read_session(path: &Path, report: &mut ImportReport) -> Option<Vec<Candidate>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) => {
            report.skipped.push(format!("{}: {err}", path.display()));
            return None;
        }
    };
    let mut session = Session {
        id: path
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned()),
        project: first_cwd(path).as_deref().and_then(project_of),
        ..Session::default()
    };
    if session.project.is_none() {
        report.skipped.push(format!(
            "{}: no cwd, cannot tell the project",
            path.display()
        ));
        return None;
    }
    let mut summaries = Vec::new();
    for line in lossy_lines(BufReader::new(file), path, report) {
        let Ok(entry) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if flag(&entry, "isSidechain") {
            continue;
        }
        if session.branch.is_none() {
            session.branch = non_empty(
                entry
                    .get("gitBranch")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            );
        }
        let at = parse_optional_time(entry.get("timestamp").and_then(Value::as_str));
        session.first_at = session.first_at.or(at);
        match entry.get("type").and_then(Value::as_str) {
            Some("summary") => summaries.push(entry),
            Some("user") => session.user_entry(&entry, at),
            Some("assistant") => session.assistant_entry(&entry),
            _ => {}
        }
    }
    for entry in &summaries {
        session.summary_line(entry);
    }
    Some(session.candidates)
}

impl Db {
    /// # Errors
    ///
    /// Returns an error if the transcripts directory cannot be listed or
    /// saispace cannot be queried. An unreadable transcript is reported in
    /// `skipped`, not an error.
    pub async fn import_claude_code(
        &self,
        root: &Path,
        options: &ClaudeCodeImportOptions,
    ) -> CoreResult<ImportReport> {
        let mut report = ImportReport {
            dry_run: options.dry_run,
            ..ImportReport::default()
        };
        let mut candidates = Vec::new();
        for path in transcript_files(root, false, &mut report.skipped)? {
            if let Some(found) = read_session(&path, &mut report) {
                candidates.extend(found);
            }
        }
        self.import_candidates(candidates, options.project.as_deref(), report)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::{project_of, snippet, stable_hash};

    #[test]
    fn hash_is_stable_and_distinguishes_text() {
        assert_eq!(stable_hash("a"), "af63dc4c8601ec8c");
        assert_ne!(stable_hash("a"), stable_hash("b"));
    }

    #[test]
    fn snippet_flattens_whitespace_and_caps_length() {
        assert_eq!(snippet("a\n  b", 10), "a b");
        assert_eq!(snippet("abcdef", 3), "abc…");
    }

    #[test]
    fn project_falls_back_to_the_folder_name() {
        assert_eq!(
            project_of("/nonexistent/dir/saispace").as_deref(),
            Some("saispace")
        );
    }
}
