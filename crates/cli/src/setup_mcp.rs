//! `sai setup <client>`: registers the saispace MCP server in each client's
//! own config file. Idempotent, backs the file up once (`.bak`) and leaves
//! every other server untouched.

use crate::setup::{json_step, read_settings_object};
use crate::setup_plan::{Step, find_on_path};
use crate::{CliError, CliResult};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::{Path, PathBuf};

const SERVER: &str = "saispace";

pub use saispace_core::mcp_clients::McpClient as Client;
use saispace_core::mcp_clients::{ConfigFormat, Transport, yaml_has_top_level, yaml_key};

/// `saispace-mcp` next to the running `sai` when present (GUI apps often
/// lack the shell's PATH), else the bare name. The same file reached through
/// the PATH goes first: a package manager's link outlives an upgrade, and the
/// versioned folder behind it does not.
#[must_use]
pub fn server_command() -> String {
    let name = format!("saispace-mcp{}", std::env::consts::EXE_SUFFIX);
    let Some(beside) = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(name))
        .filter(|file| file.is_file())
    else {
        return "saispace-mcp".to_string();
    };
    let is_same = |link: &PathBuf| {
        fs::canonicalize(link).is_ok_and(|a| fs::canonicalize(&beside).is_ok_and(|b| a == b))
    };
    find_on_path("saispace-mcp")
        .filter(is_same)
        .unwrap_or(beside)
        .to_string_lossy()
        .into_owned()
}

fn json_entry(client: Client, command: &str) -> Value {
    let mut entry = json!({
        "command": command,
        "args": [],
        "env": { "SAISPACE_AGENT_NAME": client.agent_name() },
    });
    match client.transport() {
        Transport::Implicit => {}
        Transport::Stdio => entry["type"] = json!("stdio"),
    }
    entry
}

