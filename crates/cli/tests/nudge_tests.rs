use saispace_core::learning::{
    CORRECTION_REMINDER, CORRECTION_REMINDER_AGAIN, DOUBT_REMINDER, RULE_REMINDER, STOP_REMINDER,
};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct NudgeSandbox {
    root: PathBuf,
}

impl NudgeSandbox {
    fn new(tag: &str) -> Self {
        // Clocks may tick coarser than a test run (macOS): a counter keeps
        // parallel tests from sharing, and deleting, one directory.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let n = format!(
            "{nanos}-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let root = std::env::temp_dir().join(format!("sai-nudge-{tag}-{n}"));
        fs::create_dir_all(&root).expect("mkdir sandbox");
        Self { root }
    }

    fn db_path(&self) -> PathBuf {
        self.root.join("data/saispace.db")
    }

    fn run_sai(&self, args: &[&str], stdin: Option<&str>, extra_env: &[(&str, &Path)]) -> Output {
        let env: Vec<(&str, &std::ffi::OsStr)> = extra_env
            .iter()
            .map(|(key, value)| (*key, value.as_os_str()))
            .collect();
        self.run_os(args, stdin, &env)
    }

    fn run_env(&self, args: &[&str], stdin: Option<&str>, extra_env: &[(&str, &str)]) -> Output {
        let env: Vec<(&str, &std::ffi::OsStr)> = extra_env
            .iter()
            .map(|(key, value)| (*key, std::ffi::OsStr::new(value)))
            .collect();
        self.run_os(args, stdin, &env)
    }

    fn run_os(
        &self,
        args: &[&str],
        stdin: Option<&str>,
        extra_env: &[(&str, &std::ffi::OsStr)],
    ) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_sai"));
        cmd.args(args)
            .current_dir(&self.root)
            .env("SAISPACE_DB_PATH", self.db_path())
            .env("HOME", &self.root)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().expect("spawn sai");
        if let Some(input) = stdin {
            child
                .stdin
                .take()
                .expect("stdin")
                .write_all(input.as_bytes())
                .expect("write stdin");
        }
        child.wait_with_output().expect("wait sai")
    }
}

impl Drop for NudgeSandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn stdout_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn nudge_user_prompt_submit_and_opencode_shape() {
    let sb = NudgeSandbox::new("prompt");

