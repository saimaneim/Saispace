//! From a lesson to the measure that holds it: which commands or code it
//! rejects, and what a guard on them would have done to the commands an agent
//! already ran. No model involved: a pattern comes from the lesson's own words
//! or from what its failed commands share.

use crate::models::{Memory, MemoryKind};
use crate::recall::{
    Guard, GuardAction, MAX_TRIGGER_CHARS, guard_fires, is_guard, learned_part, normalize_text,
    normalize_trigger,
};
use crate::secret_scrub::{has_credential_assignment, scrub};
use crate::shell::text_spans;
use crate::shell_history::{Outcome, ShellCall};
use std::collections::{BTreeSet, HashSet};

/// Words right before a quoted span that reject it.
const REJECTING: &[&str] = &[
    "instead of",
    "rather than",
    "don't use",
    "do not use",
    "never use",
    "don't run",
    "do not run",
    "never run",
    "never",
    "avoid",
    "not",
    "en vez de",
    "en lugar de",
    "no uses",
    "no usar",
    "no usa",
    "nunca uses",
    "nunca usar",
    "no ejecutes",
    "nunca ejecutes",
    "nunca",
    "evita",
    "evitar",
    "no",
    "nor",
    "ni",
    "not want",
    "don't want",
    "no quiere",
    "forbids",
    "prohíbe",
    "not suggest",
    "never suggest",
    "no se debe usar",
    "no debe usar",
];
/// Words right before a quoted span that tell to use it.
const ORDERING: &[&str] = &[
    "use", "run", "prefer", "usa", "usar", "utiliza", "ejecuta", "prefiere",
];
/// Words right before a quoted span that recommend it, or say how something
/// was done: "do it with", "I made it with".
const WITH: &[&str] = &["with", "con"];
/// Words that open an order not to do something.
const FORBIDDING: &[&str] = &["never", "don't", "do not", "must not", "nunca"];
/// Words that tie that order to the command that does it: "never delete with".
const BY_MEANS_OF: &[&str] = &[
    "with",
    "using",
    "via",
    "by running",
    "con",
    "usando",
    "mediante",
];
/// The end of an order that rules out two things at once: "do not suggest or
/// use". "Do not forget to use" orders the opposite.
const OR_USE: &[&str] = &[
    "or use", "or run", "nor use", "nor run", "ni usar", "ni usa",
];
/// Words that may stand between the two.
const MAX_FORBIDDEN_WORDS: usize = 5;
/// Words that carry a rejection on to the next quoted span.
const JOINING: &[&str] = &[",", "or", "nor", "and", "o", "ni", "y", "/"];

/// Titles of the part of a memory that says what to do, besides `Learned:`.
const FIX_MARKERS: &[&str] = &["Fix:", "Arreglo:", "Solución:", "How:"];
/// Words that never follow a program on its command line, so `ssh with -v` is
/// prose.
const PROSE: &[&str] = &[
    "a", "and", "con", "de", "el", "en", "es", "in", "is", "la", "o", "or", "se", "sin", "the",
    "to", "using", "with", "without", "y",
];
/// Words that end a command written as plain text, "trash instead of rm -rf",
/// and do not start one, even if a program has that name.
const TURNING: &[&str] = &["instead", "rather", "not", "never", "no", "nunca"];
/// `npm audit fix --omit=dev`: this many words may stand before the first flag.
const MAX_SUBCOMMANDS: usize = 3;
/// Guards that a lesson gets from its own words.
const MAX_OWN_GUARDS: usize = 4;
const MAX_MENTION_CHARS: usize = 120;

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

/// What a lesson says about the commands and code it names.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Quotes {
    pub rejected: Vec<String>,
    pub recommended: Vec<String>,
    /// Named while telling what happened, with no word for or against it.
    pub named: Vec<String>,
    /// The recommended ones that come right after an order to use them.
    ordered: Vec<String>,
    /// The part of the lesson that says what to do.
    fix: String,
}

fn ends_with_word(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| {
        text.strip_suffix(word)
            .is_some_and(|rest| !rest.ends_with(|c: char| c.is_alphanumeric() || c == '\''))
    })
}

