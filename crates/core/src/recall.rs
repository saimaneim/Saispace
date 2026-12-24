//! Lessons that come back on their own: a memory can carry triggers (an error
//! text from a tool's output, or `env:<host>`), so when the same failure shows
//! up again the agent gets the fix before retrying, and when it runs inside a
//! given host (T3 Code, `OpenCode`…) it starts with that host's lessons. A
//! `cmd:<regex>` trigger is checked against a shell command before it runs,
//! so a known mistake is stopped instead of explained after it failed;
//! `cmd-warn:<regex>` is the same guard while it only warns. `file:<glob>` and
//! `file-warn:<glob>` do the same with a change to a file that exists, and
//! `forbid:<glob>:<regex>` names code that a change must not leave behind.

use crate::db::kpi_lessons::LessonRecord;
use crate::git_history::{branch_at, local_branch};
use crate::memory_render::excerpt;
use crate::models::Memory;
use crate::secret_scrub::has_known_token;
use crate::written_files::{Branch, git_folder, located, shell_files};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

/// Hosts an `env:` trigger can name.
pub const KNOWN_HOSTS: &[&str] = &["t3code", "claude-code", "opencode", "codex", "gemini"];

/// Triggers per memory: a handful of error signatures is enough.
pub const MAX_TRIGGERS: usize = 8;
/// Shorter patterns match unrelated output (`error`, `failed`).
pub const MIN_TRIGGER_CHARS: usize = 6;
pub const MAX_TRIGGER_CHARS: usize = 160;
/// A regex is denser than plain text: `pkill -f` is already specific.
pub const MIN_GUARD_CHARS: usize = 4;
/// Recalled lessons per tool call, so one noisy output cannot flood the turn.
pub const MAX_RECALL_HITS: usize = 2;
/// Times one guard may stop a session's commands: past that, the agent has
/// read the fix and a guard that keeps firing is more likely too broad.
pub const MAX_GUARD_DENIALS: usize = 3;

/// Text that shows up in almost every failure and would recall a lesson for
/// unrelated errors.
const GENERIC_TRIGGERS: &[&str] = &[
    "error",
    "error:",
    "failed",
    "failure",
    "exception",
    "traceback",
    "warning",
    "exit code 1",
    "exit code 2",
    "exit code 127",
    "not found",
    "command not found",
    "no such file or directory",
    "permission denied",
    "timed out",
    "timeout",
    "undefined",
];

#[must_use]
pub fn host_label(host: &str) -> &str {
    match host {
        "t3code" => "T3 Code",
        "claude-code" => "Claude Code",
        "opencode" => "OpenCode",
        "codex" => "Codex",
        "gemini" => "Gemini CLI",
        other => other,
    }
}

/// Hosts the current process runs inside, outermost first. `SAISPACE_HOST`
/// (comma separated) adds hosts a wrapper knows about, such as the `OpenCode`
/// plugin, which spawns `sai` from its own process.
#[must_use]
pub fn detect_hosts(var: impl Fn(&str) -> Option<String>) -> Vec<&'static str> {
    let set = |key: &str| var(key).is_some_and(|v| !v.trim().is_empty());
    let mut hosts = Vec::new();
    let mut push = |host: &'static str| {
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    };
    if set("T3CODE_THREAD_ID") || set("T3CODE_CLI_PATH") {
        push("t3code");
    }
    if let Some(extra) = var("SAISPACE_HOST") {
        for name in extra.split(',') {
            let name = name.trim().to_ascii_lowercase();
            if let Some(known) = KNOWN_HOSTS.iter().find(|h| **h == name) {
                push(known);
            }
        }
    }
    if set("CLAUDECODE") {
        push("claude-code");
    }
    if set("OPENCODE") || set("OPENCODE_BIN_PATH") || set("OPENCODE_SESSION_ID") {
        push("opencode");
    }
    if set("CODEX_HOME") || set("CODEX_SANDBOX") {
        push("codex");
    }
    if set("GEMINI_CLI") {
        push("gemini");
    }
    hosts
}

/// Lowercase with runs of whitespace collapsed, so a trigger matches output
/// regardless of line wrapping or indentation.
#[must_use]
pub fn normalize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(word.chars().flat_map(char::to_lowercase));
    }
    out
}

