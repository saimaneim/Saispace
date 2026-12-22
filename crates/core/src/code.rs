//! One answer for "what is this symbol": its source, who uses it, the tests
//! that reach it and what it depends on, read straight from the files.
//!
//! Nothing is indexed or stored: the files that can matter are found by text,
//! and only those are parsed, so an answer is never older than the tree.
//! References are matched by name, not by type: a name shared by unrelated
//! symbols can list a use of the other one.

use crate::anchor::{Lang, decode_source};
use crate::error::{CoreError, CoreResult};
use ignore::WalkBuilder;
use regex::Regex;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use tree_sitter::{Node, Parser, TreeCursor};

/// Larger files are generated or bundled code: nobody edits them by symbol.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_SIGNATURE_CHARS: usize = 160;
const MAX_USE_CHARS: usize = 120;
const MAX_SUGGESTIONS: usize = 8;
const MAX_DEPENDENCIES: usize = 12;

/// Templates that embed a supported language: searched as text, not parsed.
const TEMPLATE_EXTENSIONS: &[&str] = &["astro", "vue", "svelte", "mdx"];

/// Methods every standard library has: calling one says nothing about the
/// repository's own method of the same name.
const COMMON_METHODS: &[&str] = &[
    "add", "all", "any", "append", "apply", "as_ref", "as_str", "bind", "call", "chain", "clear",
    "clone", "close", "cmp", "collect", "contains", "copy", "count", "default", "delete", "drop",
    "entries", "eq", "err", "execute", "exists", "exit", "extend", "fetch", "filter", "find",
    "first", "flush", "fmt", "from", "get", "has", "hash", "includes", "insert", "into", "is_dir",
    "is_empty", "is_file", "iter", "join", "keys", "last", "len", "lines", "list", "log", "lock",
    "map", "match", "max", "min", "new", "next", "ok", "open", "parse", "path", "pop", "push",
    "read", "remove", "replace", "reset", "run", "save", "search", "send", "set", "size", "slice",
    "sort", "split", "start", "status", "stop", "take", "text", "then", "trim", "update", "values",
    "wait", "with", "write",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Definition {
    pub file: String,
    pub kind: &'static str,
    pub name: String,
    pub qualified: String,
    /// The declaration up to its body, on one line.
    pub signature: String,
    /// First line, doc comments and attributes included.
    pub start_line: usize,
    /// Line of the declaration itself.
    pub line: usize,
    pub end_line: usize,
    pub test: bool,
    /// Declared inside a function: findable, but not part of an outline.
    pub local: bool,
    /// `signature` without the display limit.
    #[serde(skip)]
    full_signature: String,
    /// What a class or a trait declares besides its methods.
    #[serde(skip)]
    fields: String,
    #[serde(skip)]
    container: Option<String>,
    #[serde(skip)]
    /// Declared by a trait or by its implementation: visible with the trait.
    in_trait: bool,
    #[serde(skip)]
    name_start: usize,
    #[serde(skip)]
    span: (usize, usize),
}

impl Definition {
    #[must_use]
    pub fn is_callable(&self) -> bool {
        is_callable(self.kind)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UseSite {
    pub file: String,
    pub line: usize,
    /// The symbol or test that contains the use, when there is one.
    pub within: Option<String>,
    pub text: String,
    pub test: bool,
    pub import: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Lens {
    pub query: String,
    pub definitions: Vec<Definition>,
    pub uses: Vec<UseSite>,
    pub depends_on: Vec<Definition>,
    /// Close names, only when nothing matched.
    pub suggestions: Vec<Definition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Body,
    Signature,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub kind: ChangeKind,
    pub definition: Definition,
    /// Uses outside the symbols this change touched. Only for a signature or
    /// a removal, the two that can break a caller.
    pub untouched_uses: Vec<UseSite>,
    /// Tests that name the symbol.
    pub tests: Vec<UseSite>,
    /// Uses anywhere, imports aside.
    pub uses: usize,
}

struct SourceFile {
    path: String,
    lang: Option<Lang>,
    text: String,
}

/// The readable source files under a root, kept in memory for one command.
pub struct Workspace {
    files: Vec<SourceFile>,
}

struct Occurrence {
    name: String,
    site: UseSite,
    receiver: Receiver,
    /// The type whose body contains the use.
    owner: Option<String>,
    /// `None` inside a template.
    lang: Option<Lang>,
}

#[derive(Default)]
struct Scan {
    definitions: Vec<Definition>,
    uses: Vec<Occurrence>,
}

/// What stands right before a name: enough to tell `Db::open` from
/// `File::open` without resolving types.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Receiver {
    None,
    /// `value.name`
    Member,
    /// `self.name`, `this.name` or `Self::name`
    Own,
    /// `Type::name` or `module::name`
    Path(String),
    /// A path into the standard library.
    External,
}

#[derive(Default)]
struct Scope {
    end: usize,
    name: Option<String>,
    /// The type whose members are declared inside.
    owner: Option<String>,
    is_trait: bool,
    function: bool,
    test: bool,
    /// Inside an import, where it comes from.
    import: Option<Origin>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Std,
    Other,
}

struct Declared<'t> {
    kind: &'static str,
    name: Node<'t>,
    body: Option<Node<'t>>,
    /// Where a constant's value starts: not part of its signature.
    value: Option<Node<'t>>,
    /// The node with the modifiers: `export`, decorators, `const`.
    outer: Node<'t>,
}

fn node_text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    source.get(node.byte_range()).unwrap_or_default()
}

/// The text of a name; `r#type` and `type` are the same one.
fn name_text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    let text = node_text(node, source);
    text.strip_prefix("r#").unwrap_or(text)
}

