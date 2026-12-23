//! The files a tool call changes, and what the project's checks
//! (`.agents/checks`) say about them right after, while the agent still has
//! the change in mind.

use crate::nudge::HookPayload;
use saispace_core::memory_render::excerpt;
use saispace_core::recall::command_fingerprint;
use saispace_core::written_files::files_written_by;
use saispace_rules::{Engine, Finding, find_root, load_rules};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The tools that change files, in lower case: Claude Code, Cursor and
/// `OpenCode`, Gemini and Qwen, Antigravity, Codex, Hermes.
const EDIT_TOOLS: &[&str] = &[
    "edit",
    "write",
    "multiedit",
    "notebookedit",
    "delete",
    "replace",
    "write_file",
    "edit_file",
    "patch",
    "apply_patch",
];
const PATH_KEYS: &[&str] = &["file_path", "filePath", "notebook_path", "path", "Path"];
const PATCH_MARKS: &[&str] = &["*** Update File: ", "*** Delete File: ", "*** Add File: "];
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_FINDINGS: usize = 5;

pub(crate) struct ChangedFile {
    root: PathBuf,
    /// Relative to `root`, with `/`.
    pub(crate) rel: String,
}

pub(crate) fn is_edit(payload: &HookPayload) -> bool {
    payload
        .tool_name
        .as_deref()
        .is_some_and(|tool| EDIT_TOOLS.contains(&tool.to_ascii_lowercase().as_str()))
}

/// The files the call changes that exist now: before the call, a new file is
/// not one of them.
pub(crate) fn changed_files(payload: &HookPayload) -> Vec<ChangedFile> {
    let paths = if is_edit(payload) {
        payload
            .tool_input
            .as_ref()
            .map_or_else(Vec::new, paths_of_edit)
    } else {
        payload
            .shell_command()
            .map_or_else(Vec::new, files_written_by)
    };
    let base = payload
        .project_dir()
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    paths
        .iter()
        .filter_map(|path| existing_file(&base.join(path)))
        .collect()
}

fn paths_of_edit(input: &Value) -> Vec<String> {
    let named = PATH_KEYS
        .iter()
        .find_map(|key| input.get(key)?.as_str())
        .map(str::to_string);
    let patch = input.as_str().into_iter().chain(
        input
            .as_object()
            .into_iter()
            .flat_map(|fields| fields.values().filter_map(Value::as_str)),
    );
    let patched = patch
        .filter(|text| text.contains("*** Begin Patch"))
        .flat_map(str::lines)
        .filter_map(|line| PATCH_MARKS.iter().find_map(|mark| line.strip_prefix(mark)))
        .map(|path| path.trim().to_string());
    named.into_iter().chain(patched).collect()
}

fn existing_file(path: &Path) -> Option<ChangedFile> {
    let path = path.canonicalize().ok().filter(|path| path.is_file())?;
    let root = find_root(path.parent()?);
    let rel = path
        .strip_prefix(&root)
        .ok()?
        .to_string_lossy()
        .replace('\\', "/");
    Some(ChangedFile { root, rel })
}

/// The findings that the working tree has and `HEAD` had not, with a
/// fingerprint of each one, so a session hears about it once.
pub(crate) fn new_findings(files: &[ChangedFile]) -> Vec<(String, Finding)> {
    files
        .iter()
        .flat_map(|file| findings_of(file).unwrap_or_default())
        .collect()
}

fn findings_of(file: &ChangedFile) -> Option<Vec<(String, Finding)>> {
    let path = file.root.join(&file.rel);
    if path.metadata().ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    let mut rules = load_rules(&file.root).ok()?;
    // A rule that only guides has nothing to check.
    rules.retain(|rule| rule.check.is_some());
    if rules.is_empty() {
        return None;
    }
    let engine = Engine::new(&rules).ok()?;
    let found = engine.check_text(&file.rel, &std::fs::read_to_string(&path).ok()?);
    if found.is_empty() {
        return None;
    }
    let mut known: HashMap<String, usize> = HashMap::new();
    for finding in engine.check_text(&file.rel, &text_at_head(file).unwrap_or_default()) {
        *known.entry(fingerprint(&finding)).or_default() += 1;
    }
    let new = found.into_iter().filter_map(|finding| {
        let id = fingerprint(&finding);
        match known.get_mut(&id).filter(|left| **left > 0) {
            Some(left) => {
                *left -= 1;
                None
            }
            None => Some((id, finding)),
        }
    });
    Some(new.collect())
}

/// Without the line, which any edit above it moves, nor the count of a file
/// that was already too long.
fn fingerprint(finding: &Finding) -> String {
    let snippet = finding.snippet.replace(|c: char| c.is_ascii_digit(), "");
    command_fingerprint(&format!("{} {} {snippet}", finding.rule, finding.path))
}

fn text_at_head(file: &ChangedFile) -> Option<String> {
    let out = Command::new("git")
        .arg("show")
        .arg(format!("HEAD:./{}", file.rel))
        .current_dir(&file.root)
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    String::from_utf8(out.stdout).ok()
}

pub(crate) fn render(findings: &[&Finding]) -> String {
    let mut out = String::from(
        "saispace: this change breaks rules of the project (.agents/checks). Fix it now, before you go on:\n",
    );
    for finding in findings.iter().take(MAX_FINDINGS) {
        let _ = write!(
            out,
            "- {}:{} [{}] {}",
            finding.path,
            finding.line,
            finding.rule,
            excerpt(&finding.message, 160)
        );
        if let Some(fix) = &finding.fix {
            let _ = write!(out, ". Fix: {}", excerpt(fix, 160));
        }
        out.push('\n');
    }
    if findings.len() > MAX_FINDINGS {
        let _ = writeln!(
            out,
            "- and {} more: `sai check --changed`",
            findings.len() - MAX_FINDINGS
        );
    }
    out
}
