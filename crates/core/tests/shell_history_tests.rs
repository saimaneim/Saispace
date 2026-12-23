//! `shell_history` on what each agent leaves on disk. The Codex and `OpenCode`
//! shapes were copied from sessions of the real programs.

use saispace_core::shell_history::{HistorySources, Outcome, shell_history};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};
use std::path::Path;

fn triggers() -> Vec<String> {
    vec!["no such file".to_string()]
}

fn write(path: &Path, lines: &[serde_json::Value]) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    let text: Vec<String> = lines.iter().map(ToString::to_string).collect();
    std::fs::write(path, text.join("\n")).expect("write");
}

fn codex_call(id: &str, command: &str, output: &str) -> [serde_json::Value; 2] {
    let arguments = serde_json::json!({ "cmd": command }).to_string();
    [
        serde_json::json!({ "type": "response_item", "payload": {
            "type": "function_call", "name": "exec_command", "arguments": arguments, "call_id": id,
        }}),
        serde_json::json!({ "type": "response_item", "payload": {
            "type": "function_call_output", "call_id": id, "output": output,
        }}),
    ]
}

#[tokio::test]
async fn codex_rollouts_tell_what_ran_and_how_it_ended() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut lines = vec![serde_json::json!({
        "type": "session_meta", "payload": { "cwd": "/nonexistent/alpha" },
    })];
    let done = |code: i64, output: &str| {
        format!(
            "Chunk ID: 1\nWall time: 0.1 seconds\nProcess exited with code {code}\nOutput:\n{output}"
        )
    };
    lines.extend(codex_call("1", "ls", &done(0, "a.txt")));
    lines.extend(codex_call(
        "2",
        "cat x",
        &done(1, "cat: x: No such file or directory"),
    ));
    lines.extend(codex_call("3", "false", &done(1, "")));
    lines.extend(codex_call(
        "4",
        "pkill -f x",
        "Command blocked by PreToolUse hook: saispace guard: this command repeats a known mistake.",
    ));
    lines.extend(codex_call(
        "5",
        "sleep 90",
        "Process running with session ID 7",
    ));
    write(&dir.path().join("2026/12/23/rollout-1.jsonl"), &lines);
    let sources = HistorySources {
        codex: Some(dir.path().to_path_buf()),
        ..HistorySources::default()
    };

    let history = shell_history(&sources, Some("alpha"), &triggers()).await;
    let found: Vec<(&str, Outcome)> = history
        .calls
        .iter()
        .map(|call| (call.command.as_str(), call.outcome))
        .collect();
    assert_eq!(
        found,
        [
            ("ls", Outcome::Worked),
            ("cat x", Outcome::HitTheError),
            ("false", Outcome::FailedOtherwise),
        ]
    );
    assert_eq!((history.sessions, history.agents), (1, vec!["Codex"]));
    let other = shell_history(&sources, Some("beta"), &triggers()).await;
    assert_eq!(other.calls, []);
}

#[tokio::test]
async fn opencode_calls_come_from_its_database_untouched() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("opencode.db");
    let mut db = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .connect()
        .await
        .expect("create");
    sqlx::raw_sql(
        "CREATE TABLE session_v2 (id text PRIMARY KEY, directory text NOT NULL);
         CREATE TABLE session_part (session_id text, type text, time_created integer, data text);
         INSERT INTO session_v2 VALUES ('s1', '/nonexistent/alpha');",
    )
    .execute(&mut db)
    .await
    .expect("schema");
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis(),
    )
    .expect("millis");
    let ended = |command: &str, exit: i64, output: &str| {
        serde_json::json!({ "name": "shell", "state": {
            "status": "completed", "input": { "command": command },
            "content": [{ "type": "text", "text": output }], "metadata": { "exit": exit },
        }})
    };
    let stopped = serde_json::json!({ "name": "shell", "state": {
        "status": "error", "input": { "command": "pkill -f x" },
        "error": { "message": "saispace guard: this command repeats a known mistake." },
    }});
    for (at, data) in [
        (now, ended("ls", 0, "a.txt")),
        (now, ended("cat x", 1, "cat: x: No\nsuch file")),
        // A step that failed in the middle, or a file that quotes the error.
        (now, ended("cat x; ls", 0, "cat: x: No such file")),
        (now, stopped),
        (1, ended("cat old", 1, "No such file")),
    ] {
        sqlx::query("INSERT INTO session_part VALUES ('s1', 'tool', ?, ?)")
            .bind(at)
            .bind(data.to_string())
            .execute(&mut db)
            .await
            .expect("insert");
    }
    db.close().await.expect("close");
    let before = std::fs::read(&path).expect("read");
    let sources = HistorySources {
        opencode: Some(path.clone()),
        ..HistorySources::default()
    };

    let history = shell_history(&sources, Some("alpha"), &triggers()).await;
    let found: Vec<(&str, Outcome)> = history
        .calls
        .iter()
        .map(|call| (call.command.as_str(), call.outcome))
        .collect();
    assert_eq!(
        found,
        [("ls", Outcome::Worked), ("cat x", Outcome::HitTheError)]
    );
    assert_eq!(history.agents, ["OpenCode"]);
    assert_eq!(std::fs::read(&path).expect("read"), before);
}
