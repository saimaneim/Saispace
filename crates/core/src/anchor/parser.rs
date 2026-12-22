//! Tree-sitter extraction for the four supported language families.
//!
//! Each language has a small query that captures the nodes that may be
//! symbols. Field access and an ancestor walk then build the kind, qualified
//! name, signature and body, so grammar updates do not require a new query for
//! every field.

use super::tokens::{Token, body_hash, content_hash, signature_hash};

use crate::error::{CoreError, CoreResult};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use tree_sitter::{Language, Node, Parser, Query, QueryCursor, StreamingIterator, TreeCursor};

pub const PARSER_VERSION: &str = "tree-sitter-0.27.2/rust-0.24.2/python-0.25.0/\
typescript-0.23.2/javascript-0.25.0/go-0.25.0/tokens-45";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lang {
    Rust,
    Python,
    TypeScript,
    Tsx,
    JavaScript,
    Go,
}

impl Lang {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "rust" => Some(Self::Rust),
            "python" => Some(Self::Python),
            "typescript" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "javascript" => Some(Self::JavaScript),
            "go" => Some(Self::Go),
            _ => None,
        }
    }

    #[must_use]
    pub fn from_path(path: &Path) -> Option<Self> {
        match path.extension().and_then(|ext| ext.to_str()) {
            Some("rs") => Some(Self::Rust),
            Some("py") => Some(Self::Python),
            Some("ts" | "mts" | "cts") => Some(Self::TypeScript),
            Some("tsx") => Some(Self::Tsx),
            Some("js" | "jsx" | "mjs" | "cjs") => Some(Self::JavaScript),
            Some("go") => Some(Self::Go),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::JavaScript => "javascript",
            Self::Go => "go",
        }
    }

    pub(crate) fn grammar(self) -> Language {
        match self {
            Self::Rust => Language::new(tree_sitter_rust::LANGUAGE),
            Self::Python => Language::new(tree_sitter_python::LANGUAGE),
            Self::TypeScript => Language::new(tree_sitter_typescript::LANGUAGE_TYPESCRIPT),
            Self::Tsx => Language::new(tree_sitter_typescript::LANGUAGE_TSX),
            Self::JavaScript => Language::new(tree_sitter_javascript::LANGUAGE),
            Self::Go => Language::new(tree_sitter_go::LANGUAGE),
        }
    }

    fn query(self) -> &'static str {
        match self {
            Self::Rust => {
                "[(function_item) (function_signature_item) (struct_item) (trait_item)] @symbol"
            }
            Self::Python => "[(function_definition) (class_definition)] @symbol",
            Self::TypeScript | Self::Tsx => {
                "[(function_declaration) (generator_function_declaration) (function_signature) (method_definition) (abstract_method_signature) (method_signature) (class_declaration) (abstract_class_declaration) (variable_declarator name: (identifier))] @symbol"
            }
            Self::JavaScript => {
                "[(function_declaration) (generator_function_declaration) (method_definition) (class_declaration) (variable_declarator name: (identifier))] @symbol"
            }
            Self::Go => {
                "[(function_declaration) (method_declaration) (type_declaration (type_spec) @symbol)] @symbol"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSymbol {
    pub file_path: String,
    pub lang: Lang,
    pub kind: String,
    pub qualified_name: String,
    pub start_byte: i64,
    pub end_byte: i64,
    pub start_line: i64,
    pub end_line: i64,
    pub content_hash: String,
    pub signature_hash: String,
    pub body_hash: String,
}

/// Python may be Latin-1 with a supported encoding cookie; every other source
/// must be UTF-8. A declared or detected encoding we cannot decode returns
/// `None`: unverifiable, not fresh.
#[must_use]
pub fn decode_source(path: &str, bytes: &[u8]) -> Option<String> {
    decode_source_with_offsets(path, bytes).map(|(text, _)| text)
}

/// Like [`decode_source`], and an offset map when decoding expanded bytes:
/// entry `i` is the original-file byte offset of decoded UTF-8 byte `i`.
#[must_use]
pub fn decode_source_with_offsets(
    path: &str,
    bytes: &[u8],
) -> Option<(String, Option<Vec<usize>>)> {
    let extension = std::path::Path::new(path).extension();
    let is_python = extension.is_some_and(|ext| ext.eq_ignore_ascii_case("py"));
    let is_rust = extension.is_some_and(|ext| ext.eq_ignore_ascii_case("rs"));
    // A UTF-8 BOM makes Python require a UTF-8 cookie and skip the BOM itself.
    let (bytes, offset) = match bytes.strip_prefix(b"\xef\xbb\xbf") {
        Some(rest) => {
            if is_python && let Some(encoding) = python_encoding(rest) {
                // With a BOM CPython only accepts the canonical `utf-8`
                // spellings; the bare `utf8` alias is rejected.
                let canonical = canonical_encoding(&encoding);
                // CPython only accepts the canonical spellings after a BOM;
                // the decoder still accepts `utf8` without one.
                if canonical != "utf-8" && canonical != "utf-8-sig" {
                    return None;
                }
            }
            (rest, 3usize)
        }
        None => (bytes, 0),
    };
    let decoded = if is_python {
        if let Some(encoding) = python_encoding(bytes) {
            let encoding = canonical_encoding(&encoding);
            match encoding.as_str() {
                "latin-1" | "latin1" | "iso-8859-1" | "iso-latin-1" => Some(bytes_decoded(bytes)),
                "ascii" | "us-ascii" => bytes.is_ascii().then(|| (bytes_iter(bytes), None)),
                name if is_utf8_name(name) => std::str::from_utf8(bytes)
                    .ok()
                    .map(|text| (text.to_string(), None)),
                // Python accepts many aliases we do not implement: never guess.
                _ => None,
            }
        } else {
            // No cookie: Python would reject invalid UTF-8.
            std::str::from_utf8(bytes)
                .ok()
                .map(|text| (text.to_string(), None))
        }
    } else {
        // Rust, Go and TS/JS sources are UTF-8; never guess an encoding.
        Some(
            std::str::from_utf8(bytes)
                .ok()
                .map(|text| (text.to_string(), None)),
        )?
    }?;
    let (text, map) = decoded;
    let map = if offset == 0 {
        map
    } else {
        Some(match map {
            Some(map) => map.into_iter().map(|index| index + offset).collect(),
            None => (offset..=offset + text.len()).collect(),
        })
    };
    if is_python {
        Some(normalize_newlines(text, map, true))
    } else if is_rust {
        // Rust normalizes CRLF; a bare CR stays inside a line comment.
        Some(normalize_newlines(text, map, false))
    } else {
        Some((text, map))
    }
}

/// Python reads CRLF and CR as one LF. Parsing normalized text keeps a
/// line-ending conversion from breaking the tree; the map still points at the
/// original bytes.
fn normalize_newlines(
    text: String,
    map: Option<Vec<usize>>,
    bare_carriage_return: bool,
) -> (String, Option<Vec<usize>>) {
    if !text.contains('\r') {
        return (text, map);
    }
    let original = |index: usize| map.as_ref().map_or(index, |map| map[index]);
    let mut out = String::with_capacity(text.len());
    let mut new_map = Vec::with_capacity(text.len() + 1);
    let mut chars = text.char_indices().peekable();
    while let Some((index, character)) = chars.next() {
        if character == '\r' {
            let paired = matches!(chars.peek(), Some((_, '\n')));
            if paired {
                chars.next();
            }
            if paired || bare_carriage_return {
                out.push('\n');
                new_map.push(original(index));
                continue;
            }
        }
        let mut buffer = [0u8; 4];
        let encoded = character.encode_utf8(&mut buffer);
        for byte in 0..encoded.len() {
            new_map.push(original(index + byte));
        }
        out.push(character);
    }
    let end = map
        .as_ref()
        .and_then(|map| map.last().copied())
        .unwrap_or(text.len());
    new_map.push(end);
    (out, Some(new_map))
}

/// Byte-by-byte decoding with the original offset of every decoded byte.
fn bytes_decoded(bytes: &[u8]) -> (String, Option<Vec<usize>>) {
    let mut text = String::with_capacity(bytes.len());
    let mut map = Vec::with_capacity(bytes.len() + 1);
    for (index, &byte) in bytes.iter().enumerate() {
        let character = char::from(byte);
        let mut buffer = [0u8; 4];
        for _ in 0..character.encode_utf8(&mut buffer).len() {
            map.push(index);
        }
        text.push(character);
    }
    map.push(bytes.len());
    (text, Some(map))
}

fn bytes_iter(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

/// The cookie in one comment line: PEP 263 `coding:` and Vim's
/// `fileencoding=`. The earliest marker wins, as in Python.
fn canonical_encoding(name: &str) -> String {
    name.to_ascii_lowercase().replace('_', "-")
}

/// The spellings `CPython` accepts for UTF-8.
fn is_utf8_name(name: &str) -> bool {
    matches!(name, "utf-8" | "utf8" | "utf-8-sig")
}

fn encoding_in_line(line: &str) -> Option<String> {
    let rest = line.trim_start().strip_prefix('#')?;
    let mut start = 0usize;
    while start < rest.len() {
        let next = ["coding:", "coding=", "fileencoding="]
            .iter()
            .filter_map(|marker| {
                rest[start..]
                    .find(marker)
                    .map(|position| (start + position, *marker))
            })
            .min_by_key(|(position, _)| *position)?;
        let (position, marker) = next;
        let name: String = rest[position + marker.len()..]
            .trim_start_matches([' ', '\t'])
            .trim_end_matches("-*-")
            .trim_end_matches([' ', '\t'])
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        if !name.is_empty() {
            return Some(name);
        }
        start = position + marker.len();
    }
    None
}

/// Python honors the cookie on line one, or on line two when line one is
/// blank or a comment. Both lines are read whole, however long they are.
fn python_encoding(bytes: &[u8]) -> Option<String> {
    let head = bytes_iter(&bytes[..bytes.len().min(1024)]);
    // CR, CRLF and LF all end a physical line.
    let text = head.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = text.lines();
    let first = lines.next().unwrap_or_default();
    if let Some(encoding) = encoding_in_line(first) {
        return Some(encoding);
    }
    let first = first.trim();
    if !(first.is_empty() || first.starts_with('#')) {
        return None;
    }
    lines.next().and_then(encoding_in_line)
}

fn text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    &source[node.byte_range()]
}

/// The node's tokens with no separators, so `Foo< T >` and `Foo<T>` name the
/// same type and a formatting-only edit does not change a qualified name.
fn normalized_text(node: Node<'_>, source: &str, lang: Lang) -> String {
    let mut tokens = Vec::new();
    collect_tokens(node, source, node.end_byte(), 0, &mut tokens, lang);
    tokens
        .into_iter()
        .filter(|token| !token.kind.starts_with("node_"))
        .map(|token| token.text)
        .collect()
}

fn normalize_template_newlines(tokens: &mut [Token]) {
    for token in tokens {
        if token.text.contains('\r') {
            token.text = token.text.replace("\r\n", "\n").replace('\r', "\n");
        }
    }
}

/// Language-specific token normalization applied to both hashes.
fn normalize_tokens(lang: Lang, signature: &mut [Token], body: &mut [Token]) {
    match lang {
        Lang::Python => {
            normalize_python_quotes(signature);
            normalize_python_quotes(body);
            // Python reads CRLF and CR as LF, including inside literals.
            normalize_python_newlines(signature);
            normalize_python_newlines(body);
        }
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            normalize_python_quotes(signature);
            normalize_python_quotes(body);
            normalize_template_newlines(signature);
            normalize_template_newlines(body);
        }
        Lang::Go => {
            strip_raw_carriage_returns(signature);
            strip_raw_carriage_returns(body);
        }
        Lang::Rust => {}
    }
}

/// Python's universal newlines make CRLF and CR the same as LF.
fn normalize_python_newlines(tokens: &mut [Token]) {
    for token in tokens {
        if token.text.contains('\r') {
            token.text = token.text.replace("\r\n", "\n").replace('\r', "\n");
        }
    }
}

/// Go discards carriage returns inside a raw string literal.
fn strip_raw_carriage_returns(tokens: &mut [Token]) {
    for token in tokens {
        if token.kind.starts_with("raw_string_literal_content") {
            token.text = token.text.replace('\r', "");
        }
    }
}

/// Python treats `'ok'` and `"ok"` as the same value; keep prefixes such as
/// `b` or `f` and normalize only the delimiter quote.
fn normalize_python_quotes(tokens: &mut [Token]) {
    let mut raw_strings = Vec::new();
    for token in tokens {
        let quote_token =
            token.kind.starts_with("string_start") || token.kind.starts_with("string_end");
        if token.kind.starts_with("string_start") {
            let prefix = token.text.trim_end_matches(['\'', '"']);
            raw_strings.push(prefix.contains('r') || prefix.contains('R'));
        }
        if quote_token {
            let quotes = token
                .text
                .chars()
                .rev()
                .take_while(|c| *c == '\'' || *c == '"')
                .count();
            if quotes > 0 {
                token.text.truncate(token.text.len() - quotes);
                token.text.extend(std::iter::repeat_n('"', quotes));
            }
        } else if token.kind.starts_with("string_content")
            && !raw_strings.last().copied().unwrap_or(false)
        {
            // `'can\'t'` and `"can't"` are the same value; the escaped quote
            // must not survive the delimiter normalization.
            token.text = unescape_quotes(&token.text);
        }
        if token.kind.starts_with("string_end") {
            raw_strings.pop();
        }
    }
}

fn unescape_quotes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match chars.next() {
            Some(next @ ('"' | '\'')) => out.push(next),
            // Keep other escapes (including `\\`) byte-for-byte.
            Some(next) => {
                out.push('\\');
                out.push(next);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Tokens joined without padding around delimiters, so `Foo < T >` becomes
/// `Foo<T>` while `dyn A` keeps its word boundary.
fn token_name(node: Node<'_>, source: &str, lang: Lang) -> String {
    let mut tokens = Vec::new();
    collect_tokens(node, source, node.end_byte(), 0, &mut tokens, lang);
    let mut name = String::new();
    for token in tokens
        .into_iter()
        .filter(|token| !token.kind.starts_with("node_"))
    {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        if name.chars().next_back().is_some_and(word) && token.text.chars().next().is_some_and(word)
        {
            name.push(' ');
        }
        name.push_str(&token.text);
    }
    name
}

fn computed_name(node: Node<'_>, source: &str, lang: Lang) -> String {
    let mut tokens = Vec::new();
    collect_tokens(node, source, node.end_byte(), 0, &mut tokens, lang);
    tokens
        .into_iter()
        .filter(|token| {
            !token.kind.starts_with("node_")
                && !token.kind.starts_with("string_start")
                && !token.kind.starts_with("string_end")
        })
        .map(|token| format!("{}={}", token.kind, token.text))
        .collect::<Vec<_>>()
        .join(" ")
}

fn name_of(node: Node<'_>, source: &str, lang: Lang) -> Option<String> {
    if node.kind() == "type_declaration" {
        let spec = node.named_child(0)?;
        return spec.child_by_field_name("name").map(|name| {
            if name.kind() == "computed_property_name" {
                computed_name(name, source, lang)
            } else {
                text(name, source).to_string()
            }
        });
    }
    node.child_by_field_name("name").map(|name| {
        // `[ "run" ]` and `["run"]` name the same method, and `"run"` and
        // `'run'` name the same property.
        match name.kind() {
            "computed_property_name" => format!("computed:{}", computed_name(name, source, lang)),
            "string" => {
                let raw = text(name, source);
                let inner = raw.get(1..raw.len().saturating_sub(1)).unwrap_or(raw);
                if inner.starts_with('#') || inner.starts_with('"') || inner.starts_with('\'') {
                    format!("key:{inner}")
                } else {
                    inner.to_string()
                }
            }
            _ => {
                let raw = text(name, source);
                if lang == Lang::Rust {
                    raw.strip_prefix("r#").unwrap_or(raw).to_string()
                } else {
                    raw.to_string()
                }
            }
        }
    })
}

fn has_method_parent(node: Node<'_>, lang: Lang) -> bool {
    let mut cursor = node.parent();
    while let Some(parent) = cursor {
        if matches!(
            lang,
            Lang::Python | Lang::TypeScript | Lang::Tsx | Lang::JavaScript
        ) && matches!(
            parent.kind(),
            "function_definition" | "function_declaration" | "method_definition"
        ) {
            return false;
        }
        let method_parent = match lang {
            Lang::Rust => matches!(parent.kind(), "impl_item" | "trait_item"),
            Lang::Python => parent.kind() == "class_definition",
            Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
                matches!(
                    parent.kind(),
                    "class_declaration" | "abstract_class_declaration" | "class"
                )
            }
            Lang::Go => false,
        };
        if method_parent {
            return true;
        }
        cursor = parent.parent();
    }
    false
}

fn ancestor_name(node: Node<'_>, source: &str, lang: Lang) -> Option<String> {
    let mut cursor = node.parent();
    while let Some(parent) = cursor {
        let name = match (lang, parent.kind()) {
            (Lang::Rust, "impl_item") => {
                let target = parent
                    .child_by_field_name("type")
                    .map(|node| token_name(node, source, lang));
                let trait_name = parent
                    .child_by_field_name("trait")
                    .map(|node| token_name(node, source, lang));
                match (target, trait_name) {
                    // Two impls of different traits for one type both contain
                    // `fmt`; `<X as Display>` keeps them apart.
                    (Some(target), Some(trait_name)) => Some(format!("<{target} as {trait_name}>")),
                    (Some(target), None) => Some(target),
                    _ => None,
                }
            }
            (Lang::Rust, "mod_item" | "trait_item" | "struct_item" | "enum_item") => parent
                .child_by_field_name("type")
                .or_else(|| parent.child_by_field_name("name"))
                .map(|node| normalized_text(node, source, lang)),
            (
                Lang::Python | Lang::TypeScript | Lang::Tsx | Lang::JavaScript,
                "class_definition"
                | "class_declaration"
                | "abstract_class_declaration"
                | "class"
                | "interface_declaration",
            ) => {
                // The owning class decides the method name even when it is
                // anonymous: never borrow an outer class's key.
                return name_of(parent, source, lang);
            }
            (Lang::Python | Lang::Rust, "function_definition" | "function_item") => {
                name_of(parent, source, lang)
            }
            // A Go `type_spec` is named by itself: siblings in a grouped
            // `type (...)` must not become its namespace.
            _ => None,
        };
        if let Some(name) = name {
            return Some(name);
        }
        cursor = parent.parent();
    }
    None
}

fn go_receiver(node: Node<'_>, source: &str) -> Option<String> {
    let receiver = node.child_by_field_name("receiver")?;
    let mut receiver_cursor = receiver.walk();
    let parameter = receiver
        .named_children(&mut receiver_cursor)
        .find(|child| child.kind() == "parameter_declaration");
    if let Some(ty) = parameter.and_then(|parameter| parameter.child_by_field_name("type")) {
        // `func (t T)`, `func (t (T))` and either pointer form name one type.
        let mut ty = ty;
        loop {
            ty = unwrap_parenthesized(ty);
            if ty.kind() != "pointer_type" {
                break;
            }
            let mut pointer_cursor = ty.walk();
            let Some(inner) = ty
                .named_children(&mut pointer_cursor)
                .find(|child| !child.kind().contains("comment"))
            else {
                break;
            };
            ty = inner;
        }
        let text = normalized_text(ty, source, Lang::Go);
        let text = text.split('[').next().unwrap_or(&text);
        return Some(
            text.trim_start_matches('*')
                .rsplit('.')
                .next()
                .unwrap_or(text)
                .to_string(),
        );
    }
    let raw = text(receiver, source).trim();
    let raw = raw.trim_start_matches('(').trim_end_matches(')').trim();
    let raw = raw.split('[').next().unwrap_or(raw);
    raw.split_whitespace()
        .last()
        .map(|name| name.trim_start_matches('*').to_string())
}

fn qualified_name(node: Node<'_>, source: &str, lang: Lang, name: &str) -> String {
    // Methods keep only their immediate container (`Thing::get`), not the
    // enclosing module chain: renaming `mod tools` leaves the key and its body
    // hash unchanged, so live status still calls it fresh. Adding the chain
    // would rename every existing anchor and needs a migration first.
    if lang == Lang::Go && node.kind() == "method_declaration" {
        return go_receiver(node, source)
            .map_or_else(|| name.to_string(), |t| format!("{t}::{name}"));
    }
    ancestor_name(node, source, lang)
        .map_or_else(|| name.to_string(), |prefix| format!("{prefix}::{name}"))
}

/// `type T (struct { ... })` names the same type as `type T struct { ... }`.
fn unwrap_parenthesized(node: Node<'_>) -> Node<'_> {
    let mut node = node;
    while matches!(
        node.kind(),
        "parenthesized_type" | "parenthesized_expression"
    ) {
        let mut cursor = node.walk();
        let Some(inner) = node
            .named_children(&mut cursor)
            .find(|child| !child.kind().contains("comment"))
        else {
            break;
        };
        node = inner;
    }
    node
}

fn symbol_kind(node: Node<'_>, lang: Lang) -> Option<&'static str> {
    match (lang, node.kind()) {
        (Lang::Rust, "function_item" | "function_signature_item")
        | (Lang::Python, "function_definition") => Some(if has_method_parent(node, lang) {
            "method"
        } else {
            "function"
        }),
        (Lang::Rust, "struct_item") => Some("struct"),
        (Lang::Rust, "trait_item") => Some("trait"),
        (
            Lang::Python | Lang::TypeScript | Lang::Tsx | Lang::JavaScript,
            "class_definition" | "class_declaration" | "abstract_class_declaration" | "class",
        ) => Some("class"),
        (Lang::TypeScript | Lang::Tsx | Lang::JavaScript, "variable_declarator") => {
            // The query captures every named declarator; only an arrow value
            // (through any number of parentheses) is a function symbol.
            let value = unwrap_parenthesized(node.child_by_field_name("value")?);
            (value.kind() == "arrow_function").then_some("function")
        }
        (Lang::TypeScript | Lang::Tsx | Lang::JavaScript | Lang::Go, "function_declaration")
        | (Lang::TypeScript | Lang::Tsx | Lang::JavaScript, "generator_function_declaration")
        | (Lang::TypeScript | Lang::Tsx, "function_signature") => Some("function"),
        (Lang::TypeScript | Lang::Tsx | Lang::JavaScript, "method_definition") => {
            // An object literal can share the node kind with a class member.
            // Only a direct class-body child has a stable `Class::name` key;
            // an object method would otherwise borrow the enclosing class.
            node.parent()
                .is_some_and(|parent| parent.kind() == "class_body")
                .then_some("method")
        }
        (Lang::Go, "method_declaration")
        | (Lang::TypeScript | Lang::Tsx, "abstract_method_signature" | "method_signature") => {
            Some("method")
        }
        (Lang::Go, "type_spec") => {
            let ty = unwrap_parenthesized(node.child_by_field_name("type")?);
            (ty.kind() == "struct_type").then_some("struct")
        }
        _ => None,
    }
}

fn body_node(node: Node<'_>, lang: Lang) -> Option<Node<'_>> {
    if matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript)
        && node.kind() == "variable_declarator"
    {
        return node
            .child_by_field_name("value")
            .map(unwrap_parenthesized)
            .and_then(|value| value.child_by_field_name("body"));
    }
    if lang == Lang::Go && node.kind() == "type_spec" {
        return node.child_by_field_name("type").map(unwrap_parenthesized);
    }
    node.child_by_field_name("body")
}

/// Parents whose trailing comma only separates members.
fn optional_comma_parent(parent: Node<'_>) -> bool {
    matches!(
        parent.kind(),
        "field_declaration_list"
            | "ordered_field_declaration_list"
            | "enum_variant_list"
            | "field_initializer_list"
            | "parameters"
            | "arguments"
            | "type_parameters"
            | "type_parameter"
            | "type_parameter_list"
            | "type_arguments"
            | "formal_parameters"
            | "argument_list"
            | "parameter_list"
            | "literal_value"
            | "array"
            | "array_expression"
            | "array_pattern"
            | "where_clause"
            | "match_arm"
            | "use_list"
            | "object"
            | "list"
            | "dictionary"
            | "set"
            | "tuple"
            | "tuple_expression"
            | "tuple_pattern"
            | "tuple_struct_pattern"
            | "tuple_type"
            | "subscript"
            | "object_type"
            | "object_pattern"
            | "expression_list"
            | "slice_pattern"
            | "struct_pattern"
    )
}

fn single_arrow_parameter(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    let children: Vec<Node<'_>> = node
        .named_children(&mut cursor)
        .filter(|child| !child.kind().contains("comment"))
        .collect();
    match children.as_slice() {
        [child] if child.kind() == "identifier" => Some(*child),
        [child]
            if child.kind() == "required_parameter"
                && child.child_by_field_name("type").is_none()
                && child.child_by_field_name("value").is_none() =>
        {
            child
                .child_by_field_name("pattern")
                .filter(|pattern| pattern.kind() == "identifier")
        }
        _ => None,
    }
}

fn tuple_belongs_to_return(node: Node<'_>) -> bool {
    let mut parent = node.parent();
    while let Some(current) = parent {
        match current.kind() {
            "parenthesized_expression" => parent = current.parent(),
            "return_statement" => return true,
            _ => return false,
        }
    }
    false
}

fn is_optional_trailing_comma(node: Node<'_>, source: &str, lang: Lang) -> bool {
    if node.kind() != "," {
        return false;
    }
    let Some(parent) = node.parent() else {
        return false;
    };
    let in_list = optional_comma_parent(parent);
    if !in_list {
        return false;
    }
    if parent.kind() == "object_type" {
        // Commas and semicolons are interchangeable member separators.
        return true;
    }
    // A `where_clause` or `match_arm` ends with its optional comma.
    if matches!(parent.kind(), "where_clause" | "match_arm") {
        return previous_is_item(node);
    }
    // Read the source after the comma instead of walking siblings: Tree-sitter
    // scans from the parent's start for `next_sibling`, which is quadratic on
    // a large generated list.
    let mut rest = &source[node.end_byte()..parent.end_byte()];
    loop {
        rest = rest.trim_start();
        if lang == Lang::Python
            && let Some(after) = rest.strip_prefix('#')
        {
            rest = after.split_once('\n').map_or("", |(_, tail)| tail);
            continue;
        }
        if let Some(after) = rest.strip_prefix("//") {
            rest = after.find(['\r', '\n']).map_or("", |end| &after[end..]);
            continue;
        }
        if let Some(after) = rest.strip_prefix("/*") {
            if lang == Lang::Rust {
                // Rust block comments nest; stop at the matching delimiter.
                let bytes = after.as_bytes();
                let mut depth = 1usize;
                let mut index = 0usize;
                while index + 1 < bytes.len() {
                    match &bytes[index..index + 2] {
                        b"/*" => {
                            depth += 1;
                            index += 2;
                        }
                        b"*/" => {
                            depth -= 1;
                            index += 2;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => index += 1,
                    }
                }
                rest = if depth == 0 { &after[index..] } else { "" };
            } else {
                rest = after.split_once("*/").map_or("", |(_, tail)| tail);
            }
            continue;
        }
        if let Some(after) = rest.strip_prefix('\\') {
            rest = after
                .strip_prefix("\r\n")
                .or_else(|| after.strip_prefix('\n'))
                .unwrap_or(after);
            continue;
        }
        break;
    }
    let closing = rest
        .chars()
        .next()
        .is_some_and(|c| matches!(c, ')' | '}' | ']' | '>'))
        || (parent.kind() == "expression_list" && rest.trim().is_empty());
    let singleton_tuple = parent.kind() == "tuple_type" && lang == Lang::Rust;
    if matches!(
        parent.kind(),
        "tuple" | "tuple_expression" | "tuple_pattern" | "subscript" | "expression_list"
    ) || singleton_tuple
    {
        return closing && tuple_has_earlier_comma(node);
    }
    closing && previous_is_item(node)
}

/// A trailing comma is optional only once a separator already makes a tuple;
/// `(1,)` must keep its comma to stay a tuple.
fn tuple_has_earlier_comma(node: Node<'_>) -> bool {
    let mut previous = node.prev_sibling();
    while previous.is_some_and(|sibling| {
        sibling.kind().contains("comment") || sibling.kind().starts_with("line_continuation")
    }) {
        previous = previous.and_then(|sibling| sibling.prev_sibling());
    }
    previous.is_some_and(|element| {
        let mut before = element.prev_sibling();
        while before.is_some_and(|sibling| {
            sibling.kind().contains("comment") || sibling.kind().starts_with("line_continuation")
        }) {
            before = before.and_then(|sibling| sibling.prev_sibling());
        }
        before.is_some_and(|sibling| sibling.kind() == ",")
    })
}

fn previous_is_item(node: Node<'_>) -> bool {
    let mut previous = node.prev_sibling();
    while previous.is_some_and(|sibling| {
        sibling.kind().contains("comment") || sibling.kind().starts_with("line_continuation")
    }) {
        previous = previous.and_then(|sibling| sibling.prev_sibling());
    }
    previous.is_some_and(|sibling| !matches!(sibling.kind(), "[" | ","))
}

/// A JavaScript or TypeScript statement may end with or without `;`, and Go
/// separates the statements of one list the same way: `g(); h()` and a newline
/// between the calls build the same program.
fn is_optional_terminator(node: Node<'_>, lang: Lang) -> bool {
    if node.kind() != ";" {
        return false;
    }
    if node.parent().is_some_and(|parent| {
        matches!(
            parent.kind(),
            "statement_list"
                | "field_declaration_list"
                | "var_spec_list"
                | "const_declaration"
                | "var_declaration"
                | "type_declaration"
                | "interface_type"
                | "object_type"
                | "class_body"
                | "module"
                | "block"
                | "function_signature"
                | "method_signature"
        )
    }) {
        return true;
    }
    let Some(parent) = node.parent() else {
        return false;
    };
    let ends_statement = matches!(
        parent.kind(),
        "expression_statement"
            | "return_statement"
            | "throw_statement"
            | "break_statement"
            | "continue_statement"
            | "do_statement"
            | "debugger_statement"
            | "lexical_declaration"
            | "variable_declaration"
    );
    if !ends_statement {
        return false;
    }
    if matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript) {
        return true;
    }
    // Rust separators never depend on the root: its root is `source_file`,
    // so walking there only to return false is quadratic on nested blocks.
    if lang == Lang::Rust {
        return false;
    }
    let mut root = parent;
    while let Some(above) = root.parent() {
        root = above;
    }
    root.kind() == "program"
}

/// Attributes attach as syntax siblings, whatever their arguments' length:
/// a byte window would miss a decorator with a long string argument.
fn attributes_before(node: Node<'_>) -> Vec<Node<'_>> {
    leading_attributes(node)
}

fn leading_attributes(node: Node<'_>) -> Vec<Node<'_>> {
    let mut attributes = Vec::new();
    let mut previous = node.prev_sibling();
    while let Some(sibling) = previous {
        match sibling.kind() {
            "attribute_item" | "decorator" => attributes.push(sibling),
            kind if kind.contains("comment") => {}
            _ => break,
        }
        previous = sibling.prev_sibling();
    }
    attributes.reverse();
    attributes
}

/// Grouping parentheses are formatting; tuple commas and precedence stay.
fn collect_parenthesized(
    node: Node<'_>,
    source: &str,
    end_byte: usize,
    depth: usize,
    out: &mut Vec<Token>,
    lang: Lang,
) {
    // A chain of grouping parentheses is flattened iteratively: recursion
    // here would bypass the depth cap.
    let mut current = node;
    loop {
        let mut cursor = current.walk();
        let children: Vec<Node<'_>> = current
            .children(&mut cursor)
            .filter(|child| {
                !matches!(child.kind(), "(" | ")")
                    && !child.kind().contains("comment")
                    && !child.kind().starts_with("line_continuation")
            })
            .collect();
        if children.len() == 1 && children[0].kind() == "parenthesized_expression" {
            current = children[0];
            continue;
        }
        for child in children {
            let child_depth = if child.kind() == "parenthesized_expression" {
                depth + 1
            } else {
                depth
            };
            collect_tokens(child, source, end_byte, child_depth, out, lang);
        }
        break;
    }
}

/// The same token walk without recursion, for subtrees past the depth cap:
/// comments are still dropped and structure still keeps its markers.
/// Deep-walk equivalents of the empty JSX and raw string-content rules.
fn skip_deep_trivia(
    node: Node<'_>,
    source: &str,
    end_byte: usize,
    depth: usize,
    out: &mut Vec<Token>,
) -> bool {
    if node.kind() == "jsx_expression" && jsx_expression_is_empty(node) {
        return true;
    }
    if node.kind() == "string_content" {
        let range = node.byte_range();
        let visible_end = range.end.min(end_byte);
        if range.start < visible_end {
            out.push(Token::new(
                format!("{}@{depth}", node.kind()),
                source[range.start..visible_end].to_string(),
            ));
        }
        return true;
    }
    false
}

enum DeepItem<'t> {
    Enter(Node<'t>),
    Exit(Node<'t>),
    End(&'static str),
    Marker(Token),
    /// A resumable walk over one node's children: the cap can stop between
    /// siblings without staging the whole array.
    Children(TreeCursor<'t>),
}

fn deep_debug_items<'t>(
    node: Node<'t>,
    source: &str,
    end_byte: usize,
    depth: usize,
) -> Option<Vec<DeepItem<'t>>> {
    let visible_end = debug_prefix_end(node)?.min(end_byte);
    let mut items = Vec::new();
    if node.start_byte() < visible_end {
        items.push(DeepItem::Marker(Token::new(
            format!("debug_prefix@{depth}"),
            source[node.start_byte()..visible_end].to_string(),
        )));
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.start_byte() >= visible_end {
            items.push(DeepItem::Enter(child));
        }
    }
    Some(items)
}

fn deep_token_items(node: Node<'_>) -> Vec<DeepItem<'_>> {
    let mut cursor = node.walk();
    let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
    let mut items = Vec::new();
    for (index, child) in children.iter().enumerate() {
        if children
            .get(index + 1)
            .is_some_and(|next| macro_joint(*child, *next))
        {
            items.push(DeepItem::Marker(Token::new("punct_joint", child.kind())));
        }
        items.push(DeepItem::Enter(*child));
    }
    items
}

fn deep_tuple_items(node: Node<'_>) -> Vec<DeepItem<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|child| !matches!(child.kind(), "(" | ")"))
        .map(DeepItem::Enter)
        .collect()
}

fn deep_format_items<'t>(
    node: Node<'t>,
    source: &str,
    end_byte: usize,
    depth: usize,
) -> Vec<DeepItem<'t>> {
    let mut cursor = node.walk();
    let children: Vec<Node<'t>> = node.named_children(&mut cursor).collect();
    let mut literal_start = node.start_byte();
    let mut items = Vec::new();
    for child in children {
        let start = child.start_byte().min(end_byte);
        if start > literal_start {
            items.push(DeepItem::Marker(Token::new(
                format!("format_literal@{depth}"),
                source[literal_start..start].to_string(),
            )));
        }
        items.push(DeepItem::Enter(child));
        literal_start = child.end_byte().max(literal_start);
    }
    let end = node.end_byte().min(end_byte);
    if end > literal_start {
        items.push(DeepItem::Marker(Token::new(
            format!("format_literal@{depth}"),
            source[literal_start..end].to_string(),
        )));
    }
    items
}

/// Source text of a leaf, normalized outside macro token trees.
fn leaf_text(node: Node<'_>, text: &str, lang: Lang) -> String {
    if lang == Lang::Rust
        && node.kind() == "identifier"
        && node
            .parent()
            .is_none_or(|parent| parent.kind() != "token_tree")
    {
        return text.strip_prefix("r#").unwrap_or(text).to_string();
    }
    text.to_string()
}

fn deep_arrow_parameter(node: Node<'_>, lang: Lang) -> Option<Node<'_>> {
    if !matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript)
        || node.kind() != "formal_parameters"
        || node
            .parent()
            .is_none_or(|parent| parent.kind() != "arrow_function")
    {
        return None;
    }
    single_arrow_parameter(node)
}

#[allow(clippy::too_many_lines)] // one flat state machine
fn collect_deep(
    node: Node<'_>,
    source: &str,
    end_byte: usize,
    depth: usize,
    out: &mut Vec<Token>,
    lang: Lang,
) {
    let mut stack = vec![DeepItem::Enter(node)];
    while let Some(item) = stack.pop() {
        if tokens_full(out) {
            return;
        }
        match item {
            DeepItem::Marker(token) => out.push(token),
            DeepItem::Exit(current) => {
                if current.is_named() && !current.kind().contains("comment") {
                    out.push(Token::new("node_end", current.kind()));
                }
            }
            DeepItem::End(kind) => out.push(Token::new("node_end", kind)),
            DeepItem::Enter(current) => {
                if current.kind().contains("comment") {
                    push_doc_comment(current, source, end_byte, depth, out, lang);
                    continue;
                }
                if current.start_byte() >= end_byte
                    || is_optional_trailing_comma(current, source, lang)
                    || is_optional_terminator(current, lang)
                {
                    continue;
                }
                if skip_deep_trivia(current, source, end_byte, depth, out) {
                    continue;
                }
                if let Some(child) = deep_arrow_parameter(current, lang) {
                    stack.push(DeepItem::Enter(child));
                    continue;
                }
                if current.kind() == "tuple" && tuple_belongs_to_return(current) {
                    out.push(Token::new("node_start", "expression_list"));
                    stack.push(DeepItem::End("expression_list"));
                    for item in deep_tuple_items(current).into_iter().rev() {
                        stack.push(item);
                    }
                    continue;
                }
                if lang == Lang::Python && current.kind() == "parenthesized_expression" {
                    // Push the unwrapped expression; never re-enter this function.
                    let mut cursor = current.walk();
                    if let Some(child) = current.named_children(&mut cursor).find(|child| {
                        !child.kind().contains("comment")
                            && !child.kind().starts_with("line_continuation")
                    }) {
                        stack.push(DeepItem::Enter(child));
                    }
                    continue;
                }
                if current.kind() == "token_tree" {
                    out.push(Token::new("node_start", current.kind()));
                    stack.push(DeepItem::Exit(current));
                    for item in deep_token_items(current).into_iter().rev() {
                        stack.push(item);
                    }
                    continue;
                }
                if current.kind() == "format_specifier" {
                    for item in deep_format_items(current, source, end_byte, depth)
                        .into_iter()
                        .rev()
                    {
                        stack.push(item);
                    }
                    continue;
                }
                if matches!(current.kind(), "interpolation" | "format_expression")
                    && let Some(items) = deep_debug_items(current, source, end_byte, depth)
                {
                    for item in items.into_iter().rev() {
                        stack.push(item);
                    }
                    continue;
                }
                if current.child_count() == 0 {
                    let range = current.byte_range();
                    let visible_end = range.end.min(end_byte);
                    if range.start < visible_end {
                        let text = leaf_text(current, &source[range.start..visible_end], lang);
                        out.push(Token::new(format!("{}@{depth}", current.kind()), text));
                    }
                    continue;
                }
                let structural = current.is_named();
                if structural {
                    out.push(Token::new("node_start", current.kind()));
                    if current.kind() == "raw_string_literal"
                        && let Some(prefix) = raw_string_prefix(current, source)
                    {
                        out.push(Token::new("raw_string_prefix", prefix));
                    }
                    stack.push(DeepItem::Exit(current));
                }
                let mut cursor = current.walk();
                if cursor.goto_first_child() {
                    stack.push(DeepItem::Children(cursor));
                }
            }
            DeepItem::Children(mut cursor) => {
                let child = cursor.node();
                if cursor.goto_next_sibling() {
                    stack.push(DeepItem::Children(cursor));
                }
                stack.push(DeepItem::Enter(child));
            }
        }
    }
}

/// Whether these two adjacent token-tree children are joint for a macro.
fn macro_joint(current: Node<'_>, next: Node<'_>) -> bool {
    if next.start_byte() != current.end_byte() {
        return false;
    }
    (is_macro_punct(current) && is_macro_punct(next))
        || (current.kind() == "'" && next.kind() == "identifier")
}

fn push_doc_comment(
    node: Node<'_>,
    source: &str,
    end_byte: usize,
    depth: usize,
    out: &mut Vec<Token>,
    lang: Lang,
) {
    if !macro_doc_comment(node, source, lang) {
        return;
    }
    let range = node.byte_range();
    let visible_end = range.end.min(end_byte);
    if range.start < visible_end {
        out.push(Token::new(
            format!("macro_doc@{depth}"),
            source[range.start..visible_end].to_string(),
        ));
    }
}

/// Rust doc comments are macro input; ordinary comments stay trivia.
fn macro_doc_comment(node: Node<'_>, source: &str, lang: Lang) -> bool {
    if lang != Lang::Rust
        || node
            .parent()
            .is_none_or(|parent| parent.kind() != "token_tree")
    {
        return false;
    }
    let text = &source[node.byte_range()];
    (text.starts_with("///") && !text.starts_with("////"))
        || text.starts_with("//!")
        || text.starts_with("/**")
        || text.starts_with("/*!")
}

/// One token of Rust punctuation (`+`, `+=`) can carry joint spacing.
fn is_macro_punct(node: Node<'_>) -> bool {
    let kind = node.kind();
    !kind.is_empty()
        && kind.chars().all(|c| {
            !c.is_alphanumeric() && c != '_' && !matches!(c, '(' | ')' | '[' | ']' | '{' | '}')
        })
}

/// A JSX expression with no named child other than comments is trivia.
fn jsx_expression_is_empty(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    !node
        .named_children(&mut cursor)
        .any(|child| !child.kind().contains("comment"))
}

/// The type marker of a Rust raw string, without its delimiter padding.
fn raw_string_prefix(node: Node<'_>, source: &str) -> Option<String> {
    let quote = text(node, source).find('"')?;
    let raw = &text(node, source)[..quote];
    let prefix = if node
        .parent()
        .is_some_and(|parent| parent.kind() == "token_tree")
    {
        raw.to_string()
    } else {
        raw.chars().filter(|character| *character != '#').collect()
    };
    (!prefix.is_empty()).then_some(prefix)
}

/// The source span a debug f-string prints before a conversion or the brace.
fn debug_prefix_end(node: Node<'_>) -> Option<usize> {
    let mut cursor = node.walk();
    let equals = node
        .children(&mut cursor)
        .find(|child| child.kind() == "=")?
        .end_byte();
    let mut boundary = node.end_byte().saturating_sub(1);
    let mut after = node.walk();
    for child in node.children(&mut after) {
        if child.start_byte() >= equals && child.kind() != "}" {
            boundary = boundary.min(child.start_byte());
        }
    }
    Some(boundary)
}

/// Grouping an arrow initializer is formatting: `const f = (x => x)` is the
/// same declaration as `const f = x => x`. Returns whether it collected.
fn collect_grouped_arrow(
    node: Node<'_>,
    source: &str,
    end_byte: usize,
    depth: usize,
    out: &mut Vec<Token>,
    lang: Lang,
) -> bool {
    if !matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript)
        || node.kind() != "parenthesized_expression"
        || !node.parent().is_some_and(|parent| {
            parent.kind() == "variable_declarator"
                && parent.child_by_field_name("value") == Some(node)
        })
    {
        return false;
    }
    let mut cursor = node.walk();
    let Some(child) = node
        .named_children(&mut cursor)
        .find(|child| !child.kind().contains("comment"))
    else {
        return false;
    };
    let inner = unwrap_parenthesized(child);
    // Any depth of grouping around the arrow is formatting: unwrap it all,
    // but leave parentheses on a non-arrow expression intact.
    if inner.kind() != "arrow_function" {
        return false;
    }
    collect_tokens(inner, source, end_byte, depth, out, lang);
    true
}

fn collect_tokens(
    node: Node<'_>,
    source: &str,
    end_byte: usize,
    depth: usize,
    out: &mut Vec<Token>,
    lang: Lang,
) {
    // Generated syntax can nest deeply; hash the rest verbatim instead of
    // risking a stack overflow.
    if depth >= 256 {
        collect_deep(node, source, end_byte, depth, out, lang);
        return;
    }
    if node.start_byte() >= end_byte
        || is_optional_trailing_comma(node, source, lang)
        || is_optional_terminator(node, lang)
    {
        return;
    }
    // A comment may expose its `//` or `/*` marker as a child token. Drop the
    // whole subtree: a comment-only edit must keep every hash.
    if node.kind().contains("comment") {
        push_doc_comment(node, source, end_byte, depth, out, lang);
        return;
    }
    // `func (t T) f()` and `func (t (T)) f()` declare the same receiver.
    // Unwrap the whole chain without recursing, so a long chain cannot bypass
    // the depth cap.
    if lang == Lang::Go && node.kind() == "parenthesized_type" {
        let inner = unwrap_parenthesized(node);
        if inner != node {
            collect_tokens(inner, source, end_byte, depth, out, lang);
            return;
        }
    }
    // A JSX child with only a comment renders nothing.
    if node.kind() == "jsx_expression" && jsx_expression_is_empty(node) {
        return;
    }
    // `(x) =>` and `x =>` are the same arrow parameter.
    if matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript)
        && node.kind() == "formal_parameters"
        && node
            .parent()
            .is_some_and(|parent| parent.kind() == "arrow_function")
        && let Some(child) = single_arrow_parameter(node)
    {
        collect_tokens(child, source, end_byte, depth, out, lang);
        return;
    }
    // `return a, b` and `return (a, b)` return the same tuple.
    if node.kind() == "tuple" && tuple_belongs_to_return(node) {
        out.push(Token::new("node_start", "expression_list"));
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if !matches!(child.kind(), "(" | ")") {
                collect_tokens(child, source, end_byte, depth + 1, out, lang);
            }
        }
        out.push(Token::new("node_end", "expression_list"));
        return;
    }
    // Parentheses that only group or wrap an expression are formatting:
    // `(x + 1)` and `x + 1` hash alike, while tuple commas and precedence
    // markers stay.
    if lang == Lang::Python && node.kind() == "parenthesized_expression" {
        collect_parenthesized(node, source, end_byte, depth, out, lang);
        return;
    }
    if collect_grouped_arrow(node, source, end_byte, depth, out, lang) {
        return;
    }
    // Rust and Python hide the literal text around an escape sequence behind
    // zero-width tokens, so visiting only the children keeps `"a\n"` and
    // `"b\n"` alike. The raw span is the literal itself.
    if node.kind() == "string_content" {
        let range = node.byte_range();
        let visible_end = range.end.min(end_byte);
        if range.start < visible_end {
            out.push(Token::new(
                format!("{}@{depth}", node.kind()),
                source[range.start..visible_end].to_string(),
            ));
        }
        return;
    }
    // Python hides a format specifier's text the same way: `{x:03}` and
    // `{x:04}` share a `:` child. Keep the literal spans and normalize any
    // expression the specifier embeds.
    if node.kind() == "format_specifier" {
        collect_format_specifier(node, source, end_byte, depth, out, lang);
        return;
    }
    // A debug f-string returns the source it shows, spaces included:
    // `f"{x=}"` prints `x=` and `f"{ x = }"` prints ` x = `.
    if matches!(node.kind(), "interpolation" | "format_expression")
        && let Some(boundary) = debug_prefix_end(node)
    {
        let visible_end = boundary.min(end_byte);
        if node.start_byte() < visible_end {
            out.push(Token::new(
                format!("debug_prefix@{depth}"),
                source[node.start_byte()..visible_end].to_string(),
            ));
        }
        // The rest still normalizes embedded expressions.
        let mut rest = node.walk();
        for child in node.children(&mut rest) {
            if child.start_byte() >= visible_end {
                collect_tokens(child, source, end_byte, depth + 1, out, lang);
            }
        }
        return;
    }
    if node.child_count() == 0 {
        let range = node.byte_range();
        if range.start < end_byte {
            let visible_end = range.end.min(end_byte);
            let text = leaf_text(node, &source[range.start..visible_end], lang);
            out.push(Token::new(format!("{}@{depth}", node.kind()), text));
        }
        return;
    }
    collect_children(node, source, end_byte, depth, out, lang);
}

/// Walks one node's children, keeping block structure and macro punctuation.
fn collect_children(
    node: Node<'_>,
    source: &str,
    end_byte: usize,
    depth: usize,
    out: &mut Vec<Token>,
    lang: Lang,
) {
    let mut cursor = node.walk();
    if !cursor.goto_first_child() {
        return;
    }
    // Named non-leaf nodes carry block structure that Python indentation
    // changes without touching any leaf: two statements of sibling suites can
    // swap and keep the same leaves. Enter/exit markers keep it.
    let structural = node.is_named() && !node.kind().contains("comment");
    if structural {
        out.push(Token::new("node_start", node.kind()));
    }
    if node.kind() == "raw_string_literal"
        && let Some(prefix) = raw_string_prefix(node, source)
    {
        out.push(Token::new("raw_string_prefix", prefix));
    }
    let mut current = cursor.node();
    loop {
        let next = if cursor.goto_next_sibling() {
            Some(cursor.node())
        } else {
            None
        };
        // Rust macro punctuation carries its spacing: `++` (joint) differs from
        // `+ +` (alone) for a procedural macro.
        if lang == Lang::Rust
            && node.kind() == "token_tree"
            && next.is_some_and(|next| macro_joint(current, next))
        {
            out.push(Token::new("punct_joint", current.kind()));
        }
        collect_tokens(current, source, end_byte, depth + 1, out, lang);
        if tokens_full(out) {
            return;
        }
        let Some(next) = next else {
            break;
        };
        current = next;
    }
    if structural {
        out.push(Token::new("node_end", node.kind()));
    }
}

/// Keeps a Python format specifier's literal text (`:03`, `>8`) as a token and
/// normalizes the expressions it may embed, as in `f"{x:{width}}"`.
fn collect_format_specifier(
    node: Node<'_>,
    source: &str,
    end_byte: usize,
    depth: usize,
    out: &mut Vec<Token>,
    lang: Lang,
) {
    let mut literal_start = node.start_byte();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if !child.is_named() {
            continue;
        }
        let start = child.start_byte().min(end_byte);
        if start > literal_start {
            out.push(Token::new(
                format!("format_literal@{depth}"),
                source[literal_start..start].to_string(),
            ));
        }
        collect_tokens(child, source, end_byte, depth + 1, out, lang);
        literal_start = child.end_byte().max(literal_start);
    }
    let end = node.end_byte().min(end_byte);
    if end > literal_start {
        out.push(Token::new(
            format!("format_literal@{depth}"),
            source[literal_start..end].to_string(),
        ));
    }
}

/// TypeScript declarations grouped by scope and name in one pass, so
/// suppressing overloads and collecting their tokens never scans siblings.
#[derive(Default)]
struct TypeScriptDeclarations {
    last: HashMap<(usize, String), usize>,
    counts: HashMap<(usize, String), usize>,
}

impl TypeScriptDeclarations {
    fn observe(&mut self, node: Node<'_>, source: &str) {
        if !matches!(
            node.kind(),
            "function_signature"
                | "function_declaration"
                | "generator_function_declaration"
                | "method_signature"
        ) {
            return;
        }
        let Some(key) = Self::key(node, source) else {
            return;
        };
        *self.counts.entry(key.clone()).or_insert(0) += 1;
        self.last.insert(key, node.start_byte());
    }

    fn absorbed(&self, node: Node<'_>, source: &str) -> bool {
        if !matches!(node.kind(), "function_signature" | "method_signature") {
            return false;
        }
        let Some(key) = Self::key(node, source) else {
            return false;
        };
        self.last
            .get(&key)
            .is_some_and(|last| *last != node.start_byte())
    }

    fn overloaded(&self, node: Node<'_>, source: &str) -> bool {
        let Some(key) = Self::key(node, source) else {
            return false;
        };
        self.counts.get(&key).is_some_and(|count| *count > 1)
    }

    fn key(node: Node<'_>, source: &str) -> Option<(usize, String)> {
        let name = node.child_by_field_name("name")?;
        let scope = declaration_wrapper(node)
            .parent()
            .map_or(0, |parent| parent.start_byte());
        Some((scope, text(name, source).to_string()))
    }
}

/// The outermost `export` or `declare` wrapper around a declaration.
fn declaration_wrapper(node: Node<'_>) -> Node<'_> {
    let mut anchor = node;
    while let Some(parent) = anchor.parent() {
        if !matches!(
            parent.kind(),
            "export_statement" | "ambient_declaration" | "class_body"
        ) {
            break;
        }
        anchor = parent;
    }
    anchor
}

/// Unwraps `export` and `declare` to the declaration they carry.
fn declaration_node(node: Node<'_>) -> Node<'_> {
    let mut node = node;
    while matches!(node.kind(), "export_statement" | "ambient_declaration") {
        let Some(child) = node.named_child(0) else {
            break;
        };
        node = child;
    }
    node
}

/// TypeScript overloads precede their implementation as siblings; their
/// declarations decide which calls type-check, so they belong to its
/// signature without becoming symbols of their own.
fn collect_typescript_overloads(
    node: Node<'_>,
    source: &str,
    name: &str,
    out: &mut Vec<Token>,
    lang: Lang,
) {
    // A method signature's overloads are its siblings in the class or
    // interface body; a function's are previous siblings of its declaration.
    let (anchor, sibling_kind) = if node.kind() == "method_signature" {
        (node, "method_signature")
    } else {
        (declaration_wrapper(node), "function_signature")
    };
    let mut previous = anchor.prev_sibling();
    while let Some(sibling) = previous {
        if sibling.kind().contains("comment") {
            previous = sibling.prev_sibling();
            continue;
        }
        let declaration = declaration_node(sibling);
        let same_name = declaration.kind() == sibling_kind
            && name_of(declaration, source, lang).is_some_and(|sibling| sibling == name);
        if same_name {
            collect_tokens(sibling, source, sibling.end_byte(), 0, out, lang);
        }
        previous = sibling.prev_sibling();
    }
}

/// A class's type parameters constrain its methods: `T extends string` and
/// `T extends number` accept different calls. Include only that header.
fn typescript_container_header(node: Node<'_>, source: &str, lang: Lang) -> Option<Vec<Token>> {
    let mut ancestor = node.parent();
    while let Some(parent) = ancestor {
        if matches!(
            parent.kind(),
            "class_declaration" | "abstract_class_declaration" | "class" | "interface_declaration"
        ) {
            let parameters = parent.child_by_field_name("type_parameters")?;
            let mut header = Vec::new();
            collect_tokens(
                parameters,
                source,
                parameters.end_byte(),
                0,
                &mut header,
                lang,
            );
            return Some(header);
        }
        ancestor = parent.parent();
    }
    None
}

/// The header of the impl, trait or extern block that contains a method: its
/// bounds, attributes and ABI decide whether and how the method exists.
/// Append a module's or crate's inner attributes, never a sibling's outer ones.
fn collect_inner_attributes(node: Node<'_>, source: &str, header: &mut Vec<Token>) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if matches!(child.kind(), "{" | "}")
            || child.kind().contains("comment")
            || child.kind().contains("shebang")
        {
            continue;
        }
        if child.kind() != "inner_attribute_item" {
            break;
        }
        collect_tokens(child, source, child.end_byte(), 0, header, Lang::Rust);
    }
}

/// Inner `cfg` gates at the top of a function body decide where nested items
/// exist; other inner attributes describe the body and stay out of the name.
fn collect_inner_cfg(node: Node<'_>, source: &str, header: &mut Vec<Token>) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if matches!(child.kind(), "{" | "}")
            || child.kind().contains("comment")
            || child.kind().contains("shebang")
        {
            continue;
        }
        if child.kind() != "inner_attribute_item" {
            break;
        }
        let text: String = source
            .get(child.byte_range())
            .unwrap_or_default()
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect();
        if text.starts_with("#![cfg") {
            collect_tokens(child, source, child.end_byte(), 0, header, Lang::Rust);
        }
    }
}

fn rust_container_header(node: Node<'_>, source: &str) -> Option<Vec<Token>> {
    let mut header = Vec::new();
    let mut ancestor = node.parent();
    while let Some(parent) = ancestor {
        if matches!(
            parent.kind(),
            "impl_item" | "trait_item" | "foreign_mod_item" | "mod_item"
        ) {
            let body = parent.child_by_field_name("body").or_else(|| {
                let mut cursor = parent.walk();
                parent
                    .children(&mut cursor)
                    .find(|child| child.kind() == "declaration_list")
            });
            let end = body.map_or(parent.end_byte(), |body| body.start_byte());
            for attribute in attributes_before(parent) {
                collect_tokens(
                    attribute,
                    source,
                    attribute.end_byte(),
                    0,
                    &mut header,
                    Lang::Rust,
                );
            }
            collect_tokens(parent, source, end, 0, &mut header, Lang::Rust);
            if let Some(body) = body {
                collect_inner_attributes(body, source, &mut header);
            }
        }
        if parent.kind() == "function_item" {
            // A nested item inherits its enclosing functions' cfg gates; the
            // rest of their headers does not describe it.
            if let Some(body) = parent.child_by_field_name("body") {
                collect_inner_cfg(body, source, &mut header);
            }
            for attribute in attributes_before(parent) {
                let text: String = source
                    .get(attribute.byte_range())
                    .unwrap_or_default()
                    .chars()
                    .filter(|character| !character.is_whitespace())
                    .collect();
                if text.starts_with("#[cfg") {
                    collect_tokens(
                        attribute,
                        source,
                        attribute.end_byte(),
                        0,
                        &mut header,
                        Lang::Rust,
                    );
                }
            }
        }
        if parent.kind() == "source_file" {
            collect_inner_attributes(parent, source, &mut header);
        }
        ancestor = parent.parent();
    }
    (!header.is_empty()).then_some(header)
}

fn collect_arrow_binding_header(node: Node<'_>, source: &str, lang: Lang, out: &mut Vec<Token>) {
    if matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript)
        && node.kind() == "variable_declarator"
    {
        collect_binding_header(node, source, lang, out);
    }
}

/// The `export`/`const` wrapper of an arrow declarator, without its siblings.
fn collect_binding_header(node: Node<'_>, source: &str, lang: Lang, out: &mut Vec<Token>) {
    let Some(parent) = node.parent() else {
        return;
    };
    if !matches!(
        parent.kind(),
        "lexical_declaration" | "variable_declaration"
    ) {
        return;
    }
    if let Some(export) = parent
        .parent()
        .filter(|parent| parent.kind() == "export_statement")
        && let Some(keyword) = first_token(export)
    {
        collect_tokens(keyword, source, keyword.end_byte(), 0, out, lang);
    }
    if let Some(keyword) = first_token(parent) {
        collect_tokens(keyword, source, keyword.end_byte(), 0, out, lang);
    }
}

/// The first child that is not a comment.
fn first_token(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .find(|child| !child.kind().contains("comment"))
}

/// `sai anchor explain` asks Git for this span: attributes and decorators
/// contribute to the signature hash, so the range starts at the first of them.
fn signature_start_line(signature_root: Node<'_>, attributes: &[Node<'_>]) -> Option<i64> {
    let row = attributes.first().map_or_else(
        || signature_root.start_position().row,
        |attribute| attribute.start_position().row,
    );
    i64::try_from(row + 1).ok()
}

