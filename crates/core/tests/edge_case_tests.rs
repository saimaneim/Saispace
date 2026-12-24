use saispace_core::Db;
use saispace_core::db::import::EngramImportOptions;
use saispace_core::memory_render::excerpt;
use saispace_core::models::{
    CreateProjectInput, MemoryKind, MemoryScope, Project, SaveMemoryInput,
};
use saispace_core::secret_scrub::scrub;
use saispace_core::topic_key::normalize_topic_key;
use std::path::Path;
use std::process::Command;

async fn db() -> Db {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    db
}

fn input(project: Option<&Project>, kind: MemoryKind, title: &str, body: &str) -> SaveMemoryInput {
    SaveMemoryInput {
        project_id: project.map(|p| p.id),
        project_name: None,
        kind,
        title: title.to_string(),
        content: body.to_string(),
        topic_key: None,
    }
}

async fn project(db: &Db, path: &Path) -> Project {
    db.create_project(CreateProjectInput {
        name: "demo".to_string(),
        path: path.to_string_lossy().into_owned(),
    })
    .await
    .expect("project")
}

fn git(dir: &Path, args: &[&str]) {
    let done = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("git");
    assert!(done.status.success(), "{args:?}: {done:?}");
}

#[test]
fn secrets_in_common_shapes_are_redacted() {
    for (text, secret) in [
        ("SECRET_KEY=django-insecure-9x8y7z6w", "insecure-9x8y7z6w"),
        ("JWT_SECRET_KEY: \"q1w2e3r4t5y6u7\"", "q1w2e3r4t5y6u7"),
        ("curl -H 'X-API-Key: 9f8e7d6c5b4a3210'", "9f8e7d6c5b4a3210"),
        ("api-key: 9f8e7d6c5b4a3210", "9f8e7d6c5b4a3210"),
        (
            "Authorization: Basic YWRtaW46aHVudGVyMnNlY3JldA==",
            "YWRtaW46aHVudGVy",
        ),
        ("postgres://app:S3cr@tPass@db:5432/app", "tPass"),
    ] {
        let (clean, count) = scrub(text);
        assert_eq!(count, 1, "{text} -> {clean}");
        assert!(!clean.contains(secret), "{text} -> {clean}");
    }
    for text in [
        "Authorization: Basic authentication is off",
        "see https://example.com:8080/@scope/pkg",
        "the secret key lives in the vault",
    ] {
        assert_eq!(scrub(text), (text.to_string(), 0));
    }
}

#[test]
fn topic_keys_keep_letters_of_other_alphabets() {
    for (raw, key) in [
        ("Настройки Сервера", "настройки-сервера"),
        ("部署 脚本", "部署-脚本"),
        ("Straße Łódź", "straße-łodź"),
    ] {
        assert_eq!(normalize_topic_key(raw, ""), key);
    }
}

#[test]
fn a_hash_that_is_not_a_heading_stays_in_the_excerpt() {
    for (text, shown) in [
        ("#123 is still broken", "#123 is still broken"),
        ("#[derive(Debug)] is needed", "#[derive(Debug)] is needed"),
        ("## Goal\nship", "Goal · ship"),
    ] {
        assert_eq!(excerpt(text, 80), shown);
    }
}

#[tokio::test]
async fn a_secret_in_a_topic_key_is_not_stored() {
    let db = db().await;
    let mut lesson = input(None, MemoryKind::Note, "Token", "rotated");
    lesson.topic_key = Some(format!("sbp_{}", &"0123456789abcdef".repeat(3)[..40]));
    let saved = db.save_memory(lesson).await.expect("save");
    let topic = saved.topic_key.unwrap_or_default();
    assert!(!topic.contains("0123456789abcdef"), "{topic}");
}

#[tokio::test]
async fn a_jsonl_file_with_a_byte_order_mark_is_read() {
    let db = db().await;
    let dir = tempfile::tempdir().expect("dir");
    let project = project(&db, dir.path()).await;
    let line = r#"{"id":"01a2141c-0d24-749a-a8e4-b475da924a10","kind":"decision","title":"t","content":"c","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z"}"#;
    let report = db
        .import_memory_jsonl(project.id, "demo", &format!("\u{feff}{line}\r\n"), false)
        .await
        .expect("import");
    assert_eq!(report.added, 1);
}

