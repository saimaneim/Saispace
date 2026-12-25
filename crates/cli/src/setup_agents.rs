//! `sai setup [agent]`: everything saispace adds to an agent, its MCP server
//! and its memory hooks, in one command that can be repeated and undone.

use crate::setup::{self, json_step, read_settings_object};
use crate::setup_mcp::{self, Client};
use crate::setup_plan::{Step, describe, execute, find_on_path, pretty, print_dry_run};
use crate::{CliError, CliResult};
use saispace_core::claude_code;
use saispace_core::doctor::Check;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

const CLAUDE: &str = "claude";

#[derive(Clone, Copy)]
pub(crate) enum Agent {
    ClaudeCode,
    OpenCode { force: bool },
    Client(Client),
}

/// What an agent gets. Each part is planned after the one before it was
/// written: in some agents both live in one file.
#[derive(Clone, Copy)]
pub(crate) enum Part {
    Hooks,
    Server,
    /// The memory that Claude Code keeps by itself, on or off.
    OwnMemory(OwnMemory),
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum OwnMemory {
    On,
    Off,
}

pub(crate) const EVERYTHING: &[Part] = &[Part::Hooks, Part::Server];

type HooksPlan = fn(&Path) -> CliResult<Vec<Step>>;

impl Agent {
    fn installed(home: &Path) -> Vec<Self> {
        [Self::ClaudeCode, Self::OpenCode { force: false }]
            .into_iter()
            .chain(Client::ALL.into_iter().map(Self::Client))
            .filter(|agent| agent.is_installed(home))
            .collect()
    }

    fn is_installed(self, home: &Path) -> bool {
        match self {
            Self::ClaudeCode => claude_code::config_dir(home).is_dir(),
            Self::OpenCode { .. } => setup::opencode_dir(home).is_dir(),
            Self::Client(client) => client.install_dir(home).is_dir(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::OpenCode { .. } => "OpenCode",
            Self::Client(client) => client.label(),
        }
    }

    /// The name that `sai setup` takes.
    fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => CLAUDE,
            Self::OpenCode { .. } => "opencode",
            Self::Client(client) => client.agent_name(),
        }
    }

    /// Whether it has hooks of saispace that `sai setup` would still change.
    /// The plugin of Claude Code updates its own.
    fn has_earlier_hooks(self, home: &Path) -> bool {
        if matches!(self, Self::ClaudeCode) && claude_code::has_plugin(home) {
            return false;
        }
        let changes = |remove| {
            self.plan(Part::Hooks, home, remove)
                .is_ok_and(|steps| !steps.is_empty())
        };
        changes(true) && changes(false)
    }

    fn plan(self, part: Part, home: &Path, remove: bool) -> CliResult<Vec<Step>> {
        match (self, part) {
            (Self::ClaudeCode, Part::Hooks) => {
                let config = claude_code::config_dir(home);
                if remove || claude_code::has_plugin(home) {
                    setup::plan_uninstall_claude(&config)
                } else {
                    setup::plan_install_claude(&config)
                }
            }
            (Self::ClaudeCode, Part::Server) => Ok(plan_claude_server(
                home,
                remove || claude_code::has_plugin(home),
            )),
            (Self::ClaudeCode, Part::OwnMemory(wanted)) => {
                setup::plan_own_memory(&claude_code::config_dir(home), wanted == OwnMemory::On)
            }
            (_, Part::OwnMemory(_)) => Ok(Vec::new()),
            (Self::OpenCode { force }, Part::Hooks) => {
                let config = setup::opencode_dir(home);
                if remove {
                    Ok(setup::plan_uninstall(&config).1)
                } else {
                    Ok(setup::plan_install(&config, force)?.1)
                }
            }
            (Self::OpenCode { .. }, Part::Server) => {
                plan_opencode_server(&setup::opencode_dir(home), remove)
            }
            (Self::Client(client), Part::Server) => plan_client_server(client, home, remove),
            (Self::Client(Client::Hermes), Part::Hooks) => {
                plan_hermes_hooks(&Client::Hermes.config_path(home), remove)
            }
            (Self::Client(client), Part::Hooks) => {
                let Some((install, uninstall)) = hooks_of(client) else {
                    return Ok(Vec::new());
                };
                let plan = if remove { uninstall } else { install };
                plan(&client.install_dir(home))
            }
        }
    }

    /// What the user has to know, or do, that sai cannot do for them.
    fn notes(self, home: &Path, removed: bool) -> Vec<String> {
        let mut notes = self.state_notes(home, removed);
        if matches!(self, Self::ClaudeCode) {
            notes.extend(own_memory_note(home, removed));
        }
        notes
    }