/// The outermost wrapper (`export`, `declare`, decorators) whose syntax
/// belongs to the declaration's signature.
fn signature_root(node: Node<'_>, lang: Lang) -> Node<'_> {
    let mut root = node;
    while let Some(parent) = root.parent() {
        if !matches!(
            (lang, parent.kind()),
            (Lang::Python, "decorated_definition")
                | (
                    Lang::TypeScript | Lang::Tsx | Lang::JavaScript,
                    "export_statement" | "ambient_declaration"
                )
        ) {
            break;
        }
        root = parent;
    }
    root
}

fn build_symbol(
    node: Node<'_>,
    source: &str,
    file_path: &str,
    lang: Lang,
    budget: &mut HashBudget,
    declarations: &TypeScriptDeclarations,
) -> Option<ParsedSymbol> {
    if declarations.absorbed(node, source) {
        return None;
    }
    let kind = symbol_kind(node, lang)?;
    let name = name_of(node, source, lang)?;
    let body = body_node(node, lang);
    // A parenthesized Go type keeps its `(` out of the signature.
    let signature_end = if lang == Lang::Go && node.kind() == "type_spec" {
        node.child_by_field_name("type")
            .map_or(node.end_byte(), |ty| ty.start_byte())
    } else {
        body.map_or(node.end_byte(), |b| b.start_byte())
    };
    // Declarations keep syntax on wrappers: `export`, `declare`, decorators.
    let signature_root = signature_root(node, lang);
    let mut signature_tokens = Vec::new();
    collect_arrow_binding_header(node, source, lang, &mut signature_tokens);
    let attributes = attributes_before(node);
    for attribute in &attributes {
        collect_tokens(
            *attribute,
            source,
            attribute.end_byte(),
            0,
            &mut signature_tokens,
            lang,
        );
    }
    if matches!(lang, Lang::TypeScript | Lang::Tsx) && declarations.overloaded(node, source) {
        collect_typescript_overloads(node, source, &name, &mut signature_tokens, lang);
    }
    collect_tokens(
        signature_root,
        source,
        signature_end,
        0,
        &mut signature_tokens,
        lang,
    );
    if lang == Lang::Rust
        && let Some(header) = rust_container_header(node, source)
    {
        let mut combined = header;
        combined.extend(signature_tokens);
        signature_tokens = combined;
    }
    if lang == Lang::Rust
        && let Some(body) = body
    {
        collect_inner_attributes(body, source, &mut signature_tokens);
    }
    if matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript)
        && kind == "method"
        && let Some(header) = typescript_container_header(node, source, lang)
    {
        let mut combined = header;
        combined.extend(signature_tokens);
        signature_tokens = combined;
    }
    let mut body_tokens = Vec::new();
    if let Some(body) = body {
        collect_tokens(body, source, body.end_byte(), 0, &mut body_tokens, lang);
    }
    if signature_tokens.len() >= MAX_TOKENS_PER_SYMBOL || body_tokens.len() >= MAX_TOKENS_PER_SYMBOL
    {
        budget.exhausted = true;
        return None;
    }
    normalize_tokens(lang, &mut signature_tokens, &mut body_tokens);
    // Charge the normalized text: a quote-only edit must not consume the
    // budget through escape bytes that the hash removes.
    budget.charge(&signature_tokens, &body_tokens);
    if budget.exhausted {
        return None;
    }
    let signature_hash = signature_hash(&signature_tokens);
    let body_hash = body_hash(&body_tokens);
    let start_line = signature_start_line(signature_root, &attributes)?;
    Some(ParsedSymbol {
        file_path: file_path.to_string(),
        lang,
        kind: kind.to_string(),
        qualified_name: qualified_name(node, source, lang, &name),
        start_byte: i64::try_from(node.start_byte()).ok()?,
        end_byte: i64::try_from(node.end_byte()).ok()?,
        start_line,
        end_line: i64::try_from(node.end_position().row + 1).ok()?,
        content_hash: content_hash(&signature_hash, &body_hash),
        signature_hash,
        body_hash,
    })
}