/// Whether the words before a command tell not to use it. `before` is in
/// lower case.
fn rejects(before: &str) -> bool {
    if ends_with_word(before, REJECTING) {
        return true;
    }
    let clause = before
        .rsplit(['.', ',', ';', ':', '!', '?', '\n', '('])
        .next()
        .unwrap_or_default();
    (ends_with_word(clause, BY_MEANS_OF) || ends_with_word(clause, OR_USE))
        && FORBIDDING.iter().any(|word| {
            clause.match_indices(word).any(|(at, _)| {
                ends_with_word(&clause[..at + word.len()], &[word])
                    && clause[at + word.len()..].starts_with(' ')
                    && clause[at + word.len()..].split_whitespace().count() <= MAX_FORBIDDEN_WORDS
            })
        })
}

/// Reads what a lesson quotes in backticks, and the commands it writes as
/// plain text. `is_known` tells a program from an ordinary word.
#[must_use]
pub fn quotes(title: &str, content: &str, is_known: &dyn Fn(&str) -> bool) -> Quotes {
    let mut quotes = Quotes::default();
    collect_quotes(title, false, is_known, &mut quotes);
    let fix = learned_part(content).or_else(|| {
        FIX_MARKERS
            .iter()
            .find_map(|marker| content.split_once(marker))
            .map(|(_, fix)| fix.to_string())
    });
    let told = ["Learned:", "Learned**:", "Lección:", "How to apply:"]
        .iter()
        .chain(FIX_MARKERS)
        .filter_map(|marker| content.find(marker))
        .min()
        .map_or(content, |at| &content[..at]);
    collect_quotes(told, false, is_known, &mut quotes);
    quotes.fix = fix.unwrap_or_default();
    collect_quotes(&quotes.fix.clone(), true, is_known, &mut quotes);
    let Quotes {
        rejected,
        recommended,
        ordered,
        named,
        ..
    } = &mut quotes;
    // "Never `x`. I made it with `x`": the second one tells what went wrong.
    recommended.retain(|span| !rejected.contains(span) || ordered.contains(span));
    named.retain(|span| !rejected.contains(span) && !recommended.contains(span));
    quotes
}

/// Inside the fix (`all_recommended`) a span is what to do unless the words
/// before it reject it.
fn collect_quotes(
    text: &str,
    all_recommended: bool,
    is_known: &dyn Fn(&str) -> bool,
    quotes: &mut Quotes,
) {
    let mut last_rejected = false;
    for (n, part) in text.split('`').enumerate() {
        if n % 2 == 0 {
            for mention in plain_commands(part, is_known) {
                let before = part[..mention.at].trim_end().to_lowercase();
                if rejects(&before) {
                    push_new(&mut quotes.rejected, mention.command);
                } else if ends_with_word(&before, ORDERING) {
                    push_new(&mut quotes.ordered, mention.line.clone());
                    push_new(&mut quotes.recommended, mention.line);
                } else if all_recommended || ends_with_word(&before, WITH) {
                    push_new(&mut quotes.recommended, mention.line);
                } else {
                    push_new(&mut quotes.named, mention.command);
                }
            }
            last_rejected &= JOINING.contains(&part.trim().to_lowercase().as_str());
            last_rejected |= rejects(&part.trim().to_lowercase());
            continue;
        }
        let before = text.split('`').nth(n - 1).unwrap_or_default();
        let before = before.trim().to_lowercase();
        let span = part.trim();
        if span.is_empty() || span.contains('\n') {
            last_rejected = false;
        } else if last_rejected {
            push_new(&mut quotes.rejected, span.to_string());
        } else if ends_with_word(&before, ORDERING) {
            push_new(&mut quotes.ordered, span.to_string());
            push_new(&mut quotes.recommended, span.to_string());
        } else if all_recommended || ends_with_word(&before, WITH) {
            push_new(&mut quotes.recommended, span.to_string());
        } else {
            push_new(&mut quotes.named, span.to_string());
        }
    }
}

fn push_new(spans: &mut Vec<String>, span: String) {
    if !spans.contains(&span) {
        spans.push(span);
    }
}

/// A command written as plain text.
struct Mention {
    at: usize,
    /// The program, its subcommands and its flags.
    command: String,
    /// The same with what follows, up to where the sentence turns.
    line: String,
}

