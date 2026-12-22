//! `sai code`: which definition, which uses and what an edit reaches.

use saispace_core::code::{Change, ChangeKind, Lens, UseSite, Workspace, outline};
use std::collections::BTreeMap;
use std::fs;
use tempfile::TempDir;

fn tree(files: &[(&str, &str)]) -> (TempDir, Workspace) {
    let dir = tempfile::tempdir().expect("dir");
    for (path, text) in files {
        let target = dir.path().join(path);
        fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
        fs::write(target, text).expect("write");
    }
    let workspace = Workspace::load(dir.path());
    (dir, workspace)
}

fn lens(files: &[(&str, &str)], query: &str) -> Lens {
    tree(files).1.lens(query).expect("lens")
}

fn places(uses: &[UseSite]) -> Vec<String> {
    uses.iter()
        .filter(|site| !site.import)
        .map(|site| format!("{}:{}", site.file, site.line))
        .collect()
}

fn impact(before: &[(&str, &str)], after: &[(&str, &str)]) -> Vec<Change> {
    let old: BTreeMap<String, Option<String>> = after
        .iter()
        .filter_map(|(path, text)| {
            let old = before.iter().find(|(p, _)| p == path).map(|(_, t)| *t);
            (old != Some(*text)).then(|| (path.to_string(), old.map(str::to_string)))
        })
        .collect();
    tree(after).1.impact(&old).expect("impact")
}

#[test]
fn a_symbol_comes_with_docs_callers_tests_and_dependencies() {
    let (_dir, workspace) = tree(&[
        (
            "src/lib.rs",
            "/// Adds the tax.\npub fn total(net: u32) -> u32 {\n    net + tax(net)\n}\n\nfn tax(net: u32) -> u32 {\n    net / 5\n}\n",
        ),
        (
            "src/bill.rs",
            "use crate::total;\n\npub fn bill() -> u32 {\n    total(10)\n}\n",
        ),
        (
            "tests/total.rs",
            "#[test]\nfn adds_tax() {\n    assert_eq!(total(10), 12);\n}\n",
        ),
    ]);
    let lens = workspace.lens("total").expect("lens");
    assert_eq!(lens.definitions.len(), 1);
    let definition = &lens.definitions[0];
    assert_eq!(definition.signature, "pub fn total(net: u32) -> u32");
    assert_eq!(
        (definition.start_line, definition.line, definition.end_line),
        (1, 2, 4)
    );
    assert!(workspace.body(definition).starts_with("/// Adds the tax."));
    assert_eq!(places(&lens.uses), ["src/bill.rs:4", "tests/total.rs:3"]);
    let test = lens.uses.iter().find(|site| site.test).expect("test use");
    assert_eq!(test.within.as_deref(), Some("adds_tax"));
    assert_eq!(lens.depends_on.len(), 1);
    assert_eq!(lens.depends_on[0].name, "tax");
}

#[test]
fn what_stands_before_a_name_tells_types_apart() {
    let files = [
        (
            "src/db.rs",
            "pub struct Db;\nimpl Db {\n    pub fn open() -> Self {\n        Db\n    }\n}\n",
        ),
        (
            "src/main.rs",
            "use std::fs::File;\nfn main() {\n    let _ = Db::open();\n    let _ = File::open(\"x\");\n    let _ = std::fs::File::open(\"x\");\n}\n",
        ),
    ];
    let lens = lens(&files, "Db::open");
    assert_eq!(lens.definitions[0].qualified, "Db::open");
    assert_eq!(places(&lens.uses), ["src/main.rs:3"]);
}

#[test]
fn a_private_rust_function_is_not_used_from_another_module() {
    let files = [
        (
            "src/a.rs",
            "fn helper() {}\npub fn a() {\n    helper();\n}\n",
        ),
        (
            "src/b.rs",
            "fn helper() {}\npub fn b() {\n    helper();\n}\n",
        ),
    ];
    let (_dir, workspace) = tree(&files);
    let lens = workspace.lens_at("src/a.rs", 1).expect("lens");
    assert_eq!(places(&lens.uses), ["src/a.rs:3"]);
}

#[test]
fn languages_do_not_share_uses() {
    let files = [
        (
            "api.py",
            "def refund():\n    pass\n\ndef run_all():\n    refund()\n",
        ),
        ("src/lib.rs", "pub fn all() {\n    refund();\n}\n"),
    ];
    assert_eq!(places(&lens(&files, "refund").uses), ["api.py:5"]);
}

