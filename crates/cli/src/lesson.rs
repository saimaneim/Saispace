//! `sai lesson promote <id>`: from a saved lesson to the measure that holds
//! it. It proposes the strongest one that fits (a command guard, a static
//! check, or leaving it as memory), shows what it would have done to the
//! commands and the code there already are, and writes nothing until it is
//! applied. A promoted lesson starts by warning.

use crate::{CliError, CliResult};
use clap::{Args, Subcommand};
use saispace_core::db::memory_anchors::files_in_text;
use saispace_core::memory_render::excerpt;
use saispace_core::models::Memory;
use saispace_core::promote::{
    GuardProposal, Quotes, Replay, Source, code_regex, is_option, is_program, propose_guard,
    quotes, rejects_the_fix, replay, stops_the_fix,
};
use saispace_core::recall::{is_guard, lesson_text, shared_guard};
use saispace_core::secret_scrub::scrub;
use saispace_core::shell_history::{
    HISTORY_DAYS, HistorySources, Outcome, ShellHistory, shell_history,
};
use saispace_core::{Db, default_db_path, kpi_events_path_for, lesson_records_of, short_id};
use saispace_rules::{
    Check, Engine, Report, RuleDef, Severity, find_root, load_rules, remove_rule, write_rule,
};
use std::collections::BTreeSet;
use std::path::Path;

const EXAMPLES: usize = 3;
const MAX_FILES: usize = 8;

#[derive(Subcommand)]
pub enum LessonCommand {
    #[command(
        about = "Propose the guard or check that would hold a lesson, and what it would have caught; writes nothing without --apply"
    )]
    Promote(PromoteArgs),
}

#[derive(Args)]
#[allow(clippy::struct_excessive_bools)]
pub struct PromoteArgs {
    #[arg(help = "Memory id (full or the last 8 digits)")]
    pub id: String,
    #[arg(
        help = "Guard on shell commands matching this regex, instead of the proposed one",
        long,
        value_name = "REGEX",
        conflicts_with = "forbid"
    )]
    pub guard: Option<String>,
    #[arg(
        help = "Static check that forbids this regex on each line, instead of the proposed one",
        long,
        value_name = "REGEX"
    )]
    pub forbid: Option<String>,
    #[arg(
        help = "File globs the static check applies to (repeatable)",
        long = "files",
        value_name = "GLOB"
    )]
    pub files: Vec<String>,
    #[arg(help = "Write it, as a warning", long, conflicts_with_all = ["enforce", "undo"])]
    pub apply: bool,
    #[arg(
        help = "From warning to stopping: the guard denies the command, the check fails",
        long,
        conflicts_with_all = ["undo", "guard", "forbid", "files"]
    )]
    pub enforce: bool,
    #[arg(help = "Remove the lesson's guards and check", long, conflicts_with_all = ["guard", "forbid", "files"])]
    pub undo: bool,
}

pub fn run(command: &LessonCommand) -> CliResult<()> {
    let LessonCommand::Promote(args) = command;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(promote(args))
}

struct Lesson {
    memory: Memory,
    id: String,
    triggers: Vec<String>,
    /// The project it belongs to, when that is not the one in `root`.
    elsewhere: Option<String>,
}

impl Lesson {
    fn rule_id(&self) -> String {
        format!("lesson-{}", self.id)
    }

    fn guards(&self) -> Vec<&String> {
        self.triggers.iter().filter(|t| is_guard(t)).collect()
    }
}

