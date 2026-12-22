use crate::error::{CoreError, CoreResult};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

pub mod activity;
pub mod capture;
pub mod check_failures;
pub mod drift;
pub mod import;
pub mod import_claude_code;
pub mod import_claude_mem;
pub mod kpi;
pub mod kpi_lessons;
pub mod memory;
pub mod memory_anchors;
pub mod memory_conflicts;
pub mod memory_dupes;
pub mod memory_edit;
pub mod memory_expiry;
pub mod memory_graph;
pub mod memory_jsonl;
mod memory_merge;
pub mod memory_orphans;
pub mod memory_pin;
pub mod memory_privacy;
pub mod memory_stale;
pub mod memory_stats;
pub mod memory_tidy;
pub mod memory_topics;
pub mod memory_triggers;
pub mod memory_usage;
pub mod migrations;
pub mod obsidian;
pub mod project;
pub mod project_layout;
pub mod search;
mod shared_file;
pub mod symbol_anchors;
pub mod sync;
pub mod tech_rule;
pub mod technology;
pub mod timeline;
mod validation;

pub use memory_conflicts::{ConflictReason, MemoryConflict};
pub use memory_dupes::DuplicatePair;
pub use memory_orphans::OrphanGroup;
pub use memory_stale::StaleReport;

/// Shared settings for file databases: WAL so the app, `sai` and the MCP read
/// while one writes, and a capped WAL so it never grows without bound.
/// A race with another process holding the database's write lock.
fn retryable_open(message: &str) -> bool {
    message.contains("database is locked")
        || message.contains("database table is locked")
        || message.contains("UNIQUE constraint failed: schema_migrations")
        || message.contains("UNIQUE constraint failed: _sqlx_migrations")
        // The other process applied the same ALTER between our check and ours.
        || message.contains("duplicate column name")
        || message.contains("already exists")
}

fn file_options(options: SqliteConnectOptions) -> SqliteConnectOptions {
    options
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5))
        // Every short-lived process (a hook, `sai`, an agent) rebuilds the
        // WAL index on open by scanning the whole file: a 64 MiB WAL made
        // every command pay tens of milliseconds. Keep it near 1 MiB.
        .pragma("journal_size_limit", "1048576")
        .pragma("wal_autocheckpoint", "256")
        // WAL with NORMAL is crash-safe for this use (a lost last transaction
        // on power loss, never a corrupt file) and drops an fsync per write.
        .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
        // 16 MiB of page cache: the index and the hottest rows stay in memory
        // instead of going through a syscall per page.
        .pragma("cache_size", "-16000")
}

/// Truncates the write-ahead log of a database file.
///
/// Every `sai` run, hook or agent is a short-lived process, and opening the
/// database rebuilds the WAL index by scanning the whole file. Left alone the
/// log grows to tens of megabytes and every command pays for it, so a one-shot
/// command calls this once it is done. Errors are ignored: the log is an
/// optimisation, not data.
pub async fn truncate_wal(path: &std::path::Path) {
    use sqlx::Connection as _;
    // Never wait for a lock: the log is an optimisation and the command is
    // about to exit, so a contended truncation is simply skipped.
    let options = file_options(SqliteConnectOptions::new().filename(path))
        .busy_timeout(std::time::Duration::ZERO);
    let Ok(mut connection) = sqlx::SqliteConnection::connect_with(&options).await else {
        return;
    };
    let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&mut connection)
        .await;
    let _ = connection.close().await;
}

/// Size in bytes of the write-ahead log next to a database file.
#[must_use]
pub fn wal_size(path: &std::path::Path) -> u64 {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    std::fs::metadata(wal).map_or(0, |meta| meta.len())
}

#[derive(Debug, Clone)]
pub struct Db {
    pool: SqlitePool,
}

impl Db {
    /// # Errors
    ///
    /// Returns an error if the database URL is invalid or the pool cannot connect.
    pub async fn connect(database_url: &str) -> CoreResult<Self> {
        let options = file_options(SqliteConnectOptions::from_str(database_url)?);

        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await?;

        Ok(Self { pool })
    }

