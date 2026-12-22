//! A connection that read the schema before a migration keeps the old one
//! until it runs a query, and an upsert on a rebuilt index fails to prepare on
//! it. The pool handed out by `Db::open` must not hold such a connection.

use saispace_core::{Db, MemoryKind, SaveMemoryInput};

fn note(n: usize) -> SaveMemoryInput {
    SaveMemoryInput {
        project_id: None,
        project_name: None,
        kind: MemoryKind::Decision,
        title: format!("Note {n}"),
        content: format!("text {n}"),
        topic_key: Some(format!("topic-{n}")),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_connection_of_a_just_migrated_database_can_save() {
    let mut opened = Vec::new();
    for _ in 0..24 {
        opened.push(tokio::spawn(async {
            let dir = tempfile::tempdir().expect("dir");
            let db = Db::open(&dir.path().join("s.db")).await.expect("open");
            let saves = (0..5).map(|n| {
                let db = db.clone();
                tokio::spawn(async move { db.save_memory(note(n)).await.map(|_| ()) })
            });
            for save in saves.collect::<Vec<_>>() {
                save.await.expect("join").expect("save");
            }
        }));
    }
    for task in opened {
        task.await.expect("task");
    }
}

#[tokio::test]
async fn only_an_open_that_saw_the_schema_move_reports_it() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("s.db");
    let (_, first) = Db::open_with_report(&path, None).await.expect("first");
    assert!(first.schema_changed);
    let (_, second) = Db::open_with_report(&path, None).await.expect("second");
    assert!(!second.schema_changed);
}