/// `entry` on top of what the client's file already holds, so a setting the
/// user or the client added (`disabled`, `alwaysAllow`, another variable)
/// survives an update.
fn merged_json_entry(current: Option<&Value>, entry: Value) -> Value {
    let (Some(Value::Object(current)), Value::Object(ours)) = (current, &entry) else {
        return entry;
    };
    let mut merged = current.clone();
    for (key, value) in ours {
        match (merged.get_mut(key), value) {
            (Some(Value::Object(kept)), Value::Object(new)) => {
                kept.extend(new.clone());
            }
            _ => {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(merged)
}

/// The saispace table of a Codex config, when there is one.
fn toml_entry(path: &Path, text: &str) -> CliResult<Option<toml::Table>> {
    let root: toml::Table = text
        .parse()
        .map_err(|err| CliError::Usage(format!("{} is not valid TOML: {err}", path.display())))?;
    Ok(root
        .get("mcp_servers")
        .and_then(|servers| servers.get(SERVER))
        .and_then(toml::Value::as_table)
        .cloned())
}

fn toml_env(entry: &toml::Table) -> toml::Table {
    entry
        .get("env")
        .and_then(toml::Value::as_table)
        .cloned()
        .unwrap_or_default()
}

fn toml_is_current(entry: &toml::Table, client: Client, command: &str) -> bool {
    entry.get("command").and_then(toml::Value::as_str) == Some(command)
        && toml_env(entry)
            .get("SAISPACE_AGENT_NAME")
            .and_then(toml::Value::as_str)
            == Some(client.agent_name())
}

/// [`toml_block`] with everything else the current table holds: timeouts,
/// extra variables and the per-tool approvals Codex writes itself.
fn merged_toml_block(entry: &toml::Table, client: Client, command: &str) -> String {
    let mut env = toml_env(entry);
    env.insert(
        "SAISPACE_AGENT_NAME".to_string(),
        toml::Value::from(client.agent_name()),
    );
    let mut block = format!(
        "[mcp_servers.{SERVER}]\ncommand = {}\nargs = []\nenv = {}\n",
        toml::Value::from(command),
        toml::Value::Table(env)
    );
    let mut tables = toml::Table::new();
    for (key, value) in entry {
        match value {
            _ if ["command", "args", "env"].contains(&key.as_str()) => {}
            toml::Value::Table(_) => {
                tables.insert(key.clone(), value.clone());
            }
            _ => {
                let mut line = toml::Table::new();
                line.insert(key.clone(), value.clone());
                block.push_str(&toml::to_string(&line).unwrap_or_default());
            }
        }
    }
    if !tables.is_empty() {
        let nest = |key: &str, table: toml::Table| {
            toml::Table::from_iter([(key.to_string(), toml::Value::Table(table))])
        };
        block.push('\n');
        block.push_str(
            &toml::to_string(&nest("mcp_servers", nest(SERVER, tables))).unwrap_or_default(),
        );
    }
    block
}

fn toml_block(client: Client, command: &str) -> String {
    let quoted = |s: &str| serde_json::to_string(s).unwrap_or_default();
    format!(
        "[mcp_servers.{SERVER}]\ncommand = {}\nargs = []\nenv = {{ SAISPACE_AGENT_NAME = \"{}\" }}\n",
        quoted(command),
        client.agent_name()
    )
}

/// Hermes blocks are marked so an uninstall removes exactly what it added.
const HERMES_MARK: &str = "# saispace-mcp: added by `sai setup hermes`";

/// A YAML scalar that survives spaces, `#` and quotes in a path.
fn yaml_scalar(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// The `saispace:` child of the Hermes `mcp_servers` mapping.
fn hermes_child(client: Client, command: &str) -> Vec<String> {
    vec![
        format!("  {SERVER}:"),
        format!("    command: {}", yaml_scalar(command)),
        "    args: []".to_string(),
        "    env:".to_string(),
        format!("      SAISPACE_AGENT_NAME: {}", client.agent_name()),
    ]
}

fn hermes_block(client: Client, command: &str) -> String {
    let mut lines = vec![HERMES_MARK.to_string(), "mcp_servers:".to_string()];
    lines.extend(hermes_child(client, command));
    format!("{}\n", lines.join("\n"))
}

/// Index of the line that starts our `saispace:` row inside the Hermes
/// mapping, when the marked block exists.
fn hermes_child_span(lines: &[String]) -> Option<(usize, usize)> {
    let mark = lines
        .iter()
        .position(|line| line.starts_with(HERMES_MARK))?;
    let header =
        (mark + 1..lines.len()).find(|&i| yaml_key(&lines[i]) == Some((0, "mcp_servers")))?;
    let child = (header + 1..lines.len())
        .find(|&i| yaml_key(&lines[i]).is_some_and(|(indent, key)| indent > 0 && key == SERVER))?;
    let indent = yaml_key(&lines[child])?.0;
    let mut end = child + 1;
    while end < lines.len() {
        match yaml_key(&lines[end]) {
            Some((deeper, _)) if deeper > indent => end += 1,
            Some(_) => break,
            None => {
                if lines[end].trim().is_empty()
                    && lines[end..]
                        .iter()
                        .find_map(|l| yaml_key(l))
                        .is_some_and(|(deeper, _)| deeper > indent)
                {
                    end += 1;
                } else {
                    break;
                }
            }
        }
    }
    Some((child, end))
}

/// `text` with the saispace child of our marked block replaced, keeping the
/// servers the user added beside it.
fn replace_hermes_child(text: &str, client: Client, command: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let Some((child, end)) = hermes_child_span(&lines) else {
        return text.to_string();
    };
    lines.splice(child..end, hermes_child(client, command));
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// `text` without the Hermes block saispace added. Other servers the user put
/// under the same mapping stay, and so does whatever came after it.
fn without_hermes_block(text: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let Some((child, end)) = hermes_child_span(&lines) else {
        return text.to_string();
    };
    let mark = lines.iter().position(|line| line.starts_with(HERMES_MARK));
    let header = lines
        .iter()
        .position(|line| yaml_key(line) == Some((0, "mcp_servers")));
    lines.drain(child..end);
    if let (Some(mark), Some(header)) = (mark, header) {
        let still_has_children = lines
            .iter()
            .skip(header + 1)
            .take_while(|line| yaml_key(line).is_some() || line.starts_with(' '))
            .any(|line| yaml_key(line).is_some_and(|(indent, _)| indent > 0));
        if still_has_children {
            // The mapping now holds the user's servers: keep it, drop the mark.
            lines.remove(mark);
        } else {
            lines.drain(mark..=header);
        }
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// A config file as text: only a missing file counts as empty.
fn read_text(path: &Path) -> CliResult<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(err.into()),
    }
}

/// The `servers` object for `key`, creating the parent objects it needs.
fn servers_object<'a>(
    root: &'a mut Value,
    parts: &[&str],
) -> Result<&'a mut Map<String, Value>, String> {
    let Some((last, parents)) = parts.split_last() else {
        return Err(String::from("no servers key"));
    };
    let mut current = root
        .as_object_mut()
        .ok_or_else(|| String::from("is not a JSON object"))?;
    for part in parents {
        let next = current
            .entry((*part).to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        current = next
            .as_object_mut()
            .ok_or_else(|| format!("«{part}» is not an object"))?;
    }
    let servers = current
        .entry((*last).to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    servers
        .as_object_mut()
        .ok_or_else(|| format!("«{last}» is not an object"))
}

/// `[mcp_servers.saispace]` or a subtable, also quoted or with a comment.
fn is_our_toml_header(line: &str) -> bool {
    let Some(path) = line
        .strip_prefix('[')
        .and_then(|rest| rest.split(']').next())
    else {
        return false;
    };
    let mut keys = path
        .split('.')
        .map(|key| key.trim().trim_matches(['"', '\'']));
    keys.next() == Some("mcp_servers") && keys.next() == Some(SERVER)
}

/// `text` without the `[mcp_servers.saispace]` table (and its subtables).
fn without_toml_block(text: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            skipping = is_our_toml_header(trimmed);
        }
        if !skipping {
            out.push_str(line);
        }
    }
    out
}

#[cfg(test)]
/// Adds or refreshes the entry. Returns whether the file changed.
///
/// # Errors
///
/// Returns an error if the file is not valid JSON/an object or cannot be written.
pub fn install(client: Client, path: &Path, command: &str) -> CliResult<bool> {
    let steps = plan_install(client, path, command)?;
    crate::setup_plan::execute(&steps)?;
    Ok(!steps.is_empty())
}

#[cfg(test)]
/// Removes the entry. Returns whether it was there.
///
/// # Errors
///
/// Returns an error if the file cannot be read or written.
pub fn uninstall(client: Client, path: &Path) -> CliResult<bool> {
    let steps = plan_uninstall(client, path)?;
    crate::setup_plan::execute(&steps)?;
    Ok(!steps.is_empty())
}

/// The change [`install`] makes, without touching the disk.
///
/// # Errors
///
/// Returns an error if the file is not valid JSON/an object or cannot be read.
pub(crate) fn plan_install(client: Client, path: &Path, command: &str) -> CliResult<Vec<Step>> {
    match client.format() {
        ConfigFormat::Toml => {
            // Only a missing file counts as empty: any other read error must
            // not end with the user's config replaced by the saispace block alone.
            let current = match fs::read_to_string(path) {
                Ok(text) => text,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(err) => return Err(err.into()),
            };
            let entry = toml_entry(path, &current)?;
            if entry
                .as_ref()
                .is_some_and(|entry| toml_is_current(entry, client, command))
            {
                return Ok(Vec::new());
            }
            let stripped = without_toml_block(&current);
            let mut next = stripped.trim_end().to_string();
            if !next.is_empty() {
                next.push_str("\n\n");
            }
            next.push_str(&entry.map_or_else(
                || toml_block(client, command),
                |entry| merged_toml_block(&entry, client, command),
            ));
            let verb = if stripped == current {
                "adds"
            } else {
                "updates"
            };
            Ok(vec![
                Step::write(path, next, format!("{verb} [mcp_servers.{SERVER}]"))
                    .with_backup_of(path),
            ])
        }
        ConfigFormat::YamlMap => {
            let current = read_text(path)?;
            let block = hermes_block(client, command);
            if yaml_has_top_level(&current, "mcp_servers") && !current.contains(HERMES_MARK) {
                return Err(CliError::Usage(format!(
                    "{} already has a top-level `mcp_servers:` block: add this under it by hand\n{}",
                    path.display(),
                    block.lines().skip(2).collect::<Vec<_>>().join("\n")
                )));
            }
            let next = if current.contains(HERMES_MARK) {
                // Refresh our own block: replace the saispace child only, so
                // servers added beside it keep their place.
                replace_hermes_child(&current, client, command)
            } else {
                let mut next = current.trim_end().to_string();
                if !next.is_empty() {
                    next.push('\n');
                }
                next.push_str(&block);
                next
            };
            if next == current {
                return Ok(Vec::new());
            }
            Ok(vec![
                Step::write(path, next, format!("adds mcp_servers.{SERVER}")).with_backup_of(path),
            ])
        }
        ConfigFormat::Json => {
            let mut root = read_settings_object(path)?;
            let key = client.servers_key();
            let parts = [key];
            let servers = servers_object(&mut root, &parts)
                .map_err(|err| CliError::Usage(format!("{}: {err}", path.display())))?;
            let entry = merged_json_entry(servers.get(SERVER), json_entry(client, command));
            let verb = match servers.get(SERVER) {
                Some(current) if current == &entry => return Ok(Vec::new()),
                Some(_) => "updates",
                None => "adds",
            };
            servers.insert(SERVER.to_string(), entry);
            Ok(vec![json_step(
                path,
                &root,
                format!("{verb} {key}.{SERVER}"),
            )?])
        }
    }
}

/// The change [`uninstall`] makes, without touching the disk.
///
/// # Errors
///
/// Returns an error if the file cannot be read or parsed.
pub(crate) fn plan_uninstall(client: Client, path: &Path) -> CliResult<Vec<Step>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    match client.format() {
        ConfigFormat::Toml => {
            let current = fs::read_to_string(path)?;
            let stripped = without_toml_block(&current);
            if stripped == current {
                return Ok(Vec::new());
            }
            // Drop the blank line `install` put before the block.
            let next = match stripped.strip_suffix("\n\n") {
                Some(rest) => format!("{rest}\n"),
                None => stripped,
            };
            Ok(vec![
                Step::write(path, next, format!("removes [mcp_servers.{SERVER}]"))
                    .with_backup_of(path),
            ])
        }
        ConfigFormat::YamlMap => {
            let current = fs::read_to_string(path)?;
            let next = without_hermes_block(&current);
            if next == current {
                return Ok(Vec::new());
            }
            Ok(vec![
                Step::write(path, next, format!("removes mcp_servers.{SERVER}"))
                    .with_backup_of(path),
            ])
        }
        ConfigFormat::Json => {
            let mut root = read_settings_object(path)?;
            let key = client.servers_key();
            let parts = [key];
            let Some(servers) = navigate_mut(&mut root, &parts) else {
                return Ok(Vec::new());
            };
            let Some(servers) = servers.as_object_mut() else {
                return Ok(Vec::new());
            };
            if servers.remove(SERVER).is_none() {
                return Ok(Vec::new());
            }
            let empty = servers.is_empty();
            if empty {
                remove_key(&mut root, &parts);
            }
            Ok(vec![json_step(
                path,
                &root,
                format!("removes {key}.{SERVER}"),
            )?])
        }
    }
}

/// The object at `parts`, if every step exists.
fn navigate_mut<'a>(root: &'a mut Value, parts: &[&str]) -> Option<&'a mut Value> {
    let mut current = root;
    for part in parts {
        current = current.get_mut(*part)?;
    }
    Some(current)
}