#[tokio::test]
async fn pinning_and_expiring_reach_another_machine() {
    let here = db().await;
    let there = db().await;
    let dir = tempfile::tempdir().expect("dir");
    let mine = project(&here, dir.path()).await;
    let theirs = project(&there, dir.path()).await;
    let saved = here
        .save_memory(input(Some(&mine), MemoryKind::Decision, "Use WAL", "yes"))
        .await
        .expect("save");
    let text = here.memory_jsonl(mine.id, false).await.expect("export");
    there
        .import_memory_jsonl(theirs.id, "demo", &text, false)
        .await
        .expect("first import");

    here.set_memory_pinned(saved.id, true).await.expect("pin");
    let text = here.memory_jsonl(mine.id, false).await.expect("export");
    there
        .import_memory_jsonl(theirs.id, "demo", &text, false)
        .await
        .expect("pin import");
    assert!(there.get_memory(saved.id).await.expect("memory").pinned);

    let until = chrono::Utc::now() + chrono::Duration::days(3);
    here.set_memory_expiry(saved.id, Some(until))
        .await
        .expect("expiry");
    let text = here.memory_jsonl(mine.id, false).await.expect("export");
    there
        .import_memory_jsonl(theirs.id, "demo", &text, false)
        .await
        .expect("expiry import");
    assert!(there.memory_expiry(saved.id).await.expect("read").is_some());
}

#[tokio::test]
async fn obsidian_notes_are_visible_current_and_writable() {
    let db = db().await;
    let out = tempfile::tempdir().expect("dir");
    let long = db
        .save_memory(input(None, MemoryKind::Note, &"部".repeat(100), "long"))
        .await
        .expect("long title");
    let hidden = db
        .save_memory(input(None, MemoryKind::Note, ".env handling", "dot"))
        .await
        .expect("dot title");
    let gone = db
        .save_memory(input(None, MemoryKind::Note, "Temporary", "old"))
        .await
        .expect("temporary");
    let past = chrono::Utc::now() - chrono::Duration::days(1);
    db.set_memory_expiry(gone.id, Some(past))
        .await
        .expect("expire");

    let names = |dir: &Path| -> Vec<String> {
        std::fs::read_dir(dir)
            .expect("list")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect()
    };
    let written = db
        .export_obsidian(MemoryScope::All, out.path())
        .await
        .expect("export");
    assert_eq!(written, 2);
    let first = names(out.path());
    assert!(first.iter().all(|n| !n.starts_with('.')), "{first:?}");
    assert!(
        first.iter().all(|n| !n.starts_with("Temporary")),
        "{first:?}"
    );

    db.update_memory(
        hidden.id,
        saispace_core::models::UpdateMemoryInput {
            title: Some("Renamed".to_string()),
            content: None,
            kind: None,
            topic_key: None,
        },
    )
    .await
    .expect("rename");
    std::fs::write(out.path().join("mine.md"), "my own note").expect("own");
    db.export_obsidian(MemoryScope::All, out.path())
        .await
        .expect("again");
    let again = names(out.path());
    assert_eq!(again.len(), 3, "{again:?}");
    assert!(again.contains(&"mine.md".to_string()));
    let _ = long;
}

#[tokio::test]
async fn expired_memories_leave_the_timeline_and_the_most_used() {
    let db = db().await;
    let dir = tempfile::tempdir().expect("dir");
    let project = project(&db, dir.path()).await;
    let saved = db
        .save_memory(input(Some(&project), MemoryKind::Decision, "Frozen", "x"))
        .await
        .expect("save");
    db.touch_memories(&[saved.id]).await.expect("use");
    let past = chrono::Utc::now() - chrono::Duration::days(1);
    db.set_memory_expiry(saved.id, Some(past))
        .await
        .expect("expire");

    let days = db
        .project_timeline(project.id, &chrono::Utc)
        .await
        .expect("timeline");
    assert!(days.is_empty(), "{days:?}");
    let stats = db.memory_usage_stats().await.expect("stats");
    assert!(stats.most_used.is_empty(), "{:?}", stats.most_used);
}

#[tokio::test]
async fn another_folders_memory_does_not_name_a_symbol_here() {
    let db = db().await;
    let dir = tempfile::tempdir().expect("dir");
    project(&db, dir.path()).await;
    let mut orphan = input(None, MemoryKind::Bugfix, "parse_config breaks", "x");
    orphan.project_name = Some("elsewhere".to_string());
    db.save_memory(orphan).await.expect("orphan");
    let found = db
        .memories_about_symbol(dir.path(), "src/a.rs", "parse_config")
        .await
        .expect("lookup");
    assert!(found.is_empty(), "{found:?}");
}

#[tokio::test]
async fn merging_a_preference_keeps_it_a_preference() {
    let db = db().await;
    let rule = db
        .save_memory(input(
            None,
            MemoryKind::Preference,
            "Deploy database backups nightly",
            "a",
        ))
        .await
        .expect("rule");
    let mut note = input(
        None,
        MemoryKind::Note,
        "Deploy database backups nightly",
        "b",
    );
    note.topic_key = Some("backups".to_string());
    let note = db.save_memory(note).await.expect("note");
    let merged = db
        .consolidate_memories(saispace_core::models::ConsolidateInput {
            ids: vec![note.id, rule.id],
            title: "Backups".to_string(),
            content: "a b".to_string(),
            kind: None,
            topic_key: None,
        })
        .await
        .expect("merge");
    assert_eq!(merged.kind, MemoryKind::Preference);
}

