//! `sai anchor`: deterministic symbol anchors and their staleness verdicts.

use crate::{CliError, CliResult};
use saispace_core::anchor::{AnchorKind, index_repo};
use saispace_core::db::memory_anchors::MemoryAnchor;
use saispace_core::db::symbol_anchors::AnchorStatus;
use saispace_core::{Db, default_db_path, short_id};
use std::process::{Command, ExitCode};

#[derive(clap::Args)]
pub struct IndexArgs {
    #[arg(long, help = "Reparse every supported file")]
    pub full: bool,
    #[arg(long, help = "Only parse changed files (default)")]
    pub incremental: bool,
}

#[derive(clap::Args)]
pub struct AddArgs {
    pub memory_id: String,
    #[arg(long, help = "Qualified symbol name, e.g. impl::method")]
    pub symbol: String,
    #[arg(long, help = "File that contains the symbol")]
    pub file: String,
    #[arg(long, default_value = "body", value_parser = ["body", "signature", "file"])]
    pub kind: String,
    #[arg(
        long,
        value_name = "SYMBOL",
        help = "Old symbol this one replaces, for a symbol that moved"
    )]
    pub replace: Option<String>,
    #[arg(
        long,
        value_name = "PATH",
        help = "File that contained the replaced symbol (default: --file)"
    )]
    pub replace_file: Option<String>,
}

#[derive(clap::Args)]
pub struct RefreshArgs {
    #[arg(long, help = "Show the hash and commit behind every verdict")]
    pub explain: bool,
}