    fn state_notes(self, home: &Path, removed: bool) -> Vec<String> {
        match self {
            Self::ClaudeCode if removed && claude_code::has_plugin(home) => vec![
                "the saispace plugin is still on: `claude plugin uninstall saispace`".to_string(),
            ],
            _ if removed => Vec::new(),
            Self::ClaudeCode if claude_code::has_plugin(home) => vec![
                "the saispace plugin is on and already brings the hooks and the MCP server"
                    .to_string(),
            ],
            Self::ClaudeCode if claude_code::server_command(home).is_none() => vec![format!(
                "`{CLAUDE}` is not on the PATH, so the MCP server is not registered: run `{CLAUDE} {}`",
                add_server_args(&setup_mcp::server_command()).join(" ")
            )],
            Self::OpenCode { .. } => outdated_opencode()
                .map(|version| {
                    format!(
                        "the memory index, lessons and guards need OpenCode 2.4 or later, and this is {version}: until you update it, only the MCP server works"
                    )
                })
                .into_iter()
                .collect(),
            Self::Client(Client::Codex) => {
                vec!["Codex runs the new hooks after you trust them in /hooks".to_string()]
            }
            _ => Vec::new(),
        }
    }
}

/// Both memories cost tokens in every call, and whoever takes saispace out
/// after turning the other one off would be left with none.
fn own_memory_note(home: &Path, removed: bool) -> Option<String> {
    match (removed, claude_code::own_memory_is_on(home)) {
        (false, true) => Some(
            "Claude's own memory is also on, so you pay for both. `sai setup claude --own-memory off` turns it off: cheaper, but Claude no longer reads or writes its own notes (they stay on disk)"
                .to_string(),
        ),
        (true, false) => Some(
            "Claude's own memory is off: `sai setup claude --uninstall --own-memory on` turns it on again"
                .to_string(),
        ),
        _ => None,
    }
}

/// The agents whose hooks an earlier version of saispace wrote: an upgrade
/// changes the programs, not the settings of each agent.
pub(crate) fn earlier_hooks(home: &Path) -> Vec<Check> {
    Agent::installed(home)
        .into_iter()
        .filter(|agent| agent.has_earlier_hooks(home))
        .map(|agent| Check {
            name: format!("{} hooks", agent.label()),
            ok: false,
            detail: format!(
                "of an earlier version, so they miss some calls: run sai setup {}",
                agent.name()
            ),
        })
        .collect()
}

/// The version of an `OpenCode` that cannot load the plugin, which is written
/// for the plugin API of 2.4.
fn outdated_opencode() -> Option<String> {
    let output = Command::new(find_on_path("opencode")?)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let version = text
        .split_whitespace()
        .last()?
        .trim_start_matches('v')
        .to_string();
    let mut numbers = version.split('.').map(str::parse::<u32>);
    let (Some(Ok(major)), Some(Ok(minor))) = (numbers.next(), numbers.next()) else {
        return None;
    };
    ((major, minor) < (2, 4)).then_some(version)
}

fn hooks_of(client: Client) -> Option<(HooksPlan, HooksPlan)> {
    Some(match client {
        Client::Cursor => (setup::plan_install_cursor, setup::plan_uninstall_cursor),
        Client::Codex => (setup::plan_install_codex, setup::plan_uninstall_codex),
        Client::GeminiCli => (setup::plan_install_gemini, setup::plan_uninstall_gemini),
        Client::QwenCode => (setup::plan_install_qwen, setup::plan_uninstall_qwen),
        Client::Antigravity => (
            setup::plan_install_antigravity,
            setup::plan_uninstall_antigravity,
        ),
        _ => return None,
    })
}

fn plan_client_server(client: Client, home: &Path, remove: bool) -> CliResult<Vec<Step>> {
    let path = client.config_path(home);
    if remove {
        setup_mcp::plan_uninstall(client, &path)
    } else {
        setup_mcp::plan_install(client, &path, &setup_mcp::server_command())
    }
}

/// Hermes runs its hooks from a plugin, which its own config switches on.
fn plan_hermes_hooks(config: &Path, remove: bool) -> CliResult<Vec<Step>> {
    let plugin = config.with_file_name("plugins").join("saispace");
    let mut steps = setup::plan_hermes_plugin(&plugin, remove)?;
    steps.extend(setup::plan_hermes_plugin_switch(config, !remove)?);
    Ok(steps)
}

fn add_server_args(command: &str) -> [&str; 7] {
    ["mcp", "add", "--scope", "user", "saispace", "--", command]
}

/// Registers the server through `claude mcp`: Claude Code keeps rewriting the
/// file that holds it. A server that still starts is left as the user has it.
fn plan_claude_server(home: &Path, remove: bool) -> Vec<Step> {
    if find_on_path(CLAUDE).is_none() {
        return Vec::new();
    }
    let state = claude_code::state_file(home);
    let current = claude_code::server_command(home);
    let starts = |command: &String| Path::new(command).is_file() || find_on_path(command).is_some();
    let mut steps = Vec::new();
    if current
        .as_ref()
        .is_some_and(|command| remove || !starts(command))
    {
        let args = ["mcp", "remove", "saispace", "--scope", "user"];
        steps.push(Step::run(&state, CLAUDE, &args));
    }
    if !remove && !current.as_ref().is_some_and(starts) {
        let command = setup_mcp::server_command();
        steps.push(Step::run(&state, CLAUDE, &add_server_args(&command)));
    }
    steps
}

