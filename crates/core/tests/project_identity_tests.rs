//! A memory belongs to one project, whatever its folder is called.

use saispace_core::Db;
use saispace_core::db::import::EngramImportOptions;
use saispace_core::models::{
    ConsolidateInput, CreateProjectInput, Memory, MemoryKind, MemoryScope, Project,
    SaveMemoryInput, UpdateProjectInput, Visibility,
};

async fn db() -> Db {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    db
}

async fn project(db: &Db, name: &str, path: &str) -> Project {
    db.create_project(CreateProjectInput {
        name: name.into(),
        path: path.into(),
    })
    .await
    .expect("project")
}

fn input(project: Option<&Project>, title: &str, topic: Option<&str>) -> SaveMemoryInput {
    SaveMemoryInput {
        project_id: project.map(|p| p.id),
        project_name: None,
        kind: MemoryKind::Decision,
        title: title.into(),
        content: format!("Body of {title}"),
        topic_key: topic.map(String::from),
    }
}

async fn save(db: &Db, project: Option<&Project>, title: &str, topic: Option<&str>) -> Memory {
    db.save_memory(input(project, title, topic))
        .await
        .expect("save")
}

#[tokio::test]
async fn two_projects_with_the_same_folder_name_keep_their_own_topics() {
    let db = db().await;
    let one = project(&db, "app", "/work/one/app").await;
    let two = project(&db, "app", "/work/two/app").await;
    let a = save(&db, Some(&one), "Auth uses tokens", Some("auth")).await;
    let b = save(&db, Some(&two), "Auth uses cookies", Some("auth")).await;
    assert_ne!(a.id, b.id, "the second project overwrote the first one");
    let kept = db.get_memory(a.id).await.expect("first");
    assert_eq!(kept.title, "Auth uses tokens");
    assert_eq!(kept.project_id, Some(one.id));
    assert_eq!(
        db.memory_id_for_topic(Some(two.id), "auth")
            .await
            .expect("lookup"),
        Some(b.id)
    );
    assert_eq!(
        db.memory_id_for_topic(None, "auth").await.expect("lookup"),
        None
    );
}

#[tokio::test]
async fn global_and_unregistered_projects_keep_their_own_topics() {
    let db = db().await;
    let orphan = |name: &str| SaveMemoryInput {
        project_name: Some(name.into()),
        ..input(None, name, Some("auth"))
    };
    let global = save(&db, None, "Everywhere", Some("auth")).await;
    let one = db.save_memory(orphan("one")).await.expect("one");
    let two = db.save_memory(orphan("two")).await.expect("two");
    assert!(global.id != one.id && one.id != two.id && global.id != two.id);
}

#[tokio::test]
async fn a_renamed_project_still_updates_and_merges_its_memories() {
    let db = db().await;
    let app = project(&db, "app", "/work/app").await;
    let old = save(&db, Some(&app), "Deploy with rsync", Some("deploy")).await;
    let renamed = db
        .update_project(
            app.id,
            UpdateProjectInput {
                name: Some("shop".into()),
                ..Default::default()
            },
        )
        .await
        .expect("rename");
    let again = save(&db, Some(&renamed), "Deploy with docker", Some("deploy")).await;
    assert_eq!(again.id, old.id, "the topic was duplicated after a rename");
    assert_eq!(again.project_name.as_deref(), Some("shop"));

    let before = save(&db, Some(&renamed), "Another note", None).await;
    db.update_project(
        app.id,
        UpdateProjectInput {
            name: Some("store".into()),
            ..Default::default()
        },
    )
    .await
    .expect("rename again");
    let app = db.get_project(app.id).await.expect("read").expect("some");
    let after = save(&db, Some(&app), "One more note", None).await;
    db.consolidate_memories(ConsolidateInput {
        ids: vec![before.id, after.id],
        title: "Both notes".into(),
        content: "merged".into(),
        kind: None,
        topic_key: None,
    })
    .await
    .expect("memories of one project merge whatever its name was");
}

#[tokio::test]
async fn deleting_same_name_projects_never_collides_on_a_topic() {
    let db = db().await;
    let one = project(&db, "app", "/work/one/app").await;
    let two = project(&db, "app", "/work/two/app").await;
    save(&db, Some(&one), "First", Some("auth")).await;
    save(&db, Some(&two), "Second", Some("auth")).await;
    db.delete_project(one.id).await.expect("first");
    db.delete_project(two.id).await.expect("second");
    let groups = db.orphan_memory_groups().await.expect("orphans");
    assert_eq!(groups[0].count, 2, "both memories survive");
}

#[tokio::test]
async fn saving_on_the_topic_of_an_archived_memory_is_visible() {
    let db = db().await;
    let app = project(&db, "app", "/work/app").await;
    let old = save(&db, Some(&app), "Old way", Some("deploy")).await;
    let new = save(&db, Some(&app), "New way", None).await;
    db.supersede_memory(old.id, new.id).await.expect("archive");
    let again = save(&db, Some(&app), "Third way", Some("deploy")).await;
    assert_ne!(again.id, old.id, "the text went into an archived memory");
    let live = db
        .recent_memories(MemoryScope::Project(app.id), 10)
        .await
        .expect("list");
    assert!(live.iter().any(|m| m.title == "Third way"));
    assert_eq!(
        db.get_memory(old.id).await.expect("old").title,
        "Old way",
        "the archived text is history and stays as it was"
    );
}

