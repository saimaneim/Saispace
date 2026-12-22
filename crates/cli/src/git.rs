use crate::CliResult;
use std::path::Path;
use std::process::Command;

fn listed(root: &Path, args: &[&str]) -> CliResult<Option<Vec<String>>> {
    let output = Command::new("git").args(args).current_dir(root).output()?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(Some(
        output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect(),
    ))
}

/// Files changed since `HEAD` plus untracked ones, relative to `root`, or
/// `None` outside a Git repository. Names come NUL-separated: Git quotes the
/// ones with accents or spaces otherwise. Before the first commit every file
/// counts as changed.
pub fn changed_files(root: &Path) -> CliResult<Option<Vec<String>>> {
    let Some(mut files) = listed(root, &["ls-files", "-z", "--others", "--exclude-standard"])?
    else {
        return Ok(None);
    };
    let tracked = match listed(root, &["diff", "-z", "--name-only", "--relative", "HEAD"])? {
        Some(changed) => changed,
        None => listed(root, &["ls-files", "-z", "--cached"])?.unwrap_or_default(),
    };
    files.extend(tracked);
    Ok(Some(files))
}
