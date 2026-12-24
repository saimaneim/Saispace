//! Declarative links: static parity between files, generated Markdown blocks
//! and semantic drift watches. They live in `.agents/links/*.toml`, one link
//! per file, like `.agents/checks`.
//!
//! Three kinds:
//! - `value`: two paths (TOML/JSON/YAML/JSONL) must hold the same scalar, or a
//!   JSONL/JSON record must render the block between `<!-- sai:link:<id> -->`
//!   and `<!-- /sai:link -->`.
//! - `set`: a glob, a structured array or a command's JSON output must match
//!   the list inside one Markdown heading (`path.md##Heading`).
//! - `drift`: a set of watched inputs whose hash opens a review when it
//!   changes and the target was not updated in the same diff.

use crate::error::{RulesError, RulesResult};
use crate::model::Severity;
use serde::Deserialize;
use serde_json::Value as Json;
use std::collections::{BTreeSet, HashSet};

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Folder that holds the links, next to `.agents/checks`.
pub const LINKS_DIR: &str = ".agents/links";

const BLOCK_START: &str = "<!-- sai:link:";
const BLOCK_END: &str = "<!-- /sai:link -->";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLink {
    id: String,
    kind: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    severity: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    autofix: bool,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    render: Option<String>,
    #[serde(default)]
    watch: Vec<String>,
    #[serde(default)]
    prompt: Option<String>,
}

/// A parsed link, validated enough to evaluate without re-reading the TOML.
#[derive(Debug, Clone)]
pub struct LinkDef {
    pub id: String,
    pub kind: String,
    pub description: String,
    pub severity: Severity,
    pub source: String,
    pub target: String,
    pub autofix: bool,
    pub subset: bool,
    pub render: String,
    pub watch: Vec<String>,
    pub prompt: String,
}

/// One mismatch or broken block, shaped like a check finding.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LinkFinding {
    pub link: String,
    pub kind: String,
    pub severity: String,
    pub message: String,
    pub path: String,
    pub line: usize,
    pub fixable: bool,
}

/// The watched state of a drift link, ready to be compared with the database.
#[derive(Debug, Clone)]
pub struct DriftInput {
    pub link_id: String,
    pub target: String,
    pub prompt: String,
    pub hash: String,
}

/// Links folder for a repository.
#[must_use]
pub fn links_dir(root: &Path) -> PathBuf {
    root.join(LINKS_DIR)
}

/// Loads and validates every `.agents/links/*.toml`.
///
/// # Errors
///
/// Returns an error if the folder or a link cannot be read, parsed or validated.
pub fn load_links(root: &Path) -> RulesResult<Vec<LinkDef>> {
    let dir = links_dir(root);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .map_err(|source| RulesError::Io {
            path: dir.clone(),
            source,
        })?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
        .collect();
    paths.sort();

    let mut seen = HashSet::new();
    let mut links = Vec::with_capacity(paths.len());
    for path in paths {
        let text = fs::read_to_string(&path).map_err(|source| RulesError::Io {
            path: path.clone(),
            source,
        })?;
        let raw: RawLink = toml::from_str(&text).map_err(|source| RulesError::Parse {
            path: path.clone(),
            source,
        })?;
        let link = LinkDef::from_raw(raw)?;
        if path.file_stem().and_then(|stem| stem.to_str()) != Some(link.id.as_str()) {
            return Err(RulesError::Invalid(
                link.id.clone(),
                format!("must live in {}.toml, found in {}", link.id, path.display()),
            ));
        }
        if !seen.insert(link.id.clone()) {
            return Err(RulesError::Invalid(link.id, "defined twice".to_string()));
        }
        links.push(link);
    }
    links.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(links)
}

impl LinkDef {
    fn from_raw(raw: RawLink) -> RulesResult<Self> {
        if !crate::model::is_valid_id(&raw.id) {
            return Err(RulesError::Invalid(
                raw.id,
                "use lowercase letters, digits and dashes".to_string(),
            ));
        }
        let severity = match raw.severity.as_deref() {
            None | Some("error") => Severity::Error,
            Some("warn") => Severity::Warn,
            Some(other) => {
                return Err(RulesError::Invalid(
                    raw.id,
                    format!("severity must be error or warn, found {other}"),
                ));
            }
        };
        if let Some(mode) = raw.mode.as_deref()
            && !matches!(mode, "exact" | "subset")
        {
            return Err(RulesError::Invalid(
                raw.id,
                format!("mode must be exact or subset, found {mode}"),
            ));
        }
        let kind = raw.kind.to_ascii_lowercase();
        let link = Self {
            id: raw.id,
            kind,
            description: raw.description.unwrap_or_default(),
            severity,
            source: raw.source.unwrap_or_default(),
            target: raw.target.unwrap_or_default(),
            autofix: raw.autofix,
            subset: raw.mode.as_deref() == Some("subset"),
            render: raw.render.unwrap_or_default(),
            watch: raw.watch,
            prompt: raw.prompt.unwrap_or_default(),
        };
        link.validate()?;
        Ok(link)
    }

    fn validate(&self) -> RulesResult<()> {
        let invalid = |msg: String| RulesError::Invalid(self.id.clone(), msg);
        match self.kind.as_str() {
            "value" | "set" => {
                if self.source.is_empty() {
                    return Err(invalid("missing source".to_string()));
                }
                if self.target.is_empty() {
                    return Err(invalid("missing target".to_string()));
                }
            }
            "drift" => {
                for pattern in &self.watch {
                    if compile_glob(pattern).is_none() {
                        return Err(invalid(format!("invalid watch glob `{pattern}`")));
                    }
                }
                if self.watch.is_empty() {
                    return Err(invalid("missing watch".to_string()));
                }
                if self.target.is_empty() {
                    return Err(invalid("missing target".to_string()));
                }
                if self.prompt.is_empty() {
                    return Err(invalid("missing prompt".to_string()));
                }
            }
            other => {
                return Err(invalid(format!(
                    "kind must be value, set or drift, found {other}"
                )));
            }
        }
        if let Some(glob) = self.source.strip_prefix("glob:")
            && compile_glob(glob).is_none()
        {
            return Err(invalid(format!("invalid source glob `{glob}`")));
        }
        Ok(())
    }