/// # Errors
///
/// Returns an error if the database or the repository cannot be read.
pub fn run(command: &super::AnchorCommand) -> CliResult<ExitCode> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let db_path = default_db_path()?;
    let cwd = std::env::current_dir()?;
    let root = saispace_core::db::memory_anchors::repo_root(&cwd)
        .unwrap_or_else(|| saispace_rules::find_root(&cwd));

    match command {
        super::AnchorCommand::Index(args) => {
            if args.full && args.incremental {
                return Err(CliError::Usage(
                    "--full and --incremental are mutually exclusive".to_string(),
                ));
            }
            let db = runtime.block_on(Db::open(&db_path))?;
            let report = runtime.block_on(index_repo(&db, &root, args.full))?;
            out!(
                "indexed {} file(s), {} symbol(s), {} skipped, {} removed",
                report.parsed,
                report.symbols,
                report.skipped,
                report.removed
            );
        }
        super::AnchorCommand::Add(args) => {
            let db = runtime.block_on(Db::open(&db_path))?;
            runtime.block_on(add(&db, &root, args))?;
        }
        super::AnchorCommand::Refresh(args) => {
            let db = runtime.block_on(Db::open(&db_path))?;
            // A failed reindex still leaves the stored index worth checking.
            if let Err(err) = runtime.block_on(index_repo(&db, &root, false)) {
                eprintln!("warning: could not index {}: {err}", root.display());
            }
            let report = runtime.block_on(db.refresh_symbol_anchors())?;
            print_rows(&report.rows, &[], args.explain);
            out!("checked {} anchor(s)", report.checked);
            if report.unwritten > 0 {
                out!(
                    "{} anchor(s) changed while checking; run the refresh again",
                    report.unwritten
                );
            }
        }
        super::AnchorCommand::Explain { memory_id } => {
            let db = runtime.block_on(Db::open(&db_path))?;
            let memory_id = runtime.block_on(db.resolve_memory_id(memory_id))?;
            runtime.block_on(db.get_memory(memory_id))?;
            let mut rows = runtime.block_on(db.symbol_anchor_status(memory_id))?;
            let mut scopes: Vec<Option<CommitScope>> = Vec::with_capacity(rows.len());
            for row in &mut rows {
                let mut scope = None;
                if let Some(repo) = anchor_checkout(row) {
                    let span = match row.symbol_id {
                        Some(symbol_id) => runtime.block_on(db.symbol_span_at_head(symbol_id))?,
                        None => None,
                    };
                    let pinned = span.as_ref().map(|(commit, ..)| commit.clone());
                    let span = span.map(|(_, start, end)| (start, end));
                    if let Some((commit, found)) =
                        causing_commit(&repo, &row.file_path, span, pinned.as_deref())
                    {
                        row.commit = Some(commit);
                        scope = Some(found);
                    }
                }
                scopes.push(scope);
            }
            let file_anchors = runtime.block_on(db.memory_anchors_live(memory_id))?;
            if rows.is_empty() && file_anchors.is_empty() {
                out!("no anchors for {}", short_id(memory_id));
            }
            print_rows(&rows, &scopes, true);
            print_file_anchors(&file_anchors, memory_id);
        }
        super::AnchorCommand::Status { memory_id } => {
            let db = runtime.block_on(Db::open(&db_path))?;
            if let Some(memory_id) = memory_id {
                let memory_id = runtime.block_on(db.resolve_memory_id(memory_id))?;
                runtime.block_on(db.get_memory(memory_id))?;
                let rows = runtime.block_on(db.symbol_anchor_status(memory_id))?;
                print_rows(&rows, &[], false);
                let file_anchors = runtime.block_on(db.memory_anchors_live(memory_id))?;
                print_file_anchors(&file_anchors, memory_id);
            } else {
                let rows = runtime.block_on(db.all_symbol_anchor_status())?;
                print_rows(&rows, &[], false);
            }
        }
        super::AnchorCommand::Backfill => {
            let db = runtime.block_on(Db::open(&db_path))?;
            runtime.block_on(index_recorded_checkouts(&db))?;
            let moved = runtime.block_on(db.backfill_file_anchors())?;
            out!("resolved {moved} legacy file anchor(s)");
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// An old path may already be gone from disk when its symbol moves. A
/// relative path is resolved from where the command runs, like `--file`, so
/// `--replace-file a.rs` from `src/` names `src/a.rs`.
fn normalized_gone_file(root: &std::path::Path, file: &str) -> CliResult<String> {
    let root = root
        .canonicalize()
        .map_err(|_| CliError::Usage(format!("{} does not exist", root.display())))?;
    let path = std::path::Path::new(file);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let Some(_) = absolute.file_name() else {
        return Err(CliError::Usage(format!(
            "{file} is outside {}",
            root.display()
        )));
    };
    // Moving the file may have removed its directory too: resolve the deepest
    // ancestor that still exists and append the rest of the path untouched.
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut existing: &std::path::Path = &absolute;
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return Err(CliError::Usage(format!(
                "{file} is outside {}",
                root.display()
            )));
        };
        missing.push(name.to_os_string());
        existing = existing
            .parent()
            .ok_or_else(|| CliError::Usage(format!("{file} is outside {}", root.display())))?;
    }
    let mut candidate = existing
        .canonicalize()
        .map_err(|_| CliError::Usage(format!("{file} does not exist in {}", root.display())))?;
    for part in missing.iter().rev() {
        candidate.push(part);
    }
    let relative = candidate
        .strip_prefix(&root)
        .map_err(|_| CliError::Usage(format!("{file} is outside {}", root.display())))?;
    Ok(relative
        .components()
        .map(|component| {
            component.as_os_str().to_str().map(str::to_string).ok_or_else(|| {
                CliError::Usage(format!(
                    "{file} has a path component that is not valid UTF-8; rename it to replace this anchor"
                ))
            })
        })
        .collect::<CliResult<Vec<_>>>()?
        .join("/"))
}

