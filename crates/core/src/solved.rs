//! A command failed and, soon after, the same action worked done another way:
//! the agent just found out something worth keeping, before anyone complained.

use crate::recall::error_signature;
use crate::secret_scrub::scrub;
use crate::shell::text_spans;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// How long after a failure another command can still be its solution.
const SOLUTION_WINDOW_SECS: i64 = 10 * 60;
const MAX_OPEN_FAILURES: usize = 5;
/// The agent judges every question: a session with many failures is usually
/// one problem seen from several sides.
const MAX_ASKED: usize = 2;
/// A short output is all message. In a longer one, the message that stopped the
/// command comes last, after what its earlier steps printed.
const SHORT_OUTPUT_LINES: usize = 8;
const LAST_LINES: usize = 3;
const MAX_COMMAND_CHARS: usize = 400;

/// Errors in the code being written, which the next edit fixes, and commands
/// that the user or the agent's host stopped.
pub(crate) const NOT_LESSONS: &[&str] = &[
    "Traceback",
    "error[E",
    "panicked",
    "SyntaxError",
    "TypeError",
    "ReferenceError",
    "NameError",
    "KeyError",
    "AssertionError",
    "No fixes applied",
    "test result",
    "FAIL",
    "Command timed out",
    "tool_use_error",
    "proceed with this tool",
    "hook error",
    "Request interrupted",
    "interrupted by the user",
    "has been denied",
    "was denied by",
    "removal safety",
    "did not run",
];

/// A failed command often prints its normal output first: a line without any of
/// these says nothing about what went wrong.
pub(crate) const COMPLAINTS: &[&str] = &[
    "abort",
    "before",
    "block",
    "can't",
    "cannot",
    "conflict",
    "could not",
    "denied",
    "error",
    "expected",
    "fail",
    "fatal",
    "first",
    "forbidden",
    "invalid",
    "locked",
    "missing",
    "must",
    "need",
    "no ",
    "not ",
    "only",
    "refus",
    "reject",
    "require",
    "unable",
    "unauthorized",
    "unknown",
    "unrecognized",
    "unsupported",
    "usage:",
    "without",
];

/// Programs that read, move files or run a script: the same call with another
/// argument is another action.
const NOT_ACTIONS: &[&str] = &[
    "awk", "bash", "cat", "cd", "chmod", "cp", "curl", "cut", "diff", "echo", "exit", "export",
    "file", "find", "for", "free", "grep", "head", "jq", "kill", "local", "ls", "mkdir", "mv",
    "node", "pgrep", "pkill", "printf", "ps", "pwd", "python", "python3", "read", "return", "rg",
    "rm", "sed", "set", "sh", "sleep", "sort", "source", "stat", "tail", "tee", "test", "touch",
    "tr", "true", "type", "uniq", "unset", "until", "wait", "wc", "which", "while", "xargs", "zsh",
];
const GIT_READS: &[&str] = &["branch", "diff", "log", "show", "status"];
const PREFIXES: &[&str] = &["do", "else", "env", "if", "nohup", "sudo", "then", "time"];

/// Words are kept as hashes: a command can carry a credential, and all that is
/// needed of a word is whether another command has it too.
type Word = String;

#[derive(Debug, Serialize, Deserialize)]
struct Step {
    program: Word,
    words: BTreeSet<Word>,
    /// What the step acts on: its words that are not options.
    subject: BTreeSet<Word>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Failure {
    at: i64,
    signature: String,
    steps: Vec<Step>,
}

/// The failed commands of a session that nothing has solved yet.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct OpenFailures {
    failures: Vec<Failure>,
    asked: Vec<String>,
}

impl OpenFailures {
    /// Notes a failed command; `false` when its error teaches nothing.
    pub fn failed(&mut self, command: &str, error: &str, now: i64) -> bool {
        let Some(signature) = signature_worth_a_lesson(command, error) else {
            return false;
        };
        let steps = steps(command);
        if steps.is_empty() || self.asked.len() >= MAX_ASKED || self.asked.contains(&signature) {
            return false;
        }
        self.failures.retain(|open| open.signature != signature);
        if self.failures.len() == MAX_OPEN_FAILURES {
            self.failures.remove(0);
        }
        self.failures.push(Failure {
            at: now,
            signature,
            steps,
        });
        true
    }

