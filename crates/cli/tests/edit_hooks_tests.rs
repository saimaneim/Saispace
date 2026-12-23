//! What the hooks say when an agent changes a file: guards on files before,
//! the project's checks after.

use serde_json::{Value, json};
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Project {
    dir: tempfile::TempDir,
}

impl Project {
    fn new() -> Self {
        let project = Self {
            dir: tempfile::tempdir().expect("tempdir"),
        };
        project.write("migrations/001.sql", "create table a;\n");
        project.write("src/a.rs", "fn old() { x.unwrap(); }\n");
        project.write(
            ".agents/checks/no-unwrap.toml",
            "id = \"no-unwrap\"\ndescription = \"No unwrap\"\nseverity = \"error\"\nfiles = [\"src/**/*.rs\"]\nfix = \"Use ?\"\n\n[check]\nkind = \"forbid\"\npattern = '\\.unwrap\\(\\)'\nstop_at = 'mod tests'\n",
        );
        project.git(&["init", "-q", "-b", "main"]);
        project.git(&["add", "-A"]);
        project.git(&[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "init",
        ]);
        project
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("work/shop")
    }

    fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(self.root())
            .output();
        assert!(out.expect("git").status.success(), "git {args:?}");
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.root().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }

    fn path(&self, rel: &str) -> String {
        self.root().join(rel).display().to_string()
    }

    fn sai(&self, args: &[&str], stdin: &str, dialect: &str) -> String {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sai"))
            .args(args)
            .current_dir(self.root())
            .env("SAISPACE_DB_PATH", self.dir.path().join("data/s.db"))
            .env("HOME", self.dir.path().join("home"))
            .env("SAISPACE_HOOK_DIALECT", dialect)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sai");
        let mut input = child.stdin.take().expect("stdin");
        input.write_all(stdin.as_bytes()).expect("write stdin");
        drop(input);
        let out = child.wait_with_output().expect("sai");
        assert!(
            out.status.success(),
            "sai {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn guard(&self, trigger: &str) {
        let save = [
            "memory",
            "save",
            "--kind",
            "preference",
            "--title",
            "Applied migrations stay as they are",
            "--content",
            "Add a new file for each change.",
            "--trigger",
            trigger,
        ];
        self.sai(&save, "", "");
    }

    fn hook(&self, payload: &Value) -> String {
        self.sai(&["memory", "nudge"], &payload.to_string(), "")
    }

    fn call(&self, event: &str, session: &str, tool: &str, input: &Value) -> Value {
        json!({
            "hook_event_name": event, "session_id": session, "cwd": self.path(""),
            "tool_name": tool, "tool_input": input,
        })
    }

    fn denies(&self, session: &str, tool: &str, input: &Value) -> bool {
        self.hook(&self.call("PreToolUse", session, tool, input))
            .contains("\"deny\"")
    }
}

#[test]
fn a_file_guard_stops_a_change_by_tool_or_by_shell() {
    let project = Project::new();
    project.guard("file:migrations/*.sql");
    let old = project.path("migrations/001.sql");
    let edit = json!({ "file_path": old, "old_string": "a", "new_string": "b" });

    let answer = project.hook(&project.call("PreToolUse", "s1", "Edit", &edit));
    assert!(answer.contains("\"deny\""), "{answer}");
    assert!(answer.contains("migrations/001.sql") && answer.contains("Add a new file"));
    assert!(
        !project.denies("s1", "Edit", &edit),
        "sent again on purpose"
    );

    for (session, tool, input) in [
        ("s2", "Write", json!({ "file_path": old, "content": "x" })),
        (
            "s3",
            "Bash",
            json!({ "command": "echo 'alter table a;' >> migrations/001.sql" }),
        ),
        (
            "s4",
            "Bash",
            json!({ "command": "cd migrations && sed -i s/a/b/ 001.sql" }),
        ),
        (
            "s5",
            "apply_patch",
            json!({
                "command": "*** Begin Patch\n*** Update File: migrations/001.sql\n@@\n-a\n+b\n*** End Patch",
            }),
        ),
    ] {
        assert!(project.denies(session, tool, &input), "{tool} {input}");
    }
    for (tool, input) in [
        (
            "Write",
            json!({ "file_path": project.path("migrations/002.sql"), "content": "x" }),
        ),
        (
            "Edit",
            json!({ "file_path": project.path("src/a.rs"), "old_string": "a", "new_string": "b" }),
        ),
        (
            "Bash",
            json!({ "command": "cat migrations/001.sql > /dev/null" }),
        ),
        ("Bash", json!({ "command": "echo x > migrations/002.sql" })),
    ] {
        assert!(!project.denies("s6", tool, &input), "{tool} {input}");
    }
}

#[test]
fn a_command_guard_does_not_read_what_an_edit_writes() {
    let project = Project::new();
    project.guard(r"cmd:\bnpm\s+install");
    let patch =
        json!({ "command": "*** Begin Patch\n*** Add File: a.sh\n+npm install\n*** End Patch" });
    assert!(!project.denies("s1", "apply_patch", &patch));
    assert!(project.denies("s1", "Bash", &json!({ "command": "npm install" })));
}

