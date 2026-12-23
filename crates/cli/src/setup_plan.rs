//! The disk changes a `sai setup` command would make, computed once and then
//! either applied or, with `--dry-run`, only described.

use crate::{CliError, CliResult};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) enum Action {
    /// Writes the file atomically. `follow_links` writes through a symlink to
    /// its target; otherwise the link itself is replaced by a regular file.
    Write {
        content: String,
        follow_links: bool,
    },
    Remove,
    RemoveDir,
    /// Asks the agent's own command to change `path`, a file it keeps writing.
    Run {
        program: &'static str,
        args: Vec<String>,
    },
}

pub(crate) struct Step {
    pub path: PathBuf,
    pub action: Action,
    /// Copy of the current file made once, before the first change.
    pub backup: Option<PathBuf>,
    /// What changes inside the file, for the dry-run (`adds mcpServers.saispace`).
    pub detail: String,
}

impl Step {
    pub fn write(path: impl Into<PathBuf>, content: String, detail: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            action: Action::Write {
                content,
                follow_links: true,
            },
            backup: None,
            detail: detail.into(),
        }
    }

    pub fn remove(path: impl Into<PathBuf>, detail: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            action: Action::Remove,
            backup: None,
            detail: detail.into(),
        }
    }

    pub fn remove_dir(path: impl Into<PathBuf>, detail: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            action: Action::RemoveDir,
            backup: None,
            detail: detail.into(),
        }
    }

    pub fn run(path: impl Into<PathBuf>, program: &'static str, args: &[&str]) -> Self {
        Self {
            path: path.into(),
            action: Action::Run {
                program,
                args: args.iter().map(ToString::to_string).collect(),
            },
            backup: None,
            detail: String::new(),
        }
    }

    #[must_use]
    pub fn replacing_links(mut self) -> Self {
        if let Action::Write { follow_links, .. } = &mut self.action {
            *follow_links = false;
        }
        self
    }

    /// Backs `original` up to `<original>.bak` unless a backup already exists.
    #[must_use]
    pub fn with_backup_of(mut self, original: &Path) -> Self {
        self.backup = backup_path(original);
        self
    }
}

/// `<path>.bak` when `path` exists and has no backup yet.
fn backup_path(path: &Path) -> Option<PathBuf> {
    let backup = PathBuf::from(format!("{}.bak", path.display()));
    (path.exists() && !backup.exists()).then_some(backup)
}