/// Legacy rows need a current index before they can be promoted.
async fn index_recorded_checkouts(db: &Db) -> CliResult<()> {
    let roots: Vec<String> = sqlx::query_scalar("SELECT DISTINCT repo_root FROM memory_anchors")
        .fetch_all(db.pool())
        .await
        .map_err(|err| CliError::Core(err.into()))?;
    for root in roots {
        let Some(path) = saispace_core::db::memory_anchors::native_root(&root) else {
            continue;
        };
        if path.is_dir() {
            // One unreadable checkout must not block the others.
            let _ = index_repo(db, &path, false).await;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // one linear lookup order for a moved anchor.
async fn add(db: &Db, root: &std::path::Path, args: &AddArgs) -> CliResult<()> {
    let memory_id = db.resolve_memory_id(&args.memory_id).await?;
    let kind = AnchorKind::parse(&args.kind)
        .ok_or_else(|| CliError::Usage(format!("unknown anchor kind '{}'", args.kind)))?;
    if args.replace_file.is_some() && args.replace.is_none() {
        return Err(CliError::Usage(
            "--replace-file needs --replace <old symbol>".to_string(),
        ));
    }
    if args.replace.is_some() && kind == AnchorKind::File {
        return Err(CliError::Usage(
            "--replace only applies to body and signature anchors".to_string(),
        ));
    }
    let file = normalized_file(root, &args.file)?;
    if kind == AnchorKind::File {
        // The file anchor validates and hashes its own file; a broken
        // unrelated directory must not block it.
        db.add_file_anchor(memory_id, root, &file).await?;
    } else {
        let _ = index_repo(db, root, false).await?;
        let repo = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let repo_root = saispace_core::db::memory_anchors::root_key(&repo);
        let native_repo = saispace_core::db::memory_anchors::native_root(&repo_root);
        let lookup_file = native_repo
            .as_deref()
            .and_then(|repo| repo.join(&file).canonicalize().ok())
            .and_then(|target| {
                native_repo.as_deref().and_then(|repo| {
                    saispace_core::db::memory_anchors::relative_posix(repo, &target)
                })
            })
            .unwrap_or_else(|| file.clone());
        let Some(symbol_id) = db.symbol_id(&repo_root, &lookup_file, &args.symbol).await? else {
            return Err(CliError::Usage(format!(
                "symbol '{}' not found in {}; run `sai anchor index` first",
                args.symbol, file
            )));
        };
        if let Some(old_symbol) = args.replace.as_deref() {
            let old_file = match args.replace_file.as_deref() {
                Some(path) => {
                    normalized_file(root, path).or_else(|_| normalized_gone_file(root, path))?
                }
                None => file.clone(),
            };
            // A symlink alias stores its target path; check both local paths
            // before any cross-checkout fallback, or a same-named binding in
            // another checkout would be replaced.
            let old_lookup = native_repo
                .as_deref()
                .and_then(|repo| repo.join(&old_file).canonicalize().ok())
                .and_then(|target| {
                    native_repo.as_deref().and_then(|repo| {
                        saispace_core::db::memory_anchors::relative_posix(repo, &target)
                    })
                })
                .unwrap_or_else(|| old_file.clone());
            let mut old_id = db
                .symbol_id_local(memory_id, &repo_root, &old_file, old_symbol)
                .await?;
            if old_id.is_none() && old_lookup != old_file {
                // The alias resolves somewhere else now, so a binding at its
                // target is not the one the memory recorded: replacing it
                // would move the anchor to a file the memory never named.
                if db
                    .symbol_id_local(memory_id, &repo_root, &old_lookup, old_symbol)
                    .await?
                    .is_some()
                {
                    return Err(CliError::Usage(format!(
                        "old symbol '{old_symbol}' is not anchored in {old_file}; the path now \
                         resolves to {old_lookup}, so name the file the memory recorded"
                    )));
                }
            }
            if old_id.is_none() {
                let named = db
                    .symbol_id_anywhere(memory_id, &repo_root, &old_file, old_symbol)
                    .await?;
                let canonical = if old_lookup == old_file {
                    None
                } else {
                    db.symbol_id_anywhere(memory_id, &repo_root, &old_lookup, old_symbol)
                        .await?
                };
                old_id = match (named, canonical) {
                    (Some(a), Some(b)) if a != b => {
                        return Err(CliError::Usage(format!(
                            "old symbol '{old_symbol}' matches different bindings in two \
                             checkouts; run the replacement from the right one"
                        )));
                    }
                    (a, b) => a.or(b),
                };
            }
            if old_id.is_none() {
                let named = db.symbol_id_any(&repo_root, &old_file, old_symbol).await?;
                let canonical = if old_lookup == old_file {
                    None
                } else {
                    db.symbol_id_any(&repo_root, &old_lookup, old_symbol)
                        .await?
                };
                old_id = match (named, canonical) {
                    (Some(a), Some(b)) if a != b => {
                        return Err(CliError::Usage(format!(
                            "old symbol '{old_symbol}' matches different bindings in two \
                             checkouts; run the replacement from the right one"
                        )));
                    }
                    (a, b) => a.or(b),
                };
            }
            let Some(old_id) = old_id else {
                return Err(CliError::Usage(format!(
                    "old symbol '{old_symbol}' not found in {old_file}"
                )));
            };
            db.replace_symbol_anchor(memory_id, old_id, symbol_id, kind)
                .await?;
            out!(
                "replaced {} on {} with {} in {} ({})",
                short_id(memory_id),
                old_symbol,
                args.symbol,
                file,
                kind.as_str()
            );
            return Ok(());
        }
        db.add_symbol_anchor(memory_id, symbol_id, kind).await?;
    }
    out!(
        "anchored {} to {} ({})",
        short_id(memory_id),
        if kind == AnchorKind::File {
            &file
        } else {
            &args.symbol
        },
        kind.as_str()
    );
    Ok(())
}

fn normalized_file(root: &std::path::Path, file: &str) -> CliResult<String> {
    let path = std::path::Path::new(file);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    saispace_core::db::memory_anchors::relative_posix(root, &absolute)
        .ok_or_else(|| CliError::Usage(format!("{file} does not exist in {}", root.display())))
}

/// Checkout an anchor row belongs to, when it is still on disk.
fn anchor_checkout(row: &AnchorStatus) -> Option<std::path::PathBuf> {
    if row.repo_root.is_empty() {
        return None;
    }
    let repo = saispace_core::db::memory_anchors::native_root(&row.repo_root)?;
    repo.is_dir().then_some(repo)
}

/// Where the reported commit comes from: the symbol's own lines, or the whole
/// file when the range cannot be resolved against `HEAD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommitScope {
    Symbol,
    File,
}

impl CommitScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Symbol => "symbol",
            Self::File => "file",
        }
    }
}

