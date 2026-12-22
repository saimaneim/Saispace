use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Sandbox {
    root: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(root.path().join("home")).expect("mkdir home");
        Self { root }
    }

    fn home(&self) -> PathBuf {
        self.root.path().join("home")
    }

    fn zshenv(&self) -> PathBuf {
        self.home().join(".zshenv")
    }

    fn command(&self, args: &[&str], shell: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sai"));
        command
            .args(args)
            .env("HOME", self.home())
            .env("SHELL", shell)
            .env("NO_COLOR", "1")
            .env_remove("ZDOTDIR")
            .env("SAISPACE_DB_PATH", self.root.path().join("db/s.db"));
        command
    }

    fn setup(&self, extra: &[&str]) -> String {
        let args: Vec<&str> = ["setup", "shell"]
            .into_iter()
            .chain(extra.iter().copied())
            .collect();
        stdout(&self.command(&args, "/usr/bin/zsh").output().expect("run"))
    }
}

fn stdout(out: &Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn the_block_is_added_once_and_removed_to_the_original_bytes() {
    let sb = Sandbox::new();
    let original = "export EDITOR=vi\n";
    fs::write(sb.zshenv(), original).expect("write");

    assert!(sb.setup(&["--dry-run"]).contains("~/.zshenv"));
    assert_eq!(fs::read_to_string(sb.zshenv()).expect("read"), original);

    assert!(sb.setup(&[]).contains("added to ~/.zshenv"));
    let installed = fs::read_to_string(sb.zshenv()).expect("read");
    assert!(installed.contains("setopt NO_NOMATCH"), "{installed}");
    assert!(installed.ends_with(original), "{installed}");
    assert!(sb.setup(&[]).contains("already up to date"));
    assert_eq!(fs::read_to_string(sb.zshenv()).expect("read"), installed);

    assert!(sb.setup(&["--uninstall"]).contains("removed from"));
    assert_eq!(fs::read_to_string(sb.zshenv()).expect("read"), original);
    assert!(sb.setup(&["--uninstall"]).contains("was not installed"));
}

#[test]
fn a_file_made_for_the_block_goes_away_with_it() {
    let sb = Sandbox::new();
    sb.setup(&[]);
    assert!(sb.zshenv().exists());
    sb.setup(&["--uninstall"]);
    assert!(!sb.zshenv().exists());
}

#[test]
fn an_exported_zdotdir_gets_the_block_too() {
    let sb = Sandbox::new();
    let dotdir = sb.root.path().join("zdot");
    let out = sb
        .command(&["setup", "shell"], "/usr/bin/zsh")
        .env("ZDOTDIR", &dotdir)
        .output()
        .expect("run");
    stdout(&out);
    assert!(sb.zshenv().exists() && dotdir.join(".zshenv").exists());
}

#[test]
fn other_shells_are_left_alone() {
    let sb = Sandbox::new();
    let out = sb
        .command(&["setup", "shell"], "/bin/bash")
        .output()
        .expect("run");
    assert!(stdout(&out).contains("nothing to fix"));
    assert!(!sb.zshenv().exists());
}

/// The point of the block, on machines that have zsh.
#[test]
fn an_agents_line_survives_a_glob_with_no_match() {
    if Command::new("zsh").arg("--version").output().is_err() {
        return;
    }
    let sb = Sandbox::new();
    sb.setup(&[]);
    let run = |agent: bool| {
        let mut zsh = Command::new("zsh");
        zsh.args(["-c", "echo --include=*.nothing; echo end"])
            .current_dir(sb.home())
            .env("HOME", sb.home())
            .env_remove("ZDOTDIR");
        for marker in ["CLAUDECODE", "OPENCODE", "CODEX_SANDBOX", "GEMINI_CLI"] {
            zsh.env_remove(marker);
        }
        if agent {
            zsh.env("CLAUDECODE", "1");
        }
        let out = zsh.output().expect("zsh");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert_eq!(run(true), "--include=*.nothing\nend\n");
    assert!(
        !run(false).contains("--include"),
        "the user's own shell keeps zsh's default"
    );
}
