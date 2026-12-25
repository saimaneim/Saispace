//! The memories that the comparisons with more than two arms put side by side.

use std::io;
use std::path::Path;

use crate::lab::Lab;
use crate::rival::{NAMES, Rival};
use crate::tasks::Task;

/// One memory setup of Claude Code.
#[derive(Clone, Debug)]
pub struct Arm {
    pub name: String,
    saispace: bool,
    own_memory: bool,
    pub rival: Option<Rival>,
}

/// What needs nothing installed: name, saispace, Claude's own memory.
const BUILT_IN: [(&str, bool, bool); 4] = [
    ("none", false, false),
    ("claude-auto-memory", false, true),
    ("saispace", true, false),
    ("saispace+auto-memory", true, true),
];

impl Arm {
    /// A name of `BUILT_IN`, or another tool as `name=home`.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.contains('=') {
            let rival = Rival::parse(text)?;
            return Ok(Self {
                name: rival.name.clone(),
                saispace: false,
                own_memory: false,
                rival: Some(rival),
            });
        }
        BUILT_IN
            .iter()
            .find(|(name, ..)| *name == text)
            .map(|&(name, saispace, own_memory)| Self {
                name: name.to_string(),
                saispace,
                own_memory,
                rival: None,
            })
            .ok_or_else(|| {
                let known: Vec<_> = BUILT_IN.iter().map(|(name, ..)| *name).collect();
                format!(
                    "no arm is called {text}: {}, or {} with =<home>",
                    known.join(", "),
                    NAMES.join(", ")
                )
            })
    }

    pub fn built_in(names: &[&str]) -> Vec<Self> {
        names
            .iter()
            .map(|name| Self::parse(name).expect("a built-in arm"))
            .collect()
    }

    /// A copy of `task` with this memory, and in it the same lessons about
    /// something else that every other arm gets.
    pub fn lab<'a>(&self, task: &'a Task, programs: &Path) -> io::Result<Lab<'a>> {
        let mut lab = Lab::new(task, self.saispace, programs)?;
        lab.own_memory = self.own_memory;
        lab.rival.clone_from(&self.rival);
        lab.crowd()?;
        Ok(lab)
    }

    /// Whether the agent has to list tools of an MCP server.
    pub fn has_tools(&self) -> bool {
        self.saispace || self.rival.is_some()
    }
}

/// The rivals of `arms`.
pub fn rivals(arms: &[Arm]) -> impl Iterator<Item = &Rival> {
    arms.iter().filter_map(|arm| arm.rival.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_arm_is_built_in_or_a_tool_with_its_home() {
        let both = Arm::parse("saispace+auto-memory").expect("built in");
        assert!(both.saispace && both.own_memory && both.has_tools());
        let none = Arm::parse("none").expect("built in");
        assert!(!none.has_tools() && none.rival.is_none());
        let wrong = Arm::parse("mem0").expect_err("unknown");
        assert!(
            wrong.contains("claude-auto-memory") && wrong.contains("engram-core"),
            "{wrong}"
        );
        assert!(Arm::parse("engram=/nowhere").is_err());
    }
}
