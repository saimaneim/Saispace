//! Codex's session rollouts: one JSON object per line, with the calls the model
//! made and what each one answered.

use super::{ShellCall, is_older, judge};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

const EXIT_CODE_LINE: &str = "Process exited with code ";

fn entries(path: &Path) -> impl Iterator<Item = Value> {
    File::open(path)
        .into_iter()
        .flat_map(|file| BufReader::new(file).split(b'\n').map_while(Result::ok))
        .filter_map(|line| serde_json::from_slice(&line).ok())
}

/// The folder the session started in, from its first line.
pub(super) fn cwd(path: &Path) -> Option<String> {
    let meta = entries(path).next()?;
    meta.pointer("/payload/cwd")?.as_str().map(str::to_string)
}

pub(super) fn read_calls(
    path: &Path,
    since: DateTime<Utc>,
    triggers: &[String],
    seen: &mut HashSet<String>,
    calls: &mut Vec<ShellCall>,
) {
    let mut running: HashMap<String, String> = HashMap::new();
    for entry in entries(path) {
        let Some(payload) = entry.get("payload") else {
            continue;
        };
        let text = |key: &str| payload.get(key).and_then(Value::as_str);
        let Some(id) = text("call_id") else { continue };
        match text("type") {
            Some("function_call") => {
                if let Some(command) = shell_command(text("name"), text("arguments"))
                    && !is_older(&entry, since)
                    && seen.insert(id.to_string())
                {
                    running.insert(id.to_string(), command);
                }
            }
            Some("function_call_output") => {
                if let Some(command) = running.remove(id)
                    && let Some(output) = payload.get("output")
                {
                    calls.extend(call_of(command, output, triggers));
                }
            }
            _ => {}
        }
    }
}

/// The command as the model wrote it: `cmd`, `command`, or the argument of
/// `bash -lc` in older versions.
fn shell_command(tool: Option<&str>, arguments: Option<&str>) -> Option<String> {
    if !matches!(tool?, "exec_command" | "shell_command" | "shell") {
        return None;
    }
    let arguments: Value = serde_json::from_str(arguments?).ok()?;
    let command = arguments.get("cmd").or_else(|| arguments.get("command"))?;
    match command {
        Value::String(command) => Some(command.clone()),
        Value::Array(words) => words.last()?.as_str().map(str::to_string),
        _ => None,
    }
}

/// `None` when nothing tells how it ended: a command still running, or one
/// that was refused.
fn call_of(command: String, output: &Value, triggers: &[String]) -> Option<ShellCall> {
    let text = output.as_str()?;
    let (code, answer) = if let Some(at) = text.find(EXIT_CODE_LINE) {
        let rest = &text[at + EXIT_CODE_LINE.len()..];
        let (code, answer) = rest.split_once('\n').unwrap_or((rest, ""));
        (code.trim().parse::<i64>().ok()?, answer.to_string())
    } else {
        let output: Value = serde_json::from_str(text).ok()?;
        (
            output.pointer("/metadata/exit_code")?.as_i64()?,
            output.get("output")?.as_str()?.to_string(),
        )
    };
    judge(command, &answer, "", code != 0, triggers)
}
