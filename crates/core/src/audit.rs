//! What the agents of this machine got wrong more than once, from the sessions
//! they already keep. Nothing is stored: it answers "would a memory help me?"
//! before anything is installed.

use crate::memory_render::excerpt;
use crate::secret_scrub::scrub;
use crate::shell_history::ShellHistory;
use crate::solved::{COMPLAINTS, NOT_LESSONS};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const MAX_EXAMPLE_CHARS: usize = 100;
/// The error comes last: what a command printed before it is not one.
const LAST_LINES: usize = 12;
/// `^--- error here` and `name: 'TimeoutError'` say nothing on their own.
const MIN_WORDS: usize = 3;
/// A file that was not there is a guess that failed, not a mistake to avoid.
const MISSING_FILE: &str = "no such file or directory";

/// An error that a later session hit again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepeatedMistake {
    /// The line that identifies it, in lower case.
    pub error: String,
    pub sessions: usize,
    pub times: usize,
    /// One of the commands that hit it, without credentials.
    pub example: String,
}

/// The line that says what went wrong, the same for the same mistake: paths,
/// numbers, options and patterns become `…`.
pub(crate) fn error_kind(output: &str) -> Option<String> {
    let lines: Vec<&str> = output.lines().collect();
    lines[lines.len().saturating_sub(LAST_LINES)..]
        .iter()
        .find_map(|line| kind_of_line(line))
}

fn kind_of_line(line: &str) -> Option<String> {
    let lowered = line.to_lowercase();
    if NOT_LESSONS.iter().any(|mark| line.contains(mark))
        || !COMPLAINTS.iter().any(|word| lowered.contains(word))
        || lowered.contains(MISSING_FILE)
        || lowered.trim_start().starts_with("raise ")
    {
        return None;
    }
    let mut kind: Vec<&str> = Vec::new();
    // `(eval):1:` and `bash: line 3:` only say where.
    for word in lowered
        .split_whitespace()
        .skip_while(|word| word.starts_with("(eval)"))
    {
        let changes = word.contains(['/', '*', '@', '='])
            || word.starts_with('-')
            || word.chars().filter(char::is_ascii_digit).count() >= 3;
        let word = if changes { "…" } else { word };
        if word != "…" || kind.last() != Some(&"…") {
            kind.push(word);
        }
    }
    let words = kind
        .iter()
        .filter(|word| word.chars().filter(|c| c.is_alphabetic()).count() >= 2)
        .count();
    (words >= MIN_WORDS).then(|| excerpt(&scrub(&kind.join(" ")).0, MAX_EXAMPLE_CHARS))
}

/// The errors that came back in another session, those of more sessions first.
#[must_use]
pub fn repeated_mistakes(history: &ShellHistory) -> Vec<RepeatedMistake> {
    let mut hits: BTreeMap<&str, (BTreeSet<usize>, usize, &str)> = BTreeMap::new();
    for call in &history.calls {
        let Some(error) = &call.error else { continue };
        let (sessions, times, example) = hits.entry(error).or_default();
        sessions.insert(call.session);
        *times += 1;
        // The shortest command shows the mistake with the least around it.
        if example.is_empty() || call.command.len() < example.len() {
            *example = &call.command;
        }
    }
    let mut found: Vec<RepeatedMistake> = hits
        .into_iter()
        .filter(|(_, (sessions, ..))| sessions.len() > 1)
        .map(|(error, (sessions, times, example))| RepeatedMistake {
            error: error.to_string(),
            sessions: sessions.len(),
            times,
            example: excerpt(&scrub(example).0, MAX_EXAMPLE_CHARS),
        })
        .collect();
    found.sort_by_key(|m| std::cmp::Reverse((m.sessions, m.times)));
    found
}

#[cfg(test)]
mod tests {
    use super::error_kind;

    #[test]
    fn the_same_mistake_reads_the_same_and_noise_says_nothing() {
        for (output, kind) in [
            (
                "a.txt\n(eval):1: no matches found: --include=*.ts",
                "no matches found: …",
            ),
            (
                "(eval):2: no matches found: src/*.js",
                "no matches found: …",
            ),
            (
                "Traceback (most recent call last):\n  File \"/tmp/x.py\", line 1\nModuleNotFoundError: No module named 'PIL'",
                "modulenotfounderror: no module named 'pil'",
            ),
            (
                "git@github.com: Permission denied (publickey).",
                "… permission denied (publickey).",
            ),
        ] {
            assert_eq!(error_kind(output).as_deref(), Some(kind));
        }
        for noise in [
            "cat: src/a.rs: No such file or directory",
            "name: 'TimeoutError'",
            "    raise ValueError(\"no value here\") from None",
            "test result: FAILED. 5 passed; 1 failed",
            "compiled 3 files",
        ] {
            assert_eq!(error_kind(noise), None, "{noise}");
        }
    }
}
