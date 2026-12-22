//! CLI plumbing for symbol anchors: index, add, refresh, explain and status.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Sandbox {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(&format!("sai-anchor-{tag}-"))
            .tempdir()
            .expect("tempdir");
        let root = dir.path().to_path_buf();
        fs::create_dir_all(root.join("repo")).expect("repo");
        let mut init = Command::new("git");
        init.args(["init", "-q"]).current_dir(root.join("repo"));
        for var in saispace_core::git_history::REPO_ENV_VARS {
            init.env_remove(var);
        }
        assert!(init.status().expect("git init").success());
        let excludes = root.join("no-excludes");
        fs::write(&excludes, "").expect("excludes");
        let mut config = Command::new("git");
        config
            .args(["config", "core.excludesFile"])
            .arg(&excludes)
            .current_dir(root.join("repo"));
        for var in saispace_core::git_history::REPO_ENV_VARS {
            config.env_remove(var);
        }
        assert!(config.status().expect("git config").success());
        let attributes = root.join("no-attributes");
        fs::write(&attributes, "").expect("attributes");
        let mut attributes_config = Command::new("git");
        attributes_config
            .args(["config", "core.attributesFile"])
            .arg(&attributes)
            .current_dir(root.join("repo"));
        for var in saispace_core::git_history::REPO_ENV_VARS {
            attributes_config.env_remove(var);
        }
        assert!(attributes_config.status().expect("git config").success());
        Self { _dir: dir, root }
    }

    fn repo(&self) -> PathBuf {
        self.root.join("repo")
    }

    fn db(&self) -> PathBuf {
        self.root.join("db/saispace.db")
    }

    fn git(&self, args: &[&str]) {
        Self::git_in(&self.repo(), args);
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let mut command = Command::new("git");
        command
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        for var in saispace_core::git_history::REPO_ENV_VARS {
            command.env_remove(var);
        }
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_CONFIG_") {
                command.env_remove(key);
            }
        }
        assert!(command.status().expect("git").success());
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&[
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=.git/no-hooks",
            "commit",
            "-qm",
            message,
        ]);
    }

    fn sai(&self, args: &[&str]) -> Output {
        self.sai_in(&self.repo(), args)
    }

    /// Commit hash of a revision, for asserting what `explain` reports.
    fn rev(&self, rev: &str) -> String {
        let output = Command::new("git")
            .args(["rev-parse", rev])
            .current_dir(self.repo())
            .output()
            .expect("git rev-parse");
        assert!(output.status.success(), "git rev-parse {rev}");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn sai_in(&self, dir: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_sai"))
            .args(args)
            .current_dir(dir)
            .env("SAISPACE_DB_PATH", self.db())
            .env("SAISPACE_AGENT_NAME", "anchor-test")
            .output()
            .expect("sai")
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn assert_ok(out: &Output) {
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        stdout(out),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Verdict column of the `anchor refresh` table, without its header.
fn verdicts(out: &Output) -> Vec<String> {
    stdout(out)
        .lines()
        .skip(1)
        .filter_map(|line| {
            line.split(" | ")
                .nth(2)
                .map(|verdict| verdict.trim().to_string())
        })
        .collect()
}

async fn latest_memory(db: &Path) -> String {
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(db);
    let pool = sqlx::SqlitePool::connect_with(options).await.expect("pool");
    let id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM memories ORDER BY created_at DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("memory");
    pool.close().await;
    id.to_string()
}

async fn latest_memory_scope(db: &Path) -> String {
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(db);
    let pool = sqlx::SqlitePool::connect_with(options).await.expect("pool");
    let scope: String =
        sqlx::query_scalar("SELECT scope FROM memories ORDER BY created_at DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("scope");
    pool.close().await;
    scope
}

async fn latest_memory_anchors(db: &Path) -> Vec<String> {
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(db);
    let pool = sqlx::SqlitePool::connect_with(options).await.expect("pool");
    let paths: Vec<String> = sqlx::query_scalar(
        "SELECT file_path FROM memory_anchors WHERE memory_id = \
         (SELECT id FROM memories ORDER BY created_at DESC LIMIT 1) ORDER BY file_path",
    )
    .fetch_all(&pool)
    .await
    .expect("anchors");
    pool.close().await;
    paths
}

#[test]
fn anchor_cli_add_refresh_explain_and_status() {
    let sb = Sandbox::new("flow");
    std::fs::write(sb.repo().join("src.rs"), "fn foo() { let x = 1; x + 1 }\n").expect("write");
    sb.commit("first");

    assert_ok(&sb.sai(&["anchor", "index", "--full"]));
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--title",
        "foo",
        "--content",
        "foo adds one",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));

    let added = sb.sai(&[
        "anchor", "add", &memory, "--symbol", "foo", "--file", "src.rs",
    ]);
    assert_ok(&added);

    std::fs::write(
        sb.repo().join("src.rs"),
        "fn foo() {\n // comment\n let x = 1; x + 1\n}\n",
    )
    .expect("write");
    sb.commit("comment");
    let refreshed = sb.sai(&["anchor", "refresh"]);
    assert_ok(&refreshed);
    assert_eq!(
        verdicts(&refreshed),
        vec!["fresh"],
        "{}",
        stdout(&refreshed)
    );

    let explain = sb.sai(&["anchor", "explain", &memory]);
    assert_ok(&explain);
    assert!(stdout(&explain).contains("fresh"), "{}", stdout(&explain));
    assert!(
        stdout(&explain).contains("anchor_hash="),
        "{}",
        stdout(&explain)
    );
    assert!(
        stdout(&explain).contains("current_hash="),
        "{}",
        stdout(&explain)
    );

    std::fs::write(sb.repo().join("src.rs"), "fn kept() {}\n").expect("write");
    sb.commit("delete");
    assert_ok(&sb.sai(&["anchor", "index"]));
    assert_ok(&sb.sai(&["anchor", "refresh"]));
    let status = sb.sai(&["anchor", "status", &memory]);
    assert_ok(&status);
    assert!(stdout(&status).contains("orphaned"), "{}", stdout(&status));
}

#[test]
fn anchor_explain_shows_hashes_and_commit() {
    let sb = Sandbox::new("explain");
    std::fs::write(sb.repo().join("src.rs"), "fn foo() -> i32 { 1 }\n").expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&["anchor", "index", "--full"]));
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--title",
        "foo explain",
        "--content",
        "foo returns one",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));
    assert_ok(&sb.sai(&[
        "anchor", "add", &memory, "--symbol", "foo", "--file", "src.rs",
    ]));

    std::fs::write(sb.repo().join("src.rs"), "fn foo() -> i32 { 2 }\n").expect("write");
    sb.commit("body");
    assert_ok(&sb.sai(&["anchor", "index"]));
    assert_ok(&sb.sai(&["anchor", "refresh"]));
    let explain = sb.sai(&["anchor", "explain", &memory]);
    assert_ok(&explain);
    let text = stdout(&explain);
    assert!(text.contains("anchor_hash="), "{text}");
    assert!(text.contains("current_hash="), "{text}");
    assert!(text.contains("reason=body_changed"), "{text}");
    assert!(text.contains("commit="), "{text}");
    assert!(!text.contains("commit=-"), "{text}");
}