/// Reuses one parser and one compiled query per language. Indexing 5k files
/// otherwise pays query compilation 5k times.
#[derive(Default)]
pub struct ParserCache {
    entries: HashMap<Lang, (Parser, Query)>,
}

impl ParserCache {
    /// # Errors
    ///
    /// Returns an error if the grammar or query cannot be loaded.
    pub fn parse(&mut self, path: &str, source: &str, lang: Lang) -> CoreResult<Vec<ParsedSymbol>> {
        let (symbols, incomplete) = self.parse_checked(path, source, lang)?;
        if incomplete {
            // A syntax error or a spent budget can drop symbols; publishing
            // that as the whole file would tombstone what it never reached.
            return Err(CoreError::Validation(format!(
                "{path} could not be parsed completely"
            )));
        }
        Ok(symbols)
    }

    /// Parses and reports whether the tree contains syntax errors: a partial
    /// tree or the hash budget can omit a symbol without it being gone.
    ///
    /// # Errors
    ///
    /// Returns an error if the grammar or query cannot be loaded.
    pub fn parse_checked(
        &mut self,
        path: &str,
        source: &str,
        lang: Lang,
    ) -> CoreResult<(Vec<ParsedSymbol>, bool)> {
        self.parse_checked_mapped(path, source, lang, None)
    }

