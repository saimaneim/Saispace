//! Embedded schema migrations.
//!
//! The SQL files stay in `crates/core/migrations/` so sqlx's `migrate!` macro
//! and older binaries keep working. This runner embeds the same files with
//! `include_str!`, records them in `schema_migrations` with a blake3 checksum,
//! and mirrors each row into `_sqlx_migrations` so a binary built before this
//! module can still open the database without replaying DDL.

use crate::error::{CoreError, CoreResult};
use chrono::Utc;
use sqlx::SqlitePool;
use std::collections::BTreeMap;
use std::time::Instant;

pub const SCHEMA_MIGRATIONS_TABLE: &str = "schema_migrations";
pub const LEGACY_MIGRATIONS_TABLE: &str = "_sqlx_migrations";

/// Highest schema version this binary knows. The prefix of every migration
/// file is a timestamp, so the value fits in SQLite's INTEGER and gives a
/// stable ordering without renaming files that sqlx already applied.
pub const SCHEMA_VERSION: i64 = 20_261_223_000_000;

/// Migrations that a binary without them cannot live with. Add a new one only
/// when it renames, drops or tightens something an earlier binary uses. One
/// that only adds stays out, and programs of different versions keep sharing
/// the database. The marker did not exist before the first of this list.
pub const BREAKING: &[i64] = &[20_261_222_000_000];

/// `PRAGMA user_version` holds 32 bits: only the date of the version is kept.
const VERSION_TO_DATE: i64 = 1_000_000;

pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

impl Migration {
    /// Human description derived from the file name: the part after the
    /// numeric prefix, with underscores turned into spaces.
    #[must_use]
    pub fn description(&self) -> String {
        self.name
            .split_once('_')
            .map_or(self.name, |(_, rest)| rest)
            .trim_end_matches(".sql")
            .replace('_', " ")
    }
}

macro_rules! embedded {
    ($(($version:literal, $file:literal)),* $(,)?) => {
        static MIGRATIONS: &[Migration] = &[
            $(Migration {
                version: $version,
                name: $file,
                sql: include_str!(concat!("../../migrations/", $file)),
            }),*
        ];
    };
}

