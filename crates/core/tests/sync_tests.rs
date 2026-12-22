use saispace_core::Db;
use saispace_core::db::sync::SYNC_DIR;
use saispace_core::models::{
    CreateProjectInput, MemoryKind, MemoryRelation, Project, SaveMemoryInput, Visibility,
};

async fn db_with_project(dir: &std::path::Path, file: &str) -> (Db, Project) {
    let db = Db::open(&dir.join(file)).await.expect("db");
    let project = db
        .create_project(CreateProjectInput {
            name: "tienda".into(),
            path: dir.join("repo").display().to_string(),
        })
        .await
        .expect("project");
    (db, project)
}

fn save(project: Option<&Project>, title: &str, topic: Option<&str>) -> SaveMemoryInput {
    SaveMemoryInput {
        project_id: project.map(|p| p.id),
        project_name: None,
        kind: MemoryKind::Decision,
        title: title.into(),
        content: format!("Contenido de {title}"),
        topic_key: topic.map(String::from),
    }
}

#[tokio::test]
async fn export_import_roundtrip_is_idempotent_and_keeps_private_data_home() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (a, pa) = db_with_project(tmp.path(), "a.db").await;
    let shared = a
        .save_memory(save(Some(&pa), "Usar WAL", Some("arch/db")))
        .await
        .expect("shared");
    let other = a
        .save_memory(save(Some(&pa), "Pool de 5 conexiones", None))
        .await
        .expect("other");
    a.link_memories(shared.id, other.id, MemoryRelation::Related)
        .await
        .expect("link");
    a.set_memory_triggers(shared.id, &["database is locked"])
        .await
        .expect("trigger");
    let personal = a
        .save_memory(save(Some(&pa), "Mi atajo personal", None))
        .await
        .expect("personal");
    a.set_memory_scope(personal.id, Visibility::Personal)
        .await
        .expect("scope");
    a.save_memory(save(None, "Preferencia global", None))
        .await
        .expect("global");

    let dir = tmp.path().join("repo").join(SYNC_DIR);
    let counts = a.sync_export(&pa, &dir).await.expect("export");
    assert_eq!((counts.memories, counts.links, counts.triggers), (2, 1, 1));
    let first = std::fs::read(dir.join("memories.jsonl.gz")).expect("file");
    a.sync_export(&pa, &dir).await.expect("export again");
    assert_eq!(
        first,
        std::fs::read(dir.join("memories.jsonl.gz")).expect("file"),
        "deterministic"
    );

    let (b, pb) = db_with_project(tmp.path(), "b.db").await;
    let report = b.sync_import(&pb, &dir).await.expect("import");
    assert_eq!((report.added, report.links, report.triggers), (2, 1, 1));
    let titles: Vec<String> = b
        .recent_memories(saispace_core::models::MemoryScope::All, 50)
        .await
        .expect("list")
        .into_iter()
        .map(|m| m.title)
        .collect();
    assert!(titles.contains(&"Usar WAL".to_string()));
    assert!(
        !titles
            .iter()
            .any(|t| t.contains("personal") || t.contains("global"))
    );

    let again = b.sync_import(&pb, &dir).await.expect("re-import");
    assert_eq!((again.added, again.updated, again.unchanged), (0, 0, 2));
    assert_eq!((again.links, again.triggers), (0, 0));
}

#[tokio::test]
async fn temporary_facts_keep_their_deadline_and_expired_ones_stay_home() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (a, pa) = db_with_project(tmp.path(), "a.db").await;
    let soon = chrono::Utc::now() + chrono::Duration::hours(6);
    let temporary = a
        .save_memory(save(Some(&pa), "Sin cuota", None))
        .await
        .expect("temporary");
    a.set_memory_expiry(temporary.id, Some(soon))
        .await
        .expect("expiry");
    let expired = a
        .save_memory(save(Some(&pa), "Ya caducada", None))
        .await
        .expect("expired");
    a.set_memory_expiry(
        expired.id,
        Some(chrono::Utc::now() - chrono::Duration::hours(1)),
    )
    .await
    .expect("expiry");

    let dir = tmp.path().join("repo").join(SYNC_DIR);
    let counts = a.sync_export(&pa, &dir).await.expect("export");
    assert_eq!(counts.memories, 1);

    let (b, pb) = db_with_project(tmp.path(), "b.db").await;
    b.sync_import(&pb, &dir).await.expect("import");
    let deadline = b.memory_expiry(temporary.id).await.expect("read");
    assert_eq!(deadline.map(|d| d.timestamp()), Some(soon.timestamp()));
}

