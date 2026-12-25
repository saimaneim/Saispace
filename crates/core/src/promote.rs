//! From a lesson to the guard that holds it. The words of a lesson never make
//! one: the agent says what the lesson forbids, and here that becomes a
//! pattern. Only the commands that the lesson quotes are read, to ask the agent
//! when a guard would stop one of them. Without the agent, a pattern comes from what the commands that hit
//! the lesson's error share, tried on the commands that agents already ran.

use crate::git_history::local_branch;
use crate::models::MemoryKind;
use crate::recall::{
    Guard, GuardAction, MAX_TRIGGER_CHARS, file_guard, normalize_text, normalize_trigger,
};
use crate::secret_scrub::{has_credential_assignment, scrub};
use crate::shell::text_spans;
use crate::shell_history::{Outcome, ShellCall};
use std::collections::{BTreeSet, HashSet};
use std::path::Path;

/// A quote opens a command for another shell: `bash -c "npm install"`.
const PROGRAM_START: &str = r#"(^|[\s;&|("'`])"#;
const WORD_END: &str = r#"([\s;&|)"'`]|$)"#;
/// Nothing follows but another step or a redirection: `./fetch.sh 2>&1 | tail`.
const NO_ARGUMENTS: &str = r#"\s*([;&|)"'`<>\n]|\d>|$)"#;
/// How a banned command says that it is fine with arguments.
const ALONE: &str = " with no arguments";
/// Between a program and its subcommand: `git -C app push`.
const OPTIONS: &str = r"(\s+(-[Cc]\s+\S+|-\S+))*";
/// Between a program and one of its flags.
const ANY_ARGUMENTS: &str = r"\s([^;&|\n]*\s)?";
const MAX_WORD_CHARS: usize = 40;
/// A guard that is wrong more often than this is noise, even if it only warns.
const MIN_PRECISION: f64 = 0.8;
/// A pattern found in the failed commands has to explain at least this share
/// of them: a file name two of them have in common does not hold the lesson.
const MIN_COVERAGE: f64 = 0.5;

/// `777` in "never chmod 777": as telling as a flag.
fn is_mode(word: &str) -> bool {
    word.len() >= 3 && word.chars().all(|c| c.is_digit(8))
}

/// How a guard would have treated the commands already run. The lists hold the
/// line of each command that the guard matches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Replay {
    /// Commands that hit the lesson's error.
    pub caught: Vec<String>,
    /// Commands that hit the lesson's error and the guard misses.
    pub missed: usize,
    /// Commands that worked.
    pub worked: Vec<String>,
    /// Commands that failed for another reason.
    pub failed_otherwise: usize,
}

impl Replay {
    fn distinct_caught(&self) -> usize {
        self.caught.iter().collect::<HashSet<_>>().len()
    }

    #[allow(clippy::cast_precision_loss)]
    fn precision(&self) -> f64 {
        self.caught.len() as f64 / (self.caught.len() + self.worked.len()).max(1) as f64
    }

    #[allow(clippy::cast_precision_loss)]
    fn coverage(&self) -> f64 {
        self.caught.len() as f64 / (self.caught.len() + self.missed).max(1) as f64
    }

    /// F0.5: stopping a good command costs more than missing a bad one.
    fn score(&self) -> f64 {
        let (precision, coverage) = (self.precision(), self.coverage());
        1.25 * precision * coverage / 0.25f64.mul_add(precision, coverage).max(f64::EPSILON)
    }
}

#[must_use]
pub fn replay(regex: &str, calls: &[ShellCall]) -> Replay {
    let mut replay = Replay::default();
    let Some(guard) = Guard::parse(&format!("cmd:{regex}")) else {
        return replay;
    };
    for call in calls {
        let line = guard.matched_line(&call.command).map(str::to_string);
        match (call.outcome, line) {
            (Outcome::HitTheError, Some(line)) => replay.caught.push(line),
            (Outcome::HitTheError, None) => replay.missed += 1,
            (Outcome::Worked, Some(line)) => replay.worked.push(line),
            (Outcome::FailedOtherwise, Some(_)) => replay.failed_otherwise += 1,
            (_, None) => {}
        }
    }
    replay
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The commands that hit the lesson's error share it.
    FailedCommands,
    /// Written by whoever promotes the lesson.
    Given,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GuardProposal {
    pub regex: String,
    pub source: Source,
    pub replay: Replay,
}

/// What the agent says that a lesson always forbids. It is a judgement about
/// the lesson, in any language, so the agent makes it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Forbidden<'a> {
    /// The title and the content of the lesson.
    pub lesson: &'a str,
    /// Shell commands as they are typed, `git commit on main` for a branch.
    pub run: &'a [String],
    /// Globs of files not to edit.
    pub edit: &'a [String],
    /// Code not to write: `<glob>: <code>`, with the code as it is typed or as
    /// a `/regex/`.
    pub write: &'a [String],
}

