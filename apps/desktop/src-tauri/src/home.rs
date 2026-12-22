use std::path::PathBuf;

/// The user's folder: `HOME`, or `USERPROFILE` where Windows does not set it.
#[must_use]
pub fn home_dir() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .find(|home| home.is_absolute())
}
