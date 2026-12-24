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

    fn program(&self, args: &[&str]) -> Command {
        let mut program = Command::new(env!("CARGO_BIN_EXE_sai"));
        program
            .args(args)
            .current_dir(self.root())
            .env("SAISPACE_DB_PATH", self.dir.path().join("data/s.db"))
            .env("HOME", self.dir.path().join("home"));
        program
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.program(args).output().expect("sai")
    }

    fn sai(&self, args: &[&str], stdin: &str, dialect: &str) -> String {
        let mut child = self
            .program(args)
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
fn the_files_that_a_saved_lesson_forbids_editing_are_blocked() {
    let project = Project::new();
    let save = "memory save --kind preference --title Schema --content Applied";
    let mut args: Vec<&str> = save.split(' ').collect();
    args.extend(["--never-edit", "migrations/*.sql"]);
    let told = project.sai(&args, "", "");
    assert!(told.contains("is now blocked"), "{told}");
    let edit = json!({ "file_path": project.path("migrations/001.sql"), "old_string": "a", "new_string": "b" });
    assert!(project.denies("s1", "Edit", &edit));
}

#[test]
fn old_findings_stay_quiet_when_git_cannot_read_the_last_commit() {
    let project = Project::new();
    project.guard("file:nothing.here");
    let input =
        json!({ "file_path": project.path("src/a.rs"), "old_string": "a", "new_string": "b" });
    let after = |session: &str| project.hook(&project.call("PostToolUse", session, "Edit", &input));
    let blob = Command::new("git")
        .args(["rev-parse", "HEAD:src/a.rs"])
        .current_dir(project.root())
        .output()
        .expect("git");
    let id = String::from_utf8(blob.stdout).expect("id");
    let (folder, name) = id.trim().split_at(2);
    fs::remove_file(project.root().join(".git/objects").join(folder).join(name)).expect("blob");
    assert_eq!(after("s1"), "", "the blob is missing");

    fs::remove_dir_all(project.root().join(".git")).expect("no git");
    assert_eq!(after("s2"), "", "no repository");

    project.git(&["init", "-q"]);
    assert!(after("s3").contains("src/a.rs:1"), "nothing committed yet");
}

const SAVE: &str = "memory save --kind preference --title House-rule --content Because";

#[test]
fn code_that_a_saved_lesson_forbids_is_told_right_after_the_change() {
    let project = Project::new();
    project.write("src/a.css", "a { color: #fff; }\n");
    let mut args: Vec<&str> = SAVE.split(' ').collect();
    args.extend(["--never-write", "src/**/*.rs: todo!("]);
    args.extend(["--never-write", "**/*.css: /#[0-9a-f]{3,6}\\b/"]);
    args.retain(|arg| !["--kind", "preference"].contains(arg));
    let told = project.sai(&args, "", "");
    assert!(told.contains("right after the change"), "{told}");
    assert!(told.contains("[Preference]"), "what is forbidden: {told}");
    let after = |file: &str| {
        let input = json!({ "file_path": project.path(file), "content": "x" });
        project.hook(&project.call("PostToolUse", "s1", "Write", &input))
    };
    assert_eq!(after("src/a.rs"), "");
    project.write("src/a.rs", "fn old() { todo!(1); }\n");
    let answer = after("src/a.rs");
    assert!(
        answer.contains("src/a.rs:1") && answer.contains("House-rule"),
        "{answer}"
    );
    assert_eq!(after("src/a.rs"), "", "said once");
    assert!(after("src/a.css").contains("src/a.css:1"));
    let input = json!({ "file_path": project.path("src/a.rs"), "content": "x" });
    assert!(
        !project.denies("s2", "Write", &input),
        "it never stops a call"
    );

    let wrong = ["src/**/*.rs", "src/**/*.rs: /(/", "**: /a*/"];
    for item in wrong {
        let mut args: Vec<&str> = SAVE.split(' ').collect();
        args.extend(["--never-write", item]);
        assert!(!project.run(&args).status.success(), "{item}");
    }
}

#[test]
fn a_guard_on_most_of_the_project_is_refused() {
    let project = Project::new();
    for i in 0..12 {
        project.write(&format!("src/m{i}.rs"), "\n");
        project.write(&format!("migrations/1{i}.sql"), "\n");
    }
    project.write("src/n.rs", "\n");
    project.write("src/o.rs", "\n");
    project.write("src/p.rs", "\n");
    project.git(&["add", "-A"]);
    for (glob, saved) in [("src/**", false), ("*.rs", false), ("migrations/**", true)] {
        let mut args: Vec<&str> = SAVE.split(' ').collect();
        args.extend(["--never-edit", glob]);
        let out = project.run(&args);
        assert_eq!(out.status.success(), saved, "{glob}");
        let error = String::from_utf8_lossy(&out.stderr);
        assert_eq!(error.contains("files of the project"), !saved, "{error}");
    }
}

#[test]
fn a_lesson_about_a_file_comes_with_its_first_change() {
    let project = Project::new();
    let mut args: Vec<&str> = SAVE.split(' ').collect();
    args.extend(["--file", "src/a.rs"]);
    project.sai(&args, "", "");
    let before = |session: &str, file: &str| {
        let input =
            json!({ "file_path": project.path(file), "old_string": "a", "new_string": "b" });
        project.hook(&project.call("PreToolUse", session, "Edit", &input))
    };
    let answer = before("s1", "src/a.rs");
    assert!(
        answer.contains("House-rule") && !answer.contains("\"deny\""),
        "{answer}"
    );
    assert_eq!(before("s1", "src/a.rs"), "", "once per session");
    assert_eq!(before("s2", "migrations/001.sql"), "", "another file");
}

fn saved(project: &Project, extra: &[&str]) -> std::process::Output {
    let args: Vec<&str> = SAVE.split(' ').chain(extra.iter().copied()).collect();
    project.run(&args)
}

#[test]
fn a_command_can_be_forbidden_only_on_a_branch() {
    let project = Project::new();
    project.git(&["branch", "release"]);
    let shell = |command: &str| json!({ "command": command });
    assert!(
        saved(&project, &["--never-run", "git commit on main"])
            .status
            .success()
    );
    assert!(project.denies("s1", "Bash", &shell("git add -A && git commit -m x")));
    assert!(!project.denies("s2", "Bash", &shell("git switch -c fix && git commit -m x")));
    assert!(!project.denies("s3", "Bash", &shell("git status")));
    project.git(&["worktree", "add", "-q", "../fix", "-b", "fix"]);
    assert!(!project.denies("s4", "Bash", &shell("cd ../fix && git commit -m x")));
    project.git(&["switch", "-q", "release"]);
    assert!(!project.denies("s5", "Bash", &shell("git commit -m x")));

    let refused = saved(&project, &["--never-run", "./deploy.sh on fridays"]);
    let error = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(
        !refused.status.success() && error.contains("not a branch"),
        "{error}"
    );
}

#[test]
fn forbidden_code_is_read_as_it_was_meant_or_says_how_it_was_read() {
    let project = Project::new();
    let told = saved(&project, &["--never-write", "src/**:todo!("]);
    assert!(told.status.success(), "no space after the colon");
    assert!(!String::from_utf8_lossy(&told.stdout).contains("as typed"));
    let told = saved(&project, &["--never-write", "src/**: foo.*bar"]);
    let told = String::from_utf8_lossy(&told.stdout).into_owned();
    assert!(
        told.contains("as typed") && told.contains("/foo.*bar/"),
        "{told}"
    );
}

#[test]
fn a_lesson_about_a_file_comes_when_it_is_read_and_next_to_a_warning() {
    let project = Project::new();
    assert!(
        saved(&project, &["--file", "src/a.rs", "--topic", "file"])
            .status
            .success()
    );
    let before = |session: &str, tool: &str, input: Value| {
        project.hook(&project.call("PreToolUse", session, tool, &input))
    };
    let path = project.path("src/a.rs");
    let read = before("s1", "Read", json!({ "file_path": path }));
    assert!(read.contains("House-rule"), "{read}");
    let shell = before(
        "s2",
        "Bash",
        json!({ "command": "sed -n 1,20p src/a.rs | head -5" }),
    );
    assert!(shell.contains("House-rule"), "{shell}");
    let again = before("s2", "Read", json!({ "file_path": path }));
    assert_eq!(again, "", "once per session");
    let other = before(
        "s3",
        "Read",
        json!({ "file_path": project.path("migrations/001.sql") }),
    );
    assert_eq!(other, "");

    project.guard("file-warn:src/a.rs");
    let both = before("s4", "Edit", json!({ "file_path": path }));
    assert!(
        both.contains("House-rule") && both.contains("Applied migrations"),
        "{both}"
    );
}

#[test]
fn a_lesson_never_takes_the_place_of_the_file_that_was_read() {
    let project = Project::new();
    assert!(saved(&project, &["--file", "src/a.rs"]).status.success());
    let input = json!({ "AbsolutePath": project.path("src/a.rs") });
    let mut read = project.call("PostToolUse", "s1", "view_file", &input);
    let answer =
        |payload: &Value| project.sai(&["memory", "nudge"], &payload.to_string(), "antigravity");
    assert!(!answer(&read).contains("House-rule"), "no text to keep");
    read["result"] = json!("fn old() {}");
    let told = answer(&read);
    assert!(
        told.contains("fn old() {}") && told.contains("House-rule"),
        "{told}"
    );
}

#[test]
fn the_shell_cannot_reach_a_guarded_file_by_another_name() {
    let project = Project::new();
    project.write(".gitignore", "dist/\n");
    project.write("dist/app.js", "built\n");
    project.write("new.sql", "alter table a;\n");
    project.guard("file:migrations/*.sql");
    project.guard("file:dist/**");
    for (session, command) in [
        ("s1", "rm migrations/*.sql"),
        ("s2", "sed -i 's/a/b/' migrations/00?.sql"),
        ("s3", "rm -rf migrations"),
        ("s4", "cd migrations/.. && rm -r ./migrations/"),
        ("s5", "git rm -rq migrations"),
        ("s6", "mv migrations old"),
        ("s7", "(cd src && ls) && rm migrations/001.sql"),
        ("s8", "cp new.sql migrations/001.sql"),
        (
            "s9",
            "apply_patch <<'EOF'\n*** Begin Patch\n*** Update File: migrations/001.sql\n*** End Patch\nEOF",
        ),
    ] {
        let input = json!({ "command": command });
        assert!(project.denies(session, "Bash", &input), "{command}");
    }
    for (session, command) in [
        ("n1", "cp new.sql migrations/002.sql"),
        ("n2", "cp new.sql migrations/"),
        ("n3", "rm -rf dist && mkdir dist"),
        ("n4", "ls migrations/*.sql"),
        ("n5", "rm src/*.rs"),
    ] {
        let input = json!({ "command": command });
        assert!(!project.denies(session, "Bash", &input), "{command}");
    }
}

#[test]
fn a_package_with_checks_of_its_own_keeps_the_guards_of_the_project() {
    let project = Project::new();
    project.write("web/.agents/checks/.gitkeep", "");
    project.write("web/lock.json", "{}\n");
    project.guard("file:web/lock.json");
    let input = json!({ "file_path": project.path("web/lock.json") });
    assert!(project.denies("s1", "Edit", &input));
}

#[test]
fn a_lesson_about_the_file_is_not_lost_behind_two_warnings() {
    let project = Project::new();
    for (topic, glob) in [("one", "migrations/001.sql"), ("two", "migrations/00*")] {
        let title = format!("Warning number {topic} of the migrations");
        project.run(&[
            "memory",
            "save",
            "--kind",
            "bugfix",
            "--topic",
            topic,
            "--title",
            &title,
            "--content",
            "Careful.",
            "--trigger",
            &format!("file-warn:{glob}"),
        ]);
    }
    project.run(&[
        "memory",
        "save",
        "--kind",
        "bugfix",
        "--topic",
        "about",
        "--title",
        "The first migration seeds the shops",
        "--content",
        "It needs the shops.",
        "--file",
        "migrations/001.sql",
    ]);
    let input = json!({ "file_path": project.path("migrations/001.sql") });
    let said = project.hook(&project.call("PreToolUse", "s1", "Edit", &input));
    for title in ["number one", "number two", "seeds the shops"] {
        assert!(said.contains(title), "{title}: {said}");
    }
}
