//! `sai upgrade`: installs the latest GitHub release (`sai` and
//! `saispace-mcp`) next to the running `sai`, through the same checksummed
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
const RELEASE_BINARIES: [&str; 2] = ["sai", "saispace-mcp"];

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

fn has_mcp_server(bin_dir: &Path) -> bool {
    bin_dir
        .join(format!("saispace-mcp{}", std::env::consts::EXE_SUFFIX))
        .is_file()
}

fn format_upgrade_summary(from: &str, to: &str, bin_dir: &Path) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Upgraded saispace: {from} -> {to}");
    let _ = writeln!(out, "Location: {}", bin_dir.display());
    let _ = writeln!(out, "Binaries: {}", RELEASE_BINARIES.join(", "));
    let _ = write!(
        out,
        "Next: run `sai doctor`. It says which agents need `sai setup` to get what is new."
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
    crate::out!("{}", format_upgrade_summary(&current, &tag, &bin_dir));
    Ok(ExitCode::SUCCESS)
}

/// The CLI is current: reinstall the same release only if the MCP server is gone.
fn repair(tag: &str, bin_dir: &Path, check_only: bool) -> CliResult<ExitCode> {
    if has_mcp_server(bin_dir) {
        crate::out!(
            "Already on the latest release ({tag}; installed: {}).",
            crate::VERSION
        );
        return Ok(ExitCode::SUCCESS);
    }
    if check_only {
        crate::out!("On the latest release ({tag}), but missing: saispace-mcp.");
        crate::out!("Run `sai upgrade` to reinstall it.");
        return Ok(ExitCode::SUCCESS);
    }
    if !install_release(
        tag,
        bin_dir,
        &format!("Reinstalling saispace-mcp from {tag}"),
    )? {
        return Ok(ExitCode::FAILURE);
    }
    crate::out!("Repaired saispace {tag}: reinstalled saispace-mcp.");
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
        format_upgrade_summary, format_version_tag, has_mcp_server, is_ahead, is_current,
        release_url_tag,
    };
    use std::fs;
    use std::path::Path;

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
    fn summary_lists_versions_directory_and_binaries() {
        let msg = format_upgrade_summary("v0.1.5", "v0.1.6", Path::new("/opt/bin"));
        assert!(msg.contains("Upgraded saispace: v0.1.5 -> v0.1.6"), "{msg}");
        assert!(msg.contains("Location: /opt/bin"), "{msg}");
        assert!(msg.contains("Binaries: sai, saispace-mcp"), "{msg}");
        assert!(msg.contains("sai doctor"), "{msg}");
    }

    #[test]
    fn notices_a_missing_mcp_server() {
        let bin = tempfile::tempdir().expect("bin");
        assert!(!has_mcp_server(bin.path()));
        let mcp = format!("saispace-mcp{}", std::env::consts::EXE_SUFFIX);
        fs::write(bin.path().join(mcp), "").expect("mcp");
        assert!(has_mcp_server(bin.path()));
    }
}