/// Validates and normalizes one trigger.
///
/// # Errors
///
/// Returns a message for an empty, too short or too long pattern, a pattern so
/// generic it would fire on unrelated failures, or an unknown `env:` host.
pub fn normalize_trigger(raw: &str) -> Result<String, String> {
    if has_known_token(raw) {
        return Err(
            "a trigger is stored and matched as it is, and this one holds a credential: leave it out"
                .to_string(),
        );
    }
    match split_guard(raw.trim()) {
        Some((GuardTarget::Command, action, regex)) => {
            return normalize_guard(action, regex.trim());
        }
        Some((GuardTarget::File, action, glob)) => return normalize_file_guard(action, glob),
        Some((GuardTarget::Code, _, rest)) => return normalize_code_guard(rest),
        None => {}
    }
    let pattern = normalize_text(raw);
    if let Some(host) = pattern.strip_prefix("env:") {
        let host = host.trim();
        return if KNOWN_HOSTS.contains(&host) {
            Ok(format!("env:{host}"))
        } else {
            Err(format!(
                "unknown host in '{raw}': use env:{}",
                KNOWN_HOSTS.join(", env:")
            ))
        };
    }
    if GENERIC_TRIGGERS.contains(&pattern.trim_end_matches([':', '.']).trim()) {
        return Err(format!(
            "trigger '{raw}' is too generic: use the error's own text (e.g. 'permission denied (publickey)')"
        ));
    }
    let chars = pattern.chars().count();
    if chars < MIN_TRIGGER_CHARS {
        return Err(format!(
            "trigger '{raw}' is too short (at least {MIN_TRIGGER_CHARS} characters)"
        ));
    }
    if chars > MAX_TRIGGER_CHARS {
        return Err(format!(
            "trigger too long (at most {MAX_TRIGGER_CHARS} characters): use the key line of the error"
        ));
    }
    Ok(pattern)
}

/// What a guard does with a call that matches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardAction {
    /// The call does not run.
    Stop,
    /// The call runs and the agent gets the lesson.
    Warn,
}

/// What a guard looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuardTarget {
    /// A shell command, with a regex.
    Command,
    /// A file about to be changed, with a glob.
    File,
    /// The code that a change left, with a glob and a regex. It is read once
    /// it is written, so it never stops a call.
    Code,
}

const GUARDS: &[(&str, GuardTarget, GuardAction)] = &[
    ("cmd:", GuardTarget::Command, GuardAction::Stop),
    ("cmd-warn:", GuardTarget::Command, GuardAction::Warn),
    ("file:", GuardTarget::File, GuardAction::Stop),
    ("file-warn:", GuardTarget::File, GuardAction::Warn),
    (CODE_PREFIX, GuardTarget::Code, GuardAction::Warn),
];
const CODE_PREFIX: &str = "forbid:";

fn prefix_of(target: GuardTarget, action: GuardAction) -> &'static str {
    GUARDS
        .iter()
        .find(|(_, t, a)| *t == target && (*a == action || target == GuardTarget::Code))
        .map_or("", |(prefix, ..)| prefix)
}

impl GuardAction {
    /// The trigger that does this with the commands matching `regex`.
    #[must_use]
    pub fn guard(self, regex: &str) -> String {
        format!("{}{regex}", prefix_of(GuardTarget::Command, self))
    }

    /// The trigger that does this with the files matching `glob`.
    #[must_use]
    pub fn file_guard(self, glob: &str) -> String {
        format!("{}{glob}", prefix_of(GuardTarget::File, self))
    }
}

/// "file: not found" is an error's text: a glob comes right after the colon
/// and has no spaces.
fn split_guard(pattern: &str) -> Option<(GuardTarget, GuardAction, &str)> {
    GUARDS.iter().find_map(|&(prefix, target, action)| {
        let rest = pattern.strip_prefix(prefix)?;
        let is_text = match target {
            GuardTarget::Command => false,
            GuardTarget::File => rest.is_empty() || rest.contains(char::is_whitespace),
            GuardTarget::Code => split_code(rest).is_none(),
        };
        (!is_text).then_some((target, action, rest))
    })
}

fn split_code(rest: &str) -> Option<(&str, &str)> {
    rest.split_once(':')
        .filter(|(glob, regex)| !glob.contains(char::is_whitespace) && !regex.is_empty())
}

/// The files and the regex of a guard on code.
#[must_use]
pub fn code_guard(pattern: &str) -> Option<(&str, &str)> {
    split_code(pattern.strip_prefix(CODE_PREFIX)?)
}