#[test]
fn anchor_explain_reports_the_commit_that_touched_the_symbol() {
    let sb = Sandbox::new("explain-range");
    let source = "fn foo() -> i32 { 1 }\n\nfn bar() -> i32 { 2 }\n";
    std::fs::write(sb.repo().join("src.rs"), source).expect("write");
    sb.commit("first");
    let first = sb.rev("HEAD");
    assert_ok(&sb.sai(&["anchor", "index", "--full"]));
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--title",
        "foo range",
        "--content",
        "foo returns one",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));
    assert_ok(&sb.sai(&[
        "anchor", "add", &memory, "--symbol", "foo", "--file", "src.rs",
    ]));

    // `foo` changes, then only `bar` does: the file's last commit is not the
    // commit that changed the anchored symbol.
    std::fs::write(
        sb.repo().join("src.rs"),
        "fn foo() -> i32 { 2 }\n\nfn bar() -> i32 { 2 }\n",
    )
    .expect("write");
    sb.commit("foo");
    let symbol_commit = sb.rev("HEAD");
    std::fs::write(
        sb.repo().join("src.rs"),
        "fn foo() -> i32 { 2 }\n\nfn bar() -> i32 { 3 }\n",
    )
    .expect("write");
    sb.commit("bar");
    let last = sb.rev("HEAD");
    assert_ne!(first, symbol_commit, "the commits must differ");
    assert_ne!(symbol_commit, last, "the commits must differ");
    assert_ok(&sb.sai(&["anchor", "index"]));
    assert_ok(&sb.sai(&["anchor", "refresh"]));

    let explain = sb.sai(&["anchor", "explain", &memory]);
    assert_ok(&explain);
    let text = stdout(&explain);
    assert!(text.contains("reason=body_changed"), "{text}");
    assert!(text.contains(&format!("commit={symbol_commit}")), "{text}");
    assert!(!text.contains(&format!("commit={last}")), "{text}");
    assert!(!text.contains(&format!("commit={first}")), "{text}");
    assert!(text.contains("scope=symbol"), "{text}");
}

