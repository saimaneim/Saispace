//! The `Stop` gate: what an agent hears when it ends its turn with work that no
//! check has seen, or with a shortcut that turns one green.

use serde_json::{Value, json};
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Instant;

struct Session {
    dir: tempfile::TempDir,
}

impl Session {
    fn new() -> Self {
        let session = Self {
            dir: tempfile::tempdir().expect("tempdir"),
        };
        session.write("src/a.rs", "#[allow(dead_code)]\nfn a() {}\n");
        session.write("src/b.rs", "fn b() {}\n");
        session.write(
            "tests/a.rs",
            "#[test]\nfn a() {\n    assert!(true);\n    assert_eq!(1, 1);\n}\n",
        );
        session.write("README.md", "# Shop\n");
        session.write(".gitignore", "scratch/\n");
        session.git(&["init", "-q", "-b", "main"]);
        session.commit();
        session
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("work/shop")
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.root().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }

    fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.root())
            .output();
        assert!(out.expect("git").status.success(), "git {args:?}");
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "work"]);
    }

    fn start(&self, args: &[&str], payload: &Value, dialect: &str) -> std::process::Child {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sai"))
            .args(args)
            .current_dir(self.root())
            .env("SAISPACE_DB_PATH", self.data().join("s.db"))
            .env("SAISPACE_HOOK_DIALECT", dialect)
            .env("HOME", self.dir.path().join("home"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sai");
        let mut input = child.stdin.take().expect("stdin");
        input
            .write_all(payload.to_string().as_bytes())
            .expect("write stdin");
        child
    }

    fn hook(&self, payload: &Value, dialect: &str) -> String {
        let out = self
            .start(&["memory", "nudge"], payload, dialect)
            .wait_with_output()
            .expect("sai");
        assert!(out.status.success(), "{payload}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn call(&self, event: &str, tool: &str, input: &Value) -> Value {
        json!({
            "hook_event_name": event, "session_id": "s1", "cwd": self.root(),
            "tool_name": tool, "tool_input": input,
        })
    }

    fn edit(&self, rel: &str, text: &str) {
        self.write(rel, text);
        let input = json!({ "file_path": self.root().join(rel) });
        self.hook(&self.call("PostToolUse", "Edit", &input), "");
    }

    fn shell(&self, event: &str, command: &str) {
        self.hook(
            &self.call(event, "Bash", &json!({ "command": command })),
            "",
        );
    }

    fn passes(&self, command: &str) {
        self.shell("PostToolUse", command);
    }

    fn fails(&self, command: &str) {
        self.shell("PostToolUseFailure", command);
    }

    fn stop_payload(&self) -> Value {
        json!({ "hook_event_name": "Stop", "session_id": "s1", "cwd": self.root() })
    }

    /// The answer of a stop without transcript.
    fn stop(&self) -> String {
        self.hook(&self.stop_payload(), "")
    }

    /// What the agent reads when it is not let go.
    fn blocked(&self) -> String {
        let answer = self.stop();
        let answer: Value = serde_json::from_str(&answer).expect("a block");
        assert_eq!(answer["decision"], "block");
        answer["reason"].as_str().expect("reason").to_string()
    }
}

#[test]
fn code_edited_after_the_tests_blocks_once() {
    let session = Session::new();
    session.edit("src/a.rs", "#[allow(dead_code)]\nfn a() { b(); }\n");
    session.passes("cargo test 2>&1 | tail -5");
    assert_eq!(session.stop(), "", "tested after the edit");
    session.edit("README.md", "# The shop\n");
    assert_eq!(session.stop(), "", "notes need no test");

    session.edit("src/b.rs", "fn b() { a(); }\n");
    let reason = session.blocked();
    assert!(
        reason.contains("`cargo test` last ran before you changed src/b.rs"),
        "{reason}"
    );
    assert!(!reason.contains("src/a.rs"), "{reason}");
    assert_eq!(session.stop(), "", "said once");

    session.edit("src/b.rs", "fn b() {}\n// more\n");
    assert!(session.blocked().contains("src/b.rs"), "it changed again");
    session.passes("cargo test");
    assert_eq!(session.stop(), "");
}

#[test]
fn a_failed_check_blocks_until_one_passes() {
    let session = Session::new();
    session.fails("cargo test");
    assert_eq!(session.stop(), "", "the session changed no code");
    session.edit("src/b.rs", "fn b() { a(); }\n");
    session.fails("cargo clippy");
    let reason = session.blocked();
    assert!(reason.contains("`cargo clippy` failed"), "{reason}");
    session.fails("cargo clippy");
    assert_eq!(session.stop(), "", "no code changed since it was told");
}

#[test]
fn a_check_that_never_ran_or_did_not_decide_is_not_a_failure() {
    let session = Session::new();
    session.edit("src/b.rs", "fn b() { a(); }\n");
    session.fails("cargo test | grep FAILED");
    assert_eq!(session.stop(), "", "grep found nothing");
    let mut call = session.call(
        "PostToolUseFailure",
        "Bash",
        &json!({ "command": "pytest" }),
    );
    call["error"] = json!("Exit code 127\nzsh: command not found: pytest");
    session.hook(&call, "");
    call["error"] = json!("stopped");
    call["is_interrupt"] = json!(true);
    session.hook(&call, "");
    assert_eq!(session.stop(), "");
}

#[test]
fn a_later_step_that_is_not_found_does_not_hide_that_the_checks_ran() {
    let after_a_red = |command: &str, error: &str| {
        let session = Session::new();
        session.edit("src/b.rs", "fn b() { a(); }\n");
        session.fails("cargo clippy");
        let mut call = session.call("PostToolUseFailure", "Bash", &json!({ "command": command }));
        call["error"] = json!(error);
        session.hook(&call, "");
        session.stop()
    };
    let missing = "Exit code 127\ntest result: ok. 3 passed\nzsh: no such file or directory: ./app";
    let told = after_a_red(
        "cargo clippy 2>&1 | tail; cargo test | tail; ./app",
        missing,
    );
    assert_eq!(told, "", "the checks ran before the step that is missing");

    let told = after_a_red("pytest", "Exit code 127\nzsh: command not found: pytest");
    assert!(told.contains("`cargo clippy` failed"), "{told}");
    let told = after_a_red(
        "cargo test; ./app",
        "Permission to use Bash has been denied.",
    );
    assert!(told.contains("`cargo clippy` failed"), "{told}");
}

#[test]
fn a_failure_that_a_pipe_hides_is_read_in_the_output() {
    for (response, blocks) in [
        (
            json!({ "stdout": "running 2 tests\ntest result: FAILED. 1 passed; 1 failed;\n", "stderr": "" }),
            true,
        ),
        (
            json!({ "stdout": "running 2 tests\ntest result: ok. 2 passed; 0 failed;\n", "stderr": "" }),
            false,
        ),
    ] {
        let session = Session::new();
        session.edit("src/b.rs", "fn b() { a(); }\n");
        let command = json!({ "command": "cargo test 2>&1 | tail -5" });
        let mut call = session.call("PostToolUse", "Bash", &command);
        call["tool_response"] = response;
        session.hook(&call, "");
        assert_eq!(session.stop().contains("`cargo test` failed"), blocks);
    }
}

#[test]
fn a_session_without_checks_hears_nothing_about_them() {
    let session = Session::new();
    session.edit("src/b.rs", "fn b() { a(); }\n");
    session.passes("git commit -m 'cargo test passes'");
    assert_eq!(session.stop(), "");
}

#[test]
fn an_edit_from_the_shell_counts_and_a_scratch_file_does_not() {
    let session = Session::new();
    session.passes("cargo test");
    session.write("scratch/try.py", "print(1)\n");
    session.passes("cat > scratch/try.py <<'EOF'\nprint(1)\nEOF");
    let outside = session.dir.path().join("x.py");
    fs::write(&outside, "print(1)\n").expect("write");
    session.passes(&format!("echo 'print(1)' > '{}'", outside.display()));
    session.edit("src/try.rs", "fn main() {}\n");
    fs::remove_file(session.root().join("src/try.rs")).expect("rm");
    assert_eq!(session.stop(), "", "ignored, outside or gone");

    session.write("src/b.rs", "fn b() { a(); }\n");
    session.passes("sed -i 's/{}/{ a(); }/' src/b.rs");
    assert!(session.blocked().contains("src/b.rs"));
}

#[test]
fn new_shortcuts_block_with_their_line() {
    let session = Session::new();
    session.edit(
        "tests/a.rs",
        "#[test]\n#[ignore]\nfn a() {\n    assert!(true);\n}\n",
    );
    session.edit(
        "src/a.rs",
        "#[allow(dead_code)]\nfn a() {}\n#[allow(unused)]\nfn c() {}\n",
    );
    session.passes("cargo test");
    let reason = session.blocked();
    for line in [
        "- src/a.rs:3 silences a compiler or linter warning: `#[allow(unused)]`",
        "- tests/a.rs:2 turns a test off: `#[ignore]`",
        "- tests/a.rs:2 has fewer assertions than HEAD (1)",
    ] {
        assert!(reason.contains(line), "{line}\n{reason}");
    }
    assert!(!reason.contains("src/a.rs:1"), "HEAD had it: {reason}");
    assert!(!reason.contains("last ran"), "{reason}");
    assert_eq!(session.stop(), "", "the agent explained it");
}

#[cfg(unix)]
#[test]
fn a_file_is_named_from_the_project_through_a_link_too() {
    let session = Session::new();
    let link = session.dir.path().join("link");
    std::os::unix::fs::symlink(session.root(), &link).expect("link");
    session.edit("src/b.rs", "fn b() { a(); }\n");
    session.edit("src/b.rs", "// @ts-ignore\n#[allow(unused)]\nfn b() {}\n");
    let mut stop = session.stop_payload();
    stop["cwd"] = json!(link);
    let answer = session.hook(&stop, "");
    assert!(answer.contains("- src/b.rs:2 silences"), "{answer}");
}

#[test]
fn a_renamed_test_file_keeps_its_skips() {
    let session = Session::new();
    let test = "#[test]\n#[ignore]\nfn b() {}\n";
    session.write("tests/b.rs", test);
    session.commit();
    fs::rename(
        session.root().join("tests/b.rs"),
        session.root().join("tests/c.rs"),
    )
    .expect("mv");
    session.edit("tests/c.rs", test);
    assert_eq!(session.stop(), "");
}

#[test]
fn a_turn_that_a_stop_hook_continued_is_let_go() {
    let session = Session::new();
    session.edit("src/b.rs", "fn b() { a(); }\n");
    session.fails("cargo test");
    for (field, value) in [
        ("stop_hook_active", json!(true)),
        ("loop_count", json!(1)),
        ("continuationActive", json!(true)),
    ] {
        let mut stop = session.stop_payload();
        stop[field] = value;
        assert_eq!(session.hook(&stop, ""), "", "{field}");
    }
    assert!(session.blocked().contains("cargo test"));
}

#[test]
fn every_agent_gets_its_own_answer() {
    for (dialect, key, decision) in [
        ("", "reason", Some("block")),
        ("copilot", "reason", Some("block")),
        ("cursor", "followup_message", None),
        ("gemini", "reason", Some("deny")),
        ("antigravity", "reason", Some("continue")),
    ] {
        let session = Session::new();
        session.edit("src/b.rs", "fn b() { a(); }\n");
        session.fails("cargo test");
        let answer = session.hook(&session.stop_payload(), dialect);
        let answer: Value = serde_json::from_str(&answer).expect(dialect);
        let reason = answer[key].as_str().expect(dialect);
        assert!(reason.contains("`cargo test` failed"), "{dialect}");
        assert_eq!(answer["decision"].as_str(), decision, "{dialect}");
    }
}

#[test]
fn the_gate_and_the_reminder_go_in_one_answer() {
    let session = Session::new();
    session.edit("src/b.rs", "fn b() { a(); }\n");
    session.fails("cargo test");
    let transcript = session.dir.path().join("t.jsonl");
    fs::write(
        &transcript,
        "{\"type\":\"user\",\"message\":{\"content\":\"No hagas eso, usa bun\"}}\n",
    )
    .expect("write");
    let mut stop = session.stop_payload();
    stop["transcript_path"] = json!(transcript);
    let answer = session.hook(&stop, "");
    assert_eq!(answer.trim().lines().count(), 1, "{answer}");
    let answer: Value = serde_json::from_str(&answer).expect("one answer");
    let reason = answer["reason"].as_str().expect("reason");
    let gate = reason.find("`cargo test` failed").expect(reason);
    let reminder = reason.find("no lesson saved").expect(reason);
    assert!(gate < reminder, "{reason}");
    assert_eq!(session.hook(&stop, ""), "");
}

#[test]
fn calls_that_end_together_are_all_written_down() {
    let session = Session::new();
    session.passes("cargo test");
    let mut calls = Vec::new();
    for n in 0..8 {
        let rel = format!("src/n{n}.rs");
        session.write(&rel, "fn n() {}\n");
        let input = json!({ "file_path": session.root().join(rel) });
        let payload = session.call("PostToolUse", "Write", &input);
        calls.push(session.start(&["memory", "nudge"], &payload, ""));
    }
    for call in calls {
        assert!(call.wait_with_output().expect("sai").status.success());
    }
    let ledger = fs::read_to_string(session.data().join("verify-ledger/s1")).expect("ledger");
    for n in 0..8 {
        assert!(ledger.contains(&format!("src/n{n}.rs")), "{ledger}");
    }
    assert!(!session.data().join("s.db").exists(), "no database needed");
}

#[test]
fn a_compaction_starts_the_ledger_again() {
    let session = Session::new();
    session.edit("src/b.rs", "fn b() { a(); }\n");
    session.fails("cargo test");
    let compact = json!({
        "hook_event_name": "SessionStart", "source": "compact",
        "session_id": "s1", "cwd": session.root(),
    });
    let out = session
        .start(&["memory", "context"], &compact, "")
        .wait_with_output();
    assert!(out.expect("sai").status.success());
    assert!(!session.data().join("verify-ledger/s1").exists());
    assert_eq!(session.stop(), "");
}

#[test]
fn a_damaged_ledger_is_started_again() {
    let session = Session::new();
    fs::create_dir_all(session.data().join("verify-ledger")).expect("mkdir");
    fs::write(session.data().join("verify-ledger/s1"), "{\"step\":").expect("write");
    assert_eq!(session.stop(), "");
    session.edit("src/b.rs", "fn b() { a(); }\n");
    session.fails("cargo test");
    assert!(session.blocked().contains("cargo test"));
}

/// Prints what the ledger adds to a call: `cargo test -- --ignored --nocapture`.
#[test]
#[ignore = "a measure, not a check"]
fn time_of_a_tool_call() {
    let session = Session::new();
    for (name, command) in [("plain", "ls"), ("recorded", "cargo test")] {
        let payload = session.call("PostToolUse", "Bash", &json!({ "command": command }));
        let start = Instant::now();
        for _ in 0..50 {
            session.hook(&payload, "");
        }
        println!("{name}: {:?} per call", start.elapsed() / 50);
    }
}
