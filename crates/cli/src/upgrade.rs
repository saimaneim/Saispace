//! `sai upgrade`: installs the latest GitHub release (`sai`, `saispace-mcp` and
//! the desktop app) next to the running `sai`, through the same checksummed
//! `install.sh` as a first install. Uses `curl`, so no HTTP stack is linked.

use crate::{CliError, CliResult};
use clap::Args;
use std::fmt::Write as _;
use std::io::{IsTerminal, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const REPO: &str = "saimaneim/saispace";
const RELEASE_BINARIES: [&str; 4] = ["sai", "saispace-mcp", "saispace", "saispace-desktop"];
const APP_BUNDLE: &str = "saispace.app";

#[derive(Args)]
pub struct UpgradeArgs {
    #[arg(long, help = "Only check whether a newer release exists")]
    check: bool,
}

struct Spinner {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    active: bool,
}

impl Spinner {
    fn start(label: &str) -> Self {
        if !std::io::stderr().is_terminal() {
            return Self {
                stop: Arc::new(AtomicBool::new(true)),
                handle: None,
                active: false,
            };
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let text = label.to_string();
        let spawned = thread::Builder::new()
            .name("sai-upgrade-spinner".to_string())
            .spawn(move || {
                const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
                let mut idx = 0usize;
                while !stop_flag.load(Ordering::Relaxed) {
                    let frame = FRAMES[idx % FRAMES.len()];
                    {
                        let mut err = std::io::stderr().lock();
                        let _ = write!(err, "\r\x1b[2K{frame} {text}...");
                        let _ = err.flush();
                    }
                    idx = idx.wrapping_add(1);
                    thread::sleep(Duration::from_millis(80));
                }
            });
        match spawned {
            Ok(handle) => Self {
                stop,
                handle: Some(handle),
                active: true,
            },
            Err(_) => Self {
                stop,
                handle: None,
                active: false,
            },
        }
    }

    fn finish(mut self) {
        self.clear();
    }

    fn clear(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        if self.active {
            self.active = false;
            let mut err = std::io::stderr().lock();
            let _ = write!(err, "\r\x1b[2K");
            let _ = err.flush();
        }
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        self.clear();
    }
}

fn latest_tag() -> CliResult<String> {
    // The releases page redirects to the tag and is not subject to the
    // unauthenticated API rate limit, which is easy to exhaust.
    if let Ok(tag) = latest_tag_from_redirect() {
        return Ok(tag);
    }
    latest_tag_from_api()
}

/// Discard target for curl: `/dev/null` does not exist on Windows.
const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

fn latest_tag_from_redirect() -> CliResult<String> {
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "5",
            "--max-time",
            "15",
            "-o",
            NULL_DEVICE,
            "-w",
            "%{url_effective}",
            &format!("https://github.com/{REPO}/releases/latest"),
        ])
        .output()
        .map_err(|e| CliError::Usage(format!("cannot run curl: {e}")))?;
    if !output.status.success() {
        return Err(CliError::Usage(
            "cannot reach the GitHub releases page".into(),
        ));
    }
    let url = String::from_utf8_lossy(&output.stdout);
    release_url_tag(&url)
        .ok_or_else(|| CliError::Usage("the GitHub releases page has no version".into()))
}

/// The tag at the end of `https://github.com/<REPO>/releases/tag/<tag>`.
///
/// The repository is pinned: a redirect that ends anywhere else is not
/// evidence about this project's latest release.
fn release_url_tag(url: &str) -> Option<String> {
    let url = url.trim().split(['?', '#']).next()?.trim_end_matches('/');
    let path = url.strip_prefix("https://github.com/")?;
    let (repo, tag) = path.rsplit_once("/releases/tag/")?;
    if !repo.eq_ignore_ascii_case(REPO) {
        return None;
    }
    let version = tag.strip_prefix('v')?;
    (!version.is_empty()
        && version
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.'))
    .then(|| tag.to_string())
}

fn latest_tag_from_api() -> CliResult<String> {
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "5",
            "--max-time",
            "15",
            "-H",
            "Accept: application/vnd.github+json",
            &format!("https://api.github.com/repos/{REPO}/releases/latest"),
        ])
        .output()
        .map_err(|e| CliError::Usage(format!("cannot run curl: {e}")))?;
    if !output.status.success() {
        return Err(CliError::Usage(
            "cannot find the latest version on GitHub".into(),
        ));
    }
    let release: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    release["tag_name"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| CliError::Usage("the GitHub response has no version".into()))
}

fn installed_version_token(version: &str) -> &str {
    version.split_whitespace().next().unwrap_or_default()
}

fn format_version_tag(version: &str) -> String {
    let token = installed_version_token(version);
    if token.is_empty() {
        "unknown".to_string()
    } else if token.starts_with('v') {
        token.to_string()
    } else {
        format!("v{token}")
    }
}

/// `v0.1.7` against `0.1.7 (abc12345)`.
fn is_current(tag: &str, version: &str) -> bool {
    tag.trim_start_matches('v') == installed_version_token(version)
}

