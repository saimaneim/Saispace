//! `sai audit`: what a memory would have been good for, before installing one.
//! It reads the transcripts that Claude Code, Codex and `OpenCode` already
//! keep. No database is opened, nothing is written and nothing is sent.

use crate::CliResult;
use clap::Args;
use saispace_core::audit::{RepeatedMistake, repeated_mistakes};
use saispace_core::shell_history::{HISTORY_DAYS, HistorySources, ShellHistory, shell_history};

const SHOWN: usize = 10;

#[derive(Args)]
pub struct AuditArgs {
    #[arg(
        help = "Only the sessions of this project (the name of its folder)",
        long
    )]
    project: Option<String>,
    #[arg(help = "JSON output, with every error", long)]
    json: bool,
}

pub fn run(args: &AuditArgs) -> CliResult<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let sources = HistorySources::of_user(crate::setup::home_dir().ok().as_deref());
    let history = runtime.block_on(shell_history(&sources, args.project.as_deref(), &[]));
    let mistakes = repeated_mistakes(&history);
    if args.json {
        let report = serde_json::json!({
            "days": HISTORY_DAYS,
            "agents": history.agents,
            "sessions": history.sessions,
            "commands": history.calls.len(),
            "repeated": mistakes,
        });
        crate::out!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(std::io::Error::from)?
        );
        return Ok(());
    }
    print(&history, &mistakes);
    Ok(())
}

fn print(history: &ShellHistory, mistakes: &[RepeatedMistake]) {
    if history.sessions == 0 {
        crate::out!(
            "No sessions of Claude Code, Codex or OpenCode with shell commands in the last {HISTORY_DAYS} days."
        );
        return;
    }
    crate::out!(
        "Last {HISTORY_DAYS} days: {} sessions of {}, {} shell commands.",
        history.sessions,
        history.agents.join(", "),
        history.calls.len()
    );
    if mistakes.is_empty() {
        crate::out!("No error came back in another session. A memory would not have helped here.");
        return;
    }
    crate::out!(
        "\n{}",
        crate::style::heading(format!(
            "{} errors came back in another session",
            mistakes.len()
        ))
    );
    for mistake in mistakes.iter().take(SHOWN) {
        crate::out!(
            "\n{}  {}",
            crate::style::bold(format!(
                "{} sessions, {} times",
                mistake.sessions, mistake.times
            )),
            mistake.error
        );
        crate::out!("  {}", crate::style::dim(&mistake.example));
    }
    if mistakes.len() > SHOWN {
        crate::out!("\n… {} more with --json", mistakes.len() - SHOWN);
    }
    crate::out!(
        "\nA saved lesson comes back with its error, and a guard stops the command before it runs.\n\
         Not every repeat is worth one: your agent decides, once `sai setup` connects it.\n\
         Nothing was written, and nothing left this computer."
    );
}
