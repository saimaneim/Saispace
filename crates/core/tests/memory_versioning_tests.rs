use saispace_core::Db;
use saispace_core::models::{MemoryKind, MemoryScope, SaveMemoryInput};
use uuid::Uuid;

async fn setup() -> (tempfile::TempDir, Db, Uuid) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(&dir.path().join("s.db")).await.expect("db");
    let project = db
        .create_project(saispace_core::CreateProjectInput {
            name: "app".to_string(),
            path: dir.path().join("repo").display().to_string(),
        })
        .await
        .expect("project");
    (dir, db, project.id)
}

fn input(project_id: Uuid, title: &str, topic: &str) -> SaveMemoryInput {
    SaveMemoryInput {
        project_id: Some(project_id),
        project_name: None,
        kind: MemoryKind::Decision,
        title: title.to_string(),
        content: "The deploy pipeline runs from the staging branch.".to_string(),
        topic_key: Some(topic.to_string()),
    }
}

#[tokio::test]
async fn a_chain_keeps_every_version_and_shows_only_the_latest() {
    let (_dir, db, project) = setup().await;
    let first = db
        .save_memory(input(project, "Deploy pipeline v1", "deploy/pipeline"))
        .await
        .expect("v1");
    let second = db
        .save_memory_superseding(
            input(project, "Deploy pipeline v2", "deploy/other"),
            first.id,
        )
        .await
        .expect("v2");
    let third = db
        .save_memory_superseding(
            input(project, "Deploy pipeline v3", "deploy/latest"),
            second.id,
        )
        .await
        .expect("v3");

    let v1 = db.get_memory(first.id).await.expect("v1");
    let v2 = db.get_memory(second.id).await.expect("v2");
    assert_eq!(v1.superseded_by, Some(second.id));
    assert!(v1.superseded_at.is_some(), "the date is kept for audit");
    assert_eq!(v2.superseded_by, Some(third.id));
    assert!(
        db.get_memory(third.id)
            .await
            .expect("v3")
            .superseded_by
            .is_none()
    );

    let active = db
        .recent_memories(MemoryScope::Project(project), 10)
        .await
        .expect("recent");
    let ids: Vec<Uuid> = active.iter().map(|m| m.id).collect();
    assert_eq!(ids, [third.id]);

    let history = db
        .recent_memories_with(MemoryScope::Project(project), None, 10, true)
        .await
        .expect("history");
    assert_eq!(history.len(), 3);

    let hits = db
        .search_scoped("deploy pipeline", MemoryScope::Project(project), Some(10))
        .await
        .expect("search");
    let ids: Vec<Uuid> = hits.iter().map(|h| h.id).collect();
    assert_eq!(
        ids,
        [third.id],
        "superseded versions leave the visible results"
    );

    let audit = db
        .search_scoped_with(
            "deploy pipeline",
            MemoryScope::Project(project),
            Some(10),
            true,
        )
        .await
        .expect("audit search");
    assert_eq!(audit.len(), 3, "and stay searchable for audit");
}

#[tokio::test]
async fn superseding_rejects_unknown_self_and_repeats() {
    let (_dir, db, project) = setup().await;
    let one = db
        .save_memory(input(project, "Old rule", "rule/one"))
        .await
        .expect("one");
    let two = db
        .save_memory(input(project, "New rule", "rule/two"))
        .await
        .expect("two");

    let err = db.supersede_memory(one.id, one.id).await.unwrap_err();
    assert!(err.to_string().contains("itself"), "{err}");

    let err = db
        .supersede_memory(Uuid::now_v7(), two.id)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not found"), "{err}");

    db.supersede_memory(one.id, two.id).await.expect("first");
    let err = db.supersede_memory(one.id, two.id).await.unwrap_err();
    assert!(err.to_string().contains("already superseded"), "{err}");
}

#[tokio::test]
async fn superseding_across_projects_is_refused() {
    let (_dir, db, project) = setup().await;
    let other = db
        .create_project(saispace_core::CreateProjectInput {
            name: "other".to_string(),
            path: "/nonexistent/other".to_string(),
        })
        .await
        .expect("project");
    let mine = db
        .save_memory(input(project, "Mine", "mine"))
        .await
        .expect("mine");
    let theirs = db
        .save_memory(input(other.id, "Theirs", "theirs"))
        .await
        .expect("theirs");
    let err = db.supersede_memory(mine.id, theirs.id).await.unwrap_err();
    assert!(err.to_string().contains("share project"), "{err}");
}

#[tokio::test]
async fn triggers_move_to_the_replacement_only_when_it_has_none() {
    let (_dir, db, project) = setup().await;
    let old = db
        .save_memory(input(project, "Port 3000 fails", "port/old"))
        .await
        .expect("old");
    db.set_memory_triggers(old.id, &["address already in use"])
        .await
        .expect("triggers");

    let fresh = db
        .save_memory_superseding(input(project, "Port 3000 fails v2", "port/new"), old.id)
        .await
        .expect("new");
    let moved = db.memory_triggers(fresh.id).await.expect("moved");
    assert_eq!(moved, ["address already in use"]);

    let with_own = db
        .save_memory(input(project, "Other failure", "port/own"))
        .await
        .expect("own");
    db.set_memory_triggers(with_own.id, &["permission denied (publickey)"])
        .await
        .expect("own triggers");
    let replacement = db
        .save_memory_superseding(input(project, "Other failure v2", "port/own2"), with_own.id)
        .await
        .expect("replacement");
    let kept = db.memory_triggers(replacement.id).await.expect("kept");
    assert_eq!(kept, ["permission denied (publickey)"]);
}
