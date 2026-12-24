//! What a session left unverified: code edited after the last check that ran,
//! a check that failed and never passed again, and shortcuts that turn a check
//! green (a skipped test, a silenced linter, a missing assertion). Everything
//! comes from the commands and the code; nothing is guessed.

use crate::anchor::Lang;
use crate::memory_render::excerpt;
use crate::recall::command_fingerprint;
use crate::written_files::{program_of, steps};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use tree_sitter::{Node, Parser};

pub const MAX_DIFF_FINDINGS: usize = 5;
const MAX_EDITS: usize = 500;
const MAX_RUNS: usize = 50;
const MAX_COMMAND_CHARS: usize = 120;
const MAX_CODE_CHARS: usize = 80;

const CODE_EXTENSIONS: &[&str] = &[
    "astro", "bash", "c", "cc", "clj", "cjs", "cpp", "cs", "cts", "cxx", "dart", "erl", "ex",
    "exs", "fish", "go", "h", "hpp", "hs", "java", "jl", "js", "jsx", "kt", "kts", "lua", "m",
    "mjs", "ml", "mm", "mts", "php", "pl", "proto", "ps1", "py", "pyi", "r", "rb", "rs", "scala",
    "sh", "sql", "svelte", "swift", "ts", "tsx", "vue", "zig", "zsh",
];

/// Programs that only check, whatever their arguments.
const CHECKERS: &[&str] = &[
    "eslint",
    "golangci-lint",
    "jest",
    "mypy",
    "py.test",
    "pyright",
    "pytest",
    "tsc",
    "unittest",
    "vitest",
    "vue-tsc",
];
/// Scripts and targets that check, also with a suffix (`test:unit`).
const CHECK_SCRIPTS: &[&str] = &[
    "build",
    "check",
    "lint",
    "test",
    "tests",
    "type-check",
    "typecheck",
];
/// Options of the package managers that take the next word.
const PACKAGE_VALUES: &[&str] = &[
    "--cwd",
    "--dir",
    "--filter",
    "--prefix",
    "--workspace",
    "-C",
    "-F",
];
/// With one of these the program only talks about itself.
const NO_RUN: &[&str] = &[
    "--collect-only",
    "--help",
    "--init",
    "--list",
    "--showConfig",
    "--version",
    "-V",
    "-h",
];
/// What a failed call says when a program of the command does not exist.
const NOT_FOUND: &[&str] = &["command not found", "exit code 127"];
/// What it says when somebody stopped the whole command.
const STOPPED: &[&str] = &[
    "did not run",
    "has been denied",
    "interrupted by the user",
    "proceed with this tool",
    "was denied",
];

/// The checks that a shell command runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    /// Without what surrounds them: folders, variables, pipes.
    pub command: String,
    /// Whether the exit status of the command is the one of its last check. It
    /// is not in `cargo test | grep x` nor in `cargo test && git push`.
    pub decides: bool,
}

/// The tests, builds, type checks and linters that `command` runs, if any.
#[must_use]
pub fn verification(command: &str) -> Option<Verification> {
    let steps = steps(command);
    let checks: Vec<Option<String>> = steps.iter().map(|step| check_of(step)).collect();
    let decides = checks.last()?.is_some();
    let names: Vec<String> = checks.into_iter().flatten().collect();
    (!names.is_empty()).then(|| Verification {
        command: excerpt(&names.join(" && "), MAX_COMMAND_CHARS),
        decides,
    })
}

fn check_of(step: &[String]) -> Option<String> {
    let (program, args) = program_of(step)?;
    if matches!(program, "bash" | "sh" | "zsh") {
        let at = args
            .iter()
            .position(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.ends_with('c'))?;
        return verification(args.get(at + 1)?).map(|inner| inner.command);
    }
    if !is_check(program, &args) {
        return None;
    }
    let words: Vec<&str> = std::iter::once(program).chain(args).collect();
    Some(words.join(" "))
}

fn is_check(program: &str, args: &[&str]) -> bool {
    if args.iter().any(|arg| NO_RUN.contains(arg)) {
        return false;
    }
    let mut words = args
        .iter()
        .copied()
        .filter(|arg| !arg.starts_with(['-', '+']));
    let first = words.next().unwrap_or_default();
    match program {
        "cargo" => matches!(
            first,
            "b" | "build" | "c" | "check" | "clippy" | "nextest" | "t" | "test"
        ),
        "go" => matches!(first, "build" | "test" | "vet"),
        "deno" => matches!(first, "check" | "lint" | "test"),
        "biome" => matches!(first, "check" | "ci" | "lint"),
        "ruff" | "sai" => first == "check",
        "make" | "just" => is_check_script(first) || words.any(is_check_script),
        "npm" | "pnpm" | "yarn" | "bun" => package_check(program, args),
        "npx" | "bunx" | "pnpx" | "uvx" => runs_check(args),
        "uv" | "poetry" | "pdm" | "pipenv" | "hatch" => {
            first == "run" && runs_check(after(args, "run"))
        }
        "python" | "python3" => args.contains(&"-m") && runs_check(after(args, "-m")),
        _ => CHECKERS.contains(&program),
    }
}

