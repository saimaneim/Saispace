//! Commands that used to report success while doing nothing, or the wrong
//! thing: every case here was a silent failure.

#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("sai-hardening-")
            .tempdir()
            .expect("dir");
        let sandbox = Self { dir };
        fs::create_dir_all(sandbox.repo()).expect("repo");
        sandbox.git(&["init", "-q", "-b", "main"]);
        sandbox
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.repo().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }

    fn git(&self, args: &[&str]) {
        let mut command = Command::new("git");
        for var in saispace_core::git_history::REPO_ENV_VARS {
            command.env_remove(var);
        }
        let done = command
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(self.repo())
            .output()
            .expect("git");
        assert!(done.status.success(), "{done:?}");
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "x"]);
    }

    fn sai_with(&self, db: &str, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sai"));
        for var in saispace_core::git_history::REPO_ENV_VARS {
            command.env_remove(var);
        }
        command
            .args(args)
            .current_dir(self.repo())
            .env("SAISPACE_DB_PATH", self.dir.path().join(db))
            .env("SAISPACE_AGENT_NAME", "cli-test")
            .output()
            .expect("run sai")
    }

    fn sai(&self, args: &[&str]) -> Output {
        self.sai_with("db/one.db", args)
    }

    fn save(&self, db: &str, title: &str) {
        let out = self.sai_with(
            db,
            &[
                "memory",
                "save",
                "--kind",
                "decision",
                "--title",
                title,
                "--content",
                title,
            ],
        );
        assert!(out.status.success(), "{out:?}");
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

const RULE: &str = "id = \"no-todo\"\ndescription = \"No todo\"\nseverity = \"error\"\nfiles = [\"**/*.txt\"]\n\n[check]\nkind = \"forbid\"\npattern = 'TODO'\n";

#[test]
fn check_refuses_a_path_that_does_not_exist() {
    let sb = Sandbox::new();
    sb.write(".agents/checks/no-todo.toml", RULE);
    sb.write("a.txt", "TODO\n");
    let typo = sb.sai(&["check", "b.txt"]);
    assert!(!typo.status.success(), "{}", text(&typo));
    assert!(text(&typo).contains("b.txt does not exist"));
    let outside = sb.sai(&["check", "/"]);
    assert!(text(&outside).contains("is outside"), "{}", text(&outside));
    assert!(!sb.sai(&["check", "a.txt"]).status.success());
}

#[test]
fn check_changed_reads_only_what_changed() {
    let sb = Sandbox::new();
    sb.write(".agents/checks/no-todo.toml", RULE);
    sb.write("old.txt", "TODO\n");
    let unborn = sb.sai(&["check", "--changed"]);
    assert!(text(&unborn).contains("old.txt"), "{}", text(&unborn));

    sb.commit();
    let clean = sb.sai(&["check", "--changed"]);
    assert!(clean.status.success(), "{}", text(&clean));
    assert!(text(&clean).contains("0 files"), "{}", text(&clean));

    sb.write("año nuevo.txt", "TODO\n");
    let accented = sb.sai(&["check", "--changed"]);
    assert!(!accented.status.success(), "{}", text(&accented));
    assert!(text(&accented).contains("año nuevo.txt"));
    assert!(!text(&accented).contains("old.txt"));
}

#[test]
fn a_fresh_clone_still_sees_a_pending_drift() {
    let sb = Sandbox::new();
    sb.write(
        ".agents/links/guide.toml",
        "id = \"guide\"\nkind = \"drift\"\nwatch = [\"src/**\"]\ntarget = \"doc.md\"\nprompt = \"check\"\n",
    );
    sb.write("src/a.rs", "one\n");
    sb.write("doc.md", "# Doc\n");
    assert!(sb.sai(&["drift", "check", "--strict"]).status.success());
    sb.write("src/a.rs", "two\n");

    let clone = sb.sai_with("db/fresh.db", &["drift", "check", "--strict"]);
    assert!(!clone.status.success(), "{}", text(&clone));
    assert!(text(&clone).contains("guide"), "{}", text(&clone));
}

#[test]
fn acknowledging_one_link_keeps_the_committed_state_of_the_rest() {
    let sb = Sandbox::new();
    for id in ["one", "two"] {
        sb.write(
            &format!(".agents/links/{id}.toml"),
            &format!(
                "id = \"{id}\"\nkind = \"drift\"\nwatch = [\"src/**\"]\ntarget = \"doc.md\"\nprompt = \"check\"\n"
            ),
        );
    }
    sb.write("src/a.rs", "one\n");
    sb.write("doc.md", "# Doc\n");
    assert!(sb.sai(&["drift", "check"]).status.success());
    let acked = sb.sai_with("db/fresh.db", &["drift", "ack", "one", "--reason", "fine"]);
    assert!(acked.status.success(), "{}", text(&acked));
    let state = fs::read_to_string(sb.repo().join(".agents/drift-state.json")).expect("state");
    assert!(
        state.contains("\"one\"") && state.contains("\"two\""),
        "{state}"
    );
}

#[test]
fn json_flags_work_on_either_side_of_the_subcommand() {
    let sb = Sandbox::new();
    for args in [
        ["drift", "--json", "check"],
        ["drift", "check", "--json"],
        ["kpi", "--json", "lessons"],
        ["kpi", "lessons", "--json"],
    ] {
        let out = sb.sai(&args);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "[]",
            "{args:?}: {}",
            text(&out)
        );
    }
}

#[test]
fn init_keeps_the_declared_name_and_other_keys() {
    let sb = Sandbox::new();
    sb.write(".saispace.toml", "project = \"shop\"\nteam = \"core\"\n");
    let out = sb.sai(&["init"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("shop"), "{}", text(&out));
    assert!(sb.sai(&["init", "store"]).status.success());
    let marker = fs::read_to_string(sb.repo().join(".saispace.toml")).expect("marker");
    assert!(marker.contains("project = \"store\""), "{marker}");
    assert!(marker.contains("team = \"core\""), "{marker}");
}

#[test]
fn an_export_never_drops_memories_it_has_not_imported() {
    let sb = Sandbox::new();
    sb.save("db/colleague.db", "Colleague note");
    let first = sb.sai_with("db/colleague.db", &["sync", "jsonl"]);
    assert!(first.status.success(), "{}", text(&first));

    sb.save("db/one.db", "My note");
    let file = sb.repo().join(".saispace/memories.jsonl");
    let refused = sb.sai(&["sync", "jsonl"]);
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(
        fs::read_to_string(&file)
            .expect("file")
            .contains("Colleague note")
    );

    let replaced = sb.sai(&["sync", "jsonl", "--replace"]);
    assert!(replaced.status.success(), "{}", text(&replaced));
    let now = fs::read_to_string(&file).expect("file");
    assert!(
        now.contains("My note") && !now.contains("Colleague note"),
        "{now}"
    );
}

#[test]
fn a_zero_limit_is_an_error_not_an_empty_answer() {
    let sb = Sandbox::new();
    sb.save("db/one.db", "Something");
    let out = sb.sai(&["memory", "list", "--limit", "0"]);
    assert!(!out.status.success(), "{}", text(&out));
}