    /// True when the link is a coherent-watch entry, the only kind `sai drift` stores.
    #[must_use]
    pub fn is_drift(&self) -> bool {
        self.kind == "drift"
    }

    /// The file a value/set link reads, without its selector.
    #[must_use]
    pub fn source_path(&self) -> Option<&str> {
        if self.kind != "value" && self.kind != "set" {
            return None;
        }
        let spec = self
            .source
            .strip_prefix("file:")
            .unwrap_or(self.source.as_str());
        if spec.starts_with("glob:") || spec.starts_with("command:") {
            return None;
        }
        let path = spec.split("::").next().unwrap_or(spec);
        Some(path.split('#').next().unwrap_or(path))
    }

    /// The Markdown file a link points at, if it points at one.
    #[must_use]
    pub fn target_path(&self) -> &str {
        let target = self.target.split("##").next().unwrap_or(&self.target);
        target.split("::").next().unwrap_or(target)
    }
}

/// Evaluates `value` and `set` links. Read-only, no database, no network.
#[must_use]
pub fn evaluate(root: &Path, links: &[LinkDef]) -> Vec<LinkFinding> {
    let mut findings = Vec::new();
    for link in links {
        let result = match link.kind.as_str() {
            "value" => eval_value(root, link),
            "set" => eval_set(root, link),
            _ => Ok(eval_drift(root, link)),
        };
        match result {
            Ok(mut found) => findings.append(&mut found),
            Err(message) => findings.push(finding(link, message, link.target_path(), 1, false)),
        }
    }
    findings
}

/// Applies every deterministic autofix and returns the ids that changed.
///
/// # Errors
///
/// Returns an error when a link with `autofix` cannot be rendered or written.
pub fn fix(root: &Path, links: &[LinkDef]) -> RulesResult<Vec<String>> {
    let mut fixed = Vec::new();
    for link in links {
        if link.kind != "value" || !link.autofix {
            continue;
        }
        let source = read_ref(root, &link.source).map_err(|message| {
            RulesError::Invalid(link.id.clone(), format!("cannot read source: {message}"))
        })?;
        if let Some((file, selector)) = link.target.split_once("::") {
            let path = root.join(file);
            let text = fs::read_to_string(&path).map_err(|source| RulesError::Io {
                path: path.clone(),
                source,
            })?;
            let updated = set_scalar(&text, file, selector, &source)
                .map_err(|message| RulesError::Invalid(link.id.clone(), message))?;
            if updated != text {
                fs::write(&path, updated).map_err(|source| RulesError::Io {
                    path: path.clone(),
                    source,
                })?;
                fixed.push(link.id.clone());
            }
            continue;
        }
        let rendered = render_block(link, &source);
        let path = root.join(link.target_path());
        let text = fs::read_to_string(&path).map_err(|source| RulesError::Io {
            path: path.clone(),
            source,
        })?;
        let updated = replace_block(&text, &link.id, &rendered).ok_or_else(|| {
            RulesError::Invalid(
                link.id.clone(),
                format!(
                    "missing markers in {}: add {} and {}",
                    link.target_path(),
                    format_args!("{BLOCK_START}{} -->", link.id),
                    BLOCK_END
                ),
            )
        })?;
        if updated != text {
            fs::write(&path, updated).map_err(|source| RulesError::Io {
                path: path.clone(),
                source,
            })?;
            fixed.push(link.id.clone());
        }
    }
    Ok(fixed)
}

/// Rewrites one scalar in a structured file, keeping the rest of its bytes.
fn set_scalar(text: &str, file: &str, selector: &str, value: &Json) -> Result<String, String> {
    if !matches!(value, Json::String(_) | Json::Number(_) | Json::Bool(_)) {
        return Err(format!(
            "{file}::{selector} must be a scalar to autofix, found an object or array"
        ));
    }
    let extension = Path::new(file)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let span = match extension.as_str() {
        "json" | "jsonc" => json_span(text, selector)?,
        "toml" => toml_span(text, selector),
        "yaml" | "yml" => yaml_span(text, selector)?,
        other => return Err(format!("{file}: cannot autofix `{other}` files")),
    };
    let Some((start, end)) = span else {
        return Err(format!("{file} has no `{selector}` to update"));
    };
    let mut out = String::with_capacity(text.len() + 8);
    out.push_str(&text[..start]);
    if start == end && text[..start].ends_with(':') {
        out.push(' ');
    }
    out.push_str(&render_scalar(value, &extension));
    out.push_str(&text[end..]);
    Ok(out)
}

fn render_scalar(value: &Json, extension: &str) -> String {
    match value {
        Json::String(text) if extension == "toml" => toml_string(text),
        Json::String(text) => serde_json::to_string(text).unwrap_or_default(),
        other => scalar(other),
    }
}