#[test]
fn anchor_explain_does_not_apply_an_outdated_range_to_head() {
    let sb = Sandbox::new("explain-outdated-range");
    std::fs::write(
        sb.repo().join("src.rs"),
        "fn foo() -> i32 { 1 }\n\nfn bar() -> i32 { 2 }\n",
    )
    .expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&["anchor", "index", "--full"]));
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--title",
        "foo range",
        "--content",
        "foo returns one",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));
    assert_ok(&sb.sai(&[
        "anchor", "add", &memory, "--symbol", "foo", "--file", "src.rs",
    ]));

    // Commit B moves `foo` down and edits whatever now sits on its indexed
    // line. The index still describes commit A, so those line numbers must not
    // be applied to HEAD as if they were the symbol's.
    std::fs::write(
        sb.repo().join("src.rs"),
        "fn bar() -> i32 { 3 }\n\nfn foo() -> i32 { 1 }\n",
    )
    .expect("write");
    sb.commit("move foo");
    let moved = sb.rev("HEAD");

    let explain = sb.sai(&["anchor", "explain", &memory]);
    assert_ok(&explain);
    let text = stdout(&explain);
    assert!(text.contains("scope=file"), "{text}");
    assert!(text.contains(&format!("commit={moved}")), "{text}");
}

#[test]
fn anchor_explain_falls_back_to_the_file_commit() {
    let sb = Sandbox::new("explain-fallback");
    std::fs::write(
        sb.repo().join("src.rs"),
        "fn foo() -> i32 {\n    let x = 1;\n    x + 1\n}\n",
    )
    .expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&["anchor", "index", "--full"]));
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--title",
        "foo fallback",
        "--content",
        "foo adds one",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));
    assert_ok(&sb.sai(&[
        "anchor", "add", &memory, "--symbol", "foo", "--file", "src.rs",
    ]));

    // The symbol is gone and the file is shorter than its recorded range, so
    // the range cannot bound the commit.
    std::fs::write(sb.repo().join("src.rs"), "// gone\n").expect("write");
    sb.commit("gone");
    let last = sb.rev("HEAD");
    assert_ok(&sb.sai(&["anchor", "index"]));
    assert_ok(&sb.sai(&["anchor", "refresh"]));

    let explain = sb.sai(&["anchor", "explain", &memory]);
    assert_ok(&explain);
    let text = stdout(&explain);
    assert!(text.contains("orphaned"), "{text}");
    assert!(text.contains(&format!("commit={last}")), "{text}");
    assert!(text.contains("scope=file"), "{text}");
}

#[test]
fn memory_refresh_reindexes_its_repo_and_rejects_another() {
    let sb = Sandbox::new("refresh");
    fs::write(sb.repo().join("src.rs"), "fn foo() -> i32 { 1 }\n").expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--title",
        "foo",
        "--content",
        "returns one",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));
    assert_ok(&sb.sai(&[
        "anchor", "add", &memory, "--symbol", "foo", "--file", "src.rs",
    ]));
    fs::write(sb.repo().join("src.rs"), "fn foo() -> i32 { 2 }\n").expect("write");
    sb.commit("body");

    let other = sb.root.join("other");
    fs::create_dir_all(&other).expect("other");
    let outside = Command::new(env!("CARGO_BIN_EXE_sai"))
        .args(["memory", "anchors", "--refresh", &memory])
        .current_dir(&other)
        .env("SAISPACE_DB_PATH", sb.db())
        .output()
        .expect("sai");
    assert!(!outside.status.success(), "{}", stdout(&outside));

    assert_ok(&sb.sai(&["memory", "anchors", "--refresh", &memory]));
    let before = sb.sai(&["anchor", "refresh"]);
    assert_ok(&before);
    assert!(stdout(&before).contains("fresh"), "{}", stdout(&before));
}