/// `names` as whole words. `\b` does not see a `$` as part of a name.
fn whole_words<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let edge = |c: Option<char>| if c == Some('$') { "" } else { r"\b" };
    let words: Vec<String> = names
        .into_iter()
        .map(|name| {
            let (start, end) = (edge(name.chars().next()), edge(name.chars().next_back()));
            format!("{start}{}{end}", regex::escape(name))
        })
        .collect();
    format!("(?:{})", words.join("|"))
}

fn one_line(text: &str, max: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= max {
        return joined;
    }
    let mut cut: String = joined.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// Letters to insert, drop or change to turn one name into the other.
fn edit_distance(from: &str, to: &str) -> usize {
    let to: Vec<char> = to.chars().collect();
    let mut row: Vec<usize> = (0..=to.len()).collect();
    for (i, a) in from.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, b) in to.iter().enumerate() {
            let changed = diagonal + usize::from(a != *b);
            diagonal = row[j + 1];
            row[j + 1] = changed.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[to.len()]
}

fn is_test_path(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    let folder = path
        .split('/')
        .rev()
        .skip(1)
        .any(|part| matches!(part, "tests" | "test" | "__tests__" | "e2e" | "spec"));
    folder
        || file.contains(".test.")
        || file.contains(".spec.")
        || file.contains("_test.")
        || file.starts_with("test_")
        || file == "conftest.py"
}

fn is_function_value(kind: &str) -> bool {
    matches!(
        kind,
        "arrow_function" | "function_expression" | "function" | "generator_function"
    )
}

fn declared(node: Node<'_>, lang: Lang) -> Option<Declared<'_>> {
    let named = |kind, outer| {
        Some(Declared {
            kind,
            name: node.child_by_field_name("name")?,
            body: node.child_by_field_name("body"),
            value: node
                .child_by_field_name("value")
                .filter(|_| matches!(kind, "const" | "static")),
            outer,
        })
    };
    let wrapped = |wrapper: &str| match node.parent() {
        Some(parent) if parent.kind() == wrapper => parent,
        _ => node,
    };
    match lang {
        Lang::Rust => {
            let kind = match node.kind() {
                "function_item" | "function_signature_item" => "fn",
                "struct_item" => "struct",
                "enum_item" => "enum",
                "union_item" => "union",
                "trait_item" => "trait",
                "type_item" => "type",
                "const_item" => "const",
                "static_item" => "static",
                "macro_definition" => "macro",
                _ => return None,
            };
            named(kind, node)
        }
        Lang::Python => {
            let kind = match node.kind() {
                "function_definition" => "def",
                "class_definition" => "class",
                _ => return None,
            };
            named(kind, wrapped("decorated_definition"))
        }
        Lang::Go => match node.kind() {
            "function_declaration" | "method_declaration" => named("func", node),
            "type_spec" | "type_alias" => named("type", wrapped("type_declaration")),
            "const_spec" => named("const", wrapped("const_declaration")),
            _ => None,
        },
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            let kind = match node.kind() {
                "function_declaration"
                | "generator_function_declaration"
                | "function_signature" => "function",
                "class_declaration" | "abstract_class_declaration" => "class",
                "interface_declaration" => "interface",
                "type_alias_declaration" => "type",
                "enum_declaration" => "enum",
                "method_definition" | "abstract_method_signature" => "method",
                "public_field_definition" | "field_definition" => return class_field(node),
                "variable_declarator" => return variable(node),
                _ => return None,
            };
            named(kind, wrapped("export_statement"))
        }
    }
}

/// `handle = () => {}` inside a class is a method in all but syntax.
fn class_field(node: Node<'_>) -> Option<Declared<'_>> {
    let value = node.child_by_field_name("value")?;
    is_function_value(value.kind()).then_some(())?;
    Some(Declared {
        kind: "method",
        name: node
            .child_by_field_name("name")
            .or_else(|| node.child_by_field_name("property"))?,
        body: value.child_by_field_name("body"),
        value: None,
        outer: node,
    })
}

/// The function a variable holds, also through a wrapper such as
/// `useCallback(() => …)` or `memo(function …)`.
fn function_in(value: Node<'_>) -> Option<Node<'_>> {
    if is_function_value(value.kind()) {
        return Some(value);
    }
    if value.kind() != "call_expression" {
        return None;
    }
    value
        .child_by_field_name("arguments")?
        .named_child(0)
        .filter(|argument| is_function_value(argument.kind()))
}

/// A variable is a symbol when it holds a function or lives at module level.
fn variable(node: Node<'_>) -> Option<Declared<'_>> {
    let name = node
        .child_by_field_name("name")
        .filter(|name| name.kind() == "identifier")?;
    let declaration = node.parent()?;
    let outer = declaration
        .parent()
        .filter(|parent| parent.kind() == "export_statement")
        .unwrap_or(declaration);
    let value = node.child_by_field_name("value");
    let function = value.and_then(function_in);
    let module_level = outer.parent().is_some_and(|p| p.kind() == "program");
    if function.is_none() && !module_level {
        return None;
    }
    Some(Declared {
        kind: if function.is_some() {
            "function"
        } else {
            "const"
        },
        name,
        body: function.and_then(|value| value.child_by_field_name("body")),
        value: value.filter(|_| function.is_none()),
        outer,
    })
}

/// The type an `impl` block or a Go receiver adds methods to.
fn container_of(node: Node<'_>, source: &str, lang: Lang) -> Option<String> {
    let bare = |text: &str| {
        let text = text.trim_start_matches(['&', '*', '(']).trim();
        let end = text.find(['<', '[', ')', ' ']).unwrap_or(text.len());
        let last = text[..end].rsplit("::").next().unwrap_or_default();
        (!last.is_empty()).then(|| last.to_string())
    };
    match (lang, node.kind()) {
        (Lang::Rust, "impl_item") => bare(node_text(node.child_by_field_name("type")?, source)),
        (Lang::Go, "method_declaration") => {
            let receiver = node.child_by_field_name("receiver")?;
            let parameter = receiver.named_child(0)?;
            bare(node_text(parameter.child_by_field_name("type")?, source))
        }
        _ => None,
    }
}

/// `test("name", …)` and its relatives: the name says more than the file.
fn test_block(node: Node<'_>, source: &str, lang: Lang) -> Option<String> {
    if !matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript)
        || node.kind() != "call_expression"
    {
        return None;
    }
    let callee = node_text(node.child_by_field_name("function")?, source);
    let base = callee.split('.').next().unwrap_or_default();
    if !matches!(base, "test" | "it" | "describe") {
        return None;
    }
    let title = node.child_by_field_name("arguments")?.named_child(0)?;
    matches!(title.kind(), "string" | "template_string").then(|| {
        one_line(
            node_text(title, source).trim_matches(['"', '\'', '`']),
            MAX_USE_CHARS / 2,
        )
    })
}

fn is_attribute_or_comment(node: Node<'_>) -> bool {
    node.kind().contains("comment") || matches!(node.kind(), "attribute_item" | "decorator")
}

/// First node of the doc comments and attributes glued to a declaration.
fn with_leading_docs<'t>(outer: Node<'t>, source: &str) -> Node<'t> {
    let mut first = outer;
    while let Some(previous) = first.prev_sibling() {
        let starts_its_line = source[..previous.start_byte()]
            .rsplit('\n')
            .next()
            .is_some_and(|before| before.trim().is_empty());
        let adjacent = previous.end_position().row + 1 >= first.start_position().row;
        if !is_attribute_or_comment(previous) || !starts_its_line || !adjacent {
            break;
        }
        first = previous;
    }
    first
}

/// Rust marks tests with attributes: `#[test]`, `#[tokio::test]` and the
/// `#[cfg(test)]` module.
fn has_test_attribute(node: Node<'_>, source: &str) -> bool {
    let mut current = node.prev_sibling();
    while let Some(previous) = current.filter(|n| is_attribute_or_comment(*n)) {
        if previous.kind() == "attribute_item" {
            let text = node_text(previous, source);
            if text.contains("cfg(test)") || text.contains("test]") || text.contains("test(") {
                return true;
            }
        }
        current = previous.prev_sibling();
    }
    false
}

fn is_name_node(kind: &str) -> bool {
    matches!(
        kind,
        "identifier"
            | "type_identifier"
            | "field_identifier"
            | "property_identifier"
            | "shorthand_property_identifier"
            | "shorthand_property_identifier_pattern"
            | "shorthand_field_identifier"
    )
}

fn is_import(kind: &str) -> bool {
    matches!(
        kind,
        "use_declaration"
            | "import_statement"
            | "import_from_statement"
            | "import_declaration"
            | "export_clause"
    )
}

fn receiver_before(source: &str, start: usize) -> Receiver {
    let word_before = |text: &str| -> String {
        let reversed: String = text
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        reversed.chars().rev().collect()
    };
    let before = source[..start].trim_end();
    if let Some(path) = before.strip_suffix("::") {
        // `Vec::<T>::new`: the type arguments are not part of the name.
        let path = path.strip_suffix('>').map_or(path, |rest| {
            rest.rfind("::<").map_or(rest, |open| &rest[..open])
        });
        let first = path
            .rsplit(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | ':')))
            .next()
            .unwrap_or_default();
        if is_std_path(first) {
            return Receiver::External;
        }
        let segment = word_before(path);
        return if segment == "Self" {
            Receiver::Own
        } else {
            Receiver::Path(segment)
        };
    }
    match before.strip_suffix('.').map(str::trim_end) {
        Some(value) if !value.ends_with('.') => {
            if matches!(word_before(value).as_str(), "self" | "this") {
                Receiver::Own
            } else {
                Receiver::Member
            }
        }
        _ => Receiver::None,
    }
}