fn toml_string(text: &str) -> String {
    let mut out = String::from("\"");
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if control.is_control() => {
                let _ =
                    std::fmt::Write::write_fmt(&mut out, format_args!("\\u{:04X}", control as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Byte span of the value at a dotted path in JSON, tracked by a small scanner
/// so the file keeps its formatting and key order.
fn json_span(text: &str, selector: &str) -> Result<Option<(usize, usize)>, String> {
    let path: Vec<&str> = selector.split('.').filter(|s| !s.is_empty()).collect();
    let bytes = text.as_bytes();
    if path.is_empty() {
        return Ok(None);
    }
    let mut position = 0;
    json_descend(bytes, &mut position, &path).map_err(|err| format!("invalid JSON: {err}"))
}

fn json_descend(
    bytes: &[u8],
    position: &mut usize,
    path: &[&str],
) -> Result<Option<(usize, usize)>, String> {
    json_ws(bytes, position);
    if path.is_empty() {
        let start = *position;
        json_skip(bytes, position)?;
        return Ok(Some((start, *position)));
    }
    match bytes.get(*position) {
        Some(b'{') => {
            *position += 1;
            loop {
                json_ws(bytes, position);
                match bytes.get(*position) {
                    Some(b'}') => return Ok(None),
                    Some(b'"') if !path.is_empty() => {
                        let key = json_string(bytes, position)?;
                        json_ws(bytes, position);
                        if bytes.get(*position) != Some(&b':') {
                            return Err("expected :".to_string());
                        }
                        *position += 1;
                        if key == path[0] {
                            return json_descend(bytes, position, &path[1..]);
                        }
                        json_skip(bytes, position)?;
                        json_ws(bytes, position);
                        match bytes.get(*position) {
                            Some(b',') => *position += 1,
                            Some(b'}') => return Ok(None),
                            _ => return Err("expected , or }".to_string()),
                        }
                    }
                    _ => return Err("expected a key".to_string()),
                }
            }
        }
        Some(b'[') => {
            let index: usize = path[0]
                .parse()
                .map_err(|_| format!("`{}` is not an array index", path[0]))?;
            *position += 1;
            for current in 0.. {
                json_ws(bytes, position);
                if bytes.get(*position) == Some(&b']') {
                    return Ok(None);
                }
                if current == index {
                    return json_descend(bytes, position, &path[1..]);
                }
                json_skip(bytes, position)?;
                json_ws(bytes, position);
                match bytes.get(*position) {
                    Some(b',') => *position += 1,
                    _ => return Ok(None),
                }
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn json_ws(bytes: &[u8], position: &mut usize) {
    while matches!(bytes.get(*position), Some(b' ' | b'\n' | b'\r' | b'\t')) {
        *position += 1;
    }
}

fn json_string(bytes: &[u8], position: &mut usize) -> Result<String, String> {
    *position += 1;
    let mut out = Vec::new();
    while let Some(byte) = bytes.get(*position) {
        *position += 1;
        match byte {
            b'"' => return Ok(String::from_utf8_lossy(&out).into_owned()),
            b'\\' => {
                if let Some(next) = bytes.get(*position) {
                    *position += 1;
                    out.push(*next);
                }
            }
            other => out.push(*other),
        }
    }
    Err("unterminated string".to_string())
}

fn json_skip(bytes: &[u8], position: &mut usize) -> Result<(), String> {
    json_ws(bytes, position);
    match bytes.get(*position) {
        Some(b'"') => {
            json_string(bytes, position)?;
            Ok(())
        }
        Some(b'{' | b'[') => {
            let (open, close) = if bytes[*position] == b'{' {
                (b'{', b'}')
            } else {
                (b'[', b']')
            };
            let mut depth = 0_usize;
            while let Some(byte) = bytes.get(*position) {
                if *byte == open {
                    depth += 1;
                } else if *byte == close {
                    depth -= 1;
                    if depth == 0 {
                        *position += 1;
                        return Ok(());
                    }
                } else if *byte == b'"' {
                    json_string(bytes, position)?;
                    continue;
                }
                *position += 1;
            }
            Err("unterminated value".to_string())
        }
        Some(_) => {
            while let Some(byte) = bytes.get(*position) {
                if matches!(byte, b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t') {
                    break;
                }
                *position += 1;
            }
            Ok(())
        }
        None => Err("unexpected end".to_string()),
    }
}

fn toml_span(text: &str, selector: &str) -> Option<(usize, usize)> {
    let segments: Vec<&str> = selector.split('.').filter(|s| !s.is_empty()).collect();
    let (key, table_path) = segments.split_last()?;
    let header = (!table_path.is_empty()).then(|| format!("[{}]", table_path.join(".")));
    let dotted = segments.join(".");
    let mut in_table = header.is_none();
    let mut at_root = true;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            at_root = false;
            in_table = header.as_deref().is_some_and(|header| {
                trimmed == header
                    || trimmed.starts_with(&format!("{header} "))
                    || trimmed.starts_with(&format!("{header}#"))
            });
        } else if let Some(equal) = line.find('=') {
            let name = line[..equal].trim();
            if (in_table && name == *key) || (at_root && name == dotted) {
                let tail = &line[equal + 1..];
                let tail_end = tail.find('\n').unwrap_or(tail.len());
                let comment = toml_comment(&tail[..tail_end]);
                let raw = &tail[..comment];
                let leading = raw.len() - raw.trim_start().len();
                let value = raw.trim();
                let start = offset + equal + 1 + leading;
                return Some((start, start + value.len()));
            }
        }
        offset += line.len();
    }
    None
}

/// Index of the first `#` outside a quoted value.
fn toml_comment(tail: &str) -> usize {
    let mut quote = None;
    let mut escaped = false;
    for (index, character) in tail.char_indices() {
        match (quote, character) {
            (Some(_), _) if escaped => escaped = false,
            (Some(_), '\\') => escaped = true,
            (Some(current), c) if c == current => quote = None,
            (None, '"' | '\'') => quote = Some(character),
            (None, '#') => return index,
            _ => {}
        }
    }
    tail.len()
}

/// Where the comment of a YAML value starts: a `#` inside quotes is text.
fn yaml_comment(tail: &str) -> usize {
    let value = tail.trim_start();
    let indent = tail.len() - value.len();
    let quoted = value
        .chars()
        .next()
        .filter(|c| matches!(c, '"' | '\''))
        .and_then(|quote| value[1..].find(quote))
        .map_or(0, |close| indent + close + 2);
    tail[quoted..]
        .find(" #")
        .map_or(tail.len(), |at| quoted + at)
}

fn yaml_span(text: &str, selector: &str) -> Result<Option<(usize, usize)>, String> {
    let path: Vec<&str> = selector.split('.').filter(|s| !s.is_empty()).collect();
    let Some((key, parents)) = path.split_last() else {
        return Ok(None);
    };
    let mut start = 0_usize;
    let mut indent = 0_usize;
    for parent in parents {
        let mut offset = start;
        let mut found = None;
        for line in text[start..].split_inclusive('\n') {
            let current = line.len() - line.trim_start().len();
            let trimmed = line.trim_start();
            if trimmed.trim().is_empty() || trimmed.trim_start().starts_with('#') {
                offset += line.len();
                continue;
            }
            if current < indent {
                break;
            }
            if current == indent
                && trimmed.starts_with(parent)
                && trimmed[parent.len()..].trim_start().starts_with(':')
            {
                found = Some(offset + line.len());
                indent = text[found.unwrap_or(offset)..]
                    .lines()
                    .find(|line| {
                        let trimmed = line.trim();
                        !trimmed.is_empty() && !trimmed.starts_with('#')
                    })
                    .map_or(indent, |line| line.len() - line.trim_start().len());
                break;
            }
            offset += line.len();
        }
        start = found.ok_or_else(|| format!("no `{parent}` in the YAML file"))?;
    }
    let mut offset = start;
    for line in text[start..].split_inclusive('\n') {
        let current = line.len() - line.trim_start().len();
        let trimmed = line.trim_start();
        if trimmed.trim().is_empty() || trimmed.trim_start().starts_with('#') {
            offset += line.len();
            continue;
        }
        if current < indent {
            break;
        }
        if current == indent
            && trimmed.starts_with(key)
            && trimmed[key.len()..].trim_start().starts_with(':')
        {
            let Some(colon) = line.find(':') else {
                continue;
            };
            let tail = &line[colon + 1..];
            let tail_end = tail.find('\n').unwrap_or(tail.len());
            let comment = yaml_comment(&tail[..tail_end]);
            let raw = &tail[..comment];
            let leading = raw.len() - raw.trim_start().len();
            let value = raw.trim();
            let begin = offset + colon + 1 + leading;
            return Ok(Some((begin, begin + value.len())));
        }
        offset += line.len();
    }
    Ok(None)
}

/// Current hash of every drift link's watched inputs.
#[must_use]
pub fn drift_inputs(root: &Path, links: &[LinkDef]) -> Vec<DriftInput> {
    links
        .iter()
        .filter(|link| link.is_drift())
        .map(|link| DriftInput {
            link_id: link.id.clone(),
            target: link.target.clone(),
            prompt: link.prompt.clone(),
            hash: watch_hash(root, &link.watch),
        })
        .collect()
}

/// Links that depend on a repository-relative file, for `sai context`.
#[must_use]
pub fn watchers<'a>(links: &'a [LinkDef], rel: &str) -> Vec<&'a LinkDef> {
    links
        .iter()
        .filter(|link| match link.kind.as_str() {
            "drift" => link.watch.iter().any(|glob| glob_matches(glob, rel)),
            "value" | "set" => {
                link.source_path()
                    .or_else(|| link.source.strip_prefix("glob:"))
                    .is_some_and(|path| glob_matches(path, rel))
                    || link.watch.iter().any(|glob| glob_matches(glob, rel))
            }
            _ => false,
        })
        .collect()
}

fn finding(link: &LinkDef, message: String, target: &str, at: usize, fixable: bool) -> LinkFinding {
    LinkFinding {
        link: link.id.clone(),
        kind: link.kind.clone(),
        severity: link.severity.label().to_string(),
        message,
        path: target.to_string(),
        line: at,
        fixable,
    }
}

/// A drift link whose target was renamed, or that watches nothing, can never
/// open a review: it looks in step forever.
fn eval_drift(root: &Path, link: &LinkDef) -> Vec<LinkFinding> {
    let target = link.target_path();
    let mut found = Vec::new();
    let missing = match fs::read_to_string(root.join(target)) {
        Ok(text) => split_heading(&link.target)
            .filter(|(_, heading)| section_range(&text, heading).is_none())
            .map(|(_, heading)| format!("heading '{heading}' not found in {target}")),
        Err(err) => Some(format!("cannot read target {target}: {err}")),
    };
    found.extend(missing.map(|message| finding(link, message, target, 1, false)));
    for pattern in &link.watch {
        if collect_files(root, pattern).is_empty() {
            found.push(finding(
                link,
                format!("watch `{pattern}` matches no file"),
                target,
                1,
                false,
            ));
        }
    }
    found
}

fn eval_value(root: &Path, link: &LinkDef) -> Result<Vec<LinkFinding>, String> {
    let source = read_ref(root, &link.source)?;
    if link.target.contains("::") {
        let target = read_ref(root, &link.target)?;
        let left = scalar(&source);
        let right = scalar(&target);
        return Ok(if left == right {
            Vec::new()
        } else {
            vec![finding(
                link,
                format!("{} is {left}, but {} is {right}", link.source, link.target),
                link.target_path(),
                1,
                link.autofix,
            )]
        });
    }

    let path = root.join(link.target_path());
    let text = fs::read_to_string(&path)
        .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    let Some((start, end)) = block_range(&text, &link.id) else {
        return Ok(vec![finding(
            link,
            format!(
                "missing generated block: add {} and {BLOCK_END}",
                format_args!("{BLOCK_START}{} -->", link.id)
            ),
            link.target_path(),
            1,
            false,
        )]);
    };
    let current = text[start..end].replace("\r\n", "\n");
    let rendered = render_block(link, &source);
    Ok(if current.trim() == rendered.trim() {
        Vec::new()
    } else {
        vec![finding(
            link,
            format!(
                "generated block is stale; run `sai link sync` to update {}",
                link.id
            ),
            link.target_path(),
            line_of(&text, start),
            link.autofix,
        )]
    })
}

fn eval_set(root: &Path, link: &LinkDef) -> Result<Vec<LinkFinding>, String> {
    let expected = source_items(root, link)?;
    let (path, heading) = split_heading(&link.target).ok_or_else(|| {
        "set targets must point at a heading, e.g. docs/cli.md##Commands".to_string()
    })?;
    let text =
        fs::read_to_string(root.join(path)).map_err(|err| format!("cannot read {path}: {err}"))?;
    let Some((start, end)) = section_range(&text, heading) else {
        return Err(format!("heading '{heading}' not found in {path}"));
    };
    let actual: BTreeSet<String> = markdown_items(&text[start..end])
        .into_iter()
        .map(|item| normalize(&item))
        .collect();
    let missing: Vec<String> = expected
        .iter()
        .filter(|item| !actual.contains(&name_key(item)))
        .cloned()
        .collect();
    let extra: Vec<String> = if link.subset {
        Vec::new()
    } else {
        actual
            .iter()
            .filter(|item| !expected.iter().any(|e| name_key(e) == **item))
            .cloned()
            .collect()
    };
    if missing.is_empty() && extra.is_empty() {
        return Ok(Vec::new());
    }
    let mut parts = Vec::new();
    if !missing.is_empty() {
        parts.push(format!("missing {}", list(&missing)));
    }
    if !extra.is_empty() {
        parts.push(format!("unexpected {}", list(&extra)));
    }
    Ok(vec![finding(
        link,
        format!(
            "{heading} does not match {}: {}",
            link.source,
            parts.join("; ")
        ),
        path,
        line_of(&text, start),
        false,
    )])
}

fn list(items: &[String]) -> String {
    let shown: Vec<String> = items.iter().take(6).cloned().collect();
    if items.len() > shown.len() {
        format!("{} (+{} more)", shown.join(", "), items.len() - shown.len())
    } else {
        shown.join(", ")
    }
}

fn source_items(root: &Path, link: &LinkDef) -> Result<BTreeSet<String>, String> {
    if let Some(pattern) = link.source.strip_prefix("glob:") {
        let mut items = BTreeSet::new();
        for rel in collect_files(root, pattern) {
            let path = Path::new(&rel);
            let item = if path.file_name().and_then(|name| name.to_str()) == Some("SKILL.md") {
                path.parent()
                    .and_then(|parent| parent.file_name())
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
            } else {
                path.file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or_default()
            };
            if !item.is_empty() {
                items.insert(item.to_string());
            }
        }
        return Ok(items);
    }
    if let Some(command) = link.source.strip_prefix("command:") {
        if std::env::var_os("SAISPACE_ALLOW_LINK_COMMANDS").is_none() {
            return Err(format!(
                "command source in `{}` is disabled: set SAISPACE_ALLOW_LINK_COMMANDS=1 to allow it",
                link.id
            ));
        }
        let output = Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(root)
            .output()
            .map_err(|err| format!("cannot run '{command}': {err}"))?;
        if !output.status.success() {
            return Err(format!("command failed: {command}"));
        }
        return Ok(json_array_items(&String::from_utf8_lossy(&output.stdout)));
    }
    let spec = link
        .source
        .strip_prefix("file:")
        .unwrap_or(link.source.as_str());
    let value = read_ref(root, spec)?;
    Ok(value
        .as_array()
        .ok_or_else(|| format!("{} is not an array", link.source))?
        .iter()
        .filter_map(|item| match item {
            Json::String(text) => Some(text.clone()),
            Json::Object(map) => map
                .get("id")
                .or_else(|| map.get("name"))
                .and_then(Json::as_str)
                .map(str::to_string),
            _ => None,
        })
        .collect())
}

fn json_array_items(text: &str) -> BTreeSet<String> {
    if let Ok(Json::Array(values)) = serde_json::from_str::<Json>(text) {
        return values
            .iter()
            .filter_map(|value| value.as_str().map(str::to_string))
            .collect();
    }
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Reads `file::a.b.c` or `file#last` into a JSON value.
fn read_ref(root: &Path, spec: &str) -> Result<Json, String> {
    let (reference, fragment) = spec
        .split_once('#')
        .map_or((spec, None), |(path, fragment)| (path, Some(fragment)));
    let (fragment, inline) = fragment.map_or((None, None), |fragment| {
        fragment
            .split_once("::")
            .map_or((Some(fragment), None), |(line, selector)| {
                (Some(line), Some(selector))
            })
    });
    let (path, selector) = reference
        .split_once("::")
        .map_or((reference, inline), |(path, selector)| {
            (path, Some(selector))
        });
    let full = root.join(path);
    let text = fs::read_to_string(&full).map_err(|err| format!("cannot read {path}: {err}"))?;
    let document = if let Some(fragment) = fragment {
        let selector = fragment.split('.').next().unwrap_or(fragment);
        let line = match selector {
            "last" => text.lines().rfind(|line| !line.trim().is_empty()),
            number => text.lines().filter(|line| !line.trim().is_empty()).nth(
                number.parse::<usize>().map_err(|_| {
                    format!("fragment must be last or a line number, found {number}")
                })?,
            ),
        }
        .ok_or_else(|| format!("{path} has no line {fragment}"))?;
        serde_json::from_str::<Json>(line).map_err(|err| format!("{path}#{fragment}: {err}"))?
    } else {
        parse_document(path, &text)?
    };
    let rest = fragment
        .and_then(|fragment| fragment.split_once('.').map(|(_, rest)| rest))
        .or(selector);
    match rest {
        Some(selector) if !selector.is_empty() => lookup(&document, selector)
            .cloned()
            .ok_or_else(|| format!("{path} has no path '{selector}'")),
        _ => Ok(document),
    }
}

fn parse_document(path: &str, text: &str) -> Result<Json, String> {
    let extension = Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "toml" => {
            let value: toml::Value =
                toml::from_str(text).map_err(|err| format!("{path}: {err}"))?;
            serde_json::to_value(value).map_err(|err| format!("{path}: {err}"))
        }
        "json" | "jsonl" => serde_json::from_str(text).map_err(|err| format!("{path}: {err}")),
        "yaml" | "yml" => Ok(parse_yaml(text)),
        other => Err(format!("unsupported extension '{other}'")),
    }
}

/// Minimal YAML: nested block mappings, block lists and scalars, enough for
/// config parity. Anchors, multi-document files and flow collections are out.
fn parse_yaml(text: &str) -> Json {
    let lines: Vec<(usize, &str)> = text
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty() && !trimmed.starts_with('#') && trimmed != "---"
        })
        .map(|line| (line.len() - line.trim_start().len(), line.trim_end()))
        .collect();
    let mut cursor = 0;
    parse_yaml_block(
        &lines,
        &mut cursor,
        lines.first().map_or(0, |(indent, _)| *indent),
    )
}

fn parse_yaml_block(lines: &[(usize, &str)], cursor: &mut usize, indent: usize) -> Json {
    if lines
        .get(*cursor)
        .is_some_and(|(_, line)| line.trim_start().starts_with("- "))
    {
        let mut items = Vec::new();
        while let Some((line_indent, line)) = lines.get(*cursor) {
            if *line_indent != indent || !line.trim_start().starts_with("- ") {
                break;
            }
            items.push(yaml_value(line.trim_start().trim_start_matches("- ")));
            *cursor += 1;
        }
        return Json::Array(items);
    }
    let mut map = serde_json::Map::new();
    while let Some((line_indent, line)) = lines.get(*cursor) {
        if *line_indent != indent {
            break;
        }
        let Some((key, rest)) = line.split_once(':') else {
            break;
        };
        let rest = rest.trim();
        *cursor += 1;
        let value = if rest.is_empty() {
            match lines.get(*cursor) {
                Some((child_indent, child))
                    if *child_indent > indent
                        || (*child_indent == indent && child.trim_start().starts_with("- ")) =>
                {
                    parse_yaml_block(lines, cursor, *child_indent)
                }
                _ => Json::Null,
            }
        } else {
            yaml_value(rest)
        };
        map.insert(key.trim().to_string(), value);
    }
    Json::Object(map)
}

fn yaml_value(text: &str) -> Json {
    let text = text[..yaml_comment(text)].trim();
    if text.len() > 1
        && ((text.starts_with('"') && text.ends_with('"'))
            || (text.starts_with('\'') && text.ends_with('\'')))
    {
        return Json::String(text[1..text.len() - 1].to_string());
    }
    // `1.10` and `007` are versions and codes: a number only when nothing is lost.
    if let Ok(number) = text.parse::<i64>()
        && number.to_string() == text
    {
        return Json::from(number);
    }
    if let Ok(number) = text.parse::<f64>()
        && serde_json::to_string(&Json::from(number)).is_ok_and(|written| written == text)
    {
        return Json::from(number);
    }
    match text {
        "true" => Json::Bool(true),
        "false" => Json::Bool(false),
        "null" | "~" => Json::Null,
        other => Json::String(other.to_string()),
    }
}

fn lookup<'a>(value: &'a Json, path: &str) -> Option<&'a Json> {
    let mut current = value;
    for segment in path.split('.') {
        current = match current {
            Json::Object(map) => map.get(segment)?,
            Json::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn scalar(value: &Json) -> String {
    match value {
        Json::String(text) => text.trim().to_string(),
        Json::Number(number) => number.to_string(),
        Json::Bool(flag) => flag.to_string(),
        Json::Null => "null".to_string(),
        other => other.to_string(),
    }
}

fn render_block(link: &LinkDef, source: &Json) -> String {
    if link.render == "bench" {
        bench_table(source)
    } else {
        serde_json::to_string_pretty(source).unwrap_or_default()
    }
}

fn bench_table(source: &Json) -> String {
    let mut out = String::from("| Metric | Value |\n|---|---|\n");
    if let Some(metrics) = source.get("metrics").and_then(Json::as_object) {
        for (key, metric) in metrics {
            if metric.get("informational").and_then(Json::as_bool) == Some(true) {
                continue;
            }
            let value = metric.get("value").map_or_else(
                || scalar(metric),
                |value| match value.as_f64() {
                    Some(number) => format!("{number:.3}"),
                    None => scalar(value),
                },
            );
            out.push_str("| `");
            out.push_str(key);
            out.push_str("` | ");
            out.push_str(&value);
            out.push_str(" |\n");
        }
    }
    out.trim_end().to_string()
}

fn block_range(text: &str, id: &str) -> Option<(usize, usize)> {
    let start_marker = format!("{BLOCK_START}{id} -->");
    let start = text.find(&start_marker)?;
    let content_start = start + start_marker.len();
    let relative_end = text[content_start..].find(BLOCK_END)?;
    if text[content_start..content_start + relative_end].contains(BLOCK_START) {
        return None;
    }
    Some((content_start, content_start + relative_end))
}

fn replace_block(text: &str, id: &str, rendered: &str) -> Option<String> {
    let (start, end) = block_range(text, id)?;
    let mut out = String::with_capacity(text.len() + rendered.len());
    out.push_str(&text[..start]);
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    out.push_str(eol);
    out.push_str(&rendered.replace('\n', eol));
    out.push_str(eol);
    out.push_str(&text[end..]);
    Some(out)
}

fn line_of(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())]
        .bytes()
        .filter(|b| *b == b'\n')
        .count()
        + 1
}

fn split_heading(target: &str) -> Option<(&str, &str)> {
    let (path, heading) = target.split_once("##")?;
    Some((path, heading.trim()))
}

fn section_range(text: &str, heading: &str) -> Option<(usize, usize)> {
    let mut offset = 0;
    let mut level = 0;
    let mut start = None;
    // `# install` inside a code block is a shell comment, not a heading.
    let mut in_code = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        in_code ^= trimmed.starts_with("```");
        let hashes = trimmed.chars().take_while(|c| *c == '#').count();
        if !in_code && hashes > 0 && trimmed.chars().nth(hashes) == Some(' ') {
            let title = trimmed[hashes..].trim();
            if let Some(start) = start {
                if hashes <= level {
                    return Some((start, offset));
                }
            } else if title.eq_ignore_ascii_case(heading) {
                start = Some(offset + line.len());
                level = hashes;
            }
        }
        offset += line.len();
    }
    start.map(|start| (start, text.len()))
}