impl Forbidden<'_> {
    /// The kind of a memory saved without one. What is always forbidden is a
    /// rule, and a note would not be shown as such.
    #[must_use]
    pub const fn default_kind(&self) -> MemoryKind {
        if self.run.is_empty() && self.edit.is_empty() && self.write.is_empty() {
            MemoryKind::Note
        } else {
            MemoryKind::Preference
        }
    }

    /// A program banned whole, and a command of the lesson that runs it with
    /// arguments: it may be the right way, and only the agent knows. What
    /// another ban already covers is no doubt.
    fn stops_what_it_quotes(&self) -> Option<(&str, &str)> {
        let matches = |ban: &str, command: &str| {
            command_regex(ban)
                .and_then(|regex| Guard::parse(&GuardAction::Stop.guard(&regex)))
                .is_some_and(|guard| guard.matched_line(command).is_some())
        };
        let quoted = || {
            self.lesson
                .lines()
                .flat_map(|line| line.split('`').skip(1).step_by(2))
        };
        let bans = || self.run.iter().map(|ban| ban.trim());
        bans()
            .filter(|ban| !ban.contains(char::is_whitespace))
            .find_map(|ban| {
                let with_arguments = format!("{ban} ");
                quoted()
                    .map(str::trim)
                    .find(|command| {
                        command.contains(&with_arguments)
                            && matches(ban, command)
                            && !bans().any(|other| other != ban && matches(other, command))
                    })
                    .map(|command| (ban, command))
            })
    }

    /// Code taken as it is typed that looks like a pattern: said, or it would
    /// match nothing in silence.
    #[must_use]
    pub fn literal_note(&self) -> Option<String> {
        let code = self.write.iter().find_map(|item| {
            let (_, code) = item.split_once(':')?;
            let code = code.trim();
            let is_regex = is_regex_syntax(code) || (code.starts_with('/') && code.ends_with('/'));
            let looks_like_regex = [".*", ".+", "|", r"\", "(?", ")+", ")*", "]+", "]*", "]?"]
                .iter()
                .any(|sign| code.contains(sign))
                || code.replace("()?", "").contains(")?")
                || code.starts_with('^')
                || code.ends_with('$');
            (looks_like_regex && !is_regex).then_some(code)
        })?;
        Some(format!(
            "`{code}` is looked for as typed: if it is a pattern, write it as `/{code}/`."
        ))
    }
}

/// The guards for what a lesson forbids in the project at `root`.
///
/// # Errors
///
/// Returns a message for the agent when one of them cannot be a guard.
pub fn guards_for(
    kind: MemoryKind,
    forbidden: Forbidden<'_>,
    root: Option<&Path>,
) -> Result<Vec<String>, String> {
    if let Some((ban, quoted)) = forbidden.stops_what_it_quotes() {
        return Err(format!(
            "'{ban}' would also stop `{quoted}`, which the lesson names. If only the bare command is forbidden, write '{ban}{ALONE}'. If both are, add '{quoted}' to the list"
        ));
    }
    // The agent's own conclusion may be wrong, so it only warns.
    let action = if kind == MemoryKind::Bugfix {
        GuardAction::Warn
    } else {
        GuardAction::Stop
    };
    let commands = forbidden.run.iter().map(|item| {
        let (command, alone) = split_alone(item);
        let (command, branch) = split_on_branch(command, root)?;
        // "./deploy.sh (with changes)": a condition, which no command holds.
        let regex = command_regex(command)
            .filter(|_| !command.contains(" ("))
            .ok_or_else(|| {
                format!("'{command}' is not a command as typed. Leave it out if it depends")
            })?;
        let regex = match regex.strip_suffix(WORD_END) {
            Some(start) if alone => format!("{start}{NO_ARGUMENTS}"),
            _ => regex,
        };
        let regex = branch.map_or_else(|| regex.clone(), |branch| format!("@{branch} {regex}"));
        normalize_trigger(&action.guard(&regex))
    });
    let files = forbidden.edit.iter().map(|glob| {
        let guard = normalize_trigger(&action.file_guard(glob.trim()))?;
        match root.and_then(|root| too_wide(root, &guard)) {
            Some(reason) => Err(format!("'{glob}' {reason}")),
            None => Ok(guard),
        }
    });
    let code = forbidden.write.iter().map(|item| code_guard_of(item));
    commands.chain(files).chain(code).collect()
}

