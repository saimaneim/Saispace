// `RulesError` is larger on Windows and is embedded in `CliError`, so every
// function returning `CliResult` trips this platform-size lint. Boxing the
// public error would be a breaking change; the variant stays as is.
#![allow(clippy::result_large_err)]

#[macro_export]
macro_rules! out {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        // A reader that left (`| head`) must not turn a failing command into a
        // successful one: finish it and keep its exit code.
        let _ = writeln!(std::io::stdout().lock(), $($arg)*);
    }};
}

mod anchor;
mod audit;
mod bench;
mod capture;
#[cfg(test)]
mod cli_contract;
mod code;
mod demo;
mod doctor;
mod drift;
mod edits;
mod git;
mod hook_command;
mod init;
mod kpi;
mod learn;
mod lesson;
mod link;
mod memory;
mod migrate;
mod nudge;
mod recall;
mod rules;
mod setup;
mod setup_agents;
mod setup_mcp;
mod setup_plan;
mod setup_rules;
mod setup_shell;
mod skills;
mod style;
mod sync;
mod tui;
mod upgrade;

use clap::{Parser, Subcommand};
use std::process::ExitCode;

pub const VERSION: &str = concat!(env!("SAI_VERSION"), " (", env!("SAI_COMMIT"), ")");

#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error(transparent)]
    Core(#[from] saispace_core::CoreError),
    #[error(transparent)]
    Rules(#[from] saispace_rules::RulesError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Tui(#[from] saispace_tui::TuiError),
    #[error("{0}")]
    Usage(String),
}

pub type CliResult<T> = Result<T, CliError>;

#[derive(Parser)]
#[command(
    name = "sai",
    version = VERSION,
    about = "saispace: verifiable rules and persistent memory for AI agents"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Run the .agents/checks rules over the repository")]
    Check(rules::CheckArgs),
    #[command(about = "Static links between files: parity, generated blocks and drift watches")]
    #[command(subcommand)]
    Link(link::LinkCommand),
    #[command(about = "Turn pull request reviews into links, checks, tests or memories")]
    #[command(subcommand)]
    Learn(learn::LearnCommand),
    #[command(about = "Turn a saved lesson into a guard or check that holds it")]
    #[command(subcommand)]
    Lesson(lesson::LessonCommand),
    #[command(about = "Apply embedded schema migrations, or print their SQL")]
    Migrate(migrate::MigrateArgs),
    #[command(about = "Index symbols and inspect symbol-level memory anchors")]
    #[command(subcommand)]
    Anchor(AnchorCommand),
    #[command(about = "Check the database, index and connected agents (read-only)")]
    Doctor(doctor::DoctorArgs),
    #[command(about = "Coherence reviews opened when a watched input changes its target")]
    Drift(drift::DriftArgs),
    #[command(about = "Share project memory through git, with no cloud or keys")]
    #[command(subcommand)]
    Sync(sync::SyncCommand),
    #[command(about = "Export memory to other formats")]
    #[command(subcommand)]
    Export(sync::ExportCommand),
    #[command(
        about = "Pin this repo to a project with .saispace.toml (the name survives clones and renames)"
    )]
    Init {
        #[arg(help = "Project name (default: the folder)")]
        name: Option<String>,
    },
    #[command(about = "Create, list or delete rules")]
    #[command(subcommand)]
    Rule(rules::RuleCommand),
    #[command(about = "Show the rules, guides and links that apply to one or more files")]
    Context(rules::ContextArgs),
    #[command(
        about = "Show a symbol with its callers, tests, dependencies and lessons, a file's outline, or what your edits reach"
    )]
    Code(code::CodeArgs),
    #[command(about = "Persistent memory shared with the MCP server")]
    #[command(subcommand)]
    Memory(memory::MemoryCommand),
    #[command(about = "Import memory from other tools")]
    #[command(subcommand)]
    Import(ImportCommand),
    #[command(about = "Skills from .agents/skills for agents that do not read them on their own")]
    #[command(subcommand)]
    Skills(SkillsCommand),
    #[command(
        about = "Connect every agent found here, or the one you name: MCP server and memory hooks"
    )]
    Setup(setup::SetupArgs),
    #[command(about = "Measure memory quality and efficiency on deterministic fixtures")]
    Bench(bench::BenchArgs),
    #[command(
        about = "Errors that your agents hit again in another session, read from their own transcripts; writes nothing"
    )]
    Audit(audit::AuditArgs),
    #[command(about = "Try saispace on a throwaway database: search, error recall and checks")]
    Demo(demo::DemoArgs),
    #[command(about = "Turn recent commits into memories (opt-in, no model involved)")]
    #[command(subcommand)]
    Capture(capture::CaptureCommand),
    #[command(about = "Show the daily memory and learning KPIs")]
    Kpi(kpi::KpiArgs),
    #[command(
        about = "Upgrade sai and the MCP server to the latest release",
        visible_alias = "update"
    )]
    Upgrade(upgrade::UpgradeArgs),
    #[command(about = "Browse memories, history and status in the terminal (read-only)")]
    Tui(tui::TuiArgs),
}

