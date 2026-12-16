# Compatibility policy

saispace stores everything in one SQLite database. This page defines what a
binary may open, how schema changes ship and what happens when a database is
newer than the binary.

## Binary and schema versions

The schema version is the timestamp prefix of the newest migration applied,
stored in `schema_migrations.version`. It is not the package version.
Migration files live in `crates/core/migrations/` and keep their timestamp
prefix: renaming them would change the checksums of databases already
migrated, so new files follow the same `YYYYMMDDHHMMSS_description.sql`
pattern.

| saispace | Schema version | Migrations |
| --- | --- | --- |
| 0.1.0 – 0.1.10 | `20261206000000` | 15 |
| 0.1.11 | `20261207000000` | 16 |
| 0.1.12 | `20261210000000` | 19 |
| 0.2.0 | `20261211000000` | 20 |
| 0.2.1 – 0.2.3 | `20261218000000` | 27 |

`sai migrate --dry-run` prints the current database version and the pending
SQL without touching the file; `sai migrate` applies everything, and
`sai migrate --to <version>` stops at a known version.

## What the project guarantees

- A binary reads and migrates a database created by the **previous minor
  release**. Within 0.1.x, every 0.1.x binary is expected to read a 0.1.x
  database; upgrade tests cover 0.1.0, 0.2.0 and 0.2.2.
- Migrations are additive: new tables, columns and indexes. A migration never
  drops or rewrites user data.
- If the database schema is **newer** than the binary, the binary aborts
  before applying anything, with the version it found and the action to take:
  update saispace (`sai upgrade`).
- If a migration file changes after it was applied, the binary aborts: the
  blake3 checksum (hex of the embedded SQL bytes) in `schema_migrations` no
  longer matches. Restore the original file or a database backup.
- Every applied migration is also mirrored into `_sqlx_migrations`, so a
  binary from 0.1.x that still uses sqlx can open the database.

## First run on a 0.1.x database (`adopt N migrations`)

A 0.1.x database tracks migrations in sqlx's `_sqlx_migrations` table. On the
first run of this runner it copies those rows into `schema_migrations`,
recomputes their blake3 checksums from the **current embedded files** and
prints `adopted 15 migration(s) already recorded by sqlx` (the count depends on
the release that wrote the database). No SQL from those migrations runs again.

Known limitations, not bugs:

- The historical bytes of an old migration are not stored in
  `_sqlx_migrations`; adoption trusts that the sqlx row was applied and uses
  the current file checksum. From that point on, changing the file is detected.
- A database with tables but **without** `_sqlx_migrations` (pre-sqlx or
  hand-built) is treated as fresh: migrations try to create existing tables
  and fail with an "already exists" error. It is never adopted silently;
  restore a supported database or export/import the data.
- A hand-edited `_sqlx_migrations` with a failed row, a missing version or a
  version this binary does not know is a hard error. The message says which
  row is wrong; there is no automatic repair.

## Can I go back to an older version?

**No, not safely.** There is no downgrade command and no guarantee that an
older binary understands a newer schema. A newer binary may have added columns
or rewritten rows during its migration, and the older binary has no code to
undo that.

If you must return to an older release:

1. Stop every process using the database (`sai`, the MCP server, the app).
2. Restore the backup you took before upgrading.
3. Only then start the older binary.

The upgrade itself is forward-only. `sai migrate --to` is for controlled
forward rollouts, not for rolling back: a target below the current version is
rejected.

## Deprecation

- A tool, CLI command, input field or response field is deprecated for at
  least one minor release before removal.
- Deprecation is announced in `CHANGELOG.md` and, for MCP, in
  `docs/mcp-contract.md`.
- Removing or renaming an MCP tool is a breaking change; adding tools and
  optional fields is not.

## Before upgrading

```sh
cp ~/.local/share/saispace/saispace.db ~/.local/share/saispace/saispace.db.bak
sai migrate --dry-run
sai migrate
```

`SAISPACE_DB_PATH` selects another database. On macOS the default folder is
`~/Library/Application Support/saispace`; on Windows it is
`%APPDATA%\saispace`.