/// `OpenCode` 2 keeps its servers under `mcp.servers`; version 1 put them
/// directly under `mcp`, and a config that still does keeps that shape.
fn plan_opencode_server(config: &Path, remove: bool) -> CliResult<Vec<Step>> {
    let files = ["opencode.json", "opencode.jsonc"].map(|name| config.join(name));
    let mut target = None;
    for path in files.iter().filter(|path| path.is_file()) {
        let root = read_settings_object(path)?;
        let found = ["/mcp/servers/saispace", "/mcp/saispace"]
            .iter()
            .any(|key| root.pointer(key).is_some());
        if found || target.is_none() {
            target = Some((path, root, found));
        }
        if found {
            break;
        }
    }
    let (path, mut root, found) =
        target.unwrap_or_else(|| (&files[0], Value::Object(Map::new()), false));
    if found != remove {
        return Ok(Vec::new());
    }
    let not_an_object =
        || CliError::Usage(format!("`mcp` in {} must be a JSON object", path.display()));
    let object = root.as_object_mut().ok_or_else(not_an_object)?;
    let mcp = object
        .entry("mcp")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(not_an_object)?;
    let is_version_1 = !mcp.is_empty() && !mcp.contains_key("servers");
    let (servers, key) = if is_version_1 {
        (&mut *mcp, "mcp.saispace")
    } else {
        let servers = mcp
            .entry("servers")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(not_an_object)?;
        (servers, "mcp.servers.saispace")
    };
    let detail = if remove {
        servers.remove("saispace");
        if servers.is_empty() {
            mcp.remove("servers");
        }
        if mcp.is_empty() {
            object.remove("mcp");
        }
        format!("removes {key}")
    } else {
        let entry = json!({
            "type": "local",
            "command": [setup_mcp::server_command()],
            "environment": { "SAISPACE_AGENT_NAME": "opencode" },
        });
        servers.insert("saispace".to_string(), entry);
        format!("adds {key}")
    };
    Ok(vec![json_step(path, &root, detail)?])
}

/// Sets up (or clears) one agent and says what changed. Whether it changed.
fn apply(
    agent: Agent,
    parts: &[Part],
    home: &Path,
    remove: bool,
    dry_run: bool,
) -> CliResult<bool> {
    let label = agent.label();
    if dry_run {
        let mut steps = Vec::new();
        for &part in parts {
            steps.extend(agent.plan(part, home, remove)?);
        }
        print_dry_run(label, &steps, home);
        return Ok(false);
    }
    let mut changes = Vec::new();
    for &part in parts {
        let steps = agent.plan(part, home, remove)?;
        let lines = describe(&steps, home);
        execute(&steps)?;
        changes.extend(lines);
    }
    let state = match (remove, changes.is_empty()) {
        (false, false) => "connected",
        (false, true) => "already set up",
        (true, false) => "saispace removed",
        (true, true) => "was not connected",
    };
    crate::out!("{label}: {state}");
    for line in &changes {
        crate::out!("  {line}");
    }
    for note in agent.notes(home, remove) {
        crate::out!("  note: {note}");
    }
    Ok(!changes.is_empty())
}

fn print_next_steps(home: &Path, remove: bool) {
    if remove {
        if let Ok(db) = saispace_core::default_db_path().map(|db| pretty(&db, home)) {
            crate::out!("Your memories stay in {db}.");
        }
        return;
    }
    if find_on_path("sai").is_none() {
        crate::out!("`sai` is not on the PATH: the hooks do nothing until it is.");
    }
    if crate::setup_shell::is_worth_suggesting(home) {
        crate::out!(
            "zsh aborts an agent's command when a glob matches nothing: `sai setup shell` turns that off for agents only."
        );
    }
}

/// # Errors
///
/// Returns an error if a config file cannot be read, parsed or written.
pub(crate) fn run_one(
    agent: Agent,
    parts: &[Part],
    remove: bool,
    dry_run: bool,
) -> CliResult<ExitCode> {
    let home = setup::home_dir()?;
    if apply(agent, parts, &home, remove, dry_run)? {
        crate::out!("Restart {} to apply it.", agent.label());
    }
    if !dry_run {
        print_next_steps(&home, remove);
    }
    Ok(ExitCode::SUCCESS)
}

/// Every agent found on this machine. One that cannot be set up does not stop
/// the others.
///
/// # Errors
///
/// Returns an error if there is no home directory or no agent in it.
pub(crate) fn run_all(parts: &[Part], remove: bool, dry_run: bool) -> CliResult<ExitCode> {
    let home = setup::home_dir()?;
    let agents = Agent::installed(&home);
    if agents.is_empty() {
        return Err(CliError::Usage(
            "no agent found in this home: name one, as in `sai setup claude`".to_string(),
        ));
    }
    let mut changed = false;
    let mut failed = false;
    for agent in agents {
        match apply(agent, parts, &home, remove, dry_run) {
            Ok(applied) => changed |= applied,
            Err(err) => {
                failed = true;
                eprintln!("{}: {err}", agent.label());
            }
        }
    }
    if changed {
        crate::out!(
            "Restart the agents to apply it.{}",
            if remove {
                ""
            } else {
                " Check with `sai doctor`."
            }
        );
    }
    if !dry_run {
        print_next_steps(&home, remove);
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