/// `npm audit fix --omit=dev` in "npm audit fix --omit=dev removes them": a
/// known program with at least one flag, since `make` or `test` alone are also
/// words. After a rejecting word, an option alone counts too
/// (`never StrictHostKeyChecking=no`).
fn plain_commands(text: &str, is_known: &dyn Fn(&str) -> bool) -> Vec<Mention> {
    let words: Vec<(usize, &str)> = text
        .split_whitespace()
        .map(|word| (word.as_ptr() as usize - text.as_ptr() as usize, word))
        .collect();
    let mut found: Vec<Mention> = Vec::new();
    let mut next = 0;
    while next < words.len() {
        let (at, word) = words[next];
        let opened = word.trim_start_matches(['(', '\'', '"', '«', '“']);
        let at = at + word.len() - opened.len();
        let end = command_end(&words, next, opened, is_known);
        if let Some(end) = end {
            let last = words[end].0 + words[end].1.len();
            found.push(Mention {
                at,
                command: trim_punctuation(&text[at..last]).to_string(),
                line: line_from(&text[at..], last - at),
            });
            next = end + 1;
            continue;
        }
        let option = trim_punctuation(opened);
        if is_option(option) && rejects(&text[..at].trim_end().to_lowercase()) {
            found.push(Mention {
                at,
                command: option.to_string(),
                line: option.to_string(),
            });
        }
        next += 1;
    }
    found
}

/// The index of the last flag of the command that starts at `start`.
fn command_end(
    words: &[(usize, &str)],
    start: usize,
    program: &str,
    is_known: &dyn Fn(&str) -> bool,
) -> Option<usize> {
    if !is_program(program)
        || PROSE.contains(&program)
        || TURNING.contains(&program)
        || !is_known(program)
    {
        return None;
    }
    let mut last_flag = None;
    for (i, (_, raw)) in words.iter().enumerate().skip(start + 1) {
        let word = trim_punctuation(raw);
        let is_flag = word.strip_prefix('-').is_some_and(|rest| {
            rest.trim_start_matches('-')
                .starts_with(|c: char| c.is_ascii_alphabetic())
        }) || is_mode(word);
        let is_subcommand = last_flag.is_none()
            && i - start <= MAX_SUBCOMMANDS
            && word.chars().all(|c| c.is_ascii_lowercase() || c == '-')
            && !PROSE.contains(&word)
            && !TURNING.contains(&word);
        if is_flag {
            last_flag = Some(i);
        } else if !is_subcommand {
            break;
        }
        if word.len() < raw.len() {
            break;
        }
    }
    last_flag
}

/// `777` in "never chmod 777": as telling as a flag.
fn is_mode(word: &str) -> bool {
    word.len() >= 3 && word.chars().all(|c| c.is_digit(8))
}

fn trim_punctuation(word: &str) -> &str {
    word.trim_end_matches([',', '.', ';', ':', ')', '\'', '"', '»', '”'])
}

