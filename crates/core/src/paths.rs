use crate::error::{CoreError, CoreResult};
use std::path::{Component, Path, PathBuf};

/// # Errors
///
/// Returns an error if no explicit path is configured and the platform's data
/// folder cannot be resolved (no `APPDATA` on Windows, no `HOME` elsewhere).
pub fn default_db_path() -> CoreResult<PathBuf> {
    if let Some(value) = std::env::var_os("SAISPACE_DB_PATH").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(value));
    }
    Ok(data_dir()?.join("saispace.db"))
}

/// saispace's data folder for this platform. A database written by an older
/// build at `~/.local/share/saispace` keeps being used, so an upgrade never
/// starts from an empty one.
fn data_dir() -> CoreResult<PathBuf> {
    let home = || home_dir().ok_or_else(|| CoreError::Validation("HOME is not set".to_string()));
    let dir = if cfg!(windows) {
        match env_dir("APPDATA") {
            Some(appdata) => appdata.join("saispace"),
            None => home()?.join("AppData/Roaming/saispace"),
        }
    } else if cfg!(target_os = "macos") {
        home()?.join("Library/Application Support/saispace")
    } else {
        env_dir("XDG_DATA_HOME")
            .map_or_else(|| home().map(|h| h.join(".local/share")), Ok)?
            .join("saispace")
    };
    // A database from the old layout wins over an empty new folder, but an
    // unreadable one in the new folder is an error, not "absent".
    match std::fs::metadata(dir.join("saispace.db")) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Ok(home) = home() {
                let legacy = home.join(".local/share/saispace");
                if std::fs::metadata(legacy.join("saispace.db")).is_ok_and(|m| m.is_file()) {
                    return Ok(legacy);
                }
            }
        }
        Err(err) => {
            return Err(CoreError::Validation(format!(
                "cannot inspect {}: {err}",
                dir.join("saispace.db").display()
            )));
        }
    }
    Ok(dir)
}

/// The user's home folder: `HOME`, or `USERPROFILE` on Windows, where only
/// Unix-like shells set the first.
#[must_use]
pub fn home_dir() -> Option<PathBuf> {
    env_dir("HOME").or_else(|| cfg!(windows).then(|| env_dir("USERPROFILE")).flatten())
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[must_use]
pub fn kpi_events_path_for(db_path: &Path) -> PathBuf {
    db_path.with_file_name("kpi-events.jsonl")
}

#[must_use]
pub fn detect_agent_name(fallback: &str) -> String {
    let var = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    if let Some(name) = var("SAISPACE_AGENT_NAME") {
        return name.trim().to_string();
    }
    if var("CLAUDECODE").is_some() {
        return "claude".to_string();
    }
    if var("OPENCODE").is_some() || var("OPENCODE_BIN_PATH").is_some() {
        return "opencode".to_string();
    }
    if var("GEMINI_CLI").is_some() {
        return "gemini".to_string();
    }
    fallback.to_string()
}

/// Normalized key used to match project names written by different tools:
/// `"ONIX GESTORIA"`, `"onix-gestoria"` and `"onix_gestoria"` all map to `"onixgestoria"`.
#[must_use]
pub fn project_key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The directory that identifies the project containing `path`: the nearest
/// ancestor with a `.git` entry, or `path` itself when there is none.
#[must_use]
pub fn detect_project_root(path: &Path) -> PathBuf {
    path.ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(path)
        .to_path_buf()
}

/// Main checkout of a linked git worktree: its `.git` is a file pointing at
/// `<main>/.git/worktrees/<name>`. Submodules (`.git/modules/…`) are not
/// worktrees and return `None`.
fn main_checkout_of(worktree: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(worktree.join(".git")).ok()?;
    let gitdir = PathBuf::from(text.strip_prefix("gitdir:")?.trim());
    let gitdir = if gitdir.is_absolute() {
        gitdir
    } else {
        worktree.join(gitdir)
    };
    let worktrees = gitdir.parent()?;
    if worktrees.file_name()? != "worktrees" {
        return None;
    }
    let dot_git = worktrees.parent()?;
    if dot_git.file_name()? != ".git" {
        return None;
    }
    let main = dot_git.parent()?;
    // The `gitdir` may be relative and carry `..`; resolve it so the main
    // checkout compares cleanly with canonical project paths.
    Some(main.canonicalize().unwrap_or_else(|_| main.to_path_buf()))
}

/// `path` seen from the main checkout when it lives in a linked git worktree
/// (agents such as T3 Code or Codex work in throwaway worktrees), so a
/// worktree resolves to the project of its repository instead of a new one.
#[must_use]
pub fn canonical_project_path(path: &Path) -> PathBuf {
    let root = detect_project_root(path);
    match main_checkout_of(&root) {
        // Joining an empty rest would leave a trailing separator, and project
        // paths are matched as text.
        Some(main) => match path.strip_prefix(&root) {
            Ok(rest) if !rest.as_os_str().is_empty() => main.join(rest),
            _ => main,
        },
        None => path.to_path_buf(),
    }
}

/// Directories under `home` that hold runtime state, not projects: agent
/// scratchpads, caches and tool configuration. Registering them as projects
/// filled the sidebar with `repo`, `vps` and session folders.
const RUNTIME_DIRS: &[&str] = &[
    ".t3", ".claude", ".codex", ".cursor", ".gemini", ".config", ".cache", ".local", ".ssh",
];

/// Whether `root` may be registered automatically as a project. Rejects the
/// filesystem root, `home` and its ancestors, direct children of `home` (such
/// as `~/Dev`), the OS temp folder unless it holds a real repository, agent
/// runtime folders and anything under a `scratch`/`scratchpad` directory.
#[must_use]
pub fn is_auto_project_root(root: &Path, home: Option<&Path>) -> bool {
    // Callers may hand over a non-canonical path (a symlinked scratch folder,
    // a Windows short name); compare like with like.
    let canonical = root.canonicalize().ok();
    let root = canonical.as_deref().unwrap_or(root);
    if root.parent().is_none() {
        return false;
    }
    if root.components().any(
        |part| matches!(part, Component::Normal(name) if name == "scratch" || name == "scratchpad"),
    ) {
        return false;
    }
    if is_temp_path(root) && !has_git_repository(root) {
        return false;
    }
    let Some(home) = home else {
        return true;
    };
    // CLI paths arrive canonicalized; resolve a symlinked HOME so the prefix
    // checks below still see the same tree.
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    if home.starts_with(root) {
        return false;
    }
    let Ok(rest) = root.strip_prefix(&home) else {
        return true;
    };
    if let Some(Component::Normal(first)) = rest.components().next() {
        let first = first.to_string_lossy();
        if RUNTIME_DIRS.contains(&first.as_ref()) {
            return false;
        }
    }
    rest.components().count() >= 2
}

/// A real repository, not the empty `.git` folder some tools leave behind.
fn has_git_repository(root: &Path) -> bool {
    let dot = root.join(".git");
    dot.join("HEAD").is_file() || dot.is_file()
}

/// [`std::env::temp_dir`] in both its raw and canonical form: Windows reports
/// short names and symlinked temp dirs (macOS) differ once resolved.
fn is_temp_path(root: &Path) -> bool {
    let temp = std::env::temp_dir();
    root.starts_with(&temp)
        || temp
            .canonicalize()
            .is_ok_and(|canonical| root.starts_with(canonical))
}

/// File that pins a folder to a project: `project = "name"`. Written by
/// `sai init`; commit it so every clone resolves to the same project name.
pub const PROJECT_MARKER: &str = ".saispace.toml";

/// The nearest ancestor of `path` holding [`PROJECT_MARKER`], with the
/// project name it declares (the folder name when `project` is missing).
#[must_use]
pub fn find_project_marker(path: &Path) -> Option<(PathBuf, String)> {
    let dir = path
        .ancestors()
        .find(|d| d.join(PROJECT_MARKER).is_file())?;
    let text = std::fs::read_to_string(dir.join(PROJECT_MARKER)).ok()?;
    let declared = text
        .parse::<toml::Table>()
        .ok()
        .and_then(|t| t.get("project")?.as_str().map(str::trim).map(String::from))
        .filter(|n| !n.is_empty());
    let name = declared.or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()))?;
    Some((dir.to_path_buf(), name))
}