#[test]
fn memory_refresh_reaches_a_live_checkout_when_another_is_missing() {
    let sb = Sandbox::new("refresh-partial");
    fs::write(sb.repo().join("src.rs"), "fn foo() -> i32 { 1 }\n").expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&["anchor", "index", "--full"]));
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--global",
        "--title",
        "foo",
        "--content",
        "returns one",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));
    assert_ok(&sb.sai(&[
        "anchor", "add", &memory, "--symbol", "foo", "--file", "src.rs",
    ]));

    // A second checkout, inside the first only to keep the sandbox together,
    // anchors another symbol to the same memory.
    let other = sb.repo().join("other");
    fs::create_dir_all(&other).expect("other");
    Sandbox::git_in(&other, &["init", "-q"]);
    fs::write(other.join("lib.rs"), "fn bar() -> i32 { 2 }\n").expect("write");
    Sandbox::git_in(&other, &["add", "-A"]);
    Sandbox::git_in(
        &other,
        &["-c", "commit.gpgSign=false", "commit", "-qm", "first"],
    );
    assert_ok(&sb.sai_in(&other, &["anchor", "index", "--full"]));
    assert_ok(&sb.sai_in(
        &other,
        &[
            "anchor", "add", &memory, "--symbol", "bar", "--file", "lib.rs",
        ],
    ));

    // The missing checkout keeps its stored root but must not block the other.
    fs::remove_dir_all(&other).expect("remove other");
    fs::write(sb.repo().join("src.rs"), "fn foo() -> i32 { 2 }\n").expect("write");
    sb.commit("body");
    let refreshed = sb.sai(&["memory", "anchors", "--refresh", &memory]);
    assert_ok(&refreshed);
    assert!(
        stdout(&refreshed).contains("1 symbol anchor"),
        "{}",
        stdout(&refreshed)
    );
}

#[test]
fn anchor_add_replace_swaps_a_moved_symbol() {
    let sb = Sandbox::new("replace");
    fs::create_dir_all(sb.repo().join("src")).expect("src");
    fs::write(sb.repo().join("src/a.rs"), "fn foo() -> i32 { 1 }\n").expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&["anchor", "index", "--full"]));
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--title",
        "foo moved",
        "--content",
        "foo returns one",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));
    assert_ok(&sb.sai(&[
        "anchor", "add", &memory, "--symbol", "foo", "--file", "src/a.rs",
    ]));

    fs::remove_file(sb.repo().join("src/a.rs")).expect("remove");
    fs::write(sb.repo().join("src/b.rs"), "fn foo() -> i32 { 1 }\n").expect("write");
    sb.commit("move");
    assert_ok(&sb.sai(&["anchor", "index"]));

    let replaced = sb.sai(&[
        "anchor",
        "add",
        &memory,
        "--symbol",
        "foo",
        "--file",
        "src/b.rs",
        "--replace",
        "foo",
        "--replace-file",
        "src/a.rs",
    ]);
    assert_ok(&replaced);
    assert!(
        stdout(&replaced).contains("src/b.rs"),
        "{}",
        stdout(&replaced)
    );

    let explain = sb.sai(&["anchor", "explain", &memory]);
    assert_ok(&explain);
    let text = stdout(&explain);
    assert!(text.contains("src/b.rs"), "{text}");
    assert!(
        !text.contains("src/a.rs"),
        "the old anchor is gone:\n{text}"
    );
    assert!(text.contains("fresh"), "{text}");
}

#[test]
fn anchor_add_replace_resolves_a_gone_file_whose_directory_is_gone() {
    let sb = Sandbox::new("replace-gone-dir");
    fs::create_dir_all(sb.repo().join("src/old")).expect("src/old");
    fs::write(sb.repo().join("src/old/a.rs"), "fn foo() -> i32 { 1 }\n").expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&["anchor", "index", "--full"]));
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--title",
        "foo moved",
        "--content",
        "foo returns one",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));
    assert_ok(&sb.sai(&[
        "anchor",
        "add",
        &memory,
        "--symbol",
        "foo",
        "--file",
        "src/old/a.rs",
    ]));

    fs::remove_dir_all(sb.repo().join("src/old")).expect("remove directory");
    fs::write(sb.repo().join("src/b.rs"), "fn foo() -> i32 { 1 }\n").expect("write");
    sb.commit("move");
    assert_ok(&sb.sai(&["anchor", "index"]));

    let replaced = sb.sai(&[
        "anchor",
        "add",
        &memory,
        "--symbol",
        "foo",
        "--file",
        "src/b.rs",
        "--replace",
        "foo",
        "--replace-file",
        "src/old/a.rs",
    ]);
    assert_ok(&replaced);
    assert!(
        stdout(&replaced).contains("src/b.rs"),
        "{}",
        stdout(&replaced)
    );
}