fn markdown_items(text: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut in_code = false;
    let mut lines = text.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        if line.starts_with("```") {
            in_code = !in_code;
        }
        if in_code {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("+ "))
        {
            items.push(rest.to_string());
        } else if let Some(cell) = first_cell(line) {
            let header = lines.peek().is_some_and(|next| is_table_rule(next));
            if !header && !is_table_rule(line) && !cell.is_empty() {
                items.push(cell.to_string());
            }
        }
    }
    items
}

fn first_cell(row: &str) -> Option<&str> {
    let row = row.strip_prefix('|')?.strip_suffix('|')?;
    Some(row.split('|').next().unwrap_or_default().trim())
}

fn is_table_rule(line: &str) -> bool {
    first_cell(line).is_some_and(|cell| {
        cell.contains('-') && cell.chars().all(|c| matches!(c, '-' | ':' | ' '))
    })
}

fn normalize(item: &str) -> String {
    let text = item.trim();
    let key = if let Some(start) = text.find('`') {
        text[start + 1..]
            .find('`')
            .map_or(text, |end| &text[start + 1..start + 1 + end])
    } else {
        text.split(['—', '–', ':', '(']).next().unwrap_or(text)
    };
    name_key(key)
}

/// A name as written by the source, which may hold `:` or `(`.
fn name_key(name: &str) -> String {
    name.trim()
        .trim_matches(['*', '_', '.', ','])
        .to_ascii_lowercase()
}