#[tokio::test]
async fn captured_commits_keep_non_ascii_file_names() {
    let dir = tempfile::tempdir().expect("dir");
    git(dir.path(), &["init", "-q"]);
    std::fs::write(dir.path().join("año.rs"), "fn a() {}\n").expect("write");
    git(dir.path(), &["add", "-A"]);
    git(dir.path(), &["commit", "-qm", "fix: year"]);
    let commits = saispace_core::db::capture::recent_commits(dir.path(), 5).expect("log");
    assert_eq!(commits[0].files, vec!["año.rs".to_string()]);
}

#[tokio::test]
async fn a_worktree_registers_its_repository_without_a_trailing_slash() {
    let db = db().await;
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path().canonicalize().expect("root");
    let main = root.join("work/app");
    std::fs::create_dir_all(&main).expect("main");
    git(&main, &["init", "-q"]);
    git(&main, &["commit", "-qm", "init", "--allow-empty"]);
    let tree = root.join("trees/wt");
    // Relative: git on Windows refuses the prefix of a canonical path.
    git(&main, &["worktree", "add", "-q", "../../trees/wt"]);
    let found = db
        .project_for_path(&tree, true)
        .await
        .expect("register")
        .expect("project");
    let found = std::path::Path::new(&found.path);
    assert!(!found.to_string_lossy().ends_with(['/', '\\']), "{found:?}");
    assert_eq!(found.canonicalize().expect("found"), main);
}

#[tokio::test]
async fn importing_the_same_engram_twice_changes_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let source = dir.path().join("engram.db");
    let pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .expect("engram");
    sqlx::raw_sql(
        "CREATE TABLE observations (id INTEGER PRIMARY KEY, type TEXT, title TEXT,
             content TEXT, project TEXT, created_at TEXT, updated_at TEXT);
         INSERT INTO observations VALUES (1, 'decision', 'Two  spaces', 'body', 'My App',
             '2026-01-01T10:00:00', '2026-01-02T10:00:00');",
    )
    .execute(&pool)
    .await
    .expect("rows");
    pool.close().await;

    let db = db().await;
    let app = db
        .create_project(CreateProjectInput {
            name: "my-app".to_string(),
            path: dir.path().join("my-app").to_string_lossy().into_owned(),
        })
        .await
        .expect("project");
    let options = EngramImportOptions::default();
    let first = db.import_engram(&source, &options).await.expect("first");
    assert_eq!((first.imported, first.linked_to_projects), (1, 1));
    let again = db.import_engram(&source, &options).await.expect("again");
    assert_eq!((again.imported, again.omitted), (0, 1), "{again:?}");
    let saved = db.project_memories(app.id, 5).await.expect("list");
    assert_eq!(
        saved[0].updated_at.to_rfc3339(),
        "2026-01-02T10:00:00+00:00"
    );
}

#[test]
fn a_file_named_with_its_line_or_in_bold_is_found() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::create_dir_all(dir.path().join("src")).expect("src");
    for name in ["a.rs", "b.rs", "c.rs"] {
        std::fs::write(dir.path().join("src").join(name), "x").expect("write");
    }
    let text = "see src/a.rs:42, **src/b.rs** and <src/c.rs:7:3>";
    let found = saispace_core::db::memory_anchors::files_in_text(dir.path(), text, 8);
    assert_eq!(found, ["src/a.rs", "src/b.rs", "src/c.rs"]);
}

#[tokio::test]
async fn an_expired_memory_has_no_stale_anchors() {
    let db = db().await;
    let dir = tempfile::tempdir().expect("dir");
    git(dir.path(), &["init", "-q"]);
    std::fs::write(dir.path().join("a.rs"), "fn a() {}\n").expect("write");
    git(dir.path(), &["add", "-A"]);
    git(dir.path(), &["commit", "-qm", "init"]);
    let saved = db
        .save_memory(input(None, MemoryKind::Note, "About a", "x"))
        .await
        .expect("save");
    db.anchor_memory(saved.id, dir.path(), &["a.rs".to_string()])
        .await
        .expect("anchor");
    std::fs::write(dir.path().join("a.rs"), "fn b() {}\n").expect("change");
    assert_eq!(db.stale_anchors(10).await.expect("stale").len(), 1);
    let past = chrono::Utc::now() - chrono::Duration::days(1);
    db.set_memory_expiry(saved.id, Some(past))
        .await
        .expect("expire");
    assert!(db.stale_anchors(10).await.expect("stale").is_empty());
}
