//! An expired fact is over: nothing shows it again as if it still held.

use chrono::{Duration, Utc};
use saispace_core::Db;
use saispace_core::models::{
    ConsolidateInput, Memory, MemoryKind, MemoryRelation, MemoryScope, SaveMemoryInput,
};

async fn db() -> Db {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    db
}

async fn save(db: &Db, title: &str, content: &str) -> Memory {
    db.save_memory(SaveMemoryInput {
        project_id: None,
        project_name: None,
        kind: MemoryKind::Bugfix,
        title: title.into(),
        content: content.into(),
        topic_key: None,
    })
    .await
    .expect("save")
}

async fn expire(db: &Db, memory: &Memory, hours: i64) {
    db.set_memory_expiry(memory.id, Some(Utc::now() + Duration::hours(hours)))
        .await
        .expect("expiry");
}

#[tokio::test]
async fn expired_memories_leave_search_lists_and_context() {
    let db = db().await;
    let live = save(&db, "Quota restored", "the tunnel quota is back").await;
    let gone = save(&db, "Tunnel quota spent", "no tunnel quota today").await;
    db.link_memories(live.id, gone.id, MemoryRelation::Related)
        .await
        .expect("link");
    expire(&db, &gone, -1).await;

    let hits = db
        .search_scoped_with("tunnel quota", MemoryScope::GlobalOnly, Some(10), false)
        .await
        .expect("search");
    assert!(hits.iter().any(|h| h.id == live.id));
    assert!(
        hits.iter().all(|h| h.id != gone.id),
        "found directly or as a linked neighbour"
    );
    let listed = db
        .recent_memories(MemoryScope::GlobalOnly, 10)
        .await
        .expect("list");
    assert!(listed.iter().all(|m| m.id != gone.id));
    let audit = db
        .recent_memories_with(MemoryScope::GlobalOnly, None, 10, true)
        .await
        .expect("audit");
    assert!(audit.iter().any(|m| m.id == gone.id), "still auditable");
}

#[tokio::test]
async fn expired_memories_take_no_seat_in_the_context() {
    let db = db().await;
    let live = save(&db, "Lasting fact", "it still holds").await;
    for i in 0..6 {
        let gone = save(&db, &format!("Spent quota {i}"), "over").await;
        expire(&db, &gone, -1).await;
    }
    let context = db
        .memory_context(MemoryScope::GlobalOnly, 2)
        .await
        .expect("context");
    let ids: Vec<_> = context.memories.iter().map(|m| m.id).collect();
    assert_eq!(ids, vec![live.id]);
}

#[tokio::test]
async fn a_recurring_lesson_shows_once_and_never_after_it_expires() {
    let db = db().await;
    let lesson = save(&db, "Port already in use", "kill the old server").await;
    db.set_memory_triggers(lesson.id, &["address already in use 8080"])
        .await
        .expect("trigger");
    for _ in 0..3 {
        db.touch_memories(&[lesson.id]).await.expect("use");
    }
    let mut context = db
        .memory_context(MemoryScope::GlobalOnly, 10)
        .await
        .expect("context");
    assert_eq!(context.recurring.len(), 1);
    assert!(context.memories.is_empty(), "listed twice");

    expire(&db, &lesson, 2).await;
    db.attach_temporary(&mut context, Utc::now())
        .await
        .expect("temporary");
    assert_eq!(context.temporary.len(), 1);
    assert!(context.recurring.is_empty(), "listed twice");

    expire(&db, &lesson, -1).await;
    let context = db
        .memory_context(MemoryScope::GlobalOnly, 10)
        .await
        .expect("context");
    assert!(context.recurring.is_empty(), "an expired lesson came back");
}

#[tokio::test]
async fn a_merge_is_temporary_only_when_every_part_is() {
    let db = db().await;
    let merge = async |ids: Vec<uuid::Uuid>| {
        db.consolidate_memories(ConsolidateInput {
            ids,
            title: "Merged".into(),
            content: "merged".into(),
            kind: None,
            topic_key: None,
        })
        .await
        .expect("merge")
        .id
    };
    let lasting = save(&db, "Lasting", "a").await;
    let temporary = save(&db, "Temporary", "b").await;
    expire(&db, &temporary, 2).await;
    let kept = merge(vec![lasting.id, temporary.id]).await;
    assert_eq!(db.memory_expiry(kept).await.expect("expiry"), None);

    let short = save(&db, "Short", "c").await;
    let long = save(&db, "Long", "d").await;
    expire(&db, &short, 1).await;
    expire(&db, &long, 5).await;
    let latest = db.memory_expiry(long.id).await.expect("expiry");
    let both = merge(vec![short.id, long.id]).await;
    assert_eq!(db.memory_expiry(both).await.expect("expiry"), latest);
}

#[tokio::test]
async fn tidy_leaves_temporary_and_oversized_pairs_alone() {
    let db = db().await;
    save(&db, "Tunnel quota spent today", "a").await;
    let twin = save(&db, "Tunnel quota spent today", "b").await;
    expire(&db, &twin, 2).await;
    let big = |c: &str| c.repeat(12_000);
    save(&db, "Payment ledger layout", &big("x")).await;
    save(&db, "Payment ledger layout", &big("y")).await;
    let plan = db
        .tidy_plan(MemoryScope::GlobalOnly, 60, 3)
        .await
        .expect("plan");
    assert!(plan.duplicates.is_empty(), "{:?}", plan.duplicates.len());
    db.apply_tidy(&plan).await.expect("apply");
}