#[tokio::test]
async fn deleting_a_replacement_brings_the_old_ones_back_without_a_clash() {
    let db = db().await;
    let app = project(&db, "app", "/work/app").await;
    let old = save(&db, Some(&app), "Old way", Some("deploy")).await;
    let new = save(&db, Some(&app), "New way", None).await;
    db.supersede_memory(old.id, new.id).await.expect("archive");
    save(&db, Some(&app), "Third way", Some("deploy")).await;
    db.delete_memory(new.id).await.expect("delete");
    let back = db.get_memory(old.id).await.expect("old");
    assert_eq!(back.superseded_by, None);
    assert_eq!(back.superseded_at, None);
    assert_eq!(back.topic_key, None);
}

#[tokio::test]
async fn importing_again_does_not_revive_merged_memories() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("engram.db");
    let pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .expect("engram");
    sqlx::raw_sql(
        "CREATE TABLE observations (id INTEGER PRIMARY KEY, type TEXT, title TEXT, content TEXT,
            topic_key TEXT, updated_at TEXT);
         INSERT INTO observations VALUES
            (1, 'decision', 'Use WAL mode', 'one', 'db-wal', '2026-01-01 10:00:00'),
            (2, 'decision', 'Use WAL journal', 'two', 'db-journal', '2026-01-02 10:00:00');",
    )
    .execute(&pool)
    .await
    .expect("rows");
    pool.close().await;

    let db = db().await;
    let options = EngramImportOptions::default();
    db.import_engram(&source, &options).await.expect("import");
    let all = db
        .recent_memories(MemoryScope::All, 10)
        .await
        .expect("list");
    db.consolidate_memories(ConsolidateInput {
        ids: all.iter().map(|m| m.id).collect(),
        title: "WAL".into(),
        content: "merged".into(),
        kind: None,
        topic_key: None,
    })
    .await
    .expect("merge");
    let again = db.import_engram(&source, &options).await.expect("again");
    assert_eq!(again.imported, 0, "{:?}", again.skipped);
    let live = db
        .recent_memories(MemoryScope::All, 10)
        .await
        .expect("list");
    assert_eq!(live.len(), 1, "the merged duplicate came back");
}

#[tokio::test]
async fn a_replacement_inherits_what_kept_the_old_memory_private_and_visible() {
    let db = db().await;
    let app = project(&db, "app", "/work/app").await;
    let old = save(&db, Some(&app), "My shortcut", None).await;
    db.set_memory_scope(old.id, Visibility::Personal)
        .await
        .expect("personal");
    db.set_memory_pinned(old.id, true).await.expect("pin");
    let new = db
        .save_memory_superseding(input(Some(&app), "My new shortcut", None), old.id)
        .await
        .expect("replace a personal memory");
    assert_eq!(new.scope, Visibility::Personal, "it would have been shared");
    assert!(new.pinned, "the pin was lost");
}

#[tokio::test]
async fn a_rejected_replacement_saves_nothing() {
    let db = db().await;
    let app = project(&db, "app", "/work/app").await;
    let other = project(&db, "other", "/work/other").await;
    let foreign = save(&db, Some(&other), "Foreign", None).await;
    db.save_memory_superseding(input(Some(&app), "Orphaned draft", None), foreign.id)
        .await
        .expect_err("another project's memory cannot be replaced");
    let saved = db
        .project_memories(app.id, 10)
        .await
        .expect("list of the project");
    assert!(saved.is_empty(), "a rejected save left a memory behind");
}

#[tokio::test]
async fn a_taken_topic_is_named_when_a_merge_wants_it() {
    let db = db().await;
    let app = project(&db, "app", "/work/app").await;
    save(&db, Some(&app), "Owner", Some("deploy")).await;
    let a = save(&db, Some(&app), "One", None).await;
    let b = save(&db, Some(&app), "Two", None).await;
    let err = db
        .consolidate_memories(ConsolidateInput {
            ids: vec![a.id, b.id],
            title: "Merged".into(),
            content: "merged".into(),
            kind: None,
            topic_key: Some("deploy".into()),
        })
        .await
        .expect_err("the topic is taken");
    assert!(err.to_string().contains("topic 'deploy' already exists"));
}

#[tokio::test]
async fn an_id_in_the_text_never_links_two_unrelated_projects() {
    let db = db().await;
    let app = project(&db, "app", "/work/app").await;
    let other = project(&db, "other", "/work/other").await;
    let foreign = save(&db, Some(&other), "Foreign", None).await;
    let global = save(&db, None, "Global rule", None).await;
    let text = format!(
        "see {} and {}",
        saispace_core::short_id(foreign.id),
        saispace_core::short_id(global.id)
    );
    let memory = db
        .save_memory(SaveMemoryInput {
            content: text,
            ..input(Some(&app), "Mine", None)
        })
        .await
        .expect("save");
    let links = db.memory_links(memory.id).await.expect("links");
    let linked: Vec<_> = links.iter().map(|l| l.id).collect();
    assert_eq!(linked, vec![global.id]);
}

#[tokio::test]
async fn a_title_is_always_one_line() {
    let db = db().await;
    let memory = save(&db, None, "First line\n- fake entry\r\n  third", None).await;
    assert_eq!(memory.title, "First line - fake entry third");
}

#[tokio::test]
async fn the_kind_filter_sees_past_the_newest_memories() {
    let db = db().await;
    db.save_memory(SaveMemoryInput {
        kind: MemoryKind::Bugfix,
        ..input(None, "The only bugfix", None)
    })
    .await
    .expect("save");
    for i in 0..210 {
        save(&db, None, &format!("Decision {i}"), None).await;
    }
    let fixes = db
        .recent_memories_with(MemoryScope::All, Some(MemoryKind::Bugfix), 10, false)
        .await
        .expect("list");
    assert_eq!(fixes.len(), 1);
}
