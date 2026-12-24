use saispace_rules::{Engine, Finding, RuleDef, evaluate, fix, load_links, watchers};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn rule(check: &str) -> RuleDef {
    let text = format!("id = \"r\"\ndescription = \"d\"\nfiles = [\"**/*\"]\n{check}");
    toml::from_str(&text).unwrap()
}

fn repo(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (path, text) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, text).unwrap();
    }
    dir
}

fn findings(check: &str, root: &Path, rel: &str, text: &str) -> Vec<Finding> {
    Engine::new(&[rule(check)])
        .unwrap()
        .check_text_at(Some(root), rel, text)
}

fn lines(check: &str, text: &str) -> Vec<usize> {
    let dir = repo(&[]);
    findings(check, dir.path(), "a.tsx", text)
        .iter()
        .map(|f| f.line)
        .collect()
}

#[test]
fn css_tokens_are_read_the_way_css_reads_them() {
    let length = "[check]\nkind = \"css_length\"\nnames = \".\"\nmin_px = 11.0";
    let refs = "[check]\nkind = \"css_refs\"\nnames = \".\"";
    let scale = "[check]\nkind = \"css_scale\"\nnames = \".\"\nmin_step_px = 1.6";
    let cases: &[(&str, &str, usize)] = &[
        (length, ":root { --a: 10px }", 1),
        (length, ":root { --a: 10px !important; }", 1),
        (length, ":root { --a: var(--missing, 4px); }", 1),
        (refs, ":root { --tamaño: 1px; --b: var(--tamaño); }", 0),
        (refs, ":root { --b: var(--theirs); }", 1),
        (scale, ":root { --a: -4px; --b: -2px; }", 0),
        (scale, ":root { --a: 0.75rem; --b: 0.85rem; }", 0),
    ];
    for (check, css, expected) in cases {
        assert_eq!(lines(check, css).len(), *expected, "{css}");
    }
}

#[test]
fn css_contrast_follows_var_fallbacks() {
    let check = "[check]\nkind = \"css_contrast\"\n[[check.pairs]]\nfg = \"fg\"\nbg = \"bg\"\nmin = 4.5\nlabel = \"body\"";
    assert_eq!(
        lines(check, ":root { --fg: var(--brand, #000); --bg: #fff; }"),
        Vec::<usize>::new()
    );
}

#[test]
fn jsx_is_parsed_past_the_constructs_that_used_to_hide_it() {
    let button = "[check]\nkind = \"element\"\ntag = \"button\"\nopen_not = [\"aria-label\"]";
    let cases: &[(&str, &[usize])] = &[
        ("const a = s.replace(/'/g, '')\nconst b = <button />", &[2]),
        (
            "const id = <T,>(v: T) => v\n// <button />\nconst x = 1",
            &[],
        ),
        (
            "const a = (\n  <button\n    // the user's own\n    id=\"x\"\n  />\n)",
            &[2],
        ),
        ("const a = <button /* aria-label=\"x\" */ />", &[1]),
    ];
    for (source, expected) in cases {
        assert_eq!(lines(button, source), *expected, "{source}");
    }
}

#[test]
fn class_strings_see_object_keys() {
    let check = "[check]\nkind = \"element\"\nscope = \"class_strings\"\npattern = \"bg-red-500\"";
    assert_eq!(
        lines(check, "<div className={cn({ 'bg-red-500': on })} />"),
        [1]
    );
}

#[test]
fn a_long_non_ascii_constant_stops_at_the_window() {
    let check =
        "[check]\nkind = \"element\"\ntag = \"div\"\nresolve_consts = true\nopen = [\"needle\"]";
    let source = format!(
        "const cls = 'x{}'\nconst other = 'needle'\nconst a = <div className={{cls}} />",
        "é".repeat(1500)
    );
    let none = Vec::<usize>::new();
    assert_eq!(
        lines(check, &source.replace("'\nconst other", "';\nconst other")),
        none
    );
    assert_eq!(lines(check, &source), none, "{source}");
}

