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

#[cfg(unix)]
const FAKE_CLAUDE: &str = r#"#!/bin/sh
echo "$@" >> "$HOME/claude.log"
case "$2" in
  add) echo "{\"mcpServers\":{\"saispace\":{\"command\":\"$7\"}}}" > "$HOME/.claude.json" ;;
  remove) echo "{}" > "$HOME/.claude.json" ;;
esac
"#;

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
        let out = self.run(Path::new(env!("CARGO_BIN_EXE_sai")), args);
        assert!(
            out.status.success(),
            "sai {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn run(&self, sai: &Path, args: &[&str]) -> Output {
        Command::new(sai)
            .args(args)
            .current_dir(self.path())
            .env("HOME", self.path())
            .env("XDG_CONFIG_HOME", self.path().join(".config"))
            .env("APPDATA", self.path().join("AppData/Roaming"))
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("HERMES_HOME")
            .env("SAISPACE_DB_PATH", self.path().join("db/s.db"))
            // Never the agents of this machine: only the ones a test adds.
            .env("PATH", self.path().join("bin"))
            .output()
            .expect("run sai")
    }

    /// A `claude` that only knows the two commands sai asks it for.
    #[cfg(unix)]
    fn with_claude(self) -> Self {
        self.program("bin/claude", FAKE_CLAUDE);
        self
    }

    #[cfg(unix)]
    fn program(&self, rel: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        self.write(rel, script);
        let mode = fs::Permissions::from_mode(0o755);
        fs::set_permissions(self.path().join(rel), mode).expect("chmod");
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path().join(rel)).unwrap_or_default()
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

#[cfg(unix)]
fn count(text: &str, needle: &str) -> usize {
    text.matches(needle).count()
}

#[test]
#[cfg(unix)]
fn one_command_gives_every_agent_its_hooks_and_its_server() {
    let home = Home::new().with_claude();
    let out = stdout(&home.sai(&["setup"]));
    for label in ["Claude Code", "OpenCode", "Cursor", "Codex", "Hermes"] {
        assert!(
            out.contains(&format!("{label}: connected")),
            "{label}: {out}"
        );
    }
    assert!(!out.contains("Qwen Code"), "not installed here: {out}");
    for (hooks, server) in [
        (".claude/settings.json", ".claude.json"),
        (".cursor/hooks.json", ".cursor/mcp.json"),
        (".codex/hooks.json", ".codex/config.toml"),
        (".gemini/settings.json", ".gemini/settings.json"),
        (
            ".gemini/config/hooks.json",
            ".gemini/config/mcp_config.json",
        ),
        (
            ".config/opencode/plugins/saispace.ts",
            ".config/opencode/opencode.json",
        ),
    ] {
        assert!(
            home.read(hooks).contains("saispace") || home.read(hooks).contains("sai memory"),
            "{hooks}"
        );
        assert!(home.read(server).contains("saispace-mcp"), "{server}");
    }
    assert!(home.read(".cursor/mcp.json").contains("otro"));

    let installed = home.snapshot();
    let again = stdout(&home.sai(&["setup"]));
    assert!(again.contains("Claude Code: already set up"), "{again}");
    assert_eq!(
        home.snapshot(),
        installed,
        "nothing changes the second time"
    );

    home.sai(&["setup", "--uninstall"]);
    for file in [
        ".claude/settings.json",
        ".claude.json",
        ".cursor/mcp.json",
        ".codex/config.toml",
        ".gemini/settings.json",
        ".config/opencode/opencode.json",
    ] {
        let text = home.read(file);
        assert!(
            !text.contains("sai memory") && !text.contains("saispace"),
            "{file}: {text}"
        );
    }
    assert!(home.read(".cursor/mcp.json").contains("otro"));
}

