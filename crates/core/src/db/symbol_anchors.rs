//! Persistence for symbol parsing metadata, symbols and symbol anchors.

use crate::anchor::{
    AnchorKind, AnchorSnapshot, Lang, ParsedSymbol, Policy, SymbolSnapshot, evaluate_staleness,
};
use crate::db::Db;
use crate::db::memory_anchors::{
    AnchorFile, current_blob, filtered_blob_hash, git, git_blob_hash, read_anchor_file,
    read_anchor_file_path,
};
use crate::error::{CoreError, CoreResult};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

fn identifier_continue(c: char) -> bool {
    unicode_ident::is_xid_continue(c) || c == '$'
}
use uuid::Uuid;

type LegacyAnchorRow = (
    Uuid,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolRow {
    pub id: i64,
    pub file_path: String,
    pub lang: String,
    pub kind: String,
    pub qualified_name: String,
    pub start_line: i64,
    pub end_line: i64,
    pub body_hash: String,
    pub signature_hash: String,
    pub content_hash: String,
    pub removed_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchorStatus {
    pub memory_id: Uuid,
    pub symbol_id: Option<i64>,
    pub repo_root: String,
    pub file_path: String,
    pub qualified_name: String,
    pub kind: String,
    pub anchor_kind: String,
    pub anchor_hash: String,
    pub observed_hash: String,
    pub verdict: String,
    pub reason: Option<String>,
    pub commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshReport {
    pub checked: usize,
    /// Anchors whose row changed while they were being checked and never took
    /// the verdict, after the retries.
    #[serde(default)]
    pub unwritten: usize,
    pub rows: Vec<AnchorStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexReport {
    pub files: usize,
    pub parsed: usize,
    pub skipped: usize,
    pub removed: usize,
    pub symbols: usize,
}

pub struct ParsedFile {
    pub file_path: String,
    pub lang: Lang,
    pub symbols: Vec<ParsedSymbol>,
    pub blob_sha: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
struct AnchorDbRow {
    anchor_id: i64,
    symbol_id: i64,
    memory_id: Uuid,
    repo_root: String,
    file_path: String,
    qualified_name: String,
    kind: String,
    anchor_kind: String,
    anchor_hash: String,
    body_hash: String,
    signature_hash: String,
    removed_at: Option<String>,
    last_commit: Option<String>,
    indexed_blob: Option<String>,
    indexed_version: Option<String>,
    checked_at: Option<String>,
    anchor_parser_version: String,
    anchor_file_blob: String,
}

/// What a parse of the checkout produced, if it was needed.
enum LiveSymbols {
    /// The index still describes the file: no parse was needed.
    NotNeeded,
    /// The file could not be parsed: unverifiable, not absent.
    Failed,
    Ready {
        lookup: HashMap<(String, String), (String, String)>,
    },
}

/// The symbols of one file parsed from the checkout, without writing them.
struct LiveFile {
    hash: String,
    symbols: LiveSymbols,
    bytes: Option<Vec<u8>>,
    digests: Option<(Option<String>, Option<String>)>,
}

enum FileSnapshot {
    Missing,
    Unreadable,
    Loaded(LiveFile),
}

type IndexedKey = Option<(String, String)>;
type FileCacheMap = HashMap<(String, String), (IndexedKey, FileSnapshot)>;

/// One disk check per file per request, tagged with the index blob and parser
/// version it was read for, so a retry cannot answer for an older row.
#[derive(Default)]
pub(crate) struct FileCache {
    map: FileCacheMap,
    request: HashMap<(String, String), BTreeSet<(String, String)>>,
    keep_bytes: BTreeSet<(String, String)>,
    filtered: HashMap<(String, String), BTreeSet<String>>,
    retained_bytes: usize,
}

const MAX_RETAINED_BYTES: usize = 16 * 1024 * 1024;

impl FileCache {
    /// Keep bytes only for files that also have a file anchor.
    pub(crate) fn with_bytes_for(
        files: BTreeSet<(String, String)>,
        filtered: HashMap<(String, String), BTreeSet<String>>,
    ) -> Self {
        Self {
            map: FileCacheMap::new(),
            request: HashMap::new(),
            keep_bytes: files,
            filtered,
            retained_bytes: 0,
        }
    }

    /// Keep only the declarations these anchors can ask for, so a status pass
    /// does not retain every name and hash of a generated file.
    fn request_symbols(&mut self, rows: &[AnchorDbRow]) {
        self.request.clear();
        for row in rows {
            self.request
                .entry((row.repo_root.clone(), row.file_path.clone()))
                .or_default()
                .insert((row.qualified_name.clone(), row.kind.clone()));
        }
        for ((root, file), (_, snapshot)) in &mut self.map {
            let Some(wanted) = self.request.get(&(root.clone(), file.clone())) else {
                continue;
            };
            if let FileSnapshot::Loaded(LiveFile {
                symbols: LiveSymbols::Ready { lookup },
                ..
            }) = snapshot
            {
                lookup.retain(|key, _| wanted.contains(key));
            }
        }
    }

    /// Hashes for a file whose bytes exceeded the cache budget.
    pub(crate) fn digests(
        &self,
        root: &str,
        file: &str,
    ) -> Option<(Option<String>, Option<String>)> {
        let key = (root.to_string(), file.to_string());
        match &self.map.get(&key)?.1 {
            FileSnapshot::Loaded(loaded) => loaded.digests.clone(),
            FileSnapshot::Missing | FileSnapshot::Unreadable => None,
        }
    }

    /// Take the file's bytes if this request read them, releasing the memory.
    pub(crate) fn take_bytes(&mut self, root: &str, file: &str) -> Option<Vec<u8>> {
        let key = (root.to_string(), file.to_string());
        if !self.map.contains_key(&key) {
            return None;
        }
        let bytes = match &mut self.map.get_mut(&key)?.1 {
            FileSnapshot::Loaded(loaded) => loaded.bytes.take(),
            FileSnapshot::Missing | FileSnapshot::Unreadable => None,
        };
        if let Some(bytes) = &bytes {
            self.retained_bytes = self.retained_bytes.saturating_sub(bytes.len());
        }
        bytes
    }

    fn snapshot(
        &mut self,
        root: &str,
        file: &str,
        blob: Option<&str>,
        version: Option<&str>,
    ) -> &FileSnapshot {
        let key = (root.to_string(), file.to_string());
        let indexed = blob.map(|blob| (blob.to_string(), version.unwrap_or("").to_string()));
        if self
            .map
            .get(&key)
            .is_some_and(|(cached, _)| cached != &indexed)
            && let Some((_, FileSnapshot::Loaded(loaded))) = self.map.remove(&key)
            && let Some(bytes) = loaded.bytes
        {
            self.retained_bytes = self.retained_bytes.saturating_sub(bytes.len());
        }
        let fresh = !self.map.contains_key(&key);
        let budget_left = MAX_RETAINED_BYTES.saturating_sub(self.retained_bytes);
        let keep = self
            .keep_bytes
            .contains(&(root.to_string(), file.to_string()));
        let wanted_key = (root.to_string(), file.to_string());
        let mut kept_len = 0usize;
        let entry = self.map.entry(key).or_insert_with(|| {
            let snapshot = match read_anchor_file(root, file) {
                AnchorFile::Missing => FileSnapshot::Missing,
                AnchorFile::Unreadable => FileSnapshot::Unreadable,
                AnchorFile::Bytes(bytes) => {
                    let hash = blake3::hash(&bytes).to_hex().to_string();
                    // A clean file needs no parse: the index verdict stands.
                    let symbols = if indexed.as_ref().is_some_and(|(blob, version)| {
                        blob == &hash && version == crate::anchor::PARSER_VERSION
                    }) {
                        LiveSymbols::NotNeeded
                    } else {
                        match Lang::from_path(Path::new(file)).and_then(|lang| {
                            let source = crate::anchor::decode_source(file, &bytes)?;
                            crate::anchor::parse_file_checked(file, &source, lang)
                                .ok()
                                .and_then(|(symbols, broken)| (!broken).then_some(symbols))
                        }) {
                            Some(symbols) => {
                                let mut lookup = HashMap::new();
                                for symbol in symbols {
                                    if self.request.get(&wanted_key).is_none_or(|wanted| {
                                        wanted.contains(&(
                                            symbol.qualified_name.clone(),
                                            symbol.kind.clone(),
                                        ))
                                    }) {
                                        lookup.insert(
                                            (symbol.qualified_name, symbol.kind),
                                            (symbol.body_hash, symbol.signature_hash),
                                        );
                                    }
                                }
                                LiveSymbols::Ready { lookup }
                            }
                            None => LiveSymbols::Failed,
                        }
                    };
                    let wanted = keep;
                    let keep = wanted && bytes.len() <= budget_left;
                    if keep {
                        kept_len = bytes.len();
                    }
                    let digests = (wanted && !keep)
                        .then(|| {
                            crate::db::memory_anchors::native_root(root).map(|root_path| {
                                let raw = git_blob_hash(&root_path, &bytes);
                                let need_filter = self
                                    .filtered
                                    .get(&(root.to_string(), file.to_string()))
                                    .is_some_and(|expected| {
                                        raw.as_ref().is_none_or(|raw| {
                                            !expected.iter().all(|blob| blob == raw)
                                        })
                                    });
                                (
                                    raw,
                                    need_filter
                                        .then(|| filtered_blob_hash(&root_path, file, &bytes))
                                        .flatten(),
                                )
                            })
                        })
                        .flatten();
                    FileSnapshot::Loaded(LiveFile {
                        hash,
                        symbols,
                        bytes: keep.then(|| bytes.clone()),
                        digests,
                    })
                }
            };
            (indexed, snapshot)
        });
        if fresh {
            self.retained_bytes += kept_len;
        }
        &entry.1
    }

    /// Drops a memoized read so a retry sees what changed since the first try.
    pub(crate) fn forget(&mut self, root: &str, file: &str) {
        self.map.remove(&(root.to_string(), file.to_string()));
    }
}

impl AnchorDbRow {
    fn status(&self) -> AnchorStatus {
        let policy_kind = AnchorKind::parse(&self.anchor_kind).unwrap_or(AnchorKind::Body);
        let observed_hash = if policy_kind == AnchorKind::Signature {
            self.signature_hash.clone()
        } else {
            self.body_hash.clone()
        };
        let verdict = evaluate_staleness(
            &AnchorSnapshot {
                kind: policy_kind,
                hash: self.anchor_hash.clone(),
            },
            Some(&SymbolSnapshot {
                body_hash: self.body_hash.clone(),
                signature_hash: self.signature_hash.clone(),
                content_hash: String::new(),
                // A symbol anchor lives in a file; missing files are handled
                // by the disk check, so this flag only reports the symbol.
                file_exists: true,
                removed: self.removed_at.is_some(),
            }),
            &Policy {
                anchor_kind: policy_kind,
            },
        );
        let unknown_root = self.repo_root.is_empty() && verdict.as_str() == "fresh";
        AnchorStatus {
            memory_id: self.memory_id,
            symbol_id: Some(self.symbol_id),
            repo_root: self.repo_root.clone(),
            file_path: self.file_path.clone(),
            qualified_name: self.qualified_name.clone(),
            kind: self.kind.clone(),
            anchor_kind: self.anchor_kind.clone(),
            anchor_hash: self.anchor_hash.clone(),
            observed_hash,
            verdict: if unknown_root {
                "stale".to_string()
            } else {
                verdict.as_str().to_string()
            },
            reason: if unknown_root {
                Some("unknown_repository".to_string())
            } else {
                verdict.reason().map(|r| r.as_str().to_string())
            },
            commit: self.last_commit.clone(),
        }
    }
}

/// How far the index behind a verdict can be trusted against the disk.
/// Whether the memory and legacy anchor still match what backfill read.
async fn snapshot_unchanged(
    tx: &mut sqlx::SqliteConnection,
    memory_id: Uuid,
    repo_root: &str,
    file_path: &str,
    text: (&str, &str),
    legacy: (&str, &Option<String>, &str, &str),
) -> CoreResult<bool> {
    let current_memory: Option<(String, String)> =
        sqlx::query_as("SELECT title, content FROM memories WHERE id = ?1")
            .bind(memory_id)
            .fetch_optional(&mut *tx)
            .await?;
    if current_memory.as_ref() != Some(&(text.0.to_string(), text.1.to_string())) {
        return Ok(false);
    }
    let current_anchor: Option<(String, Option<String>, String, String)> = sqlx::query_as(
        "SELECT anchor_commit, blob_sha, baseline_kind, origin FROM memory_anchors
         WHERE memory_id = ?1 AND repo_root = ?2 AND file_path = ?3",
    )
    .bind(memory_id)
    .bind(repo_root)
    .bind(file_path)
    .fetch_optional(&mut *tx)
    .await?;
    let matches = current_anchor
        .as_ref()
        .is_some_and(|(commit, blob, kind, row_origin)| {
            commit == legacy.0
                && blob.as_deref() == legacy.1.as_deref()
                && kind == legacy.2
                && row_origin == legacy.3
        });
    Ok(matches)
}

/// Whether the parse metadata for a file describes these bytes with the
/// current parser.
async fn index_matches(
    tx: &mut sqlx::SqliteConnection,
    repo_root: &str,
    file_path: &str,
    disk: &str,
) -> CoreResult<bool> {
    let indexed: Option<(String, String)> = sqlx::query_as(
        "SELECT blob_sha, parser_version FROM symbol_parse_meta
         WHERE repo_root = ?1 AND file_path = ?2",
    )
    .bind(repo_root)
    .bind(file_path)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(
        indexed.as_ref().map(|(blob, _)| blob.as_str()) == Some(disk)
            && indexed.as_ref().map(|(_, version)| version.as_str())
                == Some(crate::anchor::PARSER_VERSION),
    )
}

/// A body anchor cannot see a signature-only change in a declaration without
/// a body (`trait Read { fn read(&self) -> u8; }` or a bodyless Go `func`).
/// The parser derives body presence from the syntax, so an empty body-token
/// hash is the reliable marker: raw byte offsets break on CRLF and text that
/// does not end in `;` still has no body.
fn symbol_has_no_body(body_hash: &str) -> bool {
    body_hash == crate::anchor::tokens::body_hash(&[])
}

/// The languages that spell a qualified path with a dot.
fn dotted_paths(lang: &str) -> bool {
    matches!(lang, "python" | "typescript" | "tsx" | "javascript" | "go")
}

/// The single symbol a memory text names, preferring a qualified name.
fn backfill_match(
    text: &str,
    symbols: &[(i64, String, String, String)],
    file_path: &str,
) -> Option<(i64, String)> {
    let crate_module = rust_module_path(file_path);
    // A `crate::` or `self::` path can only be resolved inside Rust; a memory
    // naming one cannot select a Python or JS symbol, so keep its file anchor.
    if text.contains("super::") {
        // Without the module path of this file, `super::` cannot be resolved;
        // keep the file attachment rather than selecting a same-named item.
        return None;
    }
    if (text.contains("crate::") || text.contains("self::") || text.contains("r#"))
        && !symbols.iter().any(|(_, _, _, lang)| lang == "rust")
    {
        return None;
    }
    let mut rest = text.to_string();
    for (_, qualified, _, lang) in symbols {
        for name in backfill_aliases(qualified) {
            let spellings = if lang.as_str() == "rust" {
                name_spellings(&name)
            } else {
                vec![name.clone()]
            };
            for spelling in spellings {
                for range in qualified_mentions(text, &spelling) {
                    let blank = " ".repeat(range.len());
                    rest.replace_range(range, &blank);
                }
                if lang.as_str() == "rust" {
                    let crate_ranges = crate_mentions(text, &spelling, crate_module.as_deref())?;
                    for range in crate_ranges
                        .into_iter()
                        .chain(self_mentions(text, &spelling))
                    {
                        let blank = " ".repeat(range.len());
                        rest.replace_range(range, &blank);
                    }
                }
            }
            if name.contains("::") && dotted_paths(lang) {
                // Python and JS spell the same path with a dot; a Rust
                // `service.run()` is a method call on a value, not `service::run`.
                for range in exact_mentions(text, &name.replace("::", ".")) {
                    let blank = " ".repeat(range.len());
                    rest.replace_range(range, &blank);
                }
                if matches!(lang.as_str(), "typescript" | "tsx" | "javascript") {
                    for range in exact_mentions(text, &name.replace("::", "?.")) {
                        let blank = " ".repeat(range.len());
                        rest.replace_range(range, &blank);
                    }
                }
            }
        }
    }
    // A turbofish call with other arguments still names one generic
    // implementation, but the stored name cannot tell which. Keeping the file
    // anchor is safer than selecting a sibling mention it never named.
    if symbols
        .iter()
        .any(|(_, qualified, _, _)| unresolved_turbofish(&rest, qualified))
    {
        return None;
    }
    let matches: Vec<&(i64, String, String, String)> = symbols
        .iter()
        .filter(|(_, qualified, _, lang)| {
            let aliases = backfill_aliases(qualified);
            let is_rust = lang.as_str() == "rust";
            aliases.iter().any(|name| {
                let spellings = if is_rust {
                    name_spellings(name)
                } else {
                    vec![name.clone()]
                };
                spellings.into_iter().any(|spelling| {
                    !qualified_mentions(text, &spelling).is_empty()
                        || (is_rust
                            && (crate_mentions(text, &spelling, crate_module.as_deref())
                                .is_some_and(|ranges| !ranges.is_empty())
                                || !self_mentions(text, &spelling).is_empty()))
                }) || (name.contains("::")
                    && dotted_paths(lang)
                    && (!exact_mentions(text, &name.replace("::", ".")).is_empty()
                        || (matches!(lang.as_str(), "typescript" | "tsx" | "javascript")
                            && !exact_mentions(text, &name.replace("::", "?.")).is_empty())))
            }) || qualified.rsplit("::").next().is_some_and(|name| {
                if name.is_empty() {
                    return false;
                }
                let spellings = if is_rust {
                    name_spellings(name)
                } else {
                    vec![name.to_string()]
                };
                spellings
                    .iter()
                    .any(|spelling| mentions_identifier(&rest, spelling, is_rust))
            })
        })
        .collect();
    match matches.as_slice() {
        [(symbol_id, _, body_hash, _)] => Some((*symbol_id, body_hash.clone())),
        _ => None,
    }
}

/// `Foo<T>::run` is mentioned in prose as `Foo::run`; a leading
/// `<X as Trait>` stays because it names the impl.
fn backfill_aliases(qualified: &str) -> Vec<String> {
    let mut names = vec![qualified.to_string()];
    if let Some((prefix, suffix)) = qualified.rsplit_once("::")
        && !prefix.starts_with('<')
        && prefix.contains('<')
    {
        let mut plain = String::new();
        let mut depth = 0usize;
        for character in prefix.chars() {
            match character {
                '<' => depth += 1,
                '>' if depth > 0 => depth -= 1,
                _ if depth == 0 => plain.push(character),
                _ => {}
            }
        }
        if depth == 0 && !plain.is_empty() {
            names.push(format!("{plain}::{suffix}"));
        }
        if let Some(open) = prefix.find('<') {
            // `Foo<u8>::run` is called as `Foo::<u8>::run` in Rust (turbofish).
            let mut turbofish = prefix.to_string();
            turbofish.insert_str(open, "::");
            names.push(format!("{turbofish}::{suffix}"));
        }
    }
    // `A::` names no method: `.` would make it match prose `A.`.
    names.retain(|name| !name.ends_with("::"));
    names
}

/// Whether `text` calls a qualified name with turbofish arguments the stored
/// name cannot resolve: `Foo<T>::run` may be called as `Foo::<u8>::run`, and
/// selecting another mention would drop the file anchor for the wrong scope.
fn unresolved_turbofish(text: &str, qualified: &str) -> bool {
    let Some((prefix, suffix)) = qualified.rsplit_once("::") else {
        return false;
    };
    let Some(open) = prefix.find('<') else {
        return false;
    };
    if prefix.starts_with('<') || suffix.is_empty() {
        return false;
    }
    let base = &prefix[..open];
    let needle = format!("{base}::<");
    text.match_indices(&needle).any(|(start, _)| {
        if text[..start]
            .chars()
            .next_back()
            .is_some_and(identifier_continue)
        {
            return false;
        }
        let Some(end) = matching_angle(text, start + needle.len()) else {
            return false;
        };
        let rest = text[end..].trim_start();
        let Some(rest) = rest.strip_prefix("::") else {
            return false;
        };
        let rest = rest.trim_start();
        rest.strip_prefix(suffix)
            .is_some_and(|after| !after.chars().next().is_some_and(identifier_continue))
    })
}

/// The byte just past the `>` that closes a generic argument list.
fn matching_angle(text: &str, start: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut previous = '\0';
    for (index, character) in text[start..].char_indices() {
        match character {
            '<' => depth += 1,
            '>' if previous == '-' => {}
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(start + index + 1);
                }
            }
            _ => {}
        }
        previous = character;
    }
    None
}

/// Whether the span sits inside a longer identifier or a `Type::name` path.
/// A single prose colon (`stable: returns one`) is still a boundary.
fn inside_identifier_at(text: &str, start: usize, end: usize, turbofish: bool) -> bool {
    let left = &text[..start];
    let right = &text[end..];
    left.chars().next_back().is_some_and(identifier_continue)
        || left.ends_with("r#")
        || left.ends_with("R#")
        || left.ends_with("::")
        || left.trim_end().ends_with("::")
        || left.ends_with('.')
        || right.chars().next().is_some_and(identifier_continue)
        || (right.trim_start().starts_with("::") && !turbofish)
}

/// Byte ranges where `text` names the full `name`, not part of a longer one.
fn exact_mentions(text: &str, name: &str) -> Vec<std::ops::Range<usize>> {
    text.match_indices(name)
        .map(|(start, found)| start..start + found.len())
        .filter(|range| {
            let right = &text[range.end..];
            // `tools::run::<u8>()` still names `tools::run`.
            let turbofish = right.trim_start().starts_with("::<") && path_ends(right);
            !inside_identifier_at(text, range.start, range.end, turbofish)
                && !inside_property_key(text, range.start)
        })
        .collect()
}

/// Qualified mentions (`Type::name`) only, with optional whitespace around the
/// separators: `tools :: run` names the same symbol as `tools::run`.
fn qualified_mentions(text: &str, name: &str) -> Vec<std::ops::Range<usize>> {
    let parts: Vec<&str> = name.split("::").collect();
    if parts.len() < 2 {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    for (start, _) in text.match_indices(parts[0]) {
        let Some(end) = match_path(text, start, parts[0].len(), &parts[1..]) else {
            continue;
        };
        let turbofish = text[end..].trim_start().starts_with("::<") && path_ends(&text[end..]);
        if !inside_identifier_at(text, start, end, turbofish) && !inside_property_key(text, start) {
            ranges.push(start..end);
        }
    }
    ranges
}

/// The end of a `::`-separated path whose first part starts at `start`, allowing
/// whitespace around each separator.
fn match_path(text: &str, start: usize, first_len: usize, parts: &[&str]) -> Option<usize> {
    let mut pos = start + first_len;
    for part in parts {
        let rest = text[pos..].trim_start().strip_prefix("::")?.trim_start();
        if !rest.starts_with(part) {
            return None;
        }
        pos = text.len() - rest.len() + part.len();
    }
    Some(pos)
}

/// `crate::name` paths. `src/db/run.rs` only matches
/// `crate::db::run::name`: a `crate::` reference is relative to the crate root,
/// so resolving it through this file's module path keeps it from selecting a
/// same-named item in another module.
///
/// `None` means a `crate::` path may name this declaration but cannot be
/// proven to: the file has no module path, or the stored method key drops the
/// `mod` around it. Callers then keep the file anchor instead of selecting
/// another mention.
fn crate_mentions(
    text: &str,
    name: &str,
    module_path: Option<&str>,
) -> Option<Vec<std::ops::Range<usize>>> {
    let module: Vec<&str> = module_path.map_or_else(Vec::new, |path| {
        path.split("::").filter(|part| !part.is_empty()).collect()
    });
    let name_parts: Vec<&str> = name.split("::").collect();
    let may_name = crate_path_tails(text)
        .iter()
        .any(|tail| tail.starts_with(&module) && tail.ends_with(&name_parts));
    if may_name && (module_path.is_none() || name.contains("::")) {
        return None;
    }
    let Some(module_path) = module_path else {
        return Some(Vec::new());
    };
    let full_path = if module_path.is_empty() {
        name.to_string()
    } else {
        format!("{module_path}::{name}")
    };
    Some(path_mentions(text, "crate::", &full_path))
}

/// The `::`-separated components after each `crate::` token, skipping bracket
/// property keys, where the text names another object's property.
fn crate_path_tails(text: &str) -> Vec<Vec<&str>> {
    let mut tails = Vec::new();
    for (start, _) in text.match_indices("crate::") {
        if text[..start]
            .chars()
            .next_back()
            .is_some_and(identifier_continue)
            || inside_property_key(text, start)
        {
            continue;
        }
        let mut components = Vec::new();
        let mut rest = text[start + "crate::".len()..].trim_start();
        loop {
            // A raw identifier's `#` stays inside its component.
            let len = rest
                .find(|character: char| !(identifier_continue(character) || character == '#'))
                .unwrap_or(rest.len());
            if len == 0 {
                break;
            }
            components.push(&rest[..len]);
            rest = rest[len..].trim_start();
            let Some(after) = rest.strip_prefix("::") else {
                break;
            };
            rest = after.trim_start();
        }
        tails.push(components);
    }
    tails
}

/// The crate root files that could declare a `#[path]` module for
/// `file_path`. Binaries name their root after the target, so a module next
/// to `src/bin/<name>/main.rs` belongs to that crate.
fn crate_root_files(file_path: &str) -> Vec<String> {
    let parts: Vec<&str> = file_path.split('/').collect();
    let Some(src) = parts.iter().position(|part| *part == "src") else {
        return Vec::new();
    };
    // A workspace member keeps its crate prefix: `crates/api/src/lib.rs`.
    let prefix = parts[..=src].join("/");
    let relative = &parts[src + 1..];
    if relative.first() == Some(&"bin") {
        return match relative {
            [_, file] => vec![format!("{prefix}/bin/{file}")],
            [_, name, ..] => vec![format!("{prefix}/bin/{name}/main.rs")],
            _ => Vec::new(),
        };
    }
    vec![format!("{prefix}/lib.rs"), format!("{prefix}/main.rs")]
}

/// Whether the text declares a `#[path = "..."]` module.
fn has_path_attribute(text: &str) -> bool {
    let mut rest = text;
    while let Some(index) = rest.find('#') {
        rest = &rest[index + 1..];
        let Some(after_bracket) = rest.trim_start().strip_prefix('[') else {
            continue;
        };
        if after_bracket.trim_start().starts_with("path") {
            return true;
        }
    }
    false
}

/// Whether the owning crate declares a `#[path]` module. The filename then
/// does not prove the module binding, so symbol matching keeps the file anchor.
fn crate_declares_path_modules(repo_root: &str, file_path: &str) -> bool {
    crate_root_files(file_path).iter().any(|root_file| {
        let AnchorFile::Bytes(bytes) = read_anchor_file(repo_root, root_file) else {
            return false;
        };
        has_path_attribute(&String::from_utf8_lossy(&bytes))
    })
}

/// The module path of a Rust file inside its crate: `src/db/run.rs` is
/// `db::run`, `src/lib.rs` and `src/main.rs` are the root, and a `mod.rs`
/// names its directory. `main` and `lib` name the root only at the crate
/// root, so `src/db/main.rs` is `db::main`.
///
/// `src/bin/<name>.rs` and `src/bin/<name>/main.rs` root their own binary
/// crate, so their modules resolve from there. A crate boundary with two `src`
/// components is ambiguous, and no module path keeps the file attachment.
fn rust_module_path(file_path: &str) -> Option<String> {
    let parts: Vec<&str> = file_path.split('/').collect();
    let src = parts.iter().rposition(|part| *part == "src")?;
    if parts[..src].contains(&"src") {
        return None;
    }
    let relative = parts.get(src + 1..)?;
    if relative.first() == Some(&"bin") {
        let below = relative.get(2..)?;
        if below.is_empty() || below == ["main.rs"] {
            return Some(String::new());
        }
        // `lib.rs` next to a binary's `main.rs` is a module of that crate, not
        // its root.
        let (last, directories) = below.split_last()?;
        let file = last.strip_suffix(".rs")?;
        let mut modules = directories.to_vec();
        if file != "mod" {
            modules.push(file);
        }
        return Some(modules.join("::"));
    }
    modules_path(relative)
}

/// The modules a `.rs` file names below its crate root, with `mod.rs` naming
/// its directory and a root `lib.rs` or `main.rs` naming none.
fn modules_path(relative: &[&str]) -> Option<String> {
    let (last, directories) = relative.split_last()?;
    let file = last.strip_suffix(".rs")?;
    let mut modules = directories.to_vec();
    if !(modules.is_empty() && matches!(file, "lib" | "main")) && file != "mod" {
        modules.push(file);
    }
    Some(modules.join("::"))
}

/// `self::name` paths. Inside one file `self` is that file's module, so the
/// qualified names it defines already match without resolving the module path
/// on disk.
fn self_mentions(text: &str, name: &str) -> Vec<std::ops::Range<usize>> {
    path_mentions(text, "self::", name)
}

fn path_mentions(text: &str, prefix: &str, name: &str) -> Vec<std::ops::Range<usize>> {
    let needle = format!("{prefix}{name}");
    text.match_indices(&needle)
        .map(|(start, found)| start..start + found.len())
        .filter(|range| {
            let left = &text[..range.start];
            let left_ok = !left.chars().next_back().is_some_and(identifier_continue);
            let right = &text[range.end..];
            let right_ok =
                !right.chars().next().is_some_and(identifier_continue) && path_ends(right);
            left_ok && right_ok && !inside_property_key(text, range.start)
        })
        .collect()
}

/// The name ends here unless a longer `::` path follows. A turbofish belongs
/// to the name (`run::<u8>()`), but a path after its arguments
/// (`Pair::<u8>::LEN`) names another declaration.
fn path_ends(right: &str) -> bool {
    // `Pair :: LEN` is still a longer path; whitespace around `::` is legal.
    let trimmed = right.trim_start();
    let Some(rest) = trimmed.strip_prefix("::<") else {
        return !trimmed.starts_with("::");
    };
    let mut depth = 1usize;
    let mut previous = '\0';
    for (index, character) in rest.char_indices() {
        match character {
            '<' => depth += 1,
            // The `>` of a function type's `->` does not close the turbofish.
            '>' if previous == '-' => {}
            '>' => {
                depth -= 1;
                if depth == 0 {
                    let after = rest[index + 1..].trim_start();
                    return !after.starts_with("::")
                        && !after.chars().next().is_some_and(identifier_continue);
                }
            }
            _ => {}
        }
        previous = character;
    }
    false
}

/// The parser stores Rust raw identifiers without `r#`; the memory may spell
/// the same name either way, including `r#` on any path component
/// (`r#type::value`, `module::r#type`, ...).
fn name_spellings(name: &str) -> Vec<String> {
    let parts: Vec<&str> = name.split("::").collect();
    // A qualified name has few components; refuse to explode on a pathological
    // one and keep only the plain spelling.
    if parts.len() > 6 {
        return vec![name.to_string()];
    }
    let mut spellings = Vec::with_capacity(1usize << parts.len());
    for mask in 0..(1usize << parts.len()) {
        let spelling = parts
            .iter()
            .enumerate()
            .map(|(index, part)| {
                if mask & (1 << index) != 0 && !part.starts_with("r#") {
                    format!("r#{part}")
                } else {
                    (*part).to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("::");
        spellings.push(spelling);
    }
    spellings
}

/// Whether the span is part of a path such as `src/run.py`, not a symbol.
fn inside_path(text: &str, start: usize, end: usize) -> bool {
    let left = text[..start]
        .rfind(char::is_whitespace)
        .map_or(0, |index| index + 1);
    let right = text[end..]
        .find(char::is_whitespace)
        .map_or(text.len(), |index| end + index);
    let token = &text[left..right];
    token.contains('/')
        && (token.contains('.')
            || token.starts_with('/')
            || token.starts_with("./")
            || token.starts_with("../")
            || token.contains("//"))
}

/// A bare `name`, never part of a longer identifier or of `Other::name`.
fn mentions_identifier(text: &str, name: &str, rust: bool) -> bool {
    text.match_indices(name).any(|(start, found)| {
        let end = start + found.len();
        let right = &text[end..];
        let dotted = right
            .strip_prefix('.')
            .and_then(|rest| rest.chars().next())
            .is_some_and(identifier_continue);
        let turbofish = rust && right.trim_start().starts_with("::<") && path_ends(right);
        !dotted
            && !inside_identifier_at(text, start, end, turbofish)
            && !inside_path(text, start, end)
            && !inside_property_key(text, start)
    })
}

/// A quoted bracket key names a property of another object, not a bare symbol:
/// `client["run"]` must not match a local `run`.
fn inside_property_key(text: &str, start: usize) -> bool {
    let left = text[..start].trim_end();
    let Some(left) = left.strip_suffix('"').or_else(|| left.strip_suffix('\'')) else {
        return false;
    };
    left.trim_end().ends_with('[')
}

/// Whether `file` still has the content the legacy anchor recorded.
///
/// The recorded blob is the committed one, so hashing the captured bytes also
/// catches uncommitted edits. Anchors without a blob fall back to the commit
/// diff. An unknown or missing repository can never be proven unchanged.
fn unchanged_snapshot(
    repo_root: &str,
    file: &str,
    commit: &str,
    blob: Option<&str>,
    bytes: &[u8],
) -> bool {
    if repo_root.is_empty() {
        return false;
    }
    let Some(root) = crate::db::memory_anchors::native_root(repo_root) else {
        return false;
    };
    let Some(blob) = blob else {
        // No saved blob: a rename or a parent-directory entry can hide an
        // edit, so there is no baseline worth promoting.
        return false;
    };
    // Raw bytes match, or only the checkout line endings were converted.
    if git_blob_hash(&root, bytes).is_none_or(|current| current != blob) {
        let normalized = crlf_to_lf(bytes);
        if normalized == bytes || git_blob_hash(&root, &normalized).is_none_or(|hash| hash != blob)
        {
            return false;
        }
    }
    // A mode-only change leaves the bytes equal but is still a real edit.
    let clean_worktree = git(
        &root,
        &[
            "--literal-pathspecs",
            "diff",
            "--quiet",
            "--no-renames",
            commit,
            "--",
            file,
        ],
    )
    .is_some();
    // A staged change relative to HEAD would commit different bytes even
    // when the worktree still matches the captured blob.
    clean_worktree
        && git(
            &root,
            &[
                "--literal-pathspecs",
                "diff",
                "--cached",
                "--quiet",
                "--no-renames",
                "HEAD",
                "--",
                file,
            ],
        )
        .is_some()
}

pub(crate) fn crlf_to_lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            out.push(b'\n');
            index += 2;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    out
}

/// Stores one parsed symbol for a file in the index.
async fn upsert_symbol(
    tx: &mut sqlx::SqliteConnection,
    repo_root: &str,
    file: &ParsedFile,
    symbol: &ParsedSymbol,
    commit: Option<&str>,
) -> CoreResult<()> {
    sqlx::query(
        "INSERT INTO symbols
         (repo_root, file_path, lang, kind, qualified_name, start_byte, end_byte,
          start_line, end_line, content_hash, signature_hash, body_hash,
          last_seen_commit, removed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL)
         ON CONFLICT(repo_root, file_path, qualified_name, kind) DO UPDATE SET
           lang = excluded.lang,
           start_byte = excluded.start_byte,
           end_byte = excluded.end_byte,
           start_line = excluded.start_line,
           end_line = excluded.end_line,
           content_hash = excluded.content_hash,
           signature_hash = excluded.signature_hash,
           body_hash = excluded.body_hash,
           last_seen_commit = excluded.last_seen_commit,
           removed_at = NULL",
    )
    .bind(repo_root)
    .bind(&file.file_path)
    .bind(file.lang.as_str())
    .bind(&symbol.kind)
    .bind(&symbol.qualified_name)
    .bind(symbol.start_byte)
    .bind(symbol.end_byte)
    .bind(symbol.start_line)
    .bind(symbol.end_line)
    .bind(&symbol.content_hash)
    .bind(&symbol.signature_hash)
    .bind(&symbol.body_hash)
    .bind(commit)
    .execute(tx)
    .await?;
    Ok(())
}

/// Reads the symbol rows only for the files being reindexed.
async fn prefetch_symbols(
    tx: &mut sqlx::SqliteConnection,
    repo_root: &str,
    files: &[ParsedFile],
) -> CoreResult<HashMap<String, Vec<(i64, String, String)>>> {
    // Stay under SQLite's bind limit; one extra parameter is the repo root.
    const BATCH: usize = 500;
    let mut existing: HashMap<String, Vec<(i64, String, String)>> = HashMap::new();
    for batch in files.chunks(BATCH) {
        let mut prefetch = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT id, file_path, qualified_name, kind FROM symbols WHERE repo_root = ",
        );
        prefetch.push_bind(repo_root);
        prefetch.push(" AND file_path IN (");
        let mut paths = prefetch.separated(", ");
        for file in batch {
            paths.push_bind(&file.file_path);
        }
        paths.push_unseparated(")");
        for (id, file_path, qualified_name, kind) in prefetch
            .build_query_as::<(i64, String, String, String)>()
            .fetch_all(&mut *tx)
            .await?
        {
            existing
                .entry(file_path)
                .or_default()
                .push((id, qualified_name, kind));
        }
    }
    Ok(existing)
}

impl Db {
    /// Persists every parsed file in one transaction. A 5k-file full index
    /// otherwise pays 5k WAL commits.
    ///
    /// # Errors
    ///
    /// Returns an error if the transaction fails.
    pub async fn index_files(
        &self,
        repo_root: &str,
        root_path: &std::path::Path,
        files: &[ParsedFile],
        commit: Option<&str>,
    ) -> CoreResult<(usize, usize, usize, Vec<String>)> {
        if files.is_empty() {
            return Ok((0, 0, 0, Vec::new()));
        }
        let now = Utc::now().to_rfc3339();
        let mut tx = self.pool().begin().await?;
        let mut removed = 0usize;
        let mut parsed_symbols = 0usize;
        let mut stored_files = 0usize;
        let mut vanished = Vec::new();
        let mut existing = prefetch_symbols(&mut tx, repo_root, files).await?;
        for file in files {
            // A run that read the file before someone else changed it must
            // not store its hashes: only the bytes currently on disk count.
            let on_disk = match crate::db::memory_anchors::read_anchor_file_path(
                root_path,
                &file.file_path,
            ) {
                AnchorFile::Bytes(bytes) => blake3::hash(&bytes).to_hex().to_string(),
                AnchorFile::Missing => {
                    vanished.push(file.file_path.clone());
                    continue;
                }
                AnchorFile::Unreadable => {
                    let path = root_path.join(&file.file_path);
                    match std::fs::metadata(&path) {
                        Ok(meta) if !meta.is_file() => {
                            vanished.push(file.file_path.clone());
                            continue;
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::NotADirectory => {
                            vanished.push(file.file_path.clone());
                            continue;
                        }
                        _ => {}
                    }
                    // Grown past the limit after the parse: skip it like the
                    // parse phase does; a genuine read error stays fatal.
                    let too_large = std::fs::metadata(&path).is_ok_and(|meta| {
                        meta.is_file()
                            && meta.len() > crate::db::memory_anchors::MAX_ANCHOR_FILE_BYTES
                    });
                    if too_large {
                        continue;
                    }
                    return Err(CoreError::Validation(format!(
                        "cannot re-read {}; it may be too large or unreadable",
                        file.file_path
                    )));
                }
            };
            if on_disk != file.blob_sha {
                continue;
            }
            stored_files += 1;
            let fresh: BTreeSet<(&str, &str)> = file
                .symbols
                .iter()
                .map(|symbol| (symbol.qualified_name.as_str(), symbol.kind.as_str()))
                .collect();
            for symbol in &file.symbols {
                upsert_symbol(&mut tx, repo_root, file, symbol, commit).await?;
            }
            for (id, qualified_name, kind) in existing.remove(&file.file_path).unwrap_or_default() {
                if fresh.contains(&(qualified_name.as_str(), kind.as_str())) {
                    continue;
                }
                let updated = sqlx::query(
                    "UPDATE symbols SET removed_at = COALESCE(removed_at, ?1), last_seen_commit = ?2
                     WHERE id = ?3 AND removed_at IS NULL",
                )
                .bind(&now)
                .bind(commit)
                .bind(id)
                .execute(&mut *tx)
                .await?;
                removed += usize::try_from(updated.rows_affected()).unwrap_or(0);
            }
            sqlx::query(
                "INSERT INTO symbol_parse_meta
                   (repo_root, file_path, blob_sha, parser_version, parsed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(repo_root, file_path) DO UPDATE SET
                   blob_sha = excluded.blob_sha,
                   parser_version = excluded.parser_version,
                   parsed_at = excluded.parsed_at",
            )
            .bind(repo_root)
            .bind(&file.file_path)
            .bind(&file.blob_sha)
            .bind(crate::anchor::PARSER_VERSION)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            parsed_symbols += file.symbols.len();
        }
        tx.commit().await?;
        Ok((removed, parsed_symbols, stored_files, vanished))
    }

    /// Marks every live symbol of a file as removed.
    ///
    /// # Errors
    ///
    /// Returns an error if the update fails.
    pub async fn mark_file_symbols_removed(
        &self,
        repo_root: &str,
        file_path: &str,
        commit: Option<&str>,
        expected: Option<(&str, &str)>,
    ) -> CoreResult<usize> {
        let now = Utc::now().to_rfc3339();
        let mut tx = self.pool().begin().await?;
        // A newer index may have restored and re-indexed the file since this
        // run queued it for retirement; only retire the state it observed.
        let current: Option<(String, String)> = sqlx::query_as(
            "SELECT blob_sha, parsed_at FROM symbol_parse_meta
             WHERE repo_root = ?1 AND file_path = ?2",
        )
        .bind(repo_root)
        .bind(file_path)
        .fetch_optional(&mut *tx)
        .await?;
        if current
            .as_ref()
            .map(|(blob, at)| (blob.as_str(), at.as_str()))
            != expected
        {
            return Ok(0);
        }
        let updated = sqlx::query(
            "UPDATE symbols SET removed_at = COALESCE(removed_at, ?1), last_seen_commit = ?2
             WHERE repo_root = ?3 AND file_path = ?4 AND removed_at IS NULL",
        )
        .bind(now)
        .bind(commit)
        .bind(repo_root)
        .bind(file_path)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM symbol_parse_meta WHERE repo_root = ?1 AND file_path = ?2")
            .bind(repo_root)
            .bind(file_path)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(usize::try_from(updated.rows_affected()).unwrap_or(0))
    }

    /// Adds or updates one legacy file anchor without deleting the others.
    ///
    /// # Errors
    ///
    /// Returns an error outside a Git repository or without a HEAD commit.
    pub async fn add_file_anchor(
        &self,
        memory_id: Uuid,
        root: &std::path::Path,
        file: &str,
    ) -> CoreResult<()> {
        let repo = crate::db::memory_anchors::repo_root(root)
            .ok_or_else(|| CoreError::Validation("not a git repository".to_string()))?;
        let commit = crate::db::memory_anchors::head_commit(&repo).ok_or_else(|| {
            CoreError::Validation("the repository has no HEAD commit".to_string())
        })?;
        let candidate = repo.join(file);
        let relative = crate::db::memory_anchors::relative_posix(&repo, &candidate)
            .ok_or_else(|| CoreError::Validation(format!("{file} is outside the repository")))?;
        if !candidate.is_file() {
            return Err(CoreError::Validation(format!(
                "{file} is not a file in the repository"
            )));
        }
        let metadata = std::fs::metadata(repo.join(&relative))
            .map_err(|err| CoreError::Validation(format!("cannot read {file}: {err}")))?;
        if metadata.len() > crate::db::memory_anchors::MAX_ANCHOR_FILE_BYTES {
            return Err(CoreError::Validation(format!(
                "{file} is larger than the anchor file limit"
            )));
        }
        let root_key = crate::db::memory_anchors::root_key(&repo);
        if crate::db::memory_anchors::has_symlink_component(&root_key, &relative) {
            let blob = crate::db::memory_anchors::symlink_baseline(&root_key, &relative)
                .ok_or_else(|| CoreError::Validation(format!("cannot read {file}")))?;
            sqlx::query(
                "INSERT INTO memory_anchors
                 (memory_id, repo_root, file_path, anchor_commit, blob_sha, baseline_kind, origin,
                  staleness_state, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'symlink', 'selected', 'fresh', ?6)
                 ON CONFLICT(memory_id, repo_root, file_path) DO UPDATE SET
                   anchor_commit = excluded.anchor_commit,
                   blob_sha = excluded.blob_sha,
                   baseline_kind = excluded.baseline_kind,
                   origin = excluded.origin,
                   staleness_state = 'fresh',
                   stale_reason = NULL,
                   created_at = excluded.created_at",
            )
            .bind(memory_id)
            .bind(crate::db::memory_anchors::root_key(&repo))
            .bind(&relative)
            .bind(&commit)
            .bind(&blob)
            .bind(Utc::now().to_rfc3339())
            .execute(self.pool())
            .await?;
            return Ok(());
        }
        let bytes = match read_anchor_file_path(&repo, &relative) {
            AnchorFile::Bytes(bytes) => bytes,
            AnchorFile::Missing => {
                return Err(CoreError::Validation(format!("{file} does not exist")));
            }
            AnchorFile::Unreadable => {
                return Err(CoreError::Validation(format!(
                    "{file} cannot be read inside the checkout"
                )));
            }
        };
        let blob = git_blob_hash(&repo, &bytes)
            .ok_or_else(|| CoreError::Validation(format!("cannot hash {file}")))?;
        sqlx::query(
            "INSERT INTO memory_anchors
             (memory_id, repo_root, file_path, anchor_commit, blob_sha, baseline_kind, origin,
              staleness_state, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'worktree', 'selected', 'fresh', ?6)
             ON CONFLICT(memory_id, repo_root, file_path) DO UPDATE SET
               anchor_commit = excluded.anchor_commit,
               blob_sha = excluded.blob_sha,
               baseline_kind = excluded.baseline_kind,
               origin = excluded.origin,
               staleness_state = 'fresh'",
        )
        .bind(memory_id)
        .bind(crate::db::memory_anchors::root_key(&repo))
        .bind(relative)
        .bind(commit)
        .bind(blob)
        .bind(Utc::now().to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// # Errors
    ///
    /// Returns an error if the metadata cannot be written.
    pub async fn record_symbol_parse(
        &self,
        repo_root: &str,
        file_path: &str,
        blob_sha: &str,
        parser_version: &str,
        parsed_at: &str,
    ) -> CoreResult<()> {
        sqlx::query(
            "INSERT INTO symbol_parse_meta
               (repo_root, file_path, blob_sha, parser_version, parsed_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(repo_root, file_path) DO UPDATE SET
               blob_sha = excluded.blob_sha,
               parser_version = excluded.parser_version,
               parsed_at = excluded.parsed_at",
        )
        .bind(repo_root)
        .bind(file_path)
        .bind(blob_sha)
        .bind(parser_version)
        .bind(parsed_at)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// # Errors
    ///
    /// Returns an error if the metadata cannot be read.
    pub async fn symbol_parse_meta(
        &self,
        repo_root: &str,
        file_path: &str,
    ) -> CoreResult<Option<(String, String, String)>> {
        Ok(sqlx::query_as(
            "SELECT blob_sha, parser_version, parsed_at FROM symbol_parse_meta
             WHERE repo_root = ?1 AND file_path = ?2",
        )
        .bind(repo_root)
        .bind(file_path)
        .fetch_optional(self.pool())
        .await?)
    }

    /// # Errors
    ///
    /// Returns an error if the last commit cannot be read.
    pub async fn last_symbol_commit(&self, repo_root: &str) -> CoreResult<Option<String>> {
        Ok(sqlx::query_scalar(
            "SELECT blob_sha FROM symbol_parse_meta WHERE repo_root = ?1 AND file_path = ''",
        )
        .bind(repo_root)
        .fetch_optional(self.pool())
        .await?)
    }

    /// Stores the commit the incremental index starts from.
    ///
    /// # Errors
    ///
    /// Returns an error if the marker cannot be written.
    pub async fn set_symbol_index_commit(&self, repo_root: &str, commit: &str) -> CoreResult<()> {
        self.record_symbol_parse(
            repo_root,
            "",
            commit,
            crate::anchor::PARSER_VERSION,
            &Utc::now().to_rfc3339(),
        )
        .await
    }

    /// # Errors
    ///
    /// Returns an error if the symbol cannot be resolved.
    pub async fn symbol_id(
        &self,
        repo_root: &str,
        file_path: &str,
        qualified_name: &str,
    ) -> CoreResult<Option<i64>> {
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM symbols WHERE repo_root = ?1 AND file_path = ?2
             AND qualified_name = ?3 AND removed_at IS NULL ORDER BY id LIMIT 2",
        )
        .bind(repo_root)
        .bind(file_path)
        .bind(qualified_name)
        .fetch_all(self.pool())
        .await?;
        match ids.as_slice() {
            [] => Ok(None),
            [id] => Ok(Some(*id)),
            _ => Err(CoreError::Validation(format!(
                "symbol '{qualified_name}' is ambiguous in {file_path}; rename one of them or anchor a different symbol"
            ))),
        }
    }

    /// Resolves a symbol even after it moved, so an old anchor can be
    /// replaced. Ambiguity is still an error.
    ///
    /// # Errors
    ///
    /// Returns an error if more than one symbol matches.
    pub async fn symbol_id_any(
        &self,
        repo_root: &str,
        file_path: &str,
        qualified_name: &str,
    ) -> CoreResult<Option<i64>> {
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM symbols WHERE repo_root = ?1 AND file_path = ?2
             AND qualified_name = ?3 ORDER BY id LIMIT 2",
        )
        .bind(repo_root)
        .bind(file_path)
        .bind(qualified_name)
        .fetch_all(self.pool())
        .await?;
        match ids.as_slice() {
            [] => Ok(None),
            [id] => Ok(Some(*id)),
            _ => Err(CoreError::Validation(format!(
                "symbol '{qualified_name}' is ambiguous in {file_path}; rename one of them or anchor a different symbol"
            ))),
        }
    }

    /// Rejects an anchor whose symbol row no longer describes the file on
    /// disk, so a skipped parse cannot become a fresh baseline.
    async fn verify_indexed_symbol(
        tx: &mut sqlx::SqliteConnection,
        symbol_id: i64,
    ) -> CoreResult<()> {
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT repo_root, file_path FROM symbols WHERE id = ?1")
                .bind(symbol_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((root, file)) = row else {
            return Err(CoreError::Validation(
                "cannot anchor a missing symbol; re-index first".to_string(),
            ));
        };
        let blob = current_blob(&root, &file).ok_or_else(|| {
            CoreError::Validation(format!("cannot read {file} to verify the index"))
        })?;
        let indexed: Option<(String, String)> = sqlx::query_as(
            "SELECT blob_sha, parser_version FROM symbol_parse_meta
             WHERE repo_root = ?1 AND file_path = ?2",
        )
        .bind(&root)
        .bind(&file)
        .fetch_optional(&mut *tx)
        .await?;
        if indexed.as_ref().map(|(blob, _)| blob.as_str()) != Some(blob.as_str())
            || indexed.as_ref().map(|(_, version)| version.as_str())
                != Some(crate::anchor::PARSER_VERSION)
        {
            return Err(CoreError::Validation(format!(
                "the index for {file} is stale; run `sai anchor index` first"
            )));
        }
        Ok(())
    }

    /// Resolves a symbol by file and name without requiring a checkout root,
    /// so an anchor migrated with an unknown root can still be replaced.
    ///
    /// # Errors
    ///
    /// Returns an error if more than one symbol matches.
    /// The memory's anchor on this checkout and file, without leaving it for
    /// another checkout that happens to use the same relative path.
    ///
    /// # Errors
    ///
    /// Returns an error when several local symbols share the key, or when the
    /// anchors cannot be read.
    pub async fn symbol_id_local(
        &self,
        memory_id: Uuid,
        repo_root: &str,
        file_path: &str,
        qualified_name: &str,
    ) -> CoreResult<Option<i64>> {
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT s.id FROM symbols s
             WHERE s.repo_root = ?2 AND s.file_path = ?3 AND s.qualified_name = ?4
               AND s.id IN (SELECT symbol_id FROM symbol_anchors WHERE memory_id = ?1)
             ORDER BY s.id LIMIT 2",
        )
        .bind(memory_id)
        .bind(repo_root)
        .bind(file_path)
        .bind(qualified_name)
        .fetch_all(self.pool())
        .await?;
        match ids.as_slice() {
            [] => Ok(None),
            [id] => Ok(Some(*id)),
            _ => Err(CoreError::Validation(format!(
                "symbol '{qualified_name}' in {file_path} is ambiguous; rename one of them"
            ))),
        }
    }

    /// The memory's binding for `qualified_name`, preferring this checkout.
    ///
    /// # Errors
    ///
    /// Returns an error when the symbol is ambiguous across checkouts or the
    /// database cannot be read.
    pub async fn symbol_id_anywhere(
        &self,
        memory_id: Uuid,
        repo_root: &str,
        file_path: &str,
        qualified_name: &str,
    ) -> CoreResult<Option<i64>> {
        // Prefer the memory's binding in this checkout, then any checkout.
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT s.id, s.repo_root FROM symbols s
             WHERE s.file_path = ?3 AND s.qualified_name = ?4
               AND s.id IN (SELECT symbol_id FROM symbol_anchors WHERE memory_id = ?1)
             ORDER BY CASE WHEN s.repo_root = ?2 THEN 0 ELSE 1 END, s.id LIMIT 8",
        )
        .bind(memory_id)
        .bind(repo_root)
        .bind(file_path)
        .bind(qualified_name)
        .fetch_all(self.pool())
        .await?;
        let local: Vec<i64> = rows
            .iter()
            .filter(|(_, root)| root == repo_root)
            .map(|(id, _)| *id)
            .collect();
        match local.as_slice() {
            [id] => Ok(Some(*id)),
            [] => match rows.as_slice() {
                [] => Ok(None),
                [(id, _)] => Ok(Some(*id)),
                _ => Err(CoreError::Validation(format!(
                    "symbol '{qualified_name}' in {file_path} exists in several checkouts; \
                     run the command from the right one"
                ))),
            },
            _ => Err(CoreError::Validation(format!(
                "symbol '{qualified_name}' in {file_path} exists in several checkouts; \
                 run the command from the right one"
            ))),
        }
    }

    /// Moves a memory's anchor from an old symbol to a new one in a single
    /// transaction, for a symbol that moved to another file.
    ///
    /// # Errors
    ///
    /// Returns an error if the old anchor is missing or the new symbol is
    /// removed.
    #[allow(clippy::too_many_lines)] // the kind-aware shortcut keeps one lock.
    pub async fn replace_symbol_anchor(
        &self,
        memory_id: Uuid,
        old_symbol_id: i64,
        new_symbol_id: i64,
        kind: AnchorKind,
    ) -> CoreResult<()> {
        let mut tx = self.pool().begin().await?;
        // Take the write lock before reading the destination.
        sqlx::query("UPDATE symbol_anchors SET staleness_state = staleness_state WHERE 0")
            .execute(&mut *tx)
            .await?;
        let row: Option<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT body_hash, signature_hash, removed_at FROM symbols WHERE id = ?1",
        )
        .bind(new_symbol_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((body_hash, signature_hash, removed)) = row else {
            return Err(CoreError::Validation(
                "cannot anchor a missing symbol; re-index first".to_string(),
            ));
        };
        if removed.is_some() {
            return Err(CoreError::Validation(
                "cannot anchor a removed symbol; re-index first".to_string(),
            ));
        }
        Self::verify_indexed_symbol(&mut tx, new_symbol_id).await?;
        let hash = match kind {
            AnchorKind::Body => body_hash,
            AnchorKind::Signature => signature_hash,
            AnchorKind::File => {
                return Err(CoreError::Validation(
                    "file anchors use the legacy memory_anchors table".to_string(),
                ));
            }
        };
        let exists: Option<String> = sqlx::query_scalar(
            "SELECT anchor_kind FROM symbol_anchors WHERE memory_id = ?1 AND symbol_id = ?2",
        )
        .bind(memory_id)
        .bind(new_symbol_id)
        .fetch_optional(&mut *tx)
        .await?;
        // Replacing with the binding the destination already has only needs to
        // drop the old one: keeping the destination preserves its baseline.
        if let Some(existing_kind) = exists {
            if existing_kind != kind.as_str() {
                return Err(CoreError::Validation(
                    "the memory already anchors the destination symbol with another kind"
                        .to_string(),
                ));
            }
            // Replacing a symbol with itself keeps its baseline: deleting the
            // old anchor would drop the destination too.
            if old_symbol_id == new_symbol_id {
                return Ok(());
            }
            let deleted =
                sqlx::query("DELETE FROM symbol_anchors WHERE memory_id = ?1 AND symbol_id = ?2")
                    .bind(memory_id)
                    .bind(old_symbol_id)
                    .execute(&mut *tx)
                    .await?;
            if deleted.rows_affected() == 0 {
                return Err(CoreError::Validation(format!(
                    "memory {memory_id} has no anchor on the old symbol"
                )));
            }
            tx.commit().await?;
            return Ok(());
        }
        let deleted =
            sqlx::query("DELETE FROM symbol_anchors WHERE memory_id = ?1 AND symbol_id = ?2")
                .bind(memory_id)
                .bind(old_symbol_id)
                .execute(&mut *tx)
                .await?;
        if deleted.rows_affected() == 0 {
            return Err(CoreError::Validation(format!(
                "memory {memory_id} has no anchor on the old symbol"
            )));
        }
        sqlx::query(
            "INSERT INTO symbol_anchors
             (memory_id, symbol_id, anchor_kind, anchor_hash, parser_version,
              file_blob, staleness_state, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5,
                     COALESCE((SELECT p.blob_sha FROM symbols s
                               JOIN symbol_parse_meta p
                                 ON p.repo_root = s.repo_root AND p.file_path = s.file_path
                               WHERE s.id = ?2), ''),
                     'fresh', ?6)
             ON CONFLICT(memory_id, symbol_id) DO UPDATE SET
               anchor_kind = excluded.anchor_kind,
               anchor_hash = excluded.anchor_hash,
               parser_version = excluded.parser_version,
               file_blob = excluded.file_blob,
               staleness_state = 'fresh',
               stale_reason = NULL,
               checked_at = NULL,
               observed_hash = NULL",
        )
        .bind(memory_id)
        .bind(new_symbol_id)
        .bind(kind.as_str())
        .bind(hash)
        .bind(crate::anchor::PARSER_VERSION)
        .bind(Utc::now().to_rfc3339())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// # Errors
    ///
    /// Returns an error if the symbol or memory does not exist.
    pub async fn add_symbol_anchor(
        &self,
        memory_id: Uuid,
        symbol_id: i64,
        kind: AnchorKind,
    ) -> CoreResult<()> {
        let mut tx = self.pool().begin().await?;
        sqlx::query("UPDATE symbol_anchors SET staleness_state = staleness_state WHERE 0")
            .execute(&mut *tx)
            .await?;
        let row: Option<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT body_hash, signature_hash, removed_at FROM symbols WHERE id = ?1",
        )
        .bind(symbol_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((body_hash, signature_hash, removed)) = row else {
            return Err(CoreError::Validation(
                "cannot anchor a missing symbol; re-index first".to_string(),
            ));
        };
        if removed.is_some() {
            return Err(CoreError::Validation(
                "cannot anchor a removed symbol; re-index first".to_string(),
            ));
        }
        Self::verify_indexed_symbol(&mut tx, symbol_id).await?;
        let hash = match kind {
            AnchorKind::Body => body_hash,
            AnchorKind::Signature => signature_hash,
            AnchorKind::File => {
                return Err(CoreError::Validation(
                    "file anchors use the legacy memory_anchors table".to_string(),
                ));
            }
        };
        sqlx::query(
            "INSERT INTO symbol_anchors
             (memory_id, symbol_id, anchor_kind, anchor_hash, parser_version,
              file_blob, staleness_state, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5,
                     COALESCE((SELECT p.blob_sha FROM symbols s
                               JOIN symbol_parse_meta p
                                 ON p.repo_root = s.repo_root AND p.file_path = s.file_path
                               WHERE s.id = ?2), ''),
                     'fresh', ?6)
             ON CONFLICT(memory_id, symbol_id) DO UPDATE SET
               anchor_kind = excluded.anchor_kind,
               anchor_hash = excluded.anchor_hash,
               parser_version = excluded.parser_version,
               file_blob = excluded.file_blob,
               staleness_state = 'fresh',
               stale_reason = NULL,
               checked_at = NULL,
               observed_hash = NULL",
        )
        .bind(memory_id)
        .bind(symbol_id)
        .bind(kind.as_str())
        .bind(hash)
        .bind(crate::anchor::PARSER_VERSION)
        .bind(Utc::now().to_rfc3339())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Reads one anchor with the symbol fields a verdict needs.
    async fn anchor_row(&self, anchor_id: i64) -> CoreResult<Option<AnchorDbRow>> {
        Ok(sqlx::query_as(
            "SELECT a.id AS anchor_id, s.id AS symbol_id, a.memory_id, s.repo_root,
                    s.file_path, s.qualified_name, s.kind, a.anchor_kind, a.anchor_hash,
                    s.body_hash, s.signature_hash, s.removed_at,
                    s.last_seen_commit AS last_commit, p.blob_sha AS indexed_blob, p.parser_version AS indexed_version,
                    a.parser_version AS anchor_parser_version,
                    a.file_blob AS anchor_file_blob,
                    a.checked_at
             FROM symbol_anchors a JOIN symbols s ON s.id = a.symbol_id
             LEFT JOIN symbol_parse_meta p
               ON p.repo_root = s.repo_root AND p.file_path = s.file_path
             WHERE a.id = ?1",
        )
        .bind(anchor_id)
        .fetch_optional(self.pool())
        .await?)
    }

    /// A verdict is only fresh when the index that produced the hashes still
    /// describes the file on disk. Search applies the same rule, and a file
    /// edited only in a comment is re-analyzed instead of called stale.
    fn checked_status(row: &AnchorDbRow, cache: &mut FileCache) -> AnchorStatus {
        let mut status = row.status();
        if row.removed_at.is_some() {
            status.observed_hash = "unavailable".to_string();
        }
        if row.repo_root.is_empty() {
            // An unknown checkout is unverifiable, whatever the tombstone says.
            status.verdict = "stale".to_string();
            status.reason = Some("unknown_repository".to_string());
            status.observed_hash = "unavailable".to_string();
            return status;
        }
        let policy = AnchorKind::parse(&row.anchor_kind).unwrap_or(AnchorKind::Body);
        let file = match cache.snapshot(
            &row.repo_root,
            &row.file_path,
            row.indexed_blob.as_deref(),
            row.indexed_version.as_deref(),
        ) {
            FileSnapshot::Missing => {
                // An unmounted checkout also reads as missing; checkout
                // provenance is not persisted, so absence is treated as a
                // deleted file here.
                if row.removed_at.is_none() {
                    status.verdict = "orphaned".to_string();
                    status.reason = Some("file_removed".to_string());
                }
                status.observed_hash = "unavailable".to_string();
                return status;
            }
            FileSnapshot::Unreadable => {
                // Unreadable is unverifiable, never the cached orphan.
                status.verdict = "stale".to_string();
                status.reason = Some("file_changed".to_string());
                status.observed_hash = "unavailable".to_string();
                return status;
            }
            FileSnapshot::Loaded(file) => file,
        };
        if row.indexed_blob.as_deref() == Some(file.hash.as_str())
            && row.indexed_version.as_deref() == Some(crate::anchor::PARSER_VERSION)
        {
            return status;
        }
        let (body_hash, signature_hash, removed) = match &file.symbols {
            LiveSymbols::Ready { lookup, .. } => lookup
                .get(&(row.qualified_name.clone(), row.kind.clone()))
                .map_or_else(
                    || (String::new(), String::new(), true),
                    |(body, signature)| (body.clone(), signature.clone(), false),
                ),
            LiveSymbols::Failed | LiveSymbols::NotNeeded => {
                // Unverifiable is not proof that the symbol is gone.
                status.verdict = "stale".to_string();
                status.reason = Some("file_changed".to_string());
                status.observed_hash = "unavailable".to_string();
                return status;
            }
        };
        let verdict = evaluate_staleness(
            &AnchorSnapshot {
                kind: policy,
                hash: row.anchor_hash.clone(),
            },
            Some(&SymbolSnapshot {
                body_hash: body_hash.clone(),
                signature_hash: signature_hash.clone(),
                content_hash: String::new(),
                file_exists: true,
                removed,
            }),
            &Policy {
                anchor_kind: policy,
            },
        );
        status.verdict = verdict.as_str().to_string();
        status.reason = verdict.reason().map(|reason| reason.as_str().to_string());
        status.observed_hash = if removed {
            "unavailable".to_string()
        } else if policy == AnchorKind::Signature {
            signature_hash
        } else {
            body_hash
        };
        status
    }

    /// Writes a verdict only when the anchor and the symbol still hold the
    /// hashes it was computed from; a concurrent re-anchor or reindex must not
    /// be overwritten.
    async fn write_verdict(
        &self,
        row: &AnchorDbRow,
        status: &AnchorStatus,
        now: &str,
    ) -> CoreResult<bool> {
        let written = sqlx::query(
            "UPDATE symbol_anchors SET staleness_state = ?1, stale_reason = ?2,
             checked_at = ?3, observed_hash = ?4
             WHERE id = ?5 AND anchor_hash = ?6 AND symbol_id = ?7
               AND (SELECT body_hash FROM symbols WHERE id = symbol_anchors.symbol_id) = ?8
               AND (SELECT signature_hash FROM symbols WHERE id = symbol_anchors.symbol_id) = ?9
               AND (SELECT removed_at FROM symbols WHERE id = symbol_anchors.symbol_id) IS ?10
               AND checked_at IS ?11
               AND (SELECT p.blob_sha FROM symbol_parse_meta p
                    JOIN symbols s ON p.repo_root = s.repo_root AND p.file_path = s.file_path
                    WHERE s.id = symbol_anchors.symbol_id) IS ?12
               AND (SELECT p.parser_version FROM symbol_parse_meta p
                    JOIN symbols s ON p.repo_root = s.repo_root AND p.file_path = s.file_path
                    WHERE s.id = symbol_anchors.symbol_id) IS ?13",
        )
        .bind(&status.verdict)
        .bind(&status.reason)
        .bind(now)
        .bind(&status.observed_hash)
        .bind(row.anchor_id)
        .bind(&row.anchor_hash)
        .bind(row.symbol_id)
        .bind(&row.body_hash)
        .bind(&row.signature_hash)
        .bind(&row.removed_at)
        .bind(&row.checked_at)
        .bind(&row.indexed_blob)
        .bind(&row.indexed_version)
        .execute(self.pool())
        .await?;
        Ok(written.rows_affected() > 0)
    }

    /// Line span of a live indexed symbol, only when the index still
    /// describes `HEAD`. `git log -L` reads `HEAD`, so applying a range from
    /// an older index would attribute a neighbouring declaration's commit.
    ///
    /// # Errors
    ///
    /// Returns an error if the row cannot be read.
    pub async fn symbol_span_at_head(
        &self,
        symbol_id: i64,
    ) -> CoreResult<Option<(String, i64, i64)>> {
        let row: Option<(String, String, i64, i64, Option<String>)> = sqlx::query_as(
            "SELECT s.repo_root, s.file_path, s.start_line, s.end_line, p.blob_sha
             FROM symbols s
             LEFT JOIN symbol_parse_meta p
               ON p.repo_root = s.repo_root AND p.file_path = s.file_path
             WHERE s.id = ?1 AND s.removed_at IS NULL",
        )
        .bind(symbol_id)
        .fetch_optional(self.pool())
        .await?;
        let Some((root, file, start, end, Some(indexed))) = row else {
            return Ok(None);
        };
        if start < 1 || end < start {
            return Ok(None);
        }
        let Some(root) = crate::db::memory_anchors::native_root(&root) else {
            return Ok(None);
        };
        // The indexed range belongs to the bytes the index hashed. Only a
        // clean worktree proves those are `HEAD`'s bytes.
        let crate::db::memory_anchors::AnchorFile::Bytes(bytes) =
            crate::db::memory_anchors::read_anchor_file_path(&root, &file)
        else {
            return Ok(None);
        };
        if blake3::hash(&bytes).to_hex().to_string() != indexed {
            return Ok(None);
        }
        // `changed_paths` hides an edit under `assume-unchanged`; the committed
        // blob does not. The span must describe the file at this exact revision,
        // so pin both the check and the caller's `git log -L` to it.
        let Some(commit) = crate::db::memory_anchors::head_commit(&root) else {
            return Ok(None);
        };
        let Some(committed) = crate::db::memory_anchors::commit_blob(&root, &commit, &file) else {
            return Ok(None);
        };
        let matches = crate::db::memory_anchors::git_blob_hash(&root, &bytes).as_deref()
            == Some(committed.as_str())
            || crate::db::memory_anchors::line_ending_blob_matches(
                &root, &file, &bytes, &committed,
            );
        if !matches {
            return Ok(None);
        }
        Ok(Some((commit, start, end)))
    }

    /// # Errors
    ///
    /// Returns an error if the anchors cannot be read.
    pub async fn symbol_anchor_status(&self, memory_id: Uuid) -> CoreResult<Vec<AnchorStatus>> {
        let rows: Vec<AnchorDbRow> = sqlx::query_as(
            "SELECT a.id AS anchor_id, s.id AS symbol_id, a.memory_id, s.repo_root,
                    s.file_path, s.qualified_name, s.kind, a.anchor_kind, a.anchor_hash,
                    s.body_hash, s.signature_hash, s.removed_at,
                    s.last_seen_commit AS last_commit, p.blob_sha AS indexed_blob, p.parser_version AS indexed_version,
                    a.parser_version AS anchor_parser_version,
                    a.file_blob AS anchor_file_blob,
                    a.checked_at
             FROM symbol_anchors a JOIN symbols s ON s.id = a.symbol_id
             LEFT JOIN symbol_parse_meta p
               ON p.repo_root = s.repo_root AND p.file_path = s.file_path
             WHERE a.memory_id = ?1 ORDER BY s.file_path, s.qualified_name",
        )
        .bind(memory_id)
        .fetch_all(self.pool())
        .await?;
        let mut cache = FileCache::default();
        cache.request_symbols(&rows);
        let mut statuses = Vec::with_capacity(rows.len());
        for row in rows {
            statuses.push(Self::checked_status(&row, &mut cache));
        }
        Ok(statuses)
    }

    /// # Errors
    ///
    /// Returns an error if the anchors cannot be read.
    pub async fn all_symbol_anchor_status(&self) -> CoreResult<Vec<AnchorStatus>> {
        let mut tx = self.pool().acquire().await?;
        self.all_symbol_anchor_status_in(&mut tx).await
    }

    pub(crate) async fn all_symbol_anchor_status_in(
        &self,
        tx: &mut sqlx::SqliteConnection,
    ) -> CoreResult<Vec<AnchorStatus>> {
        let mut cache = FileCache::default();
        self.all_symbol_anchor_status_cached(tx, &mut cache).await
    }

    pub(crate) async fn all_symbol_anchor_status_cached(
        &self,
        tx: &mut sqlx::SqliteConnection,
        cache: &mut FileCache,
    ) -> CoreResult<Vec<AnchorStatus>> {
        let rows: Vec<AnchorDbRow> = sqlx::query_as(
            "SELECT a.id AS anchor_id, s.id AS symbol_id, a.memory_id, s.repo_root,
                    s.file_path, s.qualified_name, s.kind, a.anchor_kind, a.anchor_hash,
                    s.body_hash, s.signature_hash, s.removed_at,
                    s.last_seen_commit AS last_commit, p.blob_sha AS indexed_blob, p.parser_version AS indexed_version,
                    a.parser_version AS anchor_parser_version,
                    a.file_blob AS anchor_file_blob,
                    a.checked_at
             FROM symbol_anchors a JOIN symbols s ON s.id = a.symbol_id
             JOIN memories m ON m.id = a.memory_id AND m.superseded_by IS NULL
             LEFT JOIN symbol_parse_meta p
               ON p.repo_root = s.repo_root AND p.file_path = s.file_path
             ORDER BY a.memory_id, s.file_path, s.qualified_name",
        )
        .fetch_all(&mut *tx)
        .await?;
        cache.request_symbols(&rows);
        let mut statuses = Vec::with_capacity(rows.len());
        for row in rows {
            statuses.push(Self::checked_status(&row, cache));
        }
        Ok(statuses)
    }

    /// Explicit selections and worktree/symlink attachments are not legacy rows.
    fn legacy_anchor_convertible(origin: &str, baseline: &str) -> bool {
        origin == "inferred" && !matches!(baseline, "worktree" | "symlink")
    }

    /// Backfills legacy file anchors by matching a unique symbol name in the
    /// memory text. Rows that cannot be resolved stay as file anchors.
    ///
    /// # Errors
    ///
    /// Returns an error if the data cannot be read or written.
    #[allow(clippy::too_many_lines)] // one row at a time: verify, match, convert.
    pub async fn backfill_file_anchors(&self) -> CoreResult<usize> {
        let rows: Vec<LegacyAnchorRow> = sqlx::query_as(
            "SELECT a.memory_id, a.repo_root, a.file_path, a.anchor_commit, a.blob_sha,
                        a.baseline_kind, a.origin, m.title, m.content
                 FROM memory_anchors a JOIN memories m ON m.id = a.memory_id",
        )
        .fetch_all(self.pool())
        .await?;
        let mut moved = 0;
        for (
            memory_id,
            repo_root,
            file_path,
            anchor_commit,
            blob_sha,
            baseline,
            origin,
            title,
            content,
        ) in rows
        {
            if !Self::legacy_anchor_convertible(&origin, &baseline) {
                continue;
            }
            let AnchorFile::Bytes(bytes) = read_anchor_file(&repo_root, &file_path) else {
                continue;
            };
            // The legacy anchor proves what the memory saw when captured bytes
            // still hash to its blob; no second read can slip in between.
            if !unchanged_snapshot(
                &repo_root,
                &file_path,
                &anchor_commit,
                blob_sha.as_deref(),
                &bytes,
            ) {
                continue;
            }
            // The index must also describe that same content, read from one
            // snapshot together with the symbols it produced.
            let disk = blake3::hash(&bytes).to_hex().to_string();
            let mut tx = self.pool().begin().await?;
            // Same reason as indexing: write lock before the row reads.
            sqlx::query("UPDATE memories SET updated_at = updated_at WHERE 0")
                .execute(&mut *tx)
                .await?;
            // A memory edited or a file anchor replaced since the outer query
            // must not produce an anchor from the old snapshot.
            if !snapshot_unchanged(
                &mut tx,
                memory_id,
                &repo_root,
                &file_path,
                (&title, &content),
                (&anchor_commit, &blob_sha, &baseline, &origin),
            )
            .await?
            {
                continue;
            }
            if !index_matches(&mut tx, &repo_root, &file_path, &disk).await? {
                continue;
            }
            // The outer read happened before this write lock. Re-read and
            // repeat the Git checks under it: a byte edit, a staged change or
            // a mode-only edit since then keeps the file attachment.
            let AnchorFile::Bytes(current) = read_anchor_file(&repo_root, &file_path) else {
                continue;
            };
            if blake3::hash(&current).to_hex().to_string() != disk {
                continue;
            }
            if !unchanged_snapshot(
                &repo_root,
                &file_path,
                &anchor_commit,
                blob_sha.as_deref(),
                &current,
            ) {
                continue;
            }
            let text = format!("{title}\n{content}");
            let symbols: Vec<(i64, String, String, String)> = sqlx::query_as(
                "SELECT id, qualified_name, body_hash, lang FROM symbols
                 WHERE repo_root = ?1 AND file_path = ?2 AND removed_at IS NULL",
            )
            .bind(&repo_root)
            .bind(&file_path)
            .fetch_all(&mut *tx)
            .await?;
            let Some((symbol_id, body_hash)) =
                (if symbols.iter().any(|(_, _, _, lang)| lang == "rust")
                    && crate_declares_path_modules(&repo_root, &file_path)
                {
                    // A `#[path]` module makes the filename a poor module path:
                    // keep the file anchor instead of guessing a binding.
                    None
                } else {
                    backfill_match(&text, &symbols, &file_path)
                })
            else {
                continue;
            };
            if symbol_has_no_body(&body_hash) {
                continue;
            }
            let inserted = sqlx::query(
                "INSERT OR IGNORE INTO symbol_anchors
                 (memory_id, symbol_id, anchor_kind, anchor_hash, parser_version,
                  file_blob, created_at)
                 VALUES (?1, ?2, 'body', ?3, ?4, ?5, ?6)",
            )
            .bind(memory_id)
            .bind(symbol_id)
            .bind(&body_hash)
            .bind(crate::anchor::PARSER_VERSION)
            .bind(&disk)
            .bind(Utc::now().to_rfc3339())
            .execute(&mut *tx)
            .await?;
            let inserted = inserted.rows_affected() > 0;
            let equivalent = !inserted
                && sqlx::query_as::<_, (String, String)>(
                    "SELECT anchor_kind, anchor_hash FROM symbol_anchors
                     WHERE memory_id = ?1 AND symbol_id = ?2",
                )
                .bind(memory_id)
                .bind(symbol_id)
                .fetch_optional(&mut *tx)
                .await?
                .is_some_and(|(kind, hash)| kind == "body" && hash == body_hash);
            if equivalent {
                sqlx::query(
                    "UPDATE symbol_anchors
                     SET file_blob = ?1, parser_version = ?2
                     WHERE memory_id = ?3 AND symbol_id = ?4
                       AND anchor_kind = 'body' AND anchor_hash = ?5",
                )
                .bind(&disk)
                .bind(crate::anchor::PARSER_VERSION)
                .bind(memory_id)
                .bind(symbol_id)
                .bind(&body_hash)
                .execute(&mut *tx)
                .await?;
            }
            if inserted || equivalent {
                // The legacy row is now the symbol anchor; keeping it would
                // keep naming the old file after the symbol moves again.
                sqlx::query(
                    "DELETE FROM memory_anchors
                     WHERE memory_id = ?1 AND repo_root = ?2 AND file_path = ?3
                       AND anchor_commit = ?4 AND blob_sha IS ?5",
                )
                .bind(memory_id)
                .bind(&repo_root)
                .bind(&file_path)
                .bind(&anchor_commit)
                .bind(&blob_sha)
                .execute(&mut *tx)
                .await?;
                moved += 1;
            }
            tx.commit().await?;
        }
        Ok(moved)
    }

    /// A parser bump can change a symbol's hashes without a source edit.
    /// When the index already runs the current parser and matches the file,
    /// move the anchor to the new baseline instead of reporting a body edit.
    async fn rebaseline_hash(&self, row: &AnchorDbRow) -> CoreResult<Option<(String, String)>> {
        if row.removed_at.is_some() {
            return Ok(None);
        }
        // The anchor may only move when its source is still the blob it was
        // captured against; a parser upgrade must never accept an edit.
        let Some(indexed) = row.indexed_blob.as_deref() else {
            return Ok(None);
        };
        if row.anchor_file_blob.is_empty() || row.anchor_file_blob != indexed {
            return Ok(None);
        }
        let Some(blob) = current_blob(&row.repo_root, &row.file_path) else {
            return Ok(None);
        };
        if blob != indexed || row.indexed_version.as_deref() != Some(crate::anchor::PARSER_VERSION)
        {
            return Ok(None);
        }
        let policy = AnchorKind::parse(&row.anchor_kind).unwrap_or(AnchorKind::Body);
        let hash = if policy == AnchorKind::Signature {
            row.signature_hash.clone()
        } else {
            row.body_hash.clone()
        };
        let now = Utc::now().to_rfc3339();
        // A concurrent reindex must not pair this hash with older symbol rows.
        let updated = sqlx::query(
            "UPDATE symbol_anchors
             SET anchor_hash = ?1, parser_version = ?2, file_blob = ?3,
                 staleness_state = 'fresh', stale_reason = NULL,
                 checked_at = ?4, observed_hash = ?1
             WHERE id = ?5 AND parser_version = ?6 AND file_blob = ?7
               AND checked_at IS ?10
               AND EXISTS (SELECT 1 FROM symbols s
                           JOIN symbol_parse_meta p
                             ON p.repo_root = s.repo_root AND p.file_path = s.file_path
                           WHERE s.id = symbol_anchors.symbol_id
                             AND s.body_hash = ?8 AND s.signature_hash = ?9
                             AND s.removed_at IS NULL
                             AND p.blob_sha = ?7 AND p.parser_version = ?2)",
        )
        .bind(&hash)
        .bind(crate::anchor::PARSER_VERSION)
        .bind(indexed)
        .bind(&now)
        .bind(row.anchor_id)
        .bind(&row.anchor_parser_version)
        .bind(&row.anchor_file_blob)
        .bind(&row.body_hash)
        .bind(&row.signature_hash)
        .bind(&row.checked_at)
        .execute(self.pool())
        .await?;
        Ok((updated.rows_affected() > 0).then_some((hash, now)))
    }

    /// Re-evaluates every symbol anchor and stores its verdict.
    ///
    /// # Errors
    ///
    /// Returns an error if the anchors cannot be refreshed.
    pub async fn refresh_symbol_anchors(&self) -> CoreResult<RefreshReport> {
        let rows: Vec<AnchorDbRow> = sqlx::query_as(
            "SELECT a.id AS anchor_id, s.id AS symbol_id, a.memory_id, s.repo_root,
                    s.file_path, s.qualified_name, s.kind, a.anchor_kind, a.anchor_hash,
                    s.body_hash, s.signature_hash, s.removed_at,
                    s.last_seen_commit AS last_commit, p.blob_sha AS indexed_blob, p.parser_version AS indexed_version,
                    a.parser_version AS anchor_parser_version,
                    a.file_blob AS anchor_file_blob,
                    a.checked_at
             FROM symbol_anchors a JOIN symbols s ON s.id = a.symbol_id
             LEFT JOIN symbol_parse_meta p
               ON p.repo_root = s.repo_root AND p.file_path = s.file_path
             ORDER BY a.id",
        )
        .fetch_all(self.pool())
        .await?;
        let mut cache = FileCache::default();
        cache.request_symbols(&rows);
        let mut results = Vec::with_capacity(rows.len());
        let mut unwritten = 0usize;
        for row in rows {
            let mut row = row;
            if row.anchor_parser_version != crate::anchor::PARSER_VERSION
                && let Some((hash, checked_at)) = self.rebaseline_hash(&row).await?
            {
                row.anchor_hash = hash;
                row.anchor_parser_version = crate::anchor::PARSER_VERSION.to_string();
                row.checked_at = Some(checked_at);
                // Each rebaseline drops the verified observation. Reusing it
                // needs a cache keyed by the parser version too; until then a
                // batch of anchors on one large file re-reads it per anchor.
                cache.forget(&row.repo_root, &row.file_path);
            }
            let mut status = Self::checked_status(&row, &mut cache);
            let mut written = false;
            // A re-anchor or reindex between the read and this write changes
            // what the verdict was computed from; retry against the current row.
            for attempt in 0..3 {
                let now = Utc::now().to_rfc3339();
                if self.write_verdict(&row, &status, &now).await? {
                    written = true;
                    break;
                }
                if attempt == 2 {
                    break;
                }
                match self.anchor_row(row.anchor_id).await? {
                    Some(mut next) => {
                        if next.memory_id != row.memory_id || next.symbol_id != row.symbol_id {
                            // The row was deleted and its id reused by another
                            // attachment: the verdict belongs to neither.
                            break;
                        }
                        cache.forget(&next.repo_root, &next.file_path);
                        if next.anchor_parser_version != crate::anchor::PARSER_VERSION
                            && let Some((hash, checked_at)) = self.rebaseline_hash(&next).await?
                        {
                            next.anchor_hash = hash;
                            next.anchor_parser_version = crate::anchor::PARSER_VERSION.to_string();
                            next.checked_at = Some(checked_at);
                            cache.forget(&next.repo_root, &next.file_path);
                        }
                        row = next;
                        status = Self::checked_status(&row, &mut cache);
                    }
                    None => break,
                }
            }
            if written {
                results.push(status);
            } else {
                unwritten += 1;
            }
        }
        Ok(RefreshReport {
            checked: results.len(),
            unwritten,
            rows: results,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_qualified_references_keep_the_file_attachment() {
        let symbols = vec![
            (
                1,
                "run".to_string(),
                "body1".to_string(),
                "rust".to_string(),
            ),
            (
                2,
                "reset".to_string(),
                "body2".to_string(),
                "rust".to_string(),
            ),
        ];
        assert_eq!(
            backfill_match("Call crate::run()", &symbols, "src/lib.rs"),
            Some((1, "body1".to_string()))
        );
        assert_eq!(
            backfill_match("Call crate::run() before reset()", &symbols, "src/lib.rs"),
            None,
            "both symbols match, so the file attachment stays"
        );
        assert_eq!(
            backfill_match("Call crate::run()", &symbols, "src/other.rs"),
            None,
            "a crate path does not name a symbol outside the crate root"
        );
        assert_eq!(
            backfill_match("Call crate::runner()", &symbols, "src/lib.rs"),
            None,
            "a longer identifier after the name is a different symbol"
        );
    }

    #[test]
    fn crate_paths_resolve_through_the_file_module() {
        let symbols = vec![(
            1,
            "run".to_string(),
            "body1".to_string(),
            "rust".to_string(),
        )];
        assert_eq!(
            backfill_match("Call crate::db::run()", &symbols, "src/db.rs"),
            Some((1, "body1".to_string()))
        );
        assert_eq!(
            backfill_match("Call crate::db::run()", &symbols, "src/db/mod.rs"),
            Some((1, "body1".to_string())),
            "a mod.rs names its directory"
        );
        assert_eq!(
            backfill_match("Call crate::other::run()", &symbols, "src/db.rs"),
            None,
            "another module's run is not this file's"
        );
        assert_eq!(
            backfill_match("Call crate::run()", &symbols, "src/db.rs"),
            None,
            "the crate root is not src/db.rs"
        );
        assert_eq!(
            backfill_match("Call crate::db::run()", &symbols, "tests/a.rs"),
            None,
            "a file outside src has no resolvable module path"
        );
        let api = vec![(
            2,
            "Client::run".to_string(),
            "body2".to_string(),
            "rust".to_string(),
        )];
        assert_eq!(
            backfill_match("Call crate::api::Client::run()", &api, "src/api.rs"),
            None,
            "a method key drops its enclosing mod, so the crate path proves nothing"
        );
    }

    #[test]
    fn bin_roots_do_not_promote_an_unproven_crate_method() {
        let symbols = vec![
            (
                1,
                "Client::run".to_string(),
                "body1".to_string(),
                "rust".to_string(),
            ),
            (
                2,
                "reset".to_string(),
                "body2".to_string(),
                "rust".to_string(),
            ),
        ];
        assert_eq!(
            backfill_match(
                "Call crate::Client::run() before reset()",
                &symbols,
                "src/bin/tool.rs"
            ),
            None,
            "the method key proves nothing, so reset must not drop the file anchor"
        );
        let only = vec![(
            3,
            "reset".to_string(),
            "body3".to_string(),
            "rust".to_string(),
        )];
        assert_eq!(
            backfill_match("Call crate::reset()", &only, "src/bin/tool.rs"),
            Some((3, "body3".to_string())),
            "a bin root resolves crate paths from its own top level"
        );
    }

    #[test]
    fn nested_module_methods_do_not_match_a_crate_path() {
        let symbols = vec![
            (
                1,
                "Client::run".to_string(),
                "body1".to_string(),
                "rust".to_string(),
            ),
            (
                2,
                "reset".to_string(),
                "body2".to_string(),
                "rust".to_string(),
            ),
        ];
        assert_eq!(
            backfill_match(
                "Call crate::api::Client::run() before reset()",
                &symbols,
                "src/api.rs"
            ),
            None,
            "`Client::run` in `mod internal` also stores `Client::run`"
        );
        assert_eq!(
            backfill_match("Call Client::run()", &symbols, "src/api.rs"),
            Some((1, "body1".to_string())),
            "a plain qualified mention still names the method"
        );
    }

    #[test]
    fn bracketed_property_keys_do_not_match_crate_paths() {
        let symbols = vec![(
            1,
            "run".to_string(),
            "body1".to_string(),
            "rust".to_string(),
        )];
        assert_eq!(
            backfill_match("Call client[\"crate::api::run\"]()", &symbols, "src/api.rs"),
            None,
            "a bracket key names another object's property"
        );
        assert_eq!(
            backfill_match("Call crate::api::run()", &symbols, "src/api.rs"),
            Some((1, "body1".to_string()))
        );
    }

    #[test]
    fn ambiguous_crate_boundaries_have_no_module_path() {
        assert_eq!(rust_module_path("src/src/api.rs"), None);
        assert_eq!(rust_module_path("src/api.rs"), Some("api".to_string()));
    }

    #[test]
    fn main_and_lib_name_the_root_only_at_the_crate_root() {
        assert_eq!(
            rust_module_path("src/db/main.rs"),
            Some("db::main".to_string())
        );
        assert_eq!(rust_module_path("src/lib.rs"), Some(String::new()));
        assert_eq!(rust_module_path("src/main.rs"), Some(String::new()));
        assert_eq!(rust_module_path("src/db/mod.rs"), Some("db".to_string()));
    }

    #[test]
    fn binary_sibling_lib_is_a_module() {
        assert_eq!(
            rust_module_path("src/bin/tool/main.rs"),
            Some(String::new())
        );
        assert_eq!(
            rust_module_path("src/bin/tool/lib.rs"),
            Some("lib".to_string())
        );
        assert_eq!(
            rust_module_path("src/bin/tool/db.rs"),
            Some("db".to_string())
        );
        assert_eq!(rust_module_path("src/bin/tool.rs"), Some(String::new()));
    }

    #[test]
    fn path_attributes_are_detected() {
        assert!(has_path_attribute("#[path = \"api.rs\"]\nmod internal;"));
        assert!(has_path_attribute("#[ path=\"api.rs\"] mod internal;"));
        assert!(!has_path_attribute("#[derive(Debug)]\nmod normal;"));
        assert!(!has_path_attribute("mod normal;"));
    }

    #[test]
    fn crate_roots_include_binary_targets() {
        assert_eq!(
            crate_root_files("src/db/run.rs"),
            ["src/lib.rs".to_string(), "src/main.rs".to_string()]
        );
        assert_eq!(
            crate_root_files("src/bin/tool/lib.rs"),
            ["src/bin/tool/main.rs".to_string()]
        );
        assert_eq!(
            crate_root_files("crates/api/src/db/run.rs"),
            [
                "crates/api/src/lib.rs".to_string(),
                "crates/api/src/main.rs".to_string()
            ]
        );
        assert_eq!(
            crate_root_files("crates/api/src/bin/tool/lib.rs"),
            ["crates/api/src/bin/tool/main.rs".to_string()]
        );
    }

    #[test]
    fn qualified_references_allow_spaces_around_separators() {
        let symbols = vec![(
            1,
            "tools::run".to_string(),
            "body1".to_string(),
            "rust".to_string(),
        )];
        assert_eq!(
            backfill_match(
                "Call tools :: run() before anything",
                &symbols,
                "src/lib.rs"
            ),
            Some((1, "body1".to_string()))
        );
        assert_eq!(
            backfill_match("Call other::tools::run()", &symbols, "src/lib.rs"),
            None,
            "a longer path is a different symbol"
        );
    }

    #[test]
    fn bracketed_property_keys_do_not_match_bare_symbols() {
        let symbols = vec![(
            1,
            "run".to_string(),
            "body1".to_string(),
            "javascript".to_string(),
        )];
        assert_eq!(
            backfill_match("Call client[\"run\"]()", &symbols, "src/wrapper.js"),
            None,
            "a bracket key names another object's property"
        );
        assert_eq!(
            backfill_match("Call client['run']()", &symbols, "src/wrapper.js"),
            None
        );
        assert_eq!(
            backfill_match("Call run()", &symbols, "src/wrapper.js"),
            Some((1, "body1".to_string()))
        );
    }

    #[test]
    fn bracketed_property_keys_do_not_match_qualified_paths() {
        let symbols = vec![(
            1,
            "tools::run".to_string(),
            "body1".to_string(),
            "rust".to_string(),
        )];
        assert_eq!(
            backfill_match("Call client[\"tools::run\"]()", &symbols, "src/a.rs"),
            None,
            "a bracket key names another object's property"
        );
        assert_eq!(
            backfill_match("Call client['tools::run']()", &symbols, "src/a.rs"),
            None
        );
        assert_eq!(
            backfill_match("Call tools::run()", &symbols, "src/a.rs"),
            Some((1, "body1".to_string()))
        );
    }

    #[test]
    fn bracketed_property_keys_do_not_match_dotted_paths() {
        let symbols = vec![(
            1,
            "Client::run".to_string(),
            "body1".to_string(),
            "typescript".to_string(),
        )];
        assert_eq!(
            backfill_match("Call client[\"Client.run\"]()", &symbols, "src/wrapper.js"),
            None,
            "a bracket key names another object's property"
        );
        assert_eq!(
            backfill_match("Call client['Client.run']()", &symbols, "src/wrapper.js"),
            None
        );
        assert_eq!(
            backfill_match("Call Client.run()", &symbols, "src/wrapper.js"),
            Some((1, "body1".to_string()))
        );
    }

    #[test]
    fn function_types_in_turbofish_keep_the_mention() {
        let symbols = vec![
            (
                1,
                "tools::run".to_string(),
                "body1".to_string(),
                "rust".to_string(),
            ),
            (
                2,
                "reset".to_string(),
                "body2".to_string(),
                "rust".to_string(),
            ),
        ];
        assert_eq!(
            backfill_match("Call tools::run::<fn() -> u8>()", &symbols, "src/a.rs"),
            Some((1, "body1".to_string()))
        );
        assert_eq!(
            backfill_match(
                "Call tools::run::<fn() -> u8>() before reset()",
                &symbols,
                "src/a.rs"
            ),
            None,
            "both mentions count"
        );
        assert_eq!(
            backfill_match("Call tools::run::<fn() -> u8>::LEN", &symbols, "src/a.rs"),
            None,
            "a path past the turbofish names another item"
        );
    }

    #[test]
    fn concrete_turbofish_calls_keep_the_file_anchor() {
        let symbols = vec![
            (
                1,
                "Foo<T>::run".to_string(),
                "body1".to_string(),
                "rust".to_string(),
            ),
            (
                2,
                "reset".to_string(),
                "body2".to_string(),
                "rust".to_string(),
            ),
        ];
        assert_eq!(
            backfill_match(
                "Call Foo::<u8>::run() before reset()",
                &symbols,
                "src/lib.rs"
            ),
            None,
            "an unresolved generic call must not promote the other mention"
        );
        let concrete = vec![
            (
                1,
                "Foo<T>::run".to_string(),
                "body1".to_string(),
                "rust".to_string(),
            ),
            (
                2,
                "Foo<u8>::run".to_string(),
                "body2".to_string(),
                "rust".to_string(),
            ),
        ];
        assert_eq!(
            backfill_match("Call Foo::<u8>::run()", &concrete, "src/lib.rs"),
            Some((2, "body2".to_string())),
            "the exact impl still wins"
        );
    }

    #[test]
    fn optional_calls_turbofish_and_raw_identifiers_keep_the_file_attachment() {
        let symbols = vec![
            (
                1,
                "Client::run".to_string(),
                "body1".to_string(),
                "typescript".to_string(),
            ),
            (
                2,
                "Reset".to_string(),
                "body2".to_string(),
                "typescript".to_string(),
            ),
        ];
        assert_eq!(
            backfill_match("Client?.run()", &symbols, "src/client.ts"),
            Some((1, "body1".to_string()))
        );
        assert_eq!(
            backfill_match("Client?.run() before Reset()", &symbols, "src/client.ts"),
            None,
            "the optional method and the class both match"
        );

        let rust = vec![
            (
                3,
                "run".to_string(),
                "body3".to_string(),
                "rust".to_string(),
            ),
            (
                4,
                "reset".to_string(),
                "body4".to_string(),
                "rust".to_string(),
            ),
        ];
        assert_eq!(
            backfill_match("Call crate::run::<u8>()", &rust, "src/lib.rs"),
            Some((3, "body3".to_string()))
        );
        assert_eq!(
            backfill_match(
                "Call crate::run::<u8>() before reset()",
                &rust,
                "src/lib.rs"
            ),
            None
        );

        // The parser stores raw identifiers without `r#`.
        let raw = vec![(
            5,
            "Alpha::type".to_string(),
            "body5".to_string(),
            "rust".to_string(),
        )];
        assert_eq!(
            backfill_match("Call Alpha::r#type()", &raw, "src/alpha.rs"),
            Some((5, "body5".to_string()))
        );
        assert_eq!(
            backfill_match("Call Beta::r#type()", &raw, "src/alpha.rs"),
            None,
            "a raw identifier keeps its qualifier"
        );

        // A raw identifier can sit on any path component, not only the last.
        let namespaced = vec![(
            6,
            "tools::run".to_string(),
            "body6".to_string(),
            "rust".to_string(),
        )];
        assert_eq!(
            backfill_match("Call r#tools::run()", &namespaced, "src/tools.rs"),
            Some((6, "body6".to_string()))
        );
        assert_eq!(
            backfill_match("Call reset::r#tools::run()", &namespaced, "src/tools.rs"),
            None,
            "a raw identifier does not weaken the full qualifier"
        );
    }

    #[test]
    fn empty_method_keys_and_bare_raw_identifiers_do_not_promote() {
        let empty = vec![(
            1,
            "A::".to_string(),
            "body".to_string(),
            "typescript".to_string(),
        )];
        assert_eq!(
            backfill_match("Ends with!", &empty, "src/a.ts"),
            None,
            "an empty method key is not a mention"
        );
        assert_eq!(
            backfill_match("See A.", &empty, "src/a.ts"),
            None,
            "its dotted alias must not match prose"
        );
        let named = vec![
            (
                2,
                "A".to_string(),
                "bodyA".to_string(),
                "typescript".to_string(),
            ),
            (
                3,
                "A::".to_string(),
                "bodyB".to_string(),
                "typescript".to_string(),
            ),
        ];
        assert_eq!(
            backfill_match("See A.", &named, "src/a.ts"),
            Some((2, "bodyA".to_string())),
            "the class name still matches"
        );

        let raw = vec![
            (
                2,
                "type".to_string(),
                "body2".to_string(),
                "rust".to_string(),
            ),
            (
                3,
                "reset".to_string(),
                "body3".to_string(),
                "rust".to_string(),
            ),
        ];
        assert_eq!(
            backfill_match("Call r#type()", &raw, "src/lib.rs"),
            Some((2, "body2".to_string()))
        );
        assert_eq!(
            backfill_match("Call r#type() before reset()", &raw, "src/lib.rs"),
            None
        );
    }

    #[test]
    fn go_method_expressions_keep_the_file_attachment() {
        let symbols = vec![
            (
                1,
                "Client::Run".to_string(),
                "body1".to_string(),
                "go".to_string(),
            ),
            (
                2,
                "Reset".to_string(),
                "body2".to_string(),
                "go".to_string(),
            ),
        ];
        assert_eq!(
            backfill_match("Client.Run(client)", &symbols, "src/client.go"),
            Some((1, "body1".to_string()))
        );
        assert_eq!(
            backfill_match(
                "Client.Run(client) before Reset()",
                &symbols,
                "src/client.go"
            ),
            None,
            "both receiver methods are named"
        );
    }

    #[test]
    fn a_status_pass_retains_only_requested_declarations() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("a.js"),
            "function one() { return 1; }\nfunction two() { return 2; }\n",
        )
        .expect("write");
        let root = crate::db::memory_anchors::root_key(dir.path());
        let row = AnchorDbRow {
            anchor_id: 1,
            symbol_id: 1,
            memory_id: Uuid::nil(),
            repo_root: root.clone(),
            file_path: "a.js".to_string(),
            qualified_name: "one".to_string(),
            kind: "function".to_string(),
            anchor_kind: "body".to_string(),
            anchor_hash: "body".to_string(),
            body_hash: "body".to_string(),
            signature_hash: "signature".to_string(),
            removed_at: None,
            last_commit: None,
            indexed_blob: None,
            indexed_version: None,
            checked_at: None,
            anchor_parser_version: crate::anchor::PARSER_VERSION.to_string(),
            anchor_file_blob: "blob".to_string(),
        };
        let mut cache = FileCache::default();
        cache.request_symbols(&[row]);
        let FileSnapshot::Loaded(LiveFile {
            symbols: LiveSymbols::Ready { lookup },
            ..
        }) = cache.snapshot(&root, "a.js", None, None)
        else {
            panic!("the checkout should parse");
        };
        let keys: Vec<_> = lookup.keys().cloned().collect();
        assert_eq!(keys, vec![("one".to_string(), "function".to_string())]);
    }

    async fn anchor_with_sentinel() -> (Db, i64) {
        let db = Db::connect_in_memory().await.expect("db");
        db.migrate().await.expect("migrate");
        sqlx::query(
            "INSERT INTO symbols
             (id, repo_root, file_path, lang, kind, qualified_name, start_byte, end_byte,
              start_line, end_line, content_hash, signature_hash, body_hash,
              last_seen_commit, removed_at)
             VALUES (1, '', 'a.rs', 'rust', 'function', 'f', 0, 1, 1, 1,
                     'content', 'signature', 'body', NULL, NULL)",
        )
        .execute(db.pool())
        .await
        .expect("symbol");
        let memory = db
            .save_memory(crate::SaveMemoryInput {
                project_id: None,
                project_name: None,
                kind: crate::MemoryKind::Note,
                title: "f".to_string(),
                content: "f runs.".to_string(),
                topic_key: None,
            })
            .await
            .expect("memory")
            .id;
        // Insert directly: this fixture has no checkout to verify against.
        sqlx::query(
            "INSERT INTO symbol_anchors
             (memory_id, symbol_id, anchor_kind, anchor_hash, staleness_state, created_at)
             VALUES (?1, 1, 'body', 'body', 'fresh', 'now')",
        )
        .bind(memory)
        .execute(db.pool())
        .await
        .expect("anchor");
        let anchor_id: i64 =
            sqlx::query_scalar("SELECT id FROM symbol_anchors WHERE symbol_id = 1")
                .fetch_one(db.pool())
                .await
                .expect("id");
        sqlx::query("UPDATE symbol_anchors SET staleness_state = 'stale' WHERE id = ?1")
            .bind(anchor_id)
            .execute(db.pool())
            .await
            .expect("sentinel");
        (db, anchor_id)
    }

    fn fresh_status(memory_id: Uuid) -> AnchorStatus {
        AnchorStatus {
            memory_id,
            symbol_id: Some(1),
            repo_root: String::new(),
            file_path: "a.rs".to_string(),
            qualified_name: "f".to_string(),
            kind: "function".to_string(),
            anchor_kind: "body".to_string(),
            anchor_hash: "body".to_string(),
            observed_hash: "body".to_string(),
            verdict: "fresh".to_string(),
            reason: None,
            commit: None,
        }
    }

    #[tokio::test]
    async fn a_verdict_is_only_written_for_the_hash_it_was_computed_from() {
        let (db, anchor_id) = anchor_with_sentinel().await;
        let memory_id: Uuid =
            sqlx::query_scalar("SELECT memory_id FROM symbol_anchors WHERE id = ?1")
                .bind(anchor_id)
                .fetch_one(db.pool())
                .await
                .expect("memory");
        let status = fresh_status(memory_id);
        let row = db
            .anchor_row(anchor_id)
            .await
            .expect("row")
            .expect("anchor exists");
        let mut wrong = row.clone();
        wrong.anchor_hash = "another-hash".to_string();

        assert!(
            !db.write_verdict(&wrong, &status, "now")
                .await
                .expect("write")
        );
        let state: String =
            sqlx::query_scalar("SELECT staleness_state FROM symbol_anchors WHERE id = ?1")
                .bind(anchor_id)
                .fetch_one(db.pool())
                .await
                .expect("state");
        assert_eq!(state, "stale", "a re-anchored row keeps its verdict");

        assert!(db.write_verdict(&row, &status, "now").await.expect("write"));
        let state: String =
            sqlx::query_scalar("SELECT staleness_state FROM symbol_anchors WHERE id = ?1")
                .bind(anchor_id)
                .fetch_one(db.pool())
                .await
                .expect("state");
        assert_eq!(state, "fresh");
    }

    async fn verified_anchored_symbol() -> (tempfile::TempDir, Db, Uuid) {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = b"pub fn run() -> u8 { 1 }\n";
        std::fs::write(dir.path().join("a.rs"), source).expect("write");
        let db = Db::connect_in_memory().await.expect("db");
        db.migrate().await.expect("migrate");
        let root = crate::db::memory_anchors::root_key(dir.path());
        let blob = blake3::hash(source).to_hex().to_string();
        sqlx::query(
            "INSERT INTO symbols
             (id, repo_root, file_path, lang, kind, qualified_name, start_byte, end_byte,
              start_line, end_line, content_hash, signature_hash, body_hash,
              last_seen_commit, removed_at)
             VALUES (1, ?1, 'a.rs', 'rust', 'function', 'run', 0, 1, 1, 1,
                     'content', 'signature', 'body', NULL, NULL)",
        )
        .bind(&root)
        .execute(db.pool())
        .await
        .expect("symbol");
        sqlx::query(
            "INSERT INTO symbol_parse_meta
             (repo_root, file_path, blob_sha, parser_version, parsed_at)
             VALUES (?1, 'a.rs', ?2, ?3, 'now')",
        )
        .bind(&root)
        .bind(blob)
        .bind(crate::anchor::PARSER_VERSION)
        .execute(db.pool())
        .await
        .expect("meta");
        let memory = db
            .save_memory(crate::SaveMemoryInput {
                project_id: None,
                project_name: None,
                kind: crate::MemoryKind::Note,
                title: "run".to_string(),
                content: "run returns one.".to_string(),
                topic_key: None,
            })
            .await
            .expect("memory")
            .id;
        sqlx::query(
            "INSERT INTO symbol_anchors
             (memory_id, symbol_id, anchor_kind, anchor_hash, staleness_state, created_at)
             VALUES (?1, 1, 'body', 'body', 'stale', 'now')",
        )
        .bind(memory)
        .execute(db.pool())
        .await
        .expect("anchor");
        (dir, db, memory)
    }

    #[tokio::test]
    async fn replacing_an_anchor_with_itself_keeps_its_baseline() {
        let (_dir, db, memory_id) = verified_anchored_symbol().await;
        db.replace_symbol_anchor(memory_id, 1, 1, AnchorKind::Body)
            .await
            .expect("replacing a symbol with itself is a no-op");
        let anchor: (String, String) = sqlx::query_as(
            "SELECT anchor_hash, staleness_state FROM symbol_anchors
             WHERE memory_id = ?1 AND symbol_id = 1",
        )
        .bind(memory_id)
        .fetch_one(db.pool())
        .await
        .expect("the baseline survives");
        assert_eq!(anchor, ("body".to_string(), "stale".to_string()));
    }
}
