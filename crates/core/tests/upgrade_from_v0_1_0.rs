//! Upgrade a real v0.1.0 database: data survives, every table keeps its rows
//! and known searches return the same memories.

use saispace_core::db::migrations;
use saispace_core::{Db, MemoryScope};
use std::fs;
use std::path::{Path, PathBuf};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/db/v0_1_0.sqlite")
}

fn copy_fixture(tag: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(format!("{tag}.sqlite"));
    fs::copy(fixture(), &path).expect("copy fixture");
    (dir, path)
}

const TABLES: &[&str] = &[
    "projects",
    "project_technologies",
    "tech_rules",
    "memories",
    "secrets",
    "secret_grants",
    "memory_links",
    "kpi_snapshots",
    "memory_triggers",
    "memory_expiry",
];

async fn counts(db: &Db) -> Vec<(String, i64)> {
    let mut rows = Vec::new();
    for table in TABLES {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_one(db.pool())
            .await
            .unwrap_or_else(|err| panic!("count {table}: {err}"));
        rows.push(((*table).to_string(), count));
    }
    rows
}

#[tokio::test]
async fn upgrade_from_v0_1_0() {
    let (_dir, path) = copy_fixture("upgrade");

    let old = Db::open_read_only(&path).await.expect("open fixture");
    let state = old.migration_state().await.expect("old state");
    assert_eq!(
        state.applied.len(),
        0,
        "fixture already has schema_migrations"
    );
    assert_eq!(state.legacy.len(), 15, "fixture is not a v0.1.0 database");
    assert_eq!(state.current(), 0);
    let before = counts(&old).await;
    old.pool().close().await;

    let (db, report) = Db::open_with_report(&path, None)
        .await
        .expect("upgrade fixture");
    assert_eq!(report.adopted, 15);
    assert_eq!(report.applied.len(), 13);
    assert_eq!(report.current, migrations::SCHEMA_VERSION);

    let after = counts(&db).await;
    assert_eq!(before, after, "a migration lost rows");
    assert_eq!(
        after.iter().find(|(t, _)| t == "memories").map(|(_, n)| *n),
        Some(5)
    );

    let state = db.migration_state().await.expect("new state");
    assert_eq!(state.applied.len(), 28);
    assert_eq!(state.legacy.len(), 28);

    for (query, title) in [
        ("sqlite", "SQLite as single store"),
        ("WAL", "Truncate the WAL on exit"),
        ("terminal", "Plain text output"),
        ("error", "Recall lessons on repeated errors"),
        ("timestamp", "Schema versions are timestamps"),
    ] {
        let hits = db
            .search_scoped(query, MemoryScope::All, Some(5))
            .await
            .unwrap_or_else(|err| panic!("search {query}: {err}"));
        assert_eq!(
            hits.first().map(|hit| hit.title.as_str()),
            Some(title),
            "search {query} changed after the upgrade"
        );
    }
}

#[tokio::test]
async fn a_second_open_is_a_no_op_and_keeps_the_data() {
    let (_dir, path) = copy_fixture("second-open");
    Db::open(&path).await.expect("first open");

    let (db, report) = Db::open_with_report(&path, None)
        .await
        .expect("second open");
    assert_eq!(report.adopted, 0);
    assert_eq!(report.applied.len(), 0);
    assert_eq!(report.current, migrations::SCHEMA_VERSION);

    let memories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories")
        .fetch_one(db.pool())
        .await
        .expect("memories");
    assert_eq!(memories, 5);
}