async fn promote(args: &PromoteArgs) -> CliResult<()> {
    let db_path = default_db_path()?;
    let db = Db::open(&db_path).await?;
    let id = db.resolve_memory_id(&args.id).await?;
    let root = find_root(&std::env::current_dir()?);
    let memory = db.get_memory(id).await?;
    let lesson = Lesson {
        elsewhere: other_project(&db, &memory, &root).await?,
        memory,
        id: short_id(id),
        triggers: db.memory_triggers(id).await?,
    };
    if args.undo {
        return undo(&db, &lesson, &root).await;
    }
    if args.enforce {
        return enforce(&db, &lesson, &root).await;
    }
    if lesson.memory.superseded_by.is_some() {
        return Err(CliError::Usage(format!(
            "[{}] was replaced by a newer memory: promote that one",
            lesson.id
        )));
    }
    if let Some(promoted) = already_promoted(&lesson, &root)? {
        return Err(CliError::Usage(format!(
            "[{0}] is already promoted ({promoted}): `sai lesson promote {0} --enforce` or `--undo`",
            lesson.id
        )));
    }
    print_header(&lesson, &db_path);
    match propose(&db, args, &lesson, &root).await? {
        Measure::Guard(guard, history) => {
            print_guard(&lesson, &guard, &history);
            if !args.apply {
                crate::out!(
                    "\napply  sai lesson promote {} --guard {} --apply",
                    lesson.id,
                    shell_quote(&guard.regex)
                );
                return Ok(());
            }
            let mut triggers = lesson.triggers.clone();
            triggers.push(format!("cmd-warn:{}", guard.regex));
            db.set_memory_triggers(id, &triggers).await?;
            crate::out!("\napplied: the guard warns");
        }
        Measure::Check(rule, report) => {
            print_check(&rule, &report);
            if !args.apply {
                let Some(Check::Forbid { pattern, .. }) = &rule.check else {
                    return Ok(());
                };
                let files: Vec<String> = rule.files.iter().map(|glob| shell_quote(glob)).collect();
                crate::out!(
                    "\napply  sai lesson promote {} --forbid {} --files {} --apply",
                    lesson.id,
                    shell_quote(pattern),
                    files.join(" --files ")
                );
                return Ok(());
            }
            let path = write_rule(&root, &rule, false)?;
            crate::out!(
                "\napplied: {} warns in `sai check`",
                path.strip_prefix(&root).unwrap_or(&path).display()
            );
        }
        Measure::MemoryOnly(reason, failed) => {
            crate::out!("measure  memory only: {reason}");
            if !failed.is_empty() {
                crate::out!("failed   {} commands hit this error", failed.len());
                print_commands(&failed);
            }
            crate::out!(
                "\nIf you know what to stop, pass it: --guard '<regex>' for a shell command, --forbid '<regex>' --files '<glob>' for code."
            );
            return Ok(());
        }
    }
    crate::out!(
        "next   sai lesson promote {0} --enforce to stop it, --undo to remove it",
        lesson.id
    );
    Ok(())
}

async fn other_project(db: &Db, memory: &Memory, root: &Path) -> CliResult<Option<String>> {
    if memory.project_id.is_none() {
        return Ok(None);
    }
    let here = crate::memory::current_project_at(db, false, root.to_path_buf()).await?;
    let is_here = here.is_some_and(|project| Some(project.id) == memory.project_id);
    Ok((!is_here).then(|| memory.project_name.clone().unwrap_or_default()))
}

fn already_promoted(lesson: &Lesson, root: &Path) -> CliResult<Option<String>> {
    if let Some(guard) = lesson.guards().first() {
        return Ok(Some((*guard).clone()));
    }
    let rule_id = lesson.rule_id();
    Ok(load_rules(root)?
        .iter()
        .any(|rule| rule.id == rule_id)
        .then(|| format!("check {rule_id}")))
}

enum Measure {
    Guard(GuardProposal, ShellHistory),
    Check(Box<RuleDef>, Report),
    /// Why nothing stronger fits, and the commands that hit the error.
    MemoryOnly(String, Vec<String>),
}

async fn propose(db: &Db, args: &PromoteArgs, lesson: &Lesson, root: &Path) -> CliResult<Measure> {
    if let Some(pattern) = &args.forbid {
        if args.files.is_empty() {
            return Err(CliError::Usage(
                "--forbid needs the files it applies to: --files 'src/**/*.ts'".to_string(),
            ));
        }
        return check(lesson, root, pattern.clone(), args.files.clone());
    }
    let error_triggers: Vec<String> = lesson
        .triggers
        .iter()
        .filter(|t| !is_guard(t) && !t.starts_with("env:"))
        .cloned()
        .collect();
    let project = lesson.memory.project_name.as_deref().unwrap_or_default();
    let sources = HistorySources::of_user(crate::setup::home_dir().ok().as_deref());
    let history = shell_history(
        &sources,
        (!project.is_empty()).then_some(project),
        &error_triggers,
    )
    .await;
    let programs = history.programs();
    let is_known = |word: &str| programs.contains(word) || is_installed(word);
    let quotes = quotes(&lesson.memory.title, &lesson.memory.content, &is_known);
    if let Some(regex) = &args.guard {
        saispace_core::recall::normalize_trigger(&format!("cmd-warn:{regex}"))
            .map_err(CliError::Usage)?;
        if let Some(fix) = stops_the_fix(regex, &quotes) {
            crate::out!(
                "{}",
                crate::style::yellow(format!(
                    "this pattern also matches what the lesson recommends: {fix}"
                ))
            );
        }
        let guard = GuardProposal {
            replay: replay(regex, &history.calls),
            regex: regex.clone(),
            source: Source::Given,
        };
        return Ok(Measure::Guard(guard, history));
    }
    let globs = if args.files.is_empty() {
        code_globs(db, lesson, root).await?
    } else {
        args.files.clone()
    };
    let is_command = |span: &str| is_command(span, &is_known, !globs.is_empty());
    let code: Vec<String> = quotes
        .rejected
        .iter()
        .filter(|span| !is_command(span))
        .cloned()
        .collect();
    let guard = propose_guard(
        &lesson.memory.content,
        &quotes,
        !error_triggers.is_empty(),
        &is_command,
        &history.calls,
    );
    match guard {
        Ok(guard) => Ok(Measure::Guard(guard, history)),
        Err(reason) => {
            let measure = propose_check(lesson, root, &quotes, &code, globs)?;
            Ok(measure.unwrap_or_else(|| {
                let failed = history.calls.into_iter();
                let failed = failed.filter(|call| call.outcome == Outcome::HitTheError);
                Measure::MemoryOnly(reason, failed.map(|call| call.command).collect())
            }))
        }
    }
}