/// `major.minor.patch` as numbers; a suffix such as `-rc.1` is ignored.
fn version_numbers(version: &str) -> Option<Vec<u64>> {
    installed_version_token(version)
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()?
        .split('.')
        .map(|part| part.parse().ok())
        .collect()
}

/// Whether the installed build is ahead of the latest release: "upgrading"
/// would install an older binary that cannot open a newer database.
fn is_ahead(tag: &str, version: &str) -> bool {
    match (version_numbers(version), version_numbers(tag)) {
        (Some(installed), Some(latest)) => installed > latest,
        _ => false,
    }
}

fn installed_binaries(bin_dir: &Path) -> Vec<&'static str> {
    RELEASE_BINARIES
        .into_iter()
        .filter(|name| {
            let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
            bin_dir.join(exe).is_file()
        })
        .collect()
}

/// Parts of a release that `install.sh` puts on this machine and that are gone:
/// the MCP server next to `sai` and, on macOS, the app bundle in any of
/// `app_dirs`. An empty `app_dirs` means the platform ships no bundle.
fn missing_components(bin_dir: &Path, app_dirs: &[PathBuf]) -> Vec<&'static str> {
    let mut missing = Vec::new();
    let mcp = format!("saispace-mcp{}", std::env::consts::EXE_SUFFIX);
    if !bin_dir.join(mcp).is_file() {
        missing.push("saispace-mcp");
    }
    if !app_dirs.is_empty() && !app_dirs.iter().any(|dir| dir.join(APP_BUNDLE).is_dir()) {
        missing.push(APP_BUNDLE);
    }
    missing
}

/// Where a macOS install may have put the app: `SAISPACE_APP_DIR`, the
/// `install.sh` default `~/Applications`, and `/Applications` (Homebrew cask).
fn macos_app_dirs() -> Vec<PathBuf> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let mut dirs = vec![PathBuf::from("/Applications")];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join("Applications"));
    }
    if let Some(custom) = std::env::var_os("SAISPACE_APP_DIR") {
        dirs.push(PathBuf::from(custom));
    }
    dirs
}

fn format_upgrade_summary(from: &str, to: &str, bin_dir: &Path, binaries: &[&str]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Upgraded saispace: {from} -> {to}");
    let _ = writeln!(out, "Location: {}", bin_dir.display());
    if !binaries.is_empty() {
        let _ = writeln!(out, "Binaries: {}", binaries.join(", "));
    }
    let _ = write!(
        out,
        "Next: run `sai doctor` to verify the database, index and agent connections."
    );
    out
}

fn install_dir() -> CliResult<PathBuf> {
    std::env::current_exe()?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| CliError::Usage("cannot tell where sai is installed".into()))
}

/// # Errors
///
/// Returns an error if the release cannot be looked up or installed.
pub fn run(args: &UpgradeArgs) -> CliResult<ExitCode> {
    let check_spinner = Spinner::start("Checking latest release");
    let tag_res = latest_tag();
    check_spinner.finish();
    let tag = tag_res?;

    let current = format_version_tag(crate::VERSION);
    let bin_dir = install_dir()?;
    if is_current(&tag, crate::VERSION) {
        return repair(&tag, &bin_dir, args.check);
    }
    if is_ahead(&tag, crate::VERSION) {
        crate::out!("{current} is newer than the latest release ({tag}): nothing to install.");
        return Ok(ExitCode::SUCCESS);
    }
    if args.check {
        crate::out!("Update available: {current} -> {tag}");
        crate::out!("Run `sai upgrade` to install it.");
        return Ok(ExitCode::SUCCESS);
    }
    if !install_release(&tag, &bin_dir, &format!("Upgrading {current} -> {tag}"))? {
        return Ok(ExitCode::FAILURE);
    }
    let binaries = installed_binaries(&bin_dir);
    crate::out!(
        "{}",
        format_upgrade_summary(&current, &tag, &bin_dir, &binaries)
    );
    Ok(ExitCode::SUCCESS)
}

/// The CLI is current: reinstall the same release only if a component is gone.
fn repair(tag: &str, bin_dir: &Path, check_only: bool) -> CliResult<ExitCode> {
    let missing = missing_components(bin_dir, &macos_app_dirs());
    if missing.is_empty() {
        crate::out!(
            "Already on the latest release ({tag}; installed: {}).",
            crate::VERSION
        );
        return Ok(ExitCode::SUCCESS);
    }
    let names = missing.join(", ");
    if check_only {
        crate::out!("On the latest release ({tag}), but missing: {names}.");
        crate::out!("Run `sai upgrade` to reinstall it.");
        return Ok(ExitCode::SUCCESS);
    }
    if !install_release(tag, bin_dir, &format!("Reinstalling {names} from {tag}"))? {
        return Ok(ExitCode::FAILURE);
    }
    let still_missing = missing_components(bin_dir, &macos_app_dirs());
    if !still_missing.is_empty() {
        eprintln!(
            "{tag} does not ship {} for this system.",
            still_missing.join(", ")
        );
        return Ok(ExitCode::FAILURE);
    }
    crate::out!("Repaired saispace {tag}: reinstalled {names}.");
    Ok(ExitCode::SUCCESS)
}

