//! Agents that take saispace through their own MCP config file: where that
//! file lives, which key holds the servers and what an entry looks like.
//! `sai setup <client>` writes it and `sai doctor` checks it.

use std::path::{Path, PathBuf};

/// Name the server uses in every client's config.
pub const SERVER_NAME: &str = "saispace";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpClient {
    Cursor,
    Vscode,
    Codex,
    GeminiCli,
    Antigravity,
    ClaudeDesktop,
    Zed,
    QwenCode,
    Kiro,
    Hermes,
}

/// How a client spells the server's transport, when it asks for one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Implicit,
    Stdio,
}

/// The file format the client's config uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    Json,
    /// Codex: a `[mcp_servers.<name>]` table in `config.toml`.
    Toml,
    /// Hermes: an `mcp_servers` mapping in `config.yaml`.
    YamlMap,
}

impl McpClient {
    pub const ALL: [Self; 10] = [
        Self::Cursor,
        Self::Vscode,
        Self::Codex,
        Self::GeminiCli,
        Self::Antigravity,
        Self::ClaudeDesktop,
        Self::Zed,
        Self::QwenCode,
        Self::Kiro,
        Self::Hermes,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Cursor => "Cursor",
            Self::Vscode => "VS Code",
            Self::Codex => "Codex",
            Self::GeminiCli => "Gemini CLI",
            Self::Antigravity => "Antigravity",
            Self::ClaudeDesktop => "Claude Desktop",
            Self::Zed => "Zed",
            Self::QwenCode => "Qwen Code",
            Self::Kiro => "Kiro",
            Self::Hermes => "Hermes",
        }
    }

    /// Name the server reports as author of what it saves; also the
    /// `sai setup` subcommand that wires the client.
    #[must_use]
    pub fn agent_name(self) -> &'static str {
        match self {
            Self::Cursor => "cursor",
            Self::Vscode => "vscode",
            Self::Codex => "codex",
            Self::GeminiCli => "gemini-cli",
            Self::Antigravity => "antigravity",
            Self::ClaudeDesktop => "claude-desktop",
            Self::Zed => "zed",
            Self::QwenCode => "qwen-code",
            Self::Kiro => "kiro",
            Self::Hermes => "hermes",
        }
    }

    /// The client's MCP config file.
    #[must_use]
    pub fn config_path(self, home: &Path) -> PathBuf {
        let xdg = config_home(home);
        match self {
            Self::Cursor => home.join(".cursor/mcp.json"),
            Self::Vscode => vscode_user_dir(home).join("mcp.json"),
            Self::Codex => codex_home(home).join("config.toml"),
            Self::GeminiCli => home.join(".gemini/settings.json"),
            Self::Antigravity => home.join(".gemini/config/mcp_config.json"),
            Self::ClaudeDesktop => claude_desktop_dir(home).join("claude_desktop_config.json"),
            Self::Zed if cfg!(windows) => app_data_dir(home).join("Zed/settings.json"),
            Self::Zed => xdg.join("zed/settings.json"),
            Self::QwenCode => home.join(".qwen/settings.json"),
            Self::Kiro => kiro_home(home).join("settings/mcp.json"),
            Self::Hermes => agent_home(home, "HERMES_HOME", ".hermes").join("config.yaml"),
        }
    }

    /// Directory whose presence means the client is installed.
    #[must_use]
    pub fn install_dir(self, home: &Path) -> PathBuf {
        match self {
            Self::Vscode => vscode_user_dir(home),
            Self::Codex => codex_home(home),
            Self::ClaudeDesktop => claude_desktop_dir(home),
            Self::Kiro => kiro_home(home),
            _ => self
                .config_path(home)
                .parent()
                .map_or_else(|| home.to_path_buf(), Path::to_path_buf),
        }
    }

    /// Key holding the servers map.
    #[must_use]
    pub fn servers_key(self) -> &'static str {
        match self {
            Self::Vscode => "servers",
            Self::Zed => "context_servers",
            _ => "mcpServers",
        }
    }

    #[must_use]
    pub fn transport(self) -> Transport {
        match self {
            Self::Vscode => Transport::Stdio,
            _ => Transport::Implicit,
        }
    }

    /// Whether the client's config has an active saispace server entry.
    #[must_use]
    pub fn is_wired(self, home: &Path) -> bool {
        let Ok(text) = std::fs::read_to_string(self.config_path(home)) else {
            return false;
        };
        match self.format() {
            ConfigFormat::Toml => text.parse::<toml::Table>().is_ok_and(|root| {
                root.get("mcp_servers")
                    .is_some_and(|servers| servers.get(SERVER_NAME).is_some())
            }),
            ConfigFormat::YamlMap => yaml_map_has_server(&text, SERVER_NAME),
            ConfigFormat::Json => {
                let root = serde_json::from_str::<serde_json::Value>(&text)
                    .or_else(|_| serde_json::from_str(&strip_jsonc(&text)));
                root.is_ok_and(|root| {
                    root.get(self.servers_key())
                        .is_some_and(|servers| servers.get(SERVER_NAME).is_some())
                })
            }
        }
    }

    #[must_use]
    pub fn format(self) -> ConfigFormat {
        match self {
            Self::Codex => ConfigFormat::Toml,
            Self::Hermes => ConfigFormat::YamlMap,
            _ => ConfigFormat::Json,
        }
    }
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn config_home(home: &Path) -> PathBuf {
    env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"))
}