/// The file a shell would run for `program`, links not followed.
#[must_use]
pub fn find_on_path(program: &str) -> Option<PathBuf> {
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

#[cfg(test)]
mod tests {
    use super::is_auto_project_root;
    use std::path::Path;

    const HOME: &str = "/home/ana";

    #[test]
    fn accepts_projects_under_home_and_elsewhere() {
        assert!(is_auto_project_root(
            Path::new("/home/ana/Dev/app"),
            Some(Path::new(HOME))
        ));
        assert!(is_auto_project_root(
            Path::new("/home/ana/Dev/agency/client"),
            Some(Path::new(HOME))
        ));
        assert!(is_auto_project_root(
            Path::new("/srv/app"),
            Some(Path::new(HOME))
        ));
    }

    #[test]
    fn rejects_home_root_and_direct_children() {
        assert!(!is_auto_project_root(Path::new("/"), Some(Path::new(HOME))));
        assert!(!is_auto_project_root(
            Path::new("/home/ana"),
            Some(Path::new(HOME))
        ));
        assert!(!is_auto_project_root(
            Path::new("/home/ana/Dev"),
            Some(Path::new(HOME))
        ));
        assert!(!is_auto_project_root(
            Path::new("/home/ana/app"),
            Some(Path::new(HOME))
        ));
    }

    #[test]
    fn rejects_temp_and_agent_scratch_folders() {
        let temp = std::env::temp_dir();
        assert!(!is_auto_project_root(
            &temp.join("saispace-schema-compat"),
            Some(Path::new(HOME))
        ));
        assert!(!is_auto_project_root(
            Path::new("/home/ana/.t3/scratch/2026-12-01-teamwork"),
            Some(Path::new(HOME))
        ));
        assert!(!is_auto_project_root(
            Path::new("/home/ana/.claude/scratchpad/repo"),
            Some(Path::new(HOME))
        ));
        assert!(!is_auto_project_root(
            Path::new("/home/ana/Dev/app/scratch/repo"),
            Some(Path::new(HOME))
        ));
    }

    #[test]
    fn a_relative_worktree_gitdir_resolves_to_the_real_main_checkout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let main = dir.path().join("work/saispace");
        let worktree = dir.path().join("scratch/wt");
        std::fs::create_dir_all(main.join(".git/worktrees/wt")).expect("main");
        std::fs::create_dir_all(main.join("src")).expect("main src");
        std::fs::create_dir_all(worktree.join("src")).expect("worktree");
        std::fs::write(
            worktree.join(".git"),
            "gitdir: ../../work/saispace/.git/worktrees/wt\n",
        )
        .expect("gitdir");

        let resolved = super::canonical_project_path(&worktree.join("src"));
        assert_eq!(
            resolved,
            main.join("src").canonicalize().expect("canonical main")
        );
    }

    #[test]
    fn accepts_a_real_repository_under_temp() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("checkout");
        std::fs::create_dir_all(repo.join(".git")).expect("git dir");
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").expect("head");
        assert!(is_auto_project_root(&repo, None));
    }
}