    let correction = sb.run_sai(
        &["memory", "nudge"],
        Some(r#"{"hook_event_name":"UserPromptSubmit","prompt":"No hagas eso, usa bun"}"#),
        &[],
    );
    assert!(correction.status.success());
    assert_eq!(stdout_str(&correction).trim(), CORRECTION_REMINDER);
    assert!(!sb.db_path().exists(), "nudge must never create the DB");

    let neutral = sb.run_sai(
        &["memory", "nudge"],
        Some(r#"{"hook_event_name":"UserPromptSubmit","prompt":"run it again"}"#),
        &[],
    );
    assert!(neutral.status.success());
    assert_eq!(stdout_str(&neutral), "");

    let events = || {
        fs::read_to_string(sb.root.join("data/kpi-events.jsonl")).expect("the correction is logged")
    };
    let logged = events();
    let maybe = sb.run_sai(
        &["memory", "nudge"],
        Some(
            r#"{"hook_event_name":"UserPromptSubmit","prompt":"I said the footer, not the header"}"#,
        ),
        &[],
    );
    assert!(maybe.status.success());
    assert_eq!(stdout_str(&maybe).trim(), DOUBT_REMINDER);
    assert_eq!(events(), logged, "a doubt is not counted as a correction");

    let rule = sb.run_sai(
        &["memory", "nudge"],
        Some(
            r#"{"hook_event_name":"UserPromptSubmit","prompt":"That lock is a leftover of the release. Run ./db.sh unlock before every migration."}"#,
        ),
        &[],
    );
    assert!(rule.status.success());
    assert_eq!(stdout_str(&rule).trim(), RULE_REMINDER);
    assert_eq!(events(), logged, "a rule is not counted as a correction");

    let malformed = sb.run_sai(&["memory", "nudge"], Some("{{{not json"), &[]);
    assert!(malformed.status.success());
    assert_eq!(stdout_str(&malformed), "");
    assert_eq!(malformed.stderr, b"");
}

#[test]
fn nudge_cursor_payloads_use_its_fields_and_schema() {
    let sb = NudgeSandbox::new("cursor");

    // `beforeSubmitPrompt` cannot carry context, so it only allows the prompt.
    let correction = sb.run_sai(
        &["memory", "nudge"],
        Some(
            r#"{"hook_event_name":"beforeSubmitPrompt","conversation_id":"conv-1","cursor_version":"2.4.1","workspace_roots":["/tmp"],"prompt":"No hagas eso, usa bun"}"#,
        ),
        &[],
    );
    assert!(correction.status.success());
    let allowed: serde_json::Value =
        serde_json::from_slice(&correction.stdout).expect("cursor allow json");
    assert_eq!(allowed["continue"], true);

    let transcript = sb.root.join("conversation-1.jsonl");
    fs::write(
        &transcript,
        [
            r#"{"type":"user","message":{"content":"Te dije que uses pnpm"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Edit","input":{}}]}}"#,
        ]
        .join("\n"),
    )
    .expect("write transcript");

    let stop = serde_json::json!({
        "hook_event_name": "stop",
        "conversation_id": "conv-1",
        "cursor_version": "2.4.1",
        "workspace_roots": [sb.root],
        "transcript_path": transcript,
        "loop_count": 0,
    })
    .to_string();
    let first = sb.run_sai(&["memory", "nudge"], Some(&stop), &[]);
    assert!(first.status.success());
    let followup: serde_json::Value =
        serde_json::from_slice(&first.stdout).expect("cursor follow-up json");
    assert_eq!(followup["followup_message"], STOP_REMINDER);
    assert!(sb.root.join("data/nudged/conv-1").is_file());
    assert!(!sb.db_path().exists(), "stop nudge must not touch the DB");

    let again = sb.run_sai(&["memory", "nudge"], Some(&stop), &[]);
    assert!(again.status.success());
    assert_eq!(stdout_str(&again), "");

    // Cursor's own loop count already followed up: stay quiet.
    let looped = serde_json::json!({
        "hook_event_name": "stop",
        "conversation_id": "conv-2",
        "cursor_version": "2.4.1",
        "transcript_path": transcript,
        "loop_count": 1,
    })
    .to_string();
    let looped_out = sb.run_sai(&["memory", "nudge"], Some(&looped), &[]);
    assert!(looped_out.status.success());
    assert_eq!(stdout_str(&looped_out), "");
    assert!(!sb.root.join("data/nudged/conv-2").exists());
}

#[test]
fn gemini_and_antigravity_reminders_follow_their_envelopes() {
    let sb = NudgeSandbox::new("dialects");

    // Gemini's BeforeAgent adds context as JSON, never plain text.
    let gemini = sb.run_env(
        &["memory", "nudge"],
        Some(
            r#"{"hook_event_name":"BeforeAgent","session_id":"g1","cwd":"/tmp","prompt":"No hagas eso, usa pnpm"}"#,
        ),
        &[("SAISPACE_HOOK_DIALECT", "gemini")],
    );
    assert!(gemini.status.success());
    let value: serde_json::Value = serde_json::from_slice(&gemini.stdout).expect("gemini json");
    assert_eq!(
        value["hookSpecificOutput"]["additionalContext"],
        CORRECTION_REMINDER
    );

    // Antigravity names the session and the prompt in camelCase.
    let antigravity = sb.run_env(
        &["memory", "nudge"],
        Some(
            r#"{"hookEventName":"BeforeAgent","conversationId":"ag-1","workspacePaths":["/tmp"],"lastUserInput":"No hagas eso, usa pnpm"}"#,
        ),
        &[("SAISPACE_HOOK_DIALECT", "antigravity")],
    );
    assert!(antigravity.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&antigravity.stdout).expect("antigravity json");
    assert_eq!(
        value["injectSteps"][0]["systemMessage"]["systemMessage"],
        CORRECTION_REMINDER
    );

    // Windows shells cannot set the variable inline: the flag says the same.
    let flag = sb.run_env(
        &["memory", "nudge", "--dialect", "gemini"],
        Some(
            r#"{"hook_event_name":"BeforeAgent","session_id":"g2","cwd":"/tmp","prompt":"No hagas eso, usa pnpm"}"#,
        ),
        &[],
    );
    assert_eq!(flag.stdout, gemini.stdout);
    let index = sb.run_env(
        &["memory", "context", "--dialect", "gemini"],
        Some("{}"),
        &[],
    );
    let index: serde_json::Value = serde_json::from_slice(&index.stdout).expect("gemini json");
    assert!(index["hookSpecificOutput"]["additionalContext"].is_string());

    // Later model calls of the same turn carry the same prompt: no repeat.
    let later = sb.run_env(
        &["memory", "nudge"],
        Some(
            r#"{"hookEventName":"PreInvocation","conversationId":"ag-1","invocationNum":2,"workspacePaths":["/tmp"],"lastUserInput":"No hagas eso, usa pnpm"}"#,
        ),
        &[("SAISPACE_HOOK_DIALECT", "antigravity")],
    );
    assert!(later.status.success());
    assert_eq!(String::from_utf8_lossy(&later.stdout).trim(), "");

    // Copilot drops command output on prompt submission, so it just lets the
    // prompt through while the correction is counted.
    let copilot = sb.run_env(
        &["memory", "nudge"],
        Some(
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"cp-1","cwd":"/tmp","prompt":"No hagas eso, usa pnpm"}"#,
        ),
        &[("SAISPACE_HOOK_DIALECT", "copilot")],
    );
    assert!(copilot.status.success());
    let value: serde_json::Value = serde_json::from_slice(&copilot.stdout).expect("copilot json");
    assert_eq!(value, serde_json::json!({}));
}

#[test]
fn nudge_stop_blocks_once_per_session_and_respects_saves_and_stop_hook_active() {
    let sb = NudgeSandbox::new("stop");
    let transcript = sb.root.join("session-1.jsonl");
    let unsaved = [
        r#"{"type":"user","message":{"content":"Te dije que uses pnpm"}}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Edit","input":{}}]}}"#,
    ]
    .join("\n");
    fs::write(&transcript, unsaved).expect("write transcript");

    let active_payload = serde_json::json!({
        "hook_event_name": "Stop",
        "session_id": "sess-1",
        "transcript_path": transcript,
        "stop_hook_active": true,
    })
    .to_string();
    let skipped_active = sb.run_sai(&["memory", "nudge"], Some(&active_payload), &[]);
    assert!(skipped_active.status.success());
    assert_eq!(stdout_str(&skipped_active), "");

    let stop_payload = serde_json::json!({
        "hook_event_name": "Stop",
        "session_id": "sess-1",
        "transcript_path": transcript,
        "stop_hook_active": false,
    })
    .to_string();
    let first_stop = sb.run_sai(&["memory", "nudge"], Some(&stop_payload), &[]);
    assert!(first_stop.status.success());
    let decision: serde_json::Value =
        serde_json::from_slice(&first_stop.stdout).expect("block json");
    assert_eq!(decision["decision"], "block");
    assert_eq!(decision["reason"], STOP_REMINDER);
    assert!(sb.root.join("data/nudged/sess-1").is_file());
    assert!(!sb.db_path().exists(), "stop nudge must not touch DB");

    let second_stop = sb.run_sai(&["memory", "nudge"], Some(&stop_payload), &[]);
    assert!(second_stop.status.success());
    assert_eq!(stdout_str(&second_stop), "");

    let failing_tools = [
        r#"{"type":"user","message":{"content":"revisa esto"}}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":true,"content":"Exit code 1\ncompile failed"}]}}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":true,"content":"Exit code 2\nno such file: a.rs"}]}}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":true,"content":"Exit code 101\nlinker not found"}]}}"#,
    ]
    .join("\n");
    let transcript_2 = sb.root.join("session-2.jsonl");
    fs::write(&transcript_2, failing_tools).expect("write transcript 2");
    let fail_payload = serde_json::json!({
        "hook_event_name": "Stop",
        "session_id": "sess-2",
        "transcript_path": transcript_2,
        "stop_hook_active": false,
    })
    .to_string();
    let fail_stop = sb.run_sai(&["memory", "nudge"], Some(&fail_payload), &[]);
    assert!(fail_stop.status.success());
    assert_eq!(
        stdout_str(&fail_stop),
        "",
        "ordinary failures are no lesson"
    );
    assert!(!sb.root.join("data/nudged/sess-2").exists());

    let saved = [
        r#"{"type":"user","message":{"content":"No hagas eso"}}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__saispace__save_memory","input":{}}]}}"#,
    ]
    .join("\n");
    let transcript_3 = sb.root.join("session-3.jsonl");
    fs::write(&transcript_3, saved).expect("write transcript 3");
    let saved_payload = serde_json::json!({
        "hook_event_name": "Stop",
        "session_id": "sess-3",
        "transcript_path": transcript_3,
    })
    .to_string();
    let saved_stop = sb.run_sai(&["memory", "nudge"], Some(&saved_payload), &[]);
    assert!(saved_stop.status.success());
    assert_eq!(stdout_str(&saved_stop), "");

    let traversal_payload = serde_json::json!({
        "hook_event_name": "Stop",
        "session_id": "../escape",
        "transcript_path": transcript,
        "stop_hook_active": false,
    })
    .to_string();
    let traversal = sb.run_sai(&["memory", "nudge"], Some(&traversal_payload), &[]);
    assert!(traversal.status.success());
    assert_eq!(stdout_str(&traversal), "");
    assert!(!sb.root.join("escape").exists());
}

#[allow(clippy::too_many_lines)] // one end-to-end scenario reads best in one piece
#[test]
fn nudge_logs_kpi_events_and_rotates_over_5mb() {
    let sb = NudgeSandbox::new("kpi-log");
    let log_path = sb.root.join("data/kpi-events.jsonl");
    let rotated_path = sb.root.join("data/kpi-events.jsonl.1");

    let correction = sb.run_sai(
        &["memory", "nudge"],
        Some(r#"{"hook_event_name":"UserPromptSubmit","session_id":"s-kpi","prompt":"No hagas eso"}"#),
        &[],
    );
    assert!(correction.status.success());

    let neutral = sb.run_sai(
        &["memory", "nudge"],
        Some(r#"{"hook_event_name":"UserPromptSubmit","session_id":"s-kpi","prompt":"ok sigue"}"#),
        &[],
    );
    assert!(neutral.status.success());

    let transcript = sb.root.join("s-kpi.jsonl");
    fs::write(
        &transcript,
        r#"{"type":"user","message":{"content":"No hagas eso"}}"#,
    )
    .expect("write transcript");
    let stop_payload = serde_json::json!({
        "hook_event_name": "Stop",
        "session_id": "s-kpi",
        "transcript_path": transcript,
        "stop_hook_active": false,
    })
    .to_string();
    assert!(
        sb.run_sai(&["memory", "nudge"], Some(&stop_payload), &[])
            .status
            .success()
    );

    // Second stop with stop_hook_active=true still logs an event with blocked=false.
    let second_payload = serde_json::json!({
        "hook_event_name": "Stop",
        "session_id": "s-kpi",
        "transcript_path": transcript,
        "stop_hook_active": true,
    })
    .to_string();
    assert!(
        sb.run_sai(&["memory", "nudge"], Some(&second_payload), &[])
            .status
            .success()
    );

    let raw = fs::read_to_string(&log_path).expect("read kpi log");
    let lines: Vec<serde_json::Value> = raw
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid json line"))
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["event"], "correction");
    assert_eq!(lines[0]["session_id"], "s-kpi");
    assert_eq!(lines[1]["event"], "stop");
    assert_eq!(lines[1]["corrections"], 1);
    assert_eq!(lines[1]["saved"], false);
    assert_eq!(lines[1]["blocked"], true);
    assert_eq!(lines[2]["event"], "stop");
    assert_eq!(lines[2]["blocked"], false);
    assert!(!sb.db_path().exists(), "nudge must never create DB");

    // Exceed 5 MB and trigger rotation.
    fs::write(&log_path, vec![b'x'; 5 * 1024 * 1024 + 10]).expect("write big log");
    let rotate_trigger = sb.run_sai(
        &["memory", "nudge"],
        Some(r#"{"hook_event_name":"UserPromptSubmit","prompt":"No uses eso"}"#),
        &[],
    );
    assert!(rotate_trigger.status.success());
    assert!(!rotated_path.exists(), "must never use legacy .jsonl.1");

    let list_rotated = || -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = fs::read_dir(sb.root.join("data"))
            .expect("read data dir")
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                let is_jsonl = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("jsonl"));
                is_jsonl
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n != "kpi-events.jsonl" && n.starts_with("kpi-events."))
            })
            .collect();
        files.sort();
        files
    };

    let first_rotated = list_rotated();
    assert_eq!(first_rotated.len(), 1);
    let new_raw = fs::read_to_string(&log_path).expect("read rotated fresh log");
    assert_eq!(new_raw.lines().count(), 1);

    // Second rotation creates a second unique rotated file without overwriting the first.
    fs::write(&log_path, vec![b'y'; 5 * 1024 * 1024 + 10]).expect("write second big log");
    let rotate_trigger_2 = sb.run_sai(
        &["memory", "nudge"],
        Some(r#"{"hook_event_name":"UserPromptSubmit","prompt":"Para de usar eso"}"#),
        &[],
    );
    assert!(rotate_trigger_2.status.success());
    let second_rotated = list_rotated();
    assert_eq!(second_rotated.len(), 2);

    // Rotated files older than 35 days are pruned; recent ones and kpi-events.jsonl stay.
    let expired_by_name = sb.root.join("data/kpi-events.1000.99.jsonl");
    fs::write(&expired_by_name, "{\"event\":\"correction\"}\n").expect("write expired");
    let recent_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("epoch")
        .as_millis()
        .saturating_sub(5 * 86_400 * 1_000);
    let recent_rotated = sb
        .root
        .join(format!("data/kpi-events.{recent_ms}.77.jsonl"));
    fs::write(&recent_rotated, "{\"event\":\"correction\"}\n").expect("write recent");

    let prune_trigger = sb.run_sai(
        &["memory", "nudge"],
        Some(r#"{"hook_event_name":"UserPromptSubmit","prompt":"No hagas eso tampoco"}"#),
        &[],
    );
    assert!(prune_trigger.status.success());
    assert!(
        !expired_by_name.exists(),
        "expired rotated log must be pruned"
    );
    assert!(recent_rotated.is_file(), "recent rotated log must stay");
    assert!(log_path.is_file(), "active kpi-events.jsonl must stay");
}

#[test]
fn setup_claude_respects_claude_config_dir_and_uninstalls() {
    let sb = NudgeSandbox::new("setup-claude");
    let custom_dir = sb.root.join("custom-claude");

    let install = sb.run_sai(
        &["setup", "claude"],
        None,
        &[("CLAUDE_CONFIG_DIR", &custom_dir), ("PATH", &sb.root)],
    );
    assert!(install.status.success());
    assert!(custom_dir.join("settings.json").is_file());

    let uninstall = sb.run_sai(
        &["setup", "claude", "--uninstall"],
        None,
        &[("CLAUDE_CONFIG_DIR", &custom_dir), ("PATH", &sb.root)],
    );
    assert!(uninstall.status.success());
    assert!(
        !custom_dir.join("settings.json").exists(),
        "the settings.json sai created goes away once empty"
    );
}

#[test]
fn setup_cursor_hooks_writes_the_user_hooks_file_and_uninstalls() {
    let sb = NudgeSandbox::new("setup-cursor");
    let hooks = sb.root.join(".cursor/hooks.json");

    let install = sb.run_sai(&["setup", "cursor-hooks"], None, &[]);
    assert!(install.status.success(), "{}", stdout_str(&install));
    let value: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&hooks).expect("hooks.json")).expect("json");
    assert_eq!(value["version"], 1);
    let (context, nudge) = if cfg!(windows) {
        (
            "sai memory context --dialect cursor",
            "sai memory nudge --dialect cursor",
        )
    } else {
        (
            "SAISPACE_HOOK_DIALECT=cursor sai memory context 2>/dev/null || true",
            "SAISPACE_HOOK_DIALECT=cursor sai memory nudge 2>/dev/null || true",
        )
    };
    assert_eq!(
        value["hooks"]["sessionStart"][0]["command"], context,
        "session start"
    );
    assert_eq!(
        value["hooks"]["postToolUseFailure"][0]["command"], nudge,
        "failed tool"
    );

    let again = sb.run_sai(&["setup", "cursor-hooks"], None, &[]);
    assert!(again.status.success());
    assert!(stdout_str(&again).contains("already set up"));

    let uninstall = sb.run_sai(&["setup", "cursor-hooks", "--uninstall"], None, &[]);
    assert!(uninstall.status.success());
    assert!(!hooks.exists(), "the hooks.json sai created goes away");
}