/// Runs the release's checksummed `install.sh` into `bin_dir`. Returns `false`
/// after printing its error when the script fails.
fn install_release(tag: &str, bin_dir: &Path, label: &str) -> CliResult<bool> {
    if cfg!(windows) {
        return Err(CliError::Usage(format!(
            "on Windows download {tag} from https://github.com/{REPO}/releases/latest"
        )));
    }
    let script = format!("https://github.com/{REPO}/releases/download/{tag}/install.sh");
    let install_spinner = Spinner::start(label);
    let output = Command::new("sh")
        .args([
            "-c",
            "set -e; f=$(mktemp); trap 'rm -f \"$f\"' EXIT; curl -fsSL --connect-timeout 5 --max-time 60 -o \"$f\" \"$0\"; sh \"$f\"",
            &script,
        ])
        .env("SAISPACE_VERSION", tag)
        .env("SAISPACE_BIN_DIR", bin_dir)
        .env("SAISPACE_QUIET", "1")
        .output();
    install_spinner.finish();
    let output = output?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if !stderr.is_empty() {
            eprintln!("{stderr}");
        }
        return Ok(false);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{
        APP_BUNDLE, format_upgrade_summary, format_version_tag, installed_binaries, is_ahead,
        is_current, missing_components, release_url_tag,
    };
    use std::fs;

    #[test]
    fn reads_the_tag_from_the_release_redirect() {
        assert_eq!(
            release_url_tag("https://github.com/saimaneim/saispace/releases/tag/v0.2.0"),
            Some("v0.2.0".to_string())
        );
        assert_eq!(
            release_url_tag("https://github.com/saimaneim/saispace/releases/tag/v0.2.0\n"),
            Some("v0.2.0".to_string())
        );
        assert_eq!(
            release_url_tag("https://github.com/saimaneim/saispace/releases/latest"),
            None
        );
        assert_eq!(release_url_tag(""), None);
        assert_eq!(
            release_url_tag("https://evil.example/saimaneim/saispace/releases/tag/v9.9.9"),
            None
        );
        assert_eq!(
            release_url_tag("https://github.com/other/repo/releases/tag/v0.2.0"),
            None
        );
        assert_eq!(
            release_url_tag("https://github.com/saimaneim/saispace/releases/tag/v0.2.0?x=1"),
            Some("v0.2.0".to_string())
        );
    }

    #[test]
    fn compares_tag_with_installed_version() {
        assert!(is_current("v0.1.7", "0.1.7 (abc12345)"));
        assert!(!is_current("v0.1.8", "0.1.7 (abc12345)"));
        assert!(is_ahead("v0.9.0", "0.10.0 (abc12345)"));
        assert!(!is_ahead("v0.10.0", "0.9.0 (abc12345)"));
        assert!(!is_ahead("v0.1.7", "0.1.7 (abc12345)"));
        assert_eq!(format_version_tag("0.1.7 (abc12345)"), "v0.1.7");
    }

    #[test]
    fn summary_lists_versions_directory_and_installed_binaries() {
        let dir = tempfile::tempdir().expect("tempdir");
        for bin in ["sai", "saispace-mcp"] {
            let name = format!("{bin}{}", std::env::consts::EXE_SUFFIX);
            fs::write(dir.path().join(name), "").expect("bin");
        }
        let bins = installed_binaries(dir.path());
        assert_eq!(bins, vec!["sai", "saispace-mcp"]);
        let msg = format_upgrade_summary("v0.1.5", "v0.1.6", dir.path(), &bins);
        assert!(msg.contains("Upgraded saispace: v0.1.5 -> v0.1.6"), "{msg}");
        assert!(msg.contains("Binaries: sai, saispace-mcp"), "{msg}");
        assert!(msg.contains("sai doctor"), "{msg}");
    }

    #[test]
    fn finds_missing_mcp_server_and_app_bundle() {
        let bin = tempfile::tempdir().expect("bin");
        let apps = tempfile::tempdir().expect("apps");
        let app_dirs = vec![apps.path().to_path_buf()];
        assert_eq!(
            missing_components(bin.path(), &app_dirs),
            vec!["saispace-mcp", APP_BUNDLE]
        );

        let mcp = format!("saispace-mcp{}", std::env::consts::EXE_SUFFIX);
        fs::write(bin.path().join(mcp), "").expect("mcp");
        assert_eq!(missing_components(bin.path(), &app_dirs), vec![APP_BUNDLE]);

        fs::create_dir(apps.path().join(APP_BUNDLE)).expect("app");
        assert_eq!(
            missing_components(bin.path(), &app_dirs),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn no_app_dirs_means_no_bundle_to_miss() {
        let bin = tempfile::tempdir().expect("bin");
        let mcp = format!("saispace-mcp{}", std::env::consts::EXE_SUFFIX);
        fs::write(bin.path().join(mcp), "").expect("mcp");
        assert_eq!(missing_components(bin.path(), &[]), Vec::<&str>::new());
    }
}