fn with_action(pattern: &str, action: GuardAction) -> String {
    split_guard(pattern).map_or_else(
        || pattern.to_string(),
        |(target, _, rest)| format!("{}{rest}", prefix_of(target, action)),
    )
}

#[must_use]
pub fn is_guard(pattern: &str) -> bool {
    split_guard(pattern).is_some()
}

/// The same trigger, a guard turned into one that only warns.
#[must_use]
pub fn warning_guard(pattern: &str) -> String {
    with_action(pattern, GuardAction::Warn)
}

/// The same trigger as a shared file spells it. Whether a guard stops or warns
/// is the choice of each machine, so it does not travel.
#[must_use]
pub fn shared_guard(pattern: &str) -> String {
    with_action(pattern, GuardAction::Stop)
}

/// `@main <regex>` holds only on that branch.
fn split_branch(rest: &str) -> (Option<&str>, &str) {
    rest.strip_prefix('@')
        .and_then(|rest| rest.split_once(' '))
        .map_or((None, rest), |(branch, regex)| (Some(branch), regex))
}

/// A command guard keeps its regex verbatim: case and spacing are part of it.
fn normalize_guard(action: GuardAction, regex: &str) -> Result<String, String> {
    let prefix = prefix_of(GuardTarget::Command, action);
    let chars = regex.chars().count();
    if !(MIN_GUARD_CHARS..=MAX_TRIGGER_CHARS).contains(&chars) {
        return Err(format!(
            "command guard '{prefix}{regex}' must be {MIN_GUARD_CHARS} to {MAX_TRIGGER_CHARS} characters"
        ));
    }
    let (branch, on_branch) = split_branch(regex);
    let compiled = regex::Regex::new(on_branch)
        .map_err(|e| format!("command guard '{prefix}{regex}' is not a valid regex: {e}"))?;
    if compiled.is_match("") {
        return Err(format!(
            "command guard '{prefix}{regex}' would match every command"
        ));
    }
    if branch.is_none() && regex.starts_with('@') {
        return Err(format!(
            "command guard '{prefix}{regex}' names a branch: write the regex of the command after it"
        ));
    }
    Ok(format!("{prefix}{regex}"))
}

/// A glob that would match any file is refused: it stops all work.
fn normalize_file_guard(action: GuardAction, glob: &str) -> Result<String, String> {
    let prefix = prefix_of(GuardTarget::File, action);
    let glob = glob.trim_start_matches("./");
    if glob.starts_with(['/', '~']) || glob.split('/').any(|part| part == "..") {
        return Err(format!(
            "file guard '{prefix}{glob}' must be a path inside the project"
        ));
    }
    if !glob.chars().any(char::is_alphanumeric) || glob.chars().count() > MAX_TRIGGER_CHARS {
        return Err(format!(
            "file guard '{prefix}{glob}' must name a file or a folder"
        ));
    }
    Ok(format!("{prefix}{glob}"))
}

fn normalize_code_guard(rest: &str) -> Result<String, String> {
    let (glob, regex) = split_code(rest).unwrap_or_default();
    // The same files as a file guard: inside the project, and not all of them.
    normalize_file_guard(GuardAction::Warn, glob)?;
    if !(MIN_GUARD_CHARS..=MAX_TRIGGER_CHARS).contains(&regex.chars().count())
        || !regex::Regex::new(regex).is_ok_and(|regex| !regex.is_match(""))
    {
        return Err(format!(
            "'{regex}' must be a regex of {MIN_GUARD_CHARS} to {MAX_TRIGGER_CHARS} characters for the code to forbid"
        ));
    }
    Ok(format!(
        "{CODE_PREFIX}{}:{regex}",
        glob.trim_start_matches("./")
    ))
}

