//! The embedded migration runner: fresh databases, legacy sqlx databases,
//! checksums, target versions and the newer-schema guard.

use saispace_core::db::migrations;
use saispace_core::{CoreError, Db};
use std::path::Path;

async fn migrator() -> sqlx::migrate::Migrator {
    sqlx::migrate::Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/migrations"
    )))
    .await
    .expect("migrations directory")
}

#[test]
fn versions_are_sorted_unique_and_end_at_schema_version() {
    let versions = migrations::versions();
    assert_eq!(
        versions,
        migrations::all()
            .iter()
            .map(|m| m.version)
            .collect::<Vec<_>>()
    );
    assert_eq!(versions.last().copied(), Some(migrations::SCHEMA_VERSION));
    assert!(versions.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(versions.len(), 32);
}

#[tokio::test]
async fn fresh_database_applies_everything_once() {
    let db = Db::connect_in_memory().await.expect("db");

    let first = db.migrate_to(None).await.expect("first migrate");
    assert_eq!(first.current, migrations::SCHEMA_VERSION);
    assert_eq!(first.applied.len(), 32);
    assert_eq!(first.adopted, 0);

    let state = db.migration_state().await.expect("state");
    assert_eq!(state.current(), migrations::SCHEMA_VERSION);
    assert_eq!(state.applied.len(), 32);
    assert_eq!(state.legacy.len(), 32);
    assert_eq!(db.pending_migrations(None).await.expect("pending").len(), 0);

    let second = db.migrate_to(None).await.expect("second migrate");
    assert_eq!(second.applied.len(), 0);
    assert_eq!(second.current, migrations::SCHEMA_VERSION);
}

#[tokio::test]
async fn target_version_stops_there_and_the_rest_stays_pending() {
    let db = Db::connect_in_memory().await.expect("db");
    let first = migrations::versions()[0];

    let report = db.migrate_to(Some(first)).await.expect("migrate to first");
    assert_eq!(report.current, first);
    assert_eq!(report.applied, vec![first]);

    let pending = db.pending_migrations(None).await.expect("pending");
    assert_eq!(pending.len(), 31);
    assert_eq!(pending[0].version, migrations::versions()[1]);

    let report = db.migrate_to(None).await.expect("migrate rest");
    assert_eq!(report.applied.len(), 31);
    assert_eq!(report.current, migrations::SCHEMA_VERSION);
}

#[tokio::test]
async fn pending_is_read_only() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate_to(Some(migrations::versions()[0]))
        .await
        .expect("first");
    let before = db.migration_state().await.expect("before");

    let pending = migrations::dry_run(db.pool(), None).await.expect("dry run");
    assert_eq!(pending.len(), 31);

    let after = db.migration_state().await.expect("after");
    assert_eq!(before, after);
}

#[tokio::test]
async fn a_legacy_sqlx_database_is_adopted_without_replaying_ddl() {
    let db = Db::connect_in_memory().await.expect("db");
    migrator()
        .await
        .run(db.pool())
        .await
        .expect("sqlx baseline");

    let legacy = db.migration_state().await.expect("legacy state");
    assert_eq!(legacy.applied.len(), 0);
    assert_eq!(legacy.legacy.len(), 32);

    let report = db.migrate_to(None).await.expect("adopt");
    assert_eq!(report.adopted, 32);
    assert_eq!(report.applied.len(), 0);
    assert_eq!(report.current, migrations::SCHEMA_VERSION);

    let state = db.migration_state().await.expect("state");
    assert_eq!(state.applied.len(), 32);
    assert_eq!(state.current(), migrations::SCHEMA_VERSION);
}

#[tokio::test]
async fn a_missing_schema_row_is_re_adopted_from_the_legacy_table() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    let version = migrations::versions()[3];
    sqlx::query("DELETE FROM schema_migrations WHERE version = ?1")
        .bind(version)
        .execute(db.pool())
        .await
        .expect("delete row");

    let report = db.migrate_to(None).await.expect("re-adopt");
    assert_eq!(report.adopted, 1);
    assert_eq!(report.applied.len(), 0);
    let state = db.migration_state().await.expect("state");
    assert_eq!(state.applied.len(), 32);
}

