//! Every database a published release left behind opens with this binary, and
//! what people saved in it reads the same afterwards, value by value.

use saispace_core::Db;
use saispace_core::db::migrations;
use sqlx::SqlitePool;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Release, schema it left and how many memories its fixture holds.
const RELEASES: &[(&str, i64, usize)] = &[
    ("v0_1_0", 0, 5),
    ("v0_2_0", 20_261_211_000_000, 5),
    ("v0_2_2", 20_261_218_000_000, 5),
    ("v0_4_0", 20_261_220_000_000, 9),
    ("v0_5_0", 20_261_221_000_000, 9),
    ("v0_6_0", 20_261_222_000_000, 9),
];

/// Tables with what a person or an agent saved.
const TABLES: &[&str] = &[
    "projects",
    "project_technologies",
    "tech_rules",
    "memories",
    "memory_links",
    "memory_triggers",
    "memory_expiry",
    "memory_anchors",
];

fn fixture(release: &str, dir: &Path) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/db")
        .join(format!("{release}.sqlite"));
    let copy = dir.join(format!("{release}.sqlite"));
    std::fs::copy(source, &copy).expect("copy fixture");
    copy
}

async fn columns(pool: &SqlitePool, table: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM pragma_table_info(?1) ORDER BY name")
        .bind(table)
        .fetch_all(pool)
        .await
        .expect("columns")
}

/// Each row as SQL literals, so a changed type shows as well as a changed value.
async fn rows(pool: &SqlitePool, table: &str, columns: &[String]) -> Vec<String> {
    let literals: Vec<String> = columns
        .iter()
        .map(|name| format!("quote(\"{name}\")"))
        .collect();
    let sql = format!(
        "SELECT {} FROM {table} ORDER BY 1",
        literals.join(" || ',' || ")
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await
        .expect("rows")
}

type Content = BTreeMap<&'static str, (Vec<String>, Vec<String>)>;

async fn content(pool: &SqlitePool) -> Content {
    let mut content = Content::new();
    for table in TABLES {
        let columns = columns(pool, table).await;
        if !columns.is_empty() {
            let rows = rows(pool, table, &columns).await;
            content.insert(table, (columns, rows));
        }
    }
    content
}

async fn assert_same_content(db: &Db, before: &Content, release: &str) {
    for (table, (columns, old)) in before {
        assert_eq!(
            &rows(db.pool(), table, columns).await,
            old,
            "{release}: {table} changed"
        );
    }
}

async fn read_old(path: &Path) -> (i64, Content) {
    let old = Db::open_read_only(path).await.expect("read fixture");
    let schema = old.migration_state().await.expect("state").current();
    let content = content(old.pool()).await;
    old.pool().close().await;
    (schema, content)
}

#[tokio::test]
async fn an_upgrade_from_any_release_keeps_every_value() {
    let dir = tempfile::tempdir().expect("tempdir");
    for (release, schema, memories) in RELEASES {
        let path = fixture(release, dir.path());
        let (found, before) = read_old(&path).await;
        assert_eq!(found, *schema, "{release}");
        assert_eq!(before["memories"].1.len(), *memories, "{release}");

        let (db, report) = Db::open_with_report(&path, None).await.expect("upgrade");
        assert_eq!(report.current, migrations::SCHEMA_VERSION, "{release}");
        assert_same_content(&db, &before, release).await;
        let broken: Vec<String> =
            sqlx::query_scalar("SELECT \"table\" FROM pragma_foreign_key_check")
                .fetch_all(db.pool())
                .await
                .expect("foreign keys");
        assert_eq!(broken, Vec::<String>::new(), "{release}");
        let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_one(db.pool())
            .await
            .expect("integrity");
        assert_eq!(integrity, "ok", "{release}");
    }
}

/// This migration drops an index and then clears repeated topics: a trigger
/// that refuses that update makes it fail in between.
const OBSTACLE: &str = "stopped halfway";
const FAILING: i64 = 20_261_222_000_000;
const BEFORE_IT: i64 = 20_261_221_000_000;

async fn topic_index(pool: &SqlitePool) -> String {
    sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE name = 'idx_memories_topic'")
        .fetch_one(pool)
        .await
        .expect("topic index")
}

#[tokio::test]
async fn a_migration_that_fails_halfway_changes_nothing_and_can_be_retried() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fixture("v0_2_2", dir.path());
    let raw = Db::connect(&format!("sqlite://{}", path.display()))
        .await
        .expect("raw");
    // One topic under two names of a project, which the migration would clear
    // from the older memory.
    for (n, name) in ["old-name", "new-name"].iter().enumerate() {
        sqlx::query(
            "INSERT INTO memories (id, project_id, project_name, kind, title, content, topic_key, created_at, updated_at)
             SELECT randomblob(16), id, ?1, 'note', ?1, 'text', 'deploy/order', ?2, ?2 FROM projects LIMIT 1",
        )
        .bind(name)
        .bind(format!("2026-12-0{}T00:00:00Z", n + 1))
        .execute(raw.pool())
        .await
        .expect("memory");
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TRIGGER obstacle BEFORE UPDATE OF topic_key ON memories
         BEGIN SELECT RAISE(ABORT, '{OBSTACLE}'); END"
    )))
    .execute(raw.pool())
    .await
    .expect("obstacle");
    let index_before = topic_index(raw.pool()).await;
    raw.pool().close().await;
    let (_, before) = read_old(&path).await;

    let err = Db::open(&path).await.expect_err("the obstacle is there");
    assert!(err.to_string().contains(OBSTACLE), "{err}");

    let stopped = Db::open_read_only(&path).await.expect("still readable");
    let state = stopped.migration_state().await.expect("state");
    assert_eq!(state.current(), BEFORE_IT, "the ones before it stay");
    assert!(!state.legacy.contains_key(&FAILING));
    assert_eq!(
        state.compatible_since, 0,
        "older binaries can still open it"
    );
    assert_eq!(topic_index(stopped.pool()).await, index_before);
    assert_same_content(&stopped, &before, "halfway").await;
    stopped.pool().close().await;

    let raw = Db::connect(&format!("sqlite://{}", path.display()))
        .await
        .expect("raw");
    sqlx::query("DROP TRIGGER obstacle")
        .execute(raw.pool())
        .await
        .expect("clear the way");
    raw.pool().close().await;
    let (db, report) = Db::open_with_report(&path, None).await.expect("retry");
    let from_there: Vec<i64> = migrations::versions()
        .into_iter()
        .filter(|version| *version >= FAILING)
        .collect();
    assert_eq!(report.applied, from_there);
    let topics: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE topic_key = 'deploy/order'")
            .fetch_one(db.pool())
            .await
            .expect("topics");
    assert_eq!(topics, 1, "now the migration did its work");
}

#[tokio::test]
async fn a_migration_that_can_never_apply_says_so_at_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fixture("v0_2_2", dir.path());
    let raw = Db::connect(&format!("sqlite://{}", path.display()))
        .await
        .expect("raw");
    sqlx::query("CREATE TABLE shared_tech_rules (id BLOB)")
        .execute(raw.pool())
        .await
        .expect("clash");
    raw.pool().close().await;

    let started = std::time::Instant::now();
    let err = Db::open(&path).await.expect_err("the clash is permanent");
    assert!(err.to_string().contains("already exists"), "{err}");
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(3), "{took:?}");
}
