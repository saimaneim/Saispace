//! The files a tool call changes, and what the project's checks
//! (`.agents/checks`) say about them right after, while the agent still has
//! the change in mind.

use crate::nudge::{Dialect, HookPayload};
use saispace_core::memory_render::excerpt;
use saispace_core::models::Memory;
use saispace_core::recall::{code_guard, command_fingerprint, lesson_text};
use saispace_core::short_id;
use saispace_core::written_files::{files_written_by, shell_files};
use saispace_rules::{Check, Engine, Finding, RuleDef, Severity, find_root, load_rules};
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
const READ_TOOLS: &[&str] = &["read", "read_file", "view_file"];
const PATH_KEYS: &[&str] = &[
    "file_path",
    "filePath",
    "notebook_path",
    "path",
    "Path",
    "absolute_path",
    "AbsolutePath",
];
const PATCH_MARKS: &[&str] = &["*** Update File: ", "*** Delete File: ", "*** Add File: "];
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_FINDINGS: usize = 5;
/// A command that prints more files is a search, not a file being opened.
const MAX_FILES_READ: usize = 5;

pub(crate) struct ChangedFile {
    root: PathBuf,
    /// Relative to `root`, with `/`.
    pub(crate) rel: String,
}

pub(crate) fn is_edit(payload: &HookPayload) -> bool {
    uses_tool(payload, EDIT_TOOLS)
}

fn uses_tool(payload: &HookPayload, tools: &[&str]) -> bool {
    payload
        .tool_name
        .as_deref()
        .is_some_and(|tool| tools.contains(&tool.to_ascii_lowercase().as_str()))
}

pub(crate) fn is_read(payload: &HookPayload) -> bool {
    uses_tool(payload, READ_TOOLS)
}

/// The files the call opens to read.
pub(crate) fn read_files(payload: &HookPayload) -> Vec<ChangedFile> {
    // Antigravity shows what the hook answers in place of the file: without the
    // text that was read, the agent would lose it.
    let has_result = payload.result.as_ref().is_some_and(|text| !text.is_empty());
    if payload.dialect() == Dialect::Antigravity && !has_result {
        return Vec::new();
    }
    let paths = if is_read(payload) {
        payload
            .tool_input
            .as_ref()
            .map_or_else(Vec::new, paths_of_edit)
    } else if is_edit(payload) {
        Vec::new()
    } else {
        payload
            .shell_command()
            .map_or_else(Vec::new, |command| shell_files(command).read)
    };
    let mut files = existing(payload, &paths);
    if files.len() > MAX_FILES_READ {
        files.clear();
    }
    files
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
    existing(payload, &paths)
}

fn existing(payload: &HookPayload, paths: &[String]) -> Vec<ChangedFile> {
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
/// fingerprint of each one, so a session hears about it once. `lessons` go
/// with the rules of the project.
pub(crate) fn new_findings(files: &[ChangedFile], lessons: &[RuleDef]) -> Vec<(String, Finding)> {
    files
        .iter()
        .flat_map(|file| findings_of(file, lessons).unwrap_or_default())
        .collect()
}

fn findings_of(file: &ChangedFile, lessons: &[RuleDef]) -> Option<Vec<(String, Finding)>> {
    let path = file.root.join(&file.rel);
    if path.metadata().ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    let mut rules = load_rules(&file.root).unwrap_or_default();
    // A rule that only guides has nothing to check.
    rules.retain(|rule| rule.check.is_some());
    rules.extend_from_slice(lessons);
    if rules.is_empty() {
        return None;
    }
    let engine = Engine::for_file(&rules, &file.rel).ok()?;
    let found = engine.check_text(&file.rel, &std::fs::read_to_string(&path).ok()?);
    if found.is_empty() {
        return None;
    }
    let mut known: HashMap<String, usize> = HashMap::new();
    for finding in engine.check_text(&file.rel, &text_at_head(file)?) {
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

/// The file in the last commit, empty when it was not there. `None` when git
/// cannot say: then nothing tells what is new, and nothing is reported.
fn text_at_head(file: &ChangedFile) -> Option<String> {
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(&file.root)
            .output()
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| String::from_utf8(out.stdout).ok())
    };
    git(&["show", &format!("HEAD:./{}", file.rel)]).or_else(|| {
        let is_new = match git(&["ls-tree", "HEAD", "--", &file.rel]) {
            Some(listed) => listed.is_empty(),
            // A repository without commits: all of it is new.
            None => {
                git(&["rev-parse", "--verify", "--quiet", "HEAD"]).is_none()
                    && git(&["rev-parse", "--git-dir"]).is_some()
            }
        };
        is_new.then(String::new)
    })
}

/// The lessons that forbid some code, as rules.
pub(crate) fn rules_of(lessons: &[(Memory, Vec<String>)]) -> Vec<RuleDef> {
    lessons
        .iter()
        .flat_map(|(memory, guards)| {
            let guards = guards.iter().filter_map(|guard| code_guard(guard));
            guards.enumerate().map(|(i, (glob, regex))| RuleDef {
                id: format!("lesson-{}-{i}", short_id(memory.id)),
                description: memory.title.clone(),
                severity: Severity::Warn,
                files: vec![glob.to_string()],
                exclude: Vec::new(),
                only_if: None,
                unless: None,
                check: Some(Check::Forbid {
                    pattern: regex.to_string(),
                    stop_at: None,
                    multiline: false,
                    unless_line: None,
                    except: None,
                    within: None,
                    unless_span: None,
                    unless_before: None,
                    before_chars: None,
                }),
                fix: Some(lesson_text(&memory.content, 160)),
                guide: None,
            })
        })
        .collect()
}

pub(crate) fn render(findings: &[&Finding]) -> String {
    let mut out = String::from(
        "saispace: this change breaks rules of the project (.agents/checks and saved lessons). Fix it now, before you go on:\n",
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