#[test]
#[cfg(unix)]
fn mcp_only_leaves_the_hooks_out_and_in_place() {
    let hooks = [
        ".cursor/hooks.json",
        ".codex/hooks.json",
        ".gemini/config/hooks.json",
        ".gemini/settings.json",
        ".claude/settings.json",
        ".config/opencode/plugins/saispace.ts",
        ".hermes/plugins/saispace/plugin.yaml",
    ];
    let ours = |home: &Home| {
        hooks
            .into_iter()
            .filter(|file| {
                let text = home.read(file);
                text.contains("sai memory") || text.contains("saispace:") || text.contains("plugin")
            })
            .count()
    };
    let home = Home::new().with_claude();
    home.sai(&["setup", "--mcp-only"]);
    assert_eq!(ours(&home), 0, "no hooks: {:?}", home.snapshot().keys());
    for server in [
        ".claude.json",
        ".cursor/mcp.json",
        ".codex/config.toml",
        ".hermes/config.yaml",
        ".config/opencode/opencode.json",
    ] {
        assert!(home.read(server).contains("saispace-mcp"), "{server}");
    }

    home.sai(&["setup", "codex"]);
    home.sai(&["setup", "codex", "--mcp-only", "--uninstall"]);
    assert!(!home.read(".codex/config.toml").contains("saispace"));
    assert!(home.read(".codex/hooks.json").contains("sai memory"));
}

/// An upgrade replaces the programs, not the hooks that an earlier version
/// wrote in the settings of each agent.
#[test]
#[cfg(unix)]
fn doctor_names_the_agents_whose_hooks_are_of_an_earlier_version() {
    let home = Home::new().with_claude();
    let doctor = || home.run(Path::new(env!("CARGO_BIN_EXE_sai")), &["doctor"]);
    assert!(
        !stdout(&doctor()).contains("earlier version"),
        "nothing is connected yet"
    );
    home.sai(&["setup"]);
    let current = home.read(".claude/settings.json");
    assert!(doctor().status.success(), "{}", stdout(&doctor()));

    let earlier = current.replace("Bash|Read|Edit|Write|MultiEdit|NotebookEdit", "Bash");
    assert_ne!(earlier, current);
    home.write(".claude/settings.json", &earlier);
    let report = doctor();
    let text = stdout(&report);
    assert!(
        text.contains("Claude Code hooks: of an earlier version"),
        "{text}"
    );
    assert!(text.contains("run sai setup claude"), "{text}");
    assert!(!text.contains("Codex hooks"), "{text}");
    assert!(!report.status.success(), "the guards on files are off");

    home.sai(&["setup", "claude"]);
    assert_eq!(home.read(".claude/settings.json"), current);
    assert!(doctor().status.success());
}

#[test]
#[cfg(unix)]
fn the_claude_plugin_replaces_the_hooks_and_the_server() {
    let home = Home::new().with_claude();
    home.sai(&["setup", "claude"]);
    let settings = home.read(".claude/settings.json");
    assert_eq!(count(&settings, "sai memory context"), 1);
    let with_plugin = |on: bool| {
        let mut settings: serde_json::Value =
            serde_json::from_str(&home.read(".claude/settings.json")).expect("settings");
        settings["enabledPlugins"] = serde_json::json!({ "saispace@saispace": on });
        home.write(".claude/settings.json", &settings.to_string());
    };

    with_plugin(true);
    let doctor = home.run(Path::new(env!("CARGO_BIN_EXE_sai")), &["doctor"]);
    assert!(stdout(&doctor).contains("both add the memory"));
    let out = stdout(&home.sai(&["setup", "claude"]));
    assert!(out.contains("plugin is on"), "{out}");
    assert_eq!(count(&home.read(".claude/settings.json"), "sai memory"), 0);
    assert!(home.read(".claude/settings.json").contains("custom-guard"));
    assert!(!home.read(".claude.json").contains("saispace"));
    home.sai(&["doctor"]);

    with_plugin(false);
    home.sai(&["setup", "claude"]);
    let settings = home.read(".claude/settings.json");
    assert_eq!(count(&settings, "sai memory context"), 1);
    assert!(home.read(".claude.json").contains("saispace-mcp"));
}

#[test]
#[cfg(unix)]
fn a_claude_server_that_starts_is_left_alone_and_a_broken_one_is_replaced() {
    let home = Home::new().with_claude();
    home.write("bin/saispace-mcp", "");
    let mine = r#"{"mcpServers":{"saispace":{"command":"saispace-mcp"}}}"#;
    home.write(".claude.json", mine);
    home.sai(&["setup", "claude"]);
    assert_eq!(home.read(".claude.json"), mine);
    assert_eq!(home.read("claude.log"), "", "claude was not asked");

    home.write(
        ".claude.json",
        r#"{"mcpServers":{"saispace":{"command":"/gone/saispace-mcp"}}}"#,
    );
    home.sai(&["setup", "claude"]);
    assert!(!home.read(".claude.json").contains("/gone/"));
}