#[tokio::test]
async fn an_old_sqlx_binary_can_still_open_after_the_runner_migrated() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("runner");

    // Exactly what a 0.1.x binary does on open: sqlx validates every applied
    // checksum and must find nothing pending.
    migrator().await.run(db.pool()).await.expect("legacy open");
}

#[tokio::test]
async fn a_changed_migration_file_fails_hard() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    let version = migrations::versions()[0];
    sqlx::query("UPDATE schema_migrations SET checksum = 'tampered' WHERE version = ?1")
        .bind(version)
        .execute(db.pool())
        .await
        .expect("tamper");

    let err = db.migrate().await.expect_err("checksum mismatch");
    assert!(
        matches!(&err, CoreError::Schema(message) if message.contains("checksum mismatch")),
        "unexpected error: {err}"
    );
    assert!(
        err.to_string().contains("Restore the original migration"),
        "the error must not suggest editing an applied migration: {err}"
    );
}

#[tokio::test]
async fn a_newer_schema_aborts_with_an_actionable_message() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    let future = migrations::SCHEMA_VERSION + 1;
    sqlx::query(
        "INSERT INTO schema_migrations (version, applied_at, checksum) VALUES (?1, 'now', 'future')",
    )
    .bind(future)
    .execute(db.pool())
    .await
    .expect("future row");
    sqlx::raw_sql("PRAGMA user_version = 0")
        .execute(db.pool())
        .await
        .expect("no compatibility mark");

    let err = db.migrate().await.expect_err("newer schema");
    let CoreError::Schema(message) = &err else {
        panic!("unexpected error: {err}");
    };
    assert!(message.contains(&future.to_string()));
    assert!(message.contains("newer"));
    assert!(message.contains("sai upgrade"));
}

fn last_breaking() -> i64 {
    *migrations::BREAKING.last().expect("one breaking migration")
}

async fn record_future_migration(db: &Db, compatible_since: i64) {
    for sql in [
        format!(
            "INSERT INTO schema_migrations (version, applied_at, checksum) VALUES ({}, 'now', 'future')",
            migrations::SCHEMA_VERSION + 1_000_000
        ),
        format!(
            "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
             VALUES ({}, 'future', TRUE, x'00', 0)",
            migrations::SCHEMA_VERSION + 1_000_000
        ),
        format!("PRAGMA user_version = {}", compatible_since / 1_000_000),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(db.pool())
            .await
            .expect("future row");
    }
}

#[tokio::test]
async fn a_newer_schema_that_only_added_stays_usable() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    let state = db.migration_state().await.expect("state");
    assert_eq!(state.compatible_since, last_breaking());
    assert!(!state.is_newer_but_usable());

    record_future_migration(&db, last_breaking()).await;

    let report = db.migrate_to(None).await.expect("still opens");
    assert_eq!(report.applied, [] as [i64; 0]);
    assert_eq!(report.adopted, 0);
    assert_eq!(db.pending_migrations(None).await.expect("dry run"), []);
    let state = db.migration_state().await.expect("state");
    assert!(state.is_newer_but_usable());
    db.migrate_to(Some(migrations::SCHEMA_VERSION))
        .await
        .expect_err("an explicit older target is a downgrade");
}

#[tokio::test]
async fn a_newer_schema_that_broke_older_binaries_is_rejected() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    record_future_migration(&db, migrations::SCHEMA_VERSION + 1_000_000).await;
    let err = db.migrate().await.expect_err("incompatible schema");
    assert!(err.to_string().contains("sai upgrade"));
}

#[tokio::test]
async fn a_database_migrated_before_the_mark_existed_gets_it() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    sqlx::raw_sql("PRAGMA user_version = 0")
        .execute(db.pool())
        .await
        .expect("as an earlier build left it");
    db.migrate().await.expect("nothing pending");
    let state = db.migration_state().await.expect("state");
    assert_eq!(state.compatible_since, last_breaking());
}

#[test]
fn breaking_migrations_are_known_and_survive_as_a_date() {
    assert!(migrations::BREAKING.is_sorted());
    for version in migrations::BREAKING {
        assert!(migrations::versions().contains(version));
        assert_eq!(version % 1_000_000, 0);
    }
}