embedded![
    (20_261_122_000_000, "20261122000000_init.sql"),
    (20_261_123_000_000, "20261123000000_technologies.sql"),
    (20_261_124_000_000, "20261124000000_rules_and_search.sql"),
    (20_261_125_000_000, "20261125000000_memories.sql"),
    (20_261_126_000_000, "20261126000000_secrets.sql"),
    (20_261_127_000_000, "20261127000000_memory_pinned.sql"),
    (20_261_128_000_000, "20261128000000_memory_usage.sql"),
    (20_261_129_000_000, "20261129000000_project_layout.sql"),
    (20_261_130_000_000, "20261130000000_memory_graph.sql"),
    (20_261_201_000_000, "20261201000000_kpi.sql"),
    (
        20_261_202_000_000,
        "20261202000000_kpi_scope_project_id.sql"
    ),
    (20_261_203_000_000, "20261203000000_goals.sql"),
    (20_261_204_000_000, "20261204000000_memory_triggers.sql"),
    (20_261_205_000_000, "20261205000000_memory_expiry.sql"),
    (20_261_206_000_000, "20261206000000_memory_scope.sql"),
    (20_261_207_000_000, "20261207000000_memory_versioning.sql"),
    (20_261_208_000_000, "20261208000000_memory_anchors.sql"),
    (20_261_209_000_000, "20261209000000_memory_link_weights.sql"),
    (20_261_210_000_000, "20261210000000_check_failures.sql"),
    (20_261_211_000_000, "20261211000000_drifts.sql"),
    (20_261_212_000_000, "20261212000000_symbol_anchors.sql"),
    (20_261_213_000_000, "20261213000000_symbol_repo_scope.sql"),
    (20_261_214_000_000, "20261214000000_anchor_baseline.sql"),
    (20_261_215_000_000, "20261215000000_root_key.sql"),
    (
        20_261_216_000_000,
        "20261216000000_symbol_anchor_parser.sql"
    ),
    (20_261_217_000_000, "20261217000000_symbol_anchor_blob.sql"),
    (20_261_218_000_000, "20261218000000_root_key_dedupe.sql"),
    (20_261_219_000_000, "20261219000000_drop_plan.sql"),
    (20_261_220_000_000, "20261220000000_drop_secrets.sql"),
    (20_261_221_000_000, "20261221000000_search_keys.sql"),
    (20_261_222_000_000, "20261222000000_topic_per_project.sql"),
    (20_261_223_000_000, "20261223000000_shared_tech_rules.sql"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedMigration {
    pub version: i64,
    pub checksum: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationState {
    /// Rows in `schema_migrations`, ordered by version.
    pub applied: Vec<AppliedMigration>,
    /// Rows in `_sqlx_migrations`, including the legacy checksum.
    pub legacy: BTreeMap<i64, Vec<u8>>,
    pub dirty_legacy: Option<i64>,
    /// Oldest schema whose binaries can use this database; 0 when unrecorded.
    pub compatible_since: i64,
}

impl MigrationState {
    /// Written by a newer binary, but with nothing this one cannot live with.
    #[must_use]
    pub fn is_newer_but_usable(&self) -> bool {
        self.newest() > SCHEMA_VERSION
            && self.compatible_since > 0
            && self.compatible_since <= SCHEMA_VERSION
    }

    fn newest(&self) -> i64 {
        self.current()
            .max(self.legacy.keys().next_back().copied().unwrap_or_default())
    }

    #[must_use]
    pub fn current(&self) -> i64 {
        self.applied.last().map_or(0, |row| row.version)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMigration {
    pub version: i64,
    pub description: String,
    pub sql: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub current: i64,
    pub applied: Vec<i64>,
    pub adopted: usize,
    /// The schema moved while this run looked at it, also when another process
    /// applied the migrations: connections opened before may hold the old one.
    pub schema_changed: bool,
}

#[must_use]
pub fn all() -> &'static [Migration] {
    MIGRATIONS
}

#[must_use]
pub fn latest_version() -> i64 {
    SCHEMA_VERSION
}

#[must_use]
pub fn checksum(migration: &Migration) -> String {
    blake3::hash(migration.sql.as_bytes()).to_hex().to_string()
}

#[must_use]
pub fn legacy_checksum(migration: &Migration) -> Vec<u8> {
    use sha2::{Digest as _, Sha384};
    Sha384::digest(migration.sql.as_bytes()).to_vec()
}

/// The same SQL with LF line endings, whatever the build embedded. A history
/// written on either line ending must verify against both forms.
#[must_use]
pub fn lf_checksum(migration: &Migration) -> String {
    blake3::hash(lf_sql(migration.sql).as_bytes())
        .to_hex()
        .to_string()
}

/// Legacy sha384 of the LF form, mirroring [`lf_checksum`].
#[must_use]
pub fn lf_legacy_checksum(migration: &Migration) -> Vec<u8> {
    use sha2::{Digest as _, Sha384};
    Sha384::digest(lf_sql(migration.sql).as_bytes()).to_vec()
}

/// The same SQL with CRLF line endings. A Windows build from before
/// `.gitattributes` forced LF recorded this checksum; verification accepts
/// either form and nothing else.
#[must_use]
pub fn crlf_checksum(migration: &Migration) -> String {
    blake3::hash(crlf_sql(migration.sql).as_bytes())
        .to_hex()
        .to_string()
}

/// Legacy sha384 of the CRLF form, mirroring [`crlf_checksum`].
#[must_use]
pub fn crlf_legacy_checksum(migration: &Migration) -> Vec<u8> {
    use sha2::{Digest as _, Sha384};
    Sha384::digest(crlf_sql(migration.sql).as_bytes()).to_vec()
}

fn lf_sql(sql: &str) -> String {
    sql.replace("\r\n", "\n")
}

fn crlf_sql(sql: &str) -> String {
    lf_sql(sql).replace('\n', "\r\n")
}

fn find(version: i64) -> Option<&'static Migration> {
    MIGRATIONS.iter().find(|m| m.version == version)
}

fn newer_schema_error(found: i64) -> CoreError {
    CoreError::Schema(format!(
        "database schema version {found} is newer than this binary supports \
         ({SCHEMA_VERSION}, saispace {}). Update saispace to a release newer than {} \
         before opening this database: `sai upgrade`",
        env!("CARGO_PKG_VERSION"),
        env!("CARGO_PKG_VERSION")
    ))
}

fn validate_target(target: i64) -> CoreResult<()> {
    if target > SCHEMA_VERSION {
        return Err(CoreError::Schema(format!(
            "target schema version {target} is newer than this binary supports ({SCHEMA_VERSION}); \
             update saispace first"
        )));
    }
    if find(target).is_none() {
        return Err(CoreError::Schema(format!(
            "unknown schema version {target}: valid versions are {}..={SCHEMA_VERSION}",
            MIGRATIONS[0].version
        )));
    }
    Ok(())
}

async fn table_exists(pool: &SqlitePool, table: &str) -> CoreResult<bool> {
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1")
            .bind(table)
            .fetch_one(pool)
            .await?;
    Ok(count > 0)
}

async fn ensure_bookkeeping(pool: &SqlitePool) -> CoreResult<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY NOT NULL,
            applied_at TEXT NOT NULL,
            checksum TEXT NOT NULL
        )",
    )
    .execute(pool)
    .await?;
    // Same shape sqlx uses, so binaries from 0.1.x keep working.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _sqlx_migrations (
            version BIGINT PRIMARY KEY,
            description TEXT NOT NULL,
            installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            success BOOLEAN NOT NULL,
            checksum BLOB NOT NULL,
            execution_time BIGINT NOT NULL
        )",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Reads the version rows without creating or changing anything. A fresh