fn is_std_path(path: &str) -> bool {
    matches!(
        path.trim_start_matches("::").split("::").next(),
        Some("std" | "core" | "alloc")
    )
}

fn line_at(source: &str, byte: usize) -> &str {
    let start = source[..byte].rfind('\n').map_or(0, |at| at + 1);
    let end = source[byte..]
        .find('\n')
        .map_or(source.len(), |at| byte + at);
    &source[start..end]
}

/// Preorder walk without recursion: a deeply nested file cannot exhaust the
/// stack.
fn advance(cursor: &mut TreeCursor<'_>) -> bool {
    if cursor.goto_first_child() {
        return true;
    }
    loop {
        if cursor.goto_next_sibling() {
            return true;
        }
        if !cursor.goto_parent() {
            return false;
        }
    }
}

/// The members of a class or a trait that are not symbols of their own.
fn fields_of(declared: &Declared<'_>, source: &str, lang: Lang) -> String {
    let Some(body) = declared
        .body
        .filter(|_| matches!(declared.kind, "class" | "trait"))
    else {
        return String::new();
    };
    let is_docstring = |node: Node<'_>| {
        node.kind() == "expression_statement"
            && node.named_child(0).is_some_and(|c| c.kind() == "string")
    };
    let mut cursor = body.walk();
    let members: Vec<&str> = body
        .named_children(&mut cursor)
        .filter(|node| {
            !node.kind().contains("comment")
                && node.kind() != "decorated_definition"
                && !is_docstring(*node)
                && self::declared(*node, lang).is_none()
        })
        .map(|node| node_text(node, source))
        .collect();
    one_line(&members.join("\n"), usize::MAX)
}