#[tokio::test]
async fn unknown_and_newer_targets_are_rejected() {
    let db = Db::connect_in_memory().await.expect("db");

    let err = db.migrate_to(Some(123)).await.expect_err("unknown target");
    assert!(matches!(&err, CoreError::Schema(m) if m.contains("unknown schema version")));

    let err = db
        .migrate_to(Some(migrations::SCHEMA_VERSION + 1))
        .await
        .expect_err("newer target");
    assert!(matches!(&err, CoreError::Schema(m) if m.contains("newer than this binary")));
}

#[tokio::test]
async fn downgrades_are_rejected() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");

    let err = db
        .migrate_to(Some(migrations::versions()[0]))
        .await
        .expect_err("downgrade");
    assert!(matches!(&err, CoreError::Schema(m) if m.contains("downgrades are not supported")));
}

#[tokio::test]
async fn a_dirty_legacy_row_blocks_the_runner() {
    let db = Db::connect_in_memory().await.expect("db");
    migrator()
        .await
        .run(db.pool())
        .await
        .expect("sqlx baseline");
    sqlx::query("UPDATE _sqlx_migrations SET success = FALSE WHERE version = ?1")
        .bind(migrations::versions()[0])
        .execute(db.pool())
        .await
        .expect("dirty row");

    let err = db.migrate().await.expect_err("dirty legacy");
    assert!(matches!(&err, CoreError::Schema(m) if m.contains("recorded as failed")));
}

/// Plain SQL: these databases stop at an older schema than `Db::save_memory`
/// writes to.
async fn save_memory(db: &Db, title: &str) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    let now = chrono::Utc::now();
    sqlx::query(
        "INSERT INTO memories (id, kind, title, content, created_at, updated_at)
         VALUES (?1, 'note', ?2, 'content', ?3, ?3)",
    )
    .bind(id)
    .bind(title)
    .bind(now)
    .execute(db.pool())
    .await
    .expect("memory");
    id
}

#[tokio::test]
async fn repo_scope_migration_keeps_symbol_ids_and_anchors() {
    let db = Db::connect_in_memory().await.expect("db");
    let previous = migrations::versions()[migrations::versions().len() - 2];
    db.migrate_to(Some(previous))
        .await
        .expect("previous schema");

    let known = save_memory(&db, "known").await;
    let first = save_memory(&db, "first root").await;
    let second = save_memory(&db, "second root").await;

    for (memory_id, root) in [(&known, "/repo"), (&first, "/a"), (&second, "/b")] {
        let file = if *memory_id == known {
            "src/lib.rs"
        } else {
            "src/ambiguous.rs"
        };
        sqlx::query(
            "INSERT INTO memory_anchors
             (memory_id, repo_root, file_path, anchor_commit, blob_sha, staleness_state, created_at)
             VALUES (?1, ?2, ?3, 'abc', 'blob', 'fresh', 'now')",
        )
        .bind(memory_id)
        .bind(root)
        .bind(file)
        .execute(db.pool())
        .await
        .expect("file anchor");
    }

    for (id, file) in [(7, "src/lib.rs"), (8, "src/ambiguous.rs")] {
        sqlx::query(
            "INSERT INTO symbols
             (id, file_path, lang, kind, qualified_name, start_byte, end_byte, start_line,
              end_line, content_hash, signature_hash, body_hash, last_seen_commit, removed_at)
             VALUES (?1, ?2, 'rust', 'function', 'f', 0, 1, 1, 1, 'c', 's', 'body', 'abc', NULL)",
        )
        .bind(id)
        .bind(file)
        .execute(db.pool())
        .await
        .expect("symbol");
    }
    sqlx::query(
        "INSERT INTO symbol_anchors
         (id, memory_id, symbol_id, anchor_kind, anchor_hash, created_at)
         VALUES (9, ?1, 7, 'body', 'body', 'now')",
    )
    .bind(known)
    .execute(db.pool())
    .await
    .expect("symbol anchor");
    sqlx::query(
        "INSERT INTO symbol_parse_meta (file_path, blob_sha, parser_version, parsed_at)
         VALUES ('src/lib.rs', 'blob', '1', 'now')",
    )
    .execute(db.pool())
    .await
    .expect("parse meta");

    db.migrate_to(None).await.expect("migrate");

    let (id, repo_root, body): (i64, String, String) = sqlx::query_as(
        "SELECT id, repo_root, body_hash FROM symbols WHERE qualified_name = 'f'
         AND file_path = 'src/lib.rs'",
    )
    .fetch_one(db.pool())
    .await
    .expect("kept symbol");
    assert_eq!(
        (id, repo_root.as_str(), body.as_str()),
        (7, "", "body"),
        "a relative path does not prove the checkout"
    );

    let unknown: String =
        sqlx::query_scalar("SELECT repo_root FROM symbols WHERE file_path = 'src/ambiguous.rs'")
            .fetch_one(db.pool())
            .await
            .expect("ambiguous symbol");
    assert_eq!(unknown, "", "ownership is never inferred from the path");

    let (anchor_id, symbol_id): (i64, i64) =
        sqlx::query_as("SELECT id, symbol_id FROM symbol_anchors WHERE memory_id = ?1")
            .bind(known)
            .fetch_one(db.pool())
            .await
            .expect("kept anchor");
    assert_eq!((anchor_id, symbol_id), (9, 7));

    let meta_root: String = sqlx::query_scalar(
        "SELECT repo_root FROM symbol_parse_meta WHERE file_path = 'src/lib.rs'",
    )
    .fetch_one(db.pool())
    .await
    .expect("meta");
    assert_eq!(
        meta_root, "",
        "the first index reparses an unproven snapshot"
    );
}