    /// # Errors
    ///
    /// Returns an error if the parent directory cannot be created or the database cannot be opened.
    pub async fn open(path: &Path) -> CoreResult<Self> {
        Self::open_to(path, None).await
    }

    /// Opens a database and applies migrations up to `target` (all when
    /// `None`). Used by `sai migrate --to`.
    ///
    /// # Errors
    ///
    /// Returns an error if the parent directory cannot be created, the
    /// database cannot be opened, or the requested migrations fail.
    pub async fn open_to(path: &Path, target: Option<i64>) -> CoreResult<Self> {
        Self::open_with_report(path, target).await.map(|(db, _)| db)
    }

    /// Same as [`Db::open_to`], but returns what the migration run applied.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be opened or a migration fails.
    pub async fn open_with_report(
        path: &Path,
        target: Option<i64>,
    ) -> CoreResult<(Self, migrations::MigrationReport)> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                CoreError::Validation(format!("cannot create {}: {e}", parent.display()))
            })?;
        }
        // Several agents can open a fresh database at the same time: setting
        // WAL or migrating needs a write lock, and the losers must wait for
        // the winner instead of dying.
        let mut attempt = 0_u32;
        loop {
            let options = file_options(SqliteConnectOptions::new().filename(path));
            let opened = async {
                let connect = || {
                    SqlitePoolOptions::new()
                        .max_connections(5)
                        .connect_with(options.clone())
                };
                let mut db = Self {
                    pool: connect().await?,
                };
                let report = db.migrate_to(target).await?;
                // A connection that read the schema before a migration keeps
                // it until its next query, and preparing an upsert on a
                // rebuilt index fails on it: start over with fresh ones.
                if report.schema_changed {
                    db.pool.close().await;
                    db.pool = connect().await?;
                }
                Ok::<_, CoreError>((db, report))
            }
            .await;
            match opened {
                Ok(pair) => return Ok(pair),
                Err(err) if attempt < 5 && retryable_open(&err.to_string()) => {
                    attempt += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(u64::from(attempt) * 150))
                        .await;
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// Opens an existing database without creating, migrating or writing it.
    ///
    /// # Errors
    ///
    /// Returns an error if the file is missing or cannot be opened.
    pub async fn open_read_only(path: &Path) -> CoreResult<Self> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .read_only(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        Ok(Self { pool })
    }

    /// # Errors
    ///
    /// Returns an error if the in-memory database cannot be opened.
    pub async fn connect_in_memory() -> CoreResult<Self> {
        let options = SqliteConnectOptions::from_str(":memory:")?
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;

        Ok(Self { pool })
    }

    /// # Errors
    ///
    /// Returns an error if a migration fails, its checksum no longer matches,
    /// or the file was written by a newer binary.
    pub async fn migrate(&self) -> CoreResult<()> {
        self.migrate_to(None).await.map(|_| ())
    }

    /// Applies pending migrations up to `target` (all when `None`).
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown target, a downgrade, a checksum
    /// mismatch, a newer schema, or a failed SQL statement.
    pub async fn migrate_to(&self, target: Option<i64>) -> CoreResult<migrations::MigrationReport> {
        // Agents open the same database at the same time (Claude, OpenCode,
        // the app on a fresh machine). SQLite serialises the writes, so the
        // loser of the race sees a busy database or a duplicate version:
        // retry until the winner is done and the schema is in place.
        let mut attempt = 0_u32;
        loop {
            match migrations::migrate(&self.pool, target).await {
                Ok(report) => return Ok(report),
                Err(err) if attempt < 5 && retryable_open(&err.to_string()) => {
                    attempt += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(u64::from(attempt) * 100))
                        .await;
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// Pending migrations without touching the database.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read or is inconsistent.
    pub async fn pending_migrations(
        &self,
        target: Option<i64>,
    ) -> CoreResult<Vec<migrations::PendingMigration>> {
        migrations::pending(&self.pool, target).await
    }

    /// Current version and applied rows without touching the database.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub async fn migration_state(&self) -> CoreResult<migrations::MigrationState> {
        migrations::inspect(&self.pool).await
    }

    #[must_use]
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
}
