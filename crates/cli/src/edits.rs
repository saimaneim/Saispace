//! The files a tool call changes, and what the project's checks
//! (`.agents/checks`) say about them right after, while the agent still has
//! the change in mind.

use crate::nudge::{Dialect, HookPayload};
use saispace_core::git_history::REPO_ENV_VARS;
use saispace_core::memory_render::excerpt;
use saispace_core::models::Memory;
use saispace_core::recall::{code_guard, command_fingerprint, lesson_text};
use saispace_core::short_id;
use saispace_core::written_files::{located, on_disk, shell_files};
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
pub(crate) const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_FINDINGS: usize = 5;
/// A command that prints more files is a search, not a file being opened.
const MAX_FILES_READ: usize = 5;
/// Files of one call that are looked at: `rm -r` can take thousands.
const MAX_FILES_CHANGED: usize = 200;

pub(crate) struct ChangedFile {
    /// The folder whose checks look at the file.
    pub(crate) root: PathBuf,
    /// Relative to `root`, with `/`.
    pub(crate) rel: String,
    /// Relative to the project, as lessons and guards name it.
    pub(crate) in_project: String,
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
    let base = base_of(payload);
    let mut files = existing(&base, named(&base, &paths));
    if files.len() > MAX_FILES_READ {
        files.clear();
    }
    files
}

/// The files the call changes that exist now: before the call, a new file is
/// not one of them.
pub(crate) fn changed_files(payload: &HookPayload) -> Vec<ChangedFile> {
    let base = base_of(payload);
    if is_edit(payload) {
        let paths = payload
            .tool_input
            .as_ref()
            .map_or_else(Vec::new, paths_of_edit);
        return existing(&base, named(&base, &paths));
    }
    let Some(command) = payload.shell_command() else {
        return Vec::new();
    };
    let shell = shell_files(command);
    let gone = named(&base, &shell.removed).flat_map(|path| {
        if path.is_dir() {
            tracked_in(&path)
        } else {
            vec![path]
        }
    });
    let written = [shell.written, patched_files(command)].concat();
    existing(&base, gone.chain(named(&base, &written)))
}

/// What a folder takes with it when it goes. A folder that Git ignores is made
/// again by a build, and no lesson is about that.
fn tracked_in(folder: &Path) -> Vec<PathBuf> {
    crate::git::listed(folder, &["ls-files", "-z"])
        .ok()
        .flatten()
        .unwrap_or_default()
        .iter()
        .map(|file| folder.join(file))
        .collect()
}

pub(crate) fn base_of(payload: &HookPayload) -> PathBuf {
    payload
        .project_dir()
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default()
}

fn named<'a>(base: &'a Path, paths: &'a [String]) -> impl Iterator<Item = PathBuf> + 'a {
    paths.iter().flat_map(|path| on_disk(located(base, path)))
}

fn existing(base: &Path, paths: impl Iterator<Item = PathBuf>) -> Vec<ChangedFile> {
    let project = base.canonicalize().ok().and_then(|base| {
        base.ancestors()
            .find(|folder| folder.join(".git").exists())
            .map(Path::to_path_buf)
    });
    paths
        .filter_map(|path| existing_file(&path, project.as_deref()))
        .take(MAX_FILES_CHANGED)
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
    named
        .into_iter()
        .chain(patch.flat_map(patched_files))
        .collect()
}

/// The files that a patch in the format of Codex names.
fn patched_files(text: &str) -> Vec<String> {
    if !text.contains("*** Begin Patch") {
        return Vec::new();
    }
    text.lines()
        .filter_map(|line| PATCH_MARKS.iter().find_map(|mark| line.strip_prefix(mark)))
        .map(|path| path.trim().to_string())
        .collect()
}

fn existing_file(path: &Path, project: Option<&Path>) -> Option<ChangedFile> {
    let path = path.canonicalize().ok().filter(|path| path.is_file())?;
    let root = find_root(path.parent()?);
    let relative = |root: &Path| {
        let rel = path.strip_prefix(root).ok()?;
        Some(rel.to_string_lossy().replace('\\', "/"))
    };
    let rel = relative(&root)?;
    Some(ChangedFile {
        in_project: project.and_then(relative).unwrap_or_else(|| rel.clone()),
        rel,
        root,
    })
}

/// The findings that the working tree has and `HEAD` had not, with a
/// fingerprint of each one, so a session hears about it once. `lessons` go
/// with the rules of the project.
pub(crate) fn new_findings(files: &[ChangedFile], lessons: &[RuleDef]) -> Vec<(String, Finding)> {
    let mut rules_in: HashMap<&Path, Vec<RuleDef>> = HashMap::new();
    let mut found = Vec::new();
    for file in files {
        let rules = rules_in.entry(&file.root).or_insert_with(|| {
            let mut rules = load_rules(&file.root).unwrap_or_default();
            // A rule that only guides has nothing to check.
            rules.retain(|rule| rule.check.is_some());
            rules.extend_from_slice(lessons);
            rules
        });
        found.extend(findings_of(file, rules).unwrap_or_default());
    }
    found
}

fn findings_of(file: &ChangedFile, rules: &[RuleDef]) -> Option<Vec<(String, Finding)>> {
    let path = file.root.join(&file.rel);
    if rules.is_empty() || path.metadata().ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    let engine = Engine::for_file(rules, &file.rel).ok()?;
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

/// What git prints in `folder`, or `None` when it fails.
pub(crate) fn git_output(folder: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    for var in REPO_ENV_VARS {
        command.env_remove(var);
    }
    command
        .args(args)
        .current_dir(folder)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
}

/// The file in the last commit, empty when it was not there. `None` when git
/// cannot say: then nothing tells what is new, and nothing is reported.
pub(crate) fn text_at_head(file: &ChangedFile) -> Option<String> {
    let git = |args: &[&str]| git_output(&file.root, args);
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