#[test]
fn anchor_add_replace_resolves_a_gone_file_from_the_current_directory() {
    let sb = Sandbox::new("replace-subdir");
    fs::create_dir_all(sb.repo().join("src")).expect("src");
    fs::write(sb.repo().join("src/a.rs"), "fn foo() -> i32 { 1 }\n").expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&["anchor", "index", "--full"]));
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--title",
        "foo moved",
        "--content",
        "foo returns one",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));
    assert_ok(&sb.sai(&[
        "anchor", "add", &memory, "--symbol", "foo", "--file", "src/a.rs",
    ]));

    fs::remove_file(sb.repo().join("src/a.rs")).expect("remove");
    fs::write(sb.repo().join("src/b.rs"), "fn foo() -> i32 { 1 }\n").expect("write");
    sb.commit("move");
    assert_ok(&sb.sai(&["anchor", "index"]));

    let src = sb.repo().join("src");
    let replaced = sb.sai_in(
        &src,
        &[
            "anchor",
            "add",
            &memory,
            "--symbol",
            "foo",
            "--file",
            "b.rs",
            "--replace",
            "foo",
            "--replace-file",
            "a.rs",
        ],
    );
    assert_ok(&replaced);
    assert!(
        stdout(&replaced).contains("src/b.rs"),
        "{}",
        stdout(&replaced)
    );
}

#[test]
fn anchor_status_and_explain_evaluate_file_anchors_on_disk() {
    let sb = Sandbox::new("file-live");
    fs::write(sb.repo().join("notes.txt"), "original\n").expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--title",
        "notes",
        "--content",
        "about notes",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));
    assert_ok(&sb.sai(&[
        "anchor",
        "add",
        &memory,
        "--symbol",
        "notes",
        "--file",
        "notes.txt",
        "--kind",
        "file",
    ]));

    let fresh = sb.sai(&["anchor", "status", &memory]);
    assert_ok(&fresh);
    assert!(
        stdout(&fresh).contains("notes.txt | fresh"),
        "{}",
        stdout(&fresh)
    );

    fs::write(sb.repo().join("notes.txt"), "edited\n").expect("write");
    let stale = sb.sai(&["anchor", "status", &memory]);
    assert_ok(&stale);
    assert!(
        stdout(&stale).contains("notes.txt | stale"),
        "status must read the file, not the stored state:\n{}",
        stdout(&stale)
    );
    let explain = sb.sai(&["anchor", "explain", &memory]);
    assert_ok(&explain);
    assert!(
        stdout(&explain).contains("notes.txt | stale"),
        "{}",
        stdout(&explain)
    );
}