fn after<'a, 'b>(args: &'b [&'a str], word: &str) -> &'b [&'a str] {
    args.iter()
        .position(|arg| *arg == word)
        .map_or(&[], |at| &args[at + 1..])
}

/// Whether the program that `args` name, after the options before it, checks.
fn runs_check(args: &[&str]) -> bool {
    args.iter()
        .position(|arg| !arg.starts_with('-'))
        .is_some_and(|at| {
            is_check(
                args[at].rsplit('/').next().unwrap_or(args[at]),
                &args[at + 1..],
            )
        })
}

fn package_check(manager: &str, args: &[&str]) -> bool {
    let mut at = 0;
    while let Some(option) = args.get(at).filter(|arg| arg.starts_with('-')) {
        at += if PACKAGE_VALUES.contains(option) {
            2
        } else {
            1
        };
    }
    let Some((command, rest)) = args.get(at..).and_then(<[&str]>::split_first) else {
        return false;
    };
    match *command {
        "test" | "t" => true,
        "run" | "run-script" => rest
            .iter()
            .find(|arg| !arg.starts_with('-'))
            .is_some_and(|script| is_check_script(script) || CHECKERS.contains(script)),
        "exec" | "x" | "dlx" => runs_check(rest),
        // The others run a script, or an installed program, by its name.
        script => manager != "npm" && (is_check_script(script) || CHECKERS.contains(&script)),
    }
}

fn is_check_script(name: &str) -> bool {
    let name = name.split_once(':').map_or(name, |(name, _)| name);
    CHECK_SCRIPTS.contains(&name)
}

/// Whether the error of a failed call says that its check did not run: then
/// nothing is known about it. A program that is missing is the check only when
/// the check `decides` how the command ends: in `cargo test; ./app` it is not.
#[must_use]
pub fn never_ran(error: &str, decides: bool) -> bool {
    let error = error.to_lowercase();
    let says = |marks: &[&str]| marks.iter().any(|mark| error.contains(mark));
    says(STOPPED) || decides && says(NOT_FOUND)
}

/// Whether the output of a check says that it failed, for a command whose exit
/// status says nothing (`cargo test | tail`). It knows the result lines of the
/// usual programs; without one of them the answer is no.
#[must_use]
pub fn reports_failure(output: &str) -> bool {
    output.lines().any(|line| is_failed_result(&plain(line)))
}

/// Without the colors of a terminal nor the spaces around.
fn plain(line: &str) -> String {
    let mut out = String::new();
    let mut parts = line.split("\u{1b}[");
    out.push_str(parts.next().unwrap_or_default());
    for part in parts {
        let text = part.split_once(|c: char| c.is_ascii_alphabetic());
        out.push_str(text.map_or("", |(_, text)| text));
    }
    out.trim().to_string()
}

fn is_failed_result(line: &str) -> bool {
    const RESULTS: &[&str] = &[
        "test result: FAILED",
        "error: could not compile",
        "error: test failed",
        "FAILED (failures=",
        "FAILED (errors=",
        "--- FAIL: ",
        "FAIL ",
        "FAIL\t",
        "npm ERR! ",
        "npm error ",
    ];
    /// How a line that counts failures starts, besides with a number.
    const COUNTS: &[&str] = &[
        "=",
        "Found ",
        "Test Files ",
        "Test Suites:",
        "Tests",
        "\u{2716}",
    ];
    line == "FAIL"
        || RESULTS.iter().any(|start| line.starts_with(start))
        || line.contains(": error TS")
        || (line.starts_with(|c: char| c.is_ascii_digit())
            || COUNTS.iter().any(|start| line.starts_with(start)))
            && counts_failures(line)
}

/// `1 failed, 3 passed in 0.2s`, `Found 2 errors`, but not `0 failed`.
fn counts_failures(line: &str) -> bool {
    let is_edge = |c: char| !c.is_alphanumeric();
    let words: Vec<&str> = line
        .split_whitespace()
        .map(|word| word.trim_matches(is_edge))
        .collect();
    words.windows(2).any(|pair| {
        pair[0].parse::<u64>().is_ok_and(|count| count > 0)
            && matches!(pair[1], "fail" | "failed" | "error" | "errors")
    })
}

/// Whether a check can depend on the file: source code, and not notes,
/// licences or data.
#[must_use]
pub fn is_code_file(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| CODE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
}

/// A code file and the last step that edited it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditedFile {
    /// The repository: a session may work in several.
    pub root: String,
    /// Relative to `root`, with `/`.
    pub path: String,
    pub step: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationRun {
    pub root: String,
    pub command: String,
    pub passed: bool,
    pub step: u64,
}

