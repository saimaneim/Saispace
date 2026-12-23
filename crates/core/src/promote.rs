//! From a lesson to the guard that holds it. The words of a lesson are never
//! read for it: the agent says what the lesson forbids, and here that becomes a
//! pattern. Without the agent, a pattern comes from what the commands that hit
//! the lesson's error share, tried on the commands that agents already ran.

use crate::models::MemoryKind;
use crate::recall::{Guard, GuardAction, MAX_TRIGGER_CHARS, normalize_text, normalize_trigger};
use crate::secret_scrub::{has_credential_assignment, scrub};
use crate::shell::text_spans;
use crate::shell_history::{Outcome, ShellCall};
use std::collections::{BTreeSet, HashSet};

const PROGRAM_START: &str = r"(^|[\s;&|(])";
const WORD_END: &str = r"([\s;&|)]|$)";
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

/// The guards for what the agent says that a lesson always forbids: shell
/// commands as they are typed, and globs of files not to edit. Which ones is a
/// judgement about the lesson, in any language, so the agent makes it.
///
/// # Errors
///
/// Returns a message for the agent when one of them cannot be a guard.
pub fn guards_for(
    kind: MemoryKind,
    never_run: &[String],
    never_edit: &[String],
) -> Result<Vec<String>, String> {
    // The agent's own conclusion may be wrong, so it only warns.
    let action = if kind == MemoryKind::Bugfix {
        GuardAction::Warn
    } else {
        GuardAction::Stop
    };
    let commands = never_run.iter().map(|command| {
        // "./deploy.sh (with changes)": a condition, which no command holds.
        let regex = command_regex(command)
            .filter(|_| !command.contains(" ("))
            .ok_or_else(|| {
                format!("'{command}' is not a command as typed. Leave it out if it depends")
            })?;
        normalize_trigger(&action.guard(&regex))
    });
    let files = never_edit
        .iter()
        .map(|glob| normalize_trigger(&action.file_guard(glob.trim())));
    commands.chain(files).collect()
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

/// `git push --force` as a guard: that program and its subcommands first, its
/// flags anywhere after them.
fn command_regex(command: &str) -> Option<String> {
    let words: Vec<&str> = command
        .split_whitespace()
        .take_while(|word| !word.contains(['<', '>', '"', '\'', '…', '$', '{', '|', ';', '&']))
        .collect();
    let (program, rest) = words.split_first()?;
    let mut regex = format!("{PROGRAM_START}{}", escape(program));
    let mut end = WORD_END;
    for (i, word) in rest.iter().enumerate() {
        let is_last = i + 1 == rest.len();
        if word.starts_with('-') || is_mode(word) {
            regex.push_str(ANY_ARGUMENTS);
        } else {
            regex.push_str(r"\s+");
        }
        // `--include=*.ts`: how the value starts is the mistake, not its value.
        match word.split_once('=') {
            Some((flag, value)) if is_last && value.starts_with(|c: char| !c.is_alphanumeric()) => {
                regex.push_str(&escape(flag));
                regex.push('=');
                regex.extend(value.chars().next().map(|c| escape(&c.to_string())));
                end = "";
            }
            _ => regex.push_str(&escape(word)),
        }
    }
    Some(regex + end)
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

    fn call(command: &str, outcome: Outcome) -> ShellCall {
        ShellCall {
            command: command.to_string(),
            outcome,
        }
    }

    fn guard_on(command: &str) -> Guard {
        let guards = guards_for(MemoryKind::Preference, &[command.to_string()], &[]);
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
        let stop = guards_for(MemoryKind::Preference, &run, &edit).expect("guards");
        assert!(stop[0].starts_with("cmd:") && stop[1] == "file:migrations/*.sql");
        let warn = guards_for(MemoryKind::Bugfix, &run, &edit).expect("guards");
        assert!(warn[0].starts_with("cmd-warn:") && warn[1] == "file-warn:migrations/*.sql");
        for (run, edit) in [
            ("", "a"),
            ("./deploy.sh (with changes)", "a"),
            ("ls", "/etc/hosts"),
            ("ls", "*"),
        ] {
            let wrong = guards_for(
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