#[tokio::test]
async fn crlf_migration_checksums_are_accepted_but_nothing_else_is() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    for migration in migrations::all() {
        // Hash explicit CRLF SQL so this fixture does not depend on the
        // helpers the test is checking.
        let crlf_sql: &'static str = Box::leak(
            migration
                .sql
                .replace("\r\n", "\n")
                .replace('\n', "\r\n")
                .into_boxed_str(),
        );
        let crlf = migrations::Migration {
            version: migration.version,
            name: migration.name,
            sql: crlf_sql,
        };
        sqlx::query("UPDATE schema_migrations SET checksum = ?1 WHERE version = ?2")
            .bind(migrations::checksum(&crlf))
            .bind(migration.version)
            .execute(db.pool())
            .await
            .expect("crlf current checksum");
        sqlx::query("UPDATE _sqlx_migrations SET checksum = ?1 WHERE version = ?2")
            .bind(migrations::legacy_checksum(&crlf))
            .bind(migration.version)
            .execute(db.pool())
            .await
            .expect("crlf legacy checksum");
    }
    db.migrate().await.expect("a CRLF database is accepted");

    let version = migrations::versions()[0];
    let mut wrong = migrations::crlf_checksum(&migrations::all()[0]);
    wrong.push('0');
    sqlx::query("UPDATE schema_migrations SET checksum = ?1 WHERE version = ?2")
        .bind(&wrong)
        .bind(version)
        .execute(db.pool())
        .await
        .expect("tamper");
    let err = db.migrate().await.expect_err("any other diff is rejected");
    assert!(
        matches!(&err, CoreError::Schema(message) if message.contains("checksum mismatch")),
        "unexpected error: {err}"
    );

    sqlx::query("UPDATE schema_migrations SET checksum = ?1 WHERE version = ?2")
        .bind(migrations::crlf_checksum(&migrations::all()[0]))
        .bind(version)
        .execute(db.pool())
        .await
        .expect("restore");
    let mut legacy = migrations::crlf_legacy_checksum(&migrations::all()[0]);
    legacy.push(0);
    sqlx::query("UPDATE _sqlx_migrations SET checksum = ?1 WHERE version = ?2")
        .bind(&legacy)
        .bind(version)
        .execute(db.pool())
        .await
        .expect("tamper legacy");
    let err = db
        .migrate()
        .await
        .expect_err("a different legacy checksum is rejected");
    assert!(
        matches!(&err, CoreError::Schema(message) if message.contains("legacy checksum mismatch")),
        "unexpected error: {err}"
    );
}