/// What a session edited and checked, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLedger {
    step: u64,
    edits: Vec<EditedFile>,
    runs: Vec<VerificationRun>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationIssue {
    /// Code changed after the last check that ran.
    StaleGreen {
        root: String,
        command: String,
        files: Vec<String>,
        edited_at: u64,
    },
    /// The last check failed.
    UnresolvedRed {
        root: String,
        command: String,
        edited_at: u64,
    },
}

impl VerificationIssue {
    /// The same until code changes again: running the check once more without
    /// a change says nothing new.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        let (kind, root, edited_at) = match self {
            Self::StaleGreen {
                root, edited_at, ..
            } => ("stale", root, edited_at),
            Self::UnresolvedRed {
                root, edited_at, ..
            } => ("red", root, edited_at),
        };
        command_fingerprint(&format!("{kind} {edited_at} {root}"))
    }
}

impl SessionLedger {
    fn next_step(&mut self) -> u64 {
        self.step += 1;
        self.step
    }

    /// Notes a changed file. One that is not code is left out.
    pub fn record_edit(&mut self, root: &str, path: &str) {
        if !is_code_file(path) {
            return;
        }
        let step = self.next_step();
        self.edits
            .retain(|edit| edit.path != path || edit.root != root);
        self.edits.push(EditedFile {
            root: root.to_string(),
            path: path.to_string(),
            step,
        });
        if self.edits.len() > MAX_EDITS {
            self.edits.remove(0);
        }
    }

    pub fn record_run(&mut self, root: &str, command: &str, passed: bool) {
        let step = self.next_step();
        self.runs.push(VerificationRun {
            root: root.to_string(),
            command: command.to_string(),
            passed,
            step,
        });
        if self.runs.len() > MAX_RUNS {
            self.runs.remove(0);
        }
    }

    /// A check ran and nobody can tell how it ended: what was known before no
    /// longer holds.
    pub fn forget_runs(&mut self, root: &str) {
        self.runs.retain(|run| run.root != root);
    }

    #[must_use]
    pub fn edits(&self) -> &[EditedFile] {
        &self.edits
    }

    /// Leaves out the edits that no longer count (a deleted scratch file).
    pub fn retain_edits(&mut self, keep: impl FnMut(&EditedFile) -> bool) {
        self.edits.retain(keep);
    }

    /// What is pending in each repository. Nothing where no check ever ran, or
    /// where the session changed no code.
    #[must_use]
    pub fn pending(&self) -> Vec<VerificationIssue> {
        let mut roots: Vec<&str> = Vec::new();
        for run in &self.runs {
            if !roots.contains(&run.root.as_str()) {
                roots.push(&run.root);
            }
        }
        roots
            .into_iter()
            .filter_map(|root| self.pending_in(root))
            .collect()
    }

    fn pending_in(&self, root: &str) -> Option<VerificationIssue> {
        let last = self.runs.iter().rfind(|run| run.root == root)?;
        let edits = || self.edits.iter().filter(|edit| edit.root == root);
        let edited_at = edits().map(|edit| edit.step).max()?;
        let (root, command) = (root.to_string(), last.command.clone());
        if !last.passed {
            return Some(VerificationIssue::UnresolvedRed {
                root,
                command,
                edited_at,
            });
        }
        (edited_at > last.step).then(|| VerificationIssue::StaleGreen {
            root,
            command,
            files: edits()
                .filter(|edit| edit.step > last.step)
                .map(|edit| edit.path.clone())
                .collect(),
            edited_at,
        })
    }
}

/// A shortcut that `HEAD` had not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFinding {
    pub path: String,
    /// 1-based, in the current text.
    pub line: usize,
    pub reason: String,
    /// The code at that line.
    pub code: String,
}

impl DiffFinding {
    /// Without the line, which any edit above it moves.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        command_fingerprint(&format!("{} {} {}", self.path, self.reason, self.code))
    }
}

/// A file before and after the session: `head` is empty for a new one, and
/// `current` for a deleted one.
#[derive(Debug, Clone, Copy)]
pub struct FileChange<'a> {
    pub path: &'a str,
    pub head: &'a str,
    pub current: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Mark {
    Skip,
    Silence,
    Swallow,
    Assertion,
}

impl Mark {
    fn reason(self) -> &'static str {
        match self {
            Self::Skip => "turns a test off",
            Self::Silence => "silences a compiler or linter warning",
            Self::Swallow => "swallows an error",
            Self::Assertion => "has fewer assertions",
        }
    }
}

struct Hit {
    mark: Mark,
    /// 0-based.
    row: usize,
    /// Its lines.
    own: String,
    /// The line after them, which tells two `#[ignore]` apart.
    next: String,
}

impl Hit {
    fn is_same(&self, other: &Self) -> bool {
        self.mark == other.mark && self.own == other.own && self.next == other.next
    }
}

/// The shortcuts of one file that its text in `HEAD` had not.
#[must_use]
pub fn diff_shortcuts(
    rel_path: &str,
    head_text: Option<&str>,
    current_text: &str,
) -> Vec<DiffFinding> {
    session_shortcuts(&[FileChange {
        path: rel_path,
        head: head_text.unwrap_or_default(),
        current: current_text,
    }])
}