fn compile_glob(pattern: &str) -> Option<globset::GlobMatcher> {
    globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .ok()
        .map(|glob| glob.compile_matcher())
}

fn glob_matches(pattern: &str, rel: &str) -> bool {
    compile_glob(pattern).is_some_and(|matcher| matcher.is_match(rel))
}

fn base_dir(pattern: &str) -> &Path {
    let literal = pattern
        .find(['*', '?', '[', '{'])
        .map_or(pattern, |index| &pattern[..index]);
    let dir = literal.rsplit_once('/').map_or(".", |(dir, _)| dir);
    Path::new(dir)
}

fn collect_files(root: &Path, pattern: &str) -> Vec<String> {
    let Some(matcher) = compile_glob(pattern) else {
        return Vec::new();
    };
    let base = root.join(base_dir(pattern));
    let mut files = Vec::new();
    let walker = ignore::WalkBuilder::new(&base)
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git" && entry.file_name() != "target")
        .build();
    for entry in walker.filter_map(Result::ok) {
        if entry.depth() == 0 {
            continue;
        }
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if matcher.is_match(&rel) {
            files.push(rel);
        }
    }
    files.sort();
    files
}

fn feed(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

fn watch_hash(root: &Path, patterns: &[String]) -> String {
    let mut files = BTreeSet::new();
    for pattern in patterns {
        for file in collect_files(root, pattern) {
            files.insert(file);
        }
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for file in files {
        feed(&mut hash, &(file.len() as u64).to_le_bytes());
        feed(&mut hash, file.as_bytes());
        match fs::read(root.join(&file)) {
            Ok(bytes) => {
                feed(&mut hash, &(bytes.len() as u64).to_le_bytes());
                feed(&mut hash, &bytes);
            }
            Err(_) => feed(&mut hash, b"unreadable"),
        }
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, path: &str, text: &str) {
        let full = root.join(path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(full, text).expect("write");
    }

    fn link(root: &Path, id: &str, body: &str) -> LinkDef {
        let raw: RawLink = toml::from_str(&format!("id = \"{id}\"\n{body}")).expect("toml");
        let _ = root;
        LinkDef::from_raw(raw).expect("link")
    }

    #[test]
    fn scalars_are_rewritten_in_place() {
        let json = "{\n  \"name\": \"x\",\n  \"version\": \"1.0.0\"\n}\n";
        assert_eq!(
            set_scalar(json, "a.json", "version", &Json::String("2.0.0".into())).expect("json"),
            json.replace("1.0.0", "2.0.0")
        );
        let toml = "[workspace.package]\nversion = \"1.0.0\" # keep\n";
        assert_eq!(
            set_scalar(
                toml,
                "Cargo.toml",
                "workspace.package.version",
                &Json::String("2.0.0".into())
            )
            .expect("toml"),
            toml.replace("1.0.0", "2.0.0")
        );
        let yaml = "app:\n  version: 1.0.0\n  name: demo\n";
        assert_eq!(
            set_scalar(
                yaml,
                "config.yaml",
                "app.version",
                &Json::String("2.0.0".into())
            )
            .expect("yaml"),
            yaml.replace("1.0.0", "\"2.0.0\"")
        );
    }

    #[test]
    fn dotted_toml_keys_and_yaml_prefixes_are_not_confused() {
        let toml = "workspace.package.version = \"1.0.0\"\n";
        assert_eq!(
            set_scalar(
                toml,
                "Cargo.toml",
                "workspace.package.version",
                &Json::String("2.0.0".into())
            )
            .expect("dotted toml"),
            toml.replace("1.0.0", "2.0.0")
        );
        let yaml = "app:\n  version_old: 9\n  version: 1.0.0\n";
        assert_eq!(
            set_scalar(
                yaml,
                "config.yaml",
                "app.version",
                &Json::String("2.0.0".into())
            )
            .expect("yaml prefix"),
            yaml.replace("1.0.0", "\"2.0.0\"")
        );
    }

    #[test]
    fn hash_frames_paths_and_contents() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        write(root, "a", "xb");
        write(root, "b", "y");
        let def = link(
            root,
            "pair",
            "kind = \"drift\"\nwatch = [\"a\", \"b\"]\ntarget = \"docs.md##X\"\nprompt = \"Review.\"\n",
        );
        let first = drift_inputs(root, std::slice::from_ref(&def));
        write(root, "a", "x");
        write(root, "b", "by");
        let second = drift_inputs(root, std::slice::from_ref(&def));
        assert_ne!(first[0].hash, second[0].hash);
    }

    #[test]
    fn a_block_cannot_swallow_the_next_block() {
        let text = "<!-- sai:link:one -->\na\n<!-- sai:link:two -->\nb\n<!-- /sai:link -->";
        assert!(block_range(text, "one").is_none());
        assert!(block_range(text, "two").is_some());
    }

    #[test]
    fn yaml_indent_ignores_comments() {
        let yaml = "app:\n# note\n  version: old\nversion: unrelated\n";
        assert_eq!(
            set_scalar(
                yaml,
                "config.yaml",
                "app.version",
                &Json::String("new".into())
            )
            .expect("yaml comment"),
            "app:\n# note\n  version: \"new\"\nversion: unrelated\n"
        );
    }

    #[test]
    fn yaml_autofix_stops_at_a_dedent_and_preserves_quotes() {
        let yaml = "app:\n  name: x\nother:\n  version: 9\n";
        assert!(
            set_scalar(
                yaml,
                "config.yaml",
                "app.version",
                &Json::String("1".into())
            )
            .is_err()
        );
        let quoted = "app:\n  code: \"001\"\n";
        assert_eq!(
            set_scalar(
                quoted,
                "config.yaml",
                "app.code",
                &Json::String("002".into())
            )
            .expect("quoted yaml"),
            "app:\n  code: \"002\"\n"
        );
    }

    #[test]
    fn toml_comment_marker_inside_a_string_is_not_a_comment() {
        let toml = "version = \"old#tag\" # keep\n";
        assert_eq!(
            set_scalar(toml, "Cargo.toml", "version", &Json::String("new".into())).expect("toml"),
            "version = \"new\" # keep\n"
        );
    }

    #[test]
    fn value_compares_toml_and_json_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        write(
            root,
            "Cargo.toml",
            "[workspace.package]\nversion = \"1.2.3\"\n",
        );
        write(root, "package.json", "{\"version\": \"1.2.3\"}\n");
        let def = link(
            root,
            "versions",
            "kind = \"value\"\nsource = \"Cargo.toml::workspace.package.version\"\ntarget = \"package.json::version\"\n",
        );
        assert!(evaluate(root, &[def]).is_empty());

        write(root, "package.json", "{\"version\": \"1.2.4\"}\n");
        let findings = evaluate(
            root,
            &[link(
                root,
                "versions",
                "kind = \"value\"\nsource = \"Cargo.toml::workspace.package.version\"\ntarget = \"package.json::version\"\n",
            )],
        );
        assert_eq!(findings.len(), 1);
        assert!(findings[0].message.contains("1.2.4"));
    }

    #[test]
    fn value_fixes_a_marked_block_and_fails_without_markers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        write(root, "data.json", "{\"name\": \"sai\"}\n");
        write(
            root,
            "README.md",
            "# Title\n\n<!-- sai:link:data -->\nstale\n<!-- /sai:link -->\n",
        );
        let def = link(
            root,
            "data",
            "kind = \"value\"\nsource = \"data.json\"\ntarget = \"README.md\"\nautofix = true\n",
        );
        assert_eq!(evaluate(root, std::slice::from_ref(&def)).len(), 1);
        assert_eq!(fix(root, &[def]).expect("fix"), vec!["data".to_string()]);
        let text = fs::read_to_string(root.join("README.md")).expect("read");
        assert!(text.contains("\"sai\""));
        assert!(
            evaluate(
                root,
                &[link(
                    root,
                    "data",
                    "kind = \"value\"\nsource = \"data.json\"\ntarget = \"README.md\"\nautofix = true\n"
                )]
            )
            .is_empty()
        );

        write(root, "README.md", "# Title\n");
        let findings = evaluate(
            root,
            &[link(
                root,
                "data",
                "kind = \"value\"\nsource = \"data.json\"\ntarget = \"README.md\"\nautofix = true\n",
            )],
        );
        assert!(findings[0].message.contains("missing generated block"));
    }

    #[test]
    fn set_reads_the_heading_section_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        write(root, "items.json", "[\"alpha\", \"beta\"]\n");
        write(
            root,
            "docs.md",
            "# Docs\n\n- alpha (mentioned outside)\n\n## Checks\n\n- `alpha` — one\n",
        );
        let def = link(
            root,
            "items",
            "kind = \"set\"\nsource = \"file:items.json::\"\ntarget = \"docs.md##Checks\"\n",
        );
        let findings = evaluate(root, &[def]);
        assert_eq!(findings.len(), 1);
        assert!(findings[0].message.contains("missing beta"));
    }

    #[test]
    fn set_glob_matches_file_stems() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        write(root, ".agents/checks/one.toml", "id = \"one\"\n");
        write(root, ".agents/checks/two.toml", "id = \"two\"\n");
        write(root, "docs.md", "## Checks\n\n- `one`\n- `two`\n");
        let def = link(
            root,
            "checks",
            "kind = \"set\"\nsource = \"glob:.agents/checks/*.toml\"\ntarget = \"docs.md##Checks\"\n",
        );
        assert!(evaluate(root, &[def]).is_empty());
    }

    #[test]
    fn drift_hash_changes_with_the_watched_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        write(root, "src/cli.rs", "fn main() {}\n");
        let def = link(
            root,
            "cli-docs",
            "kind = \"drift\"\nwatch = [\"src/*.rs\"]\ntarget = \"docs/cli.md##Commands\"\nprompt = \"Review the flags.\"\n",
        );
        let before = drift_inputs(root, std::slice::from_ref(&def));
        write(root, "src/cli.rs", "fn main() { run(); }\n");
        let after = drift_inputs(root, std::slice::from_ref(&def));
        assert_ne!(before[0].hash, after[0].hash);
    }

    #[test]
    fn jsonl_last_reads_the_newest_record() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        write(root, "bench.jsonl", "{\"v\": 1}\n{\"v\": 2}\n");
        let value = read_ref(root, "bench.jsonl#last::v").expect("read");
        assert_eq!(scalar(&value), "2");
    }

    #[test]
    fn yaml_nested_scalars_are_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        write(root, "config.yaml", "app:\n  version: 2.0.1\n");
        let value = read_ref(root, "config.yaml::app.version").expect("read");
        assert_eq!(scalar(&value), "2.0.1");
    }

    #[test]
    fn watchers_finds_the_links_that_depend_on_a_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let def = link(
            root,
            "cli-docs",
            "kind = \"drift\"\nwatch = [\"crates/cli/**\"]\ntarget = \"docs/cli.md##Commands\"\nprompt = \"Review.\"\n",
        );
        assert_eq!(
            watchers(std::slice::from_ref(&def), "crates/cli/src/main.rs").len(),
            1
        );
        assert!(watchers(std::slice::from_ref(&def), "README.md").is_empty());
    }

    #[test]
    fn a_shell_comment_does_not_end_a_section() {
        let text = "## Commands\n\n```sh\n# install\nrun\n```\n\n- one\n\n## Next\n- two\n";
        let (start, end) = section_range(text, "Commands").expect("section");
        assert!(text[start..end].contains("- one"));
        assert!(!text[start..end].contains("- two"));
    }

    #[test]
    fn json_keys_with_accents_are_found() {
        let text = "{\"descripción\": \"a\", \"versión\": \"1\"}";
        let (start, end) = json_span(text, "versión").expect("valid").expect("found");
        assert_eq!(&text[start..end], "\"1\"");
    }

    #[test]
    fn a_drift_link_that_can_never_open_is_reported() {
        let dir = tempfile::tempdir().expect("dir");
        fs::create_dir_all(dir.path().join("src")).expect("dir");
        fs::write(dir.path().join("src/a.rs"), "a").expect("write");
        fs::write(dir.path().join("doc.md"), "# Guide\n").expect("write");
        let link = |watch: &str, target: &str| LinkDef {
            id: "l".to_string(),
            kind: "drift".to_string(),
            description: String::new(),
            severity: Severity::Error,
            source: String::new(),
            target: target.to_string(),
            autofix: false,
            subset: false,
            render: String::new(),
            watch: vec![watch.to_string()],
            prompt: "check".to_string(),
        };
        let count = |watch, target| evaluate(dir.path(), &[link(watch, target)]).len();
        assert_eq!(count("src/**", "doc.md##Guide"), 0);
        assert_eq!(count("src/a.rs", "doc.md"), 0);
        assert_eq!(count("lib/**", "doc.md"), 1);
        assert_eq!(count("src/**", "gone.md"), 1);
        assert_eq!(count("src/**", "doc.md##Gone"), 1);
    }
}
