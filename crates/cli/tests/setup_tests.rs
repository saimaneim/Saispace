use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const AGENTS: &[&str] = &[
    "opencode",
    "claude",
    "rules",
    "cursor",
    "hermes",
    "vscode",
    "codex",
    "gemini-cli",
    "antigravity",
];

/// A fake `HOME` with every agent installed and some user config of its own.
struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let home = Self {
            dir: tempfile::tempdir().expect("tempdir"),
        };
        for dir in [".cursor", ".codex", ".claude", ".config/opencode", ".kiro"] {
            fs::create_dir_all(home.path().join(dir)).expect("mkdir");
        }
        let json = "{\n  \"mcpServers\": {\n    \"otro\": {\n      \"command\": \"x\"\n    }\n  },\n  \"theme\": \"dark\"\n}\n";
        home.write(".cursor/mcp.json", json);
        home.write(
            ".hermes/config.yaml",
            "model: hermes-4\nplugins:\n  enabled:\n    - google\n  disabled: []\n",
        );
        home.write(".gemini/config/mcp_config.json", json);
        home.write(".codex/config.toml", "model = \"o3\"\n");
        home.write(".codex/AGENTS.md", "Mis reglas de Codex\n");
        home.write(
            ".claude/settings.json",
            "{\n  \"theme\": \"dark\",\n  \"hooks\": {\n    \"PreToolUse\": [\n      {\n        \"hooks\": [\n          {\n            \"command\": \"custom-guard\",\n            \"type\": \"command\"\n          }\n        ]\n      }\n    ]\n  }\n}\n",
        );
        home.write(".claude/CLAUDE.md", "    código sangrado\n");
        home.write(".config/saispace/rules.md", "- responde corto\n");
        home
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.path().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }

    fn sai(&self, args: &[&str]) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_sai"))
            .args(args)
            .current_dir(self.path())
            .env("HOME", self.path())
            .env("XDG_CONFIG_HOME", self.path().join(".config"))
            .env("APPDATA", self.path().join("AppData/Roaming"))
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("HERMES_HOME")
            .env("SAISPACE_DB_PATH", self.path().join("db/s.db"))
            .output()
            .expect("run sai");
        assert!(
            out.status.success(),
            "sai {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    /// Every entry under `HOME` (dirs, files and links) with its content.
    fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).expect("read_dir") {
                let path = entry.expect("entry").path();
                let rel = path.strip_prefix(root).expect("rel").to_path_buf();
                let meta = fs::symlink_metadata(&path).expect("meta");
                if meta.is_dir() {
                    out.insert(rel, b"<dir>".to_vec());
                    walk(root, &path, out);
                } else if meta.file_type().is_symlink() {
                    let target = fs::read_link(&path).expect("link");
                    out.insert(rel, target.to_string_lossy().as_bytes().to_vec());
                } else {
                    out.insert(rel, fs::read(&path).expect("read"));
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(self.path(), self.path(), &mut out);
        out
    }

    /// Regular files only, without the backups a real install leaves.
    fn user_files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        self.snapshot()
            .into_iter()
            .filter(|(path, content)| {
                content != b"<dir>" && path.extension().is_none_or(|ext| ext != "bak")
            })
            .collect()
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn dry_run_touches_nothing_for_install_or_uninstall() {
    let home = Home::new();
    let before = home.snapshot();
    for agent in AGENTS {
        let install = stdout(&home.sai(&["setup", agent, "--dry-run"]));
        assert!(!install.trim().is_empty(), "{agent}: dry-run says nothing");
        home.sai(&["setup", agent, "--dry-run", "--uninstall"]);
        assert_eq!(home.snapshot(), before, "{agent}: dry-run changed the disk");
    }

    // Also once everything is installed, so uninstall has work to describe.
    for agent in AGENTS {
        home.sai(&["setup", agent]);
    }
    let installed = home.snapshot();
    for agent in AGENTS {
        let out = stdout(&home.sai(&["setup", agent, "--uninstall", "--dry-run"]));
        assert!(!out.contains("nothing to change"), "{agent}: {out}");
        assert_eq!(
            home.snapshot(),
            installed,
            "{agent}: dry-run changed the disk"
        );
    }
}

#[test]
fn dry_run_names_files_keys_and_backups() {
    let home = Home::new();
    let cursor = stdout(&home.sai(&["setup", "cursor", "--dry-run"])).replace('\\', "/");
    assert!(
        cursor.contains("modifies ~/.cursor/mcp.json: adds mcpServers.saispace"),
        "{cursor}"
    );
    assert!(
        cursor.contains("backup at ~/.cursor/mcp.json.bak"),
        "{cursor}"
    );

    let claude = stdout(&home.sai(&["setup", "claude", "--dry-run"])).replace('\\', "/");
    assert!(
        claude.contains("~/.claude/settings.json: adds hooks SessionStart"),
        "{claude}"
    );

    let rules = stdout(&home.sai(&["setup", "rules", "--dry-run"])).replace('\\', "/");
    assert!(
        rules.contains("creates ~/.config/opencode/AGENTS.md: adds the saispace rules block"),
        "{rules}"
    );
    assert!(
        rules.contains("creates ~/.kiro/steering/saispace-rules.md: adds the saispace rules block (and the folder ~/.kiro/steering)"),
        "{rules}"
    );

    let opencode = stdout(&home.sai(&["setup", "opencode", "--dry-run"])).replace('\\', "/");
    assert!(
        opencode.contains("creates ~/.config/opencode/plugins/saispace.ts"),
        "{opencode}"
    );

    home.sai(&["setup", "cursor"]);
    let again = stdout(&home.sai(&["setup", "cursor", "--dry-run"])).replace('\\', "/");
    assert!(again.contains("Cursor: nothing to change"), "{again}");
    let remove =
        stdout(&home.sai(&["setup", "cursor", "--uninstall", "--dry-run"])).replace('\\', "/");
    assert!(remove.contains("removes mcpServers.saispace"), "{remove}");
    assert!(
        !remove.contains("backup at"),
        "backup already made: {remove}"
    );
}

#[test]
fn install_then_uninstall_restores_the_original_files() {
    let home = Home::new();
    let before = home.user_files();
    for agent in AGENTS {
        home.sai(&["setup", agent]);
    }
    assert_ne!(home.user_files(), before, "install changed nothing");
    for agent in AGENTS {
        home.sai(&["setup", agent, "--uninstall"]);
    }
    let after = home.user_files();
    for (path, content) in &before {
        assert_eq!(
            after
                .get(path)
                .map(|c| String::from_utf8_lossy(c).into_owned()),
            Some(String::from_utf8_lossy(content).into_owned()),
            "{} not restored",
            path.display()
        );
    }
    let extra: Vec<_> = after.keys().filter(|p| !before.contains_key(*p)).collect();
    assert!(extra.is_empty(), "left behind: {extra:?}");
}

#[test]
fn hermes_gets_the_mcp_server_the_plugin_and_its_switch() {
    let home = Home::new();
    home.sai(&["setup", "hermes"]);
    let config = fs::read_to_string(home.path().join(".hermes/config.yaml")).expect("config");
    assert!(config.contains("mcp_servers:\n  saispace:"), "{config}");
    assert!(config.contains("    - saispace\n    - google"), "{config}");
    let plugin = home.path().join(".hermes/plugins/saispace");
    assert!(plugin.join("plugin.yaml").is_file());
    let module = fs::read_to_string(plugin.join("__init__.py")).expect("module");
    assert!(module.contains("def register(ctx"), "{module}");

    home.sai(&["setup", "hermes", "--uninstall"]);
    assert!(!plugin.exists(), "plugin removed");
    let config = fs::read_to_string(home.path().join(".hermes/config.yaml")).expect("config");
    assert!(!config.contains("saispace"), "{config}");
}