#[test]
fn both_line_endings_verify_against_an_embedded_crlf_migration() {
    let crlf = migrations::Migration {
        version: 1,
        name: "0001_probe.sql",
        sql: "CREATE TABLE a (id INTEGER);\r\nCREATE TABLE b (id INTEGER);\r\n",
    };
    let lf = migrations::Migration {
        version: 1,
        name: "0001_probe.sql",
        sql: "CREATE TABLE a (id INTEGER);\nCREATE TABLE b (id INTEGER);\n",
    };
    assert_eq!(migrations::lf_checksum(&crlf), migrations::checksum(&lf));
    assert_eq!(
        migrations::lf_legacy_checksum(&crlf),
        migrations::legacy_checksum(&lf)
    );
}

#[tokio::test]
async fn root_key_migration_merges_duplicate_spellings() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate_to(Some(20_261_217_000_000))
        .await
        .expect("before root dedupe");
    let memory = save_memory(&db, "root").await;
    for root in [
        "C:\\repo",
        "C:/repo",
        "/work/team\\repo",
        "/work/team/repo",
        "/:team\\repo",
        "/:team/repo",
        "\\\\server\\share\\repo",
        "//server/share/repo",
    ] {
        sqlx::query(
            "INSERT INTO memory_anchors
               (memory_id, repo_root, file_path, anchor_commit, blob_sha, baseline_kind,
                origin, staleness_state, created_at)
             VALUES (?1, ?2, 'src/lib.rs', 'abc', NULL, 'commit', 'explicit', 'fresh', 'now')",
        )
        .bind(memory)
        .bind(root)
        .execute(db.pool())
        .await
        .expect("anchor");
    }

    db.migrate_to(None).await.expect("dedupe");
    let mut rows: Vec<String> = sqlx::query_scalar("SELECT repo_root FROM memory_anchors")
        .fetch_all(db.pool())
        .await
        .expect("roots");
    rows.sort();
    let mut expected = vec![
        "C:/repo".to_string(),
        "/work/team\\repo".to_string(),
        "/work/team/repo".to_string(),
        "/:team\\repo".to_string(),
        "/:team/repo".to_string(),
        "//server/share/repo".to_string(),
    ];
    expected.sort();
    assert_eq!(rows, expected);
}

#[tokio::test]
async fn root_key_migration_drops_metadata_split_before_the_rewrite() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate_to(Some(20_261_214_000_000))
        .await
        .expect("before root key");
    sqlx::query(
        "INSERT INTO symbols
           (id, repo_root, file_path, lang, kind, qualified_name, start_byte, end_byte,
            start_line, end_line, content_hash, signature_hash, body_hash,
            last_seen_commit, removed_at)
         VALUES (1, 'C:\\repo', 'src/lib.rs', 'rust', 'function', 'foo',
                 0, 1, 1, 1, 'old', 'old', 'old', NULL, NULL)",
    )
    .execute(db.pool())
    .await
    .expect("symbol");
    // Metadata under the slash spelling says `foo` is gone, but the first
    // migration is about to make both rows share one key.
    sqlx::query(
        "INSERT INTO symbol_parse_meta (repo_root, file_path, blob_sha, parser_version, parsed_at)
         VALUES ('C:/repo', 'src/lib.rs', 'new', 'parser', 'now')",
    )
    .execute(db.pool())
    .await
    .expect("metadata");

    db.migrate_to(None).await.expect("migrate");

    let meta: Option<String> = sqlx::query_scalar(
        "SELECT repo_root FROM symbol_parse_meta WHERE file_path = 'src/lib.rs'",
    )
    .fetch_optional(db.pool())
    .await
    .expect("metadata");
    assert_eq!(meta, None, "the split snapshot must be reparsed");
    let root: String =
        sqlx::query_scalar("SELECT repo_root FROM symbols WHERE qualified_name = 'foo'")
            .fetch_one(db.pool())
            .await
            .expect("symbol");
    assert_eq!(root, "C:/repo");
}