#[must_use]
pub fn is_option(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, value)| {
        name.len() >= 4
            && name.chars().all(|c| c.is_ascii_alphabetic())
            && !value.is_empty()
            && value.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

/// `text` from a command on, cut where a comma, a parenthesis or the end of
/// the sentence shows that its arguments are over.
fn line_from(text: &str, command_len: usize) -> String {
    let rest = &text[command_len..];
    let end = [", ", ". ", "; ", " (", "\n", " y ", " o ", " and ", " or "]
        .iter()
        .filter_map(|stop| rest.find(stop))
        .min()
        .unwrap_or(rest.len());
    let line: String = text[..command_len + end]
        .chars()
        .take(MAX_MENTION_CHARS)
        .collect();
    line.trim_end_matches(['.', ',', ';']).to_string()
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

/// Quoted commands the lesson recommends and the guard would stop.
#[must_use]
pub fn stops_the_fix(regex: &str, quotes: &Quotes) -> Option<String> {
    let pattern = format!("cmd:{regex}");
    quotes
        .recommended
        .iter()
        .find(|command| guard_fires(&pattern, command).is_some())
        .cloned()
}

/// Quoted code the lesson recommends and a check on `pattern` would reject.
#[must_use]
pub fn rejects_the_fix(pattern: &str, quotes: &Quotes) -> Option<String> {
    let forbidden = regex::Regex::new(pattern).ok()?;
    quotes
        .recommended
        .iter()
        .find(|code| forbidden.is_match(code))
        .cloned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The lesson quotes the command it rejects.
    Lesson,
    /// The lesson names the command while telling what went wrong.
    Named,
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

/// Tells `npm install` from `console.log(`. One word alone is a command only
/// when nothing ties the lesson to code: a program, or an option such as
/// `StrictHostKeyChecking=no`.
#[must_use]
pub fn is_command(span: &str, is_known: &dyn Fn(&str) -> bool, about_code: bool) -> bool {
    if span.contains(['(', '{', ';']) || span.contains("::") || span.contains("=>") {
        return false;
    }
    let mut words = span.split_whitespace();
    let program = words.next().unwrap_or_default();
    let many = words.next().is_some();
    (many || !about_code)
        && ((!many && is_option(program)) || (is_program(program) && is_known(program)))
}

/// What a guard does when the lesson itself is all there is to go by.
#[must_use]
pub const fn action_of(kind: MemoryKind) -> Option<GuardAction> {
    match kind {
        // The user's word: the call does not run.
        MemoryKind::Preference => Some(GuardAction::Stop),
        // The agent's conclusion: it may be wrong, so it only warns.
        MemoryKind::Bugfix => Some(GuardAction::Warn),
        _ => None,
    }
}

/// A guard for each command that the lesson itself rules out. It reads only
/// the lesson: its words come from the user or from the agent's own mistake.
#[must_use]
pub fn guards_of(lesson: &Memory, is_known: &dyn Fn(&str) -> bool) -> Vec<String> {
    let Some(action) = action_of(lesson.kind) else {
        return Vec::new();
    };
    let quotes = quotes(&lesson.title, &lesson.content, is_known);
    let mut guards: Vec<String> = quotes
        .rejected
        .iter()
        .filter(|span| is_command(span, is_known, true))
        .filter_map(|span| around_the_fix(&command_regex(span)?, &quotes).ok())
        .filter_map(|regex| normalize_trigger(&action.guard(&regex)).ok())
        .collect();
    guards.dedup();
    guards.truncate(MAX_OWN_GUARDS);
    guards
}

/// The command of the fix that one of `triggers` would stop, if any.
#[must_use]
pub fn stopped_fix(
    lesson: &Memory,
    triggers: &[String],
    is_known: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let guards: Vec<_> = triggers.iter().filter(|t| is_guard(t)).collect();
    quotes(&lesson.title, &lesson.content, is_known)
        .recommended
        .into_iter()
        .find(|fix| guards.iter().any(|guard| guard_fires(guard, fix).is_some()))
}

/// The guard that fits the lesson best, or why there is none. `is_command`
/// tells the commands among the spans the lesson names from its code.
///
/// # Errors
///
/// Returns the reason, in words for the user, when no pattern is good enough.
pub fn propose_guard(
    content: &str,
    quotes: &Quotes,
    has_error: bool,
    is_command: &dyn Fn(&str) -> bool,
    calls: &[ShellCall],
) -> Result<GuardProposal, String> {
    let rejected = quotes
        .rejected
        .iter()
        .filter(|span| is_command(span))
        .filter_map(|span| Some((command_regex(span)?, Source::Lesson, false)));
    let shared = shared_patterns(content, calls)
        .into_iter()
        .map(|regex| (regex, Source::FailedCommands, false));
    // Naming a command is only blame next to the error it caused, and when the
    // fix is another way to run it. Otherwise the past has to show it.
    let named = quotes
        .named
        .iter()
        .filter(|span| has_error && is_command(span))
        .filter_map(|span| {
            let regex = command_regex(&most_specific(span))?;
            Some((regex, Source::Named, !fix_changes(span, &quotes.fix)))
        });
    let mut reason = None;
    let mut best: Option<GuardProposal> = None;
    for (regex, source, needs_proof) in rejected.chain(shared).chain(named) {
        let regex = match around_the_fix(&regex, quotes) {
            Ok(regex) if regex.len() <= MAX_TRIGGER_CHARS => regex,
            Ok(_) => continue,
            Err(fix) => {
                reason.get_or_insert(format!(
                    "a guard on what fails would also stop the fix the lesson gives: {fix}"
                ));
                continue;
            }
        };
        let replay = replay(&regex, calls);
        // Without an error to look for, a command that worked is no sign of a
        // wrong guard: "use pnpm, not npm" is about commands that work.
        if has_error && !replay.worked.is_empty() && replay.precision() < MIN_PRECISION {
            reason.get_or_insert(format!(
                "the closest pattern would also match {} commands that worked",
                replay.worked.len()
            ));
            continue;
        }
        if (source == Source::FailedCommands && replay.coverage() < MIN_COVERAGE)
            || (needs_proof && replay.caught.is_empty())
        {
            continue;
        }
        // The first command a lesson names is the one it is about.
        let better = best.as_ref().is_none_or(|best| {
            source == best.source
                && source != Source::Named
                && (replay.score(), std::cmp::Reverse(regex.len()))
                    > (best.replay.score(), std::cmp::Reverse(best.regex.len()))
        });
        if better {
            best = Some(GuardProposal {
                regex,
                source,
                replay,
            });
        }
    }
    best.ok_or_else(|| {
        reason.unwrap_or_else(|| {
            if calls
                .iter()
                .any(|call| call.outcome == Outcome::HitTheError)
            {
                "it names no command to avoid, and the commands that hit its error share no pattern"
            } else {
                "it names no command to avoid, and no recent command hit its error"
            }
            .to_string()
        })
    })
}

/// The regex itself, or narrowed so it lets the lesson's fix through:
/// `pkill -f "[p]attern"` starts like the mistake, `pkill -f pattern`, and
/// differs in a character that what comes next has to hold.
fn around_the_fix(regex: &str, quotes: &Quotes) -> Result<String, String> {
    let Some(fix) = stops_the_fix(regex, quotes) else {
        return Ok(regex.to_string());
    };
    narrowed(regex, &fix)
        .filter(|regex| stops_the_fix(regex, quotes).is_none())
        .ok_or(fix)
}

fn narrowed(regex: &str, fix: &str) -> Option<String> {
    let start = regex.strip_suffix(WORD_END)?;
    let end = regex::Regex::new(start).ok()?.find(fix)?.end();
    let first = fix[end..]
        .trim_start_matches([' ', '"', '\''])
        .chars()
        .next()
        .filter(|c| !c.is_alphanumeric() && !matches!(c, '-' | '<' | '$'))?;
    let c = regex::escape(&first.to_string());
    Some(format!(
        r#"{start}\s+("[^"{c}]*"|'[^'{c}]*'|[^\s"'{c}]+{WORD_END})"#
    ))
}

/// Without the escape of `-`, which only a character class needs.
fn escape(text: &str) -> String {
    regex::escape(text).replace(r"\-", "-")
}

/// Whether the fix is another way to run `command`: it names its program or one
/// of its long flags. Otherwise the cause may be anywhere else.
fn fix_changes(command: &str, fix: &str) -> bool {
    let mut words = command.split_whitespace();
    let program = words.next().unwrap_or_default();
    let named = |word: &str| {
        fix.split(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.')))
            .any(|found| found == word)
    };
    named(program)
        || words
            .filter(|word| word.starts_with("--"))
            .any(|flag| named(flag.split('=').next().unwrap_or(flag)))
}

/// A command named in passing carries flags that are not the mistake: next to
/// a long flag, the short ones go.
fn most_specific(command: &str) -> String {
    let is_long = |word: &str| word.starts_with("--");
    let has_long = command.split_whitespace().any(is_long);
    command
        .split_whitespace()
        .filter(|word| !has_long || !word.starts_with('-') || is_long(word))
        .collect::<Vec<_>>()
        .join(" ")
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

/// A regex for the code a lesson rejects, whole words only.
#[must_use]
pub fn code_regex(code: &str) -> String {
    let edge = |c: Option<char>| {
        if c.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            r"\b"
        } else {
            ""
        }
    };
    // `unwrap()` and `log(…)` name the function, whatever it is called with.
    let named = ["()", "(…)", "(...)"]
        .iter()
        .find_map(|call| code.strip_suffix(call));
    let code = named.map_or_else(|| code.to_string(), |name| format!("{name}("));
    format!(
        "{}{}{}",
        edge(code.chars().next()),
        escape(&code),
        edge(code.chars().last())
    )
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

    /// Everything the tests name exists.
    fn read(content: &str) -> Quotes {
        quotes("", content, &|word| {
            ["deploy", "git", "grep", "npm", "pkill", "sleep", "ssh"].contains(&word)
        })
    }

    fn lesson(kind: MemoryKind, content: &str) -> Memory {
        let now = chrono::Utc::now();
        Memory {
            id: uuid::Uuid::nil(),
            project_id: None,
            project_name: None,
            kind,
            title: String::new(),
            content: content.to_string(),
            topic_key: None,
            pinned: false,
            created_at: now,
            updated_at: now,
            last_used_at: None,
            use_count: 0,
            superseded_by: None,
            superseded_at: None,
            scope: crate::models::Visibility::default(),
        }
    }

    fn known(word: &str) -> bool {
        ["chmod", "git", "not", "npm", "pkill", "pnpm", "rm", "trash"].contains(&word)
    }

    #[test]
    fn a_lesson_guards_every_command_it_rules_out() {
        for (content, stopped, runs) in [
            (
                "Never run `git add -A` or `git add .`. Use `git add <file>`.",
                &["git add -A", "git add .", "cd a && git add ."][..],
                &["git add src/a.js", "git add ./src/a.js", "git status"][..],
            ),
            (
                "Never delete with `rm -rf` here, use `trash`.",
                &["rm -rf old"],
                &["trash old", "rm a.txt"],
            ),
            (
                "Use `git push --force-with-lease`, never `git push --force`.",
                &["git push --force origin main"],
                &["git push --force-with-lease origin main", "git push"],
            ),
            (
                "Never `git switch -c` or `git checkout -b`: run `tools/branch`. I made one with `git checkout -b`.",
                &["git switch -c a", "git checkout -b a"],
                &["git checkout main", "git switch main"],
            ),
            (
                "The user does not want `git commit --amend` used. Make a new commit.",
                &["git commit --amend --no-edit"],
                &["git commit -m a"],
            ),
            (
                "What: never use `rm -rf` in this project; delete folders with `trash <folder>`.\nWhy: `rm -rf` once wiped a folder nobody could recover.\nLearned: the user's explicit rule for deletions.",
                &["rm -rf old"],
                &["trash old"],
            ),
            (
                "Use trash instead of rm -rf in this project. Never use `rm -rf`.",
                &["rm -rf old"],
                &["trash old"],
            ),
            (
                "The user forbids `git reset --hard` in this repository. Put changes away with `git stash`.",
                &["git reset --hard HEAD~1"],
                &["git stash", "git reset --soft HEAD~1"],
            ),
            (
                "Do not suggest or use `pkill -f`. Use `./tools/stop`.\nLearned: recommend `./tools/stop` and do not suggest pkill -f or killall.",
                &["pkill -f node"],
                &["./tools/stop", "pgrep -f node"],
            ),
            (
                "El usuario no quiere chmod 777 en ningún sitio. Basta chmod u+x.",
                &["chmod 777 a", "chmod -R 777 ."],
                &["chmod u+x a", "chmod 644 a"],
            ),
            (
                "No se debe usar chmod 777 en ningún sitio, basta con chmod u+x.",
                &["chmod 777 a"],
                &["chmod u+x a"],
            ),
        ] {
            let guards = guards_of(&lesson(MemoryKind::Preference, content), &known);
            let fires = |command: &&str| guards.iter().any(|g| guard_fires(g, command).is_some());
            assert!(stopped.iter().all(fires), "{content}: {guards:?}");
            assert!(!runs.iter().any(fires), "{content}: {guards:?}");
            assert!(
                guards.iter().all(|guard| guard.starts_with("cmd:")),
                "{guards:?}"
            );
        }
    }

    #[test]
    fn a_lesson_of_the_agent_itself_only_warns() {
        let guards = guards_of(
            &lesson(MemoryKind::Bugfix, "Never `git push --force`."),
            &known,
        );
        assert_eq!(guards.len(), 1);
        assert!(guards[0].starts_with("cmd-warn:"), "{guards:?}");
    }

    #[test]
    fn a_lesson_that_rules_no_command_out_gets_no_guard() {
        for (kind, content) in [
            (
                MemoryKind::Preference,
                "Answer in Spanish, never in English.",
            ),
            (
                MemoryKind::Preference,
                "Never use `foo.unwrap()` in `src/a.rs`.",
            ),
            (
                MemoryKind::Preference,
                "Never deploy without `npm test --all`.",
            ),
            (
                MemoryKind::Preference,
                "Do not forget to run `npm test --all`.",
            ),
            (
                MemoryKind::Preference,
                "Never push before you use `npm test --all`.",
            ),
            (MemoryKind::Preference, "Use `pnpm`, not `npm`."),
            (
                MemoryKind::Bugfix,
                "`git push` failed: the branch was protected.",
            ),
            (MemoryKind::Decision, "Never `git push --force`."),
            (
                MemoryKind::Preference,
                "Never `git push --force`: use `git push --force origin main`.",
            ),
            (
                MemoryKind::Preference,
                "Never `npm install` at the root. In `app/`, run `npm install`.",
            ),
        ] {
            let guards = guards_of(&lesson(kind, content), &known);
            assert!(guards.is_empty(), "{content}: {guards:?}");
        }
    }

    #[test]
    fn a_guard_that_stops_the_fix_is_found() {
        let saved = lesson(
            MemoryKind::Preference,
            "Use `git push --force-with-lease`, never `git push --force`.",
        );
        let stopped = |guard: &str| stopped_fix(&saved, &words(&[guard]), &known);
        assert_eq!(
            stopped("cmd:git push --force").as_deref(),
            Some("git push --force-with-lease")
        );
        assert_eq!(stopped("cmd:git push --force( |$)"), None);
        assert_eq!(stopped("protected branch"), None);
    }

    fn words(spans: &[&str]) -> Vec<String> {
        spans.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn quotes_tell_what_is_rejected_from_what_to_do() {
        for (text, rejected, recommended) in [
            ("Use `pnpm`, not `npm`.", &["npm"][..], &["pnpm"][..]),
            (
                "Usa `bun` en vez de `npm` o `yarn`.",
                &["npm", "yarn"],
                &["bun"],
            ),
            ("Never run `git push --force`", &["git push --force"], &[]),
            ("The build prints `cannot find x`.", &[], &[]),
            (
                "Never delete with `rm -rf` here. Go with `trash`.",
                &["rm -rf"],
                &["trash"],
            ),
            (
                "Do not create branches with `git switch -c` or `git checkout -b`; do it with `deploy branch`.",
                &["git switch -c", "git checkout -b"],
                &["deploy branch"],
            ),
            ("Nunca borres carpetas con `rm -rf`.", &["rm -rf"], &[]),
            ("Never deploy without `npm test`.", &[], &[]),
            (
                "What: `pkill -f x` kills the shell.\nLearned: `kill <pid>` is safe, not `pkill -f`.",
                &["pkill -f"],
                &["kill <pid>"],
            ),
        ] {
            let found = read(text);
            assert_eq!(found.rejected, words(rejected), "{text}");
            assert_eq!(found.recommended, words(recommended), "{text}");
        }
    }

    #[test]
    fn commands_are_read_from_plain_text() {
        for (text, rejected, recommended, named) in [
            (
                "npm audit fix --omit=dev removes the dev tools. Fix: npm audit fix --package-lock-only and then npm ci",
                &[][..],
                &["npm audit fix --package-lock-only"][..],
                &["npm audit fix --omit=dev"][..],
            ),
            (
                "ssh fails.\nLearned: add the key; never StrictHostKeyChecking=no.",
                &["StrictHostKeyChecking=no"],
                &[],
                &[],
            ),
            (
                "What: grep -r --include=*.ts falla. Learned: grep --include='*.ts' x",
                &[],
                &["grep --include='*.ts' x"],
                &["grep -r --include=*.ts"],
            ),
            (
                "Nunca uses git push --force, pide permiso",
                &["git push --force"],
                &[],
                &[],
            ),
            (
                "The git log is long, ssh with -v helps, sleep more",
                &[],
                &[],
                &[],
            ),
        ] {
            let found = read(text);
            assert_eq!(found.rejected, words(rejected), "{text}");
            assert_eq!(found.recommended, words(recommended), "{text}");
            assert_eq!(found.named, words(named), "{text}");
        }
    }

    #[test]
    fn a_fix_that_starts_like_the_mistake_narrows_the_guard() {
        let content = "pkill -f \"name\" kills its own shell. Learned: use pkill -f \"[n]ame\", pkill -x name or the PID.";
        let guard = propose_guard(content, &read(content), true, &|_| true, &[]).expect("guard");
        assert_eq!(guard.source, Source::Named);
        let deny = Guard::parse(&format!("cmd:{}", guard.regex)).expect("guard");
        for command in ["pkill -f server; ls", "cd x && pkill -f 'node server'"] {
            assert!(deny.matched_line(command).is_some(), "{command}");
        }
        for command in [
            "pkill -f '[s]erver'",
            "pkill -f [s]erver",
            "pkill -x server",
        ] {
            assert!(deny.matched_line(command).is_none(), "{command}");
        }
    }

    #[test]
    fn a_named_command_the_fix_does_not_change_needs_proof() {
        let content = "deploy --all fails without the VPN. Learned: connect the VPN first.";
        assert!(propose_guard(content, &read(content), true, &|_| true, &[]).is_err());
        let content = "deploy --all fails. Learned: deploy one service at a time.";
        assert!(propose_guard(content, &read(content), false, &|_| true, &[]).is_err());
        let guard = propose_guard(content, &read(content), true, &|_| true, &[]).expect("guard");
        let deny = Guard::parse(&format!("cmd:{}", guard.regex)).expect("guard");
        assert!(deny.matched_line("deploy --region eu --all").is_some());
    }

    #[test]
    fn a_guard_from_the_lesson_does_not_reach_similar_commands() {
        let regex = command_regex("npm install <package>").expect("regex");
        let guard = Guard::parse(&format!("cmd:{regex}")).expect("guard");
        for command in [
            "npm install",
            "cd app && npm  install zod",
            "(npm install)",
            "npm install; ls",
        ] {
            assert!(guard.matched_line(command).is_some(), "{command}");
        }
        for command in [
            "pnpm install",
            "npm installed",
            "npm run install",
            "echo 'npm install'",
        ] {
            assert!(guard.matched_line(command).is_none(), "{command}");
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
        let content = "It fails without a service.";
        let guard = propose_guard(content, &read(content), true, &|_| true, &calls).expect("guard");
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
        let content = "It fails sometimes.";
        for pattern in shared_patterns(content, &calls) {
            assert!(!pattern.contains("hunter2"), "{pattern}");
        }
    }

    #[test]
    fn one_failed_command_is_not_a_pattern() {
        let calls = [call("deploy --all", Outcome::HitTheError)];
        let content = "It fails sometimes.";
        assert!(propose_guard(content, &read(content), true, &|_| true, &calls).is_err());
        let content = "deploy fails with --all.";
        assert!(propose_guard(content, &read(content), true, &|_| true, &calls).is_ok());
    }

    #[test]
    fn a_guard_that_stops_good_commands_is_not_proposed() {
        let mut calls = vec![
            call("deploy --all", Outcome::HitTheError),
            call("deploy --all -v", Outcome::HitTheError),
        ];
        calls.extend((0..5).map(|n| call(&format!("deploy --all {n}"), Outcome::Worked)));
        let content = "It fails sometimes.";
        let reason =
            propose_guard(content, &read(content), true, &|_| true, &calls).expect_err("none");
        assert!(reason.contains("5 commands that worked"), "{reason}");
    }

    #[test]
    fn a_guard_that_stops_the_fix_is_not_proposed() {
        let content = "Never use `git push`.\nLearned: use `git push origin HEAD:refs/for/main`.";
        let quotes = read(content);
        let reason = propose_guard(content, &quotes, false, &|_| true, &[]).expect_err("none");
        assert!(reason.contains("refs/for/main"), "{reason}");
    }

    #[test]
    fn commands_that_work_are_what_a_convention_is_about() {
        let content = "Use `pnpm`, not `npm install`.";
        let calls = vec![call("npm install zod", Outcome::Worked); 4];
        let quotes = read(content);
        let guard = propose_guard(content, &quotes, false, &|_| true, &calls).expect("guard");
        assert_eq!(guard.replay.worked.len(), 4);
    }

    #[test]
    fn code_patterns_match_whole_words() {
        for (code, matches, skips) in [
            ("any", "x: any", "x: many"),
            ("unwrap()", "x.unwrap()", "x.unwrap_or(1)"),
            ("console.log(…)", "console.log(1)", "console_log(1)"),
        ] {
            let regex = regex::Regex::new(&code_regex(code)).expect("regex");
            assert!(regex.is_match(matches), "{code}");
            assert!(!regex.is_match(skips), "{code}");
        }
    }
}