#[test]
fn suppression_comments_work_for_every_check_and_comment_style() {
    let forbid = "[check]\nkind = \"forbid\"\npattern = \"bad\"";
    let max = "[check]\nkind = \"max_lines\"\nmax = 1";
    let require = "[check]\nkind = \"require\"\npattern = \"good\"";
    let length = "[check]\nkind = \"css_length\"\nnames = \".\"\nmin_px = 11.0";
    let cases: &[(&str, &str)] = &[
        (forbid, "bad /* sai-ignore: r*/"),
        (forbid, "<!-- sai-ignore:r--> bad"),
        (forbid, "bad {/* sai-ignore:r*/}"),
        (length, ":root {\n/* sai-ignore: r */\n--a: 1px; }"),
        (require, "// sai-ignore: r\nx"),
        (max, "// sai-ignore: r\nx"),
    ];
    for (check, text) in cases {
        assert!(lines(check, text).is_empty(), "{text}");
    }
}

fn contrast(units: &str, extra: &str) -> String {
    format!(
        "[check]\nkind = \"contrast\"\nunits = \"{units}\"\ncolors = [\"c.css\"]\ndefault_fg = \"#000\"\ndefault_bg = \"#fff\"\n{extra}"
    )
}

#[test]
fn contrast_reads_important_classes_commented_variants_and_deep_branches() {
    let dir = repo(&[("c.css", ":root { --color-pale: #eee; }")]);
    let cases = [
        (contrast("jsx", ""), "<p className=\"!text-pale\">a</p>"),
        (contrast("jsx", ""), "<p className=\"text-pale!\">a</p>"),
        (
            contrast("jsx", "max_variants = 2"),
            "<div className={a ? 'x' : 'y'}><p className=\"text-pale\">a</p></div>",
        ),
        (
            contrast("variants", ""),
            "const v = cva('', { variants: { variant: {\n // it's the pale one, really\n pale: 'text-pale',\n } } })",
        ),
    ];
    for (check, source) in cases {
        let found = findings(&check, dir.path(), "a.tsx", source);
        assert_eq!(found.len(), 1, "{source}: {found:?}");
        assert!(!found[0].snippet.contains("//"), "{}", found[0].snippet);
    }
}

#[test]
fn an_element_compare_without_a_group_uses_the_whole_match() {
    let check = "[check]\nkind = \"element\"\ntag = \"Icon\"\n[check.compare]\nto = \"parent\"\nown = \"size-\\\\d\"\nrelated = \"h-\\\\d\"\ndeny = { \"h-4\" = [\"size-8\"] }";
    assert_eq!(
        lines(
            check,
            "<B className=\"h-4\"><Icon className=\"size-8\" /></B>"
        ),
        [1]
    );
}

#[test]
fn set_covered_reports_when_the_target_lists_nothing() {
    let dir = repo(&[("list.txt", "nothing here")]);
    let check = "[check]\nkind = \"set_covered\"\npattern = \"cmd_(\\\\w+)\"\nin_files = [\"list.txt\"]\nin_pattern = \"- (\\\\w+)\"";
    assert_eq!(findings(check, dir.path(), "a.rs", "cmd_add").len(), 1);
}

#[test]
fn a_tree_without_git_still_honours_gitignore() {
    let dir = repo(&[
        (".gitignore", "dist/\n"),
        ("dist/a.js", "bad"),
        ("b.js", "ok"),
    ]);
    let engine = Engine::new(&[rule("[check]\nkind = \"forbid\"\npattern = \"bad\"")]).unwrap();
    assert_eq!(engine.check_tree(dir.path(), &[]).findings, []);
}

fn link(extra: &str) -> String {
    format!("id = \"l\"\n{extra}\n")
}

fn problems(files: &[(&str, &str)]) -> Vec<String> {
    let dir = repo(files);
    evaluate(dir.path(), &load_links(dir.path()).unwrap())
        .into_iter()
        .map(|f| f.message)
        .collect()
}