#[tokio::test]
async fn root_key_migration_keeps_provenance_from_the_merged_anchor() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate_to(Some(20_261_217_000_000))
        .await
        .expect("before root dedupe");
    let memory = save_memory(&db, "provenance").await;
    for (id, root) in [(1, "C:\\repo"), (2, "C:/repo")] {
        sqlx::query(
            "INSERT INTO symbols
               (id, repo_root, file_path, lang, kind, qualified_name, start_byte, end_byte,
                start_line, end_line, content_hash, signature_hash, body_hash,
                last_seen_commit, removed_at)
             VALUES (?1, ?2, 'src/lib.rs', 'rust', 'function', 'f', 0, 1, 1, 1,
                     'content', 'signature', 'body', NULL, NULL)",
        )
        .bind(id)
        .bind(root)
        .execute(db.pool())
        .await
        .expect("symbol");
    }
    // The retained row lacks the verified blob; its equivalent has it.
    for (id, symbol, blob) in [(1, 1, ""), (2, 2, "verified")] {
        sqlx::query(
            "INSERT INTO symbol_anchors
               (id, memory_id, symbol_id, anchor_kind, anchor_hash, parser_version,
                file_blob, created_at)
             VALUES (?1, ?2, ?3, 'body', 'body', 'p1', ?4, 'now')",
        )
        .bind(id)
        .bind(memory)
        .bind(symbol)
        .bind(blob)
        .execute(db.pool())
        .await
        .expect("anchor");
    }

    db.migrate_to(None).await.expect("dedupe");
    let (blob, version): (String, String) =
        sqlx::query_as("SELECT file_blob, parser_version FROM symbol_anchors WHERE memory_id = ?1")
            .bind(memory)
            .fetch_one(db.pool())
            .await
            .expect("anchor");
    assert_eq!(blob, "verified");
    assert_eq!(version, "p1");
}

#[tokio::test]
async fn root_key_migration_invalidates_metadata_split_across_tables() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate_to(Some(20_261_217_000_000))
        .await
        .expect("before root dedupe");
    sqlx::query(
        "INSERT INTO symbols
           (id, repo_root, file_path, lang, kind, qualified_name, start_byte, end_byte,
            start_line, end_line, content_hash, signature_hash, body_hash,
            last_seen_commit, removed_at)
         VALUES (1, '\\\\server\\share\\repo', 'src/lib.rs', 'rust', 'function', 'foo',
                 0, 1, 1, 1, 'old', 'old', 'old', NULL, NULL)",
    )
    .execute(db.pool())
    .await
    .expect("symbol");
    // Current metadata for the same file under the slash spelling, without
    // `foo`: only the union across tables shows that both roots are aliases.
    sqlx::query(
        "INSERT INTO symbol_parse_meta (repo_root, file_path, blob_sha, parser_version, parsed_at)
         VALUES ('//server/share/repo', 'src/lib.rs', 'new', 'parser', 'now')",
    )
    .execute(db.pool())
    .await
    .expect("metadata");

    db.migrate_to(None).await.expect("dedupe");

    let meta: Option<String> = sqlx::query_scalar(
        "SELECT repo_root FROM symbol_parse_meta WHERE file_path = 'src/lib.rs'",
    )
    .fetch_optional(db.pool())
    .await
    .expect("metadata");
    assert_eq!(meta, None, "the split snapshot must be reparsed");
    let root: String =
        sqlx::query_scalar("SELECT repo_root FROM symbols WHERE qualified_name = 'foo'")
            .fetch_one(db.pool())
            .await
            .expect("symbol");
    assert_eq!(root, "//server/share/repo");
}