#[test]
fn stop_names_repeated_errors_and_suggests_a_trigger() {
    let sb = NudgeSandbox::new("repeat");
    let fail = r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":true,"content":"Exit code 144"}]}}"#;
    let transcript = sb.root.join("t.jsonl");
    fs::write(&transcript, format!("{fail}\n{fail}\n")).expect("write transcript");
    let payload = serde_json::json!({
        "hook_event_name": "Stop",
        "session_id": "repeat-1",
        "transcript_path": transcript.display().to_string(),
    })
    .to_string();
    let out = sb.run_sai(&["memory", "nudge"], Some(&payload), &[]);
    assert!(out.status.success());
    let value: serde_json::Value =
        serde_json::from_str(stdout_str(&out).trim()).expect("block json");
    assert_eq!(value["decision"], "block");
    let reason = value["reason"].as_str().expect("reason");
    assert!(reason.starts_with(STOP_REMINDER), "{reason}");
    assert!(reason.contains("`exit code 144` (2 times)"), "{reason}");
    assert!(reason.contains("--trigger"), "{reason}");
}

#[test]
fn a_session_reads_the_whole_question_once() {
    let sb = NudgeSandbox::new("asked");
    let list = sb.run_sai(&["memory", "list"], None, &[]);
    assert!(list.status.success() && sb.db_path().exists());
    let ask = |session: &str| {
        let payload = serde_json::json!({
            "hook_event_name": "UserPromptSubmit", "session_id": session, "prompt": "No hagas eso, usa bun",
        });
        let out = sb.run_sai(&["memory", "nudge"], Some(&payload.to_string()), &[]);
        stdout_str(&out).trim().to_string()
    };
    assert_eq!(ask("s1"), CORRECTION_REMINDER);
    assert_eq!(ask("s1"), CORRECTION_REMINDER_AGAIN);
    assert_eq!(ask("s2"), CORRECTION_REMINDER);
    let compacted = r#"{"hook_event_name":"SessionStart","session_id":"s1","source":"compact"}"#;
    sb.run_sai(&["memory", "context"], Some(compacted), &[]);
    assert_eq!(ask("s1"), CORRECTION_REMINDER, "it left the context");
}

