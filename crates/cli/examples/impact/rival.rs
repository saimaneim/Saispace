//! Another memory tool in the arm without saispace, as its own installer
//! leaves it. `rival.sh` holds the box it runs in and how it is installed.

use std::collections::BTreeSet;
use std::io;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use serde::Deserialize;
use serde_json::json;

use crate::lab::{Lab, other_memories};

const BOX: &str = include_str!("rival.sh");

#[derive(Clone, Debug)]
pub struct Rival {
    pub name: String,
    /// Where `rival.sh install` put it.
    home: PathBuf,
}

/// Tools that `rival.sh` knows how to put in a box.
pub const NAMES: [&str; 3] = ["engram", CORE, "claude-mem"];
/// Engram with its own six-tool profile instead of the 23 tools of its setup.
const CORE: &str = "engram-core";

/// What the tool spent by itself, and how many memories it holds.
#[derive(Default)]
pub struct Measure {
    pub usd: f64,
    pub tokens: u64,
    pub memories: usize,
}

#[derive(Deserialize)]
struct Spent {
    usd: f64,
    tokens: u64,
}

/// Ports of this evaluation. The system may give the same one twice, because
/// nobody holds it until the server in the box starts.
static GIVEN: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());

/// Both tools leave a server in the box, and the boxes share the network: a
/// port that nobody has, and that no other box was given.
fn free_port() -> io::Result<u16> {
    let mut given = GIVEN
        .lock()
        .map_err(|_| io::Error::other("a run crashed"))?;
    for _ in 0..100 {
        let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
        if given.insert(port) {
            return Ok(port);
        }
    }
    Err(io::Error::other("no port is left for another box"))
}

fn engram_help() -> String {
    let asked = Command::new("engram")
        .arg("--help")
        .stdin(Stdio::null())
        .output();
    let Ok(said) = asked else {
        return String::new();
    };
    String::from_utf8_lossy(&[said.stdout, said.stderr].concat()).into_owned()
}

fn has_core_profile(help: &str) -> bool {
    help.contains("ENGRAM_PROFILE=core")
}

impl Rival {
    /// Where its own installer left it.
    pub fn home(&self) -> &std::path::Path {
        &self.home
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let (name, home) = text.split_once('=').ok_or("write it as name=home")?;
        if !NAMES.contains(&name) {
            return Err(format!("no rival is called {name}"));
        }
        if name == CORE && !has_core_profile(&engram_help()) {
            return Err("this engram has no core profile: 3.9.0 has it".to_string());
        }
        let home = PathBuf::from(home);
        if !home.join(".claude/settings.json").is_file() {
            return Err(format!(
                "{name} is not installed in {}: rival.sh install",
                home.display()
            ));
        }
        Ok(Self {
            name: name.to_string(),
            home: home.canonicalize().map_err(|error| error.to_string())?,
        })
    }

    /// The tools of its MCP server, which the agent may use without asking.
    pub fn tools(&self) -> &'static str {
        match self.name.as_str() {
            "engram" | CORE => "mcp__engram,mcp__plugin_engram_engram",
            _ => "mcp__plugin_claude-mem_mcp-search",
        }
    }

    pub fn command(&self, lab: &Lab, action: &str) -> io::Result<Command> {
        let script = lab.root().join("rival.sh");
        std::fs::write(&script, BOX)?;
        let port = free_port()?;
        let mut command = Command::new("sh");
        command
            .arg(script)
            .args(["box", &self.name])
            .args([self.home.as_path(), lab.root()])
            .args([&port.to_string(), action]);
        Ok(command)
    }

    /// The same lessons about something else that the other memories start with.
    pub fn seed(&self, lab: &Lab) -> io::Result<usize> {
        let seeds = lab.root().join("seeds");
        std::fs::create_dir_all(&seeds)?;
        let others = other_memories()?;
        for memory in &others {
            std::fs::write(
                seeds.join(format!("{}.json", memory.key)),
                json!({
                    "kind": memory.kind,
                    "title": memory.title,
                    "content": memory.content,
                })
                .to_string(),
            )?;
        }
        let seeded = self.command(lab, "seed")?.stdin(Stdio::null()).output()?;
        let held = Self::measured(lab, "after")?.memories;
        if seeded.status.success() && held == others.len() {
            Ok(held)
        } else {
            Err(io::Error::other(format!(
                "{} holds {held} of {} memories: {}",
                self.name,
                others.len(),
                String::from_utf8_lossy(&seeded.stderr)
            )))
        }
    }

    /// `before` or `after` the last session in the box.
    pub fn measured(lab: &Lab, moment: &str) -> io::Result<Measure> {
        let text = std::fs::read_to_string(lab.root().join(moment))?;
        let mut lines = text.lines();
        let spent: Spent = serde_json::from_str(lines.next().unwrap_or_default())?;
        Ok(Measure {
            usd: spent.usd,
            tokens: spent.tokens,
            memories: lines
                .next()
                .and_then(|count| count.trim().parse().ok())
                .ok_or_else(|| io::Error::other("the rival did not say what it holds"))?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_core_profile_is_told_from_the_help_of_engram() {
        assert!(has_core_profile(
            "Core: --tools=core (6 tools) or ENGRAM_PROFILE=core for the host"
        ));
        assert!(!has_core_profile(
            "Profiles: agent (23 tools), admin (6 tools), all (default, 27)"
        ));
        assert!(Rival::parse("engram").is_err());
        assert!(Rival::parse("mem0=/tmp").is_err());
    }

    #[test]
    fn no_two_boxes_get_the_same_port() {
        let boxes: Vec<_> = (0..8)
            .map(|_| {
                std::thread::spawn(|| (0..100).map(|_| free_port()).collect::<Result<Vec<_>, _>>())
            })
            .collect();
        let mut ports = Vec::new();
        for thread in boxes {
            ports.extend(thread.join().expect("thread").expect("a port"));
        }
        let given: BTreeSet<_> = ports.iter().collect();
        assert_eq!(given.len(), ports.len());
    }
}