    /// Parses decoded text and translates byte offsets back to the file on
    /// disk when decoding expanded bytes (Latin-1).
    ///
    /// # Errors
    ///
    /// Returns an error if the grammar or query cannot be loaded.
    pub fn parse_checked_mapped(
        &mut self,
        path: &str,
        source: &str,
        lang: Lang,
        offsets: Option<&[usize]>,
    ) -> CoreResult<(Vec<ParsedSymbol>, bool)> {
        if let std::collections::hash_map::Entry::Vacant(entry) = self.entries.entry(lang) {
            let language = lang.grammar();
            let mut parser = Parser::new();
            parser
                .set_language(&language)
                .map_err(|err| CoreError::Validation(format!("tree-sitter language: {err}")))?;
            let query = Query::new(&language, lang.query())
                .map_err(|err| CoreError::Validation(format!("tree-sitter query: {err}")))?;
            entry.insert((parser, query));
        }
        let Some((parser, query)) = self.entries.get_mut(&lang) else {
            return Err(CoreError::Validation(
                "tree-sitter parser cache lost its entry".to_string(),
            ));
        };
        // The pinned Go grammar wants a final terminator after a grouped
        // declaration; add one for parsing only, never to the stored ranges.
        let original_len = i64::try_from(source.len()).ok();
        let parse_source = if lang == Lang::Go && !source.ends_with('\n') {
            std::borrow::Cow::Owned(format!("{source}\n"))
        } else {
            std::borrow::Cow::Borrowed(source)
        };
        let source = parse_source.as_ref();
        let tree = parser
            .parse(source, None)
            .ok_or_else(|| CoreError::Validation(format!("tree-sitter cannot parse {path}")))?;
        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(query, tree.root_node(), source.as_bytes());
        let mut incomplete = tree.root_node().has_error();
        let mut seen = BTreeSet::new();
        let mut nodes = Vec::new();
        while let Some(m) = matches.next() {
            for capture in m.captures() {
                let node = capture.node;
                if seen.insert((node.start_byte(), node.end_byte())) {
                    nodes.push(node);
                }
            }
        }
        nodes.sort_by_key(Node::start_byte);
        // Nested symbols walk the same bytes again. Bound the total by the
        // bytes that can be charged, not the raw source: comments are trivia,
        // and counting them let their removal shrink the limit below the work.
        let mut budget = HashBudget::new(hash_budget(charged_bytes(
            &nodes,
            tree.root_node(),
            source,
            lang,
        )));
        let mut declarations = TypeScriptDeclarations::default();
        if matches!(lang, Lang::TypeScript | Lang::Tsx) {
            for &node in &nodes {
                declarations.observe(node, source);
            }
        }
        let mut symbols = Vec::new();
        for node in nodes {
            // Nested symbols walk the same bytes again. Bound the total so one
            // deeply nested file cannot multiply the work; callers keep the
            // previous index instead of publishing a partial one.
            if let Some(mut symbol) =
                build_symbol(node, source, path, lang, &mut budget, &declarations)
            {
                if lang == Lang::Go
                    && let Some(limit) = original_len
                    && symbol.end_byte > limit
                {
                    symbol.end_byte = limit;
                }
                symbols.push(symbol);
            }
            if budget.exhausted {
                incomplete = true;
                break;
            }
        }
        if let Some(map) = offsets {
            for symbol in &mut symbols {
                let start = usize::try_from(symbol.start_byte)
                    .ok()
                    .and_then(|offset| map.get(offset).copied());
                let end = usize::try_from(symbol.end_byte)
                    .ok()
                    .and_then(|offset| map.get(offset).copied());
                if let (Some(start), Some(end)) = (start, end)
                    && let (Ok(start), Ok(end)) = (i64::try_from(start), i64::try_from(end))
                {
                    symbol.start_byte = start;
                    symbol.end_byte = end;
                }
            }
        }
        Ok((symbols, incomplete))
    }
}