/// database (or one from before this table existed) reports no `applied` rows
/// and, when present, the legacy rows for adoption.
///
/// # Errors
///
/// Returns an error if the database cannot be read.
pub async fn inspect(pool: &SqlitePool) -> CoreResult<MigrationState> {
    let applied = if table_exists(pool, SCHEMA_MIGRATIONS_TABLE).await? {
        sqlx::query_as::<_, (i64, String)>(
            "SELECT version, checksum FROM schema_migrations ORDER BY version",
        )
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|(version, checksum)| AppliedMigration { version, checksum })
        .collect()
    } else {
        Vec::new()
    };

    let mut legacy = BTreeMap::new();
    let mut dirty_legacy = None;
    if table_exists(pool, LEGACY_MIGRATIONS_TABLE).await? {
        let rows = sqlx::query_as::<_, (i64, Vec<u8>, bool)>(
            "SELECT version, checksum, success FROM _sqlx_migrations ORDER BY version",
        )
        .fetch_all(pool)
        .await?;
        for (version, checksum, success) in rows {
            if success {
                legacy.insert(version, checksum);
            } else if dirty_legacy.is_none() {
                dirty_legacy = Some(version);
            }
        }
    }

    let compatible_date: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(pool)
        .await?;

    Ok(MigrationState {
        applied,
        legacy,
        dirty_legacy,
        compatible_since: compatible_date * VERSION_TO_DATE,
    })
}

/// Pending migrations up to `target` (all when `None`). Read-only.
///
/// # Errors
///
/// Returns an error for a newer or unknown target, an inconsistent checksum,
/// or a database migrated by a newer binary.
pub async fn pending(pool: &SqlitePool, target: Option<i64>) -> CoreResult<Vec<PendingMigration>> {
    let requested = target;
    let target = target.unwrap_or(SCHEMA_VERSION);
    validate_target(target)?;

    let state = inspect(pool).await?;
    verify_state(&state)?;

    let current = state.newest();
    reject_downgrade(current, requested)?;

    Ok(MIGRATIONS
        .iter()
        .filter(|m| m.version > current && m.version <= target)
        .map(|m| PendingMigration {
            version: m.version,
            description: m.description(),
            sql: m.sql,
        })
        .collect())
}

fn reject_downgrade(current: i64, requested: Option<i64>) -> CoreResult<()> {
    match requested {
        Some(target) if current > target => Err(CoreError::Schema(format!(
            "database schema version {current} is already past target {target}; \
             downgrades are not supported"
        ))),
        _ => Ok(()),
    }
}