fn definition(
    declared: &Declared<'_>,
    node: Node<'_>,
    source: &str,
    path: &str,
    scopes: &[Scope],
    around: Option<&Scope>,
    test: bool,
) -> Definition {
    let name = name_text(declared.name, source).to_string();
    let first = with_leading_docs(declared.outer, source);
    let signature_end = declared
        .body
        .or(declared.value)
        .map_or(declared.outer.end_byte(), |after| after.start_byte());
    let signature = source
        .get(declared.outer.start_byte()..signature_end)
        .unwrap_or_default()
        .trim_end()
        .trim_end_matches(['{', ':', ';', '='])
        .trim_end_matches("=>")
        .trim_end();
    let mut names: Vec<&str> = scopes
        .iter()
        .filter_map(|scope| scope.name.as_deref())
        .collect();
    // The receiver's type of a Go method is not a scope yet.
    let owner = around.and_then(|scope| scope.owner.clone());
    if let Some(owner) = owner.as_deref()
        && names.last() != Some(&owner)
        && scopes.is_empty()
    {
        names.push(owner);
    }
    let mut qualified = names.join("::");
    if !qualified.is_empty() {
        qualified.push_str("::");
    }
    qualified.push_str(&name);
    Definition {
        file: path.to_string(),
        kind: declared.kind,
        qualified,
        signature: one_line(signature, MAX_SIGNATURE_CHARS),
        full_signature: one_line(signature, usize::MAX),
        fields: Lang::from_path(Path::new(path))
            .map_or_else(String::new, |lang| fields_of(declared, source, lang)),
        start_line: first.start_position().row + 1,
        line: declared.name.start_position().row + 1,
        end_line: node
            .end_position()
            .row
            .max(declared.outer.end_position().row)
            + 1,
        test,
        local: scopes.iter().any(|scope| scope.function),
        container: owner,
        in_trait: around.is_some_and(|scope| scope.is_trait),
        name_start: declared.name.start_byte(),
        span: (declared.outer.start_byte(), declared.outer.end_byte()),
        name,
    }
}

fn parse(source: &str, lang: Lang) -> CoreResult<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser
        .set_language(&lang.grammar())
        .map_err(|err| CoreError::Validation(format!("tree-sitter language: {err}")))?;
    parser
        .parse(source, None)
        .ok_or_else(|| CoreError::Validation("tree-sitter cannot parse the file".to_string()))
}

/// A file being walked, with what never changes along the way.
struct Walk<'a> {
    path: &'a str,
    source: &'a str,
    lang: Lang,
    test_file: bool,
}

impl Walk<'_> {
    /// The scopes a node opens, and the symbol it declares.
    fn enter(&self, node: Node<'_>, scopes: &[Scope]) -> (Vec<Scope>, Option<Definition>) {
        let (source, lang) = (self.source, self.lang);
        let parent_test = scopes.last().is_some_and(|scope| scope.test);
        let scope = |test: bool| Scope {
            end: node.end_byte(),
            test,
            ..Scope::default()
        };
        let members_of = |owner: String, test: bool| Scope {
            name: Some(owner.clone()),
            owner: Some(owner),
            ..scope(test)
        };
        if let Some(declaration) = declared(node, lang) {
            let test = self.test_file
                || parent_test
                || (lang == Lang::Rust && has_test_attribute(node, source));
            // A Go method names its type in the receiver, not around it.
            let mut opened: Vec<Scope> = container_of(node, source, lang)
                .map(|owner| members_of(owner, test))
                .into_iter()
                .collect();
            let around = opened.last().or_else(|| parent_of(scopes));
            let symbol = definition(&declaration, node, source, self.path, scopes, around, test);
            let is_type = matches!(symbol.kind, "class" | "trait" | "interface");
            opened.push(Scope {
                name: Some(symbol.name.clone()),
                owner: is_type.then(|| symbol.name.clone()),
                is_trait: symbol.kind == "trait",
                function: is_callable(symbol.kind),
                ..scope(test)
            });
            return (opened, Some(symbol));
        }
        let opened = if let Some(owner) = container_of(node, source, lang) {
            Some(Scope {
                is_trait: node.child_by_field_name("trait").is_some(),
                ..members_of(owner, parent_test)
            })
        } else if let Some(title) = test_block(node, source, lang) {
            Some(Scope {
                name: Some(title),
                function: true,
                ..scope(true)
            })
        } else if is_import(node.kind()) {
            let std = node
                .child_by_field_name("argument")
                .is_some_and(|tree| is_std_path(node_text(tree, source)));
            Some(Scope {
                import: Some(if std { Origin::Std } else { Origin::Other }),
                ..scope(parent_test)
            })
        } else if lang == Lang::Rust && node.kind() == "mod_item" {
            Some(scope(parent_test || has_test_attribute(node, source)))
        } else {
            None
        };
        (opened.into_iter().collect(), None)
    }

    fn occurrence(&self, node: Node<'_>, scopes: &[Scope]) -> Occurrence {
        let import = scopes.iter().rev().find_map(|scope| scope.import);
        Occurrence {
            name: name_text(node, self.source).to_string(),
            site: UseSite {
                file: self.path.to_string(),
                line: node.start_position().row + 1,
                within: parent_of(scopes).and_then(|scope| scope.name.clone()),
                text: one_line(line_at(self.source, node.start_byte()), MAX_USE_CHARS),
                test: self.test_file || scopes.last().is_some_and(|scope| scope.test),
                import: import.is_some(),
            },
            receiver: if import == Some(Origin::Std) {
                Receiver::External
            } else {
                receiver_before(self.source, node.start_byte())
            },
            owner: scopes.iter().rev().find_map(|scope| scope.owner.clone()),
            lang: Some(self.lang),
        }
    }
}

/// The innermost scope with a name.
fn parent_of(scopes: &[Scope]) -> Option<&Scope> {
    scopes.iter().rev().find(|scope| scope.name.is_some())
}