#[derive(Subcommand)]
pub enum AnchorCommand {
    #[command(about = "Parse supported files and refresh the symbol index")]
    Index(anchor::IndexArgs),
    #[command(about = "Anchor a memory to a symbol present in the index")]
    Add(anchor::AddArgs),
    #[command(about = "Recompute every symbol-anchor verdict")]
    Refresh(anchor::RefreshArgs),
    #[command(about = "Explain why a memory is fresh, stale or orphaned")]
    Explain { memory_id: String },
    #[command(about = "List anchor verdicts")]
    Status { memory_id: Option<String> },
    #[command(about = "Resolve legacy file anchors to symbols when unambiguous")]
    Backfill,
}

#[derive(Subcommand)]
enum ImportCommand {
    #[command(
        about = "Import engram observations and sessions (same as `sai memory import-engram`)"
    )]
    Engram(memory::EngramImportArgs),
    #[command(
        about = "Import claude-mem observations and session summaries (same as `sai memory import-claude-mem`)"
    )]
    ClaudeMem(memory::ClaudeMemImportArgs),
    #[command(
        about = "Import corrections, resolved errors and summaries from Claude Code transcripts (same as `sai memory import-claude-code`)"
    )]
    ClaudeCode(memory::ClaudeCodeImportArgs),
}

#[derive(Subcommand)]
enum SkillsCommand {
    #[command(
        about = "Link .agents/skills into .claude/skills (Claude Code does not read .agents); never overwrites anything"
    )]
    Sync(skills::SyncArgs),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // `sai bench` owns throwaway databases and `sai audit` only reads: both
    // promise not to touch the real one, so they skip the cleanup below.
    let touches_real_db = !matches!(
        &cli.command,
        Command::Audit(_)
            | Command::Bench(_)
            | Command::Migrate(migrate::MigrateArgs { dry_run: true, .. })
    );
    let result = match cli.command {
        Command::Check(args) => rules::check(&args),
        Command::Link(cmd) => link::run(&cmd),
        Command::Learn(cmd) => learn::run(&cmd),
        Command::Lesson(cmd) => lesson::run(&cmd).map(|()| ExitCode::SUCCESS),
        Command::Migrate(args) => migrate::run(&args),
        Command::Anchor(cmd) => anchor::run(&cmd),
        Command::Drift(args) => drift::run(&args),
        Command::Doctor(args) => doctor::run(&args),
        Command::Upgrade(args) => upgrade::run(&args),
        Command::Sync(cmd) => sync::sync(&cmd).map(|()| ExitCode::SUCCESS),
        Command::Export(cmd) => sync::export(&cmd).map(|()| ExitCode::SUCCESS),
        Command::Init { name } => init::run(name.as_deref()).map(|()| ExitCode::SUCCESS),
        Command::Rule(cmd) => rules::rule(cmd).map(|()| ExitCode::SUCCESS),
        Command::Context(args) => rules::context(&args).map(|()| ExitCode::SUCCESS),
        Command::Code(args) => code::run(&args),
        Command::Memory(cmd) => memory::run(cmd).map(|()| ExitCode::SUCCESS),
        Command::Import(ImportCommand::Engram(args)) => {
            memory::run(memory::MemoryCommand::ImportEngram(args)).map(|()| ExitCode::SUCCESS)
        }
        Command::Import(ImportCommand::ClaudeMem(args)) => {
            memory::run(memory::MemoryCommand::ImportClaudeMem(args)).map(|()| ExitCode::SUCCESS)
        }
        Command::Import(ImportCommand::ClaudeCode(args)) => {
            memory::run(memory::MemoryCommand::ImportClaudeCode(args)).map(|()| ExitCode::SUCCESS)
        }
        Command::Skills(SkillsCommand::Sync(args)) => skills::run(&args),
        Command::Setup(args) => setup::run(&args),
        Command::Bench(args) => bench::run(&args),
        Command::Audit(args) => audit::run(&args).map(|()| ExitCode::SUCCESS),
        Command::Demo(args) => demo::run(&args).map(|()| ExitCode::SUCCESS),
        Command::Capture(cmd) => capture::run(&cmd).map(|()| ExitCode::SUCCESS),
        Command::Kpi(args) => kpi::run(&args).map(|()| ExitCode::SUCCESS),
        Command::Tui(args) => tui::run(&args).map(|()| ExitCode::SUCCESS),
    };
    // A hook or an agent runs `sai` many times a day, and every start rebuilds
    // the WAL index by scanning the file: keep it small after the command.
    if touches_real_db
        && let Ok(path) = saispace_core::default_db_path()
        && saispace_core::db::wal_size(&path) > 1_000_000
        && let Ok(runtime) = tokio::runtime::Builder::new_current_thread().build()
    {
        runtime.block_on(saispace_core::db::truncate_wal(&path));
    }
    match result {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}
