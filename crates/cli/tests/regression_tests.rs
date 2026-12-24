#![cfg(unix)]
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self {
            dir: TempDir::new().unwrap(),
        };
        fs::create_dir_all(fixture.repo()).unwrap();
        fs::create_dir_all(fixture.home()).unwrap();
        let init = Command::new("git")
            .args(["init", "-q"])
            .current_dir(fixture.repo())
            .status()
            .unwrap();
        assert!(init.success());
        fixture
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn write(&self, path: &str, text: &str) {
        let full = self.repo().join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, text).unwrap();
    }

    fn command(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sai"));
        command
            .args(args)
            .current_dir(cwd)
            .env("SAISPACE_DB_PATH", self.dir.path().join("db/saispace.db"))
            .env("HOME", self.home())
            .env_remove("SAISPACE_PROJECT")
            .env_remove("CLAUDE_CONFIG_DIR")
            .stdin(Stdio::null());
        command
    }

    fn sai(&self, args: &[&str]) -> Output {
        self.command(&self.repo(), args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.sai(args);
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        text(&out)
    }

    fn save(&self, title: &str, extra: &[&str]) -> String {
        let mut args = vec!["memory", "save", "--title", title, "--content", "body"];
        args.extend(extra);
        let out = self.ok(&args);
        out.split_whitespace().next().unwrap().to_string()
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

const RULE: &str = "id = \"no-bad\"\ndescription = \"d\"\nfiles = [\"**/*.ts\"]\n[check]\nkind = \"forbid\"\npattern = \"bad\"\n";

#[test]
fn a_failing_check_still_fails_when_its_reader_goes_away() {
    let f = Fixture::new();
    f.write(".agents/checks/no-bad.toml", RULE);
    f.write("a.ts", &"bad\n".repeat(50));
    let mut child = f
        .command(&f.repo(), &["check"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    assert_eq!(child.wait().unwrap().code(), Some(1));
}

#[test]
fn context_reads_a_parent_relative_path_of_a_file_not_written_yet() {
    let f = Fixture::new();
    f.write(
        ".agents/checks/src-only.toml",
        &RULE
            .replace("no-bad", "src-only")
            .replace("**/*.ts", "src/*.ts"),
    );
    fs::create_dir_all(f.repo().join("docs")).unwrap();
    let out = f
        .command(&f.repo().join("docs"), &["context", "../src/new.ts"])
        .output()
        .unwrap();
    assert!(text(&out).contains("[src-only]"), "{}", text(&out));
}

#[test]
fn memory_list_dates_are_local() {
    let f = Fixture::new();
    f.save("dated", &[]);
    // UTC+14 is on the next day for most of the UTC day, UTC-12 on the previous
    // one for the rest: together they never both match the UTC date.
    let day = |zone: &str| {
        let out = f
            .command(&f.repo(), &["memory", "list"])
            .env("TZ", zone)
            .output()
            .unwrap();
        let text = text(&out);
        let line = text
            .lines()
            .find(|l| l.contains("dated"))
            .unwrap()
            .to_string();
        line.split_whitespace().nth(1).unwrap().to_string()
    };
    assert_ne!(day("Etc/GMT-14"), day("Etc/GMT+12"));
}

#[test]
fn negative_review_windows_are_refused() {
    let f = Fixture::new();
    f.save("session", &["--kind", "session_summary"]);
    for args in [
        ["memory", "stale", "--keep-sessions=-1"],
        ["memory", "stale", "--days=-1"],
        ["memory", "tidy", "--days=-1"],
    ] {
        assert_eq!(f.sai(&args).status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn a_rejected_edit_changes_nothing() {
    let f = Fixture::new();
    let id = f.save("kept", &[]);
    for bad in [["--kind", "bogus"], ["--trigger", "cmd:("]] {
        let mut args = vec!["memory", "edit", &id, "--personal", "--until", "3d"];
        args.extend(bad);
        assert!(!f.sai(&args).status.success(), "{args:?}");
        let shown = f.ok(&["memory", "get", &id, "--json"]);
        let value: serde_json::Value = serde_json::from_str(&shown).unwrap();
        assert_eq!(value["memory"]["scope"], "project", "{args:?}");
        assert!(value["expires_at"].is_null(), "{args:?}");
    }
}

#[test]
fn linking_orphans_to_a_folder_that_is_not_there_fails() {
    let f = Fixture::new();
    let missing = f.dir.path().join("repo/nope/deeper");
    let out = f.sai(&["memory", "link", "old", "--path", missing.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("is not a folder"), "{}", text(&out));
}

#[test]
fn kpi_lessons_refuses_a_scope_it_would_ignore() {
    let f = Fixture::new();
    let out = f.sai(&["kpi", "--project", "x", "lessons"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
}

#[test]
fn a_file_anchor_is_reported_as_a_file_anchor() {
    let f = Fixture::new();
    f.write("a.rs", "fn a() {}\n");
    let commit = "git add a.rs && git -c user.name=t -c user.email=t@t commit -qm a";
    let status = Command::new("sh")
        .args(["-c", commit])
        .current_dir(f.repo())
        .status()
        .unwrap();
    assert!(status.success());
    let id = f.save("m", &[]);
    let out = f.ok(&[
        "anchor", "add", &id, "--symbol", "a", "--file", "a.rs", "--kind", "file",
    ]);
    assert!(out.contains("to a.rs (file)"), "{out}");
}

#[test]
fn enforcing_a_code_guard_explains_why_there_is_nothing_to_stop() {
    let f = Fixture::new();
    let id = f.save("no any", &["--never-write", "src/*.ts: any"]);
    let out = f.sai(&["lesson", "promote", &id, "--enforce"]);
    assert!(!out.status.success());
    assert!(
        text(&out).contains("after the code is written"),
        "{}",
        text(&out)
    );
    let out = f.sai(&["lesson", "promote", &id, "--files", "*.ts"]);
    assert_eq!(out.status.code(), Some(2), "--files alone was ignored");
}

#[test]
fn drift_keeps_the_ack_reason_and_lists_no_deleted_link() {
    let f = Fixture::new();
    let link = "id = \"d\"\nkind = \"drift\"\nwatch = [\"code.rs\"]\ntarget = \"doc.md\"\nprompt = \"p\"\n";
    f.write(".agents/links/d.toml", link);
    f.write("code.rs", "1\n");
    f.write("doc.md", "doc\n");
    f.ok(&["drift", "check"]);
    f.ok(&["drift", "ack", "d", "--reason", "still right"]);
    f.ok(&["drift", "check", "--changed"]);
    let all = f.ok(&["drift", "list", "--all"]);
    assert!(all.contains("still right"), "{all}");

    f.write("code.rs", "2\n");
    f.ok(&["drift", "check"]);
    fs::remove_file(f.repo().join(".agents/links/d.toml")).unwrap();
    let open = f.ok(&["drift", "list", "--json"]);
    assert_eq!(open.trim(), "[]");
}

#[test]
fn skills_sync_leaves_alone_a_link_that_still_works_and_accepts_a_current_copy() {
    let f = Fixture::new();
    f.write(".agents/skills/mine/SKILL.md", "x\n");
    f.write(".claude/skills/mine/SKILL.md", "x\n");
    f.write(".claude/skills/mine/.sai-copy", "");
    f.ok(&["skills", "sync", "--check"]);

    let elsewhere = f.dir.path().join("elsewhere/.agents/skills/other");
    fs::create_dir_all(&elsewhere).unwrap();
    let link = f.repo().join(".claude/skills/other");
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    f.ok(&["skills", "sync"]);
    assert!(link.exists(), "a working link of the user was removed");
}

/// Runs `install.sh` against a release made of shell scripts, served by a
/// `curl` that copies files.
fn install(version: &str, new_binary: &str) -> (TempDir, Output) {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = TempDir::new().unwrap();
    let path = |name: &str| dir.path().join(name);
    let script = |file: PathBuf, text: &str| {
        fs::write(&file, text).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    };
    for folder in ["stub", "release", "bin"] {
        fs::create_dir(path(folder)).unwrap();
    }
    script(path("release/sai"), new_binary);
    script(path("release/saispace-mcp"), new_binary);
    script(path("bin/sai"), "#!/bin/sh\necho old\n");
    script(
        path("stub/curl"),
        "#!/bin/sh\nwhile [ $# -gt 0 ]; do case $1 in -o) out=$2; shift;; http*) url=$1;; esac; shift; done\ncase $url in */download/v9.9.9/*) cp \"$RELEASE/${url##*/}\" \"$out\";; *) exit 22;; esac\n",
    );
    script(
        path("stub/uname"),
        "#!/bin/sh\n[ \"$1\" = -s ] && echo Linux || echo x86_64\n",
    );
    let archive = "saispace-v9.9.9-linux-x64.tar.gz";
    let packed = Command::new("sh")
        .args([
            "-c",
            &format!("tar -czf {archive} sai saispace-mcp && sha256sum {archive} > SHA256SUMS"),
        ])
        .current_dir(path("release"))
        .status()
        .unwrap();
    assert!(packed.success());
    let system = std::env::var("PATH").unwrap();
    let out = Command::new("sh")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh"))
        .env("PATH", format!("{}:{system}", path("stub").display()))
        .env("RELEASE", path("release"))
        .env("SAISPACE_VERSION", version)
        .env("SAISPACE_BIN_DIR", path("bin"))
        .output()
        .unwrap();
    (dir, out)
}

#[test]
fn install_accepts_a_version_without_its_v() {
    let (dir, out) = install("9.9.9", "#!/bin/sh\necho new\n");
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        fs::read_to_string(dir.path().join("bin/sai"))
            .unwrap()
            .contains("new")
    );
}

#[test]
fn install_keeps_the_old_binaries_when_the_new_ones_cannot_run() {
    let (dir, out) = install(
        "v9.9.9",
        "#!/bin/sh\necho 'GLIBC_2.99 not found' >&2\nexit 1\n",
    );
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        fs::read_to_string(dir.path().join("bin/sai"))
            .unwrap()
            .contains("old")
    );
    assert_eq!(fs::read_dir(dir.path().join("bin")).unwrap().count(), 1);
}

#[test]
fn bench_refuses_flags_it_would_ignore() {
    let temp = tempfile::tempdir().unwrap();
    let cases: [&[&str]; 4] = [
        &["--dataset", "locomo", "--input", "x.json", "--compare"],
        &["--dataset", "locomo", "--input", "x.json", "--record"],
        &["--external-longmemeval", "x.json", "--compare"],
        &["--limit", "5"],
    ];
    for flags in cases {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_sai"))
            .arg("bench")
            .args(flags)
            .current_dir(temp.path())
            .env("SAISPACE_DB_PATH", temp.path().join("saispace.db"))
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{flags:?}: {stderr}");
        assert!(
            stderr.contains("cannot be used with") || stderr.contains("--limit needs"),
            "{flags:?}: {stderr}"
        );
    }
}