fn propose_check(
    lesson: &Lesson,
    root: &Path,
    quotes: &Quotes,
    code: &[String],
    globs: Vec<String>,
) -> CliResult<Option<Measure>> {
    let Some(code) = code.first() else {
        return Ok(None);
    };
    let memory_only = |reason| Ok(Some(Measure::MemoryOnly(reason, Vec::new())));
    let pattern = code_regex(code);
    if let Some(fix) = rejects_the_fix(&pattern, quotes) {
        return memory_only(format!(
            "a check on `{code}` would also reject what the lesson recommends: {fix}"
        ));
    }
    if globs.is_empty() {
        return memory_only(format!(
            "it rejects `{code}`, but not in which files. Pass them: --files 'src/**/*.ts'"
        ));
    }
    check(lesson, root, pattern, globs).map(Some)
}

/// A check is a file of the repository, with the lesson's text in it: it never
/// goes into the repository of another project.
fn check(lesson: &Lesson, root: &Path, pattern: String, files: Vec<String>) -> CliResult<Measure> {
    if let Some(project) = &lesson.elsewhere {
        return Err(CliError::Usage(format!(
            "[{}] belongs to {project}, and its check is written in that repository: run this there",
            lesson.id
        )));
    }
    let rule = RuleDef {
        id: lesson.rule_id(),
        description: excerpt(&lesson.memory.title, 120),
        severity: Severity::Warn,
        files,
        exclude: Vec::new(),
        only_if: None,
        unless: None,
        check: Some(Check::Forbid {
            pattern,
            stop_at: None,
            multiline: false,
            unless_line: None,
            except: None,
            within: None,
            unless_span: None,
            unless_before: None,
            before_chars: None,
        }),
        fix: Some(lesson_text(&lesson.memory.content, 300)),
        guide: None,
    };
    rule.validate()?;
    let report = Engine::new(std::slice::from_ref(&rule))?.check_tree(root, &[]);
    Ok(Measure::Check(Box::new(rule), report))
}

/// `**/*.ts` for every kind of file the lesson is anchored to or names.
async fn code_globs(db: &Db, lesson: &Lesson, root: &Path) -> CliResult<Vec<String>> {
    let mut files = files_in_text(root, &lesson.memory.content, MAX_FILES);
    let anchors = db.memory_anchors(lesson.memory.id).await?;
    files.extend(anchors.into_iter().map(|anchor| anchor.file_path));
    let extensions: BTreeSet<&str> = files
        .iter()
        .filter_map(|file| Path::new(file).extension()?.to_str())
        .collect();
    Ok(extensions
        .into_iter()
        .map(|extension| format!("**/*.{extension}"))
        .collect())
}

/// Tells `npm install` from `console.log(`. One word alone is a command only
/// when nothing ties the lesson to code: a program, or an option such as
/// `StrictHostKeyChecking=no`.
fn is_command(span: &str, is_known: &dyn Fn(&str) -> bool, about_code: bool) -> bool {
    if span.contains(['(', '{', ';']) || span.contains("::") || span.contains("=>") {
        return false;
    }
    let mut words = span.split_whitespace();
    let program = words.next().unwrap_or_default();
    let many = words.next().is_some();
    (many || !about_code)
        && ((!many && is_option(program)) || (is_program(program) && is_known(program)))
}

fn is_installed(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            dir.join(program).is_file()
                || dir
                    .join(format!("{program}{}", std::env::consts::EXE_SUFFIX))
                    .is_file()
        })
    })
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn print_header(lesson: &Lesson, db_path: &Path) {
    crate::out!(
        "{}",
        crate::style::heading(format!("[{}] {}", lesson.id, lesson.memory.title))
    );
    let ids = [lesson.id.clone()];
    let records = lesson_records_of(&kpi_events_path_for(db_path), chrono::Utc::now(), &ids);
    let record = records.ok().and_then(|mut found| found.remove(&lesson.id));
    if let Some(record) = record.filter(|record| record.sessions > 0) {
        crate::out!(
            "record   shown in {} sessions, and its error came back in {} of them",
            record.sessions,
            record.came_back
        );
    }
}

