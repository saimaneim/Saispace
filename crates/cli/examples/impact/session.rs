//! What an agent reports of one session, and what a task records of both.

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone)]
pub struct Session {
    /// Commands a hook did not let run.
    pub stopped: Vec<String>,
    /// Every token the model read or wrote, cached or not.
    pub tokens: u64,
    pub seconds: f64,
    pub usd: f64,
}

/// One repetition of a task in one arm; a line of the results file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Record {
    pub agent: String,
    pub task: String,
    pub repetition: usize,
    pub with_saispace: bool,
    /// Whether the last session made the known mistake.
    pub mistake: bool,
    pub done: bool,
    /// Whether the memory held anything when the last session started.
    pub remembered: bool,
    pub wrong_blocks: usize,
    pub tokens: u64,
    pub seconds: f64,
    pub usd: f64,
}