/// The glob as a regex: `*` stays inside a folder, `**` crosses them, `{a,b}`
/// is either, a name without `/` matches at any depth and a folder covers what
/// it holds.
pub(crate) fn glob_regex(glob: &str) -> Option<regex::Regex> {
    let glob = glob.trim_end_matches('/');
    let mut out = String::from(if glob.contains('/') { "^" } else { "^(.*/)?" });
    let mut rest = glob;
    let mut in_braces = false;
    while let Some(c) = rest.chars().next() {
        let (text, len) = if rest.starts_with("**/") {
            ("(.*/)?".to_string(), 3)
        } else if rest.starts_with("**") {
            (".*".to_string(), 2)
        } else {
            match c {
                '*' => ("[^/]*".to_string(), 1),
                '?' => ("[^/]".to_string(), 1),
                '{' if !in_braces && rest.contains('}') => {
                    in_braces = true;
                    ("(".to_string(), 1)
                }
                ',' if in_braces => ("|".to_string(), 1),
                '}' if in_braces => {
                    in_braces = false;
                    (")".to_string(), 1)
                }
                c => (regex::escape(&c.to_string()), c.len_utf8()),
            }
        };
        out.push_str(&text);
        rest = &rest[len..];
    }
    out.push_str("(/.*)?$");
    regex::Regex::new(&out).ok()
}

/// What a file guard does with a change to `path`, relative to the project
/// and with `/`.
#[must_use]
pub fn file_guard_fires(pattern: &str, path: &str) -> Option<GuardAction> {
    let (GuardTarget::File, action, glob) = split_guard(pattern)? else {
        return None;
    };
    glob_regex(glob)?.is_match(path).then_some(action)
}

/// The files that a file guard covers, ready to be tried on many.
pub(crate) fn file_guard(pattern: &str) -> Option<impl Fn(&str) -> bool> {
    let (GuardTarget::File, _, glob) = split_guard(pattern)? else {
        return None;
    };
    let regex = glob_regex(glob)?;
    Some(move |path: &str| regex.is_match(path))
}

/// A command guard ready to be tried on many commands.
pub struct Guard {
    action: GuardAction,
    branch: Option<String>,
    regex: regex::Regex,
}

impl Guard {
    /// `None` when `pattern` is not a command guard.
    #[must_use]
    pub fn parse(pattern: &str) -> Option<Self> {
        let (GuardTarget::Command, action, rest) = split_guard(pattern)? else {
            return None;
        };
        let (branch, regex) = split_branch(rest);
        Some(Self {
            action,
            branch: branch.map(str::to_string),
            regex: regex::Regex::new(regex).ok()?,
        })
    }

    /// Whether what `command`, started in `dir`, runs at `at` is on the guard's
    /// branch. When nobody can tell, the guard stays out of the way.
    fn is_on_branch(&self, command: &str, at: usize, dir: &Path) -> bool {
        let Some(branch) = &self.branch else {
            return true;
        };
        let before = shell_files(&command[..at]);
        let mut folder = located(dir, &before.folder);
        if let Some(other) = git_folder(&command[at..]) {
            folder = located(&folder, &other);
        }
        let is_a_file =
            |name: &str| located(&folder, name).exists() && local_branch(&folder, name).is_none();
        match before.branch {
            Branch::Named(name) if !is_a_file(&name) => name == *branch,
            Branch::Unknown => false,
            _ => branch_at(&folder).is_some_and(|current| current == *branch),
        }
    }

    /// Where `command` does what the guard matches. The match has to start in
    /// the command's code: a commit message or a script in a heredoc that
    /// mentions the mistake does not make it.
    fn hits(&self, command: &str) -> Vec<usize> {
        // A line that goes on in the next one, without moving any byte.
        let command = command.replace("\\\n", "  ");
        let mut hits = Vec::new();
        if !self.regex.is_match(&command) {
            return hits;
        }
        let text = crate::shell::text_spans(&command);
        let mut from = 0;
        while let Some(hit) = self.regex.find_at(&command, from) {
            if let Some(span) = text.iter().find(|span| span.contains(&hit.start())) {
                from = span.end;
                continue;
            }
            let blank = hit.as_str().len() - hit.as_str().trim_start().len();
            hits.push(hit.start() + blank);
            if hit.is_empty() {
                break;
            }
            from = hit.end();
        }
        hits
    }

    /// The line of `command` the guard matches.
    #[must_use]
    pub fn matched_line<'a>(&self, command: &'a str) -> Option<&'a str> {
        let at = *self.hits(command).first()?;
        let start = command[..at].rfind('\n').map_or(0, |i| i + 1);
        let end = command[at..].find('\n').map_or(command.len(), |i| at + i);
        Some(command[start..end].trim())
    }
}

/// What a guard does with a shell command about to run in `dir`, or `None` when
/// it does not match. Any other trigger never guards, and a guard never fires on tool
/// output.
#[must_use]
pub fn guard_fires(pattern: &str, command: &str, dir: &Path) -> Option<GuardAction> {
    let guard = Guard::parse(pattern)?;
    guard
        .hits(command)
        .into_iter()
        .any(|at| guard.is_on_branch(command, at, dir))
        .then_some(guard.action)
}