fn git(root: &std::path::Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    // A partial clone must not fetch a missing tree just to explain an anchor.
    command.env("GIT_NO_LAZY_FETCH", "1");
    command
        .arg("-C")
        .arg(root)
        .arg("--literal-pathspecs")
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    for var in saispace_core::git_history::REPO_ENV_VARS {
        command.env_remove(var);
    }
    let output = command.output().ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    output
        .status
        .success()
        .then_some(stdout)
        .filter(|text| !text.is_empty())
}

/// Newest commit that touched the anchored symbol's lines. A range that no
/// longer exists in `HEAD` (the symbol was removed or rewritten) falls back to
/// the last commit that touched the file.
fn causing_commit(
    root: &std::path::Path,
    file: &str,
    span: Option<(i64, i64)>,
    revision: Option<&str>,
) -> Option<(String, CommitScope)> {
    if let Some((start, end)) = span {
        let range = format!("-L{start},{end}:{file}");
        let revision = revision.unwrap_or("HEAD");
        let commit = git(
            root,
            &[
                "log",
                "--format=%H",
                "--no-patch",
                "--max-count=1",
                revision,
                &range,
            ],
        )
        .and_then(|stdout| stdout.lines().next().map(str::to_string))
        .filter(|hash| !hash.is_empty());
        if let Some(commit) = commit {
            return Some((commit, CommitScope::Symbol));
        }
    }
    let commit = git(root, &["log", "-1", "--format=%H", "--", file])?;
    Some((commit, CommitScope::File))
}

fn print_file_anchors(anchors: &[MemoryAnchor], memory_id: uuid::Uuid) {
    if anchors.is_empty() {
        return;
    }
    out!("file | path | verdict");
    for anchor in anchors {
        out!(
            "{} | {} | {}",
            short_id(memory_id),
            anchor.file_path,
            anchor.state.as_str()
        );
    }
}

fn print_rows(rows: &[AnchorStatus], scopes: &[Option<CommitScope>], explain: bool) {
    out!("memory | symbol | verdict | reason");
    for (index, row) in rows.iter().enumerate() {
        out!(
            "{} | {} | {} | {}",
            short_id(row.memory_id),
            row.qualified_name,
            row.verdict,
            row.reason.as_deref().unwrap_or("-")
        );
        if explain {
            let scope = scopes
                .get(index)
                .copied()
                .flatten()
                .map_or_default(|scope| format!(" scope={}", scope.as_str()));
            out!(
                "  {}:{} anchor_hash={} current_hash={} reason={} commit={}{}",
                row.file_path,
                row.kind,
                row.anchor_hash,
                row.observed_hash,
                row.reason.as_deref().unwrap_or("-"),
                row.commit.as_deref().unwrap_or("-"),
                scope
            );
        }
    }
}