/// Hard cap on token headers held for one symbol. The byte budget catches
/// dense text; this catches millions of tiny tokens before they allocate.
/// The cap is checked after collection: streaming the tokens into the hasher
/// would enforce it before allocation, which needs the hash to accept tokens.
const MAX_TOKENS_PER_SYMBOL: usize = 1_000_000;

fn tokens_full(tokens: &[Token]) -> bool {
    tokens.len() >= MAX_TOKENS_PER_SYMBOL
}

/// Normalized work charged by one file's parse.
struct HashBudget {
    used: usize,
    limit: usize,
    exhausted: bool,
}

impl HashBudget {
    fn new(limit: usize) -> Self {
        Self {
            used: 0,
            limit,
            exhausted: false,
        }
    }

    /// Charge normalized work, not raw spans: comments stay out of the budget.
    fn charge(&mut self, signature: &[Token], body: &[Token]) {
        let work = signature
            .iter()
            .chain(body)
            .map(|token| {
                if token.kind.starts_with("line_continuation") {
                    0
                } else {
                    token.text.len()
                }
            })
            .sum::<usize>();
        if self.used.saturating_add(work) > self.limit {
            self.exhausted = true;
        } else {
            self.used += work;
        }
    }
}

/// Bounds repeated token walks in one file. Normal files stay far below it;
/// deep nesting that would walk the same subtree many times is skipped whole.
fn hash_budget(charged_bytes: usize) -> usize {
    charged_bytes
        .saturating_mul(32)
        .clamp(64 * 1024, 64 * 1024 * 1024)
}

/// Bytes a parse can charge: the union of the captured spans and the
/// attributes, decorators and container headers collected with each symbol,
/// without comments. Nested captures name the same bytes once.
fn charged_bytes(nodes: &[Node<'_>], root: Node<'_>, source: &str, lang: Lang) -> usize {
    let mut ranges = Vec::with_capacity(nodes.len());
    for node in nodes {
        ranges.extend(signature_input_spans(*node, lang));
        if node.start_byte() < node.end_byte() {
            ranges.push((node.start_byte(), node.end_byte()));
        }
    }
    let spans = merged_ranges(ranges);
    let comments = comment_spans(root, source, lang);
    uncovered_len(&spans, &comments)
}

/// Spans `build_symbol` charges besides the captured node: attributes and
/// decorators before it, its wrapper prefix, and the container headers it
/// borrows for methods.
fn signature_input_spans(node: Node<'_>, lang: Lang) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    for attribute in attributes_before(node) {
        spans.push((attribute.start_byte(), attribute.end_byte()));
    }
    let wrapper = signature_root(node, lang);
    if wrapper.start_byte() < node.start_byte() {
        spans.push((wrapper.start_byte(), node.start_byte()));
    }
    if lang == Lang::Rust {
        let mut ancestor = node.parent();
        while let Some(parent) = ancestor {
            if matches!(
                parent.kind(),
                "impl_item" | "trait_item" | "foreign_mod_item" | "mod_item"
            ) {
                let body = parent.child_by_field_name("body").or_else(|| {
                    let mut cursor = parent.walk();
                    parent
                        .children(&mut cursor)
                        .find(|child| child.kind() == "declaration_list")
                });
                let end = body.map_or(parent.end_byte(), |body| body.start_byte());
                spans.push((parent.start_byte(), end));
                for attribute in attributes_before(parent) {
                    spans.push((attribute.start_byte(), attribute.end_byte()));
                }
            }
            ancestor = parent.parent();
        }
    }
    if matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript) {
        let mut ancestor = node.parent();
        while let Some(parent) = ancestor {
            if matches!(
                parent.kind(),
                "class_declaration"
                    | "abstract_class_declaration"
                    | "class"
                    | "interface_declaration"
            ) && let Some(parameters) = parent.child_by_field_name("type_parameters")
            {
                spans.push((parameters.start_byte(), parameters.end_byte()));
            }
            ancestor = parent.parent();
        }
    }
    spans
}

/// Merged, sorted half-open byte ranges.
fn merged_ranges(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}

/// Comment ranges in source order. Rust macro doc comments are charged, so
/// they stay with the code.
fn comment_spans(root: Node<'_>, source: &str, lang: Lang) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        if node.kind().contains("comment") && !macro_doc_comment(node, source, lang) {
            let range = node.byte_range();
            if range.start < range.end {
                ranges.push((range.start, range.end));
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return merged_ranges(ranges);
            }
        }
    }
}

/// Bytes of `spans` no comment covers.
fn uncovered_len(spans: &[(usize, usize)], comments: &[(usize, usize)]) -> usize {
    let mut total = 0;
    let mut comment = 0;
    for &(start, end) in spans {
        while comment < comments.len() && comments[comment].1 <= start {
            comment += 1;
        }
        let mut cursor = start;
        let mut probe = comment;
        while probe < comments.len() && comments[probe].0 < end {
            let overlap_start = comments[probe].0.max(cursor);
            let overlap_end = comments[probe].1.min(end);
            if overlap_start < overlap_end {
                total += overlap_start - cursor;
                cursor = overlap_end;
            }
            probe += 1;
        }
        total += end - cursor;
    }
    total
}

/// Parses one file and returns its symbols in source order.
///
/// # Errors
///
/// Returns an error if the grammar cannot be loaded, the query is invalid, or
/// extraction stops early. Callers that can keep a partial inventory should use
/// [`parse_file_checked`].
pub fn parse_file(path: &str, source: &str, lang: Lang) -> CoreResult<Vec<ParsedSymbol>> {
    ParserCache::default().parse(path, source, lang)
}