/// Normalizes, dedupes and caps a trigger list.
///
/// # Errors
///
/// Returns the first invalid trigger's message, or one when there are more than
/// [`MAX_TRIGGERS`].
pub fn normalize_triggers<S: AsRef<str>>(raw: &[S]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw {
        let pattern = normalize_trigger(item.as_ref())?;
        if !out.contains(&pattern) {
            out.push(pattern);
        }
    }
    if out.len() > MAX_TRIGGERS {
        return Err(format!("at most {MAX_TRIGGERS} triggers per memory"));
    }
    Ok(out)
}

/// Whether a normalized trigger fires for a normalized haystack (tool input
/// and output) or one of the detected hosts.
#[must_use]
pub fn trigger_fires(pattern: &str, haystack: &str, hosts: &[&str]) -> bool {
    if is_guard(pattern) {
        return false;
    }
    match pattern.strip_prefix("env:") {
        Some(host) => hosts.contains(&host),
        None => haystack.contains(pattern),
    }
}

/// What a memory's `Learned:` line says, on one line: the fix.
#[must_use]
pub fn learned_part(content: &str) -> Option<String> {
    let flat = excerpt(content, usize::MAX);
    [
        "**Learned:**",
        "**Learned**:",
        "Learned:",
        "Lección:",
        "How to apply:",
    ]
    .iter()
    .find_map(|marker| flat.find(marker).map(|i| flat[i + marker.len()..].trim()))
    .filter(|rest| !rest.is_empty())
    .map(str::to_string)
}

/// The part of a memory worth repeating when it is recalled: the fix when it
/// names one, otherwise the start of the content.
#[must_use]
pub fn lesson_text(content: &str, max: usize) -> String {
    learned_part(content).map_or_else(|| excerpt(content, max), |lesson| excerpt(&lesson, max))
}

/// Context handed to the agent right after a tool call whose output matched a
/// lesson. A lesson whose record shows that it does not hold says so: another
/// reminder will not help, fixing the cause will.
#[must_use]
pub fn render_recall(hits: &[Memory], records: &BTreeMap<String, LessonRecord>) -> String {
    let mut out = String::from(
        "saispace: this happened before. Apply the saved lesson before retrying or asking the user for help:\n",
    );
    for m in hits {
        let id = crate::short_id(m.id);
        let _ = writeln!(
            out,
            "- {} [{id}]: {}",
            excerpt(&m.title, 90),
            lesson_text(&m.content, 400)
        );
        if let Some(record) = records.get(&id).filter(|record| record.does_not_hold()) {
            let _ = writeln!(
                out,
                "  The lesson is not enough: the error came back in {} of the {} sessions that saw it. Also fix its cause (config, alias, script) or tell the user what to change.",
                record.came_back, record.sessions
            );
        }
    }
    out.push_str(
        "If the lesson no longer applies or was wrong, fix it under the same topic_key instead of ignoring it.",
    );
    out
}

/// Context for an error that came back in the session that was shown its
/// lesson. The agent puts the warning on by itself; stopping a command is the
/// user's call.
#[must_use]
pub fn render_promotion(lesson: &Memory) -> String {
    let id = crate::short_id(lesson.id);
    format!(
        "saispace: the lesson \"{}\" [{id}] was shown in this session and its error came back. \
         Run `sai lesson promote {id}` yourself: it proposes a guard and what it would have caught. \
         If that is right, add --apply (it only warns); if it finds none, pass your own with --guard '<regex>', or --forbid '<regex>' --files '<glob>' for code. \
         Tell the user in one line, and add --enforce to block it only if they ruled it out for good or agree.",
        excerpt(&lesson.title, 90)
    )
}

/// Opens a guard's deny reason, so a transcript can tell a call saispace
/// stopped on purpose from a tool that failed.
pub const GUARD_MARK: &str = "saispace guard:";

/// How it opened until 0.4, which transcripts still hold.
const OLD_GUARD_MARK: &str = "saispace: this command repeats a known mistake";

/// Whether a failed tool result is a saispace guard's denial: the lesson is
/// already saved, so it is neither a failure to learn from nor a repeat.
#[must_use]
pub fn is_guard_denial(text: &str) -> bool {
    text.lines()
        .next()
        .is_some_and(|first| first.contains(GUARD_MARK) || first.contains(OLD_GUARD_MARK))
}