#[tokio::test]
async fn root_key_migration_keeps_a_selected_anchor_over_inferred() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate_to(Some(20_261_217_000_000))
        .await
        .expect("before root dedupe");
    let memory = save_memory(&db, "root").await;
    for (root, origin, blob) in [
        ("C:\\repo", "inferred", "older"),
        ("C:/repo", "selected", "chosen"),
    ] {
        sqlx::query(
            "INSERT INTO memory_anchors
               (memory_id, repo_root, file_path, anchor_commit, blob_sha, baseline_kind,
                origin, staleness_state, created_at)
             VALUES (?1, ?2, 'src/lib.rs', 'abc', ?3, 'commit', ?4, 'fresh', 'now')",
        )
        .bind(memory)
        .bind(root)
        .bind(blob)
        .bind(origin)
        .execute(db.pool())
        .await
        .expect("anchor");
    }

    db.migrate_to(None).await.expect("dedupe");
    let (root, origin, blob): (String, String, Option<String>) =
        sqlx::query_as("SELECT repo_root, origin, blob_sha FROM memory_anchors")
            .fetch_one(db.pool())
            .await
            .expect("surviving anchor");
    assert_eq!(root, "C:/repo");
    assert_eq!(origin, "selected");
    assert_eq!(blob.as_deref(), Some("chosen"));
}

#[tokio::test]
async fn root_key_migration_keeps_the_latest_explicit_anchor() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate_to(Some(20_261_217_000_000))
        .await
        .expect("before root dedupe");
    let memory = save_memory(&db, "latest").await;
    // The newer write is inserted second, so keeping the lowest rowid would
    // keep the older baseline.
    for (root, blob, created) in [
        ("C:\\repo", "older", "2026-01-01T00:00:00+00:00"),
        ("C:/repo", "newer", "2026-01-02T00:00:00+00:00"),
    ] {
        sqlx::query(
            "INSERT INTO memory_anchors
               (memory_id, repo_root, file_path, anchor_commit, blob_sha, baseline_kind,
                origin, staleness_state, created_at)
             VALUES (?1, ?2, 'src/lib.rs', 'abc', ?3, 'commit', 'explicit', 'fresh', ?4)",
        )
        .bind(memory)
        .bind(root)
        .bind(blob)
        .bind(created)
        .execute(db.pool())
        .await
        .expect("anchor");
    }

    db.migrate_to(None).await.expect("dedupe");
    let (root, blob): (String, Option<String>) =
        sqlx::query_as("SELECT repo_root, blob_sha FROM memory_anchors")
            .fetch_one(db.pool())
            .await
            .expect("surviving anchor");
    assert_eq!(root, "C:/repo");
    assert_eq!(blob.as_deref(), Some("newer"));
}

#[tokio::test]
async fn root_key_migration_keeps_conflicting_symbol_anchor_policies() {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate_to(Some(20_261_217_000_000))
        .await
        .expect("before root dedupe");
    let memory = save_memory(&db, "conflict").await;
    for (id, root) in [(1, "C:\\repo"), (2, "C:/repo")] {
        sqlx::query(
            "INSERT INTO symbols
               (id, repo_root, file_path, lang, kind, qualified_name, start_byte, end_byte,
                start_line, end_line, content_hash, signature_hash, body_hash,
                last_seen_commit, removed_at)
             VALUES (?1, ?2, 'src/lib.rs', 'rust', 'function', 'f', 0, 1, 1, 1,
                     'content', 'signature', 'body', NULL, NULL)",
        )
        .bind(id)
        .bind(root)
        .execute(db.pool())
        .await
        .expect("symbol");
    }
    for (id, symbol, kind, hash) in [(1, 1, "body", "body"), (2, 2, "signature", "signature")] {
        sqlx::query(
            "INSERT INTO symbol_anchors
               (id, memory_id, symbol_id, anchor_kind, anchor_hash, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'now')",
        )
        .bind(id)
        .bind(memory)
        .bind(symbol)
        .bind(kind)
        .bind(hash)
        .execute(db.pool())
        .await
        .expect("anchor");
    }

    db.migrate_to(None).await.expect("dedupe");
    let anchors: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT a.anchor_kind, a.anchor_hash, s.repo_root
         FROM symbol_anchors a JOIN symbols s ON s.id = a.symbol_id
         ORDER BY a.id",
    )
    .fetch_all(db.pool())
    .await
    .expect("anchors");
    assert_eq!(anchors.len(), 2, "both policies survive");
    assert_eq!(
        anchors[0],
        (
            "body".to_string(),
            "body".to_string(),
            "C:\\repo".to_string()
        )
    );
    assert_eq!(
        anchors[1],
        (
            "signature".to_string(),
            "signature".to_string(),
            "C:/repo".to_string()
        )
    );
}
