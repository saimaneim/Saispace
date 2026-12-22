//! `sai code`: one call instead of a chain of `grep` and `sed`. A symbol
//! prints with its callers, tests, dependencies and lessons; a file prints as
//! an outline; `--changed` tells what the working tree's edits reach.

use crate::style::{bold, dim, heading, yellow};
use crate::{CliError, CliResult};
use saispace_core::anchor::decode_source;
use saispace_core::code::{Change, ChangeKind, Definition, Lens, UseSite, Workspace, outline};
use saispace_core::db::memory_anchors::repo_root;
use saispace_core::{Db, default_db_path, short_id};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// Definitions printed with their source when a name has several.
const MAX_BODIES: usize = 3;
const MAX_FILES_PER_LIST: usize = 12;
const MAX_CALLERS_PER_FILE: usize = 6;
/// A test's name says little: a few are enough to find the file to run.
const MAX_TEST_FILES: usize = 6;
const MAX_TESTS_PER_FILE: usize = 3;
const MAX_LESSONS: usize = 3;

#[derive(clap::Args)]
pub struct CodeArgs {
    #[arg(
        value_name = "SYMBOL|FILE|FILE:LINE",
        help = "A name (save), Type::name, a file for its outline, or file:line for the symbol there"
    )]
    queries: Vec<String>,
    #[arg(
        long,
        conflicts_with = "queries",
        help = "What the uncommitted edits reach: callers left behind, symbols still used after a removal, and the tests to run"
    )]
    changed: bool,
    #[arg(
        long,
        value_name = "N",
        default_value_t = 150,
        help = "Source lines printed per definition"
    )]
    lines: usize,
    #[arg(long, help = "JSON output")]
    json: bool,
}

enum Target {
    Outline(String),
    Position(String, usize),
    Symbol(String),
}

