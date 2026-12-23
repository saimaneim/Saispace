//! `sai migrate`: dry runs, target versions, adoption and the newer-schema
//! guard.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let n = format!(
            "{nanos}-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let root = std::env::temp_dir().join(format!("sai-migrate-{tag}-{n}"));
        fs::create_dir_all(&root).expect("sandbox");
        Self { root }
    }

    fn db(&self) -> PathBuf {
        self.root.join("db/saispace.db")
    }

    fn sai(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_sai"))
            .args(args)
            .env("SAISPACE_DB_PATH", self.db())
            .env("SAISPACE_AGENT_NAME", "migrate-test")
            .output()
            .expect("run sai")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn assert_ok(out: &Output) {
    assert!(
        out.status.success(),
        "status {:?}\nstdout: {}\nstderr: {}",
        out.status.code(),
        stdout(out),
        stderr(out)
    );
}

async fn migrator() -> sqlx::migrate::Migrator {
    sqlx::migrate::Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../core/migrations"
    )))
    .await
    .expect("migrations")
}

#[test]
fn dry_run_on_a_missing_database_prints_sql_and_creates_nothing() {
    let sandbox = Sandbox::new("missing");
    let out = sandbox.sai(&["migrate", "--dry-run"]);
    assert_ok(&out);
    let text = stdout(&out);
    assert!(text.contains("-- dry run: 32 migration(s)"));
    assert!(text.contains("CREATE TABLE IF NOT EXISTS projects"));
    assert!(!sandbox.db().exists(), "dry run created the database");
    assert!(!sandbox.db().parent().expect("parent").exists());
}

#[test]
fn dry_run_leaves_an_existing_database_byte_identical() {
    let sandbox = Sandbox::new("identical");
    assert_ok(&sandbox.sai(&["migrate"]));
    let before = fs::read(sandbox.db()).expect("read before");

    let out = sandbox.sai(&["migrate", "--dry-run"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("no pending migrations"));

    let after = fs::read(sandbox.db()).expect("read after");
    assert_eq!(before, after, "dry run changed the database file");
}

#[test]
fn to_stops_at_one_version_and_the_next_run_finishes() {
    let sandbox = Sandbox::new("to");
    let out = sandbox.sai(&["migrate", "--to", "20261122000000"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("applied 1 migration(s)"));
    assert!(stdout(&out).contains("schema is now 20261122000000"));

    let out = sandbox.sai(&["migrate", "--dry-run"]);
    assert_ok(&out);
    let text = stdout(&out);
    assert!(text.contains("-- dry run: 31 migration(s)"));
    assert!(text.contains("-- 20261123000000 technologies"));

    let out = sandbox.sai(&["migrate"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("applied 31 migration(s)"));
}

#[test]
fn a_sqlx_database_is_adopted_then_dry_run_reports_nothing_pending() {
    let sandbox = Sandbox::new("adopt");
    fs::create_dir_all(sandbox.db().parent().expect("parent")).expect("parent");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let path = sandbox.db();
    runtime.block_on(async {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true);
        let pool = sqlx::SqlitePool::connect_with(options).await.expect("pool");
        migrator().await.run(&pool).await.expect("sqlx migrations");
        pool.close().await;
    });

    let out = sandbox.sai(&["migrate", "--dry-run"]);
    assert_ok(&out);
    let text = stdout(&out);
    assert!(text.contains("adopt 32 migration(s)"));
    assert!(text.contains("no pending migrations"));

    let out = sandbox.sai(&["migrate"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("adopted 32 migration(s)"));
}

#[test]
fn the_upgraded_fixture_still_searches_with_sai() {
    let sandbox = Sandbox::new("upgrade-search");
    fs::create_dir_all(sandbox.db().parent().expect("parent")).expect("parent");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/db/v0_1_0.sqlite"),
        sandbox.db(),
    )
    .expect("copy fixture");

    let out = sandbox.sai(&["memory", "search", "--all", "--json", "sqlite"]);
    assert_ok(&out);
    let hits: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON hits");
    assert_eq!(hits[0]["title"], "SQLite as single store");
    assert_eq!(hits[0]["kind"], "memory");
}

#[tokio::test]
async fn a_newer_database_works_until_it_breaks_older_binaries() {
    let sandbox = Sandbox::new("newer");
    assert_ok(&sandbox.sai(&["migrate"]));

    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(sandbox.db());
    let pool = sqlx::SqlitePool::connect_with(options).await.expect("pool");
    sqlx::query(
        "INSERT INTO schema_migrations (version, applied_at, checksum) VALUES (?1, 'now', 'x')",
    )
    .bind(saispace_core::db::migrations::SCHEMA_VERSION + 1)
    .execute(&pool)
    .await
    .expect("future row");

    assert_ok(&sandbox.sai(&["migrate"]));
    assert_ok(&sandbox.sai(&["memory", "save", "--title", "Seed", "--content", "x"]));

    sqlx::raw_sql("PRAGMA user_version = 20991231")
        .execute(&pool)
        .await
        .expect("breaking mark");
    pool.close().await;

    let out = sandbox.sai(&["migrate"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("newer"), "stderr: {text}");
    assert!(text.contains("sai upgrade"), "stderr: {text}");
}