fn scan(path: &str, source: &str, lang: Lang, names: &HashSet<&str>) -> CoreResult<Scan> {
    let tree = parse(source, lang)?;
    let mut cursor = tree.walk();
    let mut found = Scan::default();
    let mut scopes: Vec<Scope> = Vec::new();
    let mut declared_names = HashSet::new();
    let walk = Walk {
        path,
        source,
        lang,
        test_file: is_test_path(path),
    };
    loop {
        let node = cursor.node();
        while scopes.last().is_some_and(|s| s.end <= node.start_byte()) {
            scopes.pop();
        }
        if is_name_node(node.kind()) {
            if names.contains(name_text(node, source))
                && !declared_names.contains(&node.start_byte())
            {
                found.uses.push(walk.occurrence(node, &scopes));
            }
        } else {
            let (opened, symbol) = walk.enter(node, &scopes);
            scopes.extend(opened);
            if let Some(symbol) = symbol {
                declared_names.insert(symbol.name_start);
                found.definitions.push(symbol);
            }
        }
        if !advance(&mut cursor) {
            break;
        }
    }
    // `use std::process::Command` settles every bare `Command` of the file.
    let external: HashSet<String> = found
        .uses
        .iter()
        .filter(|found| found.site.import && found.receiver == Receiver::External)
        .map(|found| found.name.clone())
        .collect();
    found.uses.retain(|found| {
        found.receiver != Receiver::External
            && !(external.contains(&found.name) && found.receiver == Receiver::None)
    });
    Ok(found)
}

fn is_callable(kind: &str) -> bool {
    matches!(kind, "fn" | "def" | "func" | "function" | "method")
}

/// TypeScript and JavaScript, also inside templates, call each other; the
/// other languages only share names by accident.
fn same_family(a: Lang, b: Option<Lang>) -> bool {
    let web = |lang| matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript);
    b.map_or(web(a), |b| a == b || (web(a) && web(b)))
}

impl Occurrence {
    /// Whether a use found by name can be a use of this definition.
    fn can_be(&self, definition: &Definition) -> bool {
        let Some(lang) = Lang::from_path(Path::new(&definition.file)) else {
            return false;
        };
        if self.name != definition.name || !same_family(lang, self.lang) {
            return false;
        }
        if lang == Lang::Rust && !reaches(definition, &self.site.file) {
            return false;
        }
        if self.site.import || self.lang.is_none() {
            return true;
        }
        let member = definition.container.is_some();
        let rust = lang == Lang::Rust;
        match &self.receiver {
            Receiver::External => false,
            // Only a type's own body says `self`; a trait's default methods
            // are reached from every type that implements it.
            Receiver::Own => {
                member && (!rust || definition.in_trait || self.owner == definition.container)
            }
            Receiver::Path(owner) if member => definition.container.as_ref() == Some(owner),
            // A module path is lowercase; `Type::name` belongs to that type.
            Receiver::Path(owner) => !owner.starts_with(char::is_uppercase),
            // Without `self` a Rust function cannot be called on a value.
            Receiver::Member if rust => member && definition.full_signature.contains("self"),
            Receiver::Member => true,
            Receiver::None => !member,
        }
    }
}

/// Whether a Rust item is visible from a file: a private one only is from its
/// own module and the modules under it.
fn reaches(definition: &Definition, file: &str) -> bool {
    if definition.file == file
        || definition.in_trait
        || definition.kind == "macro"
        || definition.signature.starts_with("pub")
    {
        return true;
    }
    let module = definition.file.trim_end_matches(".rs");
    let folder = match module.rsplit_once('/') {
        Some((parent, "mod" | "lib" | "main")) => parent,
        _ => module,
    };
    file.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// What the source of a definition calls or mentions as a type, in order.
fn mentioned(definition: &Definition, source: &str, lang: Lang) -> CoreResult<Vec<Occurrence>> {
    let tree = parse(source, lang)?;
    let mut cursor = tree.walk();
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    loop {
        let node = cursor.node();
        let inside = node.start_byte() >= definition.span.0 && node.end_byte() <= definition.span.1;
        if inside && is_name_node(node.kind()) {
            let name = name_text(node, source);
            let after = source[node.end_byte()..].trim_start();
            let called = after.starts_with(['(', '<']) || after.starts_with("::<");
            let capitalized = name.starts_with(char::is_uppercase);
            let receiver = receiver_before(source, node.start_byte());
            let common = receiver == Receiver::Member && COMMON_METHODS.contains(&name);
            if (called || capitalized)
                && !common
                && name != definition.name
                && seen.insert(name.to_string())
            {
                found.push(Occurrence {
                    name: name.to_string(),
                    site: UseSite {
                        file: definition.file.clone(),
                        line: node.start_position().row + 1,
                        within: None,
                        text: String::new(),
                        test: definition.test,
                        import: false,
                    },
                    receiver,
                    owner: definition.container.clone(),
                    lang: Some(lang),
                });
            }
        }
        if !advance(&mut cursor) {
            break;
        }
    }
    Ok(found)
}

/// Runs `work` over `items` on every core and keeps the order.
fn in_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let size = items.len().div_ceil(threads).max(1);
    let work = &work;
    std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .chunks(size)
            .map(|chunk| scope.spawn(move || chunk.iter().map(work).collect::<Vec<_>>()))
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| match handle.join() {
                Ok(results) => results,
                Err(panic) => std::panic::resume_unwind(panic),
            })
            .collect()
    })
}

fn read_bounded(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_FILE_BYTES).then_some(bytes)
}

fn is_searchable(path: &str) -> bool {
    Lang::from_path(Path::new(path)).is_some()
        || Path::new(path)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| TEMPLATE_EXTENSIONS.contains(&ext))
}