/// # Errors
///
/// Returns an error if the query names nothing or the files cannot be read.
pub fn run(args: &CodeArgs) -> CliResult<ExitCode> {
    let cwd = std::env::current_dir()?;
    let root = repo_root(&cwd).unwrap_or_else(|| saispace_rules::find_root(&cwd));
    let root = root.canonicalize().unwrap_or(root);
    if args.changed {
        return changed(&root, args.json);
    }
    if args.queries.is_empty() {
        return Err(CliError::Usage(
            "name a symbol, a file or a file:line, or use --changed".to_string(),
        ));
    }
    let targets: Vec<Target> = args
        .queries
        .iter()
        .map(|query| target(&root, &cwd, query))
        .collect();
    let workspace = targets
        .iter()
        .any(|target| !matches!(target, Target::Outline(_)))
        .then(|| Workspace::load(&root));
    let mut missing = false;
    let mut json = Vec::new();
    for (index, target) in targets.iter().enumerate() {
        if index > 0 && !args.json {
            crate::out!("");
        }
        let lens = match (target, &workspace) {
            (Target::Position(path, line), Some(workspace)) => workspace.lens_at(path, *line)?,
            (Target::Symbol(query), Some(workspace)) => workspace.lens(query)?,
            (Target::Outline(path), _) => {
                let source = decode_source(path, &std::fs::read(root.join(path))?)
                    .ok_or_else(|| CliError::Usage(format!("{path}: unknown text encoding")))?;
                let symbols: Vec<Definition> = outline(path, &source)?
                    .into_iter()
                    .filter(|definition| !definition.local)
                    .collect();
                if args.json {
                    json.push(serde_json::json!({ "file": path, "symbols": symbols }));
                } else {
                    print_outline(path, &source, &symbols);
                }
                continue;
            }
            (_, None) => continue,
        };
        missing |= lens.definitions.is_empty();
        let Some(workspace) = &workspace else {
            continue;
        };
        let lessons = lessons(&root, &lens);
        if args.json {
            let mut value = serde_json::to_value(&lens)?;
            if let Some(object) = value.as_object_mut() {
                let bodies: Vec<String> = lens
                    .definitions
                    .iter()
                    .take(MAX_BODIES)
                    .map(|definition| workspace.body(definition))
                    .collect();
                object.insert("bodies".to_string(), serde_json::json!(bodies));
                object.insert("lessons".to_string(), serde_json::json!(lessons));
            }
            json.push(value);
        } else {
            print_lens(workspace, &lens, &lessons, args.lines);
        }
    }
    if args.json {
        crate::out!("{}", serde_json::to_string_pretty(&json)?);
    }
    Ok(if missing {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// A path is taken from the current folder first, then from the root, so a
/// path printed by any tool works from anywhere in the repository.
fn relative_file(root: &Path, cwd: &Path, path: &str) -> Option<String> {
    [cwd, root].into_iter().find_map(|base| {
        let absolute = base.join(path).canonicalize().ok()?;
        if !absolute.is_file() {
            return None;
        }
        let relative = absolute.strip_prefix(root).ok()?.to_str()?;
        Some(relative.replace('\\', "/"))
    })
}

fn target(root: &Path, cwd: &Path, query: &str) -> Target {
    if let Some(path) = relative_file(root, cwd, query) {
        return Target::Outline(path);
    }
    // The first colon that ends a file name: `C:\src\pay.rs:2` has another.
    let position = query.match_indices(':').find_map(|(at, _)| {
        let path = relative_file(root, cwd, &query[..at])?;
        Some((path, &query[at + 1..]))
    });
    if let Some((path, rest)) = position {
        // `file:line:column`, as compilers print it.
        let line = rest.split(':').next().and_then(|line| line.parse().ok());
        return match line {
            Some(line) => Target::Position(path, line),
            None => Target::Symbol(format!("{path}:{rest}")),
        };
    }
    Target::Symbol(query.to_string())
}

fn place(definition: &Definition) -> String {
    format!(
        "{}:{}",
        definition.file,
        lines(definition.start_line, definition.end_line)
    )
}

fn lines(start: usize, end: usize) -> String {
    if start == end {
        start.to_string()
    } else {
        format!("{start}-{end}")
    }
}

fn print_outline(path: &str, source: &str, symbols: &[Definition]) {
    crate::out!(
        "{} {}",
        bold(path),
        dim(format!("({} lines)", source.lines().count()))
    );
    let tests = symbols.iter().filter(|symbol| symbol.test).count();
    let show_tests = tests == symbols.len();
    let mut containers: Vec<usize> = Vec::new();
    for symbol in symbols {
        if symbol.test && !show_tests {
            continue;
        }
        containers.retain(|end| *end >= symbol.end_line);
        crate::out!(
            "{}{} {}",
            "  ".repeat(containers.len()),
            dim(lines(symbol.start_line, symbol.end_line)),
            symbol.signature
        );
        containers.push(symbol.end_line);
    }
    if tests > 0 && !show_tests {
        crate::out!("{}", dim(format!("{tests} test symbols not listed")));
    }
}

fn print_lens(workspace: &Workspace, lens: &Lens, lessons: &[Lesson], max_lines: usize) {
    if lens.definitions.is_empty() {
        crate::out!("No symbol named {}.", bold(&lens.query));
        if !lens.suggestions.is_empty() {
            crate::out!("Close names:");
            for definition in &lens.suggestions {
                crate::out!("  {} {}", place(definition), definition.signature);
            }
        }
        return;
    }
    for definition in lens.definitions.iter().take(MAX_BODIES) {
        crate::out!("{} {}", bold(place(definition)), definition.qualified);
        let body = workspace.body(definition);
        let total = body.lines().count();
        for line in body.lines().take(max_lines) {
            crate::out!("{line}");
        }
        if total > max_lines {
            crate::out!(
                "{}",
                dim(format!(
                    "… {} more lines (--lines {total})",
                    total - max_lines
                ))
            );
        }
        crate::out!("");
    }
    if lens.definitions.len() > MAX_BODIES {
        crate::out!("{}", heading("Also defined in"));
        for definition in &lens.definitions[MAX_BODIES..] {
            crate::out!("  {} {}", place(definition), definition.signature);
        }
    }
    let of = |test: bool| -> Vec<&UseSite> {
        lens.uses
            .iter()
            .filter(|site| !site.import && site.test == test)
            .collect()
    };
    let (used, tests) = (of(false), of(true));
    if used.is_empty() && tests.is_empty() {
        crate::out!("No uses found by name.");
    }
    print_sites("Used by", &used, MAX_FILES_PER_LIST, MAX_CALLERS_PER_FILE);
    print_sites("Tests", &tests, MAX_TEST_FILES, MAX_TESTS_PER_FILE);
    if !lens.depends_on.is_empty() {
        crate::out!("{}", heading("Depends on"));
        for definition in &lens.depends_on {
            crate::out!("  {} {}", place(definition), definition.signature);
        }
    }
    if !lessons.is_empty() {
        crate::out!("{}", heading("Lessons"));
        for lesson in lessons {
            crate::out!("  [{}] {}", lesson.id, lesson.title);
        }
    }
}

/// One line per file: `path  caller:line, line · other:line`.
fn print_sites(title: &str, sites: &[&UseSite], max_files: usize, max_callers: usize) {
    if sites.is_empty() {
        return;
    }
    crate::out!("{}", heading(format!("{title} ({})", sites.len())));
    let mut files: BTreeMap<&str, Vec<(&str, Vec<usize>)>> = BTreeMap::new();
    for site in sites {
        let within = site.within.as_deref().unwrap_or("top level");
        let callers = files.entry(site.file.as_str()).or_default();
        match callers.last_mut().filter(|(name, _)| *name == within) {
            Some((_, lines)) if lines.last() == Some(&site.line) => {}
            Some((_, lines)) => lines.push(site.line),
            None => callers.push((within, vec![site.line])),
        }
    }
    let mut ranked: Vec<_> = files.into_iter().collect();
    ranked.sort_by_key(|(_, callers)| std::cmp::Reverse(callers.len()));
    for (file, callers) in ranked.iter().take(max_files) {
        let mut shown: Vec<String> = callers
            .iter()
            .take(max_callers)
            .map(|(name, lines)| {
                let lines: Vec<String> = lines.iter().map(ToString::to_string).collect();
                format!("{name}:{}", lines.join(","))
            })
            .collect();
        if callers.len() > max_callers {
            shown.push(format!("{} more", callers.len() - max_callers));
        }
        crate::out!("  {file}  {}", shown.join(" · "));
    }
    if ranked.len() > max_files {
        crate::out!(
            "  {}",
            dim(format!("and {} more files", ranked.len() - max_files))
        );
    }
}

#[derive(serde::Serialize)]
struct Lesson {
    id: String,
    title: String,
}

/// Saved memories anchored to the file or that name the symbol. Best effort:
/// without a database the answer is still the code.
fn lessons(root: &Path, lens: &Lens) -> Vec<Lesson> {
    let Some(definition) = lens.definitions.first() else {
        return Vec::new();
    };
    let Ok(path) = default_db_path() else {
        return Vec::new();
    };
    if !path.exists() {
        return Vec::new();
    }
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return Vec::new();
    };
    runtime.block_on(async {
        let Ok(db) = Db::open_read_only(&path).await else {
            return Vec::new();
        };
        db.memories_about_symbol(root, &definition.file, &definition.name)
            .await
            .unwrap_or_default()
            .into_iter()
            .take(MAX_LESSONS)
            .map(|(id, title)| Lesson {
                id: short_id(id),
                title,
            })
            .collect()
    })
}

/// The committed text of a file, `None` when `HEAD` does not have it.
fn committed(root: &Path, path: &str) -> CliResult<Option<String>> {
    let output = Command::new("git")
        .args(["show", &format!("HEAD:./{path}")])
        .current_dir(root)
        .output()?;
    Ok(output
        .status
        .success()
        .then(|| decode_source(path, &output.stdout))
        .flatten())
}

fn changed(root: &Path, json: bool) -> CliResult<ExitCode> {
    let Some(files) = crate::git::changed_files(root)? else {
        return Err(CliError::Usage(
            "--changed needs a Git repository".to_string(),
        ));
    };
    let mut before = BTreeMap::new();
    for file in files {
        if saispace_core::anchor::Lang::from_path(&PathBuf::from(&file)).is_some() {
            let old = committed(root, &file)?;
            before.insert(file, old);
        }
    }
    let changes = if before.is_empty() {
        Vec::new()
    } else {
        Workspace::load(root).impact(&before)?
    };
    if json {
        crate::out!("{}", serde_json::to_string_pretty(&changes)?);
        return Ok(ExitCode::SUCCESS);
    }
    if changes.is_empty() {
        crate::out!("No symbol changed since HEAD.");
        return Ok(ExitCode::SUCCESS);
    }
    print_changes(&changes);
    Ok(ExitCode::SUCCESS)
}

const MAX_CHANGED_USES: usize = 6;

fn print_uses_left(change: &Change) {
    let left: Vec<&UseSite> = change
        .untouched_uses
        .iter()
        .filter(|site| !site.import)
        .collect();
    let note = if change.kind == ChangeKind::Removed {
        "still used"
    } else {
        "not edited"
    };
    for site in left.iter().take(MAX_CHANGED_USES) {
        crate::out!(
            "    {} {}:{} {}",
            yellow(note),
            site.file,
            site.line,
            dim(&site.text)
        );
    }
    if left.len() > MAX_CHANGED_USES {
        let more = left.len() - MAX_CHANGED_USES;
        crate::out!("    {}", dim(format!("and {more} more {note}")));
    }
}

fn print_changes(changes: &[Change]) {
    for (kind, label) in [
        (ChangeKind::Removed, "Removed"),
        (ChangeKind::Signature, "Signature or shape changed"),
        (ChangeKind::Body, "Body changed"),
    ] {
        let mine: Vec<_> = changes
            .iter()
            .filter(|change| change.kind == kind && !change.definition.test)
            .collect();
        if mine.is_empty() {
            continue;
        }
        crate::out!("{}", heading(format!("{label} ({})", mine.len())));
        for change in mine {
            crate::out!(
                "  {}:{} {}",
                change.definition.file,
                change.definition.line,
                change.definition.qualified
            );
            print_uses_left(change);
        }
    }
    print_added(changes);
    print_tests(changes);
}

/// New symbols only matter here when nothing uses them.
fn print_added(changes: &[Change]) {
    let added: Vec<_> = changes
        .iter()
        .filter(|change| change.kind == ChangeKind::Added && !change.definition.test)
        .collect();
    if added.is_empty() {
        return;
    }
    crate::out!("{}", heading(format!("Added ({})", added.len())));
    for change in added
        .iter()
        .filter(|change| change.uses == 0 && change.definition.name != "main")
    {
        crate::out!(
            "  {} {}:{} {}",
            yellow("not used"),
            change.definition.file,
            change.definition.line,
            change.definition.qualified
        );
    }
}

fn print_tests(changes: &[Change]) {
    let mut tests: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    // A type is named by half of the suite, and a new symbol by its own tests.
    let edited = changes
        .iter()
        .filter(|change| change.kind != ChangeKind::Added && change.definition.is_callable());
    for site in edited.flat_map(|change| &change.tests) {
        tests
            .entry(&site.file)
            .or_default()
            .extend(site.within.as_deref());
    }
    if tests.is_empty() {
        return;
    }
    crate::out!("{}", heading("Tests that name them"));
    for (file, names) in tests.iter().take(MAX_FILES_PER_LIST) {
        let mut shown: Vec<String> = names
            .iter()
            .take(MAX_TESTS_PER_FILE)
            .map(ToString::to_string)
            .collect();
        if names.len() > MAX_TESTS_PER_FILE {
            shown.push(format!("{} more", names.len() - MAX_TESTS_PER_FILE));
        }
        crate::out!("  {file}  {}", shown.join(" · "));
    }
    if tests.len() > MAX_FILES_PER_LIST {
        let more = tests.len() - MAX_FILES_PER_LIST;
        crate::out!("  {}", dim(format!("and {more} more files")));
    }
}