fn verify_state(state: &MigrationState) -> CoreResult<()> {
    if let Some(version) = state.dirty_legacy {
        return Err(CoreError::Schema(format!(
            "migration {version} is recorded as failed in _sqlx_migrations; \
             restore a backup or remove the failed row before retrying"
        )));
    }

    if state.newest() > SCHEMA_VERSION && !state.is_newer_but_usable() {
        return Err(newer_schema_error(state.newest()));
    }
    for (version, recorded) in state.legacy.range(..=SCHEMA_VERSION) {
        let Some(migration) = find(*version) else {
            return Err(CoreError::Schema(format!(
                "_sqlx_migrations records unknown version {version}; this database was migrated \
                 by a different build"
            )));
        };
        if *recorded != legacy_checksum(migration)
            && *recorded != lf_legacy_checksum(migration)
            && *recorded != crlf_legacy_checksum(migration)
        {
            return Err(CoreError::Schema(format!(
                "legacy checksum mismatch for migration {version} ({}): restore the original \
                 migration or a database backup",
                migration.name
            )));
        }
    }

    for row in state
        .applied
        .iter()
        .filter(|row| row.version <= SCHEMA_VERSION)
    {
        let Some(migration) = find(row.version) else {
            return Err(CoreError::Schema(format!(
                "schema_migrations records unknown version {}; this database was migrated \
                 by a different build",
                row.version
            )));
        };
        let expected = checksum(migration);
        if row.checksum != checksum(migration)
            && row.checksum != lf_checksum(migration)
            && row.checksum != crlf_checksum(migration)
        {
            return Err(CoreError::Schema(format!(
                "checksum mismatch for migration {} ({}): recorded {}, file is {expected}. \
                 Restore the original migration or a database backup",
                row.version, migration.name, row.checksum
            )));
        }
    }
    Ok(())
}

async fn adopt_legacy(pool: &SqlitePool, state: &MigrationState) -> CoreResult<usize> {
    let already: std::collections::BTreeSet<i64> =
        state.applied.iter().map(|row| row.version).collect();
    let mut adopted = 0;
    for (version, _) in state.legacy.range(..=SCHEMA_VERSION) {
        if already.contains(version) {
            continue;
        }
        let Some(migration) = find(*version) else {
            return Err(CoreError::Schema(format!(
                "_sqlx_migrations records unknown version {version}; this database was migrated \
                 by a newer build. Update saispace before opening it"
            )));
        };
        sqlx::query(
            "INSERT OR IGNORE INTO schema_migrations (version, applied_at, checksum) VALUES (?1, ?2, ?3)",
        )
        .bind(migration.version)
        .bind(Utc::now().to_rfc3339())
        .bind(checksum(migration))
        .execute(pool)
        .await?;
        adopted += 1;
    }
    Ok(adopted)
}

/// Adds the rows a 0.1.x binary expects, so it can still open this database
/// after a newer runner applied a migration.
async fn sync_legacy(pool: &SqlitePool, state: &MigrationState) -> CoreResult<()> {
    let applied: BTreeMap<i64, &str> = state
        .applied
        .iter()
        .map(|row| (row.version, row.checksum.as_str()))
        .collect();
    for migration in MIGRATIONS
        .iter()
        .filter(|m| applied.contains_key(&m.version) && !state.legacy.contains_key(&m.version))
    {
        sqlx::query(
            "INSERT OR IGNORE INTO _sqlx_migrations
             (version, description, success, checksum, execution_time)
             VALUES (?1, ?2, TRUE, ?3, -1)",
        )
        .bind(migration.version)
        .bind(migration.description())
        .bind(legacy_checksum(migration))
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn mark_compatible_since(
    connection: &mut sqlx::SqliteConnection,
    version: i64,
) -> CoreResult<()> {
    let date = version / VERSION_TO_DATE;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("PRAGMA user_version = {date}")))
        .execute(connection)
        .await?;
    Ok(())
}