/// Removes `parts` (the server map) when it was left empty, dropping the
/// parent objects that only existed to hold it.
fn remove_key(root: &mut Value, parts: &[&str]) {
    let Some((last, parents)) = parts.split_last() else {
        return;
    };
    let Some(parent) = navigate_mut(root, parents) else {
        return;
    };
    let Some(object) = parent.as_object_mut() else {
        return;
    };
    object.remove(*last);
    if !parents.is_empty()
        && object.is_empty()
        && let Some(grand) = navigate_mut(root, &parents[..parents.len() - 1])
        && let Some(grand) = grand.as_object_mut()
    {
        grand.remove(parents[parents.len() - 1]);
    }
}

/// Snippets to paste into any other MCP client.
#[must_use]
pub fn manual(command: &str) -> String {
    let json = serde_json::to_string_pretty(&json!({
        "mcpServers": { SERVER: {
            "command": command,
            "args": [],
            "env": { "SAISPACE_AGENT_NAME": "<your-client>" },
        }}
    }))
    .unwrap_or_default();
    format!(
        "JSON (Cursor, Claude Desktop, Gemini and most others):\n{json}\n\nTOML (Codex):\n{}",
        toml_block(Client::Codex, command)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_clients_keep_other_servers_and_are_idempotent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mcp.json");
        fs::write(
            &path,
            r#"{"mcpServers":{"otro":{"command":"x"}},"theme":"dark"}"#,
        )
        .expect("seed");
        assert!(install(Client::Cursor, &path, "saispace-mcp").expect("install"));
        assert!(!install(Client::Cursor, &path, "saispace-mcp").expect("again"));
        let v: Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
        assert_eq!(v["mcpServers"]["otro"]["command"], "x");
        assert_eq!(
            v["mcpServers"]["saispace"]["env"]["SAISPACE_AGENT_NAME"],
            "cursor"
        );
        assert_eq!(v["theme"], "dark");
        assert!(dir.path().join("mcp.json.bak").exists());
        assert!(uninstall(Client::Cursor, &path).expect("uninstall"));
        let v: Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
        assert!(v["mcpServers"].get("saispace").is_none());

        let vscode = dir.path().join("vscode.json");
        install(Client::Vscode, &vscode, "saispace-mcp").expect("vscode");
        let v: Value =
            serde_json::from_str(&fs::read_to_string(&vscode).expect("read")).expect("json");
        assert_eq!(v["servers"]["saispace"]["type"], "stdio");
    }

    #[test]
    fn each_client_writes_its_own_key_and_transport() {
        let dir = tempfile::tempdir().expect("tempdir");
        let read = |path: &Path| -> Value {
            serde_json::from_str(&fs::read_to_string(path).expect("read")).expect("json")
        };
        let cases = [
            (Client::Zed, "context_servers", None),
            (Client::Vscode, "servers", Some("stdio")),
            (Client::Kiro, "mcpServers", None),
        ];
        for (client, key, transport) in cases {
            let path = dir.path().join(format!("{}.json", client.agent_name()));
            install(client, &path, "saispace-mcp").expect("install");
            let entry = &read(&path)[key]["saispace"];
            assert_eq!(entry["command"], "saispace-mcp", "{}", client.label());
            assert_eq!(entry["type"].as_str(), transport, "{}", client.label());
        }
    }

    #[test]
    fn hermes_gets_its_own_yaml() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hermes = dir.path().join("config.yaml");
        fs::write(&hermes, "theme: dark\n").expect("seed");
        assert!(install(Client::Hermes, &hermes, "saispace-mcp").expect("install"));
        let text = fs::read_to_string(&hermes).expect("read");
        assert!(text.contains("mcp_servers:"), "{text}");
        assert!(text.contains("saispace:"), "{text}");
        assert!(text.contains("theme: dark"), "{text}");
        uninstall(Client::Hermes, &hermes).expect("uninstall");
        assert_eq!(fs::read_to_string(&hermes).expect("read"), "theme: dark\n");
    }

    #[test]
    fn hermes_refuses_a_mapping_it_does_not_own_and_keeps_siblings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hermes = dir.path().join("config.yaml");
        // A mapping without our mark belongs to the user.
        fs::write(&hermes, "mcp_servers:\n  otro:\n    command: x\n").expect("seed");
        let err = install(Client::Hermes, &hermes, "new").expect_err("refuses");
        assert!(err.to_string().contains("mcp_servers"), "{err}");

        // A quoted header with a trailing comment still counts as existing.
        fs::write(&hermes, "'mcp_servers': # mine\n  otro:\n    command: x\n").expect("seed");
        let err = install(Client::Hermes, &hermes, "new").expect_err("refuses");
        assert!(err.to_string().contains("mcp_servers"), "{err}");

        // Our own block with a server added beside it keeps that server.
        let mut text = String::from("theme: dark\n");
        text.push_str(HERMES_MARK);
        text.push('\n');
        text.push_str("mcp_servers:\n  saispace:\n    command: old\n  otro:\n    command: x\n");
        fs::write(&hermes, text).expect("seed");
        install(Client::Hermes, &hermes, "new").expect("refresh");
        let text = fs::read_to_string(&hermes).expect("read");
        assert!(text.contains("command: 'new'"), "{text}");
        assert!(text.contains("otro:"), "{text}");
        uninstall(Client::Hermes, &hermes).expect("uninstall");
        let text = fs::read_to_string(&hermes).expect("read");
        assert!(!text.contains("saispace"), "{text}");
        assert!(!text.contains("saispace-mcp"), "{text}");
        assert!(text.contains("otro:"), "{text}");
        assert!(text.contains("theme: dark"), "{text}");
    }

    #[test]
    fn yaml_blocks_refresh_and_keep_siblings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hermes = dir.path().join("config.yaml");
        fs::write(&hermes, "theme: dark\n").expect("seed");
        install(Client::Hermes, &hermes, "/old/saispace-mcp").expect("install");
        install(Client::Hermes, &hermes, "/new/saispace-mcp").expect("reinstall");
        let text = fs::read_to_string(&hermes).expect("read");
        assert_eq!(text.matches("mcp_servers:").count(), 1, "{text}");
        assert!(text.contains("/new/saispace-mcp"), "{text}");
        assert!(!text.contains("/old/saispace-mcp"), "{text}");
        // Something added after the block survives an uninstall.
        fs::write(&hermes, format!("{text}model: hermes-4\n")).expect("append");
        uninstall(Client::Hermes, &hermes).expect("uninstall");
        let text = fs::read_to_string(&hermes).expect("read");
        assert!(!text.contains("mcp_servers"), "{text}");
        assert!(text.contains("model: hermes-4"), "{text}");
        assert!(text.contains("theme: dark"), "{text}");
    }

    #[test]
    fn yaml_command_paths_with_spaces_and_hashes_survive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hermes = dir.path().join("config.yaml");
        install(Client::Hermes, &hermes, "/home/me/My # Tools/saispace-mcp").expect("install");
        let text = fs::read_to_string(&hermes).expect("read");
        assert!(
            text.contains("'/home/me/My # Tools/saispace-mcp'"),
            "{text}"
        );
    }

    #[test]
    fn a_quoted_mcp_servers_key_still_counts_as_existing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hermes = dir.path().join("config.yaml");
        fs::write(&hermes, "\"mcp_servers\":\n  otro:\n    command: x\n").expect("seed");
        let err = install(Client::Hermes, &hermes, "saispace-mcp").expect_err("refuses");
        assert!(err.to_string().contains("mcp_servers"), "{err}");
    }

    #[test]
    fn commented_settings_are_read_and_rewritten_as_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        fs::write(
            &path,
            "// Zed settings\n{\n  /* theme */ \"theme\": \"One // Dark\",\n  \"vim_mode\": true,\n}\n",
        )
        .expect("seed");
        assert!(install(Client::Zed, &path, "saispace-mcp").expect("install"));
        let v: Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
        assert_eq!(v["theme"], "One // Dark");
        assert_eq!(v["vim_mode"], true);
        assert_eq!(v["context_servers"]["saispace"]["command"], "saispace-mcp");
    }

    #[test]
    fn codex_toml_block_replaces_itself_and_keeps_the_rest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        let seed = "model = \"o3\"\n\n[mcp_servers.saispace]\ncommand = \"viejo\"\n\n[mcp_servers.saispace.env]\nA = \"1\"\n\n[mcp_servers.otro]\ncommand = \"x\"\n";
        fs::write(&path, seed).expect("seed");
        assert!(install(Client::Codex, &path, "/bin/saispace-mcp").expect("install"));
        assert!(!install(Client::Codex, &path, "/bin/saispace-mcp").expect("again"));
        let text = fs::read_to_string(&path).expect("read");
        assert_eq!(text.matches("[mcp_servers.saispace]").count(), 1, "{text}");
        assert!(!text.contains("viejo") && !text.contains("[mcp_servers.saispace.env]"));
        assert!(text.contains("model = \"o3\"") && text.contains("[mcp_servers.otro]"));
        text.parse::<toml::Table>().expect("valid toml");
        assert!(uninstall(Client::Codex, &path).expect("uninstall"));
        assert!(
            !fs::read_to_string(&path)
                .expect("read")
                .contains("saispace")
        );
    }

    #[test]
    fn an_update_keeps_what_the_user_or_codex_added() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "model = \"x\"\n\n[mcp_servers.saispace] # mine\ncommand = \"old\"\nargs = []\nstartup_timeout_sec = 30\nenv = { SAISPACE_AGENT_NAME = \"codex\", EXTRA = \"1\" }\n\n[mcp_servers.saispace.tools.save_memory]\napproval_mode = \"approve\"\n\n[mcp_servers.other]\ncommand = \"other\"\n",
        )
        .expect("write");
        assert!(install(Client::Codex, &path, "new").expect("install"));
        let text = fs::read_to_string(&path).expect("read");
        let root: toml::Table = text.parse().expect("valid TOML");
        let ours = &root["mcp_servers"]["saispace"];
        assert_eq!(ours["command"].as_str(), Some("new"));
        assert_eq!(ours["startup_timeout_sec"].as_integer(), Some(30));
        assert_eq!(ours["env"]["EXTRA"].as_str(), Some("1"));
        assert_eq!(
            ours["tools"]["save_memory"]["approval_mode"].as_str(),
            Some("approve")
        );
        assert_eq!(
            root["mcp_servers"]["other"]["command"].as_str(),
            Some("other")
        );
        assert!(!install(Client::Codex, &path, "new").expect("again"));

        let json = dir.path().join("mcp.json");
        fs::write(
            &json,
            r#"{"mcpServers":{"saispace":{"command":"old","alwaysAllow":["save_memory"],"env":{"EXTRA":"1"}}}}"#,
        )
        .expect("write");
        assert!(install(Client::Cursor, &json, "new").expect("install"));
        let root: Value =
            serde_json::from_str(&fs::read_to_string(&json).expect("read")).expect("json");
        let ours = &root["mcpServers"]["saispace"];
        assert_eq!(ours["command"], "new");
        assert_eq!(ours["alwaysAllow"][0], "save_memory");
        assert_eq!(ours["env"]["EXTRA"], "1");
        assert_eq!(ours["env"]["SAISPACE_AGENT_NAME"], "cursor");
    }
}