    /// The error that a command that worked just solved, if any.
    pub fn solved_by(&mut self, command: &str, now: i64) -> Option<String> {
        let steps = steps(command);
        let solved = self.failures.iter().rposition(|open| {
            (0..=SOLUTION_WINDOW_SECS).contains(&(now - open.at)) && solves(&steps, &open.steps)
        })?;
        Some(self.failures.remove(solved).signature)
    }

    /// Notes that the agent is asked about an error, which counts for the
    /// limit of the session.
    pub fn ask(&mut self, signature: &str) {
        self.asked.push(signature.to_string());
    }
}

/// Asks the agent, which knows whether the next session could tell.
#[must_use]
pub fn render_solved(signature: &str) -> String {
    format!(
        "saispace: you just got past `{signature}`. Would a new session hit it again, with nothing in the repository to warn it before? Then save a `bugfix` now: what to do as its title, and that error as its trigger. Otherwise ignore this."
    )
}

fn signature_worth_a_lesson(command: &str, error: &str) -> Option<String> {
    if command.chars().count() > MAX_COMMAND_CHARS
        || NOT_LESSONS.iter().any(|mark| error.contains(mark))
    {
        return None;
    }
    let lines: Vec<&str> = error
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with("Exit code "))
        .collect();
    let skipped = if lines.len() > SHORT_OUTPUT_LINES {
        lines.len() - LAST_LINES
    } else {
        0
    };
    lines[skipped..]
        .iter()
        .filter_map(|line| error_signature(line))
        .find(|signature| COMPLAINTS.iter().any(|word| signature.contains(word)))
        .filter(|signature| scrub(signature).1 == 0)
}

/// Whether `later` repeats a step of `failed` on the same subject and brings
/// something the failed command did not have.
fn solves(later: &[Step], failed: &[Step]) -> bool {
    let repeats = failed
        .iter()
        .filter(|step| !step.subject.is_empty())
        .any(|step| {
            later
                .iter()
                .any(|l| l.program == step.program && step.subject.is_subset(&l.words))
        });
    let known = |word| failed.iter().any(|step| step.words.contains(word));
    repeats
        && later
            .iter()
            .any(|step| step.words.iter().any(|word| !known(word)))
}

fn steps(command: &str) -> Vec<Step> {
    without_text(command)
        .replace("2>&1", " ")
        .split(['\n', ';', '&', '|', '(', ')'])
        .filter_map(step)
        .collect()
}