/// Text that can declare one of `names`, so only those files are parsed.
fn declaration_pattern(names: &[String]) -> CoreResult<Regex> {
    let names = whole_words(names.iter().map(String::as_str));
    Regex::new(&format!(
        r"(?m)\b(?:fn|struct|enum|union|trait|type|const|static|let|var|def|class|interface|function\*?|func(?:\s*\([^)]*\))?|macro_rules!)\s+(?:r#)?{names}|(?:^|[{{}};,)])\s*(?:(?:public|private|protected|static|async|override|readonly|get|set)\s+)*\*?{names}\s*(?:[(<=]|:)"
    ))
    .map_err(|err| CoreError::Validation(format!("cannot search these names: {err}")))
}

/// Every symbol a file declares, in order.
///
/// # Errors
///
/// Returns an error if the language is not supported or the file cannot be
/// parsed.
pub fn outline(path: &str, source: &str) -> CoreResult<Vec<Definition>> {
    let lang = Lang::from_path(Path::new(path)).ok_or_else(|| {
        CoreError::Validation(format!(
            "{path}: only Rust, Python, TypeScript, JavaScript and Go have an outline"
        ))
    })?;
    Ok(scan(path, source, lang, &HashSet::new())?.definitions)
}

impl Workspace {
    /// Reads every supported source file under `root` that Git does not
    /// ignore.
    #[must_use]
    pub fn load(root: &Path) -> Self {
        let mut paths = Vec::new();
        for entry in WalkBuilder::new(root)
            .hidden(false)
            .filter_entry(|entry| entry.file_name() != ".git")
            .build()
            .flatten()
        {
            let is_file = entry.file_type().is_some_and(|kind| kind.is_file());
            let relative = entry.path().strip_prefix(root).ok().and_then(Path::to_str);
            if let Some(relative) = relative.filter(|path| is_file && is_searchable(path)) {
                paths.push((relative.replace('\\', "/"), entry.path().to_path_buf()));
            }
        }
        paths.sort();
        let files = in_parallel(&paths, |(relative, path)| {
            let bytes = read_bounded(path)?;
            Some(SourceFile {
                lang: Lang::from_path(path),
                text: decode_source(relative, &bytes)?,
                path: relative.clone(),
            })
        });
        Self {
            files: files.into_iter().flatten().collect(),
        }
    }

    #[must_use]
    pub fn source(&self, path: &str) -> Option<&str> {
        self.files
            .iter()
            .find(|file| file.path == path)
            .map(|file| file.text.as_str())
    }

