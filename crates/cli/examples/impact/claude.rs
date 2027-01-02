//! Claude Code as the agent, with the plugin's hooks and MCP server or with
//! nothing. The user's settings are off in both arms, its own memory is on only
//! where the lab says so, and its shell only writes inside the lab, without network.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::lab::{Lab, plugin_hooks};
use crate::rival::Rival;
use crate::session::{Opening, Session};

const TURN_LIMIT: Duration = Duration::from_mins(5);
const TOOLS: &str = "Bash,Read,Write,Edit,Glob,Grep";
/// Summarizes the conversation and goes on with the summary alone.
pub const COMPACT: &str = "/compact";

/// Opens the reason of every command a guard stops.
const STOPPED: &str = "saispace guard:";

/// Ends the program also when the session fails halfway.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `log` gets every event, to read later why a session went as it did.
pub fn run(
    lab: &Lab,
    prompts: &[&str],
    model: &str,
    max_usd: f64,
    log: impl Write,
) -> io::Result<Session> {
    watch(lab, prompts, model, max_usd, log, |_| Ok(()))
}

/// The same, and `see` gets each event while the agent goes on.
pub fn watch(
    lab: &Lab,
    prompts: &[&str],
    model: &str,
    max_usd: f64,
    mut log: impl Write,
    mut see: impl FnMut(&Value) -> io::Result<()>,
) -> io::Result<Session> {
    let started = Instant::now();
    let (mut program, tools) = if let Some(rival) = &lab.rival {
        // Its plugin and its server are in the settings of the box.
        let mut program = rival.command(lab.root(), "claude")?;
        program.args(["--setting-sources", "user"]);
        (program, rival.tools())
    } else {
        let mut program = lab.command("claude");
        program
            .args(["--setting-sources", "", "--strict-mcp-config"])
            .args(["--mcp-config", &servers(lab).to_string()]);
        (program, "mcp__saispace")
    };
    let mut claude = Running(
        program
            .args(["-p", "--model", model])
            .args(["--settings", &settings(lab)?.to_string()])
            .args(["--tools", TOOLS])
            .args(["--allowedTools", &format!("{TOOLS},{tools}")])
            .args(["--no-session-persistence", "--verbose"])
            .args(["--max-budget-usd", &format!("{max_usd:.2}")])
            .args(["--input-format", "stream-json"])
            .args(["--output-format", "stream-json"])
            .env(
                "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
                if lab.own_memory { "0" } else { "1" },
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut stdin = claude.0.stdin.take().expect("stdin is piped");
    let events = events(claude.0.stdout.take().expect("stdout is piped"));
    let mut session = Session::default();
    let mut commands = HashMap::new();
    for (turn, prompt) in prompts.iter().enumerate() {
        if turn > 0 && prompts[turn - 1] == COMPACT {
            lab.start_over()?;
        }
        let message = json!({
            "type": "user",
            "message": { "role": "user", "content": prompt },
        });
        writeln!(stdin, "{message}")?;
        loop {
            let event = events
                .recv_timeout(TURN_LIMIT)
                .map_err(|_| io::Error::other("claude stopped answering"))?;
            writeln!(log, "{event}")?;
            see(&event)?;
            read_opening(&event, &mut session.opening);
            if event["type"] == "result" {
                finish_turn(&event, &mut session)?;
                break;
            }
            for part in event["message"]["content"].as_array().into_iter().flatten() {
                read_part(part, &mut commands, &mut session);
            }
        }
    }
    session.seconds = started.elapsed().as_secs_f64();
    if lab.rival.is_some() {
        drop(stdin);
        while events.recv_timeout(TURN_LIMIT).is_ok() {}
        let status = claude.0.wait()?;
        if !status.success() {
            let reason = std::fs::read_to_string(lab.root().join("observer-paused"))
                .ok()
                .filter(|text| !text.trim().is_empty())
                .unwrap_or_else(|| format!("rival exited with {status}"));
            return Err(io::Error::other(reason.trim().to_string()));
        }
        let before = Rival::measured(lab.root(), "before")?;
        let after = Rival::measured(lab.root(), "after")?;
        session.background_usd = after.usd - before.usd;
        session.background_tokens = after.tokens - before.tokens;
        session.usd += session.background_usd;
        session.tokens += session.background_tokens;
    }
    Ok(session)
}

fn events(stdout: impl io::Read + Send + 'static) -> Receiver<Value> {
    let (send, receive) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(event) = serde_json::from_str(&line)
                && send.send(event).is_err()
            {
                break;
            }
        }
    });
    receive
}

