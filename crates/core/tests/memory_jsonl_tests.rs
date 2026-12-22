use saispace_core::Db;
use saispace_core::models::{CreateProjectInput, MemoryKind, SaveMemoryInput};
use uuid::Uuid;

async fn project(db: &Db) -> Uuid {
    db.create_project(CreateProjectInput {
        name: "app".to_string(),
        path: "/nonexistent/app".to_string(),
    })
    .await
    .expect("project")
    .id
}

async fn save(db: &Db, project_id: Uuid, title: &str, kind: MemoryKind) -> Uuid {
    db.save_memory(SaveMemoryInput {
        project_id: Some(project_id),
        project_name: None,
        kind,
        title: title.to_string(),
        content: format!("Body of {title}"),
        topic_key: None,
    })
    .await
    .expect("save")
    .id
}

#[tokio::test]
async fn the_export_is_deterministic_and_skips_session_noise() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(&dir.path().join("a.db")).await.expect("db");
    let project_id = project(&db).await;
    save(&db, project_id, "Uses WAL", MemoryKind::Decision).await;
    save(&db, project_id, "Retry backoff", MemoryKind::Bugfix).await;
    save(&db, project_id, "Chatter", MemoryKind::SessionSummary).await;

    let first = db.memory_jsonl(project_id, false).await.expect("export");
    let second = db.memory_jsonl(project_id, false).await.expect("export");
    assert_eq!(first, second, "two exports of the same data must match");
    assert_eq!(first.lines().count(), 2, "{first}");
    assert!(!first.contains("Chatter"));

    // One memory per line, LF, and the same bytes for the same rows.
    assert!(first.ends_with('\n'));
    assert!(!first.contains("\n\n"));
    let all = db.memory_jsonl(project_id, true).await.expect("all");
    assert!(all.contains("Chatter"));
}

#[tokio::test]
async fn import_is_idempotent_and_never_overwrites_a_newer_local_edit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = Db::open(&dir.path().join("a.db")).await.expect("db");
    let project_id = project(&source).await;
    let id = save(&source, project_id, "Uses WAL", MemoryKind::Decision).await;
    let text = source
        .memory_jsonl(project_id, false)
        .await
        .expect("export");

    let target = Db::open(&dir.path().join("b.db")).await.expect("db");
    let target_project = target
        .create_project(CreateProjectInput {
            name: "app".to_string(),
            path: "/nonexistent/app".to_string(),
        })
        .await
        .expect("project")
        .id;
    let report = target
        .import_memory_jsonl(target_project, "app", &text, false)
        .await
        .expect("import");
    assert_eq!(report.added, 1);
    let again = target
        .import_memory_jsonl(target_project, "app", &text, false)
        .await
        .expect("import again");
    assert_eq!(again.added, 0, "second import must not duplicate");
    assert_eq!(again.unchanged, 1);

    // A local edit newer than the file wins.
    target
        .update_memory(
            id,
            saispace_core::UpdateMemoryInput {
                title: Some("Uses WAL, edited here".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("edit");
    let after = target
        .import_memory_jsonl(target_project, "app", &text, false)
        .await
        .expect("import");
    assert_eq!(after.updated, 0, "the newer local edit was overwritten");
    let memory = target.get_memory(id).await.expect("memory");
    assert_eq!(memory.title, "Uses WAL, edited here");
}

#[tokio::test]
async fn tombstones_travel_so_a_replacement_is_not_lost() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(&dir.path().join("a.db")).await.expect("db");
    let project_id = project(&db).await;
    let old = save(&db, project_id, "Old rule", MemoryKind::Decision).await;
    let new = save(&db, project_id, "New rule", MemoryKind::Decision).await;
    db.supersede_memory(old, new).await.expect("supersede");

    let text = db.memory_jsonl(project_id, false).await.expect("export");
    assert!(text.contains("superseded_by"), "{text}");

    let target = Db::open(&dir.path().join("b.db")).await.expect("db");
    let target_project = target
        .create_project(CreateProjectInput {
            name: "app".to_string(),
            path: "/nonexistent/app".to_string(),
        })
        .await
        .expect("project")
        .id;
    target
        .import_memory_jsonl(target_project, "app", &text, false)
        .await
        .expect("import");
    let imported_old = target.get_memory(old).await.expect("old");
    assert_eq!(imported_old.superseded_by, Some(new));
}

#[tokio::test]
async fn an_import_redacts_secrets_and_carries_triggers_and_expiry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = Db::open(&dir.path().join("a.db")).await.expect("db");
    let project_id = project(&source).await;
    let id = save(&source, project_id, "Tunnel down", MemoryKind::Bugfix).await;
    source
        .set_memory_triggers(id, &["tunnel is not running"])
        .await
        .expect("trigger");
    let until = chrono::Utc::now() + chrono::Duration::hours(5);
    source
        .set_memory_expiry(id, Some(until))
        .await
        .expect("expiry");
    let token = format!("ghp_{}", "a1B2".repeat(9));
    let text = source
        .memory_jsonl(project_id, false)
        .await
        .expect("export")
        .replace("Body of Tunnel down", &format!("token {token}"));

    let target = Db::open(&dir.path().join("b.db")).await.expect("db");
    let target_project = project(&target).await;
    target
        .import_memory_jsonl(target_project, "app", &text, false)
        .await
        .expect("import");
    let memory = target.get_memory(id).await.expect("memory");
    assert!(!memory.content.contains(&token), "a secret was stored");
    assert_eq!(
        target.memory_triggers(id).await.expect("triggers"),
        vec!["tunnel is not running"]
    );
    let expiry = target.memory_expiry(id).await.expect("expiry");
    assert_eq!(expiry.map(|t| t.timestamp()), Some(until.timestamp()));
}

#[tokio::test]
async fn a_taken_topic_does_not_abort_the_import() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(&dir.path().join("a.db")).await.expect("db");
    let project_id = project(&db).await;
    let id = save(&db, project_id, "Moves topic", MemoryKind::Decision).await;
    let line = db.memory_jsonl(project_id, false).await.expect("export");
    db.save_memory(SaveMemoryInput {
        project_id: Some(project_id),
        project_name: None,
        kind: MemoryKind::Decision,
        title: "Owner".into(),
        content: "owns it".into(),
        topic_key: Some("deploy".into()),
    })
    .await
    .expect("owner");
    let mut entry: serde_json::Value = serde_json::from_str(line.trim()).expect("json");
    entry["topic_key"] = "deploy".into();
    entry["title"] = "Edited elsewhere".into();
    entry["updated_at"] = "2099-01-01T00:00:00Z".into();
    let report = db
        .import_memory_jsonl(project_id, "app", &entry.to_string(), false)
        .await
        .expect("import");
    assert_eq!(report.updated, 1);
    let memory = db.get_memory(id).await.expect("memory");
    assert_eq!(memory.title, "Edited elsewhere");
    assert_eq!(memory.topic_key, None);
}
