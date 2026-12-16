//! Upgrade the v0.2.2 fixture: data survives, known searches stay stable and
//! only migrations newer than v0.2.2 run.

use saispace_core::db::migrations;
use saispace_core::{Db, MemoryScope};
use std::fs;
use std::path::{Path, PathBuf};

const V0_2_2_SCHEMA: i64 = 20_261_218_000_000;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/db/v0_2_2.sqlite")
}

fn copy_fixture(tag: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(format!("{tag}.sqlite"));
    fs::copy(fixture(), &path).expect("copy fixture");
    (dir, path)
}

const TABLES: &[&str] = &[
    "projects",
    "tasks",
    "activity_events",
    "project_technologies",
    "tech_rules",
    "memories",
    "secrets",
    "secret_grants",
    "memory_links",
    "kpi_snapshots",
    "goals",
    "memory_triggers",
    "memory_expiry",
    "memory_anchors",
    "symbols",
    "symbol_anchors",
    "symbol_parse_meta",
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
async fn upgrade_from_v0_2_2() {
    let (_dir, path) = copy_fixture("upgrade-v022");
    let old = Db::open_read_only(&path).await.expect("open fixture");
    let state = old.migration_state().await.expect("old state");
    assert_eq!(state.applied.len(), 27);
    assert_eq!(state.current(), V0_2_2_SCHEMA);
    let before = counts(&old).await;
    old.pool().close().await;

    let (db, report) = Db::open_with_report(&path, None)
        .await
        .expect("upgrade fixture");
    let newer: Vec<i64> = migrations::versions()
        .into_iter()
        .filter(|version| *version > V0_2_2_SCHEMA)
        .collect();
    assert_eq!(report.adopted, 0);
    assert_eq!(report.applied, newer);
    assert_eq!(report.current, migrations::SCHEMA_VERSION);
    assert_eq!(counts(&db).await, before);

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
