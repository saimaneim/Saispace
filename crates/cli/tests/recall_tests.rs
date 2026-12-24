use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// Host variables the test runner may inherit (it often runs inside Claude
/// Code or T3 Code): cleared so host detection is deterministic.
const HOST_VARS: &[&str] = &[
    "T3CODE_THREAD_ID",
    "T3CODE_CLI_PATH",
    "CLAUDECODE",
    "OPENCODE",
    "OPENCODE_BIN_PATH",
    "OPENCODE_SESSION_ID",
    "CODEX_HOME",
    "CODEX_SANDBOX",
    "GEMINI_CLI",
    "SAISPACE_HOST",
    "CLAUDE_CONFIG_DIR",
    "XDG_DATA_HOME",
];

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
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
        let root = std::env::temp_dir().join(format!("sai-recall-{tag}-{n}"));
        fs::create_dir_all(root.join("work/proj/.git")).expect("mkdir sandbox");
        fs::write(
            root.join("work/proj/.git").join("HEAD"),
            "ref: refs/heads/main\n",
        )
        .expect("git head");
        Self { root }
    }

    fn project(&self) -> PathBuf {
        self.root.join("work/proj")
    }

    fn sai(&self, args: &[&str], stdin: Option<&str>, env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_sai"));
        cmd.args(args)
            .current_dir(self.project())
            .env("SAISPACE_DB_PATH", self.root.join("data/saispace.db"))
            .env("HOME", self.root.join("home"))
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for var in HOST_VARS {
            cmd.env_remove(var);
        }
        for (k, v) in env {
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

    fn ok(&self, args: &[&str], env: &[(&str, &str)]) -> String {
        let out = self.sai(args, None, env);
        assert!(
            out.status.success(),
            "sai {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn hook(&self, payload: &serde_json::Value) -> String {
        let out = self.sai(&["memory", "nudge"], Some(&payload.to_string()), &[]);
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn hook_env(&self, payload: &serde_json::Value, env: &[(&str, &str)]) -> String {
        let out = self.sai(&["memory", "nudge"], Some(&payload.to_string()), env);
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn failure(session: &str, cwd: &str, command: &str, error: &str) -> serde_json::Value {
    serde_json::json!({
        "hook_event_name": "PostToolUseFailure",
        "session_id": session,
        "cwd": cwd,
        "tool_name": "Bash",
        "tool_input": { "command": command },
        "error": error,
    })
}

fn cursor_failure(session: &str, root: &str, command: &str, message: &str) -> serde_json::Value {
    serde_json::json!({
        "hook_event_name": "postToolUseFailure",
        "conversation_id": session,
        "cursor_version": "2.4.1",
        "workspace_roots": [root],
        "tool_name": "Shell",
        "tool_input": { "command": command },
        "error_message": message,
    })
}

#[test]
fn command_guard_denies_each_new_command_that_repeats_a_known_mistake() {
    let sb = Sandbox::new("guard");
    let cwd = sb.project().display().to_string();
    let saved = sb.ok(
        &[
            "memory",
            "save",
            "--global",
            "--kind",
            "bugfix",
            "--title",
            "pkill -f kills itself",
            "--content",
            "Learned: use pkill -f \"[p]attern\" or the PID.",
            "--trigger",
            "Exit code 144",
            "--trigger",
            r#"cmd:\bpkill\s+-f\s+["']?[^\["'\s]"#,
        ],
        &[],
    );
    assert!(saved.contains("cmd:"), "{saved}");
    let pre = |session: &str, command: &str| {
        serde_json::json!({
            "hook_event_name": "PreToolUse",
            "session_id": session,
            "cwd": cwd,
            "tool_name": "Bash",
            "tool_input": { "command": command },
        })
    };

    let denied = sb.hook(&pre("s1", "pkill -f vite"));
    let value: serde_json::Value = serde_json::from_str(denied.trim()).expect("guard json");
    assert_eq!(value["hookSpecificOutput"]["permissionDecision"], "deny");
    let reason = value["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .expect("reason");
    assert!(reason.contains("[p]attern"), "{reason}");

    // The fixed command passes, and a repeat in the same session is intended.
    assert_eq!(sb.hook(&pre("s2", "pkill -f \"[v]ite\"")).trim(), "");
    assert_eq!(sb.hook(&pre("s1", "pkill -f vite")).trim(), "");
    assert_eq!(sb.hook(&pre("s1", "pkill  -f   vite")).trim(), "");

    // Another command with the same mistake is stopped again, up to the cap.
    let denied = |session: &str, command: &str| sb.hook(&pre(session, command)).contains("deny");
    assert!(denied("s1", "pkill -f node"));
    assert!(denied("s1", "pkill -f bun"));
    assert!(
        !denied("s1", "pkill -f deno"),
        "the cap lets a broad guard rest"
    );

    // A command that only mentions the mistake does not make it.
    assert!(!denied("s4", "git commit -m 'drop pkill -f vite'"));
    assert!(!denied("s4", "cat > notes.md <<'EOF'\npkill -f vite\nEOF"));
    assert!(denied("s4", "ssh host 'pkill -f vite'"));

    // The guard never recalls after the fact on its own.
    let post = serde_json::json!({
        "hook_event_name": "PostToolUseFailure",
        "session_id": "s3",
        "cwd": cwd,
        "tool_name": "Bash",
        "tool_input": { "command": "echo pkill -f vite" },
        "error": "boom",
    });
    assert_eq!(sb.hook(&post).trim(), "");
}

#[test]
fn a_guard_that_only_warns_lets_the_command_run_and_says_it_once() {
    let sb = Sandbox::new("guard-warn");
    let cwd = sb.project().display().to_string();
    sb.ok(
        &[
            "memory",
            "save",
            "--global",
            "--kind",
            "bugfix",
            "--title",
            "git clean removes the env files",
            "--content",
            "Learned: run git clean -n first.",
            "--trigger",
            r"cmd-warn:\bgit\s+clean",
        ],
        &[],
    );
    let pre = |session: &str| {
        serde_json::json!({
            "hook_event_name": "PreToolUse",
            "session_id": session,
            "cwd": cwd,
            "tool_name": "Bash",
            "tool_input": { "command": "git clean -fdx" },
        })
    };
    let warned = sb.hook(&pre("s1"));
    let value: serde_json::Value = serde_json::from_str(warned.trim()).expect("json");
    let output = &value["hookSpecificOutput"];
    assert_eq!(output["hookEventName"], "PreToolUse");
    assert!(output.get("permissionDecision").is_none(), "{warned}");
    let context = output["additionalContext"].as_str().expect("context");
    assert!(context.contains("git clean -n first"), "{context}");
    assert_eq!(sb.hook(&pre("s1")).trim(), "");
    assert!(sb.hook(&pre("s2")).contains("git clean -n first"));
}

#[test]
fn cursor_tool_events_get_additional_context_and_use_workspace_roots() {
    let sb = Sandbox::new("cursor");
    let cwd = sb.project().display().to_string();
    let saved = sb.ok(
        &[
            "memory",
            "save",
            "--global",
            "--kind",
            "bugfix",
            "--title",
            "pkill -f se mata a sí mismo",
            "--content",
            "What: exit 144.\nLearned: usa pkill -f \"[p]atrón\" o el PID.",
            "--trigger",
            "Exit code 144",
        ],
        &[],
    );
    assert!(saved.contains("triggers: exit code 144"), "{saved}");

    let first = sb.hook(&cursor_failure(
        "conv-1",
        &cwd,
        "pkill -f server",
        "Exit code 144",
    ));
    let value: serde_json::Value = serde_json::from_str(first.trim()).expect("cursor hook json");
    assert!(
        value.get("hookSpecificOutput").is_none(),
        "Cursor reads additional_context, not Claude's nested output"
    );
    let context = value["additional_context"].as_str().expect("context");
    assert!(context.contains("pkill -f se mata a sí mismo"), "{context}");

    // Once per conversation; another conversation gets it again.
    assert_eq!(
        sb.hook(&cursor_failure(
            "conv-1",
            &cwd,
            "pkill -f x",
            "Exit code 144"
        ))
        .trim(),
        ""
    );
    assert!(
        sb.hook(&cursor_failure(
            "conv-2",
            &cwd,
            "pkill -f x",
            "Exit code 144"
        ))
        .contains("additional_context")
    );

    // `postToolUse` sends its result as a JSON string in `tool_output`.
    let success = serde_json::json!({
        "hook_event_name": "postToolUse",
        "conversation_id": "conv-3",
        "cursor_version": "2.4.1",
        "workspace_roots": [cwd],
        "tool_name": "Shell",
        "tool_input": { "command": "make" },
        "tool_output": "{\"exitCode\":1,\"stderr\":\"Exit code 144\"}",
    });
    assert!(sb.hook(&success).contains("additional_context"));
}

#[test]
fn gemini_and_antigravity_recall_in_their_own_envelopes() {
    let sb = Sandbox::new("gemini-recall");
    let cwd = sb.project().display().to_string();
    sb.ok(
        &[
            "memory",
            "save",
            "--global",
            "--kind",
            "bugfix",
            "--title",
            "pkill -f se mata a sí mismo",
            "--content",
            "What: exit 144.\nLearned: usa pkill -f \"[p]atrón\" o el PID.",
            "--trigger",
            "Exit code 144",
        ],
        &[],
    );

    let gemini = serde_json::json!({
        "hook_event_name": "AfterTool",
        "session_id": "g-1",
        "cwd": cwd,
        "tool_name": "run_shell_command",
        "tool_input": { "command": "pkill -f server" },
        "tool_response": {
            "llmContent": "Exit code 144",
            "returnDisplay": "Exit code 144",
            "error": "Exit code 144",
        },
    });
    let out = sb.hook_env(&gemini, &[("SAISPACE_HOOK_DIALECT", "gemini")]);
    let value: serde_json::Value = serde_json::from_str(out.trim()).expect("gemini json");
    assert_eq!(value["hookSpecificOutput"]["hookEventName"], "PostToolUse");
    let context = value["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("additionalContext");
    assert!(context.contains("pkill -f se mata a sí mismo"), "{context}");

    // Antigravity appends the lesson to the failed tool's own output.
    let antigravity = serde_json::json!({
        "hookEventName": "PostToolUse",
        "conversationId": "ag-1",
        "workspacePaths": [cwd],
        "toolCall": { "name": "run_command", "args": { "CommandLine": "pkill -f x" } },
        "result": "Terminated",
        "error": "Exit code 144",
    });
    let out = sb.hook_env(&antigravity, &[("SAISPACE_HOOK_DIALECT", "antigravity")]);
    let value: serde_json::Value = serde_json::from_str(out.trim()).expect("antigravity json");
    let overwritten = value["overwriteResult"].as_str().expect("overwriteResult");
    assert!(overwritten.starts_with("Terminated\n\n"), "{overwritten}");
    assert!(
        overwritten.contains("pkill -f se mata a sí mismo"),
        "{overwritten}"
    );

    // A call that worked and prints the error recalls nothing.
    let printed = serde_json::json!({
        "hookEventName": "PostToolUse",
        "conversationId": "ag-2",
        "workspacePaths": [cwd],
        "toolCall": { "name": "run_command", "args": { "CommandLine": "cat notes.md" } },
        "result": "we saw Exit code 144 yesterday",
        "error": "",
    });
    assert_eq!(
        sb.hook_env(&printed, &[("SAISPACE_HOOK_DIALECT", "antigravity")])
            .trim(),
        ""
    );

    // Copilot reads `additionalContext` for tool events.
    let copilot = serde_json::json!({
        "hook_event_name": "PostToolUseFailure",
        "session_id": "cp-2",
        "cwd": cwd,
        "tool_name": "Bash",
        "tool_input": { "command": "pkill -f x" },
        "error": "Exit code 144",
    });
    let out = sb.hook_env(&copilot, &[("SAISPACE_HOOK_DIALECT", "copilot")]);
    let value: serde_json::Value = serde_json::from_str(out.trim()).expect("copilot json");
    assert!(
        value["additionalContext"]
            .as_str()
            .expect("additionalContext")
            .contains("pkill -f se mata a sí mismo")
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn recalls_a_lesson_once_per_session_when_its_error_repeats() {
    let sb = Sandbox::new("error");
    let cwd = sb.project().display().to_string();
    let saved = sb.ok(
        &[
            "memory",
            "save",
            "--global",
            "--kind",
            "bugfix",
            "--title",
            "pkill -f se mata a sí mismo",
            "--content",
            "What: exit 144.\nLearned: usa pkill -f \"[p]atrón\" o el PID.",
            "--trigger",
            "Exit code 144",
        ],
        &[],
    );
    assert!(saved.contains("triggers: exit code 144"), "{saved}");

    let first = sb.hook(&failure("s1", &cwd, "pkill -f server", "Exit code 144"));
    let value: serde_json::Value = serde_json::from_str(first.trim()).expect("hook json");
    assert_eq!(
        value["hookSpecificOutput"]["hookEventName"],
        "PostToolUseFailure"
    );
    let context = value["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("context");
    assert!(context.contains("pkill -f se mata a sí mismo"), "{context}");
    assert!(
        context.contains("usa pkill -f \"[p]atrón\" o el PID."),
        "the Learned line is what comes back: {context}"
    );

    // Same session: already shown, stays quiet. A new session gets it again.
    assert_eq!(
        sb.hook(&failure("s1", &cwd, "pkill -f x", "Exit code 144"))
            .trim(),
        ""
    );
    assert!(
        sb.hook(&failure("s2", &cwd, "pkill -f x", "Exit code 144"))
            .contains("additionalContext")
    );

    // Unrelated error, saving the lesson itself, and file reads: no recall.
    assert_eq!(
        sb.hook(&failure("s3", &cwd, "ls", "Exit code 2\nls: cannot access"))
            .trim(),
        ""
    );
    assert_eq!(
        sb.hook(&failure(
            "s4",
            &cwd,
            "sai memory save --trigger 'Exit code 144'",
            "Exit code 144"
        ))
        .trim(),
        ""
    );
    let read = serde_json::json!({
        "hook_event_name": "PostToolUse",
        "session_id": "s5",
        "cwd": cwd,
        "tool_name": "Read",
        "tool_input": { "file_path": "notes.md" },
        "tool_response": { "file": { "content": "we saw Exit code 144 yesterday" } },
    });
    assert_eq!(sb.hook(&read).trim(), "");

    // A failed edit of a file that quotes the error recalls nothing: only the
    // content tool's own error counts.
    let edit = serde_json::json!({
        "hook_event_name": "PostToolUseFailure",
        "session_id": "s5b",
        "cwd": cwd,
        "tool_name": "Edit",
        "tool_input": { "file_path": "notes.md", "new_string": "Exit code 144 al usar pkill" },
        "error": "File has been modified since read",
    });
    assert_eq!(sb.hook(&edit).trim(), "");

    // No session id: no once-per-session guard, so no recall.
    let mut anonymous = failure("s0", &cwd, "pkill -f x", "Exit code 144");
    anonymous
        .as_object_mut()
        .expect("object")
        .remove("session_id");
    assert_eq!(sb.hook(&anonymous).trim(), "");

    // A successful Bash call whose output carries the error still recalls.
    let ssh = sb.ok(
        &[
            "memory",
            "save",
            "--title",
            "Clave SSH con passphrase",
            "--content",
            "Learned: pide al usuario ejecutar ssh-add en su terminal.",
            "--trigger",
            "Permission denied (publickey)",
        ],
        &[],
    );
    assert!(ssh.contains("triggers"), "{ssh}");
    let success = serde_json::json!({
        "hook_event_name": "PostToolUse",
        "session_id": "s6",
        "cwd": cwd,
        "tool_name": "Bash",
        "tool_input": { "command": "ssh root@host ls" },
        "tool_response": { "stdout": "", "stderr": "root@1.2.3.4: Permission denied (publickey).\n" },
    });
    assert!(sb.hook(&success).contains("Clave SSH con passphrase"));

    // A command that quotes the error (a heredoc, a fixture) but fails for
    // another reason recalls nothing: only the tool's answer counts.
    let quoting = serde_json::json!({
        "hook_event_name": "PostToolUseFailure",
        "session_id": "s6c",
        "cwd": cwd,
        "tool_name": "Bash",
        "tool_input": { "command": "cat > f.ts <<'EOF'\nPermission denied (publickey)\nEOF\ncurl localhost:1" },
        "error": "Exit code 7",
    });
    assert_eq!(sb.hook(&quoting).trim(), "");

    // Listing the lessons (their ids in the output) is not the error.
    let listing = serde_json::json!({
        "hook_event_name": "PostToolUse",
        "session_id": "s6b",
        "cwd": cwd,
        "tool_name": "Bash",
        "tool_input": { "command": "sh seed.sh" },
        "tool_response": { "stdout": format!("{} Clave SSH: Permission denied (publickey)", ssh.split_whitespace().next().unwrap_or_default()) },
    });
    assert_eq!(sb.hook(&listing).trim(), "");

    // A command that succeeded and prints the error on stdout (`grep`, `cat`,
    // `git diff` over code that quotes it) is reading, not failing.
    let printed = serde_json::json!({
        "hook_event_name": "PostToolUse",
        "session_id": "s6d",
        "cwd": cwd,
        "tool_name": "Bash",
        "tool_input": { "command": "grep -rn publickey tests" },
        "tool_response": { "stdout": "tests/a.rs:3: Permission denied (publickey)", "stderr": "" },
    });
    assert_eq!(sb.hook(&printed).trim(), "");

    // Output that quotes the lesson's title is the lesson being shown.
    let titled = serde_json::json!({
        "hook_event_name": "PostToolUseFailure",
        "session_id": "s6e",
        "cwd": cwd,
        "tool_name": "Bash",
        "tool_input": { "command": "cat lessons.txt && false" },
        "error": "Clave SSH con passphrase: Permission denied (publickey)",
    });
    assert_eq!(sb.hook(&titled).trim(), "");

    // The project lesson does not leak into another project.
    let other = sb.root.join("work/other");
    fs::create_dir_all(other.join(".git")).expect("mkdir other");
    fs::write(other.join(".git").join("HEAD"), "ref: refs/heads/main\n").expect("git head");
    let elsewhere = serde_json::json!({
        "hook_event_name": "PostToolUse",
        "session_id": "s7",
        "cwd": other.display().to_string(),
        "tool_name": "Bash",
        "tool_input": { "command": "ssh root@host ls" },
        "tool_response": { "stderr": "Permission denied (publickey)." },
    });
    assert_eq!(sb.hook(&elsewhere).trim(), "");

    let shown = sb.ok(
        &[
            "memory",
            "get",
            "--json",
            ssh.split_whitespace().next().unwrap_or_default(),
        ],
        &[],
    );
    let shown: serde_json::Value = serde_json::from_str(&shown).expect("get json");
    assert_eq!(shown["triggers"][0], "permission denied (publickey)");
    assert_eq!(
        shown["memory"]["use_count"], 1,
        "the recall counts as a use (get shows the count before its own)"
    );
}

#[test]
fn rejects_generic_triggers_without_saving() {
    let sb = Sandbox::new("generic");
    let out = sb.sai(
        &[
            "memory",
            "save",
            "--global",
            "--title",
            "x",
            "--content",
            "y",
            "--trigger",
            "error",
        ],
        None,
        &[],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("too generic"));
    let list = sb.ok(&["memory", "list", "--all"], &[]);
    assert!(!list.contains(" x "), "nothing saved: {list}");
}

#[test]
fn session_start_shows_host_lessons_only_inside_that_host() {
    let sb = Sandbox::new("env");
    sb.ok(
        &[
            "memory",
            "save",
            "--global",
            "--kind",
            "preference",
            "--title",
            "T3 Code no tiene TTY",
            "--content",
            "What: el `!` del chat no ejecuta.\nLearned: para passphrase o sudo, dale al usuario un comando para su terminal.",
            "--trigger",
            "env:t3code",
        ],
        &[],
    );
    let outside = sb.ok(&["memory", "context"], &[]);
    assert!(!outside.contains("## Environment"), "{outside}");
    assert!(
        outside.contains("T3 Code no tiene TTY"),
        "still a preference: {outside}"
    );

    let inside = sb.ok(&["memory", "context"], &[("T3CODE_THREAD_ID", "thread-1")]);
    assert!(inside.contains("## Environment: T3 Code"), "{inside}");
    assert!(
        inside.contains("dale al usuario un comando para su terminal"),
        "{inside}"
    );
    assert_eq!(
        inside.matches("T3 Code no tiene TTY").count(),
        1,
        "shown once, under Entorno: {inside}"
    );

    let via_plugin = sb.ok(&["memory", "context"], &[("SAISPACE_HOST", "opencode")]);
    assert!(!via_plugin.contains("## Environment"), "{via_plugin}");

    let cleared = sb.ok(
        &[
            "memory",
            "edit",
            "--no-triggers",
            &short(&outside, "T3 Code no tiene TTY"),
        ],
        &[],
    );
    assert!(cleared.contains("triggers: none"), "{cleared}");
    let after = sb.ok(&["memory", "context"], &[("T3CODE_THREAD_ID", "thread-1")]);
    assert!(!after.contains("## Environment"), "{after}");
}

/// Short id closing the index line that names `title`.
fn short(index: &str, title: &str) -> String {
    index
        .lines()
        .find(|l| l.contains(title))
        .and_then(|l| l.split([' ', '[', ']']).rfind(|word| !word.is_empty()))
        .map_or_else(String::new, str::to_string)
}

#[test]
fn tool_hooks_never_create_the_database() {
    let sb = Sandbox::new("nodb");
    let cwd = sb.project().display().to_string();
    assert_eq!(
        sb.hook(&failure("s1", &cwd, "pkill -f x", "Exit code 144"))
            .trim(),
        ""
    );
    assert!(!sb.root.join("data/saispace.db").exists());
}

fn lesson_that_recalls_on_exit_144(sb: &Sandbox) -> String {
    sb.ok(
        &[
            "memory",
            "save",
            "--global",
            "--kind",
            "bugfix",
            "--title",
            "The server kills itself",
            "--content",
            "Learned: stop it by PID.",
            "--trigger",
            "Exit code 144",
        ],
        &[],
    );
    short(
        &sb.ok(&["memory", "context"], &[]),
        "The server kills itself",
    )
}

#[test]
fn a_compaction_lets_the_lesson_show_again() {
    let sb = Sandbox::new("compact");
    let cwd = sb.project().display().to_string();
    lesson_that_recalls_on_exit_144(&sb);
    let fail = |session: &str| sb.hook(&failure(session, &cwd, "run", "Exit code 144"));
    let start = |source: &str| {
        let payload = serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": "s1",
            "cwd": cwd,
            "source": source,
        });
        let out = sb.sai(&["memory", "context"], Some(&payload.to_string()), &[]);
        assert!(out.status.success());
    };

    assert!(fail("s1").contains("stop it by PID"));
    assert_eq!(fail("s1").trim(), "", "the agent still has it in context");
    start("resume");
    assert_eq!(fail("s1").trim(), "", "a resumed session keeps its context");
    start("compact");
    assert!(fail("s1").contains("stop it by PID"));
}

#[test]
fn a_lesson_that_does_not_hold_asks_for_its_cause_to_be_fixed() {
    let sb = Sandbox::new("record");
    let cwd = sb.project().display().to_string();
    let id = lesson_that_recalls_on_exit_144(&sb);
    let fail = |session: &str| sb.hook(&failure(session, &cwd, "run", "Exit code 144"));
    assert!(!fail("s0").contains("not enough"), "no record yet");

    let log = sb.root.join("data/kpi-events.jsonl");
    let now = chrono::Utc::now();
    let mut lines = String::new();
    for session in 1..=6 {
        for (event, minutes) in [("recall", 90), ("repeat", 30)] {
            lines.push_str(
                &serde_json::json!({
                    "ts": (now - chrono::Duration::minutes(minutes)).to_rfc3339(),
                    "event": event,
                    "session_id": format!("old-{session}"),
                    "memories": [id],
                    "logs_repeats": true,
                })
                .to_string(),
            );
            lines.push('\n');
        }
    }
    std::fs::write(&log, lines).expect("write log");

    let context = fail("s9");
    assert!(
        context.contains("came back in 6 of the 6 sessions"),
        "{context}"
    );
    assert_eq!(fail("s9").trim(), "");
    let logged = std::fs::read_to_string(&log).expect("log");
    assert!(
        logged
            .lines()
            .last()
            .is_some_and(|l| l.contains("\"repeat\"")),
        "{logged}"
    );

    let report = sb.ok(&["kpi", "lessons"], &[]);
    assert!(
        report.contains(&id) && report.contains("does not hold"),
        "{report}"
    );
    let json: serde_json::Value =
        serde_json::from_str(&sb.ok(&["kpi", "lessons", "--json"], &[])).expect("json");
    assert_eq!(json[0]["came_back"], 6);
}

#[test]
fn reading_code_from_the_shell_suggests_sai_code_once_per_session() {
    let sb = Sandbox::new("codehint");
    let cwd = sb.project().display().to_string();
    let read = |session: &str, command: &str| {
        serde_json::json!({
            "hook_event_name": "PostToolUse",
            "session_id": session,
            "cwd": cwd,
            "tool_name": "Bash",
            "tool_input": { "command": command },
            "tool_response": { "stdout": "fn main() {}", "stderr": "" },
        })
    };
    assert_eq!(sb.hook(&read("s1", "cat src/main.rs")), "", "no database");
    sb.ok(
        &["memory", "save", "--title", "Seed", "--content", "x"],
        &[],
    );

    assert_eq!(sb.hook(&read("s1", "cat README.md")), "");
    let hint = sb.hook(&read("s1", "cat src/main.rs"));
    let value: serde_json::Value = serde_json::from_str(hint.trim()).expect("hint json");
    let context = value["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("context");
    assert!(context.contains("sai code <name>"), "{context}");
    assert!(context.len() < 260, "{}", context.len());
    assert_eq!(sb.hook(&read("s1", "sed -n 1,20p src/main.rs")), "");
    assert_ne!(sb.hook(&read("s2", "cat src/main.rs")), "");

    let compact = serde_json::json!({ "source": "compact", "session_id": "s1", "cwd": cwd });
    sb.sai(&["memory", "context"], Some(&compact.to_string()), &[]);
    assert_ne!(
        sb.hook(&read("s1", "cat src/main.rs")),
        "",
        "lost on compaction"
    );
}

/// A global lesson whose guard stops `pkill -f <word>`.
fn guard_pkill(sb: &Sandbox) {
    sb.ok(
        &[
            "memory",
            "save",
            "--global",
            "--kind",
            "bugfix",
            "--title",
            "pkill -f kills itself",
            "--content",
            "Learned: use the PID.",
            "--trigger",
            r"cmd:\bpkill\s+-f",
        ],
        &[],
    );
}

fn denies(sb: &Sandbox, session: &str, command: &str) -> bool {
    sb.hook(&serde_json::json!({
        "hook_event_name": "PreToolUse",
        "session_id": session,
        "cwd": sb.project().display().to_string(),
        "tool_name": "Bash",
        "tool_input": { "command": command },
    }))
    .contains("deny")
}

/// Each agent's own payload before and after a shell command, as its real CLI
/// sends it.
fn agent_payloads(agent: &str, cwd: &str, command: &str) -> (serde_json::Value, serde_json::Value) {
    match agent {
        "gemini" => {
            let call = |event: &str| {
                serde_json::json!({
                    "hook_event_name": event, "session_id": "s", "cwd": cwd,
                    "tool_name": "run_shell_command", "tool_input": { "command": command },
                })
            };
            (call("BeforeTool"), call("AfterTool"))
        }
        "cursor" => (
            serde_json::json!({
                "hook_event_name": "beforeShellExecution", "conversation_id": "s",
                "cursor_version": "3.1", "workspace_roots": [cwd], "command": command, "cwd": "",
            }),
            serde_json::json!({
                "hook_event_name": "postToolUse", "conversation_id": "s",
                "cursor_version": "3.1", "workspace_roots": [cwd],
                "tool_name": "Shell", "tool_input": { "command": command },
            }),
        ),
        "antigravity" => {
            let call = |event: &str| {
                serde_json::json!({
                    "hookEventName": event, "conversationId": "s", "cwd": cwd, "result": "ran",
                    "toolCall": { "name": "run_command", "args": { "CommandLine": command } },
                })
            };
            (call("PreToolUse"), call("PostToolUse"))
        }
        other => panic!("{other}"),
    }
}

#[test]
fn every_agent_gets_the_guard_in_its_own_words() {
    for (agent, verdict, reason) in [
        ("gemini", ("decision", "deny"), "reason"),
        ("cursor", ("permission", "deny"), "agent_message"),
        ("antigravity", ("decision", "deny"), "reason"),
    ] {
        let sb = Sandbox::new(agent);
        guard_pkill(&sb);
        let cwd = sb.project().display().to_string();
        let env = [("SAISPACE_HOOK_DIALECT", agent)];
        let (before, _) = agent_payloads(agent, &cwd, "pkill -f vite");
        let answer: serde_json::Value =
            serde_json::from_str(sb.hook_env(&before, &env).trim()).expect(agent);
        assert_eq!(answer[verdict.0], verdict.1, "{agent}: {answer}");
        let reason = answer[reason].as_str().expect(agent);
        assert!(reason.contains("use the PID"), "{agent}: {reason}");

        // Sent again it is meant, and any other command has nothing to say.
        assert_eq!(sb.hook_env(&before, &env).trim(), "", "{agent}");
        let (before, _) = agent_payloads(agent, &cwd, "ls");
        assert_eq!(sb.hook_env(&before, &env).trim(), "", "{agent}");
    }
}

/// Only Claude's schema takes context before a command runs.
#[test]
fn a_warning_waits_for_the_result_where_it_cannot_come_before() {
    for agent in ["gemini", "cursor", "antigravity"] {
        let sb = Sandbox::new(agent);
        sb.ok(
            &[
                "memory",
                "save",
                "--global",
                "--kind",
                "bugfix",
                "--title",
                "git clean removes the env files",
                "--content",
                "Learned: list them first.",
                "--trigger",
                r"cmd-warn:\bgit\s+clean",
            ],
            &[],
        );
        let cwd = sb.project().display().to_string();
        let env = [("SAISPACE_HOOK_DIALECT", agent)];
        let (before, after) = agent_payloads(agent, &cwd, "git clean -fdx");
        assert_eq!(sb.hook_env(&before, &env).trim(), "", "{agent}");
        let answer = sb.hook_env(&after, &env);
        assert!(answer.contains("list them first"), "{agent}: {answer}");
        assert_eq!(sb.hook_env(&after, &env).trim(), "", "{agent}: once");
    }
}

#[test]
fn a_guard_that_cannot_remember_its_denials_lets_the_command_through() {
    let sb = Sandbox::new("guard-unwritable");
    guard_pkill(&sb);
    let markers = sb.root.join("data/guarded");
    fs::write(&markers, "a file where the folder goes").expect("block the folder");
    assert!(!denies(&sb, "s1", "pkill -f vite"));

    fs::remove_file(&markers).expect("unblock");
    fs::create_dir_all(&markers).expect("folder");
    fs::write(markers.join("s1"), [0xff, 0xfe]).expect("unreadable marker");
    assert!(!denies(&sb, "s1", "pkill -f vite"));

    assert!(denies(&sb, "s2", "pkill -f vite"), "other sessions keep it");
}

#[test]
fn a_compaction_gives_the_guard_its_denials_back() {
    let sb = Sandbox::new("guard-compact");
    guard_pkill(&sb);
    for command in ["pkill -f a", "pkill -f b", "pkill -f c"] {
        assert!(denies(&sb, "s1", command), "{command}");
    }
    assert!(!denies(&sb, "s1", "pkill -f d"), "the cap");
    let start = |source: &str| {
        let payload = serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": "s1",
            "cwd": sb.project().display().to_string(),
            "source": source,
        });
        let out = sb.sai(&["memory", "context"], Some(&payload.to_string()), &[]);
        assert!(out.status.success());
    };
    start("resume");
    assert!(!denies(&sb, "s1", "pkill -f d"), "nothing was forgotten");
    start("compact");
    assert!(denies(&sb, "s1", "pkill -f d"));
}

#[test]
fn a_hash_that_happens_to_hold_the_id_does_not_hide_the_lesson() {
    let sb = Sandbox::new("id-in-hash");
    let cwd = sb.project().display().to_string();
    let id = lesson_that_recalls_on_exit_144(&sb);
    let hash = format!("Exit code 144\nbuilding 3f{id}9c1e");
    assert!(
        sb.hook(&failure("s1", &cwd, "make", &hash))
            .contains("stop it by PID")
    );
    let listing = format!("Exit code 144\n- some lesson [{id}]");
    assert_eq!(sb.hook(&failure("s2", &cwd, "x", &listing)).trim(), "");
}

/// Shell calls as Claude Code's transcript keeps them: `None` for a command
/// that worked, or its error.
fn write_transcript(sb: &Sandbox, calls: &[(&str, Option<&str>)]) {
    let mut lines = Vec::new();
    for (n, (command, error)) in calls.iter().enumerate() {
        let id = format!("call-{n}");
        lines.push(serde_json::json!({
            "type": "assistant",
            "cwd": sb.project().display().to_string(),
            "message": { "content": [
                { "type": "tool_use", "id": id, "name": "Bash", "input": { "command": command } }
            ]},
        }));
        lines.push(serde_json::json!({
            "type": "user",
            "message": { "content": [{
                "type": "tool_result",
                "tool_use_id": id,
                "is_error": error.is_some(),
                "content": error.unwrap_or("done"),
            }]},
        }));
    }
    let dir = sb.root.join("home/.claude/projects/proj");
    fs::create_dir_all(&dir).expect("mkdir transcripts");
    let text: Vec<String> = lines.iter().map(ToString::to_string).collect();
    fs::write(dir.join("session.jsonl"), text.join("\n")).expect("write transcript");
}

fn save_lesson(sb: &Sandbox, title: &str, content: &str, extra: &[&str]) -> String {
    let mut args = vec![
        "memory",
        "save",
        "--kind",
        "bugfix",
        "--title",
        title,
        "--content",
        content,
    ];
    args.extend(extra);
    let saved = sb.ok(&args, &[]);
    saved
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string()
}

const REJECTED: &str =
    "Exit code 1\n ! [remote rejected] main -> main (protected branch hook declined)";

/// The whole cycle: error, lesson, the error again, guard, stopped, fixed.
#[test]
fn a_lesson_whose_error_comes_back_becomes_a_guard_that_stops_it() {
    let sb = Sandbox::new("cycle");
    let cwd = sb.project().display().to_string();
    let mistake = "git push --force origin main";
    write_transcript(
        &sb,
        &[
            (mistake, Some(REJECTED)),
            ("git push origin feature", None),
            ("git status", None),
        ],
    );
    let id = save_lesson(
        &sb,
        "Force pushes to main are rejected",
        "What: never use `git push --force`.\nLearned: use `git push --force-with-lease` on your own branch.",
        &["--trigger", "protected branch hook declined"],
    );
    let fails = || sb.hook(&failure("s1", &cwd, mistake, REJECTED));

    assert!(
        fails().contains("--force-with-lease"),
        "the lesson is shown"
    );
    assert_eq!(
        fails().trim(),
        "",
        "a call of the same batch says nothing yet"
    );
    let shown = fs::File::options()
        .write(true)
        .open(sb.root.join("data/recalled/s1"))
        .expect("marker");
    shown
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
        .expect("age the marker");
    let suggestion = fails();
    assert!(
        suggestion.contains(&format!("sai lesson promote {id}")),
        "{suggestion}"
    );
    assert_eq!(fails().trim(), "", "suggested once per session");

    let plan = sb.ok(&["lesson", "promote", &id], &[]);
    assert!(plan.contains("command guard"), "{plan}");
    assert!(plan.contains("tried on 3 commands of 1"), "{plan}");
    assert!(plan.contains("covers   1 of the 1"), "{plan}");
    assert!(plan.contains("also     0 that worked"), "{plan}");
    let before = |session: &str, command: &str| {
        sb.hook(&serde_json::json!({
            "hook_event_name": "PreToolUse",
            "session_id": session,
            "cwd": cwd,
            "tool_name": "Bash",
            "tool_input": { "command": command },
        }))
    };
    assert_eq!(
        before("s2", mistake).trim(),
        "",
        "a proposal changes nothing"
    );

    sb.ok(&["lesson", "promote", &id, "--apply"], &[]);
    let warned = before("s3", mistake);
    assert!(warned.contains("additionalContext"), "{warned}");
    assert!(!warned.contains("deny"), "it starts as a warning: {warned}");

    sb.ok(&["lesson", "promote", &id, "--enforce"], &[]);
    assert!(denies(&sb, "s4", mistake));
    assert!(!denies(
        &sb,
        "s4",
        "git push --force-with-lease origin feature"
    ));

    sb.ok(&["lesson", "promote", &id, "--undo"], &[]);
    assert!(!denies(&sb, "s5", mistake));
    let again = sb.hook(&failure("s6", &cwd, mistake, REJECTED));
    assert!(
        again.contains("--force-with-lease"),
        "the lesson keeps its trigger"
    );
}

/// The user rules a command out once, in the chat. Nobody types anything else.
#[test]
fn what_a_saved_lesson_forbids_is_blocked() {
    let sb = Sandbox::new("own-guard");
    let save = |kind: &str, title: &str, extra: &[&str]| {
        let args = ["memory", "save", "--kind", kind, "--topic", title];
        let text = [
            "--title",
            title,
            "--content",
            "\u{4e0d}\u{8981}\u{8fd9}\u{6837}",
        ];
        let saved = sb.ok(&[&args[..], &text[..], extra].concat(), &[]);
        let id = saved
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_string();
        (id, saved)
    };
    let force = ["--never-run", "git push --force"];
    let (id, saved) = save("preference", "force", &force);
    assert!(saved.contains("is now blocked"), "{saved}");
    assert!(denies(&sb, "s1", "git push --force origin main"));
    assert!(!denies(
        &sb,
        "s1",
        "git push --force-with-lease origin main"
    ));

    save("preference", "force", &["--trigger", "protected branch"]);
    assert!(
        denies(&sb, "s2", "git push --force origin main"),
        "saving it again with another trigger keeps the guard"
    );
    sb.ok(&["lesson", "promote", &id, "--undo"], &[]);
    let (_, edited) = save("preference", "force", &[]);
    assert!(!edited.contains("guard:"), "{edited}");
    assert!(!denies(&sb, "s3", "git push --force origin main"));

    let (_, own) = save("bugfix", "clean", &["--never-run", "git clean -fdx"]);
    assert!(own.contains("gives a warning"), "{own}");
    assert!(!denies(&sb, "s4", "git clean -fdx"));

    let (late, asked) = save("preference", "amend", &[]);
    assert!(asked.contains("--never-run"), "it asks: {asked}");
    sb.ok(
        &["memory", "edit", &late, "--never-run", "git commit --amend"],
        &[],
    );
    assert!(denies(&sb, "s5", "git commit --amend"));
    let (_, decision) = save("decision", "schema", &[]);
    assert!(!decision.contains("guard:"), "{decision}");
}

#[test]
fn a_guarded_lesson_is_not_suggested_again() {
    let sb = Sandbox::new("guarded");
    let cwd = sb.project().display().to_string();
    save_lesson(
        &sb,
        "Force pushes to main are rejected",
        "Learned: open a pull request.",
        &[
            "--trigger",
            "protected branch hook declined",
            "--trigger",
            "cmd-warn:push --force",
        ],
    );
    let fails = || sb.hook(&failure("s1", &cwd, "git push", REJECTED));
    fails();
    fs::File::options()
        .write(true)
        .open(sb.root.join("data/recalled/s1"))
        .and_then(|marker| {
            marker.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
        })
        .expect("age the marker");
    assert_eq!(fails().trim(), "");
}

#[test]
fn a_lesson_about_code_becomes_a_check_that_warns_and_then_fails() {
    let sb = Sandbox::new("check");
    fs::create_dir_all(sb.project().join("src")).expect("mkdir src");
    fs::write(
        sb.project().join("src/a.ts"),
        "console.log(1);\nlogger.info(2);\n",
    )
    .expect("write");
    let id = save_lesson(
        &sb,
        "No console in the app",
        "Use `logger.info(…)` instead of `console.log(…)`, as in src/a.ts.",
        &[],
    );
    let rule = sb
        .project()
        .join(format!(".agents/checks/lesson-{id}.toml"));

    let forbid = ["--forbid", r"console\.log\(", "--files", "**/*.ts"];
    let plan = sb.ok(&[&["lesson", "promote", &id], &forbid[..]].concat(), &[]);
    assert!(plan.contains("static check"), "{plan}");
    assert!(plan.contains("matches  1 lines in 1 files"), "{plan}");
    assert!(!rule.exists(), "a proposal writes nothing");

    sb.ok(
        &[&["lesson", "promote", &id, "--apply"], &forbid[..]].concat(),
        &[],
    );
    let warned = sb.sai(&["check"], None, &[]);
    assert!(warned.status.success(), "it starts as a warning");
    assert!(String::from_utf8_lossy(&warned.stdout).contains("src/a.ts:1"));

    sb.ok(&["lesson", "promote", &id, "--enforce"], &[]);
    assert!(!sb.sai(&["check"], None, &[]).status.success());

    sb.ok(&["lesson", "promote", &id, "--undo"], &[]);
    assert!(!rule.exists());
}

#[test]
fn a_check_is_never_written_in_the_repository_of_another_project() {
    let sb = Sandbox::new("check-elsewhere");
    let id = save_lesson(
        &sb,
        "No console in the app",
        "Use `logger.info(…)` instead of `console.log(…)`.",
        &[],
    );
    let other = sb.root.join("work/other");
    fs::create_dir_all(other.join(".git")).expect("mkdir other");
    fs::write(other.join(".git/HEAD"), "ref: refs/heads/main\n").expect("git head");
    let forbid = ["--forbid", "console", "--files", "**/*.ts"];
    let promoted = Command::new(env!("CARGO_BIN_EXE_sai"))
        .args(["lesson", "promote", &id, "--apply"])
        .args(forbid)
        .current_dir(&other)
        .env("SAISPACE_DB_PATH", sb.root.join("data/saispace.db"))
        .env("HOME", sb.root.join("home"))
        .output()
        .expect("run sai");
    let error = String::from_utf8_lossy(&promoted.stderr);
    assert!(!promoted.status.success());
    assert!(error.contains("belongs to proj"), "{error}");
    assert!(!other.join(".agents").exists());
}

#[test]
fn a_lesson_with_nothing_to_stop_stays_as_memory() {
    let sb = Sandbox::new("memory-only");
    let id = save_lesson(
        &sb,
        "Clients prefer short messages",
        "Learned: write three lines at most.",
        &[],
    );
    let plan = sb.ok(&["lesson", "promote", &id, "--apply"], &[]);
    assert!(plan.contains("memory only"), "{plan}");
    let undo = sb.sai(&["lesson", "promote", &id, "--undo"], None, &[]);
    assert!(!undo.status.success(), "nothing was written");
}

fn success(session: &str, cwd: &str, command: &str) -> serde_json::Value {
    serde_json::json!({
        "hook_event_name": "PostToolUse",
        "session_id": session,
        "cwd": cwd,
        "tool_name": "Bash",
        "tool_input": { "command": command },
        "tool_response": { "stdout": "", "stderr": "" },
    })
}

const NEEDS_CHANGES: &str = "Exit code 1\nblocked: add a line to CHANGES.md before committing";

#[test]
fn an_error_solved_by_another_command_asks_for_the_lesson_once() {
    let sb = Sandbox::new("solved");
    let cwd = sb.project().display().to_string();
    let failed = |session: &str, command: &str, error: &str| {
        sb.hook(&failure(session, &cwd, command, error))
    };
    let worked = |session: &str, command: &str| sb.hook(&success(session, &cwd, command));
    let commit = "git add src/price.js && git commit -m 'fix price'";
    let fixed = "git add CHANGES.md && git commit -m 'fix price'";

    failed("none", commit, NEEDS_CHANGES);
    assert_eq!(worked("none", fixed).trim(), "", "no database, no lessons");

    sb.ok(
        &["memory", "save", "--title", "Unrelated", "--content", "x"],
        &[],
    );
    assert_eq!(failed("s1", commit, NEEDS_CHANGES).trim(), "");
    assert_eq!(worked("s1", "git status --short").trim(), "");
    let asked = worked("s1", fixed);
    assert!(
        asked.contains("blocked: add a line to changes.md before committing"),
        "{asked}"
    );
    assert!(asked.contains("`bugfix`"), "{asked}");

    failed("s1", commit, NEEDS_CHANGES);
    assert_eq!(worked("s1", fixed).trim(), "", "asked once per error");

    failed("s2", commit, NEEDS_CHANGES);
    assert_eq!(worked("s2", commit).trim(), "", "nothing was changed");
    assert_eq!(worked("other", fixed).trim(), "", "each session on its own");
}

#[test]
fn a_solved_error_with_a_saved_lesson_asks_for_nothing() {
    let sb = Sandbox::new("solved-known");
    let cwd = sb.project().display().to_string();
    let error = "Error: pick a region first";
    sb.ok(
        &["memory", "save", "--title", "Unrelated", "--content", "x"],
        &[],
    );
    sb.hook(&failure("s1", &cwd, "shipit deploy api", error));
    sb.ok(
        &[
            "memory",
            "save",
            "--kind",
            "bugfix",
            "--title",
            "shipit needs --region",
            "--content",
            "Learned: pass --region eu.",
            "--trigger",
            error,
        ],
        &[],
    );
    let after = sb.hook(&success("s1", &cwd, "shipit deploy api --region eu"));
    assert_eq!(after.trim(), "");
}

#[test]
fn errors_with_a_saved_lesson_do_not_use_up_the_questions_of_a_session() {
    let sb = Sandbox::new("solved-budget");
    let cwd = sb.project().display().to_string();
    save_lesson(&sb, "Unrelated", "x", &[]);
    for app in ["api", "web"] {
        let error = format!("Error: {app} needs a region first");
        let command = format!("shipit deploy {app}");
        sb.hook(&failure("s1", &cwd, &command, &error));
        save_lesson(
            &sb,
            &format!("{app} needs --region"),
            "Learned: pass --region eu.",
            &["--trigger", &error],
        );
        let after = sb.hook(&success("s1", &cwd, &format!("{command} --region eu")));
        assert_eq!(after.trim(), "", "{app} has a lesson");
    }
    sb.hook(&failure(
        "s1",
        &cwd,
        "shipit deploy jobs",
        "Error: jobs needs a queue first",
    ));
    let asked = sb.hook(&success("s1", &cwd, "shipit deploy jobs --queue main"));
    assert!(asked.contains("jobs needs a queue first"), "{asked}");
}

#[test]
fn a_credential_in_a_failed_command_is_not_written_to_disk() {
    let sb = Sandbox::new("solved-secret");
    let cwd = sb.project().display().to_string();
    sb.ok(
        &["memory", "save", "--title", "Unrelated", "--content", "x"],
        &[],
    );
    let command = "shipit login hunter2hunter2 --user ana";
    sb.hook(&failure("s1", &cwd, command, "Error: pick a region first"));
    let marker = fs::read_to_string(sb.root.join("data/failed/s1")).expect("marker");
    assert!(marker.contains("pick a region first"), "{marker}");
    assert!(!marker.contains("hunter2"), "{marker}");
}

#[test]
fn what_a_reader_or_saispace_itself_prints_recalls_nothing() {
    let sb = Sandbox::new("readers");
    save_lesson(
        &sb,
        "Quote the globs in zsh",
        "Learned: quote it.",
        &["--trigger", "no matches found: --include"],
    );
    let cwd = sb.project().display().to_string();
    let output = "4 sessions  zsh: no matches found: --include=*.ts";
    let says = |session: &str, tool: &str, input: serde_json::Value| {
        let payload = serde_json::json!({
            "hook_event_name": "AfterTool", "session_id": session, "cwd": cwd,
            "tool_name": tool, "tool_input": input,
            "tool_response": { "llmContent": output },
        });
        let env = [("SAISPACE_HOOK_DIALECT", "gemini")];
        let out = sb.sai(&["memory", "nudge"], Some(&payload.to_string()), &env);
        String::from_utf8_lossy(&out.stdout).contains("Quote the globs")
    };
    let shell = |command: &str| serde_json::json!({ "command": command });
    assert!(says("s0", "run_shell_command", shell("grep -rn x")));
    for (i, command) in [
        "sai audit",
        "cd app && sai lesson list",
        "~/.local/bin/sai learn",
    ]
    .iter()
    .enumerate()
    {
        assert!(
            !says(&format!("a{i}"), "run_shell_command", shell(command)),
            "{command}"
        );
    }
    for (i, tool) in [
        "read_file",
        "search_file_content",
        "grep_search",
        "read_many_files",
        "web_fetch",
    ]
    .iter()
    .enumerate()
    {
        let input = serde_json::json!({ "path": "notes.md" });
        assert!(!says(&format!("b{i}"), tool, input), "{tool}");
    }
}

#[test]
fn an_empty_session_id_does_not_hide_the_conversation() {
    let sb = Sandbox::new("empty-session");
    guard_pkill(&sb);
    let payload = serde_json::json!({
        "hook_event_name": "beforeShellExecution", "session_id": "", "conversation_id": "c1",
        "cwd": sb.project().display().to_string(), "command": "pkill -f vite",
    });
    let out = sb.sai(&["memory", "nudge"], Some(&payload.to_string()), &[]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("deny"));
}

#[test]
fn audit_says_in_plain_words_what_it_read() {
    let sb = Sandbox::new("audit");
    let projects = sb.root.join("home/.claude/projects/p");
    fs::create_dir_all(&projects).expect("mkdir");
    let now = chrono::Utc::now().to_rfc3339();
    for session in ["one", "two"] {
        let entry = |block: serde_json::Value| {
            serde_json::json!({
                "sessionId": session, "cwd": "/nonexistent/shop", "timestamp": now,
                "message": { "content": [block] },
            })
            .to_string()
        };
        let lines = [
            entry(serde_json::json!({
                "type": "tool_use", "id": session, "name": "Bash",
                "input": { "command": "grep -rn total --include=*.ts src" },
            })),
            entry(serde_json::json!({
                "type": "tool_result", "tool_use_id": session, "is_error": true,
                "content": "Exit code 1\n(eval):1: no matches found: --include=*.ts",
            })),
        ];
        fs::write(projects.join(format!("{session}.jsonl")), lines.join("\n")).expect("write");
    }
    let said = sb.ok(&["audit", "--project", "shop"], &[]);
    for text in [
        "Last 30 days in the project 'shop': 2 sessions and 2 shell commands of Claude Code.",
        "1 error came back in another session",
        "2 sessions, 2 times",
        "no matches found: …",
        "grep -rn total --include=*.ts src",
    ] {
        assert!(said.contains(text), "{text}: {said}");
    }
    let none = sb.ok(&["audit", "--project", "shpo"], &[]);
    assert!(none.contains("in the project 'shpo'"), "{none}");
    let json: serde_json::Value =
        serde_json::from_str(&sb.ok(&["audit", "--json"], &[])).expect("json");
    assert_eq!(json["repeated"][0]["sessions"], 2);
    assert!(!sb.root.join("data").exists(), "it opens no database");
}
