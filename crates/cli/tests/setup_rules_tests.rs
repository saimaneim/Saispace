use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Sandbox {
    root: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        for dir in [".codex", ".hermes", ".cursor"] {
            fs::create_dir_all(root.path().join("home").join(dir)).expect("mkdir");
        }
        fs::create_dir_all(root.path().join("repo/.git")).expect("mkdir repo");
        fs::write(
            root.path().join("repo/.git").join("HEAD"),
            "ref: refs/heads/main\n",
        )
        .expect("git head");
        Self { root }
    }

    fn home(&self) -> PathBuf {
        self.root.path().join("home")
    }

    fn repo(&self) -> PathBuf {
        self.root.path().join("repo")
    }

    fn sai(&self, cwd: &Path, args: &[&str]) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_sai"))
            .args(args)
            .current_dir(cwd)
            .env("HOME", self.home())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("HERMES_HOME")
            .env("SAISPACE_DB_PATH", self.root.path().join("db/s.db"))
            .output()
            .expect("run sai");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn workflow_is_installed_idempotently_and_uninstalled_to_the_original_bytes() {
    let sb = Sandbox::new();
    let codex = sb.home().join(".codex/AGENTS.md");
    let hermes = sb.home().join(".hermes/SOUL.md");
    let mdc = sb.repo().join(".cursor/rules/saispace.mdc");
    let codex_original = "# Mis reglas de Codex\n\n- usa tabs\n";
    fs::write(&codex, codex_original).expect("codex");
    let rules = sb.home().join(".config/saispace/rules.md");
    fs::create_dir_all(rules.parent().expect("parent")).expect("mkdir");
    fs::write(&rules, "- responde corto\n").expect("rules");

    sb.sai(&sb.repo(), &["setup", "rules"]);
    let codex_text = read(&codex);
    assert!(
        codex_text.contains("saispace:workflow:start"),
        "{codex_text}"
    );
    assert!(codex_text.contains("saispace:rules:start"), "{codex_text}");
    assert!(codex_text.contains("sai memory search"), "{codex_text}");
    assert!(
        codex_text.ends_with(codex_original),
        "user text kept: {codex_text}"
    );
    assert!(read(&hermes).contains("sai check"));
    let rule = read(&mdc);
    assert!(rule.starts_with("---\ndescription:") && rule.contains("alwaysApply: true"));

    let snapshot = [read(&codex), read(&hermes), read(&mdc)];
    let again = sb.sai(&sb.repo(), &["setup", "rules"]);
    assert_eq!(
        [read(&codex), read(&hermes), read(&mdc)],
        snapshot,
        "idempotent"
    );
    let again = String::from_utf8_lossy(&again.stdout);
    assert!(again.contains("workflow up to date"), "{again}");
    assert!(
        !again.contains("updated") && !again.contains("saispace workflow in"),
        "nothing rewritten on a second run: {again}"
    );

    sb.sai(&sb.repo(), &["setup", "rules", "--uninstall"]);
    assert_eq!(read(&codex), codex_original, "original bytes restored");
    assert!(
        !hermes.exists(),
        "file that only held saispace blocks removed"
    );
    assert!(!sb.repo().join(".cursor").exists(), "cursor rule removed");
}