/// Short, stable fingerprint of a shell command, so a session can recognise
/// the same command sent again without storing it (it may carry a secret).
/// Whitespace is collapsed: re-indenting a command does not make it new.
#[must_use]
pub fn command_fingerprint(command: &str) -> String {
    let flat = command.split_whitespace().collect::<Vec<_>>().join(" ");
    blake3::hash(flat.as_bytes()).to_hex()[..16].to_string()
}

/// Reason handed to the agent when a command guard stops a call: the lesson
/// is the fix, so the agent can rewrite the command and run it again.
#[must_use]
pub fn render_guard(hits: &[Memory]) -> String {
    let mut out = format!(
        "{GUARD_MARK} this command repeats a known mistake. Rewrite it with the saved fix and run it again:\n"
    );
    push_lessons(&mut out, hits, MAX_LESSON_CHARS);
    out.push_str("If this exact command is intended, send it again unchanged: it will go through.");
    out
}

/// Reason handed to the agent when a file guard stops a change to `path`.
#[must_use]
pub fn render_file_guard(path: &str, hits: &[Memory]) -> String {
    let mut out = format!(
        "{GUARD_MARK} a saved lesson says not to change `{path}`. Do what it says instead:\n"
    );
    push_lessons(&mut out, hits, MAX_LESSON_CHARS);
    out.push_str(
        "If the user asked for this exact change to this file, send it again unchanged: it will go through.",
    );
    out
}

/// Context for a call on a file that saved lessons are about.
#[must_use]
pub fn render_about_file(hits: &[Memory]) -> String {
    let mut out = String::from("saispace: saved about a file of this call:\n");
    push_lessons(&mut out, hits, MAX_ABOUT_CHARS);
    out
}

/// Context for a command that ran although it matches a guard: one that came
/// with the repository or was saved to warn.
#[must_use]
pub fn render_warning(hits: &[Memory]) -> String {
    let mut out = String::from(
        "saispace: this call matches a saved lesson whose guard only warns, so it was not stopped. Check that it did what you wanted:\n",
    );
    push_lessons(&mut out, hits, MAX_LESSON_CHARS);
    out
}

const MAX_LESSON_CHARS: usize = 400;
/// Nothing failed yet, so a lesson about a file only says that it exists.
const MAX_ABOUT_CHARS: usize = 200;

fn push_lessons(out: &mut String, hits: &[Memory], max_chars: usize) {
    for m in hits {
        let _ = writeln!(
            out,
            "- {} [{}]: {}",
            excerpt(&m.title, 90),
            crate::short_id(m.id),
            lesson_text(&m.content, max_chars)
        );
    }
}

/// Short, stable signature of a failed tool's output, suggested as a trigger
/// when the agent saves the fix: the first meaningful line, without volatile
/// numbers such as PIDs, ports or timings.
#[must_use]
pub fn error_signature(output: &str) -> Option<String> {
    let mut lines = output
        .lines()
        .map(|l| {
            l.trim()
                .trim_start_matches("<tool_use_error>")
                .trim_end_matches("</tool_use_error>")
                .trim()
        })
        .filter(|l| l.chars().filter(|c| c.is_alphabetic()).count() >= 4);
    let first = lines.next()?;
    // "Exit code N" says little on its own: prefer the message under it, and
    // keep the code only when it is distinctive (144 = killed by a signal).
    if let Some(code) = first
        .strip_prefix("Exit code ")
        .filter(|c| c.chars().all(|ch| ch.is_ascii_digit()))
    {
        return lines
            .find_map(signature_of_line)
            .or_else(|| (!matches!(code, "1" | "2" | "127")).then(|| format!("exit code {code}")));
    }
    signature_of_line(first)
}