/// Whether the command is only forbidden without arguments.
fn split_alone(item: &str) -> (&str, bool) {
    let item = item.trim();
    item.strip_suffix(ALONE)
        .map_or((item, false), |command| (command, true))
}

/// `git commit on main` as the command and the branch. Without a project no
/// branch can be looked up, so only what git runs may name one.
fn split_on_branch<'a>(
    item: &'a str,
    root: Option<&Path>,
) -> Result<(&'a str, Option<String>), String> {
    let Some((command, branch)) = item.trim().rsplit_once(" on ") else {
        return Ok((item, None));
    };
    let branch = branch.trim();
    let local = match root {
        Some(root) => local_branch(root, branch),
        None => (command.starts_with("git ") && !branch.contains(char::is_whitespace))
            .then(|| branch.to_string()),
    };
    local.map(|local| (command, Some(local))).ok_or_else(|| {
        format!(
            "'{branch}' in '{item}' is not a branch of this project. Leave the command out if it depends"
        )
    })
}

/// Below this many files, a guard on most of them may be right.
const MIN_WIDE_FILES: usize = 10;
/// Enough to tell a glob that is too wide in any project.
const MAX_FILES_LISTED: usize = 20_000;

/// Why a guard would stop most of the work: `src/**` and `migrations/**` look
/// the same, and only the files of the project tell them apart.
fn too_wide(root: &Path, guard: &str) -> Option<String> {
    let files = ignore::WalkBuilder::new(root)
        .build()
        .flatten()
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .take(MAX_FILES_LISTED);
    let (mut covered, mut all) = (0, 0);
    let covers = file_guard(guard)?;
    for file in files {
        let path = file.path().strip_prefix(root).unwrap_or(file.path());
        all += 1;
        covered += usize::from(covers(&path.to_string_lossy().replace('\\', "/")));
    }
    (covered >= MIN_WIDE_FILES && covered * 2 > all).then(|| {
        format!("covers {covered} of the {all} files of the project: name only the ones never to edit, or leave it out if it depends")
    })
}

/// `src/**/*.ts: any` as a guard on code.
fn code_guard_of(item: &str) -> Result<String, String> {
    let wrong = || format!("'{item}' must be '<glob>: <code>', like 'src/**/*.ts: any'");
    let (glob, code) = item.split_once(':').ok_or_else(wrong)?;
    let (glob, code) = (glob.trim(), code.trim());
    let regex = match code.strip_prefix('/').and_then(|c| c.strip_suffix('/')) {
        Some(regex) if !regex.is_empty() => regex.to_string(),
        _ if is_regex_syntax(code) => code.to_string(),
        _ => literal_regex(code),
    };
    if glob.is_empty() || glob.contains(char::is_whitespace) || regex.is_empty() {
        return Err(wrong());
    }
    normalize_trigger(&format!("forbid:{glob}:{regex}"))
}

/// Agents forget the slashes. Taken letter by letter, `#[0-9a-f]{6}` would never
/// be found in the code, and nobody would know. `rows[n-1]` is still code.
fn is_regex_syntax(code: &str) -> bool {
    let has_class = [r"\b", r"\s", r"\w", r"\d"]
        .iter()
        .any(|class| code.contains(class));
    let has_range = code
        .split('[')
        .skip(1)
        .filter_map(|rest| rest.split_once(']'))
        .any(|(set, _)| {
            ["0-9", "a-z", "A-Z", "a-f", "A-F"]
                .iter()
                .any(|range| set.contains(range))
        });
    has_class || has_range
}

/// The code as it is typed. A word stays a word: `any` is not in `many`.
fn literal_regex(code: &str) -> String {
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let edge = |is_word: bool| if is_word { r"\b" } else { "" };
    format!(
        "{}{}{}",
        edge(is_word(code.chars().next())),
        escape(code),
        edge(is_word(code.chars().last()))
    )
}

