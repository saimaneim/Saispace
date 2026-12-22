use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(root)
        .output()
        .expect("git");
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

fn repository() -> TempDir {
    let dir = tempfile::tempdir().expect("dir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir");
    fs::write(
        src.join("pay.rs"),
        "pub fn charge_card(amount: u32) -> u32 {\n    amount\n}\n",
    )
    .expect("write");
    fs::write(
        src.join("shop.rs"),
        "pub fn checkout() -> u32 {\n    crate::pay::charge_card(3)\n}\n",
    )
    .expect("write");
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-q", "-m", "start"]);
    dir
}

fn sai(repo: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sai"))
        .args(args)
        .current_dir(cwd)
        .env("SAISPACE_DB_PATH", repo.join(".git/saispace.db"))
        .env("NO_COLOR", "1")
        .output()
        .expect("sai")
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn a_symbol_prints_its_source_callers_and_lessons() {
    let repo = repository();
    let root = repo.path();
    let saved = sai(
        root,
        root,
        &[
            "memory",
            "save",
            "--title",
            "Card amounts are cents",
            "--content",
            "charge_card takes cents",
        ],
    );
    assert!(saved.status.success(), "{saved:?}");

    let output = sai(root, root, &["code", "charge_card"]);
    assert!(output.status.success());
    let shown = text(&output);
    for part in [
        "src/pay.rs:1-3 charge_card",
        "    amount",
        "Used by (1)",
        "src/shop.rs  checkout:2",
        "Card amounts are cents",
    ] {
        assert!(shown.contains(part), "missing {part:?} in\n{shown}");
    }
}

#[test]
fn a_file_prints_an_outline_and_a_position_its_symbol() {
    let repo = repository();
    let root = repo.path();
    let outline = text(&sai(root, root, &["code", "src/pay.rs"]));
    assert!(
        outline.contains("1-3 pub fn charge_card(amount: u32) -> u32"),
        "{outline}"
    );

    // Paths work from a subfolder, both relative to it and to the root.
    let src = root.join("src");
    for query in ["shop.rs:2", "src/shop.rs:2:5"] {
        let shown = text(&sai(root, &src, &["code", query]));
        assert!(
            shown.contains("src/shop.rs:1-3 checkout"),
            "{query}: {shown}"
        );
    }
}

#[test]
fn an_unknown_symbol_fails_and_names_close_ones() {
    let repo = repository();
    let output = sai(repo.path(), repo.path(), &["code", "charge_cards"]);
    assert_eq!(output.status.code(), Some(1));
    let shown = text(&output);
    assert!(shown.contains("No symbol named charge_cards"), "{shown}");
    assert!(shown.contains("src/pay.rs:1-3"), "{shown}");
}

#[test]
fn changed_names_the_callers_left_behind() {
    let repo = repository();
    let root = repo.path();
    assert!(text(&sai(root, root, &["code", "--changed"])).contains("No symbol changed"));
    fs::write(
        root.join("src/pay.rs"),
        "pub fn charge_card(amount: u32, tip: u32) -> u32 {\n    amount + tip\n}\n",
    )
    .expect("write");
    let shown = text(&sai(root, root, &["code", "--changed"]));
    assert!(shown.contains("Signature or shape changed (1)"), "{shown}");
    assert!(shown.contains("not edited src/shop.rs:2"), "{shown}");
}

#[test]
fn json_carries_the_source_and_every_use() {
    let repo = repository();
    let output = sai(repo.path(), repo.path(), &["code", "charge_card", "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(value[0]["definitions"][0]["file"], "src/pay.rs");
    assert_eq!(value[0]["uses"][0]["within"], "checkout");
    assert!(
        value[0]["bodies"][0]
            .as_str()
            .expect("body")
            .contains("amount")
    );
}

#[test]
fn a_rename_that_drops_a_function_names_its_callers() {
    let repo = repository();
    let root = repo.path();
    let pay = root.join("src/pay.rs");
    let source = fs::read_to_string(&pay).expect("read");
    let kept = (0..20).fold(String::new(), |kept, n| {
        kept + &format!("pub fn kept_{n}() -> u32 {{\n    {n}\n}}\n")
    });
    fs::write(&pay, format!("{source}{kept}")).expect("write");
    git(root, &["commit", "-q", "-am", "more"]);
    git(root, &["mv", "src/pay.rs", "src/billing.rs"]);
    fs::write(root.join("src/billing.rs"), kept).expect("write");

    let shown = text(&sai(root, root, &["code", "--changed"]));
    assert!(shown.contains("Removed (1)"), "{shown}");
    assert!(shown.contains("still used src/shop.rs:2"), "{shown}");
    assert!(!shown.contains("kept_"), "{shown}");
}

#[test]
fn a_latin1_python_file_has_an_outline_and_no_phantom_edits() {
    let repo = repository();
    let root = repo.path();
    let latin1 = b"# -*- coding: latin-1 -*-\ndef caf\xe9():\n    return '\xe9'\n";
    fs::write(root.join("menu.py"), latin1).expect("write");
    let outline = sai(root, root, &["code", "menu.py"]);
    assert!(text(&outline).contains("def caf\u{e9}()"), "{outline:?}");

    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "menu"]);
    let mut edited = latin1.to_vec();
    edited.extend_from_slice(b"\ndef added():\n    pass\n");
    fs::write(root.join("menu.py"), edited).expect("write");
    let shown = text(&sai(root, root, &["code", "--changed"]));
    assert!(shown.contains("Added (1)"), "{shown}");
    assert!(!shown.contains("caf\u{e9}"), "{shown}");
}

#[test]
fn an_absolute_path_with_a_line_finds_its_symbol() {
    let repo = repository();
    let root = repo.path().canonicalize().expect("root");
    let query = format!("{}:2", root.join("src").join("shop.rs").display());
    let shown = text(&sai(&root, &root, &["code", &query]));
    assert!(shown.contains("src/shop.rs:1-3 checkout"), "{shown}");
}

#[test]
fn a_lesson_anchored_to_the_file_comes_before_newer_mentions() {
    let repo = repository();
    let root = repo.path();
    let save = |args: &[&str]| {
        let saved = sai(root, root, &[&["memory", "save"], args].concat());
        assert!(saved.status.success(), "{saved:?}");
    };
    save(&[
        "--title",
        "Anchored one",
        "--content",
        "x",
        "--file",
        "src/pay.rs",
    ]);
    for n in 0..5 {
        save(&[
            "--title",
            &format!("Mention {n}"),
            "--content",
            "charge_card",
        ]);
    }
    let shown = text(&sai(root, root, &["code", "charge_card"]));
    assert!(shown.contains("Anchored one"), "{shown}");
}