#[test]
fn a_doubt_gets_one_short_line_and_does_not_use_up_the_whole_question() {
    let sb = NudgeSandbox::new("doubt");
    let list = sb.run_sai(&["memory", "list"], None, &[]);
    assert!(list.status.success() && sb.db_path().exists());
    let ask = |prompt: &str| {
        let payload = serde_json::json!({
            "hook_event_name": "UserPromptSubmit", "session_id": "s1", "prompt": prompt,
        });
        let out = sb.run_sai(&["memory", "nudge"], Some(&payload.to_string()), &[]);
        stdout_str(&out).trim().to_string()
    };
    let doubt = "I said the footer, not the header";
    assert_eq!(ask(doubt), DOUBT_REMINDER);
    assert_eq!(ask("No hagas eso, usa bun"), CORRECTION_REMINDER);
    assert_eq!(ask("No hagas eso, usa bun"), CORRECTION_REMINDER_AGAIN);
    assert_eq!(ask(doubt), DOUBT_REMINDER);
}

#[test]
fn an_error_that_came_back_asks_until_its_fix_is_saved() {
    let sb = NudgeSandbox::new("owed");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench/fixtures/transcripts");
    for (name, asks) in [
        ("05_three_failed_tools_unsaved", false),
        ("13_repeated_error_unsaved", true),
        ("14_repeated_error_then_save", false),
    ] {
        let payload = serde_json::json!({
            "hook_event_name": "Stop",
            "session_id": name,
            "transcript_path": fixtures.join(name).with_extension("jsonl"),
        });
        let out = sb.run_sai(&["memory", "nudge"], Some(&payload.to_string()), &[]);
        assert_eq!(!stdout_str(&out).is_empty(), asks, "{name}");
    }
}
