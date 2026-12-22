//! `sai setup shell`: fixes in the environment a mistake that lessons do not
//! fix. zsh aborts the whole line when an unquoted glob matches nothing
//! (`grep --include=*.rs`), and agents write bash. A block in `.zshenv` turns
//! that off inside agent shells only; the user's own terminals keep it.

use crate::CliResult;
use crate::setup_plan::{Step, execute, pretty, print_dry_run};
use crate::setup_rules::{read_or_empty, with_marked_block};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

const START: &str = "# saispace:agent-shell:start (managed by `sai setup shell`)";
const END: &str = "# saispace:agent-shell:end";
const BLOCK: &str = r#"# Agents write bash: a glob with no match is passed on instead of aborting the line.
if [[ -n "${CLAUDECODE-}${OPENCODE-}${CODEX_SANDBOX-}${GEMINI_CLI-}" ]]; then
  setopt NO_NOMATCH
fi"#;

/// Files zsh reads first: `$ZDOTDIR/.zshenv` when a parent shell exported the
/// variable, `~/.zshenv` otherwise. Agents start both ways.
fn targets(home: &Path) -> Vec<PathBuf> {
    let mut files = vec![home.join(".zshenv")];
    if let Some(dir) = std::env::var_os("ZDOTDIR").filter(|dir| !dir.is_empty()) {
        let file = PathBuf::from(dir).join(".zshenv");
        if !files.contains(&file) {
            files.push(file);
        }
    }
    files
}

fn uses_zsh(home: &Path) -> bool {
    let login_shell = std::env::var_os("SHELL")
        .is_some_and(|shell| Path::new(&shell).file_name() == Some(OsStr::new("zsh")));
    login_shell || home.join(".zshrc").exists() || home.join(".zshenv").exists()
}

fn plan(files: &[PathBuf], uninstall: bool) -> CliResult<Vec<Step>> {
    let mut steps = Vec::new();
    for file in files {
        let current = read_or_empty(file)?;
        if uninstall && !current.contains(START) {
            continue;
        }
        let next = with_marked_block(&current, &[START], END, (!uninstall).then_some(BLOCK));
        if next == current {
            continue;
        }
        steps.push(if next.trim().is_empty() {
            Step::remove(file, "removes the agent shell block, the only thing in it")
        } else if uninstall {
            Step::write(file, next, "removes the agent shell block")
        } else {
            Step::write(file, next, "adds the agent shell block").with_backup_of(file)
        });
    }
    Ok(steps)
}

/// Whether this machine has the problem and lacks the fix.
pub(crate) fn is_worth_suggesting(home: &Path) -> bool {
    uses_zsh(home)
        && targets(home)
            .iter()
            .any(|file| read_or_empty(file).is_ok_and(|text| !text.contains(START)))
}

/// # Errors
///
/// Returns an error if a startup file cannot be read or written.
pub(crate) fn run(home: &Path, uninstall: bool, dry_run: bool) -> CliResult<()> {
    const NAME: &str = "Agent shell";
    if !uninstall && !uses_zsh(home) {
        crate::out!("{NAME}: nothing to fix, only zsh aborts on a glob with no match");
        return Ok(());
    }
    let steps = plan(&targets(home), uninstall)?;
    if dry_run {
        print_dry_run(NAME, &steps, home);
        return Ok(());
    }
    execute(&steps)?;
    if steps.is_empty() {
        let state = if uninstall {
            "was not installed"
        } else {
            "already up to date"
        };
        crate::out!("{NAME}: {state}");
    }
    let done = if uninstall {
        "removed from"
    } else {
        "added to"
    };
    for step in &steps {
        crate::out!("{NAME}: block {done} {}", pretty(&step.path, home));
    }
    Ok(())
}