/// The guard that fits best what the commands that hit the lesson's error
/// share, or why there is none.
///
/// # Errors
///
/// Returns the reason, in words for the user, when no pattern is good enough.
pub fn propose_guard(content: &str, calls: &[ShellCall]) -> Result<GuardProposal, String> {
    let mut reason = "the commands that hit its error share no pattern".to_string();
    let mut best: Option<GuardProposal> = None;
    for regex in shared_patterns(content, calls) {
        if regex.len() > MAX_TRIGGER_CHARS {
            continue;
        }
        let replay = replay(&regex, calls);
        if !replay.worked.is_empty() && replay.precision() < MIN_PRECISION {
            reason = format!(
                "the closest pattern would also match {} commands that worked",
                replay.worked.len()
            );
            continue;
        }
        if replay.coverage() < MIN_COVERAGE {
            continue;
        }
        let better = best.as_ref().is_none_or(|best| {
            (replay.score(), std::cmp::Reverse(regex.len()))
                > (best.replay.score(), std::cmp::Reverse(best.regex.len()))
        });
        if better {
            best = Some(GuardProposal {
                regex,
                source: Source::FailedCommands,
                replay,
            });
        }
    }
    best.ok_or(reason)
}

/// Without the escape of `-`, which only a character class needs.
fn escape(text: &str) -> String {
    regex::escape(text).replace(r"\-", "-")
}

/// A word that stands for another: `<package>`, `{name}`, `…`.
fn is_placeholder(word: &str) -> bool {
    let word = word.trim_matches(['"', '\'']);
    word.contains('…')
        || word == "..."
        || word.starts_with('{')
        || word
            .split_once('<')
            .is_some_and(|(_, name)| name.starts_with(char::is_alphabetic) && name.contains('>'))
}

/// `git push --force` as a guard: that program and its subcommands first, its
/// flags anywhere after them. What follows a placeholder is left out, unless
/// another command does: `curl <url> | sh` is not about every `curl`.
fn command_regex(command: &str) -> Option<String> {
    let is_operator = |word: &str| word.contains(['|', ';', '&']);
    let all: Vec<&str> = command.split_whitespace().collect();
    let known = all.iter().take_while(|word| !is_placeholder(word)).count();
    let (words, left_out) = all.split_at(known);
    if left_out.iter().any(|word| is_operator(word)) {
        return None;
    }
    let (program, rest) = words.split_first()?;
    let mut regex = format!("{PROGRAM_START}{}", escape(program));
    let mut end = WORD_END;
    let mut after_operator = false;
    for (i, word) in rest.iter().enumerate() {
        let is_last = i + 1 == rest.len();
        if after_operator || is_operator(word) {
            regex.push_str(r"\s*");
        } else if word.starts_with('-') || is_mode(word) {
            regex.push_str(ANY_ARGUMENTS);
        } else {
            regex.push_str(if i == 0 { OPTIONS } else { "" });
            regex.push_str(r"\s+");
        }
        after_operator = is_operator(word);
        // The closing quote goes: `'DROP TABLE users;'` is the same command.
        let word = if is_last {
            word.trim_end_matches(['"', '\''])
        } else {
            word
        };
        // `--include=*.ts`: how the value starts is the mistake, not its value.
        match word.split_once('=') {
            Some((flag, value)) if is_last && value.starts_with(|c: char| !c.is_alphanumeric()) => {
                regex.push_str(&typed(flag));
                regex.push('=');
                regex.extend(value.chars().next().map(|c| typed(&c.to_string())));
                end = "";
            }
            _ => regex.push_str(&typed(word)),
        }
    }
    Some(regex + end)
}

/// A word as typed, with either quote.
fn typed(word: &str) -> String {
    escape(word).replace(['"', '\''], "[\"']")
}

/// The program and the words of each step of a command line. Quoted text ends
/// a word: its value changes from one command to the next.
fn steps(command: &str) -> Vec<(String, BTreeSet<String>)> {
    let mut code = String::with_capacity(command.len());
    let mut at = 0;
    for span in text_spans(command) {
        code.push_str(&command[at..span.start.max(at)]);
        code.push('"');
        at = span.end.max(at);
    }
    code.push_str(&command[at..]);
    code.split(['\n', ';', '&', '|', '(', ')'])
        .filter_map(|step| {
            let mut words = step.split_whitespace().skip_while(|word| {
                word.contains('=') || matches!(*word, "sudo" | "env" | "then" | "do" | "time")
            });
            let program = words.next()?;
            let program = program.rsplit('/').next().unwrap_or(program);
            is_program(program).then(|| {
                (
                    program.to_string(),
                    words
                        .map(|word| word.split('"').next().unwrap_or_default())
                        .filter(|word| is_stable_word(word))
                        .map(str::to_string)
                        .collect(),
                )
            })
        })
        .collect()
}