/// Like [`parse_file`], but a syntax error or a spent budget sets
/// `incomplete` and returns the partial inventory instead of failing, so the
/// index can keep the previous rows.
///
/// # Errors
///
/// Returns an error if the grammar cannot be loaded or the query is invalid.
pub fn parse_file_checked(
    path: &str,
    source: &str,
    lang: Lang,
) -> CoreResult<(Vec<ParsedSymbol>, bool)> {
    ParserCache::default().parse_checked(path, source, lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_extracts_free_and_impl_methods() {
        let source = r"
mod tools {
    pub struct Thing { value: i32 }
    impl Thing {
        pub fn get(&self) -> i32 { self.value }
    }
    pub fn free(x: i32) -> i32 { x + 1 }
}
";
        let symbols = parse_file("src/lib.rs", source, Lang::Rust).expect("parse");
        let names: Vec<_> = symbols
            .iter()
            .map(|s| (s.kind.as_str(), s.qualified_name.as_str()))
            .collect();
        assert!(names.contains(&("struct", "tools::Thing")), "{names:?}");
        assert!(names.contains(&("method", "Thing::get")), "{names:?}");
        assert!(names.contains(&("function", "tools::free")), "{names:?}");
    }

    #[test]
    fn python_extracts_methods_and_classes() {
        let source =
            "class A:\n    def run(self, x):\n        return x + 1\n\ndef free(y):\n    return y\n";
        let symbols = parse_file("a.py", source, Lang::Python).expect("parse");
        assert!(symbols.iter().any(|s| s.qualified_name == "A::run"));
        assert!(symbols.iter().any(|s| s.qualified_name == "free"));
    }

    #[test]
    fn parenthesized_arrow_initializers_keep_the_symbol() {
        let parse = |initializer: &str| {
            let source = format!("const run = {initializer};\n");
            let mut symbols = parse_file("a.js", &source, Lang::JavaScript).unwrap();
            assert_eq!(symbols.len(), 1, "{initializer}");
            symbols.remove(0)
        };
        let plain = parse("x => x");
        for wrapped in ["(x => x)", "((x => x))"] {
            let grouped = parse(wrapped);
            assert_eq!(
                plain.body_hash, grouped.body_hash,
                "{wrapped}: grouping the initializer must not orphan a body anchor"
            );
            assert_eq!(plain.signature_hash, grouped.signature_hash, "{wrapped}");
        }
    }

    #[test]
    fn nested_function_signature_includes_enclosing_cfg() {
        let helper_signature = |attribute: &str| {
            let source = format!("{attribute}\nfn outer() {{\n    fn helper() {{}}\n}}\n");
            let symbols = parse_file("a.rs", &source, Lang::Rust).unwrap();
            symbols
                .iter()
                .find(|symbol| symbol.qualified_name.ends_with("helper"))
                .expect("helper")
                .signature_hash
                .clone()
        };
        assert_ne!(
            helper_signature("#[cfg(unix)]"),
            helper_signature("#[cfg(windows)]")
        );
        assert_ne!(
            helper_signature("# [cfg(unix)]"),
            helper_signature("# [cfg(windows)]"),
            "whitespace between # and [ is still a cfg attribute"
        );
        let inner_gate = |gate: &str| {
            let source = format!("fn outer() {{\n    #![cfg({gate})]\n    fn helper() {{}}\n}}\n");
            parse_file("a.rs", &source, Lang::Rust)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.qualified_name.ends_with("helper"))
                .expect("helper")
                .signature_hash
        };
        assert_ne!(
            inner_gate("unix"),
            inner_gate("windows"),
            "an inner cfg in the enclosing function decides where helper exists"
        );
    }

    #[test]
    fn python_quote_escapes_are_normalized() {
        let single = parse_file("a.py", "def f():\n    return 'can\\'t'\n", Lang::Python).unwrap();
        let double = parse_file("a.py", "def f():\n    return \"can't\"\n", Lang::Python).unwrap();
        assert_eq!(single[0].body_hash, double[0].body_hash);
    }

    #[test]
    fn python_decorator_changes_signature() {
        let plain = parse_file("a.py", "def f(x):\n    return x\n", Lang::Python).unwrap();
        let decorated =
            parse_file("a.py", "@cache\ndef f(x):\n    return x\n", Lang::Python).unwrap();
        assert_ne!(plain[0].signature_hash, decorated[0].signature_hash);
    }

    #[test]
    fn exports_change_signature_and_line_continuations_do_not() {
        let plain = parse_file("a.ts", "function f() {}\n", Lang::TypeScript).unwrap();
        let exported = parse_file("a.ts", "export function f() {}\n", Lang::TypeScript).unwrap();
        assert_ne!(plain[0].signature_hash, exported[0].signature_hash);

        let joined = parse_file("a.py", "def f(x):\n    return x + 1\n", Lang::Python).unwrap();
        let split = parse_file(
            "a.py",
            "def f(x):\n    return x + \\\n        1\n",
            Lang::Python,
        )
        .unwrap();
        assert_eq!(joined[0].body_hash, split[0].body_hash);
    }

    #[test]
    fn a_python_file_without_a_cookie_must_be_utf8() {
        assert_eq!(decode_source("a.py", b"x = '\xe9'\n"), None);
        assert_eq!(
            decode_source("a.py", b"# coding: latin-1\nx = '\xe9'\n"),
            Some("# coding: latin-1\nx = '\u{e9}'\n".to_string())
        );
        assert_eq!(
            decode_source("a.py", b"# coding: iso-latin-1\nx = '\xe9'\n"),
            Some("# coding: iso-latin-1\nx = '\u{e9}'\n".to_string())
        );
        assert_eq!(
            decode_source("a.py", b"# coding: iso-8859-2\nx = '\xe9'\n"),
            None,
            "a codec we do not implement stays unverifiable"
        );
    }

    #[test]
    fn python_quote_style_does_not_change_the_body() {
        let body = |source: &str| {
            parse_file("a.py", source, Lang::Python).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_eq!(
            body("def f():\n    return 'ok'\n"),
            body("def f():\n    return \"ok\"\n")
        );
        assert_ne!(
            body("def f():\n    return 'ok'\n"),
            body("def f():\n    return b'ok'\n")
        );
    }

    #[test]
    fn a_go_parenthesized_type_keeps_its_signature() {
        let signature = |source: &str| {
            parse_file("a.go", source, Lang::Go)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.qualified_name == "T")
                .expect("struct")
                .signature_hash
        };
        assert_eq!(
            signature("package p\ntype T struct{ X int }\n"),
            signature("package p\ntype T (struct{ X int })\n")
        );
    }

    #[test]
    fn a_long_go_parenthesized_type_chain_stays_iterative() {
        let source = format!(
            "package p\ntype T {}struct{{ X int }}{}\n",
            "(".repeat(300),
            ")".repeat(300)
        );
        let symbols = parse_file("a.go", &source, Lang::Go).unwrap();
        let struct_symbol = symbols
            .iter()
            .find(|symbol| symbol.qualified_name == "T")
            .expect("struct");
        assert_eq!(struct_symbol.kind, "struct");
        assert_eq!(
            struct_symbol.signature_hash,
            parse_file("a.go", "package p\ntype T struct{ X int }\n", Lang::Go)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.qualified_name == "T")
                .expect("struct")
                .signature_hash
        );
    }

    #[test]
    fn a_non_breaking_space_does_not_start_a_cookie() {
        let mut source = "# coding:\u{a0}latin-1\nx = '".as_bytes().to_vec();
        source.push(0xe9);
        source.extend_from_slice(b"'\n");
        assert_eq!(decode_source("a.py", &source), None);
    }

    #[test]
    fn python_coding_cookies_decode_like_python() {
        let vim = b"# vim:fileencoding=latin-1\nx = '\xc3\xa9'\n";
        assert_eq!(
            decode_source("a.py", vim),
            Some("# vim:fileencoding=latin-1\nx = '\u{c3}\u{a9}'\n".to_string())
        );
    }

    #[test]
    fn a_second_line_cookie_needs_a_free_first_line() {
        let code_first = "x = 1\n# coding: latin-1\nx = 'é'\n";
        assert_eq!(
            decode_source("a.py", code_first.as_bytes()),
            Some(code_first.to_string()),
            "a declaration after code does not apply"
        );
        let comment_first = b"#!/usr/bin/env python\n# coding: latin-1\nx = '\xe9'\n";
        assert_eq!(
            decode_source("a.py", comment_first),
            Some("#!/usr/bin/env python\n# coding: latin-1\nx = '\u{e9}'\n".to_string())
        );
    }

    #[test]
    fn rust_impl_attributes_change_every_method_signature() {
        let run = |source| {
            parse_file("a.rs", source, Lang::Rust)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.kind == "method")
                .expect("method")
                .signature_hash
        };
        assert_ne!(
            run("#[cfg(unix)]\nimpl X { fn run() {} }\n"),
            run("#[cfg(windows)]\nimpl X { fn run() {} }\n")
        );
    }

    #[test]
    fn rust_attributes_matter_and_trailing_commas_do_not() {
        let parse = |source| parse_file("a.rs", source, Lang::Rust).unwrap().remove(0);
        let c = parse("#[repr(C)]\n/// Doc.\nstruct S { x: u32 }\n");
        let packed = parse("#[repr(packed)]\n/// Doc.\nstruct S { x: u32 }\n");
        assert_ne!(c.signature_hash, packed.signature_hash);

        let plain = parse("struct S { x: u32 }\n");
        let comma = parse("struct S { x: u32, }\n");
        assert_eq!(plain.body_hash, comma.body_hash);

        let value = parse("fn f() { g((1)); }\n");
        let tuple = parse("fn f() { g((1,)); }\n");
        assert_ne!(value.body_hash, tuple.body_hash);

        // rustfmt wraps long arrays and where clauses with a trailing comma.
        let flat = parse("fn f() { let a = [1, 2]; }\n");
        let wrapped = parse("fn f() {\n    let a = [\n        1,\n        2,\n    ];\n}\n");
        assert_eq!(flat.body_hash, wrapped.body_hash);

        let signature = |source| {
            parse_file("a.rs", source, Lang::Rust).unwrap()[0]
                .signature_hash
                .clone()
        };
        assert_eq!(
            signature("fn g<T>(x: T) -> T where T: Clone { x }\n"),
            signature("fn g<T>(x: T) -> T\nwhere\n    T: Clone,\n{\n    x\n}\n")
        );
    }

    #[test]
    fn javascript_generators_are_symbols() {
        let symbols =
            parse_file("a.js", "function* items() { yield 1; }\n", Lang::JavaScript).unwrap();
        assert_eq!(symbols[0].qualified_name, "items");
        assert_eq!(symbols[0].kind, "function");
    }

    #[test]
    fn typescript_abstract_classes_and_method_decorators() {
        for lang in [Lang::TypeScript, Lang::Tsx] {
            let parse = |source| parse_file("a.ts", source, lang).unwrap();
            let names = |symbols: Vec<ParsedSymbol>| {
                let mut names: Vec<_> = symbols.into_iter().map(|s| s.qualified_name).collect();
                names.sort();
                names
            };
            assert_eq!(
                names(parse("abstract class A { run() {} }")),
                ["A", "A::run"]
            );
            let abstract_run = parse("abstract class A { abstract run(): void; }");
            assert!(
                abstract_run
                    .iter()
                    .any(|s| s.kind == "method" && s.qualified_name == "A::run"),
                "{:?}",
                names(abstract_run)
            );

            let run = |source| {
                let symbols = parse(source);
                let run = symbols
                    .iter()
                    .find(|s| s.qualified_name == "A::run")
                    .unwrap();
                run.signature_hash.clone()
            };
            assert_ne!(
                run("class A { @first run() {} }"),
                run("class A { @second run() {} }")
            );
            let constrained = parse("class A<T extends string> { run(x: T) {} }\n");
            let relaxed = parse("class A<T extends number> { run(x: T) {} }\n");
            let signature = |symbols: Vec<ParsedSymbol>| {
                symbols
                    .into_iter()
                    .find(|symbol| symbol.qualified_name == "A::run")
                    .expect("method")
                    .signature_hash
            };
            assert_ne!(
                signature(constrained),
                signature(relaxed),
                "class type constraints belong to the method signature"
            );
            let payload = "x".repeat(600);
            let other = "y".repeat(600);
            assert_ne!(
                run(&format!("class A {{ @dec(\"{payload}\") run() {{}} }}")),
                run(&format!("class A {{ @dec(\"{other}\") run() {{}} }}")),
                "a decorator argument must stay in the signature"
            );
        }
    }

    #[test]
    fn rust_macro_punctuation_survives_the_depth_cap() {
        let body = |macro_source: &str| {
            let inner = (0..300).fold(format!("probe!({macro_source})"), |inner, _| {
                format!("1 + ({inner})")
            });
            let source = format!("fn f() {{ {inner}; }}");
            parse_file("a.rs", &source, Lang::Rust).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_ne!(body("probe!(+ +)"), body("probe!(++)"));
    }

    #[test]
    fn deep_wide_nodes_keep_their_order_and_drop_comments() {
        let body = |array: &str| {
            let mut inner = array.to_string();
            for _ in 0..300 {
                inner = format!("[{inner}]");
            }
            let source = format!("function f() {{ const pad = {inner}; }}");
            parse_file("a.js", &source, Lang::JavaScript)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.qualified_name == "f")
                .expect("function")
                .body_hash
        };
        assert_eq!(
            body("1, 2, 3"),
            body("1, /* note */ 2, 3"),
            "past the depth cap, comments are still trivia"
        );
        assert_ne!(body("1, 2, 3"), body("1, 2, 4"));
    }

    #[test]
    fn rust_module_cfg_attributes_change_method_signatures() {
        let run = |source: &str| {
            parse_file("a.rs", source, Lang::Rust)
                .unwrap()
                .into_iter()
                .find(|symbol| {
                    symbol.qualified_name == "run" || symbol.qualified_name.ends_with("::run")
                })
                .expect("run")
                .signature_hash
        };
        assert_ne!(
            run("#[cfg(unix)] mod api { pub fn run() {} }\n"),
            run("#[cfg(windows)] mod api { pub fn run() {} }\n")
        );
        assert_ne!(
            run("mod api { #![cfg(unix)] pub fn run() {} }\n"),
            run("mod api { #![cfg(windows)] pub fn run() {} }\n")
        );
        assert_ne!(
            run("#[cfg(unix)] mod api { impl S { fn run() {} } }\n"),
            run("#[cfg(windows)] mod api { impl S { fn run() {} } }\n")
        );
        assert_ne!(
            run("#![cfg(unix)]\npub fn run() {}\n"),
            run("#![cfg(windows)]\npub fn run() {}\n")
        );
        assert_ne!(
            run("#!/usr/bin/env rustx\n#![cfg(unix)]\npub fn run() {}\n"),
            run("#!/usr/bin/env rustx\n#![cfg(windows)]\npub fn run() {}\n")
        );
        assert_ne!(
            run("fn run() { #![cfg(unix)] }\n"),
            run("fn run() { #![cfg(windows)] }\n")
        );
        assert_ne!(
            run("impl S { #![cfg(unix)] fn run(&self) {} }\n"),
            run("impl S { #![cfg(windows)] fn run(&self) {} }\n")
        );
        assert_eq!(
            run("fn run() { #![cfg(unix)] let x = 1; }\n"),
            run("fn run() { #![cfg(unix)] let x = 2; }\n"),
            "executable statements stay out of the signature"
        );
        assert_eq!(
            run("mod api { #[cfg(unix)] fn helper() {} pub fn run() {} }\n"),
            run("mod api { #[cfg(windows)] fn helper() {} pub fn run() {} }\n"),
            "a sibling's outer attribute belongs to that sibling"
        );
    }

    #[test]
    fn python_return_tuples_ignore_wrapping_parentheses() {
        let body = |source: &str| {
            parse_file("a.py", source, Lang::Python).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_eq!(
            body("def f():\n    return a, b\n"),
            body("def f():\n    return (a, b)\n")
        );
        assert_eq!(
            body("def f():\n    return (a, b)\n"),
            body("def f():\n    return ((a, b))\n")
        );
        assert_ne!(
            body("def f():\n    return a\n"),
            body("def f():\n    return a,\n")
        );
        assert_eq!(
            body("def f():\n    return a, b\n"),
            body("def f():\n    return a, b,\n")
        );
    }

    #[test]
    fn python_debug_fstrings_normalize_past_the_depth_cap() {
        let body = |debug: &str| {
            let chain = (0..300).fold(format!("f\"{{x={debug}}}\""), |inner, _| {
                format!("{inner} + 1")
            });
            let source = format!("def f():\n    return {chain}\n");
            parse_file("a.py", &source, Lang::Python).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_ne!(body(""), body(" "));
    }

    #[test]
    fn rust_raw_identifiers_are_the_same_anchor() {
        let parsed = |source: &str| {
            parse_file("a.rs", source, Lang::Rust)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.qualified_name.ends_with("run"))
                .expect("run")
        };
        let plain = parsed("fn run() { let x = 1; }\n");
        let raw = parsed("fn r#run() { let x = 1; }\n");
        assert_eq!(plain.qualified_name, raw.qualified_name);
        assert_eq!(plain.signature_hash, raw.signature_hash);
        assert_ne!(
            parse_file("a.rs", "fn f() { probe!(run); }", Lang::Rust).unwrap()[0].body_hash,
            parse_file("a.rs", "fn f() { probe!(r#run); }", Lang::Rust).unwrap()[0].body_hash,
            "macro input keeps raw identifier spelling"
        );
    }

    #[test]
    fn rust_generic_method_names_are_canonical() {
        let name = |source: &str| {
            let symbols = parse_file("a.rs", source, Lang::Rust).unwrap();
            symbols
                .iter()
                .find(|symbol| symbol.qualified_name.contains("::"))
                .expect("method")
                .qualified_name
                .clone()
        };
        assert_eq!(name("impl<T> Foo<T> { fn run(&self) {} }"), "Foo<T>::run");
        assert_eq!(name("impl dyn A { fn go(&self) {} }"), "dyn A::go");
    }

    #[test]
    fn javascript_arrow_functions_are_symbols() {
        let symbols = parse_file(
            "a.js",
            "export const run = (x) => x + 1;\n",
            Lang::JavaScript,
        )
        .unwrap();
        assert!(
            symbols
                .iter()
                .any(|symbol| symbol.qualified_name == "run" && symbol.kind == "function"),
            "{symbols:?}"
        );
        let symbols = parse_file(
            "a.js",
            "const run = ((x => x));\nconst value = 1;\n",
            Lang::JavaScript,
        )
        .unwrap();
        assert!(
            symbols.iter().any(|symbol| symbol.qualified_name == "run"),
            "any number of parentheses keeps the arrow: {symbols:?}"
        );
        assert!(
            !symbols
                .iter()
                .any(|symbol| symbol.qualified_name == "value"),
            "a plain declarator is not a function symbol: {symbols:?}"
        );
    }

    #[test]
    fn typescript_single_arrow_parameters_normalize() {
        for lang in [Lang::TypeScript, Lang::Tsx] {
            let signature = |source: &str| {
                parse_file("a.ts", source, lang)
                    .unwrap()
                    .into_iter()
                    .find(|symbol| symbol.qualified_name == "run")
                    .expect("run")
                    .signature_hash
            };
            assert_eq!(
                signature("const run = x => x;\n"),
                signature("const run = (x) => x;\n")
            );
            assert_ne!(
                signature("const run = x => x;\n"),
                signature("const run = (x: number) => x;\n"),
                "an annotation is not formatting"
            );
        }
    }

    #[test]
    fn deep_javascript_arrows_keep_the_parameter_wrapper_rule() {
        let body = |arrow: &str| {
            let inner = (0..300).fold(format!("const f = {arrow};"), |inner, _| {
                format!("{{ {inner} }}")
            });
            let (symbols, incomplete) = parse_file_checked(
                "a.js",
                &format!("function outer() {{ {inner} }}\n"),
                Lang::JavaScript,
            )
            .unwrap();
            assert!(!incomplete, "the fixture must parse completely");
            symbols
                .into_iter()
                .find(|symbol| symbol.qualified_name == "outer")
                .expect("outer")
                .body_hash
        };
        assert_eq!(body("x => x"), body("(x) => x"));
        assert_ne!(body("x => x"), body("(x = 1) => x"));
    }

    #[test]
    fn typescript_declarations_are_symbols() {
        let symbols = parse_file(
            "api.d.ts",
            "export declare function run(x: number): void;\n",
            Lang::TypeScript,
        )
        .unwrap();
        assert!(
            symbols
                .iter()
                .any(|symbol| symbol.qualified_name == "run" && symbol.kind == "function"),
            "{symbols:?}"
        );
    }

    #[test]
    fn typescript_declaration_overloads_share_one_row() {
        let signature = |first: &str| {
            let source = format!(
                "declare function run({first}): void;\ndeclare function run(x: unknown): void;\n"
            );
            let mut runs = parse_file("api.d.ts", &source, Lang::TypeScript)
                .unwrap()
                .into_iter()
                .filter(|symbol| symbol.qualified_name == "run");
            let first = runs.next().expect("run");
            assert!(runs.next().is_none(), "one row per declared name");
            first.signature_hash
        };
        assert_ne!(signature("x: string"), signature("x: number"));
    }

    #[test]
    fn interleaved_ambient_overloads_stay_in_the_signature() {
        let signature = |first: &str| {
            let source = format!(
                "declare function f({first}): void;\ndeclare function g(): void;\ndeclare function f(x: unknown): void;\n"
            );
            let mut symbols = parse_file("api.d.ts", &source, Lang::TypeScript)
                .unwrap()
                .into_iter()
                .filter(|symbol| symbol.qualified_name == "f");
            let f = symbols.next().expect("f");
            assert!(symbols.next().is_none(), "one row per overloaded name");
            f.signature_hash
        };
        assert_ne!(
            signature("x: string"),
            signature("x: number"),
            "an overload before another declaration still counts"
        );
    }

    #[test]
    fn an_attribute_is_inside_the_hash_budget() {
        let source = format!("#[doc = \"{}\"]\npub fn f() {{}}\n", "x".repeat(70_000));
        let (symbols, incomplete) = parse_file_checked("a.rs", &source, Lang::Rust).unwrap();
        assert!(!incomplete, "an attribute the symbol charges is budgeted");
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0].qualified_name, "f");
    }

    #[test]
    fn a_file_past_its_hash_budget_is_incomplete() {
        let mut source = String::new();
        for _ in 0..300 {
            source.push_str("function f() { ");
        }
        source.push_str("return 1;");
        for _ in 0..300 {
            source.push('}');
        }
        let (_, incomplete) = parse_file_checked("a.js", &source, Lang::JavaScript).unwrap();
        assert!(incomplete, "nested bodies stop at the per-file budget");
        assert!(
            ParserCache::default()
                .parse("a.js", &source, Lang::JavaScript)
                .is_err(),
            "the convenience API never returns a partial inventory"
        );
        let (_, incomplete) =
            parse_file_checked("a.js", "function f() { return 1; }\n", Lang::JavaScript).unwrap();
        assert!(!incomplete);
    }

    #[test]
    fn comments_do_not_consume_the_hash_budget() {
        let source = |comment: &str| {
            // Nested functions, not blocks: every enclosing symbol revisits
            // the comment, so hashing its raw span would exhaust the budget.
            // The pad keeps the minimum budget from hiding that: it is charged
            // once, while the comment would be charged once per enclosure.
            let inner = (0..40).fold(format!("const f = {comment} x => x;"), |inner, level| {
                format!("function g{level}() {{ {inner} }}")
            });
            let pad = format!("const pad = \"{}\";\n", "p".repeat(64 * 1024));
            parse_file_checked(
                "a.js",
                &format!("{pad}function outer() {{ {inner} }}\n"),
                Lang::JavaScript,
            )
            .unwrap()
        };
        let (thin, incomplete) = source("/* note */");
        assert!(!incomplete);
        let (fat, incomplete) = source(&format!("/* {} */", "x".repeat(512 * 1024)));
        assert!(!incomplete, "a comment is trivia for the budget");
        let body = |symbols: &[ParsedSymbol]| {
            symbols
                .iter()
                .find(|symbol| symbol.qualified_name == "outer")
                .expect("outer")
                .body_hash
                .clone()
        };
        assert_eq!(body(&thin), body(&fat));
    }

    #[test]
    fn removing_a_comment_does_not_change_the_hash_budget() {
        let incomplete = |comment: &str| {
            let inner = (0..100).fold(
                format!("const pad = \"{}\";{comment}", "p".repeat(4 * 1024)),
                |inner, level| format!("function g{level}() {{ {inner} }}"),
            );
            parse_file_checked("a.js", &inner, Lang::JavaScript)
                .unwrap()
                .1
        };
        assert_eq!(
            incomplete(""),
            incomplete(&format!("/* {} */", "x".repeat(64 * 1024))),
            "the budget counts charged bytes, not comments"
        );
    }

    #[test]
    fn an_incomplete_parse_still_remaps_byte_offsets() {
        let mut text = String::from("function first() { return 1; }\n");
        for _ in 0..300 {
            text.push_str("function f() { ");
        }
        text.push_str("return 1;");
        for _ in 0..300 {
            text.push('}');
        }
        let bytes = format!("\u{feff}{text}");
        let (source, map) = decode_source_with_offsets("a.js", bytes.as_bytes()).unwrap();
        let map = map.expect("a BOM produces an offset map");
        let (symbols, incomplete) = ParserCache::default()
            .parse_checked_mapped("a.js", &source, Lang::JavaScript, Some(&map))
            .unwrap();
        assert!(incomplete);
        let first = symbols
            .iter()
            .find(|symbol| symbol.qualified_name == "first")
            .expect("the first symbol was parsed before the budget ran out");
        assert_eq!(first.start_byte, 3, "offsets point at the original file");
    }

    #[test]
    fn javascript_arrow_binding_modifiers_change_signature() {
        let signature = |source: &str| {
            parse_file("a.js", source, Lang::JavaScript)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.qualified_name == "run")
                .expect("run")
                .signature_hash
        };
        assert_ne!(
            signature("export const run = x => x + 1;\n"),
            signature("const run = x => x + 1;\n")
        );
        assert_eq!(
            signature("const run = x => x;\n"),
            signature("const run = (x) => x;\n")
        );
        assert_ne!(
            signature("export function run() {}\n"),
            signature("function run() {}\n")
        );
        assert_ne!(
            signature("const run = x => x + 1;\n"),
            signature("let run = x => x + 1;\n")
        );
        assert_eq!(
            signature("export const run = x => x;\n"),
            signature("export const /* note */ run = x => x;\n"),
            "a comment does not drop the binding"
        );
        assert_eq!(
            signature("export const run = x => x, other = 1;\n"),
            signature("export const run = x => x, other = 2;\n"),
            "a sibling initializer is not part of run"
        );
        assert_eq!(
            signature("export const other = 1, run = x => x;\n"),
            signature("export const other = 2, run = x => x;\n"),
            "an earlier sibling initializer is not part of run"
        );
        assert_ne!(
            signature("export const run = x => x, other = 1;\n"),
            signature("const run = x => x, other = 1;\n"),
            "export stays in the signature with several declarators"
        );
        assert_ne!(
            signature("const run = x => x, other = 1;\n"),
            signature("let run = x => x, other = 1;\n"),
            "the declaration kind stays in the signature"
        );
    }

    #[test]
    fn javascript_template_line_endings_are_normalized() {
        let body = |source: &str| {
            parse_file("a.js", source, Lang::JavaScript).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_eq!(
            body("function f() { const s = `a\nb`; }"),
            body("function f() { const s = `a\r\nb`; }")
        );
    }

    #[test]
    fn javascript_public_keys_keep_quotes_distinct() {
        let name = |source: &str| {
            parse_file("a.js", source, Lang::JavaScript)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.kind == "method")
                .expect("method")
                .qualified_name
        };
        assert_ne!(
            name("class A { \"#run\"() {} }"),
            name("class A { '\"#run\"'() {} }")
        );
    }

    #[test]
    fn computed_method_names_ignore_formatting() {
        let name = |source| {
            parse_file("a.js", source, Lang::JavaScript)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.kind == "method")
                .expect("method")
                .qualified_name
        };
        assert_eq!(
            name("class A { [\"run\"]() {} }\n"),
            name("class A { [ \"run\" ]() {} }\n")
        );
        assert_ne!(
            name("class A { ['run']() { return 1; } }\n"),
            name("class A { \"[ ' run ' ]\"() { return 1; } }\n")
        );
    }

    #[test]
    fn a_parenthesized_go_type_is_the_same_struct() {
        let body = |source: &str| {
            parse_file("a.go", source, Lang::Go)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.qualified_name == "T")
                .expect("struct")
                .body_hash
        };
        assert_eq!(
            body("package p\ntype T struct{ X int }\n"),
            body("package p\ntype T (struct{ X int })\n")
        );
    }

    #[test]
    fn grouping_parentheses_do_not_change_the_body() {
        let body = |source: &str| {
            parse_file("a.py", source, Lang::Python).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_eq!(
            body("def f(x):\n    return x + 1\n"),
            body("def f(x):\n    return (\n        x + 1\n    )\n")
        );
        assert_ne!(
            body("def f(x):\n    return (1,)\n"),
            body("def f(x):\n    return 1\n"),
            "a tuple comma is semantic"
        );
        assert_ne!(
            body("def f(a, b, c):\n    return (a + b) * c\n"),
            body("def f(a, b, c):\n    return a + b * c\n"),
            "precedence stays"
        );
        assert_eq!(
            body("def f(x):\n    return (((x)))\n"),
            body("def f(x):\n    return x\n"),
            "grouping chains are one wrapper"
        );
        let js = |source: &str| {
            parse_file("a.js", source, Lang::JavaScript).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_ne!(
            js("function f(obj) { return (obj?.a).b; }"),
            js("function f(obj) { return obj?.a.b; }"),
            "grouping changes JavaScript semantics"
        );
    }

    #[test]
    fn python_cr_line_endings_parse_like_lf() {
        let (text, map) = decode_source_with_offsets("a.py", b"def f():\r    return 1\r").unwrap();
        assert_eq!(text, "def f():\n    return 1\n");
        let (symbols, incomplete) = ParserCache::default()
            .parse_checked_mapped("a.py", &text, Lang::Python, map.as_deref())
            .unwrap();
        assert!(!incomplete, "CR line endings must parse completely");
        assert_eq!(symbols.len(), 1, "CR line endings still parse");
        assert_eq!(symbols[0].start_byte, 0);
    }

    #[test]
    fn a_python_cookie_ignores_lone_cr_line_breaks() {
        // Three physical lines: the cookie on the third does not apply.
        let source = b"# first\r# second\r# coding: latin-1\nx = '\xc3\xa9'\n";
        assert_eq!(
            decode_source("a.py", source),
            Some("# first\n# second\n# coding: latin-1\nx = '\u{e9}'\n".to_string())
        );
    }

    #[test]
    fn formatting_edges_keep_the_same_hash() {
        let body = |source: &str, lang| parse_file("a", source, lang).unwrap()[0].body_hash.clone();
        assert_eq!(
            body("def f():\n    g(); h()\n", Lang::Python),
            body("def f():\n    g()\n    h()\n", Lang::Python)
        );
        assert_eq!(
            body("def f():\n    return \"\"\"ok\"\"\"\n", Lang::Python),
            body("def f():\n    return \'\'\'ok\'\'\'\n", Lang::Python)
        );
        assert_eq!(
            body("fn f(x: i32) { match x { _ => 1 } }", Lang::Rust),
            body("fn f(x: i32) { match x { _ => 1, } }", Lang::Rust)
        );
        assert_eq!(
            body("package p\nfunc f() { s := `a\nb` }\n", Lang::Go),
            body("package p\nfunc f() { s := `a\r\nb` }\n", Lang::Go)
        );
        assert_eq!(
            body("class A {\n  x = 1\n  y = 2\n}\n", Lang::JavaScript),
            body("class A {\n  x = 1;\n  y = 2\n}\n", Lang::JavaScript)
        );
    }

    #[test]
    fn a_python_marker_can_be_repeated_after_an_empty_one() {
        let bytes = b"# coding: ! coding: latin-1\nx = '\xe9'\n";
        assert_eq!(
            decode_source("a.py", bytes),
            Some("# coding: ! coding: latin-1\nx = '\u{e9}'\n".to_string())
        );
    }

    #[test]
    fn a_quoted_javascript_method_is_named_by_its_key() {
        let name = |source: &str| {
            parse_file("a.js", source, Lang::JavaScript)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.kind == "method")
                .expect("method")
                .qualified_name
        };
        assert_eq!(
            name("class A { \"run\"() {} }"),
            name("class A { 'run'() {} }")
        );
    }

    #[test]
    fn a_declare_modifier_changes_the_signature() {
        let signature = |source| {
            parse_file("a.ts", source, Lang::TypeScript)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.qualified_name == "A")
                .expect("class")
                .signature_hash
        };
        assert_ne!(signature("class A {}\n"), signature("declare class A {}\n"));
    }

    #[test]
    fn interface_type_constraints_change_method_signatures() {
        let signature = |bound: &str| {
            let source = format!("interface API<T extends {bound}> {{ run(x: T): void }}\n");
            let symbols = parse_file("a.ts", &source, Lang::TypeScript).unwrap();
            symbols
                .iter()
                .find(|symbol| symbol.kind == "method")
                .expect("method")
                .signature_hash
                .clone()
        };
        assert_ne!(signature("string"), signature("number"));
    }

    #[test]
    fn typescript_standalone_method_signatures_are_symbols() {
        let symbols = parse_file(
            "a.ts",
            "export declare class API { run(x: number): void; }\n",
            Lang::TypeScript,
        )
        .unwrap();
        assert!(
            symbols
                .iter()
                .any(|symbol| symbol.qualified_name == "API::run"),
            "{symbols:?}"
        );
    }

    #[test]
    fn interface_methods_keep_their_own_scope() {
        let symbols = parse_file(
            "a.ts",
            "interface A { run(x: string): void }\ninterface B { run(x: number): void }\n",
            Lang::TypeScript,
        )
        .unwrap();
        let names: Vec<_> = symbols
            .iter()
            .filter(|symbol| symbol.kind == "method")
            .map(|symbol| symbol.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"A::run"), "{names:?}");
        assert!(names.contains(&"B::run"), "{names:?}");
    }

    #[test]
    fn ambient_method_overloads_share_one_signature() {
        let signature = |first: &str| {
            let source =
                format!("declare class API {{ run(x: {first}): void; run(x: number): void; }}\n");
            let mut runs = parse_file("api.d.ts", &source, Lang::TypeScript)
                .unwrap()
                .into_iter()
                .filter(|symbol| symbol.qualified_name == "API::run");
            let run = runs.next().expect("run");
            assert!(runs.next().is_none(), "one row per ambient overload");
            run.signature_hash
        };
        assert_ne!(signature("string"), signature("boolean"));
    }

    #[test]
    fn quoted_ambient_method_overloads_keep_their_signatures() {
        let signature = |first: &str| {
            let source = format!(
                "declare class API {{ \"run\"(x: {first}): void; \"run\"(x: number): void; }}\n"
            );
            let mut runs = parse_file("api.d.ts", &source, Lang::TypeScript)
                .unwrap()
                .into_iter()
                .filter(|symbol| symbol.qualified_name == "API::run");
            let run = runs.next().expect("run");
            assert!(runs.next().is_none(), "one row per quoted overload");
            run.signature_hash
        };
        assert_ne!(
            signature("string"),
            signature("boolean"),
            "an earlier quoted overload stays in the signature"
        );
    }

    #[test]
    fn a_declared_ascii_cookie_rejects_high_bytes() {
        assert_eq!(
            decode_source("a.py", b"# coding: ascii\nx = '\xc3\xa9'\n"),
            None
        );
        assert_eq!(
            decode_source("a.py", b"# coding: ascii\nx = 'a'\n"),
            Some("# coding: ascii\nx = 'a'\n".to_string())
        );
    }

    #[test]
    fn a_bom_requires_the_canonical_utf8_cookie() {
        assert_eq!(
            decode_source(
                "a.py",
                b"\xef\xbb\xbf# coding: utf8\ndef f():\n    return 1\n"
            ),
            None,
            "CPython rejects the bare utf8 alias after a BOM"
        );
        assert!(
            decode_source(
                "a.py",
                b"\xef\xbb\xbf# coding: utf-8\ndef f():\n    return 1\n"
            )
            .is_some()
        );
    }

    #[test]
    fn invalid_utf8_rust_has_no_offsets() {
        let bytes = b"// caf\xe9\npub fn f() {}\n";
        assert!(decode_source_with_offsets("a.rs", bytes).is_none());
    }

    #[test]
    fn typescript_overloads_join_the_implementation() {
        let signature = |source| {
            let symbols = parse_file("a.ts", source, Lang::TypeScript).unwrap();
            let mut found = symbols
                .iter()
                .filter(|symbol| symbol.qualified_name == "f")
                .map(|symbol| symbol.signature_hash.clone());
            let first = found.next().expect("implementation");
            assert!(found.next().is_none(), "overloads are not their own rows");
            first
        };
        assert_ne!(
            signature("function f(x: string): void;\nfunction f(x: unknown) {}\n"),
            signature("function f(x: number): void;\nfunction f(x: unknown) {}\n")
        );
        assert_ne!(
            signature("function f(x: string): void;\n// note\nfunction f(x: unknown) {}\n"),
            signature("function f(x: number): void;\n// note\nfunction f(x: unknown) {}\n"),
            "an overload before a comment still belongs to the implementation"
        );
    }

    #[test]
    fn rust_macro_punctuation_keeps_its_spacing() {
        let body = |source: &str| {
            parse_file("a.rs", source, Lang::Rust).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_ne!(
            body("fn f() { joint!(++); }"),
            body("fn f() { joint!(+ +); }"),
            "joint punctuation is visible to the macro"
        );
        assert_ne!(
            body("fn f() { probe!(+=+); }"),
            body("fn f() { probe!(+= +); }"),
            "a compound token keeps its spacing boundary"
        );
        assert_ne!(
            body("fn f() { probe!('a); }"),
            body("fn f() { probe!(' a); }"),
            "a lifetime quote carries joint spacing"
        );
        assert_ne!(
            body("fn f() { probe!(r\"x\"); }"),
            body("fn f() { probe!(r#\"x\"#); }"),
            "macro input keeps raw-string delimiters"
        );
        assert_ne!(
            body("fn f() { probe!(/** one */); }"),
            body("fn f() { probe!(/** two */); }"),
            "doc attributes are macro input"
        );
        assert_eq!(
            body("fn f() { probe!(\n//// one\n); }"),
            body("fn f() { probe!(\n//// two\n); }"),
            "//// is an ordinary comment"
        );
        assert_eq!(
            body("fn f() { joint!(++); }"),
            body("fn f() { joint!( ++ ); }"),
            "spacing outside the punctuation pair stays trivia"
        );
    }

    #[test]
    fn javascript_bare_cr_ends_a_line_comment() {
        let body = |source: &str| {
            parse_file("a.js", source, Lang::JavaScript).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_eq!(
            body("function f() { g([1]); }"),
            body("function f() { g([1, // note\r]); }")
        );
    }

    #[test]
    fn comment_only_jsx_children_are_trivia() {
        let body = |source: &str| {
            parse_file("a.tsx", source, Lang::Tsx).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_eq!(
            body("function f() { return <div></div>; }"),
            body("function f() { return <div>{/* note */}</div>; }")
        );
        assert_ne!(
            body("function f() { return <div></div>; }"),
            body("function f() { return <div>{x}</div>; }")
        );
    }

    #[test]
    fn rust_raw_strings_ignore_delimiter_padding() {
        let body = |source: &str| {
            parse_file("a.rs", source, Lang::Rust).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_eq!(
            body("fn f() { let s = r\"x\"; }"),
            body("fn f() { let s = r#\"x\"#; }")
        );
        let nested = |prefix: &str| {
            let source = format!(
                "fn f() {{ let s = {}r\"x\"{}; }}",
                "(".repeat(300),
                ")".repeat(300)
            );
            body(&source.replace("r\"x\"", &format!("{prefix}\"x\"")))
        };
        assert_ne!(nested("r"), nested("br"));
    }

    #[test]
    fn python_format_expressions_normalize_past_the_depth_cap() {
        let body = |expression: &str| {
            let deep = ["f\"{x:{", expression, " }}\""].concat();
            let chain = (0..300).fold(deep, |inner, _| format!("1 + ({inner})"));
            let source = format!("def f():\n    return {chain}\n");
            parse_file("a.py", &source, Lang::Python).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_eq!(body("w+1"), body("w + 1"));
        let grouped = |operand: &str| {
            let chain = (0..300).fold(operand.to_string(), |inner, _| format!("1 + ({inner})"));
            let source = format!("def f():\n    return {chain}\n");
            parse_file("a.py", &source, Lang::Python).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_eq!(grouped("x"), grouped("(x)"));
    }

    #[test]
    fn invalid_utf8_is_rejected_outside_python() {
        assert_eq!(decode_source("a.rs", b"fn f() { let s = \"\xe9\"; }"), None);
        assert!(decode_source("a.py", b"# coding: latin-1\nx = '\xe9'\n").is_some());
    }

    #[test]
    fn rust_crlf_is_normalized_before_hashing() {
        let body = |source: &[u8]| {
            let text = decode_source("a.rs", source).expect("decode");
            parse_file("a.rs", &text, Lang::Rust).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_eq!(
            body(b"fn f() { let s = r\"a\nb\"; }\n"),
            body(b"fn f() { let s = r\"a\r\nb\"; }\n"),
            "Rust defines CRLF as a line ending, not raw string content"
        );
        assert_eq!(
            decode_source("a.rs", b"// a\rlet x = 1;\n").expect("decode"),
            "// a\rlet x = 1;\n",
            "a bare CR stays inside a Rust line comment"
        );
    }

    #[test]
    fn a_tree_with_syntax_errors_is_reported() {
        let (_, broken) =
            parse_file_checked("a.rs", "fn ok() {}\nfn broken( {", Lang::Rust).unwrap();
        assert!(broken);
        let (_, clean) = parse_file_checked("a.rs", "fn ok() {}\n", Lang::Rust).unwrap();
        assert!(!clean);
    }

    #[test]
    fn tuple_trailing_commas_are_optional_once_a_tuple_exists() {
        let body = |source: &str, lang| parse_file("a", source, lang).unwrap()[0].body_hash.clone();
        assert_eq!(
            body("fn f() { let t = (1, 2); }", Lang::Rust),
            body("fn f() { let t = (1, 2,); }", Lang::Rust),
            "a multi-element tuple may drop its final comma"
        );
        assert_ne!(
            body("fn f() { let t = (1); }", Lang::Rust),
            body("fn f() { let t = (1,); }", Lang::Rust),
            "one element needs its comma to stay a tuple"
        );
        assert_eq!(
            body("def f():\n    return (1, 2)\n", Lang::Python),
            body("def f():\n    return (1, 2,)\n", Lang::Python)
        );
        assert_eq!(
            body("fn f() { match x { (a, b,) => {} } }", Lang::Rust),
            body("fn f() { match x { (a, b) => {} } }", Lang::Rust)
        );
        assert_eq!(
            body("fn f() { if let Foo(a, b,) = x {} }", Lang::Rust),
            body("fn f() { if let Foo(a, b) = x {} }", Lang::Rust)
        );
        assert_eq!(
            body("fn f() { if let [x,] = y {} }", Lang::Rust),
            body("fn f() { if let [x] = y {} }", Lang::Rust)
        );
        assert_eq!(
            body("fn f() { if let S { x, } = y {} }", Lang::Rust),
            body("fn f() { if let S { x } = y {} }", Lang::Rust)
        );
        assert_ne!(
            body("def f():\n    return (1)\n", Lang::Python),
            body("def f():\n    return (1,)\n", Lang::Python)
        );
        assert_eq!(
            body("def f():\n    return x[a, b]\n", Lang::Python),
            body("def f():\n    return x[a, b,]\n", Lang::Python)
        );
        assert_ne!(
            body("def f():\n    return x[a]\n", Lang::Python),
            body("def f():\n    return x[a,]\n", Lang::Python)
        );
    }

    #[test]
    fn rust_singleton_tuple_types_keep_their_comma() {
        let signature = |source: &str| {
            parse_file("a.rs", source, Lang::Rust).unwrap()[0]
                .signature_hash
                .clone()
        };
        assert_ne!(
            signature("fn f(_: (u8,)) {}\n"),
            signature("fn f(_: (u8)) {}\n"),
            "a one-element tuple type is not a parenthesized type"
        );
        assert_eq!(
            signature("fn f(_: (u8, u8,)) {}\n"),
            signature("fn f(_: (u8, u8)) {}\n")
        );
    }

    #[test]
    fn typescript_object_type_separators_are_optional() {
        let signature = |source: &str| {
            parse_file("a.ts", source, Lang::TypeScript).unwrap()[0]
                .signature_hash
                .clone()
        };
        assert_eq!(
            signature("function f(x: { a: number }) {}\n"),
            signature("function f(x: { a: number; }) {}\n")
        );
        assert_eq!(
            signature("function f(x: { a: number; b: string }) {}\n"),
            signature("function f(x: { a: number, b: string }) {}\n")
        );
    }

    #[test]
    fn trailing_commas_are_optional_in_every_language() {
        let body = |source: &str, lang| parse_file("a", source, lang).unwrap()[0].body_hash.clone();
        let same = [
            (
                Lang::Python,
                "def f():\n    g([1], 2)\n",
                "def f():\n    g([1,], 2,)\n",
            ),
            (
                Lang::TypeScript,
                "function f() { g([1], { a: 1 }); }",
                "function f() { g([1,], { a: 1, },); }",
            ),
            (
                Lang::Go,
                "package p\nfunc f() { g(T{1}) }\n",
                "package p\nfunc f() { g(T{1,},) }\n",
            ),
        ];
        for (lang, plain, comma) in same {
            assert_eq!(body(plain, lang), body(comma, lang), "{lang:?}");
        }
        assert_eq!(
            body("def f():\n    return [1]\n", Lang::Python),
            body("def f():\n    return [1, # note\n        ]\n", Lang::Python),
            "a Python comment is trivia, not an element"
        );
        assert_eq!(
            body(
                "fn f() { g([1, /* outer /* inner */ tail */]); }",
                Lang::Rust
            ),
            body("fn f() { g([1]); }", Lang::Rust),
            "nested block comments are trivia"
        );
        assert_eq!(
            body("package p\nfunc f() { g([]int{1, /* /* */}) }\n", Lang::Go),
            body("package p\nfunc f() { g([]int{1}) }\n", Lang::Go),
            "Go comments do not nest"
        );
        assert_ne!(
            body("def f():\n    g((1))\n", Lang::Python),
            body("def f():\n    g((1,))\n", Lang::Python)
        );
        assert_ne!(
            body("function f() { g([]); }", Lang::JavaScript),
            body("function f() { g([,]); }", Lang::JavaScript)
        );
        assert_ne!(
            body("function f() { g([]); }", Lang::JavaScript),
            body("function f() { g([/* note */,]); }", Lang::JavaScript)
        );
        assert_eq!(
            body("function f() { const a = 1\n return a }", Lang::JavaScript),
            body(
                "function f() { const a = 1;\n return a; }",
                Lang::JavaScript
            )
        );
        assert_eq!(
            body(
                "function f() { const { x } = obj; return x; }",
                Lang::JavaScript
            ),
            body(
                "function f() { const { x, } = obj; return x; }",
                Lang::JavaScript
            )
        );
        assert_eq!(
            body("package p\nfunc f() { g(); h() }\n", Lang::Go),
            body("package p\nfunc f() {\n\tg()\n\th()\n}\n", Lang::Go)
        );
        assert_eq!(
            body("package p\ntype T struct { X int; Y int }\n", Lang::Go),
            body(
                "package p\ntype T struct {\n\tX int\n\tY int\n}\n",
                Lang::Go
            )
        );
        assert_eq!(
            body("package p\nfunc f() { const (x = 1; y = 2;) }\n", Lang::Go),
            body(
                "package p\nfunc f() {\n\tconst (\n\t\tx = 1\n\t\ty = 2\n\t)\n}\n",
                Lang::Go
            ),
            "grouped constants use separators only for formatting"
        );
        assert_ne!(
            body("package p\nfunc f() { g() }\n", Lang::Go),
            body("package p\nfunc f() { g(); ; }\n", Lang::Go),
            "an empty statement is not a separator"
        );
        assert_ne!(
            body("fn f() -> i32 { g() }", Lang::Rust),
            body("fn f() -> i32 { g(); }", Lang::Rust)
        );
    }

    #[test]
    fn literal_text_hidden_behind_zero_width_tokens_is_semantic() {
        let body = |source: &str, lang| parse_file("a", source, lang).unwrap()[0].body_hash.clone();
        assert_ne!(
            body("def f():\n    return \"a\\n\"\n", Lang::Python),
            body("def f():\n    return \"b\\n\"\n", Lang::Python)
        );
        assert_ne!(
            body("def f():\n    return f\"{x:03}\"\n", Lang::Python),
            body("def f():\n    return f\"{x:04}\"\n", Lang::Python)
        );
        assert_ne!(
            body("def f():\n    return f\"{x=}\"\n", Lang::Python),
            body("def f():\n    return f\"{ x = }\"\n", Lang::Python)
        );
        assert_ne!(
            body("def f():\n    return f\"{x=}\"\n", Lang::Python),
            body("def f():\n    return f\"{x= }\"\n", Lang::Python)
        );
        assert_eq!(
            body("def f():\n    return f\"{x=:{w+1}}\"\n", Lang::Python),
            body("def f():\n    return f\"{x=:{w + 1}}\"\n", Lang::Python)
        );
        assert_eq!(
            body("def f():\n    return f\"{x+1}\"\n", Lang::Python),
            body("def f():\n    return f\"{ x + 1 }\"\n", Lang::Python)
        );
        assert_ne!(
            body("fn f() -> &'static str { \"a\\n\" }", Lang::Rust),
            body("fn f() -> &'static str { \"b\\n\" }", Lang::Rust)
        );
    }

    #[test]
    fn python_floor_division_is_semantic() {
        let body = |source| {
            parse_file("a.py", source, Lang::Python).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_ne!(
            body("def f(a, b):\n    a // b\n    return a\n"),
            body("def f(a, b):\n    a //= b\n    return a\n"),
        );
    }

    #[test]
    fn moving_an_else_between_blocks_changes_the_hash() {
        let body = |source: &str| {
            parse_file("a.py", source, Lang::Python).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_ne!(
            body(
                "def f(x):\n    if x:\n        if x:\n            return 1\n        else:\n            return 2\n"
            ),
            body(
                "def f(x):\n    if x:\n        if x:\n            return 1\n    else:\n        return 2\n"
            )
        );
    }

    #[test]
    fn sibling_blocks_keep_their_structure() {
        let body = |source| {
            parse_file("a.py", source, Lang::Python).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_ne!(
            body("def f(x):\n    if x:\n        return 1\n    else:\n        return 2\n"),
            body("def f(x):\n    if x:\n        return 2\n    else:\n        return 1\n"),
        );
    }

    #[test]
    fn rust_trait_impls_keep_distinct_names() {
        let symbols = parse_file(
            "a.rs",
            "struct X;\nimpl Display for X { fn fmt() {} }\nimpl Debug for X { fn fmt() {} }\n",
            Lang::Rust,
        )
        .expect("parse");
        let names: Vec<_> = symbols
            .iter()
            .filter(|symbol| symbol.kind == "method")
            .map(|symbol| symbol.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"<X as Display>::fmt"), "{names:?}");
        assert!(names.contains(&"<X as Debug>::fmt"), "{names:?}");
    }

    #[test]
    fn rust_impl_formatting_keeps_the_qualified_name() {
        let name = |source| {
            parse_file("a.rs", source, Lang::Rust).unwrap()[0]
                .qualified_name
                .clone()
        };
        assert_eq!(
            name("struct Foo<T>;\nimpl<T> Foo<T> { fn run() {} }\n"),
            name("struct Foo<T>;\nimpl<T> Foo< T > { fn run() {} }\n"),
        );
    }

    #[test]
    fn rust_trait_methods_without_a_body_are_symbols() {
        let symbols =
            parse_file("a.rs", "trait T {\n    fn run(&self);\n}\n", Lang::Rust).expect("parse");
        assert!(
            symbols
                .iter()
                .any(|symbol| symbol.qualified_name == "T::run" && symbol.kind == "method"),
            "{symbols:?}"
        );
    }

    #[test]
    fn go_types_do_not_borrow_a_sibling_name() {
        let grouped = parse_file(
            "a.go",
            "package p\ntype (A struct{}; B struct{ X int })\n",
            Lang::Go,
        )
        .unwrap();
        let names: Vec<_> = grouped.iter().map(|s| s.qualified_name.as_str()).collect();
        assert!(names.contains(&"B"), "{names:?}");
        assert!(!names.contains(&"A::B"), "{names:?}");
    }

    #[test]
    fn object_literal_methods_do_not_borrow_the_class_name() {
        let symbols = parse_file(
            "a.js",
            "class A { run() {} init() { return { run() {} }; } }\n",
            Lang::JavaScript,
        )
        .unwrap();
        let runs: Vec<&str> = symbols
            .iter()
            .filter(|symbol| symbol.qualified_name == "A::run")
            .map(|symbol| symbol.qualified_name.as_str())
            .collect();
        assert_eq!(
            runs.len(),
            1,
            "only the class member is A::run: {symbols:?}"
        );
    }

    #[test]
    fn anonymous_class_methods_do_not_borrow_the_outer_class_name() {
        let symbols = parse_file(
            "a.js",
            "class A { make() { return class { run() {} }; } }\n",
            Lang::JavaScript,
        )
        .unwrap();
        assert!(
            !symbols
                .iter()
                .any(|symbol| symbol.qualified_name == "A::run"),
            "{symbols:?}"
        );
    }

    #[test]
    fn grouped_go_types_without_a_final_newline_hash_the_same() {
        let parse = |source: &str| {
            let symbols = parse_file("a.go", source, Lang::Go).unwrap();
            let b = symbols
                .iter()
                .find(|symbol| symbol.qualified_name == "B")
                .expect("B");
            (
                b.body_hash.clone(),
                b.signature_hash.clone(),
                b.start_byte,
                b.end_byte,
            )
        };
        let with_lf = parse("package p\ntype (A struct{}; B struct{ X int })\n");
        let source = "package p\ntype (A struct{}; B struct{ X int })";
        let without = parse(source);
        assert_eq!(with_lf, without);
        assert!(
            without.3 <= i64::try_from(source.len()).expect("length"),
            "ranges stay inside the original file"
        );
    }

    #[test]
    fn go_receiver_unwraps_parenthesized_and_pointer_types() {
        let mut signatures = Vec::new();
        for receiver in ["(t T)", "(t (T))", "(t (*T))", "(t *(T))"] {
            let source = format!("package p\ntype T struct{{}}\nfunc {receiver} Run() {{}}\n");
            let symbols = parse_file("a.go", &source, Lang::Go).expect("parse");
            let symbol = symbols
                .iter()
                .find(|symbol| symbol.qualified_name == "T::Run")
                .unwrap_or_else(|| panic!("{receiver}: {symbols:?}"));
            signatures.push(symbol.signature_hash.clone());
        }
        assert_eq!(
            signatures[0], signatures[1],
            "grouping must not change a value receiver: {signatures:?}"
        );
        assert_eq!(
            signatures[2], signatures[3],
            "grouping must not change a pointer receiver: {signatures:?}"
        );
        assert_ne!(
            signatures[0], signatures[2],
            "a pointer receiver stays distinct from a value receiver: {signatures:?}"
        );
    }

    #[test]
    fn attributes_extend_the_symbol_start_line() {
        let source = "#[inline]\n#[cfg(unix)]\npub fn run() -> u8 { 1 }\n";
        let symbol = parse_file("a.rs", source, Lang::Rust).unwrap().remove(0);
        assert_eq!(
            symbol.start_line, 1,
            "the history range starts at the attribute"
        );
    }

    #[test]
    fn go_receiver_ignores_leading_comments() {
        let symbols = parse_file(
            "a.go",
            "package p\nfunc (/* first */ t T /* last */) Run() {}\n",
            Lang::Go,
        )
        .unwrap();
        assert!(
            symbols
                .iter()
                .any(|symbol| symbol.qualified_name == "T::Run"),
            "{symbols:?}"
        );
        let symbols = parse_file(
            "a.go",
            "package p\ntype T struct{}\nfunc (t * /* note */ T) Run() {}\n",
            Lang::Go,
        )
        .unwrap();
        assert!(
            symbols
                .iter()
                .any(|symbol| symbol.qualified_name == "T::Run"),
            "{symbols:?}"
        );
    }

    #[test]
    fn go_receiver_ignores_comments() {
        let plain = parse_file(
            "a.go",
            "package p\ntype T struct{}\nfunc (t T) Run() {}\n",
            Lang::Go,
        )
        .unwrap();
        let commented = parse_file(
            "a.go",
            "package p\ntype T struct{}\nfunc (t T /* note */) Run() {}\n",
            Lang::Go,
        )
        .unwrap();
        assert_eq!(plain[1].qualified_name, "T::Run");
        assert_eq!(plain[1].qualified_name, commented[1].qualified_name);
    }

    #[test]
    fn rust_raw_string_prefixes_are_semantic() {
        let body = |source| {
            parse_file("a.rs", source, Lang::Rust).unwrap()[0]
                .body_hash
                .clone()
        };
        assert_ne!(
            body("fn f() -> u8 { let x = r\"x\"; 1 }\n"),
            body("fn f() -> u8 { let x = br\"x\"; 1 }\n"),
        );
    }

    #[test]
    fn rust_impl_constraints_change_every_method_signature() {
        let signature = |source| {
            parse_file("a.rs", source, Lang::Rust)
                .unwrap()
                .into_iter()
                .find(|symbol| symbol.kind == "method")
                .unwrap()
                .signature_hash
        };
        assert_ne!(
            signature("struct S<T>;\nimpl<T: Copy> S<T> { fn run(&self) {} }\n"),
            signature("struct S<T>;\nimpl<T: Clone> S<T> { fn run(&self) {} }\n"),
        );
    }

    #[test]
    fn python_indentation_is_semantic() {
        let outside = parse_file(
            "a.py",
            "def f(x):\n    if x:\n        return 1\n    return 2\n",
            Lang::Python,
        )
        .expect("parse");
        let inside = parse_file(
            "a.py",
            "def f(x):\n    if x:\n        return 1\n        return 2\n",
            Lang::Python,
        )
        .expect("parse");
        assert_ne!(outside[0].body_hash, inside[0].body_hash);
    }

    #[test]
    fn typescript_and_go_extract_symbols() {
        let ts = "class A { run(x: number) { return x; } }\nfunction free(y: number) { return y; }";
        let symbols = parse_file("a.ts", ts, Lang::TypeScript).expect("parse");
        assert!(symbols.iter().any(|s| s.qualified_name == "A::run"));
        assert!(symbols.iter().any(|s| s.qualified_name == "free"));

        let go = "package p\n\ntype T struct { X int }\n\nfunc (t T) Run(x int) int { return x }\nfunc Free(y int) int { return y }\n";
        let symbols = parse_file("a.go", go, Lang::Go).expect("parse");
        assert!(symbols.iter().any(|s| s.qualified_name == "T::Run"));
        assert!(symbols.iter().any(|s| s.qualified_name == "Free"));
        assert!(symbols.iter().any(|s| s.kind == "struct"));

        let pointer =
            "package p\n\ntype T struct { X int }\n\nfunc (t *T) Run(x int) int { return x }\n";
        let pointer_symbols = parse_file("b.go", pointer, Lang::Go).expect("parse");
        assert!(
            pointer_symbols.iter().any(|s| s.qualified_name == "T::Run"),
            "{pointer_symbols:?}"
        );

        let multiple = "package p\n\ntype A struct { X int }\ntype B struct { Y int }\n";
        let multiple_symbols = parse_file("c.go", multiple, Lang::Go).expect("parse");
        assert_eq!(
            multiple_symbols
                .iter()
                .filter(|s| s.kind == "struct")
                .count(),
            2,
            "{multiple_symbols:?}"
        );
    }
}
