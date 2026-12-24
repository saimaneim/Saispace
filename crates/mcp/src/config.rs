use saispace_core::paths::detect_agent_name;
use saispace_core::{CoreError, default_db_path};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Config {
    pub db_path: PathBuf,
    pub agent_name: String,
}

impl Config {
    /// # Errors
    ///
    /// Returns an error if the database path cannot be resolved.
    pub fn from_env() -> Result<Self, CoreError> {
        // Skips a blank variable and knows the agents that only mark themselves.
        let agent_name = detect_agent_name("mcp-agent");
        Ok(Self {
            db_path: default_db_path()?,
            agent_name,
        })
    }
}
