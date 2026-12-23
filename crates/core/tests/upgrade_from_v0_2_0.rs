//! Upgrade the v0.2.0 fixture: data survives, known searches stay stable and
//! the symbol tables start empty.

use saispace_core::db::migrations;
use saispace_core::{Db, MemoryScope};
use std::fs;
use std::path::{Path, PathBuf};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/db/v0_2_0.sqlite")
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
    "memory_links",
    "kpi_snapshots",
    "memory_triggers",
    "memory_expiry",
    "memory_anchors",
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
async fn upgrade_from_v0_2_0() {
    let (_dir, path) = copy_fixture("upgrade-v020");
    let old = Db::open_read_only(&path).await.expect("open fixture");
    let state = old.migration_state().await.expect("old state");
    assert_eq!(state.applied.len(), 20);
    assert_eq!(state.legacy.len(), 20);
    let before = counts(&old).await;
    old.pool().close().await;

    let (db, report) = Db::open_with_report(&path, None)
        .await
        .expect("upgrade fixture");
    assert_eq!(report.adopted, 0);
    assert_eq!(
        report.applied,
        vec![
            20_261_212_000_000,
            20_261_213_000_000,
            20_261_214_000_000,
            20_261_215_000_000,
            20_261_216_000_000,
            20_261_217_000_000,
            20_261_218_000_000,
            20_261_219_000_000,
            20_261_220_000_000,
            20_261_221_000_000,
            20_261_222_000_000,
            migrations::SCHEMA_VERSION
        ]
    );
    assert_eq!(report.current, migrations::SCHEMA_VERSION);
    assert_eq!(counts(&db).await, before);

    for table in ["symbols", "symbol_anchors", "symbol_parse_meta"] {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_one(db.pool())
            .await
            .expect("new table");
        assert_eq!(count, 0, "{table} starts empty");
    }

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