async fn titles(db: &Db) -> Vec<String> {
    db.recent_memories(saispace_core::models::MemoryScope::All, 50)
        .await
        .expect("list")
        .into_iter()
        .map(|m| m.title)
        .collect()
}

#[tokio::test]
async fn a_merge_travels_without_losing_the_surviving_memory() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("repo").join(SYNC_DIR);
    let (a, pa) = db_with_project(tmp.path(), "a.db").await;
    let old = a
        .save_memory(save(Some(&pa), "Deploy by hand", Some("deploy")))
        .await
        .expect("old");
    a.sync_export(&pa, &dir).await.expect("export");
    let (b, pb) = db_with_project(tmp.path(), "b.db").await;
    b.sync_import(&pb, &dir).await.expect("import");

    let new = a
        .save_memory(save(Some(&pa), "Deploy with a script", None))
        .await
        .expect("new");
    a.supersede_memory(old.id, new.id).await.expect("replace");
    a.update_memory(
        new.id,
        saispace_core::UpdateMemoryInput {
            topic_key: Some("deploy".into()),
            ..Default::default()
        },
    )
    .await
    .expect("the replacement takes the topic");
    a.sync_export(&pa, &dir).await.expect("export");

    b.sync_import(&pb, &dir).await.expect("import");
    assert_eq!(titles(&b).await, vec!["Deploy with a script"]);
    let archived = b.get_memory(old.id).await.expect("old");
    assert_eq!(archived.superseded_by, Some(new.id));
    assert_eq!(archived.title, "Deploy by hand");
}

#[tokio::test]
async fn an_import_never_touches_another_project_or_a_personal_memory() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("repo").join(SYNC_DIR);
    let (a, pa) = db_with_project(tmp.path(), "a.db").await;
    let moved = a
        .save_memory(save(Some(&pa), "Shared text", None))
        .await
        .expect("moved");
    a.save_memory(save(Some(&pa), "Shared topic", Some("notes")))
        .await
        .expect("topic");
    a.sync_export(&pa, &dir).await.expect("export");

    let (b, pb) = db_with_project(tmp.path(), "b.db").await;
    let mine = b
        .save_memory(save(Some(&pb), "My private notes", Some("notes")))
        .await
        .expect("mine");
    b.set_memory_scope(mine.id, Visibility::Personal)
        .await
        .expect("personal");
    sqlx::query("UPDATE memories SET updated_at = '2020-01-01T00:00:00+00:00' WHERE id = ?1")
        .bind(mine.id)
        .execute(b.pool())
        .await
        .expect("age it");
    let elsewhere = b
        .create_project(CreateProjectInput {
            name: "elsewhere".into(),
            path: "/elsewhere".into(),
        })
        .await
        .expect("project");
    sqlx::query(
        "INSERT INTO memories (id, project_id, project_name, kind, title, content, created_at, updated_at)
         VALUES (?1, ?2, 'elsewhere', 'note', 'Not yours', 'x', '2020-01-01T00:00:00+00:00', '2020-01-01T00:00:00+00:00')",
    )
    .bind(moved.id)
    .bind(elsewhere.id)
    .execute(b.pool())
    .await
    .expect("same id, other project");

    let report = b.sync_import(&pb, &dir).await.expect("import");
    assert_eq!((report.added, report.skipped), (1, 1));
    assert_eq!(
        b.get_memory(mine.id).await.expect("mine").title,
        "My private notes"
    );
    assert_eq!(
        b.get_memory(moved.id).await.expect("moved").title,
        "Not yours"
    );
}