fn not_found_ok(res: std::io::Result<()>) -> std::io::Result<()> {
    match res {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Applies the steps in order.
///
/// # Errors
///
/// Returns the first I/O error; earlier steps stay applied.
pub(crate) fn execute(steps: &[Step]) -> CliResult<()> {
    for step in steps {
        if let Some(backup) = &step.backup
            && !backup.exists()
        {
            fs::copy(&step.path, backup)?;
        }
        match &step.action {
            Action::Write {
                content,
                follow_links: true,
            } => write_atomic(&step.path, content)?,
            Action::Write {
                content,
                follow_links: false,
            } => {
                let is_link =
                    fs::symlink_metadata(&step.path).is_ok_and(|m| m.file_type().is_symlink());
                if is_link {
                    fs::remove_file(&step.path)?;
                }
                write_atomic_at(&step.path, content)?;
            }
            Action::Remove => not_found_ok(fs::remove_file(&step.path))?,
            Action::RemoveDir => not_found_ok(fs::remove_dir_all(&step.path))?,
            Action::Run { program, args } => run(program, args)?,
        }
    }
    Ok(())
}

fn run(program: &str, args: &[String]) -> CliResult<()> {
    let output = find_on_path(program)
        .map_or_else(|| Command::new(program), Command::new)
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    Err(CliError::Usage(format!(
        "`{program} {}` failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

/// The file a shell would run for `program`, links not followed.
#[must_use]
pub(crate) fn find_on_path(program: &str) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) {
        [".exe", ".cmd", ".bat"]
            .iter()
            .map(|extension| format!("{program}{extension}"))
            .collect()
    } else {
        vec![program.to_string()]
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|dir| {
            names
                .iter()
                .map(move |name| dir.join(name))
                .collect::<Vec<_>>()
        })
        .find(|file| file.is_file())
}

/// Replaces `path` through a temporary sibling so a failed write never
/// leaves it truncated. A symlink is written through to its target.
pub(crate) fn write_atomic(path: &Path, content: &str) -> CliResult<()> {
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    write_atomic_at(&real, content)
}

fn write_atomic_at(path: &Path, content: &str) -> CliResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| CliError::Usage(format!("path without a directory: {}", path.display())))?;
    fs::create_dir_all(parent)?;
    // Random name, created exclusively with owner-only access (no clobbering
    // or reading through a pre-planted path).
    let mut tmp = tempfile::Builder::new()
        .prefix(".saispace-setup.")
        .tempfile_in(parent)?;
    tmp.write_all(content.as_bytes())?;
    tmp.as_file().sync_all()?;
    match fs::metadata(path) {
        Ok(meta) => tmp.as_file().set_permissions(meta.permissions())?,
        Err(_) => set_new_file_mode(tmp.as_file())?,
    }
    tmp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

/// A new config file is readable like one made with `fs::write`, not
/// owner-only as the temporary file starts.
#[cfg(unix)]
fn set_new_file_mode(file: &fs::File) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    file.set_permissions(fs::Permissions::from_mode(0o644))
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)] // Same signature as the Unix implementation.
fn set_new_file_mode(_: &fs::File) -> std::io::Result<()> {
    Ok(())
}

/// `path` with `home` shown as `~`, also when one side is canonical and the
/// other is not (macOS `/var` is `/private/var`).
#[must_use]
pub(crate) fn pretty(path: &Path, home: &Path) -> String {
    if home.as_os_str().is_empty() {
        return path.display().to_string();
    }
    let canonical_home = fs::canonicalize(home).ok();
    let rest = path
        .strip_prefix(home)
        .ok()
        .or_else(|| path.strip_prefix(canonical_home.as_deref()?).ok());
    match rest {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

fn missing_dir(path: &Path) -> Option<&Path> {
    let mut missing = None;
    let mut dir = path.parent();
    while let Some(d) = dir {
        if d.as_os_str().is_empty() || d.exists() {
            break;
        }
        missing = Some(d);
        dir = d.parent();
    }
    missing
}

/// One line per change, without touching the disk.
#[must_use]
pub(crate) fn describe(steps: &[Step], home: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    for step in steps {
        let path = pretty(&step.path, home);
        let detail = if step.detail.is_empty() {
            String::new()
        } else {
            format!(": {}", step.detail)
        };
        lines.push(match step.action {
            Action::Write { .. } if fs::symlink_metadata(&step.path).is_ok() => {
                format!("modifies {path}{detail}")
            }
            Action::Write { .. } => match missing_dir(&step.path) {
                Some(dir) => format!(
                    "creates {path}{detail} (and the folder {})",
                    pretty(dir, home)
                ),
                None => format!("creates {path}{detail}"),
            },
            Action::Run { program, ref args } => format!("runs `{program} {}`", args.join(" ")),
            Action::Remove => format!("deletes {path}{detail}"),
            Action::RemoveDir => format!("deletes the folder {path}{detail}"),
        });
        if let Some(backup) = &step.backup {
            lines.push(format!("backup at {}", pretty(backup, home)));
        }
    }
    lines
}

/// Prints the dry-run for `name`.
pub(crate) fn print_dry_run(name: &str, steps: &[Step], home: &Path) {
    if steps.is_empty() {
        crate::out!("{name}: nothing to change");
        return;
    }
    crate::out!("{name}:");
    for line in describe(steps, home) {
        crate::out!("  {line}");
    }
}