#[test]
fn workflow_without_rules_source_and_foreign_cursor_rule_is_left_alone() {
    let sb = Sandbox::new();
    let mdc = sb.repo().join(".cursor/rules/saispace.mdc");
    fs::create_dir_all(mdc.parent().expect("parent")).expect("mkdir");
    fs::write(&mdc, "mi regla propia\n").expect("mdc");

    let out = sb.sai(&sb.repo(), &["setup", "rules"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("is not from saispace"), "{stdout}");
    assert_eq!(read(&mdc), "mi regla propia\n");
    assert!(read(&sb.home().join(".codex/AGENTS.md")).contains("saispace:workflow:start"));

    sb.sai(&sb.repo(), &["setup", "rules", "--uninstall"]);
    assert_eq!(read(&mdc), "mi regla propia\n");
    assert!(!sb.home().join(".codex/AGENTS.md").exists());
}

#[test]
fn outside_a_git_repo_cursor_gets_a_hint() {
    let sb = Sandbox::new();
    let outside = sb.root.path().join("plain");
    fs::create_dir_all(&outside).expect("mkdir");
    let out = sb.sai(&outside, &["setup", "rules"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("inside a git repository"), "{stdout}");
}

#[test]
fn user_text_in_the_cursor_rule_survives_reinstall_and_uninstall() {
    let sb = Sandbox::new();
    let mdc = sb.repo().join(".cursor/rules/saispace.mdc");
    sb.sai(&sb.repo(), &["setup", "rules"]);
    let edited = format!("{}\nMi nota propia\n", read(&mdc));
    fs::write(&mdc, &edited).expect("edit");

    sb.sai(&sb.repo(), &["setup", "rules"]);
    assert_eq!(read(&mdc), edited, "user note kept");
    sb.sai(&sb.repo(), &["setup", "rules", "--uninstall"]);
    let left = read(&mdc);
    assert!(
        left.contains("Mi nota propia") && !left.contains("saispace:workflow"),
        "{left}"
    );
}

#[test]
fn dry_run_describes_workflow_and_cursor_changes_without_touching_disk() {
    let sb = Sandbox::new();
    let codex = sb.home().join(".codex/AGENTS.md");
    fs::write(&codex, "Mis reglas\n").expect("codex");
    let mdc = sb.repo().join(".cursor/rules/saispace.mdc");

    let out = sb.sai(&sb.repo(), &["setup", "rules", "--dry-run"]);
    let stdout = String::from_utf8_lossy(&out.stdout).replace('\\', "/");
    assert!(
        stdout.contains("modifies ~/.codex/AGENTS.md: adds the saispace workflow"),
        "{stdout}"
    );
    assert!(
        stdout.contains("backup at ~/.codex/AGENTS.md.bak"),
        "{stdout}"
    );
    assert!(
        stdout.contains("creates ~/.hermes/SOUL.md: adds the saispace workflow"),
        "{stdout}"
    );
    assert!(
        stdout.contains("saispace.mdc: adds the saispace workflow"),
        "{stdout}"
    );
    assert_eq!(read(&codex), "Mis reglas\n");
    assert!(!mdc.exists() && !sb.repo().join(".cursor").exists());

    sb.sai(&sb.repo(), &["setup", "rules"]);
    let installed = [read(&codex), read(&mdc)];
    let out = sb.sai(&sb.repo(), &["setup", "rules", "--uninstall", "--dry-run"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("removes the saispace workflow"), "{stdout}");
    assert!(stdout.contains("deletes"), "{stdout}");
    assert!(stdout.contains("deletes the folder"), "{stdout}");
    assert_eq!(
        [read(&codex), read(&mdc)],
        installed,
        "dry-run changed disk"
    );
}

#[test]
fn upgrades_and_uninstalls_legacy_spanish_markers() {
    let sb = Sandbox::new();
    let codex = sb.home().join(".codex/AGENTS.md");
    let mdc = sb.repo().join(".cursor/rules/saispace.mdc");
    let rules = sb.home().join(".config/saispace/rules.md");
    fs::create_dir_all(rules.parent().expect("parent")).expect("mkdir");
    fs::write(&rules, "- keep short\n").expect("rules");

    let legacy_rules =
        "<!-- saispace:rules:start (edita el origen y ejecuta `sai setup rules`) -->";
    let legacy_wf = "<!-- saispace:workflow:start (lo gestiona `sai setup rules`) -->";
    let user_codex = "# User Codex Rules\n";
    fs::write(
        &codex,
        format!(
            "{legacy_wf}\nold workflow\n<!-- saispace:workflow:end -->\n\n{legacy_rules}\n- vieja\n<!-- saispace:rules:end -->\n\n{user_codex}"
        ),
    )
    .expect("write legacy codex");
    fs::create_dir_all(mdc.parent().expect("parent")).expect("mkdir mdc");
    let legacy_cursor_header = "---\ndescription: Flujo de saispace (memoria, lecciones y sai check)\nalwaysApply: true\n---\n";
    fs::write(
        &mdc,
        format!(
            "{legacy_cursor_header}\n{legacy_wf}\nold workflow\n<!-- saispace:workflow:end -->\n"
        ),
    )
    .expect("write legacy mdc");

    let out = sb.sai(&sb.repo(), &["setup", "rules"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("not from saispace"), "{stdout}");

    let codex_after = read(&codex);
    assert!(!codex_after.contains(legacy_rules), "{codex_after}");
    assert!(!codex_after.contains(legacy_wf), "{codex_after}");
    assert_eq!(codex_after.matches("saispace:rules:start").count(), 1);
    assert_eq!(codex_after.matches("saispace:workflow:start").count(), 1);
    assert!(codex_after.ends_with(user_codex), "{codex_after}");

    let mdc_after = read(&mdc);
    assert!(!mdc_after.contains(legacy_wf), "{mdc_after}");
    assert_eq!(mdc_after.matches("saispace:workflow:start").count(), 1);

    sb.sai(&sb.repo(), &["setup", "rules", "--uninstall"]);
    assert_eq!(read(&codex), user_codex);
    assert!(!mdc.exists(), "legacy cursor rule removed on uninstall");
}