/// Contiguous run of stable words: leading volatile tokens (IPs, paths,
/// `user@host`) are skipped, and the run stops at the next one, so the result
/// stays a substring of future occurrences of the same error.
fn signature_of_line(line: &str) -> Option<String> {
    let volatile = |word: &str| {
        word.chars().filter(char::is_ascii_digit).count() >= 3
            || word.contains('@')
            || word.starts_with('/')
            || word.starts_with("~/")
    };
    let mut sig = String::new();
    for word in line.split_whitespace().skip_while(|w| volatile(w)) {
        if volatile(word) {
            // A code after a short prefix ("MCP error -32602: items…") says
            // less than the message after it: start over from there.
            if sig.split(' ').count() <= 2 {
                sig.clear();
                continue;
            }
            break;
        }
        if sig.chars().count() + word.chars().count() > 80 {
            break;
        }
        if !sig.is_empty() {
            sig.push(' ');
        }
        sig.push_str(word);
    }
    normalize_trigger(sig.trim_end_matches([':', ',', '.', ';'])).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops(pattern: &str, command: &str) -> bool {
        guard_fires(pattern, command, Path::new(".")) == Some(GuardAction::Stop)
    }

    #[test]
    fn a_file_guard_matches_the_paths_that_its_glob_says() {
        for (glob, yes, no) in [
            (
                "migrations/*.sql",
                "migrations/001.sql",
                "migrations/old/001.sql",
            ),
            (
                "migrations/**",
                "migrations/old/001.sql",
                "src/migrations.rs",
            ),
            ("api", "api/orders.js", "src/apis.js"),
            ("api/", "api/v1/orders.js", "docs/api.md"),
            ("bun.lock", "apps/web/bun.lock", "bun.lockb"),
            ("**/gen/*.ts", "gen/a.ts", "gen/a.tsx"),
            ("src/?.rs", "src/a.rs", "src/ab.rs"),
        ] {
            let guard = normalize_trigger(&format!("file:{glob}")).expect(glob);
            assert_eq!(
                file_guard_fires(&guard, yes),
                Some(GuardAction::Stop),
                "{glob}"
            );
            assert_eq!(file_guard_fires(&guard, no), None, "{glob}");
            assert_eq!(
                guard_fires(&guard, &format!("rm {yes}"), Path::new(".")),
                None
            );
            assert!(is_guard(&guard) && !trigger_fires(&guard, &guard, &[]));
            let warns = warning_guard(&guard);
            assert_eq!(warns, format!("file-warn:{glob}"));
            assert_eq!(file_guard_fires(&warns, yes), Some(GuardAction::Warn));
            assert_eq!(shared_guard(&warns), guard);
        }
        assert_eq!(
            normalize_trigger("file:./src/a.rs").as_deref(),
            Ok("file:src/a.rs")
        );
        for wrong in ["file:*", "file:**/*", "file:/etc/passwd", "file:../other"] {
            assert!(normalize_trigger(wrong).is_err(), "{wrong}");
        }
        let text = normalize_trigger("file: No such file here").expect("text");
        assert!(!is_guard(&text));
        assert!(trigger_fires(&text, "file: no such file here", &[]));
    }

    #[test]
    fn a_guard_that_warns_is_the_same_guard() {
        let warns = normalize_trigger("cmd-warn: git\\s+Clean").expect("guard");
        assert_eq!(warns, "cmd-warn:git\\s+Clean");
        assert_eq!(
            guard_fires(&warns, "git Clean -x", Path::new(".")),
            Some(GuardAction::Warn)
        );
        assert_eq!(guard_fires(&warns, "git status", Path::new(".")), None);
        assert!(!trigger_fires(&warns, "cmd-warn:git\\s+clean", &[]));
        assert_eq!(shared_guard(&warns), "cmd:git\\s+Clean");
        assert_eq!(warning_guard("cmd:git\\s+Clean"), warns);
        let text = normalize_trigger("npm WARN: deprecated").expect("text");
        assert_eq!(warning_guard(&text), text);
        assert!(normalize_trigger("cmd-warn:(unclosed").is_err());
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    #[test]
    fn detects_nested_hosts() {
        let hosts = detect_hosts(env(&[("T3CODE_THREAD_ID", "abc"), ("CLAUDECODE", "1")]));
        assert_eq!(hosts, vec!["t3code", "claude-code"]);
        let hosts = detect_hosts(env(&[("SAISPACE_HOST", "OpenCode, bogus")]));
        assert_eq!(hosts, vec!["opencode"]);
        assert_eq!(
            detect_hosts(env(&[("T3CODE_THREAD_ID", "  ")])),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn normalizes_and_rejects_triggers() {
        assert_eq!(
            normalize_trigger("  Permission denied   (publickey) ").as_deref(),
            Ok("permission denied (publickey)")
        );
        assert_eq!(
            normalize_trigger("ENV: T3Code").as_deref(),
            Ok("env:t3code")
        );
        assert!(normalize_trigger("env:vscode").is_err());
        assert!(normalize_trigger("error:").is_err());
        assert!(normalize_trigger("Permission denied").is_err());
        assert!(normalize_trigger("abc").is_err());
        assert!(normalize_trigger(&"x".repeat(200)).is_err());
        let list = normalize_triggers(&["Exit code 144", "exit  code 144", "env:t3code"]);
        assert_eq!(
            list,
            Ok(vec!["exit code 144".to_string(), "env:t3code".to_string()])
        );
        let many: Vec<String> = (0..9).map(|i| format!("signature {i}")).collect();
        assert!(normalize_triggers(&many).is_err());
    }

    #[test]
    fn command_guards_keep_their_regex_and_only_match_commands() {
        let guard = normalize_trigger(r#" cmd: \bpkill\s+-f\s+["']?[^\["'\s] "#).expect("guard");
        assert_eq!(guard, r#"cmd:\bpkill\s+-f\s+["']?[^\["'\s]"#);
        assert!(normalize_trigger("cmd:(unclosed").is_err());
        assert!(normalize_trigger("cmd:ab").is_err());
        assert!(stops(&guard, r#"pkill -f "vite dev""#));
        assert!(!stops(&guard, r#"pkill -f "[v]ite dev""#));
        assert!(!stops("exit code 144", "pkill -f vite"));
        assert!(!stops(
            &guard,
            "git commit -m 'drop pkill -f vite' # pkill -f vite"
        ));
        assert!(!stops(&guard, "cat > n.md <<'E'\npkill -f vite\nE"));
        assert!(stops(&guard, "echo 'pkill -f vite'; pkill -f vite"));
        assert!(stops(&guard, "ssh host 'pkill -f vite'"));
        assert!(!trigger_fires(&guard, "pkill -f vite", &[]));
        assert_eq!(
            command_fingerprint("pkill -f vite"),
            command_fingerprint(" pkill  -f\tvite\n")
        );
        assert_ne!(
            command_fingerprint("pkill -f vite"),
            command_fingerprint("pkill -f node")
        );
    }

    #[test]
    fn fires_on_output_or_host() {
        let hay = normalize_text("ssh: connect\nroot@1.2.3.4: Permission denied (publickey).");
        assert!(trigger_fires("permission denied (publickey)", &hay, &[]));
        assert!(!trigger_fires("exit code 144", &hay, &[]));
        assert!(trigger_fires("env:t3code", "", &["t3code"]));
        assert!(!trigger_fires("env:t3code", "env:t3code", &[]));
    }

    #[test]
    fn lesson_prefers_learned_line() {
        let content = "What: falló ssh-add.\nWhy: sin TTY.\nLearned: pide al usuario que lo ejecute en su terminal.";
        assert_eq!(
            lesson_text(content, 200),
            "pide al usuario que lo ejecute en su terminal."
        );
        assert_eq!(lesson_text("solo texto", 200), "solo texto");
        assert_eq!(lesson_text("What: x\n**Learned:** usa y", 200), "usa y");
    }

    #[test]
    fn signature_drops_volatile_parts() {
        assert_eq!(
            error_signature("root@203.0.113.7: Permission denied (publickey).").as_deref(),
            Some("permission denied (publickey)")
        );
        assert_eq!(
            error_signature("Exit code 144").as_deref(),
            Some("exit code 144")
        );
        assert_eq!(
            error_signature("MCP error -32602: items also needs \"scope\"").as_deref(),
            Some("items also needs \"scope\"")
        );
        assert_eq!(
            error_signature("Exit code 1\nfatal: not a git repository (or any parent)").as_deref(),
            Some("fatal: not a git repository (or any parent)")
        );
        assert_eq!(
            error_signature("Could not open a connection to your authentication agent.").as_deref(),
            Some("could not open a connection to your authentication agent")
        );
        assert_eq!(
            error_signature("<tool_use_error>Blocked: sleep 60 followed by tail</tool_use_error>")
                .as_deref(),
            Some("blocked: sleep 60 followed by tail")
        );
        assert_eq!(
            error_signature("zsh: no matches found: --include=*.ts").as_deref(),
            Some("zsh: no matches found: --include=*.ts")
        );
        assert_eq!(error_signature("Exit code 1").as_deref(), None);
        assert_eq!(error_signature("   \n").as_deref(), None);
    }
}