#[test]
fn markdown_sets_read_every_table_row_and_skip_code() {
    let set = link("kind = \"set\"\nsource = \"file:s.json\"\ntarget = \"d.md##Items\"");
    let cases = [
        (
            r#"["one","two"]"#,
            "## Items\n\n| Name | What |\n|---|---|\n| one | a |\n| two | b |\n",
        ),
        (
            r#"["one","two"]"#,
            "## Items\n| Id | W |\n|--|--|\n| one | a |\n\n| Id | W |\n|--|--|\n| two | b |\n",
        ),
        (r#"["one"]"#, "## Items\n- one\n\n```yaml\n- sample\n```\n"),
        (r#"["caveman:init"]"#, "## Items\n- `caveman:init`\n"),
    ];
    for (source, doc) in cases {
        let found = problems(&[
            (".agents/links/l.toml", &set),
            ("s.json", source),
            ("d.md", doc),
        ]);
        assert!(found.is_empty(), "{doc}: {found:?}");
    }
}

#[test]
fn yaml_values_are_read_as_written() {
    let value = link("kind = \"value\"\nsource = \"a.yaml::v\"\ntarget = \"b.json::v\"");
    let cases = [
        ("list:\n- a\n- b\nv: 1\n", r#"{"v": 1}"#),
        ("v: 1.10\n", r#"{"v": "1.10"}"#),
        ("v: \"a #b\"\n", r#"{"v": "a #b"}"#),
    ];
    for (yaml, json) in cases {
        let found = problems(&[
            (".agents/links/l.toml", &value),
            ("a.yaml", yaml),
            ("b.json", json),
        ]);
        assert!(found.is_empty(), "{yaml}: {found:?}");
    }
}

#[test]
fn autofix_keeps_a_yaml_file_valid() {
    let value =
        link("kind = \"value\"\nautofix = true\nsource = \"a.json::v\"\ntarget = \"b.yaml::v\"");
    for (before, after) in [
        ("v: \"old #1\" # why\n", "v: \"2 #2\" # why\n"),
        ("v:\n", "v: \"2 #2\"\n"),
    ] {
        let dir = repo(&[
            (".agents/links/l.toml", &value),
            ("a.json", r#"{"v": "2 #2"}"#),
            ("b.yaml", before),
        ]);
        fix(dir.path(), &load_links(dir.path()).unwrap()).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("b.yaml")).unwrap(),
            after
        );
    }
}

#[test]
fn a_generated_block_in_a_crlf_file_is_current_and_stays_crlf() {
    let value = link("kind = \"value\"\nautofix = true\nsource = \"a.json\"\ntarget = \"d.md\"");
    let dir = repo(&[
        (".agents/links/l.toml", &value),
        ("a.json", r#"{"a": 1}"#),
        (
            "d.md",
            "<!-- sai:link:l -->\r\nold\r\n<!-- /sai:link -->\r\n",
        ),
    ]);
    let links = load_links(dir.path()).unwrap();
    fix(dir.path(), &links).unwrap();
    let text = fs::read_to_string(dir.path().join("d.md")).unwrap();
    assert_eq!(
        text.matches('\n').count(),
        text.matches("\r\n").count(),
        "{text:?}"
    );
    assert!(evaluate(dir.path(), &links).is_empty());
}

#[test]
fn a_changed_source_flags_the_links_that_read_it() {
    let dir = repo(&[
        (
            ".agents/links/l.toml",
            &link("kind = \"value\"\nsource = \"h.jsonl#last\"\ntarget = \"d.md\""),
        ),
        (
            ".agents/links/s.toml",
            "id = \"s\"\nkind = \"set\"\nsource = \"glob:skills/*.md\"\ntarget = \"d.md##S\"\n",
        ),
    ]);
    let links = load_links(dir.path()).unwrap();
    assert_eq!(watchers(&links, "h.jsonl").len(), 1);
    assert_eq!(watchers(&links, "skills/new.md").len(), 1);
}