/// Marks a database whose breaking migrations were applied by a binary that
/// did not know the mark.
async fn backfill_mark(pool: &SqlitePool, state: &MigrationState) -> CoreResult<()> {
    let Some(expected) = BREAKING
        .iter()
        .copied()
        .rfind(|version| state.applied.iter().any(|row| row.version == *version))
    else {
        return Ok(());
    };
    if state.compatible_since >= expected {
        return Ok(());
    }
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let date: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *tx)
        .await?;
    // A newer binary may have raised it meanwhile.
    if date * VERSION_TO_DATE < expected {
        mark_compatible_since(&mut tx, expected).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Applies one migration in its own transaction, with the write lock taken
/// before looking whether it is needed. Returns `false` when another
/// process recorded it first: the caller's view of what was pending is older
/// than the database, and replaying the SQL could touch tables a later
/// migration already dropped.
async fn apply_one(pool: &SqlitePool, migration: &Migration) -> CoreResult<bool> {
    let started = Instant::now();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;

    let already: Option<i64> =
        sqlx::query_scalar("SELECT version FROM schema_migrations WHERE version = ?1")
            .bind(migration.version)
            .fetch_optional(&mut *tx)
            .await?;
    if already.is_some() {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::raw_sql(migration.sql).execute(&mut *tx).await?;
    if BREAKING.contains(&migration.version) {
        // In the same transaction: an older binary must never see this change
        // without the mark that tells it to stop.
        mark_compatible_since(&mut tx, migration.version).await?;
    }

    sqlx::query(
        "INSERT INTO schema_migrations (version, applied_at, checksum) VALUES (?1, ?2, ?3)",
    )
    .bind(migration.version)
    .bind(Utc::now().to_rfc3339())
    .bind(checksum(migration))
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO _sqlx_migrations
         (version, description, success, checksum, execution_time)
         VALUES (?1, ?2, TRUE, ?3, ?4)",
    )
    .bind(migration.version)
    .bind(migration.description())
    .bind(legacy_checksum(migration))
    .bind(i64::try_from(started.elapsed().as_nanos()).unwrap_or(i64::MAX))
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}

/// Applies pending migrations, optionally stopping at `target`.
///
/// # Errors
///
/// Returns a hard error on a checksum mismatch, a database from a newer
/// binary, an unknown target, a downgrade, or a failed SQL statement.
pub async fn migrate(pool: &SqlitePool, target: Option<i64>) -> CoreResult<MigrationReport> {
    let requested = target;
    let target = target.unwrap_or(SCHEMA_VERSION);
    validate_target(target)?;

    // The guard runs before any write on an existing database. A fresh file
    // has no tables, so `inspect` returns empty.
    let before = inspect(pool).await?;
    verify_state(&before)?;

    ensure_bookkeeping(pool).await?;
    let mut state = inspect(pool).await?;
    verify_state(&state)?;

    let adopted = adopt_legacy(pool, &state).await?;
    if adopted > 0 {
        state = inspect(pool).await?;
        verify_state(&state)?;
    }

    let current = state.newest();
    reject_downgrade(current, requested)?;

    let mut applied = Vec::new();
    for migration in MIGRATIONS
        .iter()
        .filter(|m| m.version > current && m.version <= target)
    {
        if apply_one(pool, migration).await? {
            applied.push(migration.version);
        }
    }

    let after = inspect(pool).await?;
    verify_state(&after)?;
    sync_legacy(pool, &after).await?;
    backfill_mark(pool, &after).await?;

    Ok(MigrationReport {
        current: after.current(),
        schema_changed: before.current() != after.current(),
        applied,
        adopted,
    })
}

/// SQL that `migrate --dry-run` would execute, without creating the file or
/// its bookkeeping tables.
///
/// # Errors
///
/// Returns an error for an unknown target or an inconsistent database.
pub async fn dry_run(pool: &SqlitePool, target: Option<i64>) -> CoreResult<Vec<PendingMigration>> {
    pending(pool, target).await
}

/// Pending migrations for a database that does not exist yet.
///
/// # Errors
///
/// Returns an error for an unknown or future target.
pub fn pending_initial(target: Option<i64>) -> CoreResult<Vec<PendingMigration>> {
    let target = target.unwrap_or(SCHEMA_VERSION);
    validate_target(target)?;
    Ok(MIGRATIONS
        .iter()
        .filter(|m| m.version <= target)
        .map(|m| PendingMigration {
            version: m.version,
            description: m.description(),
            sql: m.sql,
        })
        .collect())
}

/// Versions in file order. Kept as a function so the ordering invariant is
/// testable without exposing the raw static.
#[must_use]
pub fn versions() -> Vec<i64> {
    MIGRATIONS.iter().map(|m| m.version).collect()
}