fn codex_home(home: &Path) -> PathBuf {
    env_dir("CODEX_HOME").unwrap_or_else(|| home.join(".codex"))
}

/// Home of an agent whose config dir can be moved with its own env var.
fn agent_home(home: &Path, var: &str, folder: &str) -> PathBuf {
    env_dir(var).unwrap_or_else(|| home.join(folder))
}

fn kiro_home(home: &Path) -> PathBuf {
    env_dir("KIRO_HOME").unwrap_or_else(|| home.join(".kiro"))
}

fn app_data_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        env_dir("APPDATA").unwrap_or_else(|| home.join("AppData/Roaming"))
    } else {
        config_home(home)
    }
}

fn vscode_user_dir(home: &Path) -> PathBuf {
    app_data_dir(home).join("Code/User")
}

fn claude_desktop_dir(home: &Path) -> PathBuf {
    app_data_dir(home).join("Claude")
}

/// The key of a YAML line, with its indentation: `key:` and `"key": # note`
/// both give `key`. `- ` list markers are skipped.
#[must_use]
pub fn yaml_key(line: &str) -> Option<(usize, &str)> {
    let indent = line.len() - line.trim_start().len();
    let rest = line.trim_start();
    if rest.is_empty() || rest.starts_with('#') {
        return None;
    }
    let rest = rest.strip_prefix("- ").unwrap_or(rest);
    let (key, _) = rest.split_once(':')?;
    Some((indent, key.trim().trim_matches(|c| c == '"' || c == '\'')))
}

/// Whether the file has a top-level `mcp_servers:` mapping.
#[must_use]
pub fn yaml_has_top_level(text: &str, key: &str) -> bool {
    text.lines().any(|line| yaml_key(line) == Some((0, key)))
}

/// Whether a YAML `mcp_servers:` mapping holds a row for `name`. The child
/// indentation comes from the first child, so two or four spaces both work.
#[must_use]
pub fn yaml_map_has_server(text: &str, name: &str) -> bool {
    let mut child_indent: Option<usize> = None;
    let mut inside = false;
    for line in text.lines() {
        match yaml_key(line) {
            Some((0, "mcp_servers")) => {
                inside = true;
                child_indent = None;
            }
            Some((indent, key)) if inside && indent > 0 => {
                let expected = *child_indent.get_or_insert(indent);
                if indent == expected && key == name {
                    return true;
                }
            }
            Some((0, _)) => inside = false,
            _ => {}
        }
    }
    false
}

/// `text` with `//` and `/* */` comments turned into a space (so the tokens
/// around them never merge) and trailing commas dropped, leaving string
/// contents untouched.
#[must_use]
pub fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(s) = chars.next() {
                    out.push(s);
                    match s {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => while chars.next_if(|&n| n != '\n').is_some() {},
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut previous = ' ';
                for n in chars.by_ref() {
                    if previous == '*' && n == '/' {
                        break;
                    }
                    previous = n;
                }
                out.push(' ');
            }
            ']' | '}' => {
                let kept = out.trim_end().len();
                if out[..kept].ends_with(',') {
                    out.truncate(kept - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_never_join_tokens() {
        let text = r#"{"tab_size":1/* note */0}"#;
        assert!(serde_json::from_str::<serde_json::Value>(&strip_jsonc(text)).is_err());
    }

    #[test]
    fn hermes_writes_where_hermes_reads() {
        if std::env::var_os("HERMES_HOME").is_some() {
            // A developer's own override legitimately moves the file.
            return;
        }
        let home = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            McpClient::Hermes.config_path(home.path()),
            home.path().join(".hermes/config.yaml")
        );
    }

    #[test]
    fn wiring_checks_match_where_setup_writes() {
        if ["HERMES_HOME", "CODEX_HOME", "XDG_CONFIG_HOME", "APPDATA"]
            .iter()
            .any(|var| std::env::var_os(var).is_some())
        {
            return;
        }
        let home = tempfile::tempdir().expect("tempdir");
        let write = |relative: &str, body: &str| {
            let path = home.path().join(relative);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
            std::fs::write(path, body).expect("write");
        };
        write(
            ".hermes/config.yaml",
            "mcp_servers:
  saispace:
    command: saispace-mcp
",
        );
        assert!(McpClient::Hermes.is_wired(home.path()), "yaml map");
        write(
            ".codex/config.toml",
            "[mcp_servers.saispace]
command = \"saispace-mcp\"
",
        );
        assert!(McpClient::Codex.is_wired(home.path()), "toml table");
    }

    #[test]
    fn a_comment_naming_the_server_is_not_a_connection() {
        let home = tempfile::tempdir().expect("tempdir");
        let path = McpClient::Cursor.config_path(home.path());
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(&path, "// saispace-mcp removed\n{\"mcpServers\": {},}\n").expect("seed");
        assert!(!McpClient::Cursor.is_wired(home.path()));
        std::fs::write(
            &path,
            r#"{"mcpServers": {"saispace": {"command": "saispace-mcp"}}}"#,
        )
        .expect("seed");
        assert!(McpClient::Cursor.is_wired(home.path()));
    }
}
