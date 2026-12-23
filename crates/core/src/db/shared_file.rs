//! Files inside a repository are written by anyone who can push to it, and
//! several processes can export at once: a write never follows a link planted
//! there, and a reader never sees half a file.

use crate::error::{CoreError, CoreResult};
use std::fs;
use std::io::Write as _;
use std::path::Path;
use uuid::Uuid;

fn failed(path: &Path) -> impl Fn(std::io::Error) -> CoreError + '_ {
    move |e| CoreError::Validation(format!("{}: {e}", path.display()))
}

/// Replaces `path` in one step. The temporary file has a name of its own and
/// must not exist, so neither a link nor another process can stand in its way.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> CoreResult<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", Uuid::now_v7().simple()));
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written.map_err(failed(path))
}

/// Creates `dir` below `root`, refusing a link on the way: it would take the
/// project's memories out of the project.
pub(crate) fn create_dir_inside(root: &Path, dir: &Path) -> CoreResult<()> {
    if let Ok(below) = dir.strip_prefix(root) {
        let mut current = root.to_path_buf();
        for part in below.components() {
            current.push(part);
            if fs::symlink_metadata(&current).is_ok_and(|meta| meta.is_symlink()) {
                return Err(CoreError::Validation(format!(
                    "{} is a link: replace it with a folder to share memories there",
                    current.display()
                )));
            }
        }
    }
    fs::create_dir_all(dir).map_err(failed(dir))
}