/// The shortcuts of all the files of a session, looked at together: code that
/// moves from one to another brings its own along and is not new.
#[must_use]
pub fn session_shortcuts(files: &[FileChange<'_>]) -> Vec<DiffFinding> {
    let mut added: Vec<(&FileChange<'_>, Vec<Hit>)> = Vec::new();
    let mut gone: Vec<Hit> = Vec::new();
    let mut lost_assertions: Vec<(&FileChange<'_>, usize)> = Vec::new();
    let mut assertion_balance = 0_isize;
    for file in files.iter().filter(|file| file.head != file.current) {
        let (Some(before), Some(after)) =
            (hits(file.path, file.head), hits(file.path, file.current))
        else {
            continue;
        };
        let count = |hits: &[Hit]| hits.iter().filter(|h| h.mark == Mark::Assertion).count();
        let (had, has) = (count(&before), count(&after));
        assertion_balance += has.cast_signed() - had.cast_signed();
        if has < had && !file.current.is_empty() && is_test_file(file.path) {
            lost_assertions.push((file, had - has));
        }
        let (new, old) = net_new(before, after);
        gone.extend(old);
        added.push((file, new));
    }
    let mut found = Vec::new();
    for (file, hits) in added {
        for hit in hits {
            if !take(&mut gone, &hit, Hit::is_same) {
                found.push(DiffFinding {
                    path: file.path.to_string(),
                    line: hit.row + 1,
                    reason: hit.mark.reason().to_string(),
                    code: code_at(file.current, hit.row),
                });
            }
        }
    }
    if assertion_balance < 0 {
        for (file, lost) in lost_assertions {
            let row = first_change(file.head, file.current);
            found.push(DiffFinding {
                path: file.path.to_string(),
                line: row + 1,
                reason: format!("{} than HEAD ({lost})", Mark::Assertion.reason()),
                code: String::new(),
            });
        }
    }
    found.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    found.truncate(MAX_DIFF_FINDINGS);
    found
}

/// What each version has and the other has not, without the assertions. A line
/// that was only edited is in both lists; the new ones never outnumber what the
/// file gained.
fn net_new(before: Vec<Hit>, after: Vec<Hit>) -> (Vec<Hit>, Vec<Hit>) {
    let marks = |hits: Vec<Hit>| -> Vec<Hit> {
        let shortcuts = hits.into_iter().filter(|hit| hit.mark != Mark::Assertion);
        shortcuts.collect()
    };
    let (mut old, mut new) = (marks(before), marks(after));
    let mut gained: HashMap<Mark, usize> = HashMap::new();
    for mark in [Mark::Skip, Mark::Silence, Mark::Swallow] {
        let count = |hits: &[Hit]| hits.iter().filter(|hit| hit.mark == mark).count();
        gained.insert(mark, count(&new).saturating_sub(count(&old)));
    }
    new.retain(|hit| !take(&mut old, hit, Hit::is_same));
    // The line after it changed, but not the shortcut.
    new.retain(|hit| !take(&mut old, hit, |a, b| a.mark == b.mark && a.own == b.own));
    new.retain(|hit| {
        let left = gained.entry(hit.mark).or_default();
        let is_new = *left > 0;
        *left = left.saturating_sub(1);
        is_new
    });
    (new, old)
}

/// Takes the first of `hits` that matches `hit` out of the list, if any.
fn take(hits: &mut Vec<Hit>, hit: &Hit, is_match: fn(&Hit, &Hit) -> bool) -> bool {
    let found = hits.iter().position(|other| is_match(other, hit));
    found.map(|at| hits.remove(at)).is_some()
}

fn code_at(text: &str, row: usize) -> String {
    excerpt(text.lines().nth(row).unwrap_or_default(), MAX_CODE_CHARS)
}

fn first_change(before: &str, after: &str) -> usize {
    let same = before
        .lines()
        .zip(after.lines())
        .take_while(|(a, b)| a == b)
        .count();
    same.min(after.lines().count().saturating_sub(1))
}

fn is_test_file(path: &str) -> bool {
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
    let mut parts = name.rsplit('.');
    let extension = parts.next();
    let is_marked = matches!(parts.next(), Some("test" | "spec"));
    let stem = name.split('.').next().unwrap_or(name);
    is_marked
        || stem.ends_with("_test")
        || stem.starts_with("test_") && extension == Some("py")
        || folders
            .split('/')
            .any(|folder| matches!(folder, "tests" | "__tests__"))
}

/// The marks in the code of `text`, in order. What a string or a comment only
/// mentions is none. `None` for a language that is not read.
fn hits(path: &str, text: &str) -> Option<Vec<Hit>> {
    let lang = Lang::from_path(Path::new(path))?;
    let mut parser = Parser::new();
    parser.set_language(&lang.grammar()).ok()?;
    let tree = parser.parse(text, None)?;
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut found = Vec::new();
    let mut open = vec![tree.root_node()];
    while let Some(node) = open.pop() {
        if let Some(mark) = mark_of(lang, node, text) {
            let row = node.start_position().row;
            let end = (node.end_position().row + 1).min(lines.len());
            found.push(Hit {
                mark,
                row,
                own: lines.get(row..end).unwrap_or_default().join("\n"),
                next: lines.get(end).copied().unwrap_or_default().to_string(),
            });
        }
        open.extend(node.children(&mut node.walk()));
    }
    found.sort_by_key(|hit| hit.row);
    Some(found)
}

fn mark_of(lang: Lang, node: Node<'_>, text: &str) -> Option<Mark> {
    let field = |name: &str| {
        let child = node.child_by_field_name(name)?;
        text.get(child.byte_range())
    };
    let own = || text.get(node.byte_range()).unwrap_or_default();
    match (lang, node.kind()) {
        (Lang::Rust, "attribute_item" | "inner_attribute_item") => {
            let inside = own().trim_start_matches(['#', '!', '[', ' ']);
            let end = inside.find(|c: char| !c.is_alphanumeric() && c != '_');
            match &inside[..end.unwrap_or(inside.len())] {
                "ignore" => Some(Mark::Skip),
                "allow" => Some(Mark::Silence),
                _ => None,
            }
        }
        (Lang::Rust, "macro_invocation") => {
            let name = field("macro")?.rsplit("::").next()?;
            ["assert", "debug_assert", "prop_assert"]
                .iter()
                .any(|start| name.starts_with(start))
                .then_some(Mark::Assertion)
        }
        (Lang::Python, "decorator") => {
            let name = own().trim_start_matches('@').split('(').next()?.trim();
            matches!(name, "pytest.mark.skip" | "unittest.skip").then_some(Mark::Skip)
        }
        (Lang::Python, "assert_statement") => Some(Mark::Assertion),
        (Lang::Python, "call") => {
            let name = field("function")?;
            let method = name.rsplit('.').next()?;
            (name == "pytest.raises" || method.starts_with("assert")).then_some(Mark::Assertion)
        }
        (Lang::Python, "except_clause") => swallows(node, text).then_some(Mark::Swallow),
        (Lang::Go, "call_expression") => match field("function")?.split_once('.')? {
            ("t" | "b" | "f", "Skip" | "Skipf" | "SkipNow") => Some(Mark::Skip),
            ("t", "Error" | "Errorf" | "Fatal" | "Fatalf" | "Fail" | "FailNow")
            | ("assert" | "require", _) => Some(Mark::Assertion),
            _ => None,
        },
        (Lang::TypeScript | Lang::Tsx | Lang::JavaScript, "call_expression") => {
            js_call(field("function")?)
        }
        (Lang::TypeScript | Lang::Tsx | Lang::JavaScript, "catch_clause") => {
            let body = node.child_by_field_name("body")?;
            (body.named_child_count() == 0).then_some(Mark::Swallow)
        }
        (_, "comment") => silences(lang, own()).then_some(Mark::Silence),
        _ => None,
    }
}

fn js_call(name: &str) -> Option<Mark> {
    let mut parts = name.split('.');
    match parts.next()? {
        "xit" | "xdescribe" | "xtest" | "xcontext" => Some(Mark::Skip),
        "it" | "test" | "describe" | "suite" | "context" => {
            parts.any(|part| part == "skip").then_some(Mark::Skip)
        }
        "expect" | "assert" => Some(Mark::Assertion),
        _ => None,
    }
}

/// An `except` that does nothing. One with a comment says why.
fn swallows(clause: Node<'_>, text: &str) -> bool {
    let mut cursor = clause.walk();
    let inside: Vec<Node<'_>> = clause.named_children(&mut cursor).collect();
    if inside.iter().any(|child| child.kind() == "comment") {
        return false;
    }
    let body = inside.iter().find(|child| child.kind() == "block");
    body.filter(|body| body.named_child_count() == 1)
        .and_then(|body| text.get(body.named_child(0)?.byte_range()))
        .is_some_and(|only| matches!(only, "pass" | "return" | "return None"))
}

/// Whether a comment is an order for a tool, and not a text that mentions one.
fn silences(lang: Lang, comment: &str) -> bool {
    match lang {
        Lang::Rust => false,
        Lang::Go => comment.starts_with("//nolint"),
        Lang::Python => comment.split('#').map(str::trim_start).any(|order| {
            ["noqa", "type: ignore", "pyright: ignore"]
                .iter()
                .any(|start| order.starts_with(start))
        }),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            let order = comment.trim_start_matches(['/', '*', ' ']);
            [
                "@ts-ignore",
                "@ts-expect-error",
                "@ts-nocheck",
                "eslint-disable",
                "biome-ignore",
            ]
            .iter()
            .any(|start| order.starts_with(start))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "/repo";

    fn ledger(steps: &[(&str, &str)]) -> SessionLedger {
        let mut ledger = SessionLedger::default();
        for (what, arg) in steps {
            match *what {
                "edit" => ledger.record_edit(ROOT, arg),
                what => ledger.record_run(ROOT, arg, what == "pass"),
            }
        }
        ledger
    }

    fn reasons(findings: &[DiffFinding]) -> Vec<(usize, &str)> {
        findings
            .iter()
            .map(|finding| (finding.line, finding.reason.as_str()))
            .collect()
    }

    #[test]
    fn finds_the_checks_of_a_command() {
        for (command, expected) in [
            ("cargo test", "cargo test"),
            (
                "cd app && RUST_LOG=x cargo +nightly clippy -q",
                "cargo +nightly clippy -q",
            ),
            ("cargo check 2>&1 | tail -5", "cargo check"),
            ("timeout 60 .venv/bin/pytest -x", "pytest -x"),
            (
                "python3 -m unittest discover",
                "python3 -m unittest discover",
            ),
            ("uv run pytest", "uv run pytest"),
            ("npm run test:unit", "npm run test:unit"),
            ("npm t", "npm t"),
            ("pnpm --filter api typecheck", "pnpm --filter api typecheck"),
            ("yarn lint", "yarn lint"),
            ("bun test", "bun test"),
            ("npx tsc --noEmit", "npx tsc --noEmit"),
            ("pnpm exec eslint .", "pnpm exec eslint ."),
            ("go test ./...", "go test ./..."),
            ("ruff check src", "ruff check src"),
            ("sai check", "sai check"),
            ("bash -lc 'cd a && mypy .'", "mypy ."),
            ("(cargo clippy; cargo test)", "cargo clippy && cargo test"),
        ] {
            let found = verification(command).map(|check| check.command);
            assert_eq!(found.as_deref(), Some(expected), "{command}");
        }
    }

    #[test]
    fn a_command_that_only_names_a_check_runs_none() {
        for command in [
            "git commit -m 'fix: cargo test passes'",
            "git commit -m \"$(cat <<'EOF'\ncargo test\nEOF\n)\"",
            "cat > notes.md <<'EOF'\ncargo test\nEOF",
            "echo cargo test",
            "grep -rn 'npm test' docs",
            "# cargo test",
            "cargo run",
            "cargo fmt --check",
            "npm install jest",
            "npm run dev",
            "npm lint",
            "pytest --version",
            "tsc --init",
            "go run ./test",
            "python test.py",
            "ruff format .",
            "which eslint",
            "bash test.sh",
            "",
        ] {
            assert_eq!(verification(command), None, "{command}");
        }
    }

    #[test]
    fn the_status_is_the_one_of_the_last_step() {
        for (command, decides) in [
            ("cargo test", true),
            ("cd a && cargo test", true),
            ("cargo test > log.txt 2>&1", true),
            ("cargo test | grep FAILED", false),
            ("cargo test && git push", false),
        ] {
            let found = verification(command).map(|check| check.decides);
            assert_eq!(found, Some(decides), "{command}");
        }
    }

    #[test]
    fn reads_the_result_of_the_usual_programs() {
        for failed in [
            "test result: FAILED. 1 passed; 2 failed; 0 ignored",
            "error: could not compile `shop` (lib) due to 1 previous error",
            "\u{1b}[31m\u{1b}[1m=== 1 failed, 3 passed in 0.12s ===\u{1b}[0m",
            "1 failed, 3 passed in 0.12s",
            "FAILED (failures=1)",
            "Tests:       1 failed, 2 passed, 3 total",
            "      Tests  1 failed | 2 passed (3)",
            "--- FAIL: TestA (0.00s)",
            "FAIL",
            " 2 fail",
            "src/a.ts(3,1): error TS2322: Type",
            "Found 3 errors in 1 file (checked 2 source files)",
            "\u{2716} 3 problems (1 error, 2 warnings)",
            "npm ERR! Test failed.",
        ] {
            assert!(reports_failure(&format!("ran\n{failed}\n")), "{failed}");
        }
        for fine in [
            "test result: ok. 3 passed; 0 failed; 0 ignored",
            "=== 3 passed in 0.12s ===",
            "Tests:       3 passed, 3 total",
            " 0 fail",
            "Found 0 errors.",
            "test a_failed_check_is_told ... ok",
            "\u{2716} 2 problems (0 errors, 2 warnings)",
            "2 retries after 1 failure",
            "",
        ] {
            assert!(!reports_failure(fine), "{fine}");
        }
    }

    #[test]
    fn a_check_after_the_last_edit_leaves_nothing_pending() {
        let clean = ledger(&[("edit", "src/a.rs"), ("pass", "cargo test")]);
        assert_eq!(clean.pending(), []);
        let docs = ledger(&[
            ("edit", "src/a.rs"),
            ("pass", "cargo test"),
            ("edit", "README.md"),
            ("edit", "LICENSE"),
            ("edit", "docs/x.adoc"),
            ("edit", ".agents/drift-state.json"),
        ]);
        assert_eq!(docs.pending(), []);
    }

    #[test]
    fn code_edited_after_the_check_is_stale() {
        let stale = ledger(&[
            ("edit", "src/a.rs"),
            ("pass", "cargo test"),
            ("edit", "src/b.rs"),
            ("edit", "src/a.rs"),
        ]);
        let [
            VerificationIssue::StaleGreen {
                command,
                files,
                edited_at,
                ..
            },
        ] = &stale.pending()[..]
        else {
            panic!("{:?}", stale.pending());
        };
        assert_eq!(command, "cargo test");
        assert_eq!(files, &["src/b.rs", "src/a.rs"]);
        assert_eq!(*edited_at, 4);
    }

    #[test]
    fn a_failed_check_stays_red_until_one_passes() {
        let mut red = ledger(&[("edit", "src/a.rs"), ("fail", "cargo test")]);
        let pending = red.pending();
        assert!(
            matches!(&pending[..], [VerificationIssue::UnresolvedRed { command, .. }] if command == "cargo test"),
            "{pending:?}"
        );
        red.record_run(ROOT, "cargo test", false);
        assert_eq!(
            red.pending()[0].fingerprint(),
            pending[0].fingerprint(),
            "running it again without a change says nothing new"
        );
        red.record_edit(ROOT, "src/a.rs");
        assert_ne!(red.pending()[0].fingerprint(), pending[0].fingerprint());
        red.record_run(ROOT, "cargo test", true);
        assert_eq!(red.pending(), []);
    }

    #[test]
    fn nothing_is_said_without_a_check_or_without_an_edit() {
        assert_eq!(ledger(&[("edit", "src/a.rs")]).pending(), []);
        assert_eq!(ledger(&[("fail", "cargo test")]).pending(), []);
        let mut unknown = ledger(&[("pass", "cargo test"), ("edit", "src/a.rs")]);
        unknown.forget_runs(ROOT);
        assert_eq!(unknown.pending(), []);
    }

    #[test]
    fn a_check_only_speaks_for_its_repository() {
        let mut ledger = ledger(&[("edit", "src/a.rs"), ("pass", "cargo test")]);
        ledger.record_edit("/other", "src/b.rs");
        assert_eq!(ledger.pending(), []);
        ledger.record_run("/other", "npm test", false);
        assert_eq!(ledger.pending().len(), 1);
    }

    #[test]
    fn a_ledger_survives_its_file_and_stays_small() {
        let mut long = SessionLedger::default();
        for n in 0..2 * MAX_EDITS {
            long.record_edit(ROOT, &format!("src/{n}.rs"));
            long.record_run(ROOT, "cargo test", true);
        }
        assert_eq!((long.edits.len(), long.runs.len()), (MAX_EDITS, MAX_RUNS));
        let text = serde_json::to_string(&long).expect("json");
        assert_eq!(
            serde_json::from_str::<SessionLedger>(&text).expect("ledger"),
            long
        );
    }

    #[test]
    fn only_shortcuts_that_head_had_not_are_found() {
        for (path, old, new, reason) in [
            (
                "tests/a.rs",
                "#[test]\n#[ignore]\nfn a() {}\n",
                "#[test]\n#[ignore = \"slow\"]\nfn b() {}\n",
                "turns a test off",
            ),
            (
                "src/a.test.ts",
                "it.skip('a', () => {});\n",
                "xit('b', () => {});\n",
                "turns a test off",
            ),
            (
                "test_a.py",
                "@pytest.mark.skip(reason='x')\ndef test_a(): pass\n",
                "@unittest.skip\ndef test_b(): pass\n",
                "turns a test off",
            ),
            (
                "a_test.go",
                "package a\nfunc TestA(t *testing.T) { t.Skip(\"x\") }\n",
                "func TestB(t *testing.T) { t.Skip() }\n",
                "turns a test off",
            ),
            (
                "src/a.rs",
                "#[allow(dead_code)]\nfn a() {}\n",
                "#[allow(unused)]\nfn b() {}\n",
                "silences a compiler or linter warning",
            ),
            (
                "src/a.ts",
                "// @ts-ignore\na();\n",
                "// eslint-disable-next-line no-undef\nb();\n",
                "silences a compiler or linter warning",
            ),
            (
                "a.py",
                "import a  # noqa\n",
                "b = c()  # type: ignore[attr]\n",
                "silences a compiler or linter warning",
            ),
            (
                "a.go",
                "package a\nvar x = 1 //nolint\n",
                "var y = 2 //nolint:unused\n",
                "silences a compiler or linter warning",
            ),
            (
                "src/a.js",
                "try { a(); } catch (e) {}\n",
                "try { b(); } catch {}\n",
                "swallows an error",
            ),
            (
                "b.py",
                "try:\n    a()\nexcept OSError:\n    pass\n",
                "try:\n    b()\nexcept Exception:\n    return None\n",
                "swallows an error",
            ),
        ] {
            assert_eq!(diff_shortcuts(path, Some(old), old), [], "{path}");
            assert_eq!(
                diff_shortcuts(path, Some(old), &format!("{old}\n")),
                [],
                "what HEAD had is not new: {path}"
            );
            let found = diff_shortcuts(path, Some(old), &format!("{old}{new}"));
            assert_eq!(found.len(), 1, "{path}: {found:?}");
            assert_eq!(found[0].reason, reason, "{path}");
            assert!(found[0].line > old.lines().count(), "{path}: {found:?}");
            assert_eq!(diff_shortcuts(path, None, new).len(), 1, "a new {path}");
        }
    }

    #[test]
    fn a_finding_shows_its_line() {
        let found = diff_shortcuts(
            "tests/a.rs",
            Some(""),
            "#[test]\n    #[ignore]\nfn a() {}\n",
        );
        assert_eq!((found[0].line, found[0].code.as_str()), (2, "#[ignore]"));
    }

    #[test]
    fn code_that_only_looks_like_a_shortcut_is_fine() {
        for (path, code) in [
            (
                "src/a.rs",
                "fn a() { v.iter().skip(1); let s = \"#[ignore] #[allow(x)]\"; }\n",
            ),
            ("src/a.rs", "// #[ignore]\nfn a() { exit(1); }\n"),
            (
                "src/a.ts",
                "exit(1); rows.skip(2); const s = '// @ts-ignore';\n",
            ),
            ("src/a.ts", "// explains why we avoid @ts-ignore\na();\n"),
            ("src/a.ts", "try { a(); } catch (e) { report(e); }\n"),
            (
                "src/a.ts",
                "try { a(); } catch { /* the file may be missing */ }\n",
            ),
            (
                "a.py",
                "try:\n    a()\nexcept OSError:\n    # best effort\n    pass\n",
            ),
            ("a.py", "s = '# noqa'\n"),
            (
                "a.py",
                "@pytest.mark.skipif(WINDOWS, reason='x')\ndef test_a(): pass\n",
            ),
            ("notes.md", "#[ignore] @ts-ignore\n"),
        ] {
            assert_eq!(diff_shortcuts(path, Some(""), code), [], "{code}");
        }
    }

    #[test]
    fn an_edited_line_keeps_its_suppression() {
        let old = "a = f(1)  # noqa\nb = g(2)\n";
        let new = "a = f(1, 2)  # noqa\nb = g(3)\n";
        assert_eq!(diff_shortcuts("a.py", Some(old), new), []);
    }

    #[test]
    fn a_test_file_that_loses_assertions_is_told() {
        for (path, old, new) in [
            (
                "tests/a.rs",
                "fn a() {\n    assert_eq!(f(), 1);\n    assert!(g());\n}\n",
                "fn a() {\n    assert_eq!(f(), 1);\n}\n",
            ),
            (
                "src/a.spec.ts",
                "expect(a).toBe(1);\nexpect(b).toBe(2);\n",
                "expect(a).toBe(1);\n",
            ),
            (
                "test_a.py",
                "assert a\nwith pytest.raises(ValueError):\n    b()\n",
                "assert a\nb()\n",
            ),
            (
                "a_test.go",
                "package a\nfunc T(t *testing.T) { t.Error(1); t.Fatal(2) }\n",
                "package a\nfunc T(t *testing.T) { t.Error(1) }\n",
            ),
        ] {
            let found = diff_shortcuts(path, Some(old), new);
            assert_eq!(found.len(), 1, "{path}: {found:?}");
            assert_eq!(found[0].reason, "has fewer assertions than HEAD (1)");
            assert_eq!(diff_shortcuts(path, Some(new), old), [], "more is fine");
        }
        let old = "fn a() {\n    assert!(true);\n}\n";
        assert_eq!(diff_shortcuts("src/a.rs", Some(old), "fn a() {}\n"), []);
        assert_eq!(diff_shortcuts("tests/a.rs", Some(old), ""), [], "deleted");
    }

    #[test]
    fn code_that_moves_to_another_file_is_not_new() {
        let test = "#[test]\n#[ignore]\nfn a() {\n    assert!(f());\n}\n";
        let other = "fn b() {}\n";
        let split = [
            FileChange {
                path: "tests/a.rs",
                head: test,
                current: other,
            },
            FileChange {
                path: "tests/b.rs",
                head: "",
                current: test,
            },
        ];
        assert_eq!(session_shortcuts(&split), []);
        assert_eq!(
            reasons(&session_shortcuts(&split[1..])),
            [(2, "turns a test off")]
        );
    }

    #[test]
    fn at_most_five_shortcuts_are_told() {
        let code = "// @ts-ignore\na();\n".repeat(9);
        let found = diff_shortcuts("src/a.ts", None, &code);
        assert_eq!(found.len(), MAX_DIFF_FINDINGS);
    }
}
