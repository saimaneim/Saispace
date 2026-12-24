//! The `Stop` gate: an agent that ends its turn with code edited after its last
//! check, with a check that failed, or with a shortcut that turns one green is
//! told so, once. The tool hooks write down the edits and the checks; nothing
//! here opens the database.

use crate::edits::{
    ChangedFile, MAX_FILE_BYTES, base_of, changed_files, git_output, is_edit, text_at_head,
};
use crate::nudge::{HookPayload, session_marker_path_in};
use crate::recall::{append_marker_lines, error_text, output_text, prune_old_markers};
use saispace_core::verify::{
    DiffFinding, FileChange, SessionLedger, VerificationIssue, is_code_file, never_ran,
    reports_failure, session_shortcuts, verification,
};
use saispace_core::written_files::{located, shell_files};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

pub(crate) const LEDGER_DIR: &str = "verify-ledger";
pub(crate) const VERIFY_SHOWN_DIR: &str = "verify-shown";

const MAX_MARKER_BYTES: u64 = 512 * 1024;
/// Every file takes a call to git.
const MAX_FILES_COMPARED: usize = 50;
const MAX_DELETED_FILES: usize = 20;
const MAX_FILES_NAMED: usize = 5;

/// Writes down the code that a tool call changed and the checks that it ran.
pub(crate) fn record(payload: &HookPayload) {
    let Some(marker) = payload
        .session()
        .and_then(|session| session_marker_path_in(LEDGER_DIR, session))
    else {
        return;
    };
    let failed = payload.event() == "PostToolUseFailure";
    let edited = if failed && is_edit(payload) {
        Vec::new()
    } else {
        edited_code(payload)
    };
    let run = check_run(payload);
    if edited.is_empty() && run.is_none() {
        return;
    }
    let _ = update(&marker, |ledger| {
        for (root, path) in &edited {
            ledger.record_edit(root, path);
        }
        match run {
            Some((root, _, Outcome::Unknown)) => ledger.forget_runs(&root),
            Some((root, command, outcome)) => {
                ledger.record_run(&root, &command, outcome == Outcome::Passed);
            }
            None => {}
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Passed,
    Failed,
    /// Another step of the command decided how it ended.
    Unknown,
}

/// The code files the call changed, each with its repository. One outside any
/// repository is a scratch file.
fn edited_code(payload: &HookPayload) -> Vec<(String, String)> {
    changed_files(payload)
        .iter()
        .filter(|file| is_code_file(&file.rel))
        .filter_map(|file| {
            let path = file.root.join(&file.rel);
            let root = repository_of(path.parent()?)?;
            let rel = path.strip_prefix(&root).ok()?;
            Some((text_of(&root), text_of(rel).replace('\\', "/")))
        })
        .collect()
}

/// The checks of a shell command, the repository they ran in and how they ended.
fn check_run(payload: &HookPayload) -> Option<(String, String, Outcome)> {
    let command = payload.shell_command().filter(|_| !is_edit(payload))?;
    let check = verification(command)?;
    let folder = located(&base_of(payload), &shell_files(command).folder);
    let root = repository_of(&folder.canonicalize().ok()?)?;
    let outcome = match payload.event() {
        "PostToolUse" if !check.decides && reports_failure(&output_text(payload)) => {
            Outcome::Failed
        }
        "PostToolUse" => Outcome::Passed,
        _ if payload.is_interrupted() || never_ran(&error_text(payload), check.decides) => {
            return None;
        }
        _ if check.decides => Outcome::Failed,
        _ => Outcome::Unknown,
    };
    Some((text_of(&root), check.command, outcome))
}

fn repository_of(folder: &Path) -> Option<PathBuf> {
    folder
        .ancestors()
        .find(|folder| folder.join(".git").exists())
        .map(Path::to_path_buf)
}

fn text_of(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The whole file, or `None` when it is longer than `max`.
fn read_whole(path: &Path, max: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = File::open(path).ok()?;
    file.take(max + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}

fn read_ledger(path: &Path) -> Option<SessionLedger> {
    serde_json::from_slice(&read_whole(path, MAX_MARKER_BYTES)?).ok()
}

/// Tool calls sent together end together: each one waits for its turn, or the
/// last to write would drop what the others saw.
fn update(marker: &Path, change: impl FnOnce(&mut SessionLedger)) -> std::io::Result<()> {
    let dir = marker.parent().ok_or(std::io::ErrorKind::NotFound)?;
    fs::create_dir_all(dir)?;
    prune_old_markers(dir);
    let mut lock = marker.as_os_str().to_owned();
    lock.push(".lock");
    let lock = File::create(lock)?;
    lock.lock()?;
    let mut ledger = read_ledger(marker).unwrap_or_default();
    change(&mut ledger);
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&serde_json::to_vec(&ledger)?)?;
    file.persist(marker)?;
    Ok(())
}

/// What the agent leaves unverified, when it has not been told yet. Each thing
/// is said once: an agent that explains it and stops again goes through.
pub(crate) fn unverified(payload: &HookPayload, session: &str) -> Option<String> {
    if payload.followed_up() {
        return None;
    }
    let mut ledger = read_ledger(&session_marker_path_in(LEDGER_DIR, session)?)?;
    leave_out_scratch(&mut ledger);
    let here = base_of(payload)
        .canonicalize()
        .ok()
        .and_then(|folder| repository_of(&folder))
        .map(|root| text_of(&root));
    let mut pending: Vec<(String, String)> = ledger
        .pending()
        .iter()
        .map(|issue| (issue.fingerprint(), describe(issue, here.as_deref())))
        .collect();
    pending.extend(shortcuts(&ledger).iter().map(|(root, finding)| {
        (
            finding.fingerprint(),
            point_at(finding, root, here.as_deref()),
        )
    }));
    let shown = session_marker_path_in(VERIFY_SHOWN_DIR, session)?;
    let told = read_whole(&shown, MAX_MARKER_BYTES).unwrap_or_default();
    let told = String::from_utf8_lossy(&told);
    pending.retain(|(id, _)| told.lines().all(|line| line != id));
    if pending.is_empty() {
        return None;
    }
    // Not written down, it would come back with every stop.
    append_marker_lines(&shown, pending.iter().map(|(id, _)| id.clone())).ok()?;
    let lines: Vec<String> = pending.into_iter().map(|(_, line)| line).collect();
    Some(format!(
        "saispace: this work is not verified yet.\n{}\nFix it now. If it is intended, or cannot be done here, tell the user why and finish.",
        lines.join("\n")
    ))
}

/// Files that are gone or that git ignores are not part of the work.
fn leave_out_scratch(ledger: &mut SessionLedger) {
    ledger.retain_edits(|edit| Path::new(&edit.root).join(&edit.path).is_file());
    let roots: HashSet<String> = ledger.edits().iter().map(|e| e.root.clone()).collect();
    for root in roots {
        let mut args = vec!["--literal-pathspecs", "ls-files", "-z", "--others"];
        args.extend(["--ignored", "--exclude-standard", "--"]);
        let edits = ledger.edits().iter().filter(|edit| edit.root == root);
        args.extend(edits.map(|edit| edit.path.as_str()));
        let ignored = git_output(Path::new(&root), &args).unwrap_or_default();
        let ignored: HashSet<&str> = ignored.split('\0').collect();
        ledger.retain_edits(|edit| edit.root != root || !ignored.contains(edit.path.as_str()));
    }
}

fn shortcuts(ledger: &SessionLedger) -> Vec<(String, DiffFinding)> {
    let mut roots: Vec<&str> = ledger.edits().iter().map(|e| e.root.as_str()).collect();
    roots.sort_unstable();
    roots.dedup();
    let mut found = Vec::new();
    for root in roots {
        let edits = ledger.edits().iter().rev().filter(|e| e.root == root);
        let mut texts: Vec<_> = edits
            .take(MAX_FILES_COMPARED)
            .filter_map(|edit| versions(root, &edit.path))
            .collect();
        texts.extend(deleted(root));
        let changes: Vec<_> = texts
            .iter()
            .map(|(path, head, current)| FileChange {
                path,
                head,
                current,
            })
            .collect();
        let new = session_shortcuts(&changes);
        found.extend(new.into_iter().map(|finding| (root.to_string(), finding)));
    }
    found.truncate(saispace_core::verify::MAX_DIFF_FINDINGS);
    found
}

/// The path, the text in `HEAD` and the one now. `None` when it cannot be told.
fn versions(root: &str, path: &str) -> Option<(String, String, String)> {
    let bytes = read_whole(&Path::new(root).join(path), MAX_FILE_BYTES)?;
    let current = String::from_utf8(bytes).ok()?;
    let head = text_at_head(&file_in(root, path))?;
    Some((path.to_string(), head, current))
}

/// The code files that `HEAD` has and the folder has not: a renamed file takes
/// its skips and suppressions along.
fn deleted(root: &str) -> Vec<(String, String, String)> {
    let list = [
        "diff",
        "-z",
        "--name-only",
        "--no-renames",
        "--diff-filter=D",
        "HEAD",
    ];
    git_output(Path::new(root), &list)
        .unwrap_or_default()
        .split('\0')
        .filter(|path| is_code_file(path))
        .take(MAX_DELETED_FILES)
        .filter_map(|path| {
            let head = text_at_head(&file_in(root, path))?;
            Some((path.to_string(), head, String::new()))
        })
        .collect()
}

fn file_in(root: &str, path: &str) -> ChangedFile {
    ChangedFile {
        root: PathBuf::from(root),
        rel: path.to_string(),
        in_project: path.to_string(),
    }
}

/// The path as the agent finds it: whole when it is in another repository.
fn shown_path(path: &str, root: &str, here: Option<&str>) -> String {
    if here == Some(root) {
        path.to_string()
    } else {
        text_of(&Path::new(root).join(path))
    }
}

fn describe(issue: &VerificationIssue, here: Option<&str>) -> String {
    match issue {
        VerificationIssue::StaleGreen {
            root,
            command,
            files,
            ..
        } => {
            let mut names: Vec<String> = files
                .iter()
                .take(MAX_FILES_NAMED)
                .map(|path| shown_path(path, root, here))
                .collect();
            if files.len() > MAX_FILES_NAMED {
                names.push(format!("{} more", files.len() - MAX_FILES_NAMED));
            }
            format!(
                "- `{command}` last ran before you changed {}. Run it again.",
                names.join(", ")
            )
        }
        VerificationIssue::UnresolvedRed { command, .. } => {
            format!("- `{command}` failed, and no check has passed since.")
        }
    }
}

fn point_at(finding: &DiffFinding, root: &str, here: Option<&str>) -> String {
    let path = shown_path(&finding.path, root, here);
    let code = if finding.code.is_empty() {
        String::new()
    } else {
        format!(": `{}`", finding.code)
    };
    format!("- {path}:{} {}{code}", finding.line, finding.reason)
}