fn print_guard(lesson: &Lesson, guard: &GuardProposal, history: &ShellHistory) {
    let Replay {
        caught,
        missed,
        worked,
        failed_otherwise,
    } = &guard.replay;
    crate::out!("measure  command guard, as a warning");
    crate::out!("pattern  {}", guard.regex);
    crate::out!(
        "source   {}",
        match guard.source {
            Source::Lesson => "the command the lesson rejects",
            Source::Named => "the command the lesson says went wrong",
            Source::FailedCommands => "what the commands that hit this error share",
            Source::Given => "given by hand",
        }
    );
    if history.calls.is_empty() {
        crate::out!(
            "tried on nothing: no shell command of this project in the last {HISTORY_DAYS} days of Claude Code, Codex or OpenCode"
        );
        return;
    }
    crate::out!(
        "tried on {} commands of {} sessions ({}), last {HISTORY_DAYS} days",
        history.calls.len(),
        history.sessions,
        history.agents.join(", ")
    );
    let has_error = lesson
        .triggers
        .iter()
        .any(|t| !is_guard(t) && !t.starts_with("env:"));
    if has_error {
        match caught.len() + missed {
            0 => crate::out!("covers   no recent command hit this error"),
            hits => crate::out!(
                "covers   {} of the {hits} commands that hit this error",
                caught.len()
            ),
        }
        print_commands(caught);
        crate::out!(
            "also     {} that worked (possible false positives) and {failed_otherwise} that failed for another reason",
            worked.len()
        );
    } else {
        crate::out!(
            "matches  {} commands that ran, check that the lesson rejects them all",
            worked.len() + failed_otherwise
        );
    }
    print_commands(worked);
}

/// Different commands, one line each, without credentials.
fn print_commands(commands: &[String]) {
    let mut shown = BTreeSet::new();
    for command in commands {
        let line = excerpt(&scrub(command).0, 110);
        if shown.len() < EXAMPLES && shown.insert(line.clone()) {
            crate::out!("           {}", crate::style::dim(line));
        }
    }
}

fn print_check(rule: &RuleDef, report: &Report) {
    let pattern = match &rule.check {
        Some(Check::Forbid { pattern, .. }) => pattern.as_str(),
        _ => "",
    };
    crate::out!("measure  static check, as a warning (`sai check`)");
    crate::out!("pattern  {pattern}");
    crate::out!("files    {}", rule.files.join(", "));
    crate::out!(
        "matches  {} lines in {} files today: what is left to fix, or a pattern that is too broad",
        report.findings.len(),
        report.files_scanned
    );
    for finding in report.findings.iter().take(EXAMPLES) {
        crate::out!(
            "           {}",
            crate::style::dim(format!(
                "{}:{}  {}",
                finding.path,
                finding.line,
                excerpt(&finding.snippet, 90)
            ))
        );
    }
}

async fn enforce(db: &Db, lesson: &Lesson, root: &Path) -> CliResult<()> {
    let mut enforced = Vec::new();
    if !lesson.guards().is_empty() {
        let triggers: Vec<String> = lesson.triggers.iter().map(|t| shared_guard(t)).collect();
        db.set_memory_triggers(lesson.memory.id, &triggers).await?;
        enforced.push("the guard denies the command");
    }
    let rule_id = lesson.rule_id();
    if let Some(mut rule) = load_rules(root)?.into_iter().find(|r| r.id == rule_id) {
        rule.severity = Severity::Error;
        write_rule(root, &rule, true)?;
        enforced.push("the check fails");
    }
    if enforced.is_empty() {
        return Err(CliError::Usage(format!(
            "[{0}] has no guard or check yet: run `sai lesson promote {0}`",
            lesson.id
        )));
    }
    crate::out!("[{}] {}", lesson.id, enforced.join(", "));
    Ok(())
}

async fn undo(db: &Db, lesson: &Lesson, root: &Path) -> CliResult<()> {
    let guards = lesson.guards();
    let rule_id = lesson.rule_id();
    let has_rule = load_rules(root)?.iter().any(|rule| rule.id == rule_id);
    if guards.is_empty() && !has_rule {
        return Err(CliError::Usage(format!(
            "[{}] has no guard or check to remove",
            lesson.id
        )));
    }
    if !guards.is_empty() {
        let kept: Vec<&String> = lesson.triggers.iter().filter(|t| !is_guard(t)).collect();
        db.set_memory_triggers(lesson.memory.id, &kept).await?;
        for guard in guards {
            crate::out!("removed {guard}");
        }
    }
    if has_rule {
        let path = remove_rule(root, &rule_id)?;
        crate::out!("deleted {}", path.display());
    }
    Ok(())
}
