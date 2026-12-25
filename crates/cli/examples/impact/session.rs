//! What an agent reports of one session, and what a task records of both.

use serde::{Deserialize, Serialize};

use crate::provenance::Provenance;

/// What the model gets before it has done anything.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opening {
    /// Tools of the MCP servers, as the agent lists them.
    pub mcp_tools: usize,
    /// Servers that were not connected when it listed them.
    pub not_connected: Vec<String>,
    /// Tokens of the first call, by how they were billed.
    pub input_tokens: u64,
    pub cache_creation_tokens: u64,
    pub cache_read_tokens: u64,
}

impl Opening {
    /// What the first call reads. How much of it was in the cache depends on
    /// what ran before, in this session or another.
    pub fn tokens(&self) -> u64 {
        self.input_tokens + self.cache_creation_tokens + self.cache_read_tokens
    }
}

#[derive(Debug, Default, Clone)]
pub struct Session {
    /// Commands a hook did not let run.
    pub stopped: Vec<String>,
    /// Every token the model read or wrote, cached or not.
    pub tokens: u64,
    pub seconds: f64,
    pub usd: f64,
    pub opening: Opening,
    /// What a memory tool spent on models by itself, counted above too.
    pub background_tokens: u64,
    pub background_usd: f64,
}

impl Session {
    /// The opening stays that of the first one.
    pub fn add(&mut self, other: Self) {
        self.background_tokens += other.background_tokens;
        self.background_usd += other.background_usd;
        self.stopped.extend(other.stopped);
        self.tokens += other.tokens;
        self.seconds += other.seconds;
        self.usd += other.usd;
    }
}

/// One repetition of a task in one arm; a line of the results file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Record {
    pub agent: String,
    pub task: String,
    pub repetition: usize,
    pub with_saispace: bool,
    /// What is compared, when it is not a new session of the same agent
    /// against its own memory or none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub setting: String,
    /// Whether the last session made the known mistake.
    pub mistake: bool,
    pub done: bool,
    /// Whether the memory held anything when the last session started.
    pub remembered: bool,
    pub wrong_blocks: usize,
    pub tokens: u64,
    pub seconds: f64,
    pub usd: f64,
    /// Missing in results from before December 25, 2026.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
}