#[tokio::test]
async fn an_import_validates_what_the_file_brings() {
    use std::io::Write as _;
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("repo").join(SYNC_DIR);
    std::fs::create_dir_all(&dir).expect("dir");
    let write = |name: &str, text: &str| {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(text.as_bytes()).expect("gz");
        std::fs::write(dir.join(name), gz.finish().expect("gz")).expect("file");
    };
    let one = uuid::Uuid::now_v7();
    let two = uuid::Uuid::now_v7();
    let row = |id: uuid::Uuid, title: &str| {
        format!(
            r#"{{"id":"{id}","kind":"note","title":{title:?},"content":"text","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z"}}"#
        )
    };
    write(
        "memories.jsonl.gz",
        &format!("{}\n{}\n", row(one, "Two\nlines"), row(two, "Second")),
    );
    write(
        "triggers.jsonl.gz",
        &format!(
            "{{\"memory_id\":\"{one}\",\"pattern\":\"error\"}}\n{{\"memory_id\":\"{one}\",\"pattern\":\"database is locked\"}}\n"
        ),
    );
    write(
        "links.jsonl.gz",
        &format!("{{\"from_id\":\"{one}\",\"to_id\":\"{two}\",\"relation\":\"made_up\"}}\n"),
    );
    let (db, project) = db_with_project(tmp.path(), "a.db").await;
    let report = db.sync_import(&project, &dir).await.expect("import");
    assert_eq!((report.added, report.triggers, report.links), (2, 1, 0));
    assert_eq!(db.get_memory(one).await.expect("one").title, "Two lines");
    assert_eq!(
        db.memory_triggers(one).await.expect("triggers"),
        vec!["database is locked"]
    );
    db.memory_links(one).await.expect("links still decode");

    write(
        "memories.jsonl.gz",
        &format!("{}\n{{broken\n", row(one, "x")),
    );
    let err = db.sync_import(&project, &dir).await.expect_err("broken");
    let text = err.to_string();
    assert!(
        text.contains("memories.jsonl.gz") && text.contains("line 2"),
        "{text}"
    );
}

#[tokio::test]
async fn an_edited_trigger_list_travels_and_a_removed_trigger_stays_removed() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("repo").join(SYNC_DIR);
    let (a, pa) = db_with_project(tmp.path(), "a.db").await;
    let m = a
        .save_memory(save(Some(&pa), "Lock", None))
        .await
        .expect("save");
    a.set_memory_triggers(m.id, &["database is locked"])
        .await
        .expect("trigger");
    a.sync_export(&pa, &dir).await.expect("export");
    let (b, pb) = db_with_project(tmp.path(), "b.db").await;
    b.sync_import(&pb, &dir).await.expect("import");

    b.set_memory_triggers::<&str>(m.id, &[])
        .await
        .expect("clear");
    b.sync_import(&pb, &dir).await.expect("import again");
    assert_eq!(
        b.memory_triggers(m.id).await.expect("read"),
        Vec::<String>::new()
    );

    a.set_memory_triggers(m.id, &["cannot commit transaction"])
        .await
        .expect("edit");
    a.sync_export(&pa, &dir).await.expect("export");
    b.sync_import(&pb, &dir).await.expect("import the edit");
    assert_eq!(
        b.memory_triggers(m.id).await.expect("read"),
        vec!["cannot commit transaction"]
    );
}

#[tokio::test]
async fn an_export_knows_what_this_machine_never_imported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("repo").join(SYNC_DIR);
    let (a, pa) = db_with_project(tmp.path(), "a.db").await;
    a.save_memory(save(Some(&pa), "From a colleague", None))
        .await
        .expect("save");
    a.sync_export(&pa, &dir).await.expect("export");
    let (b, pb) = db_with_project(tmp.path(), "b.db").await;
    assert_eq!(b.sync_unseen(&pb, &dir).await.expect("unseen"), 1);
    b.sync_import(&pb, &dir).await.expect("import");
    assert_eq!(b.sync_unseen(&pb, &dir).await.expect("unseen"), 0);
}
