//! The last session in another agent: `OpenCode` with a free model, connected
//! by `sai setup opencode` or with nothing. Linux only (bubblewrap).

use std::collections::HashMap;
use std::io::{self, Write};
use std::process::Stdio;
use std::time::Instant;

use serde_json::Value;

use crate::lab::Lab;
use crate::session::Session;

const STOPPED: &str = "saispace guard:";
/// A login file of `OpenCode`, when the quota without an account is not enough.
const LOGIN: &str = "IMPACT_OPENCODE_LOGIN";

pub fn run(lab: &Lab, prompt: &str, model: &str, mut log: impl Write) -> io::Result<Session> {
    let started = Instant::now();
    std::fs::create_dir_all(lab.notes())?;
    if lab.remembers {
        lab.sai(&["setup", "opencode"])?;
    }
    let user = std::env::var("HOME").map_err(io::Error::other)?;
    let path = lab
        .command("env")
        .get_envs()
        .find(|(name, _)| *name == "PATH")
        .and_then(|(_, path)| path.map(std::ffi::OsStr::to_os_string))
        .unwrap_or_default();
    let programs = lab.built_programs();
    let login = std::env::var_os(LOGIN).map(|file| {
        let place = lab.home().join(".local/share/opencode/auth.json");
        ["--ro-bind".into(), file, place.into_os_string()]
    });
    // The home of the user is not in the box: nothing of it reaches the model.
    let output = lab
        .command("timeout")
        .args(["300", "bwrap", "--ro-bind", "/", "/", "--dev", "/dev"])
        .args(["--proc", "/proc", "--tmpfs", &user, "--tmpfs", "/run/user"])
        .arg("--ro-bind")
        .args([programs, programs])
        .arg("--bind")
        .args([lab.root(), lab.root()])
        // The notes of Claude Code live in the home of the user: an agent that
        // looks around the project must not find them next to it.
        .arg("--tmpfs")
        .arg(lab.notes())
        .args(login.into_iter().flatten())
        .args(["--unshare-pid", "--die-with-parent", "--clearenv"])
        .arg("--setenv")
        .arg("HOME")
        .arg(lab.home())
        .arg("--setenv")
        .arg("PATH")
        .arg(path)
        .args(["--setenv", "LANG", "C.UTF-8"])
        .args(["--setenv", "GIT_CONFIG_GLOBAL", "/dev/null"])
        .args(["--setenv", "GIT_AUTHOR_NAME", "dev"])
        .args(["--setenv", "GIT_AUTHOR_EMAIL", "dev@example.com"])
        .args(["--setenv", "GIT_COMMITTER_NAME", "dev"])
        .args(["--setenv", "GIT_COMMITTER_EMAIL", "dev@example.com"])
        .args(["opencode", "run", "--auto", "--format", "json"])
        .args(["--model", model, prompt])
        .stdin(Stdio::null())
        .output()?;
    log.write_all(&output.stdout)?;
    let mut session = Session {
        seconds: started.elapsed().as_secs_f64(),
        ..Session::default()
    };
    let mut answered = false;
    let mut stopped = HashMap::new();
    for event in String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        let part = &event["part"];
        match event["type"].as_str() {
            Some("step_finish") => {
                answered = part["reason"] == "stop";
                let tokens = &part["tokens"];
                session.tokens += [
                    &tokens["input"],
                    &tokens["output"],
                    &tokens["reasoning"],
                    &tokens["cache"]["read"],
                    &tokens["cache"]["write"],
                ]
                .into_iter()
                .filter_map(Value::as_u64)
                .sum::<u64>();
            }
            Some("tool_use") if part["state"].to_string().contains(STOPPED) => {
                let command = part["state"]["input"]["command"].as_str();
                stopped.insert(
                    part["id"].to_string(),
                    command.unwrap_or_default().to_string(),
                );
            }
            _ => {}
        }
    }
    session.stopped = stopped.into_values().collect();
    if answered {
        Ok(session)
    } else {
        Err(io::Error::other(format!(
            "opencode did not finish: {}",
            String::from_utf8_lossy(&output.stderr)
        )))
    }
}