    /// The source of a definition, doc comments included.
    #[must_use]
    pub fn body(&self, definition: &Definition) -> String {
        self.source(&definition.file)
            .map_or_else(String::new, |text| {
                text.lines()
                    .skip(definition.start_line - 1)
                    .take(definition.end_line + 1 - definition.start_line)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
    }

    fn definitions_named(&self, names: &[String]) -> CoreResult<Vec<Definition>> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let pattern = declaration_pattern(names)?;
        let wanted: HashSet<&str> = names.iter().map(String::as_str).collect();
        let candidates: Vec<&SourceFile> = self
            .files
            .iter()
            .filter(|file| file.lang.is_some())
            .collect();
        let scans = in_parallel(&candidates, |file| {
            let lang = file.lang.filter(|_| pattern.is_match(&file.text))?;
            scan(&file.path, &file.text, lang, &HashSet::new()).ok()
        });
        Ok(scans
            .into_iter()
            .flatten()
            .flat_map(|scan| scan.definitions)
            .filter(|definition| wanted.contains(definition.name.as_str()))
            .collect())
    }

    /// Definitions and uses of `names` in one pass over the files that
    /// contain any of them.
    fn occurrences(&self, names: &HashSet<&str>) -> CoreResult<(Vec<Definition>, Vec<Occurrence>)> {
        let word = Regex::new(&whole_words(names.iter().copied()))
            .map_err(|err| CoreError::Validation(format!("cannot search these names: {err}")))?;
        let scans = in_parallel(&self.files, |file| {
            if !word.is_match(&file.text) {
                return None;
            }
            match file.lang {
                Some(lang) => scan(&file.path, &file.text, lang, names).ok(),
                None => Some(template_uses(file, &word)),
            }
        });
        let mut definitions = Vec::new();
        let mut uses = Vec::new();
        for scan in scans.into_iter().flatten() {
            definitions.extend(
                scan.definitions
                    .into_iter()
                    .filter(|definition| names.contains(definition.name.as_str())),
            );
            uses.extend(scan.uses);
        }
        Ok((definitions, uses))
    }

    /// Everything about one symbol. `query` is a name (`save`), a qualified
    /// one (`Db::save`, `Db.save`), or either after a file (`src/db.rs:save`).
    ///
    /// # Errors
    ///
    /// Returns an error if the query is not a symbol name.
    pub fn lens(&self, query: &str) -> CoreResult<Lens> {
        let (file, symbol) = match query.split_once(':') {
            Some((file, symbol)) if is_searchable(file) => (Some(file), symbol),
            _ => (None, query),
        };
        let symbol = symbol
            .trim()
            .trim_end_matches("()")
            .replace('.', "::")
            .replace("r#", "");
        let name = symbol.rsplit("::").next().unwrap_or_default().to_string();
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
        {
            return Err(CoreError::Validation(format!(
                "`{query}` is not a symbol name: use a name, Type::name, a file or file:line"
            )));
        }
        let lens = self.lens_where(query, &name, |definition| {
            file.is_none_or(|file| definition.file == file)
                && (symbol == name
                    || definition.qualified == symbol
                    || definition.qualified.ends_with(&format!("::{symbol}")))
        })?;
        if !lens.definitions.is_empty() {
            return Ok(lens);
        }
        Ok(Lens {
            suggestions: self.suggestions(&name),
            ..lens
        })
    }

    fn lens_where(
        &self,
        query: &str,
        name: &str,
        wanted: impl Fn(&Definition) -> bool,
    ) -> CoreResult<Lens> {
        let (mut definitions, occurrences) = self.occurrences(&HashSet::from([name]))?;
        definitions.retain(wanted);
        // A test helper or a local with the same name is rarely the question.
        definitions.sort_by_key(|definition| (definition.test, definition.local));
        let uses = occurrences
            .into_iter()
            .filter(|found| definitions.iter().any(|d| found.can_be(d)))
            .map(|found| found.site)
            .collect();
        let depends_on = match definitions.first() {
            Some(definition) => self.dependencies(definition)?,
            None => Vec::new(),
        };
        Ok(Lens {
            query: query.to_string(),
            definitions,
            uses,
            depends_on,
            suggestions: Vec::new(),
        })
    }

    /// The innermost symbol that contains a line.
    ///
    /// # Errors
    ///
    /// Returns an error if the file is unknown, not supported, or has no
    /// symbol there.
    pub fn symbol_at(&self, path: &str, line: usize) -> CoreResult<Definition> {
        let source = self
            .source(path)
            .ok_or_else(|| CoreError::Validation(format!("no source file {path}")))?;
        outline(path, source)?
            .into_iter()
            .filter(|d| (d.start_line..=d.end_line).contains(&line))
            .min_by_key(|d| d.end_line - d.start_line)
            .ok_or_else(|| CoreError::Validation(format!("no symbol at {path}:{line}")))
    }

    /// The lens of the symbol at a position, which needs no name.
    ///
    /// # Errors
    ///
    /// Returns an error if there is no symbol there.
    pub fn lens_at(&self, path: &str, line: usize) -> CoreResult<Lens> {
        let at = self.symbol_at(path, line)?;
        self.lens_where(&format!("{path}:{line}"), &at.name, |d| {
            d.file == at.file && d.span == at.span
        })
    }

    fn dependencies(&self, definition: &Definition) -> CoreResult<Vec<Definition>> {
        let Some((source, lang)) = self
            .files
            .iter()
            .find(|file| file.path == definition.file)
            .and_then(|file| Some((file.text.as_str(), file.lang?)))
        else {
            return Ok(Vec::new());
        };
        let mentions = mentioned(definition, source, lang)?;
        let names: Vec<String> = mentions.iter().map(|found| found.name.clone()).collect();
        let found = self.definitions_named(&names)?;
        let inner: HashSet<&str> = found
            .iter()
            .filter(|d| d.local && d.file == definition.file)
            .filter(|d| (definition.start_line..=definition.end_line).contains(&d.line))
            .map(|d| d.name.as_str())
            .collect();
        // A name with several definitions could be any of them: say nothing
        // instead of guessing, unless one lives in the same file.
        Ok(mentions
            .iter()
            .filter(|mention| !inner.contains(mention.name.as_str()))
            .filter_map(|mention| {
                let possible: Vec<&Definition> = found
                    .iter()
                    .filter(|d| !d.local && (!d.test || definition.test) && mention.can_be(d))
                    .collect();
                let near: Vec<&&Definition> = possible
                    .iter()
                    .filter(|d| d.file == definition.file)
                    .collect();
                match (possible.as_slice(), near.as_slice()) {
                    ([only], _) => Some((*only).clone()),
                    (_, [near]) => Some((**near).clone()),
                    _ => None,
                }
            })
            .take(MAX_DEPENDENCIES)
            .collect())
    }

    /// Names that contain the wanted one, then names a few letters away.
    fn suggestions(&self, name: &str) -> Vec<Definition> {
        let plain = |name: &str| name.to_lowercase().replace('_', "");
        let wanted = plain(name);
        let allowed = wanted.chars().count() / 4;
        let scans = in_parallel(&self.files, |file| {
            scan(&file.path, &file.text, file.lang?, &HashSet::new()).ok()
        });
        let mut close: Vec<(usize, Definition)> = scans
            .into_iter()
            .flatten()
            .flat_map(|scan| scan.definitions)
            .filter(|definition| !definition.local)
            .filter_map(|definition| {
                let found = plain(&definition.name);
                let distance = if found.contains(&wanted) {
                    0
                } else {
                    edit_distance(&found, &wanted)
                };
                (distance <= allowed).then_some((distance, definition))
            })
            .collect();
        close
            .sort_by_key(|(distance, d)| (*distance, d.test, d.name.len(), d.file.clone(), d.line));
        close.truncate(MAX_SUGGESTIONS);
        close
            .into_iter()
            .map(|(_, definition)| definition)
            .collect()
    }

    /// What a set of edits reaches. `before` holds each changed file with its
    /// previous text, `None` for a new one.
    ///
    /// # Errors
    ///
    /// Returns an error if the names of the changed symbols cannot be
    /// searched.
    pub fn impact(&self, before: &BTreeMap<String, Option<String>>) -> CoreResult<Vec<Change>> {
        let mut changes: Vec<(ChangeKind, Definition, String)> = Vec::new();
        for (path, old) in before {
            let old = declared_text(path, old.as_deref());
            let new = declared_text(path, self.source(path));
            changes.extend(compare(&old, &new));
        }
        let mut changes = pair_moves(changes);
        changes.sort_by(|a, b| (&a.1.file, a.1.line).cmp(&(&b.1.file, b.1.line)));
        let names: HashSet<&str> = changes.iter().map(|(_, d, _)| d.name.as_str()).collect();
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let (definitions, occurrences) = self.occurrences(&names)?;
        let touched: Vec<(String, usize, usize)> = changes
            .iter()
            .filter(|(kind, _, _)| *kind != ChangeKind::Removed)
            .map(|(_, d, _)| (d.file.clone(), d.start_line, d.end_line))
            .collect();
        let is_touched = |site: &UseSite| {
            touched
                .iter()
                .any(|(file, from, to)| *file == site.file && (*from..=*to).contains(&site.line))
        };
        Ok(changes
            .iter()
            .map(|(kind, d, _)| {
                // A use of a removed symbol may mean another one like it.
                let others: Vec<&Definition> = definitions
                    .iter()
                    .filter(|other| *kind == ChangeKind::Removed && identity(other) == identity(d))
                    .collect();
                let mine = || {
                    occurrences.iter().filter(|found| {
                        found.can_be(d) && !others.iter().any(|other| found.can_be(other))
                    })
                };
                let breaks_callers = matches!(kind, ChangeKind::Signature | ChangeKind::Removed);
                Change {
                    kind: *kind,
                    definition: d.clone(),
                    untouched_uses: mine()
                        .filter(|found| breaks_callers && !is_touched(&found.site))
                        .map(|found| found.site.clone())
                        .collect(),
                    uses: mine().filter(|found| !found.site.import).count(),
                    tests: mine()
                        .filter(|found| found.site.test && !found.site.import && !d.test)
                        .map(|found| found.site.clone())
                        .collect(),
                }
            })
            .collect())
    }
}

fn template_uses(file: &SourceFile, word: &Regex) -> Scan {
    let uses = file
        .text
        .lines()
        .enumerate()
        .flat_map(|(index, line)| {
            word.find_iter(line).map(move |found| {
                let site = UseSite {
                    file: file.path.clone(),
                    line: index + 1,
                    within: None,
                    text: one_line(line, MAX_USE_CHARS),
                    test: is_test_path(&file.path),
                    import: line.trim_start().starts_with("import "),
                };
                Occurrence {
                    name: found.as_str().to_string(),
                    site,
                    receiver: Receiver::None,
                    owner: None,
                    lang: None,
                }
            })
        })
        .collect();
    Scan {
        definitions: Vec::new(),
        uses,
    }
}

type Declarations = BTreeMap<(String, &'static str), Vec<(Definition, String)>>;

fn declared_text(path: &str, source: Option<&str>) -> Declarations {
    let mut found = Declarations::new();
    let Some(source) = source else {
        return found;
    };
    for definition in outline(path, source).unwrap_or_default() {
        if definition.local {
            continue;
        }
        // The members of a type report their own changes.
        let text = if matches!(definition.kind, "class" | "trait") {
            format!("{} {}", definition.full_signature, definition.fields)
        } else {
            let (start, end) = definition.span;
            source.get(start..end).unwrap_or_default().to_string()
        };
        found
            .entry((definition.qualified.clone(), definition.kind))
            .or_default()
            .push((definition, text));
    }
    found
}

/// What makes a symbol the same one in another file or module.
fn identity(definition: &Definition) -> (Option<&str>, &str, &str) {
    (
        definition.container.as_deref(),
        &definition.name,
        definition.kind,
    )
}

/// How a declaration that is still there changed.
fn change_of(old: &[&Definition], new: &Definition) -> ChangeKind {
    let same_signature = old.iter().any(|d| d.full_signature == new.full_signature);
    // Fields and variants are the contract of a type.
    let is_shape = matches!(
        new.kind,
        "struct" | "enum" | "union" | "interface" | "type" | "class" | "trait"
    );
    if same_signature && !is_shape {
        ChangeKind::Body
    } else {
        ChangeKind::Signature
    }
}

type Edit = (ChangeKind, Definition, String);

/// A symbol removed from one file and added to another moved: it only counts
/// when its text changed on the way.
fn pair_moves(edits: Vec<Edit>) -> Vec<Edit> {
    let (removed, mut rest): (Vec<Edit>, Vec<Edit>) = edits
        .into_iter()
        .partition(|(kind, _, _)| *kind == ChangeKind::Removed);
    for (kind, old, text) in removed {
        let target = rest.iter().position(|(kind, new, _)| {
            *kind == ChangeKind::Added && new.file != old.file && identity(new) == identity(&old)
        });
        match target {
            Some(at) if rest[at].2 == text => {
                rest.remove(at);
            }
            Some(at) => rest[at].0 = change_of(&[&old], &rest[at].1),
            None => rest.push((kind, old, text)),
        }
    }
    rest
}

fn compare(old: &Declarations, new: &Declarations) -> Vec<Edit> {
    let keys: BTreeSet<_> = old.keys().chain(new.keys()).collect();
    let mut changes = Vec::new();
    let all = |kind: ChangeKind, declared: &[(Definition, String)]| -> Vec<Edit> {
        declared
            .iter()
            .map(|(d, text)| (kind, d.clone(), text.clone()))
            .collect()
    };
    for key in keys {
        match (old.get(key), new.get(key)) {
            (Some(old), None) => changes.extend(all(ChangeKind::Removed, old)),
            (None, Some(new)) => changes.extend(all(ChangeKind::Added, new)),
            (Some(old), Some(new)) => {
                let before: Vec<&Definition> = old.iter().map(|(d, _)| d).collect();
                // An overload that is gone breaks the callers that used it.
                let lost = old.len() > new.len();
                let mut edited: Vec<&(Definition, String)> = new
                    .iter()
                    .filter(|(_, text)| !old.iter().any(|(_, before)| before == text))
                    .collect();
                if lost && edited.is_empty() {
                    edited.extend(new.last());
                }
                changes.extend(edited.into_iter().map(|(definition, text)| {
                    let kind = if lost {
                        ChangeKind::Signature
                    } else {
                        change_of(&before, definition)
                    };
                    (kind, definition.clone(), text.clone())
                }));
            }
            (None, None) => {}
        }
    }
    changes
}
