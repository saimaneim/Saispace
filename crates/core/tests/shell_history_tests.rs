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
        "CREATE TABLE session_v2 (id text PRIMARY KEY, parent_id text, directory text NOT NULL);
         CREATE TABLE session_part (session_id text, type text, time_created integer, data text);
         INSERT INTO session_v2 VALUES ('s1', NULL, '/nonexistent/alpha'),
                ('s2', 's1', '/nonexistent/alpha');",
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
    // A subagent, which has a session of its own.
    sqlx::query("INSERT INTO session_part VALUES ('s2', 'tool', ?, ?)")
        .bind(now)
        .bind(ended("pwd", 0, "/").to_string())
        .execute(&mut db)
        .await
        .expect("insert");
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
        [
            ("ls", Outcome::Worked),
            ("cat x", Outcome::HitTheError),
            ("pwd", Outcome::Worked)
        ]
    );
    assert_eq!(history.sessions, 1);
    assert_eq!(history.agents, ["OpenCode"]);
    assert_eq!(std::fs::read(&path).expect("read"), before);
}

#[tokio::test]
async fn the_audit_finds_the_errors_that_another_session_hit_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let failed = |output: &str| format!("Process exited with code 1\nOutput:\n{output}");
    let missing = failed("zsh: no matches found: --include=*.ts");
    let secret = format!("ghp_{}", "a1B2".repeat(9));
    let sessions = [
        vec![
            (
                format!("grep -rn foo --include=*.ts src # {secret}"),
                missing.clone(),
            ),
            ("make".to_string(), failed("error: only once here")),
            ("make".to_string(), failed("error: only once here")),
        ],
        vec![(
            format!("cd app && grep -rn foo --include=*.ts src lib # {secret}"),
            missing,
        )],
    ];
    for (session, calls) in sessions.iter().enumerate() {
        let mut lines = vec![serde_json::json!({
            "type": "session_meta", "payload": { "cwd": "/nonexistent/alpha" },
        })];
        for (i, (command, output)) in calls.iter().enumerate() {
            lines.extend(codex_call(&format!("{session}-{i}"), command, output));
        }
        write(&dir.path().join(format!("rollout-{session}.jsonl")), &lines);
    }
    let sources = HistorySources {
        codex: Some(dir.path().to_path_buf()),
        ..HistorySources::default()
    };
    let history = shell_history(&sources, None, &[]).await;
    let found = saispace_core::audit::repeated_mistakes(&history);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].error.contains("no matches found"), "{found:?}");
    assert_eq!((found[0].sessions, found[0].times), (2, 2));
    assert!(found[0].example.starts_with("grep"), "the shortest");
    assert!(!found[0].example.contains(&secret), "{found:?}");
}

fn claude_call(
    id: &str,
    session: &str,
    at: chrono::DateTime<chrono::Utc>,
    command: &str,
    error: &str,
) -> [serde_json::Value; 2] {
    let entry = |kind: &str, block: serde_json::Value| {
        serde_json::json!({
            "type": kind, "sessionId": session, "cwd": "/nonexistent/alpha",
            "isSidechain": id.starts_with("sub"), "timestamp": at.to_rfc3339(),
            "message": { "content": [block] },
        })
    };
    [
        entry(
            "assistant",
            serde_json::json!({
                "type": "tool_use", "id": id, "name": "Bash", "input": { "command": command },
            }),
        ),
        entry(
            "user",
            serde_json::json!({
                "type": "tool_result", "tool_use_id": id, "is_error": true, "content": error,
            }),
        ),
    ]
}

#[tokio::test]
async fn a_subagent_is_part_of_its_session_and_old_calls_stay_out() {
    let dir = tempfile::tempdir().expect("tempdir");
    let now = chrono::Utc::now();
    let old = now - chrono::Duration::days(40);
    let error = "Exit code 1\nzsh:1: no matches found: *.ts";
    let mut main = claude_call("m0", "one", old, "ls old*", error).to_vec();
    main.extend(claude_call("m1", "one", now, "ls a*", error));
    write(&dir.path().join("p/one.jsonl"), &main);
    write(
        &dir.path().join("p/one/subagents/agent-x.jsonl"),
        &claude_call("sub1", "one", now, "ls b*", error),
    );
    let sources = HistorySources {
        claude_code: Some(dir.path().to_path_buf()),
        ..HistorySources::default()
    };
    for project in [None, Some("alpha")] {
        let history = shell_history(&sources, project, &[]).await;
        assert_eq!(
            (history.sessions, history.calls.len()),
            (1, 2),
            "{project:?}"
        );
        assert_eq!(saispace_core::audit::repeated_mistakes(&history), []);
    }
    write(
        &dir.path().join("p/two.jsonl"),
        &claude_call("m2", "two", now, "ls c*", "zsh: no matches found: c*"),
    );
    let history = shell_history(&sources, None, &[]).await;
    let found = saispace_core::audit::repeated_mistakes(&history);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0].sessions, found[0].times), (2, 3));
}
