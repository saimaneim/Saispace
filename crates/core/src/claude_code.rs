//! Where Claude Code keeps what saispace adds to it: the hooks in its
//! settings, the plugin that brings its own, and the user's MCP servers.

use crate::mcp_clients::SERVER_NAME;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

fn custom_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

#[must_use]
pub fn config_dir(home: &Path) -> PathBuf {
    custom_dir().unwrap_or_else(|| home.join(".claude"))
}

/// The file with the user-scope MCP servers. Claude Code rewrites it all the
/// time: only its own `claude mcp` command should change it.
#[must_use]
pub fn state_file(home: &Path) -> PathBuf {
    custom_dir()
        .unwrap_or_else(|| home.to_path_buf())
        .join(".claude.json")
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// Whether the saispace plugin is on: it brings the hooks and the MCP server.
#[must_use]
pub fn has_plugin(home: &Path) -> bool {
    read_json(&config_dir(home).join("settings.json"))
        .as_ref()
        .and_then(|settings| settings.get("enabledPlugins")?.as_object())
        .is_some_and(|plugins| {
            plugins
                .iter()
                .any(|(name, on)| name.starts_with("saispace@") && on.as_bool() == Some(true))
        })
}

/// Whether Claude Code keeps notes of its own, as it does unless its user
/// settings say otherwise.
#[must_use]
pub fn own_memory_is_on(home: &Path) -> bool {
    read_json(&config_dir(home).join("settings.json"))
        .and_then(|settings| settings.get("autoMemoryEnabled")?.as_bool())
        .unwrap_or(true)
}

#[must_use]
pub fn has_hooks(home: &Path) -> bool {
    fs::read_to_string(config_dir(home).join("settings.json"))
        .is_ok_and(|text| text.contains("sai memory context"))
}

/// The command of the user-scope saispace server, when there is one.
#[must_use]
pub fn server_command(home: &Path) -> Option<String> {
    read_json(&state_file(home))?
        .get("mcpServers")?
        .get(SERVER_NAME)?
        .get("command")?
        .as_str()
        .map(str::to_string)
}