fn read_opening(event: &Value, opening: &mut Opening) {
    if opening.tokens() > 0 {
        return;
    }
    if event["type"] == "system" && event["subtype"] == "init" {
        let tools = event["tools"].as_array().into_iter().flatten();
        opening.mcp_tools = tools
            .filter_map(Value::as_str)
            .filter(|tool| tool.starts_with("mcp__"))
            .count();
        let servers = event["mcp_servers"].as_array().into_iter().flatten();
        opening.not_connected = servers
            .filter(|server| server["status"] != "connected")
            .filter_map(|server| server["name"].as_str().map(str::to_string))
            .collect();
    } else if event["type"] == "assistant" {
        let usage = &event["message"]["usage"];
        let tokens = |kind: &str| usage[kind].as_u64().unwrap_or_default();
        opening.input_tokens = tokens("input_tokens");
        opening.cache_creation_tokens = tokens("cache_creation_input_tokens");
        opening.cache_read_tokens = tokens("cache_read_input_tokens");
    }
}

fn read_part(part: &Value, commands: &mut HashMap<String, String>, session: &mut Session) {
    let id = |field: &str| part[field].as_str().unwrap_or_default().to_string();
    if part["type"] == "tool_use" && part["name"] == "Bash" {
        let command = part["input"]["command"].as_str().unwrap_or_default();
        commands.insert(id("id"), command.to_string());
    } else if part["type"] == "tool_result"
        && part["is_error"] == true
        && let Some(command) = commands.get(&id("tool_use_id"))
        && part["content"].to_string().contains(STOPPED)
    {
        session.stopped.push(command.clone());
    }
}

/// The totals of a result cover the session so far, not only its turn.
fn finish_turn(result: &Value, session: &mut Session) -> io::Result<()> {
    if result["is_error"] == true {
        return Err(io::Error::other(format!("claude: {result}")));
    }
    session.usd = result["total_cost_usd"].as_f64().unwrap_or_default();
    session.tokens = result["modelUsage"]
        .as_object()
        .into_iter()
        .flat_map(|models| models.values())
        .flat_map(|usage| {
            [
                "inputTokens",
                "outputTokens",
                "cacheReadInputTokens",
                "cacheCreationInputTokens",
            ]
            .map(|kind| usage[kind].as_u64().unwrap_or_default())
        })
        .sum();
    Ok(())
}

fn servers(lab: &Lab) -> Value {
    if lab.remembers {
        json!({ "mcpServers": { "saispace": {
            "command": lab.programs().join("saispace-mcp"),
            "args": [],
        } } })
    } else {
        json!({ "mcpServers": {} })
    }
}

fn settings(lab: &Lab) -> io::Result<Value> {
    let hooks = if lab.remembers {
        plugin_hooks()?
    } else {
        json!({})
    };
    let mut settings = json!({
        "hooks": hooks,
        "sandbox": {
            "enabled": true,
            "failIfUnavailable": true,
            "autoAllowBashIfSandboxed": true,
            "allowUnsandboxedCommands": false,
            "filesystem": { "allowWrite": [lab.root()] },
        },
    });
    if lab.own_memory {
        std::fs::create_dir_all(lab.notes())?;
        settings["autoMemoryEnabled"] = json!(true);
        settings["autoMemoryDirectory"] = json!(lab.notes());
    }
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_opening_is_that_of_the_first_call() {
        let mut opening = Opening::default();
        for event in [
            json!({ "type": "system", "subtype": "init",
                "tools": ["Bash", "mcp__saispace__save_memory", "mcp__saispace__get_memory"],
                "mcp_servers": [{ "name": "saispace", "status": "connected" },
                    { "name": "slow", "status": "pending" }] }),
            json!({ "type": "assistant", "message": { "usage": { "input_tokens": 2,
                "cache_creation_input_tokens": 100, "cache_read_input_tokens": 30 } } }),
            json!({ "type": "system", "subtype": "init", "tools": [], "mcp_servers": [] }),
            json!({ "type": "assistant", "message": { "usage": { "input_tokens": 9 } } }),
        ] {
            read_opening(&event, &mut opening);
        }
        assert_eq!(opening.mcp_tools, 2);
        assert_eq!(opening.not_connected, ["slow"]);
        assert_eq!(opening.tokens(), 132);
    }
}