fn step(text: &str) -> Option<Step> {
    let mut words = text
        .split_whitespace()
        .map(|word| word.trim_matches(['"', '\'']))
        .skip_while(|word| PREFIXES.contains(word) || is_assignment(word))
        .peekable();
    if words.next_if_eq(&"timeout").is_some() {
        words.next();
    }
    let program = words.next()?;
    let program = program.rsplit('/').next().unwrap_or(program);
    let reads = program == "git" && words.peek().is_some_and(|sub| GIT_READS.contains(sub));
    if !program.starts_with(|c: char| c.is_ascii_alphanumeric())
        || NOT_ACTIONS.contains(&program)
        || reads
    {
        return None;
    }
    let mut step = Step {
        program: hashed(program),
        words: BTreeSet::new(),
        subject: BTreeSet::new(),
    };
    while let Some(word) = words.next() {
        if word.contains(['<', '>']) {
            if word.ends_with(['<', '>']) {
                words.next();
            }
            continue;
        }
        // A number (a delay, a count, a port) says little about what changed.
        if !word.contains(|c: char| c.is_alphabetic()) {
            continue;
        }
        step.words.insert(hashed(word));
        if !word.starts_with('-') {
            step.subject.insert(hashed(word));
        }
    }
    Some(step)
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn hashed(word: &str) -> Word {
    blake3::hash(word.as_bytes()).to_hex()[..12].to_string()
}

/// The command without comments, heredocs and quoted sentences; a quoted word
/// (`"src/a.js"`) is an argument like any other.
fn without_text(command: &str) -> String {
    let mut code = String::with_capacity(command.len());
    let mut at = 0;
    for span in text_spans(command) {
        let start = span.start.max(at);
        code.push_str(&command[at..start]);
        at = span.end.max(at);
        let text = &command[start..at];
        if !text.starts_with('#') && !text.contains(char::is_whitespace) {
            code.push_str(text);
        }
    }
    code.push_str(&command[at..]);
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solved(failed: &str, error: &str, later: &str) -> Option<String> {
        let mut open = OpenFailures::default();
        open.failed(failed, error, 0);
        open.solved_by(later, 60)
    }

    #[test]
    fn the_same_action_done_another_way_solves_the_error() {
        for (failed, later) in [
            ("shipit deploy api", "shipit deploy api --region eu-2"),
            (
                "git add src/price.js && git commit -m \"fix it\"",
                "echo x >> CHANGES.md; git add CHANGES.md && git commit -m \"fix it\"",
            ),
            ("npm ci", "npm ci --legacy-peer-deps 2>&1 | tail -5"),
            ("git push origin", "git push -u origin main"),
            ("gh pr view 12", "GH_TOKEN=x gh pr view 12 --repo o/r"),
        ] {
            let error = "Exit code 1\nblocked: this needs something else";
            let expected = Some("blocked: this needs something else".to_string());
            assert_eq!(solved(failed, error, later), expected, "{failed} / {later}");
        }
    }

    #[test]
    fn the_message_is_found_after_the_output_of_earlier_steps() {
        let failed = "git diff && git add src/price.js && git commit -m x";
        let later = "git add CHANGES.md && git commit -m x";
        let diff = "-export const vat = 0.21;\n+export const vat = 0.10;\n".repeat(20);
        let error = format!("Exit code 1\n{diff}commit refused: add a line to CHANGES.md\n");
        assert_eq!(
            solved(failed, &error, later).as_deref(),
            Some("commit refused: add a line to changes.md")
        );
        let report = format!("Error: 3 problems\n{}", "src/a.js:1 unused\n".repeat(20));
        assert_eq!(solved(failed, &report, later), None);
    }

    #[test]
    fn another_action_or_the_same_command_solves_nothing() {
        for (failed, later) in [
            ("shipit deploy api", "shipit deploy api"),
            ("shipit deploy api", "shipit deploy web --region eu"),
            ("shipit deploy api", "other deploy api --region eu"),
            ("shipit retry 3", "shipit retry 5"),
            ("git commit -m 'a b'", "git commit -m 'c d'"),
            ("cat notes.md", "cat notes.md other.md"),
            ("curl http://localhost", "curl -v http://localhost"),
            ("git diff main", "git diff main --stat"),
            ("shipit deploy api", "echo shipit deploy api now"),
            ("shipit deploy api", "shipit deploy api > out.txt"),
            ("shipit deploy api", "shipit deploy api # again"),
        ] {
            let error = "Error: this needs something else";
            assert_eq!(solved(failed, error, later), None, "{failed} / {later}");
        }
    }

    #[test]
    fn errors_of_the_code_being_written_teach_nothing() {
        let long = "line of a report\n".repeat(9);
        for error in [
            "Traceback (most recent call last):\nKeyError: 'a'",
            "error[E0308]: mismatched types",
            "FAIL src/a.test.ts",
            "Command timed out after 2m",
            "Permission to use Bash has been denied",
            "Exit code 1",
            "Exit code 144",
            "Exit code 1\n200 text/html; charset=utf-8",
            long.as_str(),
        ] {
            let later = "shipit deploy api --region eu";
            assert_eq!(solved("shipit deploy api", error, later), None, "{error}");
        }
    }

    #[test]
    fn asks_once_per_error_and_twice_per_session_while_it_is_recent() {
        let mut open = OpenFailures::default();
        let fails = |open: &mut OpenFailures, app: &str, at| {
            let error = format!("Error: {app} needs a region");
            open.failed(&format!("shipit deploy {app}"), &error, at)
        };
        let fixed = |app: &str| format!("shipit deploy {app} --region eu");
        assert!(fails(&mut open, "api", 0));
        assert_eq!(
            open.solved_by(&fixed("api"), SOLUTION_WINDOW_SECS + 1),
            None
        );
        assert!(fails(&mut open, "api", 1000));
        let api = open.solved_by(&fixed("api"), 1060).expect("api");
        open.ask(&api);
        assert!(!fails(&mut open, "api", 1100));
        assert!(fails(&mut open, "web", 1100));
        let web = open.solved_by(&fixed("web"), 1160).expect("web");
        open.ask(&web);
        assert!(!fails(&mut open, "jobs", 1200));
    }

    #[test]
    fn keeps_no_word_of_the_command() {
        let mut open = OpenFailures::default();
        open.failed("shipit login hunter2", "Error: pick a region first", 0);
        let stored = serde_json::to_string(&open).expect("json");
        assert!(
            !stored.contains("hunter2") && !stored.contains("shipit"),
            "{stored}"
        );
    }

    #[test]
    fn the_question_fits_its_budget() {
        assert!(render_solved("").chars().count() <= 270);
    }
}