#[must_use]
pub fn is_program(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_lowercase())
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
}

/// Flags and subcommands: paths, numbers and variables change with the task.
fn is_stable_word(word: &str) -> bool {
    (2..=MAX_WORD_CHARS).contains(&word.len())
        && !word.contains(['/', '$', '`', '\\', '<', '>'])
        && word.contains(|c: char| c.is_ascii_alphabetic())
        && !has_credential_assignment(word)
}

/// `--include=*.ts` also as `--include=*`: the value changes, how it starts is
/// often the mistake.
fn word_regexes(word: &str) -> Vec<(String, String)> {
    let mut regexes = vec![(word.to_string(), format!("{}{WORD_END}", escape(word)))];
    if let Some((flag, value)) = word.split_once('=')
        && let Some(first) = value.chars().next().filter(|c| !c.is_alphanumeric())
    {
        let start = format!("{flag}={first}");
        let regex = escape(&start);
        regexes.push((start, regex));
    }
    regexes
}

/// Patterns that at least two different failed commands share, or one whose
/// words the lesson itself mentions: one command alone says nothing about
/// which of its words was the mistake.
fn shared_patterns(content: &str, calls: &[ShellCall]) -> Vec<String> {
    let failed: Vec<&ShellCall> = calls
        .iter()
        .filter(|call| call.outcome == Outcome::HitTheError)
        .collect();
    let text = normalize_text(content);
    let mut patterns: BTreeSet<(String, bool)> = BTreeSet::new();
    for call in &failed {
        // A guard is stored as it is: no credential may end up in one.
        for (program, words) in steps(&scrub(&call.command).0) {
            let start = format!("{PROGRAM_START}{}", escape(&program));
            let names_program = text.contains(&program);
            patterns.insert((format!("{start}{WORD_END}"), false));
            for (word, regex) in words.iter().flat_map(|word| word_regexes(word)) {
                let mentioned = names_program && text.contains(&word.to_lowercase());
                patterns.insert((format!("{start}{ANY_ARGUMENTS}{regex}"), mentioned));
            }
        }
    }
    let only_failed: Vec<ShellCall> = failed.into_iter().cloned().collect();
    patterns
        .into_iter()
        .filter(|(regex, mentioned)| {
            *mentioned || replay(regex, &only_failed).distinct_caught() >= 2
        })
        .map(|(regex, _)| regex)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guards_on(kind: MemoryKind, run: &[String], edit: &[String]) -> Result<Vec<String>, String> {
        let forbidden = Forbidden {
            lesson: "",
            run,
            edit,
            write: &[],
        };
        guards_for(kind, forbidden, None)
    }

    #[test]
    fn code_is_taken_as_it_is_typed_or_as_a_regex() {
        for (item, guard) in [
            ("src/**/*.js: alert(", r"forbid:src/**/*.js:\balert\("),
            ("*.ts: any", r"forbid:*.ts:\bany\b"),
            ("*.css: /#[0-9a-f]{6}/", "forbid:*.css:#[0-9a-f]{6}"),
        ] {
            assert_eq!(code_guard_of(item).as_deref(), Ok(guard));
        }
        for (item, guard) in [
            ("*.css: #[0-9a-fA-F]{3,8}", "forbid:*.css:#[0-9a-fA-F]{3,8}"),
            (r"*.js: \bvar\b", r"forbid:*.js:\bvar\b"),
            (r"*.js: rows[0]", r"forbid:*.js:\brows\[0\]"),
            (r"*.js: rows[n-1]", r"forbid:*.js:\brows\[n-1\]"),
            (r#"*.js: "\n""#, r#"forbid:*.js:"\\n""#),
        ] {
            assert_eq!(code_guard_of(item).as_deref(), Ok(guard), "{item}");
        }
        for item in ["any", ": any", "a b: any", "../x: any", "*: any", "*.ts: "] {
            assert!(code_guard_of(item).is_err(), "{item}");
        }
    }

    fn call(command: &str, outcome: Outcome) -> ShellCall {
        ShellCall {
            command: command.to_string(),
            outcome,
            error: None,
            session: 0,
        }
    }

    fn guard_on(command: &str) -> Guard {
        let guards = guards_on(MemoryKind::Preference, &[command.to_string()], &[]);
        Guard::parse(&guards.expect(command)[0]).expect(command)
    }

    #[test]
    fn a_command_becomes_a_guard_that_leaves_its_neighbours_alone() {
        for (command, stops, lets_run) in [
            (
                "npm install <package>",
                vec![
                    "npm install",
                    "cd app && npm  install zod",
                    "(npm install)",
                    "npm install; ls",
                ],
                vec![
                    "pnpm install",
                    "npm installed",
                    "npm run install",
                    "echo 'npm install'",
                ],
            ),
            (
                "git push --force",
                vec!["git push origin main --force", "git push --force"],
                vec!["git push --force-with-lease", "git push"],
            ),
            ("git add .", vec!["git add ."], vec!["git add .env.example"]),
            ("chmod 777", vec!["chmod -R 777 ."], vec!["chmod 755 a"]),
            (
                "./deploy.sh --all",
                vec!["./deploy.sh --all"],
                vec!["./deploy.sh --one"],
            ),
        ] {
            let guard = guard_on(command);
            for line in stops {
                assert!(guard.matched_line(line).is_some(), "{command}: {line}");
            }
            for line in lets_run {
                assert!(guard.matched_line(line).is_none(), "{command}: {line}");
            }
        }
    }

    #[test]
    fn the_word_of_the_user_stops_and_a_conclusion_of_the_agent_warns() {
        let run = ["git add -A".to_string()];
        let edit = ["migrations/*.sql".to_string()];
        let stop = guards_on(MemoryKind::Preference, &run, &edit).expect("guards");
        assert!(stop[0].starts_with("cmd:") && stop[1] == "file:migrations/*.sql");
        let warn = guards_on(MemoryKind::Bugfix, &run, &edit).expect("guards");
        assert!(warn[0].starts_with("cmd-warn:") && warn[1] == "file-warn:migrations/*.sql");
        for (run, edit) in [
            ("", "a"),
            ("./deploy.sh (with changes)", "a"),
            ("ls", "/etc/hosts"),
            ("ls", "*"),
        ] {
            let wrong = guards_on(
                MemoryKind::Preference,
                &[run.to_string()],
                &[edit.to_string()],
            );
            assert!(wrong.is_err(), "{run} {edit}");
        }
    }

    #[test]
    fn a_pattern_comes_from_what_failed_commands_share() {
        let calls = [
            call("deploy --all --region eu", Outcome::HitTheError),
            call("cd api && deploy --all", Outcome::HitTheError),
            call("deploy --service api", Outcome::Worked),
            call("deploy --service web --region eu", Outcome::Worked),
        ];
        let guard = propose_guard("It fails without a service.", &calls).expect("guard");
        assert_eq!(guard.source, Source::FailedCommands);
        assert_eq!(
            guard.replay.caught,
            ["deploy --all --region eu", "cd api && deploy --all"]
        );
        assert_eq!(guard.replay.worked, Vec::<String>::new());
        let deny = Guard::parse(&format!("cmd:{}", guard.regex)).expect("guard");
        assert!(deny.matched_line("deploy --all --dry-run").is_some());
    }

    #[test]
    fn a_credential_in_the_failed_commands_stays_out_of_the_pattern() {
        let calls = [
            call(
                "deploy --password=hunter2secret --all",
                Outcome::HitTheError,
            ),
            call(
                "deploy --password=hunter2secret --all -v",
                Outcome::HitTheError,
            ),
        ];
        for pattern in shared_patterns("It fails sometimes.", &calls) {
            assert!(!pattern.contains("hunter2"), "{pattern}");
        }
    }

    #[test]
    fn one_failed_command_is_not_a_pattern() {
        let calls = [call("deploy --all", Outcome::HitTheError)];
        assert!(propose_guard("It fails sometimes.", &calls).is_err());
        assert!(propose_guard("deploy fails with --all.", &calls).is_ok());
    }

    #[test]
    fn a_guard_that_stops_good_commands_is_not_proposed() {
        let mut calls = vec![
            call("deploy --all", Outcome::HitTheError),
            call("deploy --all -v", Outcome::HitTheError),
        ];
        calls.extend((0..5).map(|n| call(&format!("deploy --all {n}"), Outcome::Worked)));
        let reason = propose_guard("It fails sometimes.", &calls).expect_err("none");
        assert!(reason.contains("5 commands that worked"), "{reason}");
    }
}