#[test]
fn every_agent_gets_the_file_guard_in_its_own_words() {
    let project = Project::new();
    project.guard("file:migrations");
    let path = project.path("migrations/001.sql");
    let root = project.path("");
    for (dialect, payload, verdict) in [
        (
            "cursor",
            json!({
                "hook_event_name": "preToolUse", "conversation_id": "c", "cursor_version": "3",
                "workspace_roots": [root], "cwd": "", "tool_name": "Write",
                "tool_input": { "file_path": path, "content": "x" },
            }),
            r#""permission":"deny""#,
        ),
        (
            "antigravity",
            json!({
                "hookEventName": "PreToolUse", "conversationId": "a", "cwd": root,
                "toolCall": { "name": "edit_file", "args": { "Path": path, "Target": "a", "Replacement": "b" } },
            }),
            r#""decision":"deny""#,
        ),
        (
            "gemini",
            json!({
                "hook_event_name": "BeforeTool", "session_id": "g", "cwd": root, "tool_name": "replace",
                "tool_input": { "file_path": path, "old_string": "a", "new_string": "b" },
            }),
            r#""decision":"deny""#,
        ),
    ] {
        let answer = project.sai(&["memory", "nudge"], &payload.to_string(), dialect);
        assert!(answer.contains(verdict), "{dialect}: {answer}");
    }
}

#[test]
fn an_edit_that_breaks_a_check_hears_about_it_once() {
    let project = Project::new();
    project.guard("file:nothing.here");
    let path = project.path("src/a.rs");
    let input = json!({ "file_path": path, "old_string": "a", "new_string": "b" });
    let after =
        |tool: &str, input: &Value| project.hook(&project.call("PostToolUse", "s1", tool, input));

    assert_eq!(
        after("Edit", &input),
        "",
        "what was there before is not its fault"
    );

    project.write(
        "src/a.rs",
        "fn old() { x.unwrap(); }\nfn new() { y.unwrap(); }\n",
    );
    let answer = after("Edit", &input);
    assert!(
        answer.contains("src/a.rs:2") && answer.contains("Use ?"),
        "{answer}"
    );
    assert!(!answer.contains("src/a.rs:1"), "{answer}");
    assert_eq!(after("Edit", &input), "", "said once");

    project.write(
        "src/a.rs",
        "fn old() { x.unwrap(); }\nmod tests {\n  fn t() { z.unwrap(); }\n}\n",
    );
    assert_eq!(
        after("Edit", &input),
        "",
        "the whole file is read, not the piece"
    );

    project.write("src/b.rs", "fn b() { b.unwrap(); }\n");
    let shell = json!({ "command": "cat > src/b.rs <<'EOF'\nfn b() { b.unwrap(); }\nEOF" });
    assert!(
        after("Bash", &shell).contains("src/b.rs:1"),
        "written from the shell"
    );
    assert_eq!(after("Bash", &json!({ "command": "wc -l src/b.rs" })), "");
}

#[test]
fn a_guard_that_sessions_keep_overruling_only_warns() {
    let project = Project::new();
    project.guard(r"cmd:\bnpm\s+install");
    let install = json!({ "command": "npm install" });
    for session in ["s1", "s2"] {
        assert!(project.denies(session, "Bash", &install));
        assert!(!project.denies(session, "Bash", &install));
    }
    assert!(
        project.denies("s3", "Bash", &install),
        "two sessions are not enough"
    );
    let answer = project.hook(&project.call("PreToolUse", "s3", "Bash", &install));
    assert!(answer.contains("only warns"), "{answer}");
    let answer = project.hook(&project.call("PreToolUse", "s4", "Bash", &install));
    assert!(
        !answer.contains("\"deny\"") && answer.contains("Applied migrations"),
        "{answer}"
    );
}

#[test]
fn a_subagent_gets_the_lesson_its_parent_already_read() {
    let project = Project::new();
    project.guard("schema lock held");
    let failure = |agent: Option<&str>| {
        let mut payload = project.call(
            "PostToolUseFailure",
            "s1",
            "Bash",
            &json!({ "command": "./db" }),
        );
        payload["error"] = json!("db: schema lock held");
        if let Some(agent) = agent {
            payload["agent_id"] = json!(agent);
        }
        project.hook(&payload)
    };
    assert!(failure(None).contains("Applied migrations"));
    assert_eq!(failure(None), "");
    assert!(failure(Some("agent-1")).contains("Applied migrations"));
    assert_eq!(failure(Some("agent-1")), "");
}

#[test]
fn a_lesson_that_forbids_editing_a_file_guards_it_at_the_save() {
    let project = Project::new();
    let save = |kind: &str, title: &str, content: &str| {
        let args = [
            "memory",
            "save",
            "--kind",
            kind,
            "--title",
            title,
            "--content",
            content,
        ];
        project.sai(&args, "", "")
    };
    let told = save(
        "preference",
        "Applied migrations stay",
        "Never edit migrations/001.sql: it already ran.",
    );
    assert!(
        told.contains("editing migrations/001.sql is now blocked"),
        "{told}"
    );
    let edit = json!({ "file_path": project.path("migrations/001.sql"), "old_string": "a", "new_string": "b" });
    assert!(project.denies("s1", "Edit", &edit));

    let asked = save(
        "preference",
        "Generated code",
        "Never edit generated files by hand.",
    );
    assert!(
        asked.contains("--trigger 'file:<glob>'"),
        "it asks which: {asked}"
    );
    let decision = save("decision", "Schema", "Never edit migrations/001.sql.");
    assert!(!decision.contains("guard:"), "{decision}");
}