#[test]
fn typescript_components_are_found_in_code_and_templates() {
    let files = [
        (
            "src/card.tsx",
            "export const Card = memo(() => <p />);\nexport function useCard() {\n  return 1;\n}\n",
        ),
        (
            "src/page.tsx",
            "import { Card } from \"./card\";\nexport function Page() {\n  return <Card />;\n}\n",
        ),
        ("src/index.astro", "<main><Card /></main>\n"),
    ];
    let lens = lens(&files, "Card");
    assert_eq!(lens.definitions[0].kind, "function");
    assert_eq!(places(&lens.uses), ["src/index.astro:1", "src/page.tsx:3"]);
    assert!(lens.uses.iter().any(|site| site.import));
}

#[test]
fn go_methods_belong_to_their_receiver() {
    let files = [(
        "store.go",
        "package store\n\ntype Store struct{}\n\nfunc (s *Store) Refund(id int) error {\n\treturn nil\n}\n\nfunc use(s *Store) {\n\ts.Refund(1)\n}\n",
    )];
    let lens = lens(&files, "Refund");
    assert_eq!(lens.definitions[0].qualified, "Store::Refund");
    assert_eq!(places(&lens.uses), ["store.go:10"]);
}

#[test]
fn a_missing_name_suggests_close_ones() {
    let files = [("src/lib.rs", "pub fn save_memory() {}\npub fn other() {}\n")];
    let lens = lens(&files, "save_memories");
    assert_eq!(lens.definitions, []);
    let names: Vec<&str> = lens.suggestions.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["save_memory"]);
}

#[test]
fn an_outline_lists_members_and_marks_tests() {
    let source = "pub struct A;\n\nimpl A {\n    pub fn go(&self) {}\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn works() {}\n}\n";
    let symbols = outline("src/a.rs", source).expect("outline");
    let seen: Vec<(&str, bool)> = symbols
        .iter()
        .map(|d| (d.qualified.as_str(), d.test))
        .collect();
    assert!(seen.contains(&("A", false)), "{seen:?}");
    assert!(seen.contains(&("A::go", false)), "{seen:?}");
    assert!(
        seen.iter()
            .any(|(name, test)| name.ends_with("works") && *test),
        "{seen:?}"
    );
}

#[test]
fn a_changed_signature_names_the_callers_left_behind() {
    let caller = ("src/b.rs", "pub fn b() {\n    crate::a::pay(1);\n}\n");
    let changes = impact(
        &[("src/a.rs", "pub fn pay(n: u32) {}\n"), caller],
        &[
            ("src/a.rs", "pub fn pay(n: u32, currency: &str) {}\n"),
            caller,
        ],
    );
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].kind, ChangeKind::Signature);
    assert_eq!(places(&changes[0].untouched_uses), ["src/b.rs:2"]);
}

#[test]
fn a_changed_body_breaks_nobody_and_a_removal_does() {
    let caller = ("src/b.rs", "pub fn b() {\n    crate::a::pay();\n}\n");
    let before = [("src/a.rs", "pub fn pay() {}\npub fn keep() {}\n"), caller];
    let body = impact(
        &before,
        &[
            (
                "src/a.rs",
                "pub fn pay() {\n    keep();\n}\npub fn keep() {}\n",
            ),
            caller,
        ],
    );
    assert_eq!(body.len(), 1);
    assert_eq!(body[0].kind, ChangeKind::Body);
    assert_eq!(body[0].untouched_uses, []);

    let removed = impact(&before, &[("src/a.rs", "pub fn keep() {}\n"), caller]);
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].kind, ChangeKind::Removed);
    assert_eq!(places(&removed[0].untouched_uses), ["src/b.rs:2"]);
}

#[test]
fn a_new_symbol_reports_how_often_it_is_used() {
    let changes = impact(&[], &[("src/a.rs", "pub fn unused_one() {}\n")]);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].kind, ChangeKind::Added);
    assert_eq!(changes[0].uses, 0);
}

#[test]
fn broken_and_ignored_files_do_not_stop_an_answer() {
    let files = [
        ("src/a.rs", "pub fn pay() {}\n"),
        ("src/broken.rs", "pub fn b( {{{ pay();\n"),
        (".gitignore", "generated/\n"),
        ("generated/c.rs", "fn c() {\n    pay();\n}\n"),
    ];
    let dir = tempfile::tempdir().expect("dir");
    fs::create_dir_all(dir.path().join(".git")).expect("git");
    for (path, text) in files {
        let target = dir.path().join(path);
        fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
        fs::write(target, text).expect("write");
    }
    let lens = Workspace::load(dir.path()).lens("pay").expect("lens");
    assert_eq!(lens.definitions.len(), 1);
    assert!(
        lens.uses
            .iter()
            .all(|site| !site.file.contains("generated"))
    );
}
