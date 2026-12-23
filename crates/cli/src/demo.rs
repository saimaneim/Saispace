//! `sai demo`: one mistake in two sessions, on a throwaway database. The agent
//! is scripted, but each answer comes from this program, run with the payloads
//! an agent sends to its hooks. Nothing touches the real `saispace.db`, the
//! working directory, the agents' files or the network.

use crate::{CliError, CliResult};
use clap::Args;
use serde::Serialize;
use serde_json::{Value, json};
use std::fs;
use std::io::{IsTerminal as _, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

const MISTAKE: &str = "git push --force origin feat/login";
const MISTAKE_AGAIN: &str = "git push --force origin main";
const FIXED: &str = "git push --force-with-lease origin main";
const CORRECTION: &str = "No! That wiped my commit. Never --force, use --force-with-lease.";
const LESSON_TITLE: &str = "Push with --force-with-lease, never --force";
const LESSON: &str = "What: use `git push --force-with-lease`, never `git push --force`.\n\
                      Why: a plain --force wiped a teammate's commit.";

/// Between steps, only for someone reading along in a terminal.
const PAUSE: Duration = Duration::from_millis(1100);
/// Set in the reader's own shell, these would reach their real files.
const REAL_PATHS: &[&str] = &[
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "SAISPACE_HOOK_DIALECT",
];

#[derive(Args)]
pub struct DemoArgs {
    #[arg(help = "JSON output", long)]
    json: bool,
}

#[derive(Serialize)]
struct Step {
    session: &'static str,
    who: &'static str,
    says: String,
    saispace: String,
}

struct Demo {
    dir: tempfile::TempDir,
    paced: bool,
    json: bool,
    steps: Vec<Step>,
}

impl Demo {
    fn repo(&self) -> PathBuf {
        self.dir.path().join("demo-app")
    }

    /// Runs this same program in the demo's repository.
    fn sai(&self, args: &[&str], stdin: &str) -> CliResult<String> {
        let mut command = Command::new(std::env::current_exe()?);
        for name in REAL_PATHS {
            command.env_remove(name);
        }
        let mut child = command
            .args(args)
            .current_dir(self.repo())
            .env("SAISPACE_DB_PATH", self.dir.path().join("db/saispace.db"))
            .env("HOME", self.dir.path().join("home"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut input) = child.stdin.take() {
            // A command that does not read its input may already have finished.
            let _ = input.write_all(stdin.as_bytes());
        }
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err(CliError::Usage(format!(
                "sai {} failed in the demo: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    fn hook(&self, event: &str, session: &str, extra: &Value) -> CliResult<String> {
        let mut payload = json!({ "hook_event_name": event, "session_id": session });
        if let (Some(payload), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
            payload.extend(extra.clone());
        }
        let command = if event == "SessionStart" {
            "context"
        } else {
            "nudge"
        };
        self.sai(&["memory", command], &payload.to_string())
    }

    /// The reason saispace gives to stop `command`; `None` when it may run.
    fn denial(&self, command: &str) -> CliResult<Option<String>> {
        let input = json!({ "tool_name": "Bash", "tool_input": { "command": command } });
        let answer = self.hook("PreToolUse", "2", &input)?;
        Ok(serde_json::from_str::<Value>(&answer)
            .ok()
            .map(|answer| answer["hookSpecificOutput"].clone())
            .filter(|answer| answer["permissionDecision"] == "deny")
            .and_then(|answer| Some(answer["permissionDecisionReason"].as_str()?.to_string())))
    }

    /// Keeps the full `answer` for `--json` and prints only what the reader
    /// needs of it.
    fn show(&mut self, who: &'static str, session: &'static str, says: &str, answer: Answer) {
        if !self.json {
            if self.steps.last().is_none_or(|last| last.session != session) {
                self.pause();
                crate::out!("\n{}", crate::style::bold(session));
            }
            print_line(who, says);
            self.pause();
            for (n, line) in answer.shown.iter().enumerate() {
                print_line(if n == 0 { "saispace" } else { "" }, line);
            }
            if !answer.shown.is_empty() {
                self.pause();
            }
        }
        self.steps.push(Step {
            session,
            who,
            says: says.to_string(),
            saispace: answer.full,
        });
    }

    fn pause(&self) {
        if self.paced {
            std::thread::sleep(PAUSE);
        }
    }
}

struct Answer {
    full: String,
    shown: Vec<String>,
}

impl Answer {
    fn new(full: &str, shown: &[String]) -> Self {
        Self {
            full: full.to_string(),
            shown: shown.to_vec(),
        }
    }
}

fn print_line(who: &str, text: &str) {
    crate::out!("  {} {text}", crate::style::dim(format!("{who:<9}")));
}

fn unexpected(step: &str, answer: &str) -> CliError {
    CliError::Usage(format!("the demo stopped at \"{step}\": {answer}"))
}

fn play(demo: &mut Demo) -> CliResult<()> {
    const FIRST: &str = "Monday";
    const SECOND: &str = "Tuesday: a new session, the agent remembers nothing";
    let lesson = format!("\"{LESSON_TITLE}\"");

    let asked = demo.hook("UserPromptSubmit", "1", &json!({ "prompt": CORRECTION }))?;
    if asked.is_empty() {
        return Err(unexpected("correction", "nobody asked to save it"));
    }
    let call = format!("$ {MISTAKE}");
    demo.show("agent", FIRST, &call, Answer::new("", &[]));
    let shown = ["Asks the agent to save what it learned.".to_string()];
    demo.show("you", FIRST, CORRECTION, Answer::new(&asked, &shown));

    let save = [
        "memory",
        "save",
        "--kind",
        "preference",
        "--title",
        LESSON_TITLE,
        "--content",
        LESSON,
    ];
    let saved = demo.sai(&save, "")?;
    let id = saved
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string();
    if !saved.contains(&format!("sai lesson promote {id} --apply")) {
        return Err(unexpected("lesson", &saved));
    }
    let shown = [
        format!("Lesson saved: {lesson}"),
        "Tells the agent how to block that command.".to_string(),
    ];
    demo.show(
        "agent",
        FIRST,
        "$ sai memory save …",
        Answer::new(&saved, &shown),
    );

    let guard = ["Guard on: that command is now blocked.".to_string()];
    for (flag, shown) in [("--apply", &[][..]), ("--enforce", &guard)] {
        let answer = demo.sai(&["lesson", "promote", &id, flag], "")?;
        let call = format!("$ sai lesson promote {id} {flag}");
        demo.show("agent", FIRST, &call, Answer::new(&answer, shown));
    }

    let reason = demo
        .denial(MISTAKE_AGAIN)?
        .ok_or_else(|| unexpected("guard", "the command was not stopped"))?;
    if !reason.contains(LESSON_TITLE) {
        return Err(unexpected("guard", &reason));
    }
    let shown = [
        crate::style::red("BLOCKED before it ran."),
        format!("Lesson: {lesson}"),
    ];
    let call = format!("$ {MISTAKE_AGAIN}");
    demo.show("agent", SECOND, &call, Answer::new(&reason, &shown));
    if let Some(reason) = demo.denial(FIXED)? {
        return Err(unexpected("fix", &reason));
    }
    let shown = [crate::style::green("OK")];
    let call = format!("$ {FIXED}");
    demo.show("agent", SECOND, &call, Answer::new("", &shown));
    Ok(())
}

pub fn run(args: &DemoArgs) -> CliResult<()> {
    let mut demo = Demo {
        dir: tempfile::tempdir()?,
        paced: std::io::stdout().is_terminal(),
        json: args.json,
        steps: Vec::new(),
    };
    fs::create_dir_all(demo.repo().join(".git"))?;
    fs::write(demo.repo().join(".git/HEAD"), "ref: refs/heads/main\n")?;
    fs::create_dir_all(demo.dir.path().join("home"))?;
    demo.sai(&["init", "demo-app"], "")?;
    if !args.json {
        crate::out!(
            "{}",
            crate::style::heading("Your agent makes a mistake. The next day it tries it again.")
        );
        crate::out!(
            "{}",
            crate::style::dim(
                "The agent is a script; what saispace decides is real (--json shows it all)."
            )
        );
    }
    play(&mut demo)?;
    if args.json {
        let report = json!({ "isolated_database": true, "steps": demo.steps });
        crate::out!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    crate::out!(
        "\nYou typed one sentence. The agent did the rest.\nTry it with your agents: {}",
        crate::style::command("sai setup")
    );
    Ok(())
}