#[test]
fn anchor_list_limits_must_be_positive() {
    let sb = Sandbox::new("limit");
    let out = sb.sai(&["memory", "anchors", "--limit", "0"]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("greater than zero"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(unix)]
#[test]
fn anchor_refresh_continues_when_indexing_fails() {
    use std::os::unix::fs::PermissionsExt as _;

    let sb = Sandbox::new("refresh-index-fails");
    fs::write(sb.repo().join("src.rs"), "fn foo() -> i32 { 1 }\n").expect("write");
    fs::create_dir_all(sb.repo().join("locked")).expect("locked");
    fs::write(sb.repo().join("locked/hidden.rs"), "fn hidden() {}\n").expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&["anchor", "index", "--full"]));
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--title",
        "foo",
        "--content",
        "returns one",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));
    assert_ok(&sb.sai(&[
        "anchor", "add", &memory, "--symbol", "foo", "--file", "src.rs",
    ]));

    // An unreadable directory makes the index fail without touching the
    // anchors already stored, so the refresh must still report their verdict.
    let locked = sb.repo().join("locked");
    let original = fs::metadata(&locked).expect("metadata").permissions();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod");
    let refreshed = sb.sai(&["anchor", "refresh"]);
    fs::set_permissions(&locked, original).expect("restore");
    assert_ok(&refreshed);
    assert!(
        String::from_utf8_lossy(&refreshed.stderr).contains("warning"),
        "{}",
        String::from_utf8_lossy(&refreshed.stderr)
    );
    assert_eq!(
        verdicts(&refreshed),
        vec!["fresh"],
        "{}",
        stdout(&refreshed)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn anchor_add_rejects_a_non_utf8_replace_file() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt as _;

    let sb = Sandbox::new("replace-non-utf8");
    fs::write(sb.repo().join("src.rs"), "fn foo() {}\n").expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&["anchor", "index", "--full"]));
    assert_ok(&sb.sai(&["memory", "save", "--title", "foo", "--content", "foo"]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));

    let nested = sb.repo().join(OsString::from_vec(b"nested-\xff".to_vec()));
    fs::create_dir_all(&nested).expect("nested");
    let out = sb.sai_in(
        &nested,
        &[
            "anchor",
            "add",
            &memory,
            "--symbol",
            "foo",
            "--file",
            "../src.rs",
            "--replace",
            "foo",
            "--replace-file",
            "absent.rs",
        ],
    );
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("UTF-8"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(unix)]
#[test]
fn anchor_add_replace_rejects_a_retargeted_symlink() {
    let sb = Sandbox::new("replace-retargeted-link");
    fs::create_dir_all(sb.repo().join("src")).expect("src");
    fs::write(sb.repo().join("src/old.rs"), "fn foo() -> i32 { 1 }\n").expect("write");
    fs::write(sb.repo().join("src/new.rs"), "fn foo() -> i32 { 2 }\n").expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&["anchor", "index", "--full"]));
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--title",
        "foo",
        "--content",
        "returns one",
    ]));
    let memory = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(latest_memory(&sb.db()));
    assert_ok(&sb.sai(&[
        "anchor",
        "add",
        &memory,
        "--symbol",
        "foo",
        "--file",
        "src/old.rs",
    ]));

    // The link resolves to the anchored file, but the memory records the
    // target: a replacement named through the link cannot prove it is the
    // file that was anchored, so it must not retarget the binding.
    std::os::unix::fs::symlink("old.rs", sb.repo().join("src/link.rs")).expect("symlink");
    let out = sb.sai(&[
        "anchor",
        "add",
        &memory,
        "--symbol",
        "foo",
        "--file",
        "src/new.rs",
        "--replace",
        "foo",
        "--replace-file",
        "src/link.rs",
    ]);
    assert!(!out.status.success(), "{}", stdout(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("not anchored") && stderr.contains("src/link.rs"),
        "{stderr}"
    );
}

#[test]
fn a_rejected_supersede_changes_nothing() {
    let sb = Sandbox::new("supersede-anchors");
    fs::write(sb.repo().join("a.rs"), "fn a() {}\n").expect("write");
    fs::write(sb.repo().join("b.rs"), "fn b() {}\n").expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--global",
        "--personal",
        "--title",
        "old",
        "--content",
        "old",
    ]));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let old = runtime.block_on(latest_memory(&sb.db()));

    // A topic row anchored to a.rs, then an update anchored to b.rs whose
    // supersede is refused: neither the content nor its anchors change.
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--personal",
        "--topic",
        "notes",
        "--title",
        "notes",
        "--content",
        "one",
        "--file",
        "a.rs",
    ]));
    let failed = sb.sai(&[
        "memory",
        "save",
        "--personal",
        "--topic",
        "notes",
        "--title",
        "notes",
        "--content",
        "two",
        "--file",
        "b.rs",
        "--supersedes",
        &old,
    ]);
    assert!(!failed.status.success(), "{}", stdout(&failed));
    let anchors = runtime.block_on(latest_memory_anchors(&sb.db()));
    assert_eq!(
        anchors,
        vec!["a.rs".to_string()],
        "a refused save leaves the memory as it was"
    );
}

#[test]
fn memory_save_keeps_personal_scope_when_superseding_fails() {
    let sb = Sandbox::new("supersede-scope");
    fs::write(sb.repo().join("src.rs"), "fn foo() {}\n").expect("write");
    sb.commit("first");
    assert_ok(&sb.sai(&[
        "memory",
        "save",
        "--global",
        "--personal",
        "--title",
        "old",
        "--content",
        "old",
    ]));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let old = runtime.block_on(latest_memory(&sb.db()));

    // The scopes match, so the supersede is only rejected for its project
    // after the replacement has been saved as personal.
    let failed = sb.sai(&[
        "memory",
        "save",
        "--personal",
        "--title",
        "new",
        "--content",
        "new",
        "--supersedes",
        &old,
    ]);
    assert!(!failed.status.success(), "{}", stdout(&failed));
    let scope = runtime.block_on(latest_memory_scope(&sb.db()));
    assert_eq!(
        scope, "personal",
        "a failed supersede must leave the replacement unexportable"
    );
}