#[test]
fn without_the_claude_command_the_hooks_go_in_and_the_rest_is_explained() {
    let home = Home::new();
    let out = stdout(&home.sai(&["setup", "claude"]));
    assert!(out.contains("mcp add --scope user saispace --"), "{out}");
    assert!(
        home.read(".claude/settings.json")
            .contains("sai memory context")
    );
}

#[test]
#[cfg(unix)]
fn an_opencode_too_old_for_the_plugin_is_said_so() {
    let home = Home::new();
    for (version, is_old) in [
        ("1.19.6", true),
        ("opencode v2.3.9", true),
        ("opencode v2.4.0", false),
        ("3.0.0", false),
        ("local", false),
    ] {
        home.program("bin/opencode", &format!("#!/bin/sh\necho '{version}'\n"));
        let out = stdout(&home.sai(&["setup", "opencode"]));
        assert_eq!(
            out.contains("need OpenCode 2.4"),
            is_old,
            "{version}: {out}"
        );
    }
}

#[test]
fn an_agent_with_a_broken_config_does_not_stop_the_others() {
    let home = Home::new();
    home.write(".cursor/mcp.json", "{ broken");
    let out = home.run(Path::new(env!("CARGO_BIN_EXE_sai")), &["setup"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Cursor: "));
    assert_eq!(home.read(".cursor/mcp.json"), "{ broken");
    assert!(home.read(".codex/config.toml").contains("saispace"));
}

#[test]
fn opencode_keeps_the_shape_of_its_version() {
    let home = Home::new();
    let file = ".config/opencode/opencode.jsonc";
    let parsed = || -> serde_json::Value {
        serde_json::from_str(&home.read(file)).expect("opencode config")
    };
    home.write(
        file,
        "{ // v1\n \"mcp\": { \"otro\": { \"type\": \"local\" } } }",
    );
    home.sai(&["setup", "opencode"]);
    assert_eq!(parsed()["mcp"]["saispace"]["type"], "local");
    assert!(home.read(&format!("{file}.bak")).contains("// v1"));

    home.write(file, r#"{"mcp":{"servers":{"otro":{"type":"local"}}}}"#);
    home.sai(&["setup", "opencode"]);
    assert_eq!(parsed()["mcp"]["servers"]["saispace"]["type"], "local");
    home.sai(&["setup", "opencode", "--uninstall"]);
    assert!(parsed()["mcp"]["servers"].get("saispace").is_none());
    assert_eq!(parsed()["mcp"]["servers"]["otro"]["type"], "local");
}

/// Homebrew links `bin/sai` to a folder named after the version, which the
/// next upgrade deletes.
#[test]
#[cfg(unix)]
fn a_package_managers_link_is_registered_instead_of_its_versioned_folder() {
    let home = Home::new();
    let cellar = home.path().join("Cellar/saispace/1.0.0/bin");
    fs::create_dir_all(&cellar).expect("mkdir");
    fs::create_dir_all(home.path().join("bin")).expect("mkdir");
    // Not `fs::copy`: a test that forks meanwhile would hold the new program
    // open for writing, and Linux refuses to run it (ETXTBSY).
    let copied = Command::new("cp")
        .arg(env!("CARGO_BIN_EXE_sai"))
        .arg(cellar.join("sai"))
        .status();
    assert!(copied.expect("copy sai").success());
    fs::write(cellar.join("saispace-mcp"), "").expect("server");
    for name in ["sai", "saispace-mcp"] {
        let link = home.path().join("bin").join(name);
        std::os::unix::fs::symlink(cellar.join(name), link).expect("link");
    }
    let out = home.run(&home.path().join("bin/sai"), &["setup", "cursor"]);
    assert!(out.status.success());
    let config = home.read(".cursor/mcp.json");
    assert!(
        config.contains("bin/saispace-mcp") && !config.contains("Cellar"),
        "{config}"
    );
}

/// Windows agents hand a hook to `PowerShell` or `cmd`, and only Git Bash sets
/// `HOME` there.
#[test]
#[cfg(windows)]
fn windows_shells_run_the_installed_hooks_without_a_home_variable() {
    use std::io::Write as _;
    use std::process::Stdio;
    let user = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(user.path().join(".gemini")).expect("mkdir");
    let sai = Path::new(env!("CARGO_BIN_EXE_sai"));
    let mut path = vec![sai.parent().expect("bin dir").to_path_buf()];
    path.extend(std::env::split_paths(
        &std::env::var_os("PATH").expect("PATH"),
    ));
    let path = std::env::join_paths(path).expect("PATH");
    let command = |program: &Path| {
        let mut command = Command::new(program);
        command
            .current_dir(user.path())
            .env_remove("HOME")
            .env("USERPROFILE", user.path())
            .env("SAISPACE_DB_PATH", user.path().join("s.db"))
            .env("PATH", &path);
        command
    };
    for args in [
        &["setup", "gemini-cli"][..],
        &[
            "memory",
            "save",
            "--global",
            "--kind",
            "bugfix",
            "--title",
            "Forbidden folder",
            "--content",
            "Learned: usa la carpeta del año.",
            "--trigger",
            r"cmd:mkdir\s+forbidden",
        ],
    ] {
        let out = command(sai).args(args).output().expect("sai");
        assert!(
            out.status.success(),
            "sai {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let settings = fs::read_to_string(user.path().join(".gemini/settings.json")).expect("settings");
    let settings: serde_json::Value = serde_json::from_str(&settings).expect("json");
    let hook = settings["hooks"]["BeforeTool"][0]["hooks"][0]["command"]
        .as_str()
        .expect("hook command");
    for (shell, args) in [
        ("powershell", &["-NoProfile", "-Command"][..]),
        ("cmd", &["/C"]),
    ] {
        let payload = serde_json::json!({
            "hook_event_name": "BeforeTool",
            "session_id": shell,
            "cwd": user.path(),
            "tool_name": "run_shell_command",
            "tool_input": { "command": "mkdir forbidden" },
        });
        let mut child = command(Path::new(shell))
            .args(args)
            .arg(hook)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("shell");
        let mut stdin = child.stdin.take().expect("stdin");
        stdin
            .write_all(payload.to_string().as_bytes())
            .expect("payload");
        drop(stdin);
        let out = child.wait_with_output().expect("hook");
        let answer = String::from_utf8_lossy(&out.stdout);
        let errors = String::from_utf8_lossy(&out.stderr);
        let answer: serde_json::Value = serde_json::from_str(answer.trim())
            .unwrap_or_else(|err| panic!("{shell} `{hook}`: {err}\n{answer}\n{errors}"));
        assert_eq!(answer["decision"], "deny", "{shell}: {answer}");
        assert!(answer.to_string().contains("del año"), "{shell}: {answer}");
    }
}

#[test]
fn claudes_own_memory_only_changes_when_asked() {
    let home = Home::new();
    let settings = |home: &Home| -> serde_json::Value {
        serde_json::from_str(&home.read(".claude/settings.json")).expect("json")
    };
    let told = stdout(&home.sai(&["setup", "claude"]));
    assert!(told.contains("--own-memory off"), "{told}");
    assert!(settings(&home).get("autoMemoryEnabled").is_none());

    let connected = settings(&home);
    let planned = stdout(&home.sai(&["setup", "claude", "--own-memory", "off", "--dry-run"]));
    assert!(planned.contains("autoMemoryEnabled"), "{planned}");
    assert_eq!(settings(&home), connected);

    let told = stdout(&home.sai(&["setup", "claude", "--own-memory", "off"]));
    assert!(!told.contains("note: Claude's own memory"), "{told}");
    assert_eq!(settings(&home)["autoMemoryEnabled"], false);
    assert_eq!(settings(&home)["hooks"], connected["hooks"]);
    let again = stdout(&home.sai(&["setup", "claude", "--own-memory", "off"]));
    assert!(again.contains("already set up"), "{again}");

    let removed = stdout(&home.sai(&["setup", "claude", "--uninstall"]));
    assert!(removed.contains("--own-memory on"), "{removed}");
    assert_eq!(
        settings(&home)["autoMemoryEnabled"],
        false,
        "it was asked for"
    );
    home.sai(&["setup", "claude", "--uninstall", "--own-memory", "on"]);
    assert!(settings(&home).get("autoMemoryEnabled").is_none());
    assert_eq!(settings(&home)["theme"], "dark");
}
