//! Git anchors: which files a memory is about, and whether they moved on.
//!
//! Anchors are written when a memory is saved (explicit paths or paths found
//! in its text) and read lazily: a search only asks `git` about the handful of
//! commits behind its own top-K candidates, one call per commit.

use crate::anchor::{AnchorKind, AnchorSnapshot, Lang, Policy, SymbolSnapshot, evaluate_staleness};
use crate::db::Db;
use crate::db::symbol_anchors::FileCache;
use crate::error::CoreResult;
use crate::models::AnchorState;
use chrono::{DateTime, Utc};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use uuid::Uuid;

/// Anchors evaluated per query. Past it, the rest count as fresh: a listing
/// must stay fast even when every memory names a file.
const MAX_EVALUATED: usize = 64;
/// More changed paths than this and the commit is treated as "everything
/// moved": the exact list stops being useful.
/// A source file this large is not a checkout file we should read on the
/// search path, so its anchor is never proven fresh.
pub const MAX_ANCHOR_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Files whose state a symbol anchor of that memory already decides.
type SymbolFiles = BTreeSet<(Uuid, String, String)>;

type SymbolStateRow = (
    Uuid,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
);

type MemoryAnchorRow = (
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
);

type StaleAnchorRow = (
    Uuid,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
);

type StaleMap = HashMap<(Uuid, String, String), (String, StaleAnchor)>;

type RefreshedRow<'a> = (
    &'a MemoryAnchor,
    &'a String,
    &'a Option<String>,
    &'static str,
    &'a Option<String>,
);

#[derive(Debug, Clone, sqlx::FromRow)]
struct Anchor {
    memory_id: Uuid,
    repo_root: String,
    file_path: String,
    head: String,
    blob_sha: Option<String>,
    baseline_kind: String,
    origin: String,
}

pub(crate) fn git(root: &Path, args: &[&str]) -> Option<String> {
    git_bytes(root, args).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn git_bytes(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    // Under a Git hook these point at the hook's repository, which would
    // override `-C` and anchor files to the wrong repo.
    for var in crate::git_history::REPO_ENV_VARS {
        command.env_remove(var);
    }
    let output = command.output().ok()?;
    output.status.success().then_some(output.stdout)
}

/// Paths that differ from `commit`, in the index and in the working tree.
/// `None` when Git cannot tell (a rewritten or garbage-collected commit),
/// which counts as stale rather than fresh.
pub(crate) fn changed_paths(root: &Path, commit: &str) -> Option<BTreeSet<String>> {
    let root = root.to_str().and_then(native_root)?;
    // Worktree and index both count: restoring A in the working tree while B
    // stays staged relative to HEAD leaves the worktree diff empty but would
    // still commit B. Compare the index with HEAD, not the saved commit: an
    // advanced HEAD with the saved bytes restored is not a staged change.
    let worktree = git_bytes(
        &root,
        &["diff", "--name-only", "--no-renames", "-z", commit, "--"],
    )?;
    let staged = git_bytes(
        &root,
        &[
            "diff",
            "--cached",
            "--name-only",
            "--no-renames",
            "-z",
            "HEAD",
            "--",
        ],
    )?;
    // Split raw bytes first: lossy decoding would fold an undecodable name
    // into the `\u{FFFD}` name of a different, unchanged file. A stored anchor
    // path is always UTF-8, so an undecodable name cannot match one; encoding
    // it into a key would collide with a file literally named that way.
    // Compare against the commit the anchor saved, never HEAD: restoring the
    // old content must read as unchanged even when HEAD moved on.
    Some(
        worktree
            .split(|byte| *byte == 0)
            .chain(staged.split(|byte| *byte == 0))
            .filter(|path| !path.is_empty())
            .filter_map(|path| std::str::from_utf8(path).ok().map(str::to_string))
            .collect(),
    )
}

/// Paths staged in the index relative to `HEAD`. A refresh must see the same
/// staged change the live check sees, or it records `fresh` bytes that the next
/// status reports stale.
fn staged_paths(root: &Path) -> Option<BTreeSet<String>> {
    let root = root.to_str().and_then(native_root)?;
    let staged = git_bytes(
        &root,
        &[
            "diff",
            "--cached",
            "--name-only",
            "--no-renames",
            "-z",
            "HEAD",
            "--",
        ],
    )?;
    Some(
        staged
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .filter_map(|path| std::str::from_utf8(path).ok().map(str::to_string))
            .collect(),
    )
}

/// Whether the index still has no staged change for the anchored path.
fn staged_clean(anchor: &MemoryAnchor) -> bool {
    native_root(&anchor.repo_root)
        .and_then(|root| staged_paths(&root))
        .is_some_and(|paths| !paths.contains(&anchor.file_path))
}

/// The blob of `file` at `commit`, only when that path names a regular file.
pub(crate) fn commit_blob(root: &Path, commit: &str, file: &str) -> Option<String> {
    let entry = git(
        root,
        &["--literal-pathspecs", "ls-tree", commit, "--", file],
    )?;
    let mut parts = entry.split_whitespace();
    let mode = parts.next()?;
    let kind = parts.next()?;
    let sha = parts.next()?;
    // A symlink's tree entry hashes the link text, not the target the reader
    // hashes: the inferred path falls back to a worktree baseline for it.
    (kind == "blob" && matches!(mode, "100644" | "100755") && !sha.is_empty())
        .then(|| sha.to_string())
}

/// A symlink's tree entry at `commit`: its blob is the link text. Capture can
/// verify the link without reading the checkout, which reports a directory
/// target as a missing file.
///
/// A submodule is a `commit` tree entry (gitlink), not a blob: capture records
/// no baseline for it, and live status reports the directory as orphaned.
/// Comparing the checked-out submodule revision would need a repository walk.
///
fn commit_symlink_blob(root: &Path, commit: &str, file: &str) -> Option<String> {
    let entry = git(
        root,
        &["--literal-pathspecs", "ls-tree", commit, "--", file],
    )?;
    let mut parts = entry.split_whitespace();
    let mode = parts.next()?;
    let kind = parts.next()?;
    let sha = parts.next()?;
    (kind == "blob" && mode == "120000" && !sha.is_empty()).then(|| sha.to_string())
}

/// `HEAD` of the repo that holds `path`, when there is one.
#[must_use]
pub fn head_commit(path: &Path) -> Option<String> {
    let root = repo_root(path)?;
    let sha = git(&root, &["rev-parse", "--verify", "HEAD"])?;
    let sha = sha.trim();
    (!sha.is_empty()).then(|| sha.to_string())
}

/// HEAD only when `path` itself is the checkout Git reports. A nested
/// checkout that lost its `.git` must not borrow the parent's commit.
pub(crate) fn checkout_head(path: &Path) -> Option<String> {
    let root = repo_root(path)?;
    // Compare the discovered root with the stored spelling, not with the path
    // resolved again: a stored checkout replaced by a symlink points at a
    // different repository and must not borrow its HEAD.
    (lexical_root_key(&root) == lexical_root_key(path))
        .then(|| head_commit(&root))
        .flatten()
}

/// The stored identity of a checkout: canonical, without the Windows
/// extended-length prefix, so old and new rows share one key.
#[must_use]
pub fn root_key(path: &Path) -> String {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    format_root_key(&canonical)
}

/// A key that does not follow the path itself: a stored checkout replaced by a
/// symlink keeps its own spelling and stops matching the repository it points
/// at.
fn lexical_root_key(path: &Path) -> String {
    format_root_key(path)
}

fn format_root_key(path: &Path) -> String {
    let text = if let Some(text) = path.to_str() {
        text.to_string()
    } else {
        let mut key = String::from("non-utf8:");
        for byte in path.as_os_str().as_encoded_bytes() {
            let _ = write!(key, "{byte:02x}");
        }
        key
    };
    #[cfg(windows)]
    {
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            format!("//{}", rest.replace('\\', "/"))
        } else {
            text.strip_prefix(r"\\?\")
                .unwrap_or(&text)
                .replace('\\', "/")
        }
    }
    #[cfg(not(windows))]
    {
        text
    }
}

/// The repo root that holds `path`.
#[must_use]
pub fn repo_root(path: &Path) -> Option<PathBuf> {
    let start = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let mut bytes = git_bytes(start, &["rev-parse", "--show-toplevel"])?;
    // Git terminates the path with one LF. A trailing CR is part of the name
    // on Unix, so only Windows drops the CRLF pair.
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
        #[cfg(windows)]
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    }
    if bytes.is_empty() {
        return None;
    }
    #[cfg(unix)]
    let root = {
        use std::os::unix::ffi::OsStringExt as _;
        PathBuf::from(std::ffi::OsString::from_vec(bytes))
    };
    #[cfg(not(unix))]
    let root = PathBuf::from(String::from_utf8(bytes).ok()?);
    // The canonical path is the key every table stores, so a checkout
    // reached through a symlink is still the same repository.
    Some(root.canonicalize().unwrap_or(root))
}

/// `file` as a POSIX path relative to `root`, when it lives inside it.
#[must_use]
pub fn relative_posix(root: &Path, file: &Path) -> Option<String> {
    let canonical_root = root.canonicalize().ok()?;
    // Validate containment through the resolved target, but keep the path the
    // memory used: retargeting a directory symlink must change the anchor.
    let target = file.canonicalize().ok()?;
    if !target.starts_with(&canonical_root) {
        return None;
    }
    let named = file
        .strip_prefix(root)
        .ok()
        // Windows reports the root with a verbatim `\\?\` prefix while the
        // path a user typed does not carry it: compare in one spelling first.
        .or_else(|| file.strip_prefix(same_spelling(root)).ok())
        .filter(|path| {
            !path
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        })
        .map_or_else(
            || {
                target
                    .strip_prefix(&canonical_root)
                    .ok()
                    .map(Path::to_path_buf)
            },
            |path| Some(path.to_path_buf()),
        )?;
    let mut parts = Vec::new();
    for component in named.components() {
        parts.push(component.as_os_str().to_str()?.to_string());
    }
    Some(parts.join("/"))
}

/// `root` written without the Windows verbatim (`\\?\`) prefix, so it can be
/// compared with a path the user typed. Elsewhere it is the root itself.
fn same_spelling(root: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = root.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    root.to_path_buf()
}

/// A symlink's identity is its target path, not the bytes it resolves to.
pub(crate) fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

pub(crate) fn symlink_hash(path: &Path) -> Option<String> {
    let target = std::fs::read_link(path).ok()?;
    Some(
        blake3::hash(target.as_os_str().as_encoded_bytes())
            .to_hex()
            .to_string(),
    )
}

/// Link identity plus the bytes it currently resolves to, so both a retarget
/// and an edit behind the link change the anchor.
pub(crate) fn symlink_baseline(root: &str, file: &str) -> Option<String> {
    let root = native_root(root)?;
    // Read every link component, the target and the index entry twice: a
    // retarget between the reads must not produce a mixed baseline.
    let first_links = path_link_hashes(&root, file)?;
    let first_target = current_blob_path(&root, file)?;
    let first_index = index_entry(&root, file)?;
    let second_links = path_link_hashes(&root, file)?;
    let second_target = current_blob_path(&root, file)?;
    let second_index = index_entry(&root, file)?;
    if first_links != second_links || first_target != second_target || first_index != second_index {
        return None;
    }
    let mut parts = first_links;
    parts.push(first_target);
    // A link attached while staged may never have been committed: compare the
    // index entry saved with it, not whatever HEAD still holds.
    parts.push(format!("index:{}", first_index.trim()));
    Some(parts.join("|"))
}

/// The staged index entry for `file`: a staged symlink keeps its saved entry
/// even when HEAD never had it.
fn index_entry(root: &Path, file: &str) -> Option<String> {
    git(
        root,
        &["--literal-pathspecs", "ls-files", "--stage", "--", file],
    )
}

fn path_component_text(part: &std::ffi::OsStr) -> String {
    if let Some(text) = part.to_str() {
        return text.to_string();
    }
    let mut text = String::from("bytes:");
    for byte in part.as_encoded_bytes() {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

fn dangling_symlink_component(root: &str, file: &str) -> bool {
    let Some(root) = native_root(root) else {
        return true;
    };
    let mut current = root;
    for component in Path::new(file).components() {
        current.push(component);
        if is_symlink(&current) && !current.exists() {
            return true;
        }
    }
    false
}

fn dangling_directory_symlink(root: &str, file: &str) -> bool {
    let components: Vec<_> = Path::new(file).components().collect();
    let mut current = PathBuf::from(root);
    for component in components.iter().take(components.len().saturating_sub(1)) {
        current.push(component);
        if is_symlink(&current) && !current.exists() {
            return true;
        }
    }
    false
}

fn path_link_hashes(root: &Path, file: &str) -> Option<Vec<String>> {
    let mut components: VecDeque<std::ffi::OsString> = Path::new(file)
        .components()
        .map(|component| component.as_os_str().to_os_string())
        .collect();
    let mut current = root.to_path_buf();
    let mut logical = PathBuf::new();
    let mut hashes = Vec::new();
    let mut seen: BTreeSet<(PathBuf, Vec<std::ffi::OsString>)> = BTreeSet::new();
    let mut steps = 0usize;
    while let Some(component) = components.pop_front() {
        steps += 1;
        if steps > 4096 {
            return None;
        }
        if component == std::ffi::OsStr::new(".") {
            continue;
        }
        if component == std::ffi::OsStr::new("..") {
            current.pop();
            logical.pop();
            continue;
        }
        current.push(&component);
        logical.push(&component);
        if !is_symlink(&current) {
            continue;
        }
        // A cycle would otherwise resolve forever. The remaining path is part
        // of the state: revisiting a link with a shorter path is finite.
        let state = (current.clone(), components.iter().cloned().collect());
        if !seen.insert(state) {
            return None;
        }
        let position = logical
            .components()
            .map(|part| path_component_text(part.as_os_str()))
            .collect::<Vec<_>>()
            .join("/");
        hashes.push(format!("{position}:{}", symlink_hash(&current)?));
        let target = std::fs::read_link(&current).ok()?;
        current.pop();
        logical.pop();
        let target = Path::new(&target);
        if target.is_absolute() {
            current = target.to_path_buf();
            logical = target.to_path_buf();
        } else {
            let mut target_components: VecDeque<std::ffi::OsString> = target
                .components()
                .map(|component| component.as_os_str().to_os_string())
                .collect();
            target_components.extend(components);
            components = target_components;
        }
    }
    Some(hashes)
}

pub(crate) fn has_symlink_component(root: &str, file: &str) -> bool {
    native_root(root)
        .is_some_and(|root| path_link_hashes(&root, file).is_some_and(|hashes| !hashes.is_empty()))
}

/// `src/a.rs:42` and `src/a.rs:7:3` name the file.
fn without_line_number(mut token: &str) -> &str {
    while let Some((head, line)) = token.rsplit_once(':')
        && line.chars().all(|c| c.is_ascii_digit() || c == '-')
    {
        token = head;
    }
    token
}

/// Paths a memory names that exist in the repo: whole tokens with a slash and
/// a file extension, capped so one paragraph cannot anchor everything.
#[must_use]
pub fn files_in_text(root: &Path, text: &str, max: usize) -> Vec<String> {
    let mut found = BTreeSet::new();
    for token in text.split(|c: char| {
        c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | '"' | '\'' | '`')
    }) {
        if found.len() >= max {
            break;
        }
        let token = without_line_number(
            token.trim_matches(|c: char| matches!(c, '.' | ':' | '!' | '?' | '*' | '<' | '>')),
        );
        if token.len() < 4 || token.len() > 200 {
            continue;
        }
        let looks_like_path = token.contains('/')
            && token.rsplit_once('.').is_some_and(|(_, ext)| {
                (1..=8).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric())
            });
        if !looks_like_path || token.contains("://") || token.starts_with('/') {
            continue;
        }
        if let Some(relative) = relative_posix(root, &root.join(token))
            && root.join(&relative).is_file()
        {
            found.insert(relative);
        }
    }
    found.into_iter().collect()
}

/// The current blob of one explicit file anchor, read once per query.
enum FileBlob {
    Missing,
    Unreadable,
    Blob {
        raw: Option<String>,
        filtered: Option<String>,
    },
}

/// What the checkout holds for one anchored file.
#[derive(Clone)]
enum DiskFile {
    Missing,
    Unreadable,
    Loaded {
        blake3: String,
        raw: Option<String>,
        raw_attempted: bool,
        filtered: Option<String>,
        filter_attempted: bool,
        bytes: Option<Vec<u8>>,
    },
}

/// Reads an anchored file without leaving the checkout: the canonical path
/// must stay under the canonical root, the entry must be a small regular file,
/// and every caller that needs the bytes uses this same read.
pub enum AnchorFile {
    Missing,
    Unreadable,
    Bytes(Vec<u8>),
}

impl AnchorFile {
    fn bytes(self) -> Option<Vec<u8>> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            Self::Missing | Self::Unreadable => None,
        }
    }
}

#[must_use]
pub fn read_anchor_file(root: &str, file: &str) -> AnchorFile {
    native_root(root).map_or(AnchorFile::Unreadable, |root| {
        read_anchor_file_path(&root, file)
    })
}

#[must_use]
pub fn read_anchor_file_path(root: &Path, file: &str) -> AnchorFile {
    // A checkout replaced by a symlink resolves to another repository: reading
    // through it would attribute that checkout's bytes to this stored root.
    if is_symlink(root) {
        return AnchorFile::Unreadable;
    }
    let joined = root.join(file);
    let Ok(canonical_root) = root.canonicalize() else {
        // A missing or unmounted checkout is unverifiable, not a deleted file.
        return AnchorFile::Unreadable;
    };
    let Ok(candidate) = joined.canonicalize() else {
        return match std::fs::metadata(&joined) {
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                AnchorFile::Missing
            }
            _ => AnchorFile::Unreadable,
        };
    };
    if !candidate.starts_with(&canonical_root) {
        return AnchorFile::Unreadable;
    }
    let metadata = match std::fs::metadata(&candidate) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return AnchorFile::Missing,
        Err(_) => return AnchorFile::Unreadable,
    };
    if !metadata.is_file() {
        // A directory or device replaced the file: confirmed removed, not
        // unreadable.
        return AnchorFile::Missing;
    }
    if metadata.len() > MAX_ANCHOR_FILE_BYTES {
        return AnchorFile::Unreadable;
    }
    let mut bytes = Vec::new();
    match std::fs::File::open(&candidate) {
        Ok(file) => {
            let limit = MAX_ANCHOR_FILE_BYTES + 1;
            if file.take(limit).read_to_end(&mut bytes).is_err() {
                return AnchorFile::Unreadable;
            }
            if bytes.len() as u64 > MAX_ANCHOR_FILE_BYTES {
                return AnchorFile::Unreadable;
            }
            AnchorFile::Bytes(bytes)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => AnchorFile::Missing,
        Err(_) => AnchorFile::Unreadable,
    }
}

/// `git hash-object` over bytes already read: the raw form and the form Git
/// would store for this path (line-ending filters applied), so either a
/// working-tree blob or a committed blob matches.
pub(crate) fn git_blob_hash(root: &Path, bytes: &[u8]) -> Option<String> {
    // Raw bytes only: a Git filter can map different contents to one blob
    // (ident, line-ending conversion), so this is the only form that can
    // prove the source bytes unchanged.
    hash_object(root, &["hash-object", "--stdin"], bytes)
}

/// The blob Git would store for this path, filters applied. Legacy anchors
/// recorded this mode; a match proves the file is clean, not the bytes equal.
pub(crate) fn filtered_blob_hash(root: &Path, file: &str, bytes: &[u8]) -> Option<String> {
    let filtered = format!("--path={file}");
    hash_object(root, &["hash-object", &filtered, "--stdin"], bytes)
}

/// The worktree bytes differ from the committed blob only by line endings.
/// Any other clean filter can change the value, so it keeps a raw baseline.
pub(crate) fn line_ending_blob_matches(root: &Path, file: &str, bytes: &[u8], blob: &str) -> bool {
    let mut lf = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            index += 1;
            continue;
        }
        lf.push(bytes[index]);
        index += 1;
    }
    let content_matches = git_blob_hash(root, &lf).as_deref() == Some(blob) || {
        let mut crlf = Vec::with_capacity(lf.len() + lf.len() / 20);
        for &byte in &lf {
            if byte == b'\n' {
                crlf.push(b'\r');
            }
            crlf.push(byte);
        }
        git_blob_hash(root, &crlf).as_deref() == Some(blob)
    };
    // Content alone is not enough: `-text` or a custom clean filter may keep
    // these line endings, so Git would store a different blob. Only a
    // filtered hash that still equals the commit proves a clean conversion.
    content_matches && filtered_blob_hash(root, file, bytes).as_deref() == Some(blob)
}

fn hash_object(root: &Path, args: &[&str], bytes: &[u8]) -> Option<String> {
    use std::io::Write as _;
    use std::process::Stdio;

    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for var in crate::git_history::REPO_ENV_VARS {
        command.env_remove(var);
    }
    let mut child = command.spawn().ok()?;
    let written = {
        let mut stdin = child.stdin.take()?;
        stdin.write_all(bytes)
    };
    if written.is_err() {
        // Git may exit before reading; reap it instead of leaving a zombie.
        let _ = child.kill();
    }
    let out = child.wait_with_output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A clean oversized file still holds the committed content. The bounded
/// reader cannot hash it, so Git's own worktree comparison supplies the
/// baseline instead of leaving a worktree row with no bytes to check.
/// Whether the index hides worktree edits for this path. `None` when the
/// lookup itself fails, which must not count as clean.
fn git_ignores_worktree(root: &Path, file: &str) -> Option<bool> {
    let flags = git(root, &["--literal-pathspecs", "ls-files", "-v", "--", file])?;
    Some(flags.starts_with('h') || flags.starts_with('s') || flags.starts_with('S'))
}

fn oversized_clean(repo_root: &Path, commit: &str, file: &str) -> bool {
    let oversized = std::fs::metadata(repo_root.join(file))
        .is_ok_and(|meta| meta.is_file() && meta.len() > MAX_ANCHOR_FILE_BYTES);
    // Assume-unchanged and skip-worktree make `git diff` blind to edits.
    if git_ignores_worktree(repo_root, file) != Some(false) {
        return false;
    }
    oversized
        && git(
            repo_root,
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
        .is_some()
}

/// The disk state of the file, read at most once per query. The path must
/// resolve inside the checkout and stay a small regular file, so a moved
/// symlink cannot make a search read an arbitrary file.
fn disk_file(
    root: &str,
    file: &str,
    cache: &mut HashMap<(String, String), DiskFile>,
    need_raw: bool,
    need_filter: bool,
    expected: Option<&str>,
) -> DiskFile {
    let Some(root_path) = native_root(root) else {
        return DiskFile::Unreadable;
    };
    let key = (root.to_string(), file.to_string());
    if let Some(mut entry) = cache.remove(&key) {
        if let DiskFile::Loaded {
            raw,
            raw_attempted,
            filtered,
            filter_attempted,
            bytes: Some(bytes),
            ..
        } = &mut entry
        {
            if need_raw && !*raw_attempted {
                *raw = git_blob_hash(&root_path, bytes);
                *raw_attempted = true;
            }
            if need_filter && !*filter_attempted {
                *filtered = filtered_blob_hash(&root_path, file, bytes);
                *filter_attempted = true;
            }
        }
        cache.insert(key.clone(), entry);
    }
    if let Some(DiskFile::Loaded {
        raw_attempted,
        filter_attempted,
        ..
    }) = cache.get(&key)
        && (need_raw && !raw_attempted || need_filter && !filter_attempted)
    {
        cache.remove(&key);
    }
    cache
        .entry(key)
        .or_insert_with(|| match read_anchor_file_path(&root_path, file) {
            AnchorFile::Missing => DiskFile::Missing,
            AnchorFile::Unreadable => DiskFile::Unreadable,
            AnchorFile::Bytes(bytes) => {
                let raw = need_raw
                    .then(|| git_blob_hash(&root_path, &bytes))
                    .flatten();
                let filter_needed = need_filter && raw.as_deref() != expected;
                DiskFile::Loaded {
                    blake3: blake3::hash(&bytes).to_hex().to_string(),
                    raw,
                    raw_attempted: need_raw,
                    // An unchanged raw hash needs no clean filter.
                    filtered: filter_needed
                        .then(|| filtered_blob_hash(&root_path, file, &bytes))
                        .flatten(),
                    filter_attempted: filter_needed,
                    // Raw-only entries keep their digest; the bytes are only
                    // needed to run a clean filter on a later anchor.
                    bytes: (need_filter && bytes.len() <= 1024 * 1024).then(|| bytes.clone()),
                }
            }
        })
        .clone()
}

/// One anchored symbol and the hashes its index recorded.
struct SymbolCheck<'a> {
    kind: AnchorKind,
    anchor_hash: &'a str,
    body_hash: &'a str,
    signature_hash: &'a str,
    removed: bool,
    root: &'a str,
    file: &'a str,
    qualified_name: &'a str,
    symbol_kind: &'a str,
}

type FileHashes = HashMap<(String, String), DiskFile>;

/// Symbols parsed from a changed file, once per search and file revision.
type SymbolParses =
    HashMap<(String, String, String), Option<Vec<(String, String, String, String)>>>;

/// Declarations the current batch can ask for, per file.
type SymbolRequests = HashMap<(String, String), BTreeSet<(String, String)>>;

/// The verdict for one anchored symbol: the recorded hashes first, then the
/// file on disk when the index no longer describes it.
fn symbol_state(
    check: &SymbolCheck<'_>,
    indexed: &HashMap<(String, String), (String, String)>,
    hashes: &mut FileHashes,
    parses: &mut SymbolParses,
    requests: &SymbolRequests,
) -> AnchorState {
    let verdict = evaluate_staleness(
        &AnchorSnapshot {
            kind: check.kind,
            hash: check.anchor_hash.to_string(),
        },
        Some(&SymbolSnapshot {
            body_hash: check.body_hash.to_string(),
            signature_hash: check.signature_hash.to_string(),
            content_hash: String::new(),
            file_exists: !check.removed,
            removed: check.removed,
        }),
        &Policy {
            anchor_kind: check.kind,
        },
    );
    let cached = match verdict {
        crate::anchor::StalenessVerdict::Fresh => AnchorState::Fresh,
        crate::anchor::StalenessVerdict::Stale(_) => AnchorState::Stale,
        crate::anchor::StalenessVerdict::Orphaned(_) => AnchorState::Orphaned,
    };
    if check.root.is_empty() {
        // An unknown root belongs to no repository: never fresh.
        return AnchorState::Stale;
    }
    match disk_file(check.root, check.file, hashes, false, false, None) {
        // A deleted file is orphaned, not merely stale.
        DiskFile::Missing => AnchorState::Orphaned,
        // Unreadable is unverifiable: never fresh, never orphaned.
        DiskFile::Unreadable => AnchorState::Stale,
        DiskFile::Loaded { blake3: hash, .. } => {
            let key = (check.root.to_string(), check.file.to_string());
            if indexed.get(&key).is_some_and(|(blob, version)| {
                blob == &hash && version == crate::anchor::PARSER_VERSION
            }) {
                // The index describes the file on disk: its verdict stands.
                cached
            } else {
                live_symbol_state(
                    &LiveRef {
                        root: check.root,
                        file: check.file,
                        qualified_name: check.qualified_name,
                        symbol_kind: check.symbol_kind,
                        policy: check.kind,
                        anchor_hash: check.anchor_hash,
                        expected_hash: &hash,
                    },
                    parses,
                    requests,
                )
            }
        }
    }
}

/// The verdict for a symbol whose file changed after the last index: parse the
/// file on disk and compare the symbol's own hashes, so a comment or a
/// reformat elsewhere in the file does not stale it. Never writes the index.
struct LiveRef<'a> {
    root: &'a str,
    file: &'a str,
    qualified_name: &'a str,
    symbol_kind: &'a str,
    policy: AnchorKind,
    anchor_hash: &'a str,
    expected_hash: &'a str,
}

fn live_symbol_state(
    live: &LiveRef<'_>,
    parses: &mut SymbolParses,
    requests: &SymbolRequests,
) -> AnchorState {
    let LiveRef {
        root,
        file,
        qualified_name,
        symbol_kind,
        policy,
        anchor_hash,
        expected_hash,
    } = live;
    let requested = requests.get(&(root.to_string(), file.to_string()));
    let cached = parses
        .entry((
            root.to_string(),
            file.to_string(),
            expected_hash.to_string(),
        ))
        .or_insert_with(|| parse_symbols(root, file, expected_hash, requested));
    let Some(symbols) = cached else {
        return AnchorState::Stale;
    };
    // The index keeps the last duplicate (getter/setter share a name), so the
    // live check must look at the same declaration.
    let Some(symbol) = symbols
        .iter()
        .rev()
        .find(|(qualified, kind, _, _)| qualified == qualified_name && kind == symbol_kind)
    else {
        return AnchorState::Orphaned;
    };
    let verdict = evaluate_staleness(
        &AnchorSnapshot {
            kind: *policy,
            hash: (*anchor_hash).to_string(),
        },
        Some(&SymbolSnapshot {
            body_hash: symbol.2.clone(),
            signature_hash: symbol.3.clone(),
            content_hash: String::new(),
            file_exists: true,
            removed: false,
        }),
        &Policy {
            anchor_kind: *policy,
        },
    );
    match verdict {
        crate::anchor::StalenessVerdict::Fresh => AnchorState::Fresh,
        crate::anchor::StalenessVerdict::Stale(_) => AnchorState::Stale,
        crate::anchor::StalenessVerdict::Orphaned(_) => AnchorState::Orphaned,
    }
}

/// Parses one anchored file from a single bounded read; `None` when it cannot
/// be read, decoded or parsed.
fn parse_symbols(
    root: &str,
    file: &str,
    expected_hash: &str,
    requested: Option<&BTreeSet<(String, String)>>,
) -> Option<Vec<(String, String, String, String)>> {
    let lang = Lang::from_path(Path::new(file))?;
    let AnchorFile::Bytes(bytes) = read_anchor_file(root, file) else {
        return None;
    };
    // Hash and parse the same bytes: a file restored between the two verdicts
    // must not mix revisions.
    if blake3::hash(&bytes).to_hex().to_string() != expected_hash {
        return None;
    }
    let source = crate::anchor::decode_source(file, &bytes)?;
    let (symbols, broken) = crate::anchor::parse_file_checked(file, &source, lang).ok()?;
    if broken {
        return None;
    }
    Some(
        symbols
            .into_iter()
            .filter(|symbol| {
                requested.is_none_or(|wanted| {
                    wanted.contains(&(symbol.qualified_name.clone(), symbol.kind.clone()))
                })
            })
            .map(|symbol| {
                (
                    symbol.qualified_name,
                    symbol.kind,
                    symbol.body_hash,
                    symbol.signature_hash,
                )
            })
            .collect(),
    )
}

/// Whether a file anchor needs a checkout-wide diff.
fn needs_diff(blob: Option<&str>, baseline: &str) -> bool {
    blob.is_none() || !matches!(baseline, "worktree" | "symlink")
}

/// Whether the index holds a symlink change relative to HEAD. The worktree
/// diff cannot answer this: an anchor saved after an unstaged retarget already
/// records the new link while HEAD still has the old one, so only the staged
/// diff means the next commit would change it.
fn symlink_index_changed(root: &str, file: &str) -> bool {
    let Some(root) = native_root(root) else {
        return true;
    };
    git(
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
    .is_none()
}

/// Whether the live baseline equals the saved one. Baselines saved before the
/// index entry was recorded lack that field: fall back to the staged check
/// those anchors used to rely on.
fn symlink_baseline_matches(anchor: &Anchor, current: &str) -> bool {
    let Some(saved) = anchor.blob_sha.as_deref() else {
        return false;
    };
    if saved.contains("|index:") {
        return current == saved;
    }
    current
        .rsplit_once("|index:")
        .is_some_and(|(legacy, _)| legacy == saved)
        && !symlink_index_changed(&anchor.repo_root, &anchor.file_path)
}

/// Whether the saved commit's path differs in the worktree or the index.
fn changed_since(
    anchor: &Anchor,
    changed: &HashMap<(String, String), Option<BTreeSet<String>>>,
) -> bool {
    match changed.get(&(anchor.repo_root.clone(), anchor.head.clone())) {
        Some(Some(paths)) => paths.contains(&anchor.file_path),
        // A failed diff cannot prove the path unchanged.
        Some(None) => true,
        None => false,
    }
}

/// Whether the saved commit knows this path at all.
fn commit_contains(root: &str, commit: &str, file: &str) -> bool {
    git(
        Path::new(root),
        &["cat-file", "-e", &format!("{commit}:{file}")],
    )
    .is_some()
}

/// Whether the saved commit records a symlink at this path.
fn commit_is_symlink(root: &str, commit: &str, file: &str) -> bool {
    let Some(root) = native_root(root) else {
        return false;
    };
    git(
        &root,
        &["--literal-pathspecs", "ls-tree", commit, "--", file],
    )
    .and_then(|entry| entry.split_whitespace().next().map(str::to_string))
    .is_some_and(|mode| mode == "120000")
}

/// Decode a stored checkout key back to a native path.
/// Decode a stored checkout key back to a native path.
#[must_use]
pub fn native_root(key: &str) -> Option<PathBuf> {
    let Some(hex) = key.strip_prefix("non-utf8:") else {
        return Some(PathBuf::from(key));
    };
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        let bytes: Option<Vec<u8>> = (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(hex.get(index..index + 2)?, 16).ok())
            .collect();
        Some(PathBuf::from(std::ffi::OsString::from_vec(bytes?)))
    }
    #[cfg(not(unix))]
    {
        let _ = hex;
        None
    }
}

/// The Git blob of the link text an old writer saved.
fn legacy_symlink_blob(root: &str, path: &Path) -> Option<String> {
    let target = std::fs::read_link(path).ok()?;
    git_blob_hash(&native_root(root)?, target.as_os_str().as_encoded_bytes())
}

/// The file bytes from this request's cache, or one bounded disk read.
fn current_file_blob(
    anchor: &Anchor,
    need_filter: bool,
    blobs: &mut HashMap<(String, String), DiskFile>,
    cached: Option<&[u8]>,
    expected: Option<&str>,
) -> FileBlob {
    let Some(root_path) = native_root(&anchor.repo_root) else {
        return FileBlob::Unreadable;
    };
    if let Some(bytes) = cached {
        let raw = git_blob_hash(&root_path, bytes);
        let filter_needed = need_filter && raw.as_deref() != expected;
        let filtered = filter_needed
            .then(|| filtered_blob_hash(&root_path, &anchor.file_path, bytes))
            .flatten();
        blobs.insert(
            (anchor.repo_root.clone(), anchor.file_path.clone()),
            DiskFile::Loaded {
                blake3: blake3::hash(bytes).to_hex().to_string(),
                raw: raw.clone(),
                raw_attempted: true,
                filtered: filtered.clone(),
                filter_attempted: filter_needed,
                bytes: Some(bytes.to_vec()),
            },
        );
        return FileBlob::Blob { raw, filtered };
    }
    match disk_file(
        &anchor.repo_root,
        &anchor.file_path,
        blobs,
        true,
        need_filter,
        expected,
    ) {
        DiskFile::Missing => FileBlob::Missing,
        DiskFile::Unreadable => FileBlob::Unreadable,
        DiskFile::Loaded { raw, filtered, .. } => FileBlob::Blob { raw, filtered },
    }
}

/// Whether an unreadable (oversized) file still matches the anchor's commit
/// without loading its bytes.
fn unreadable_matches_commit(
    anchor: &Anchor,
    root: &Path,
    blob: &str,
    changed: &HashMap<(String, String), Option<BTreeSet<String>>>,
) -> bool {
    let unchanged = matches!(
        changed.get(&(anchor.repo_root.clone(), anchor.head.clone())),
        Some(Some(paths)) if !paths.contains(&anchor.file_path)
    );
    anchor.baseline_kind == "commit"
        && unchanged
        && git_ignores_worktree(root, &anchor.file_path) == Some(false)
        && commit_blob(root, &anchor.head, &anchor.file_path).as_deref() == Some(blob)
}

/// The verdict for one explicit file anchor, from its recorded baseline.
#[allow(clippy::too_many_lines)] // one branch per anchor baseline and verdict.
fn file_anchor_state(
    anchor: &Anchor,
    changed: &HashMap<(String, String), Option<BTreeSet<String>>>,
    blobs: &mut HashMap<(String, String), DiskFile>,
    cached: Option<&[u8]>,
    precomputed: Option<FileBlob>,
) -> AnchorState {
    if anchor.baseline_kind == "symlink" {
        let Some(root_path) = native_root(&anchor.repo_root) else {
            return AnchorState::Stale;
        };
        let path = root_path.join(&anchor.file_path);
        return match std::fs::metadata(&path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if dangling_directory_symlink(&anchor.repo_root, &anchor.file_path) {
                    AnchorState::Stale
                } else {
                    AnchorState::Orphaned
                }
            }
            Err(_) => AnchorState::Stale,
            Ok(_) => {
                if !path.exists() {
                    return AnchorState::Orphaned;
                }
                if symlink_baseline(&anchor.repo_root, &anchor.file_path)
                    .is_some_and(|current| symlink_baseline_matches(anchor, &current))
                {
                    AnchorState::Fresh
                } else {
                    AnchorState::Stale
                }
            }
        };
    }
    let Some(root_path) = native_root(&anchor.repo_root) else {
        return AnchorState::Stale;
    };
    let path = root_path.join(&anchor.file_path);
    if anchor.baseline_kind == "commit"
        && is_symlink(&path)
        && commit_is_symlink(&anchor.repo_root, &anchor.head, &anchor.file_path)
    {
        // The link still matches but its target is gone: the file is not there.
        if !path.exists() {
            return AnchorState::Orphaned;
        }
        if let (Some(blob), Some(link_blob)) = (
            &anchor.blob_sha,
            legacy_symlink_blob(&anchor.repo_root, &path),
        ) {
            return if &link_blob == blob
                && !symlink_index_changed(&anchor.repo_root, &anchor.file_path)
            {
                AnchorState::Fresh
            } else {
                AnchorState::Stale
            };
        }
    }
    let need_filter = anchor.blob_sha.is_some() && anchor.baseline_kind != "worktree";
    let current = precomputed.unwrap_or_else(|| {
        current_file_blob(
            anchor,
            need_filter,
            blobs,
            cached,
            anchor.blob_sha.as_deref(),
        )
    });
    let current = &current;
    if let Some(blob) = &anchor.blob_sha {
        let mode_changed = anchor.baseline_kind != "worktree" && changed_since(anchor, changed);
        return match current {
            FileBlob::Missing => AnchorState::Orphaned,
            FileBlob::Unreadable => {
                // Oversized bytes cannot be compared here. Git can still prove
                // the path holds the anchored commit's blob without loading it.
                if unreadable_matches_commit(anchor, &root_path, blob, changed) {
                    AnchorState::Fresh
                } else {
                    AnchorState::Stale
                }
            }
            FileBlob::Blob { raw, filtered } => {
                let matches = raw.as_ref() == Some(blob)
                    || (anchor.baseline_kind != "worktree" && filtered.as_ref() == Some(blob));
                if matches && !mode_changed {
                    AnchorState::Fresh
                } else {
                    AnchorState::Stale
                }
            }
        };
    }
    match current {
        FileBlob::Missing => AnchorState::Orphaned,
        FileBlob::Unreadable => AnchorState::Stale,
        FileBlob::Blob { .. } => {
            match changed.get(&(anchor.repo_root.clone(), anchor.head.clone())) {
                Some(Some(paths)) if paths.contains(&anchor.file_path) => AnchorState::Stale,
                // An untracked file was never in the saved commit; an empty
                // diff cannot prove it fresh.
                Some(Some(_))
                    if commit_contains(&anchor.repo_root, &anchor.head, &anchor.file_path) =>
                {
                    AnchorState::Fresh
                }
                // A failed diff proves nothing.
                _ => AnchorState::Stale,
            }
        }
    }
}

/// A checkout must resolve to itself before its paths can count as deleted:
/// an empty mount point looks like a directory but has no `.git`.
fn checkout_verified(repo_root: &str) -> bool {
    native_root(repo_root)
        .and_then(|path| checkout_head(&path))
        .is_some()
}

/// A checkout whose symbols may be refreshed: a verified Git checkout, or a
/// plain workspace that never stored a commit. A checkout that once stored one
/// but lost its Git directory is not trusted.
async fn refresh_root_allowed(
    tx: &mut sqlx::SqliteConnection,
    repo_root: &str,
) -> CoreResult<bool> {
    let Some(path) = native_root(repo_root) else {
        return Ok(false);
    };
    if !path.is_dir() {
        return Ok(false);
    }
    if checkout_verified(repo_root) {
        return Ok(true);
    }
    let stored: Option<String> = sqlx::query_scalar(
        "SELECT blob_sha FROM symbol_parse_meta WHERE repo_root = ?1 AND file_path = ''",
    )
    .bind(repo_root)
    .fetch_optional(&mut *tx)
    .await?;
    // A plain workspace that became a symlink resolves to another directory:
    // refreshing through it would copy that workspace's index into this key.
    Ok(stored.is_none() && !path.join(".git").exists() && root_key(&path) == repo_root)
}

/// What a refresh may do with one file anchor.
enum AnchorCheck {
    Refresh {
        commit: String,
        blob: Option<String>,
        baseline: &'static str,
        digest: Option<String>,
    },
    /// The path is confirmed absent.
    Missing,
    /// Existence could not be checked (permission, I/O): keep the row.
    Inconclusive,
}

/// The refresh check for a tracked symlink, or `None` when a regular file has
/// replaced it and the regular-file path should decide.
fn symlink_check(anchor: &MemoryAnchor, head: Option<String>) -> AnchorCheck {
    let path = Path::new(&anchor.repo_root).join(&anchor.file_path);
    if dangling_symlink_component(&anchor.repo_root, &anchor.file_path)
        || (is_symlink(&path) && !path.exists())
    {
        // A link remains; only its target is unavailable.
        return AnchorCheck::Inconclusive;
    }
    match std::fs::metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => AnchorCheck::Missing,
        Err(_) => AnchorCheck::Inconclusive,
        Ok(_) => match (head, symlink_baseline(&anchor.repo_root, &anchor.file_path)) {
            (Some(commit), Some(baseline)) => AnchorCheck::Refresh {
                commit,
                blob: Some(baseline.clone()),
                baseline: "symlink",
                digest: Some(baseline),
            },
            _ => AnchorCheck::Inconclusive,
        },
    }
}

/// Checks every file anchor against the checkout, keeping the commit and blob
/// of the ones that can be refreshed.
#[allow(clippy::too_many_lines)] // one branch per anchor kind and baseline.
fn refreshable_anchors(anchors: &[MemoryAnchor]) -> Vec<(&MemoryAnchor, AnchorCheck)> {
    let mut checks = Vec::new();
    // Read each checkout's HEAD once: a commit landing mid-loop must not give
    // rows from one checkout different baselines.
    let mut heads: HashMap<String, Option<String>> = HashMap::new();
    for anchor in anchors {
        heads.entry(anchor.repo_root.clone()).or_insert_with(|| {
            native_root(&anchor.repo_root).and_then(|path| checkout_head(&path))
        });
    }
    // One staged listing per checkout, matching the live status check.
    let mut staged: HashMap<String, Option<BTreeSet<String>>> = HashMap::new();
    for anchor in anchors {
        let Some(root) = native_root(&anchor.repo_root) else {
            checks.push((anchor, AnchorCheck::Inconclusive));
            continue;
        };
        if !root.is_dir() {
            checks.push((anchor, AnchorCheck::Inconclusive));
            continue;
        }
        let head = heads.get(&anchor.repo_root).cloned().flatten();
        if has_symlink_component(&anchor.repo_root, &anchor.file_path) {
            checks.push((anchor, symlink_check(anchor, head.clone())));
            continue;
        }
        let check = match read_anchor_file(&anchor.repo_root, &anchor.file_path) {
            AnchorFile::Missing => {
                if checkout_verified(&anchor.repo_root) {
                    AnchorCheck::Missing
                } else {
                    AnchorCheck::Inconclusive
                }
            }
            AnchorFile::Unreadable => {
                // A worktree baseline needs the bytes; never swap it for HEAD.
                if anchor.baseline_kind == "worktree" {
                    checks.push((anchor, AnchorCheck::Inconclusive));
                    continue;
                }
                // Only a truly oversized file may fall back to Git; an
                // outside symlink or I/O error is not a verified baseline.
                let oversized = std::fs::metadata(root.join(&anchor.file_path)).is_ok_and(|meta| {
                    meta.is_file() && meta.len() > crate::db::memory_anchors::MAX_ANCHOR_FILE_BYTES
                });
                if !oversized {
                    checks.push((anchor, AnchorCheck::Inconclusive));
                    continue;
                }
                if git_ignores_worktree(&root, &anchor.file_path) != Some(false) {
                    checks.push((anchor, AnchorCheck::Inconclusive));
                    continue;
                }
                match head.clone() {
                    Some(commit) => {
                        let blob = commit_blob(&root, &commit, &anchor.file_path);
                        // The live check can only use Git for an oversized
                        // file; do not reset the baseline to a commit the
                        // worktree does not currently match.
                        let clean = changed_paths(&root, &commit)
                            .is_some_and(|paths| !paths.contains(&anchor.file_path));
                        match (blob, clean) {
                            (Some(blob), true) => AnchorCheck::Refresh {
                                commit,
                                blob: Some(blob),
                                baseline: "commit",
                                digest: None,
                            },
                            _ => AnchorCheck::Inconclusive,
                        }
                    }
                    _ => AnchorCheck::Inconclusive,
                }
            }
            AnchorFile::Bytes(bytes) => {
                let Some(commit) = head.clone() else {
                    // A checkout without HEAD cannot prove a baseline.
                    checks.push((anchor, AnchorCheck::Inconclusive));
                    continue;
                };
                let raw = git_blob_hash(&root, &bytes);
                let committed = commit_blob(&root, &commit, &anchor.file_path);
                // Keep the anchor's baseline mode: a working-tree anchor stays
                // on raw bytes even when the file has uncommitted edits.
                let baseline = if anchor.baseline_kind == "worktree" {
                    "worktree"
                } else {
                    "commit"
                };
                if baseline == "worktree" && raw.is_none() {
                    checks.push((anchor, AnchorCheck::Inconclusive));
                    continue;
                }
                if baseline == "commit"
                    && let Some(blob) = &committed
                    && !(raw.as_deref() == Some(blob.as_str())
                        || line_ending_blob_matches(&root, &anchor.file_path, &bytes, blob))
                {
                    // The worktree differs from the chosen commit: recording
                    // the HEAD blob would count the row fresh while the live
                    // check still sees a dirty file.
                    checks.push((anchor, AnchorCheck::Inconclusive));
                    continue;
                }
                if baseline == "commit" {
                    // Staged bytes count as a change even when the worktree
                    // was restored to the committed content.
                    let clean = staged
                        .entry(anchor.repo_root.clone())
                        .or_insert_with(|| staged_paths(&root))
                        .as_ref()
                        .is_some_and(|paths| !paths.contains(&anchor.file_path));
                    if !clean {
                        checks.push((anchor, AnchorCheck::Inconclusive));
                        continue;
                    }
                }
                let (blob, baseline) = if baseline == "worktree" {
                    (raw, "worktree")
                } else if let Some(committed) = committed {
                    (Some(committed), "commit")
                } else if let Some(raw) = raw {
                    // A commit-backed anchor that lost its blob must not keep
                    // claiming a commit baseline for raw bytes.
                    (Some(raw), "worktree")
                } else {
                    // Neither hash is available: keep the old baseline.
                    checks.push((anchor, AnchorCheck::Inconclusive));
                    continue;
                };
                AnchorCheck::Refresh {
                    commit,
                    blob,
                    baseline,
                    digest: Some(blake3::hash(&bytes).to_hex().to_string()),
                }
            }
        };
        checks.push((anchor, check));
    }
    checks
}

/// The current digest a replacement would record for a file anchor.
fn replacement_digest(anchor: &MemoryAnchor, baseline: &str) -> Option<String> {
    if baseline == "symlink" {
        symlink_baseline(&anchor.repo_root, &anchor.file_path)
    } else {
        read_anchor_file(&anchor.repo_root, &anchor.file_path)
            .bytes()
            .map(|bytes| blake3::hash(&bytes).to_hex().to_string())
    }
}

/// Demotes a worktree replacement whose file changed after the observation,
/// so a refresh keeps the stored attachment instead of half-deleting it.
fn validated_checks(anchors: &[MemoryAnchor]) -> Vec<(&MemoryAnchor, AnchorCheck)> {
    refreshable_anchors(anchors)
        .into_iter()
        .map(|(anchor, check)| {
            let keep = match &check {
                AnchorCheck::Refresh {
                    baseline, digest, ..
                } => {
                    !matches!(*baseline, "worktree" | "symlink")
                        || digest.as_deref().is_none_or(|expected| {
                            replacement_digest(anchor, baseline).as_deref() == Some(expected)
                        })
                }
                AnchorCheck::Missing | AnchorCheck::Inconclusive => true,
            };
            (
                anchor,
                if keep {
                    check
                } else {
                    AnchorCheck::Inconclusive
                },
            )
        })
        .collect()
}

async fn restore_refreshed(
    tx: &mut sqlx::SqliteConnection,
    memory_id: Uuid,
    anchor: &MemoryAnchor,
    now: DateTime<Utc>,
) -> CoreResult<()> {
    sqlx::query(
        "INSERT INTO memory_anchors
           (memory_id, repo_root, file_path, anchor_commit, blob_sha,
            baseline_kind, origin, staleness_state, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(memory_id, repo_root, file_path) DO NOTHING",
    )
    .bind(memory_id)
    .bind(&anchor.repo_root)
    .bind(&anchor.file_path)
    .bind(&anchor.anchor_commit)
    .bind(&anchor.blob_sha)
    .bind(&anchor.baseline_kind)
    .bind(&anchor.origin)
    .bind(anchor.state.as_str())
    .bind(now)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Inserts the refreshed file rows that `deleted` still covered. Returns how
/// many rows were stored.
async fn insert_refreshed(
    tx: &mut sqlx::SqliteConnection,
    memory_id: Uuid,
    refreshed: &[RefreshedRow<'_>],
    deleted: &BTreeSet<(String, String)>,
    now: DateTime<Utc>,
) -> CoreResult<(usize, BTreeSet<(String, String)>)> {
    let mut inserted = 0usize;
    let mut advanced = BTreeSet::new();
    for (anchor, commit, blob, baseline, digest) in refreshed {
        if !deleted.contains(&(anchor.repo_root.clone(), anchor.file_path.clone())) {
            continue;
        }
        // The worktree baseline and the symbol baseline come from the same
        // observation; if the file changed since, put the old attachment back
        // instead of leaving the deletion committed.
        if matches!(*baseline, "worktree" | "symlink")
            && let Some(expected) = digest
            && replacement_digest(anchor, baseline).as_deref() != Some(expected.as_str())
        {
            restore_refreshed(tx, memory_id, anchor, now).await?;
            continue;
        }
        if *baseline == "commit" {
            // The observation predates the write lock: a staged edit that
            // appeared since makes the live verdict reject this baseline.
            let readable = digest.is_none()
                || native_root(&anchor.repo_root).is_some_and(|root| {
                    matches!(
                        read_anchor_file_path(&root, &anchor.file_path),
                        AnchorFile::Bytes(_)
                    )
                });
            if !staged_clean(anchor) || !readable {
                restore_refreshed(tx, memory_id, anchor, now).await?;
                continue;
            }
        }
        let blob = (*blob).clone();
        sqlx::query(
            "INSERT INTO memory_anchors
               (memory_id, repo_root, file_path, anchor_commit, blob_sha, baseline_kind,
                origin, staleness_state, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'fresh', ?8)",
        )
        .bind(memory_id)
        .bind(&anchor.repo_root)
        .bind(&anchor.file_path)
        .bind(commit)
        .bind(&blob)
        .bind(baseline)
        .bind(&anchor.origin)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        inserted += 1;
        advanced.insert((anchor.repo_root.clone(), anchor.file_path.clone()));
    }
    Ok((inserted, advanced))
}

/// Deletes exactly the rows this refresh read and will reinsert or drop.
async fn delete_refreshed_rows(
    tx: &mut sqlx::SqliteConnection,
    memory_id: Uuid,
    checks: &[(&MemoryAnchor, AnchorCheck)],
    refreshed: &BTreeSet<(String, String)>,
) -> CoreResult<BTreeSet<(String, String)>> {
    let mut deleted = BTreeSet::new();
    for (anchor, check) in checks {
        if matches!(check, AnchorCheck::Inconclusive) {
            continue;
        }
        if matches!(check, AnchorCheck::Refresh { .. })
            && !refreshed.contains(&(anchor.repo_root.clone(), anchor.file_path.clone()))
        {
            // The digest filter dropped this replacement: deleting the row
            // would commit the loss without storing anything in its place.
            continue;
        }
        if let AnchorCheck::Refresh {
            baseline, digest, ..
        } = check
            && matches!(*baseline, "worktree" | "symlink")
            && let Some(expected) = digest
            && replacement_digest(anchor, baseline).as_deref() != Some(expected.as_str())
        {
            // The file changed since the snapshot: keep the original row.
            continue;
        }
        if matches!(check, AnchorCheck::Missing)
            && (!checkout_verified(&anchor.repo_root)
                || !matches!(
                    read_anchor_file(&anchor.repo_root, &anchor.file_path),
                    AnchorFile::Missing
                ))
        {
            // The checkout vanished or the file returned: keep the row.
            continue;
        }
        if matches!(
            check,
            AnchorCheck::Refresh {
                baseline: "commit",
                ..
            }
        ) && !staged_clean(anchor)
        {
            // A staged edit appeared after the snapshot: keep the old row.
            continue;
        }
        if matches!(
            check,
            AnchorCheck::Refresh {
                baseline: "worktree",
                ..
            }
        ) && read_anchor_file(&anchor.repo_root, &anchor.file_path)
            .bytes()
            .and_then(|bytes| {
                crate::db::memory_anchors::native_root(&anchor.repo_root)
                    .and_then(|root| git_blob_hash(&root, &bytes))
            })
            .is_none()
        {
            // The replacement hash is unavailable: keep the old baseline.
            continue;
        }
        let removed = sqlx::query(
            "DELETE FROM memory_anchors
             WHERE memory_id = ?1 AND repo_root = ?2 AND file_path = ?3
               AND anchor_commit = ?4 AND blob_sha IS ?5
               AND baseline_kind = ?6 AND origin = ?7",
        )
        .bind(memory_id)
        .bind(&anchor.repo_root)
        .bind(&anchor.file_path)
        .bind(&anchor.anchor_commit)
        .bind(&anchor.blob_sha)
        .bind(&anchor.baseline_kind)
        .bind(&anchor.origin)
        .execute(&mut *tx)
        .await?;
        if removed.rows_affected() > 0 {
            deleted.insert((anchor.repo_root.clone(), anchor.file_path.clone()));
        }
    }
    Ok(deleted)
}

/// Whether every refreshed file anchor is the same file as a live symbol
/// anchor, whose verdict suppresses it.
async fn only_suppressed(
    tx: &mut sqlx::SqliteConnection,
    memory_id: Uuid,
    refreshed: &[RefreshedRow<'_>],
    advanced: &BTreeSet<(String, String)>,
) -> CoreResult<bool> {
    let symbol_files: BTreeSet<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT s.repo_root, s.file_path
         FROM symbol_anchors a JOIN symbols s ON s.id = a.symbol_id
         WHERE a.memory_id = ?1 AND s.removed_at IS NULL",
    )
    .bind(memory_id)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    Ok(advanced.iter().all(|key| {
        symbol_files.contains(key)
            && refreshed.iter().any(|(anchor, _, _, _, _)| {
                anchor.origin == "backfill"
                    && anchor.repo_root == key.0
                    && anchor.file_path == key.1
            })
    }))
}

impl Db {
    /// Records the files a memory is anchored to, and the commit it saw.
    /// Replaces the previous anchors of that memory.
    ///
    /// # Errors
    ///
    /// Returns an error if the anchors cannot be stored.
    pub async fn set_memory_anchors(
        &self,
        memory_id: Uuid,
        repo_root: &Path,
        files: &[String],
        commit: &str,
    ) -> CoreResult<()> {
        self.set_memory_anchors_with_origin(memory_id, repo_root, files, commit, "inferred")
            .await
    }

    /// Anchors a Git-captured memory to the commit's blobs, not the current
    /// worktree. The checkout may already be ahead of the captured commit.
    ///
    /// # Errors
    ///
    /// Returns an error if the anchors cannot be stored.
    pub async fn set_memory_anchors_at_commit(
        &self,
        memory_id: Uuid,
        repo_root: &Path,
        files: &[String],
        commit: &str,
    ) -> CoreResult<()> {
        self.set_memory_anchors_with_origin(memory_id, repo_root, files, commit, "explicit")
            .await
    }

    async fn set_memory_anchors_with_origin(
        &self,
        memory_id: Uuid,
        repo_root: &Path,
        files: &[String],
        commit: &str,
        origin: &str,
    ) -> CoreResult<()> {
        let now = Utc::now();
        let root = root_key(repo_root);
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM memory_anchors WHERE memory_id = ?1")
            .bind(memory_id)
            .execute(&mut *tx)
            .await?;
        for file in files {
            // A committed blob is enough; reading the file under the write
            // lock is only needed when HEAD has no blob for it.
            let (blob, baseline) = if origin == "explicit" {
                // Git capture derives its baseline only from the captured
                // commit: a path absent there, including a deleted symlink,
                // must never take the current worktree bytes. A symlink's
                // entry hashes its link text, which status compares.
                (
                    commit_blob(repo_root, commit, file)
                        .or_else(|| commit_symlink_blob(repo_root, commit, file)),
                    "commit",
                )
            } else if has_symlink_component(&root, file) {
                // Both the link target and the bytes behind it matter.
                (symlink_baseline(&root, file), "symlink")
            } else if let Some(blob) = commit_blob(repo_root, commit, file) {
                if origin == "inferred" {
                    let current = read_anchor_file_path(repo_root, file).bytes();
                    let raw = current
                        .as_deref()
                        .and_then(|bytes| git_blob_hash(repo_root, bytes));
                    // A clean-filter match proves the file is clean, not that
                    // the bytes are the committed ones: `ident` and other
                    // filters can rewrite content. Only line endings are a
                    // verified conversion.
                    let clean = raw.as_deref() == Some(blob.as_str())
                        || current.as_deref().is_some_and(|bytes| {
                            line_ending_blob_matches(repo_root, file, bytes, &blob)
                        })
                        || (current.is_none() && oversized_clean(repo_root, commit, file));
                    if clean {
                        (Some(blob), "commit")
                    } else {
                        // A worktree baseline records bytes only: a later
                        // chmod is invisible until the executable bit is
                        // stored and compared with the baseline.
                        (raw, "worktree")
                    }
                } else {
                    (Some(blob), "commit")
                }
            } else {
                let root_text = root_key(repo_root);
                match read_anchor_file(&root_text, file)
                    .bytes()
                    .and_then(|bytes| git_blob_hash(repo_root, &bytes))
                {
                    Some(blob) => (Some(blob), "worktree"),
                    None => (None, "commit"),
                }
            };
            sqlx::query(
                "INSERT INTO memory_anchors
                   (memory_id, repo_root, file_path, anchor_commit, blob_sha, baseline_kind,
                    origin, staleness_state, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'fresh', ?8)
                 ON CONFLICT(memory_id, repo_root, file_path) DO UPDATE SET
                   anchor_commit = excluded.anchor_commit,
                   blob_sha = excluded.blob_sha,
                   baseline_kind = excluded.baseline_kind,
                   origin = excluded.origin,
                   staleness_state = 'fresh',
                   created_at = excluded.created_at",
            )
            .bind(memory_id)
            .bind(&root)
            .bind(file)
            .bind(commit)
            .bind(blob)
            .bind(baseline)
            .bind(origin)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Anchors a saved memory: the files given, or the repo paths its text
    /// names. Outside a Git repository it does nothing, never fails the save.
    ///
    /// # Errors
    ///
    /// Returns an error if the anchors cannot be stored.
    pub async fn anchor_memory(
        &self,
        memory_id: Uuid,
        root: &Path,
        explicit: &[String],
    ) -> CoreResult<()> {
        if !root.is_dir() {
            return Ok(());
        }
        let Some(repo) = repo_root(root) else {
            return Ok(());
        };
        let Some(commit) = head_commit(&repo) else {
            return Ok(());
        };
        let files: Vec<String> = if explicit.is_empty() {
            let memory = self.get_memory(memory_id).await?;
            let text = format!("{}\n{}", memory.title, memory.content);
            files_in_text(&repo, &text, 8)
        } else {
            let cwd = std::env::current_dir().unwrap_or_default();
            let files: Vec<String> = explicit
                .iter()
                .filter_map(|raw| {
                    let direct = repo.join(raw);
                    let candidate = if direct.exists() {
                        direct
                    } else {
                        cwd.join(raw)
                    };
                    // A directory has no blob: anchoring it would store a row
                    // that can never be compared.
                    if !candidate.is_file() {
                        return None;
                    }
                    relative_posix(&repo, &candidate)
                })
                .collect();
            if files.is_empty() {
                return Err(crate::error::CoreError::Validation(format!(
                    "none of these files exist in {}: {}",
                    repo.display(),
                    explicit.join(", ")
                )));
            }
            files
        };
        if !files.is_empty() {
            let origin = if explicit.is_empty() {
                "inferred"
            } else {
                "selected"
            };
            self.set_memory_anchors_with_origin(memory_id, &repo, &files, &commit, origin)
                .await?;
            self.link_anchored_neighbors(memory_id).await?;
        }
        Ok(())
    }

    /// Links the memory to a few others that share an anchored file, so a
    /// search can reach them one hop away. Deterministic, no model involved.
    ///
    /// # Errors
    ///
    /// Returns an error if the links cannot be stored.
    async fn link_anchored_neighbors(&self, memory_id: Uuid) -> CoreResult<()> {
        let neighbors: Vec<(Uuid,)> = sqlx::query_as(
            "WITH source(repo_root, file_path) AS (
               SELECT repo_root, file_path FROM memory_anchors
               WHERE memory_id = ?1 AND repo_root <> ''
               UNION
               SELECT s.repo_root, s.file_path
               FROM symbol_anchors a JOIN symbols s ON s.id = a.symbol_id
               WHERE a.memory_id = ?1 AND s.removed_at IS NULL AND s.repo_root <> ''
             )
             SELECT memory_id FROM (
               SELECT a2.memory_id
               FROM source s
               JOIN memory_anchors a2
                 ON a2.repo_root = s.repo_root AND a2.file_path = s.file_path
               JOIN memories m ON m.id = a2.memory_id AND m.superseded_by IS NULL
               WHERE a2.memory_id <> ?1
               UNION
               SELECT a2.memory_id
               FROM source s
               JOIN symbols sym
                 ON sym.repo_root = s.repo_root AND sym.file_path = s.file_path
                AND sym.removed_at IS NULL
               JOIN symbol_anchors a2 ON a2.symbol_id = sym.id
               JOIN memories m ON m.id = a2.memory_id AND m.superseded_by IS NULL
               WHERE a2.memory_id <> ?1
             )
             ORDER BY memory_id
             LIMIT 3",
        )
        .bind(memory_id)
        .fetch_all(&self.pool)
        .await?;
        if neighbors.is_empty() {
            return Ok(());
        }
        let now = Utc::now();
        for (neighbor,) in neighbors {
            sqlx::query(
                "INSERT INTO memory_links (from_id, to_id, relation, weight, created_at)
                 VALUES (?1, ?2, 'related', 1.0, ?3)
                 ON CONFLICT(from_id, to_id, relation) DO NOTHING",
            )
            .bind(memory_id)
            .bind(neighbor)
            .bind(now)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// The anchored files of one memory, for display and re-anchoring.
    ///
    /// # Errors
    ///
    /// Returns an error if the anchors cannot be read.
    pub async fn memory_anchors(&self, memory_id: Uuid) -> CoreResult<Vec<MemoryAnchor>> {
        let rows: Vec<MemoryAnchorRow> = sqlx::query_as(
            "SELECT repo_root, file_path, anchor_commit, blob_sha, baseline_kind, origin,
                        staleness_state
                 FROM memory_anchors WHERE memory_id = ?1 ORDER BY file_path",
        )
        .bind(memory_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(repo_root, file_path, anchor_commit, blob_sha, baseline_kind, origin, state)| {
                    MemoryAnchor {
                        repo_root,
                        file_path,
                        anchor_commit,
                        blob_sha,
                        baseline_kind,
                        origin,
                        state: AnchorState::parse(&state),
                    }
                },
            )
            .collect())
    }

    /// File anchors for one memory, evaluated against the working tree instead
    /// of their stored verdict, so a read-only status never prints a stale
    /// `fresh`.
    ///
    /// # Errors
    ///
    /// Returns an error if the anchors cannot be read.
    pub async fn memory_anchors_live(&self, memory_id: Uuid) -> CoreResult<Vec<MemoryAnchor>> {
        let anchors: Vec<Anchor> = sqlx::query_as(
            "SELECT memory_id, repo_root, file_path, anchor_commit AS head, blob_sha,
                    baseline_kind, origin
             FROM memory_anchors WHERE memory_id = ?1 ORDER BY file_path",
        )
        .bind(memory_id)
        .fetch_all(&self.pool)
        .await?;
        // One diff per commit, only for anchors with no blob to compare.
        let mut changed: HashMap<(String, String), Option<BTreeSet<String>>> = HashMap::new();
        for anchor in &anchors {
            if needs_diff(anchor.blob_sha.as_deref(), &anchor.baseline_kind) {
                changed
                    .entry((anchor.repo_root.clone(), anchor.head.clone()))
                    .or_insert_with(|| changed_paths(Path::new(&anchor.repo_root), &anchor.head));
            }
        }
        let mut blobs = HashMap::new();
        Ok(anchors
            .into_iter()
            .map(|anchor| {
                let state = file_anchor_state(&anchor, &changed, &mut blobs, None, None);
                MemoryAnchor {
                    repo_root: anchor.repo_root,
                    file_path: anchor.file_path,
                    anchor_commit: anchor.head,
                    blob_sha: anchor.blob_sha,
                    baseline_kind: anchor.baseline_kind,
                    origin: anchor.origin,
                    state,
                }
            })
            .collect())
    }

    /// Fresh/stale/orphaned for the given memories, evaluated against Git.
    /// Only the commits involved are diffed, one `git` call per commit.
    ///
    /// # Errors
    ///
    /// Returns an error if the anchors cannot be read.
    #[allow(clippy::too_many_lines)] // one snapshot, then file and symbol verdicts.
    pub async fn anchor_states(
        &self,
        memory_ids: &[Uuid],
    ) -> CoreResult<HashMap<Uuid, AnchorState>> {
        if memory_ids.is_empty() {
            return Ok(HashMap::new());
        }
        // One snapshot: a refresh between the two reads must not mix an old
        // file verdict with a new symbol verdict.
        let mut tx = self.pool.begin().await?;
        let mut query = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT memory_id, repo_root, file_path, anchor_commit AS head, blob_sha,
                    baseline_kind, origin
             FROM memory_anchors WHERE memory_id IN (",
        );
        let mut separated = query.separated(", ");
        for id in memory_ids.iter().take(MAX_EVALUATED) {
            separated.push_bind(*id);
        }
        separated.push_unseparated(")");
        let rows: Vec<Anchor> = query.build_query_as().fetch_all(&mut *tx).await?;

        let (symbol_rows, indexed) = Self::load_symbol_anchor_inputs(&mut tx, memory_ids).await?;
        drop(tx);

        // A covered backfill row is discarded below; do not pay for its diff.
        // Coverage comes from the live verdict, not the stored tombstone: a
        // restored symbol must not let its backfill file row count as stale.
        let mut hashes: FileHashes = HashMap::new();
        // A backfill row reports a removal for its file. An explicit row only
        // covers the symbol when it already reports a change: a fresh one must
        // not hide the orphaned verdict of its symbol.
        let mut covered: BTreeSet<(Uuid, String, String)> = rows
            .iter()
            .filter(|anchor| anchor.origin == "backfill")
            .map(|anchor| {
                (
                    anchor.memory_id,
                    anchor.repo_root.clone(),
                    anchor.file_path.clone(),
                )
            })
            .collect();
        // One diff per (repo, commit), and only for anchors with no blob to
        // compare: a batch of hits usually shares both.
        let mut changed: HashMap<(String, String), Option<BTreeSet<String>>> = HashMap::new();
        for anchor in &rows {
            if anchor.origin == "backfill" {
                continue;
            }
            if needs_diff(anchor.blob_sha.as_deref(), &anchor.baseline_kind) {
                changed
                    .entry((anchor.repo_root.clone(), anchor.head.clone()))
                    .or_insert(None);
            }
        }
        for ((root, commit), paths) in &mut changed {
            *paths = changed_paths(Path::new(root), commit);
        }
        let mut file_states: HashMap<(Uuid, String, String), AnchorState> = HashMap::new();
        for anchor in &rows {
            if anchor.origin == "backfill" {
                continue;
            }
            let key = (
                anchor.memory_id,
                anchor.repo_root.clone(),
                anchor.file_path.clone(),
            );
            let state = file_anchor_state(anchor, &changed, &mut hashes, None, None);
            if state != AnchorState::Fresh {
                covered.insert(key.clone());
            }
            file_states.insert(key, state);
        }
        let (symbol_states, symbol_files) =
            Self::evaluate_symbol_anchor_inputs(symbol_rows, &indexed, &covered, &mut hashes);
        // A backfill row the live symbol does not suppress still needs its diff.
        for anchor in &rows {
            if anchor.origin != "backfill"
                || symbol_files.contains(&(
                    anchor.memory_id,
                    anchor.repo_root.clone(),
                    anchor.file_path.clone(),
                ))
            {
                continue;
            }
            if needs_diff(anchor.blob_sha.as_deref(), &anchor.baseline_kind) {
                let key = (anchor.repo_root.clone(), anchor.head.clone());
                changed
                    .entry(key.clone())
                    .or_insert_with(|| changed_paths(Path::new(&key.0), &key.1));
            }
        }

        let mut states: HashMap<Uuid, AnchorState> = HashMap::new();
        for anchor in &rows {
            // The symbol verdict is the finer one for its own file: a comment
            // elsewhere in it must not make the memory stale.
            if anchor.origin == "backfill"
                && symbol_files.contains(&(
                    anchor.memory_id,
                    anchor.repo_root.clone(),
                    anchor.file_path.clone(),
                ))
            {
                continue;
            }
            let key = (
                anchor.memory_id,
                anchor.repo_root.clone(),
                anchor.file_path.clone(),
            );
            let state = file_states
                .get(&key)
                .copied()
                .unwrap_or_else(|| file_anchor_state(anchor, &changed, &mut hashes, None, None));
            states
                .entry(anchor.memory_id)
                .and_modify(|current| *current = current.worst(state))
                .or_insert(state);
        }
        // A symbol verdict may not hide a file anchor of another file: merge
        // both instead of replacing.
        for (memory_id, state) in symbol_states {
            states
                .entry(memory_id)
                .and_modify(|current| *current = current.worst(state))
                .or_insert(state);
        }
        Ok(states)
    }

    /// Symbol verdicts for the search path. The index is only trusted when
    /// the file on disk still has the hash it was parsed at.
    async fn load_symbol_anchor_inputs(
        tx: &mut sqlx::SqliteConnection,
        memory_ids: &[Uuid],
    ) -> CoreResult<(
        Vec<SymbolStateRow>,
        HashMap<(String, String), (String, String)>,
    )> {
        let mut symbol_query = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT a.memory_id, a.anchor_kind, a.anchor_hash, s.body_hash,
                    s.signature_hash, s.removed_at, s.repo_root, s.file_path,
                    s.qualified_name, s.kind
             FROM symbol_anchors a JOIN symbols s ON s.id = a.symbol_id
             WHERE a.memory_id IN (",
        );
        let mut symbol_separated = symbol_query.separated(", ");
        for id in memory_ids.iter().take(MAX_EVALUATED) {
            symbol_separated.push_bind(*id);
        }
        symbol_separated.push_unseparated(")");
        let symbol_rows: Vec<SymbolStateRow> =
            symbol_query.build_query_as().fetch_all(&mut *tx).await?;

        let mut indexed: HashMap<(String, String), (String, String)> = HashMap::new();
        let paths: BTreeSet<(&String, &String)> = symbol_rows
            .iter()
            .map(|(_, _, _, _, _, _, root, file_path, _, _)| (root, file_path))
            .collect();
        for chunk in paths.into_iter().collect::<Vec<_>>().chunks(500) {
            let placeholders = vec!["(?, ?)"; chunk.len()].join(", ");
            let sql = format!(
                "SELECT repo_root, file_path, blob_sha, parser_version
                 FROM symbol_parse_meta WHERE (repo_root, file_path) IN ({placeholders})"
            );
            let mut query =
                sqlx::query_as::<_, (String, String, String, String)>(sqlx::AssertSqlSafe(sql));
            for (root, file_path) in chunk {
                query = query.bind(*root).bind(*file_path);
            }
            for (root, file, blob, version) in query.fetch_all(&mut *tx).await? {
                indexed.insert((root, file), (blob, version));
            }
        }
        Ok((symbol_rows, indexed))
    }

    fn evaluate_symbol_anchor_inputs(
        symbol_rows: Vec<SymbolStateRow>,
        indexed: &HashMap<(String, String), (String, String)>,
        covered: &BTreeSet<(Uuid, String, String)>,
        hashes: &mut FileHashes,
    ) -> (HashMap<Uuid, AnchorState>, SymbolFiles) {
        let mut symbol_files = SymbolFiles::new();
        let mut symbol_states: HashMap<Uuid, AnchorState> = HashMap::new();
        let mut parses: SymbolParses = HashMap::new();
        let mut requests: SymbolRequests = HashMap::new();
        for (_, _, _, _, _, _, root, file, qualified_name, symbol_kind) in &symbol_rows {
            requests
                .entry((root.clone(), file.clone()))
                .or_default()
                .insert((qualified_name.clone(), symbol_kind.clone()));
        }
        for (
            memory_id,
            kind,
            anchor_hash,
            body_hash,
            signature_hash,
            removed_at,
            root,
            file,
            qualified_name,
            symbol_kind,
        ) in symbol_rows
        {
            let Some(kind) = AnchorKind::parse(&kind) else {
                continue;
            };
            let state = symbol_state(
                &SymbolCheck {
                    kind,
                    anchor_hash: &anchor_hash,
                    body_hash: &body_hash,
                    signature_hash: &signature_hash,
                    removed: removed_at.is_some(),
                    root: &root,
                    file: &file,
                    qualified_name: &qualified_name,
                    symbol_kind: &symbol_kind,
                },
                indexed,
                hashes,
                &mut parses,
                &requests,
            );
            // A live symbol, even one the index had tombstoned, owns the
            // verdict for its file; only a confirmed removal leaves the
            // backfill file row in charge.
            if state != AnchorState::Orphaned {
                symbol_files.insert((memory_id, root.clone(), file.clone()));
            } else if covered.contains(&(memory_id, root.clone(), file.clone())) {
                // The file row reports the removal for this file; merging the
                // symbol's Orphaned verdict here would override its fallback.
                continue;
            }
            symbol_states
                .entry(memory_id)
                .and_modify(|current| *current = current.worst(state))
                .or_insert(state);
        }
        (symbol_states, symbol_files)
    }

    /// Re-anchors a memory at the current `HEAD`: its files are checked to
    /// exist and the state goes back to fresh.
    ///
    /// # Errors
    ///
    /// Returns an error when the memory has no anchors or the repo is gone.
    pub async fn reanchor_memory(&self, memory_id: Uuid) -> CoreResult<usize> {
        Ok(self.reanchor_memory_counts(memory_id).await?.0)
    }

    /// File and symbol anchors updated by one re-anchor.
    ///
    /// # Errors
    ///
    /// Returns an error when the memory has no anchors or no checkout is
    /// reachable.
    pub async fn reanchor_memory_counts(&self, memory_id: Uuid) -> CoreResult<(usize, usize)> {
        self.reanchor_memory_counts_in(memory_id, None).await
    }

    /// Re-anchors only when every stored root is in `allowed_roots`.
    ///
    /// # Errors
    ///
    /// Returns an error when the memory has no anchors, no checkout is
    /// reachable, or an anchor points outside `allowed_roots`.
    #[allow(clippy::too_many_lines)] // one linear refresh pipeline.
    pub async fn reanchor_memory_counts_in(
        &self,
        memory_id: Uuid,
        allowed_roots: Option<&[String]>,
    ) -> CoreResult<(usize, usize)> {
        let anchors = self.memory_anchors(memory_id).await?;
        if let Some(allowed) = allowed_roots {
            // The roots were checked before the write lock: a checkout swapped
            // in between must not have its baselines rewritten.
            let symbol_roots: Vec<String> = sqlx::query_scalar(
                "SELECT DISTINCT s.repo_root FROM symbol_anchors a
                 JOIN symbols s ON s.id = a.symbol_id WHERE a.memory_id = ?1",
            )
            .bind(memory_id)
            .fetch_all(self.pool())
            .await?;
            let unknown = anchors
                .iter()
                .map(|anchor| &anchor.repo_root)
                .chain(symbol_roots.iter())
                .find(|root| !allowed.iter().any(|allowed| allowed == *root));
            if let Some(root) = unknown {
                return Err(crate::error::CoreError::Validation(format!(
                    "the checkout {root} changed while refreshing; run again"
                )));
            }
        }
        let symbol_anchors: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM symbol_anchors WHERE memory_id = ?1")
                .bind(memory_id)
                .fetch_one(self.pool())
                .await?;
        if anchors.is_empty() && symbol_anchors == 0 {
            return Err(crate::error::CoreError::Validation(format!(
                "memory {memory_id} has no anchors"
            )));
        }
        let live_symbols: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM symbol_anchors a JOIN symbols s ON s.id = a.symbol_id
             WHERE a.memory_id = ?1 AND s.removed_at IS NULL",
        )
        .bind(memory_id)
        .fetch_one(self.pool())
        .await?;
        if anchors.is_empty() && live_symbols == 0 {
            return Err(crate::error::CoreError::Validation(
                "none of the anchored symbols exist any more".to_string(),
            ));
        }
        let checks = validated_checks(&anchors);
        let refreshed: Vec<RefreshedRow<'_>> = checks
            .iter()
            .filter_map(|(anchor, check)| match check {
                AnchorCheck::Refresh {
                    commit,
                    blob,
                    baseline,
                    digest,
                } => Some((*anchor, commit, blob, *baseline, digest)),
                AnchorCheck::Missing | AnchorCheck::Inconclusive => None,
            })
            // The preparation read happened before the lock: only promote
            // bytes that still match the observation it recorded.
            .filter(|(anchor, _, _, baseline, digest)| {
                *baseline == "symlink"
                    || digest.as_ref().is_none_or(|digest| {
                        read_anchor_file(&anchor.repo_root, &anchor.file_path)
                            .bytes()
                            .is_some_and(|bytes| {
                                blake3::hash(&bytes).to_hex().to_string() == *digest
                            })
                    })
            })
            .collect();
        let digests: HashMap<(String, String), String> = refreshed
            .iter()
            .filter(|(_, _, _, baseline, _)| *baseline != "symlink")
            .filter_map(|(anchor, _, _, _, digest)| {
                digest.as_ref().map(|digest| {
                    (
                        (anchor.repo_root.clone(), anchor.file_path.clone()),
                        digest.clone(),
                    )
                })
            })
            .collect();
        if refreshed.is_empty() && live_symbols == 0 {
            return Err(crate::error::CoreError::Validation(
                "none of the anchored files exist any more".to_string(),
            ));
        }
        let now = Utc::now();
        let mut symbols_updated = 0usize;
        let mut tx = self.pool.begin().await?;
        // Take the write lock before reading anything: otherwise a concurrent
        // writer makes the later upgrade fail with a busy snapshot.
        sqlx::query("UPDATE memories SET updated_at = updated_at WHERE 0")
            .execute(&mut *tx)
            .await?;
        // A concurrent index may have revived a symbol since the first count.
        let live_symbols: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM symbol_anchors a JOIN symbols s ON s.id = a.symbol_id
             WHERE a.memory_id = ?1 AND s.removed_at IS NULL",
        )
        .bind(memory_id)
        .fetch_one(&mut *tx)
        .await?;
        let deleted = delete_refreshed_rows(
            &mut tx,
            memory_id,
            &checks,
            &refreshed
                .iter()
                .map(|(anchor, ..)| (anchor.repo_root.clone(), anchor.file_path.clone()))
                .collect(),
        )
        .await?;
        let (inserted, advanced) =
            insert_refreshed(&mut tx, memory_id, &refreshed, &deleted, now).await?;
        if live_symbols > 0 {
            let candidates: Vec<String> = sqlx::query_scalar(
                "SELECT DISTINCT s.repo_root FROM symbol_anchors a
                 JOIN symbols s ON s.id = a.symbol_id
                 WHERE a.memory_id = ?1 AND s.removed_at IS NULL",
            )
            .bind(memory_id)
            .fetch_all(&mut *tx)
            .await?;
            let mut roots = BTreeSet::new();
            for root in candidates {
                // The allowlist was read before the lock: a root introduced
                // since then must not get baselines from this refresh.
                let allowed =
                    allowed_roots.is_none_or(|allowed| allowed.iter().any(|entry| entry == &root));
                if allowed && refresh_root_allowed(&mut tx, &root).await? {
                    roots.insert(root);
                }
            }
            let updated =
                Self::refresh_symbol_snapshots(&mut tx, memory_id, &roots, &digests).await?;
            symbols_updated = updated;
            if updated == 0
                && (inserted == 0
                    || only_suppressed(&mut tx, memory_id, &refreshed, &advanced).await?)
            {
                return Err(crate::error::CoreError::Validation(
                    "none of the anchored files or symbols could be refreshed".to_string(),
                ));
            }
        }
        if inserted == 0 && live_symbols == 0 {
            return Err(crate::error::CoreError::Validation(
                "none of the anchored files could be refreshed".to_string(),
            ));
        }
        tx.commit().await?;
        Ok((inserted, symbols_updated))
    }

    /// Refreshes only repositories this refresh actually reached: an
    /// unavailable checkout keeps its recorded snapshot instead of receiving
    /// hashes from an index nobody revalidated. An anchor is refreshed only
    /// when the index describes the file currently on disk. Returns the
    /// anchors updated.
    async fn refresh_symbol_snapshots(
        tx: &mut sqlx::SqliteConnection,
        memory_id: Uuid,
        roots: &BTreeSet<String>,
        digests: &HashMap<(String, String), String>,
    ) -> CoreResult<usize> {
        if roots.is_empty() {
            return Ok(0);
        }
        let rows: Vec<(i64, String, String, String, String, String, String)> = sqlx::query_as(
            "SELECT a.id, s.repo_root, s.file_path, s.body_hash, s.signature_hash,
                    a.anchor_kind, a.anchor_hash
             FROM symbol_anchors a JOIN symbols s ON s.id = a.symbol_id
             WHERE a.memory_id = ?1 AND s.removed_at IS NULL",
        )
        .bind(memory_id)
        .fetch_all(&mut *tx)
        .await?;
        let now = Utc::now().to_rfc3339();
        let mut updated = 0usize;
        let mut blobs: HashMap<(String, String), Option<String>> = HashMap::new();
        for (anchor_id, root, file, body_hash, signature_hash, kind, old_hash) in rows {
            if !roots.contains(&root) {
                continue;
            }
            let key = (root.clone(), file.clone());
            let observed = digests.get(&key).cloned();
            if let Some(digest) = &observed
                && current_blob(&root, &file).as_deref() != Some(digest)
            {
                // The observation is stale; do not refresh from it.
                continue;
            }
            let Some(blob) = observed.or_else(|| {
                blobs
                    .entry(key)
                    .or_insert_with(|| current_blob(&root, &file))
                    .clone()
            }) else {
                continue;
            };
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
                // A skipped, stale or older-parser file is not a baseline.
                continue;
            }
            let hash = if kind == "signature" {
                signature_hash
            } else {
                body_hash
            };
            let written = sqlx::query(
                "UPDATE symbol_anchors SET anchor_hash = ?1, staleness_state = 'fresh',
                   stale_reason = NULL, checked_at = ?2, observed_hash = ?1,
                   file_blob = ?4, parser_version = ?5
                 WHERE id = ?3 AND anchor_kind = ?6 AND anchor_hash = ?7",
            )
            .bind(&hash)
            .bind(&now)
            .bind(anchor_id)
            .bind(&blob)
            .bind(crate::anchor::PARSER_VERSION)
            .bind(&kind)
            .bind(&old_hash)
            .execute(&mut *tx)
            .await?;
            updated += usize::try_from(written.rows_affected()).unwrap_or(0);
        }
        Ok(updated)
    }
}

/// blake3 of a file the index must describe, read the same bounded way search
/// does. `None` when it cannot be read.
pub(crate) fn current_blob(root: &str, file: &str) -> Option<String> {
    current_blob_path(&native_root(root)?, file)
}

fn current_blob_path(root: &Path, file: &str) -> Option<String> {
    match read_anchor_file_path(root, file) {
        AnchorFile::Bytes(bytes) => Some(blake3::hash(&bytes).to_hex().to_string()),
        AnchorFile::Missing | AnchorFile::Unreadable => None,
    }
}

/// One anchored file as shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryAnchor {
    pub repo_root: String,
    pub file_path: String,
    pub anchor_commit: String,
    pub blob_sha: Option<String>,
    pub baseline_kind: String,
    pub origin: String,
    pub state: AnchorState,
}

/// A memory whose anchored files moved or disappeared.
#[derive(Debug, Clone)]
pub struct StaleAnchor {
    pub memory_id: Uuid,
    pub title: String,
    pub repo_root: String,
    pub file_path: String,
    pub state: AnchorState,
}

impl Db {
    /// Evaluates promoted symbol anchors live, so the listing agrees with
    /// search after a body edit.
    fn merge_symbol_stale(
        merged: &mut StaleMap,
        memories: &HashMap<Uuid, (String, String)>,
        statuses: Vec<crate::db::symbol_anchors::AnchorStatus>,
    ) {
        for status in statuses {
            let memory_id = status.memory_id;
            let Some((title, updated_at)) = memories.get(&memory_id) else {
                continue;
            };
            if status.verdict == "fresh" {
                continue;
            }
            let state = AnchorState::parse(&status.verdict);
            let key = (
                memory_id,
                status.repo_root.clone(),
                status.file_path.clone(),
            );
            merged
                .entry(key)
                .and_modify(|(seen, row)| {
                    row.state = row.state.worst(state);
                    if updated_at > seen {
                        seen.clone_from(updated_at);
                    }
                })
                .or_insert((
                    updated_at.clone(),
                    StaleAnchor {
                        memory_id,
                        title: title.clone(),
                        repo_root: status.repo_root,
                        file_path: status.file_path,
                        state,
                    },
                ));
        }
    }

    async fn stale_anchor_inputs(
        &self,
    ) -> CoreResult<(
        Vec<StaleAnchorRow>,
        BTreeSet<(Uuid, String, String)>,
        Vec<crate::db::symbol_anchors::AnchorStatus>,
        HashMap<Uuid, (String, String)>,
        FileCache,
    )> {
        // One read snapshot: a concurrent re-anchor must not hide both the old
        // symbol and the newly unsuppressed file row.
        let mut tx = self.pool.begin().await?;
        let rows: Vec<StaleAnchorRow> = sqlx::query_as(
            "SELECT m.id, m.title, a.repo_root, a.file_path, a.anchor_commit,
                        m.updated_at, a.blob_sha, a.baseline_kind, a.origin
                 FROM memory_anchors a JOIN memories m ON m.id = a.memory_id
                 WHERE m.superseded_by IS NULL
                   AND m.id NOT IN (SELECT memory_id FROM memory_expiry
                                    WHERE julianday(expires_at) <= julianday('now'))",
        )
        .fetch_all(&mut *tx)
        .await?;
        let keep: BTreeSet<(String, String)> = rows
            .iter()
            .map(|(_, _, root, file, _, _, _, _, _)| (root.clone(), file.clone()))
            .collect();
        let mut filtered: HashMap<(String, String), BTreeSet<String>> = HashMap::new();
        for (_, _, root, file, _, _, blob, baseline, _) in &rows {
            if let Some(blob) = blob
                && !matches!(baseline.as_str(), "worktree" | "symlink")
            {
                filtered
                    .entry((root.clone(), file.clone()))
                    .or_default()
                    .insert(blob.clone());
            }
        }
        let mut cache = FileCache::with_bytes_for(keep, filtered);
        let statuses = self
            .all_symbol_anchor_status_cached(&mut tx, &mut cache)
            .await?;
        // The live verdict decides coverage: a symbol restored since the last
        // index is present even though its row still carries a tombstone.
        let symbol_files: BTreeSet<(Uuid, String, String)> = statuses
            .iter()
            .filter(|status| status.verdict != "orphaned")
            .map(|status| {
                (
                    status.memory_id,
                    status.repo_root.clone(),
                    status.file_path.clone(),
                )
            })
            .collect();
        let needed: BTreeSet<Uuid> = statuses
            .iter()
            .filter(|status| status.verdict != "fresh")
            .map(|status| status.memory_id)
            .collect();
        let mut memories: HashMap<Uuid, (String, String)> = HashMap::new();
        let ids: Vec<Uuid> = needed.into_iter().collect();
        for chunk in ids.chunks(500) {
            let mut query = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "SELECT id, title, updated_at FROM memories
                 WHERE superseded_by IS NULL
                   AND id NOT IN (SELECT memory_id FROM memory_expiry
                                  WHERE julianday(expires_at) <= julianday('now'))
                   AND id IN (",
            );
            let mut separated = query.separated(", ");
            for id in chunk {
                separated.push_bind(*id);
            }
            separated.push_unseparated(")");
            memories.extend(
                query
                    .build_query_as::<(Uuid, String, String)>()
                    .fetch_all(&mut *tx)
                    .await?
                    .into_iter()
                    .map(|(id, title, updated_at)| (id, (title, updated_at))),
            );
        }
        Ok((rows, symbol_files, statuses, memories, cache))
    }

    fn remember_stale(
        merged: &mut StaleMap,
        memory_id: Uuid,
        title: &str,
        repo_root: &str,
        file_path: &str,
        updated_at: &str,
        state: AnchorState,
    ) {
        let key = (memory_id, repo_root.to_string(), file_path.to_string());
        merged
            .entry(key)
            .and_modify(|(seen, row)| {
                row.state = row.state.worst(state);
                if updated_at > seen.as_str() {
                    *seen = updated_at.to_string();
                }
            })
            .or_insert((
                updated_at.to_string(),
                StaleAnchor {
                    memory_id,
                    title: title.to_string(),
                    repo_root: repo_root.to_string(),
                    file_path: file_path.to_string(),
                    state,
                },
            ));
    }

    /// Memories whose anchored files changed since the commit, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error if the memories or their anchors cannot be read.
    pub async fn stale_anchors(&self, limit: i64) -> CoreResult<Vec<StaleAnchor>> {
        let (rows, symbol_files, statuses, memories, mut cache) =
            self.stale_anchor_inputs().await?;
        let mut changed: HashMap<(String, String), Option<BTreeSet<String>>> = HashMap::new();
        let mut hashes: HashMap<(String, String), DiskFile> = HashMap::new();
        let mut merged: StaleMap = HashMap::new();
        Self::merge_symbol_stale(&mut merged, &memories, statuses);
        let mut remaining: HashMap<(String, String), usize> = HashMap::new();
        for (memory_id, _, root, file, _, _, _, _, origin) in &rows {
            if origin == "backfill"
                && symbol_files.contains(&(*memory_id, root.clone(), file.clone()))
            {
                continue;
            }
            *remaining.entry((root.clone(), file.clone())).or_insert(0) += 1;
        }
        let limit_usize = usize::try_from(limit).unwrap_or(usize::MAX);
        let mut cutoff = (limit > 0 && merged.len() >= limit_usize)
            .then(|| merged.values().map(|(seen, _)| seen.clone()).min())
            .flatten();
        let mut rows = rows;
        rows.sort_by(|left, right| {
            right
                .5
                .cmp(&left.5)
                .then_with(|| left.0.cmp(&right.0))
                .then_with(|| left.2.cmp(&right.2))
                .then_with(|| left.3.cmp(&right.3))
        });
        for (memory_id, title, root, file, commit, updated_at, blob, baseline, origin) in &rows {
            if origin == "backfill"
                && symbol_files.contains(&(*memory_id, root.clone(), file.clone()))
            {
                // Search suppresses this row: the symbol verdict decides.
                continue;
            }
            let bytes = cache.take_bytes(root, file);
            let precomputed = cache
                .digests(root, file)
                .map(|(raw, filtered)| FileBlob::Blob { raw, filtered });
            if needs_diff(blob.as_deref(), baseline) {
                changed
                    .entry((root.clone(), commit.clone()))
                    .or_insert_with(|| changed_paths(Path::new(root), commit));
            }
            let state = file_anchor_state(
                &Anchor {
                    memory_id: *memory_id,
                    repo_root: root.clone(),
                    file_path: file.clone(),
                    head: commit.clone(),
                    blob_sha: blob.clone(),
                    baseline_kind: baseline.clone(),
                    origin: String::new(),
                },
                &changed,
                &mut hashes,
                bytes.as_deref(),
                precomputed,
            );
            if state != AnchorState::Fresh {
                Self::remember_stale(
                    &mut merged,
                    *memory_id,
                    title,
                    root,
                    file,
                    updated_at,
                    state,
                );
                if limit > 0 && merged.len() >= limit_usize {
                    cutoff = merged.values().map(|(seen, _)| seen.clone()).min();
                }
            }
            if let Some(key) = remaining.get_mut(&(root.clone(), file.clone())) {
                *key = key.saturating_sub(1);
                if *key == 0 {
                    cache.forget(root, file);
                    hashes.remove(&(root.clone(), file.clone()));
                }
            }
            if let Some(cutoff) = &cutoff
                && updated_at < cutoff
            {
                break;
            }
        }
        let mut sorted: Vec<(String, StaleAnchor)> = merged.into_values().collect();
        sorted.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then_with(|| left.1.memory_id.cmp(&right.1.memory_id))
                .then_with(|| left.1.repo_root.cmp(&right.1.repo_root))
                .then_with(|| left.1.file_path.cmp(&right.1.file_path))
        });
        let mut out: Vec<StaleAnchor> = sorted.into_iter().map(|(_, row)| row).collect();
        out.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{MemoryKind, SaveMemoryInput};

    fn git(dir: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        command
            .args(["-c", "commit.gpgSign=false"])
            .args(["-c", "core.hooksPath=.git/no-hooks"])
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        for var in crate::git_history::REPO_ENV_VARS {
            command.env_remove(var);
        }
        let output = command.output().expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn init_repo(dir: &Path) -> String {
        git(dir, &["init", "-q"]);
        std::fs::write(dir.join("app.rs"), "fn main() {}\n").expect("write");
        git(dir, &["add", "."]);
        git(dir, &["commit", "-qm", "first"]);
        git(dir, &["rev-parse", "HEAD"])
    }

    async fn save_note(db: &Db, title: &str) -> Uuid {
        db.save_memory(SaveMemoryInput {
            project_id: None,
            project_name: None,
            kind: MemoryKind::Note,
            title: title.to_string(),
            content: "Anchored to a file.".to_string(),
            topic_key: None,
        })
        .await
        .expect("save")
        .id
    }

    #[cfg(unix)]
    #[test]
    fn a_checkout_replaced_by_a_symlink_is_unreadable() {
        use std::os::unix::fs::symlink;

        let outer = tempfile::tempdir().expect("tempdir");
        let target = outer.path().join("target");
        std::fs::create_dir(&target).expect("target");
        std::fs::write(target.join("app.rs"), "fn main() {}\n").expect("write");
        symlink(&target, outer.path().join("checkout")).expect("root symlink");

        assert!(matches!(
            read_anchor_file_path(&outer.path().join("checkout"), "app.rs"),
            AnchorFile::Unreadable
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_staged_symlink_anchor_stays_fresh() {
        use std::os::unix::fs::symlink;

        let repo = tempfile::tempdir().expect("tempdir");
        init_repo(repo.path());
        std::fs::write(repo.path().join("one.rs"), "fn one() {}\n").expect("one");
        std::fs::write(repo.path().join("two.rs"), "fn two() {}\n").expect("two");
        symlink("one.rs", repo.path().join("link.rs")).expect("link");
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-qm", "link"]);

        // Stage a retarget and attach the link while the index, not HEAD,
        // holds the new target.
        std::fs::remove_file(repo.path().join("link.rs")).expect("unlink");
        symlink("two.rs", repo.path().join("link.rs")).expect("retarget");
        git(repo.path(), &["add", "link.rs"]);

        let db = Db::connect_in_memory().await.expect("db");
        db.migrate().await.expect("migrate");
        let id = save_note(&db, "Staged link").await;
        db.anchor_memory(id, repo.path(), &["link.rs".to_string()])
            .await
            .expect("anchor");
        assert_eq!(
            db.anchor_states(&[id]).await.expect("states").get(&id),
            Some(&AnchorState::Fresh)
        );

        // The worktree link is unchanged; only the staged entry differs.
        std::fs::remove_file(repo.path().join("link.rs")).expect("unlink");
        symlink("one.rs", repo.path().join("link.rs")).expect("stage one");
        git(repo.path(), &["add", "link.rs"]);
        std::fs::remove_file(repo.path().join("link.rs")).expect("unlink");
        symlink("two.rs", repo.path().join("link.rs")).expect("restore two");
        assert_eq!(
            db.anchor_states(&[id]).await.expect("states").get(&id),
            Some(&AnchorState::Stale),
            "a different staged entry is a change"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_legacy_symlink_baseline_without_an_index_entry_stays_fresh() {
        use std::os::unix::fs::symlink;

        let repo = tempfile::tempdir().expect("tempdir");
        init_repo(repo.path());
        std::fs::write(repo.path().join("target.rs"), "fn target() {}\n").expect("target");
        symlink("target.rs", repo.path().join("link.rs")).expect("link");
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-qm", "link"]);

        let db = Db::connect_in_memory().await.expect("db");
        db.migrate().await.expect("migrate");
        let id = save_note(&db, "Legacy link").await;
        db.anchor_memory(id, repo.path(), &["link.rs".to_string()])
            .await
            .expect("anchor");

        // Rows saved before the index entry was recorded lack that field.
        let saved: String =
            sqlx::query_scalar("SELECT blob_sha FROM memory_anchors WHERE memory_id = ?1")
                .bind(id)
                .fetch_one(db.pool())
                .await
                .expect("saved");
        let legacy = saved
            .rsplit_once("|index:")
            .expect("index entry")
            .0
            .to_string();
        sqlx::query("UPDATE memory_anchors SET blob_sha = ?2 WHERE memory_id = ?1")
            .bind(id)
            .bind(&legacy)
            .execute(db.pool())
            .await
            .expect("legacy row");

        assert_eq!(
            db.anchor_states(&[id]).await.expect("states").get(&id),
            Some(&AnchorState::Fresh),
            "an unchanged legacy link is fresh"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_workspace_replaced_by_a_symlink_cannot_refresh() {
        use std::os::unix::fs::symlink;

        let outer = tempfile::tempdir().expect("tempdir");
        let workspace = outer.path().join("workspace");
        std::fs::create_dir(&workspace).expect("workspace");
        std::fs::write(workspace.join("app.rs"), "fn main() {}\n").expect("write");
        let key = root_key(&workspace);

        let db = Db::connect_in_memory().await.expect("db");
        db.migrate().await.expect("migrate");
        let mut tx = db.pool().begin().await.expect("tx");
        assert!(
            refresh_root_allowed(&mut tx, &key)
                .await
                .expect("plain workspace"),
            "a workspace that never stored a commit may refresh"
        );

        let target = outer.path().join("target");
        std::fs::create_dir(&target).expect("target");
        std::fs::remove_dir_all(&workspace).expect("remove workspace");
        symlink(&target, &workspace).expect("replace with symlink");
        assert!(
            !refresh_root_allowed(&mut tx, &key)
                .await
                .expect("symlinked workspace"),
            "a workspace replaced by a symlink is another directory"
        );
    }

    #[tokio::test]
    async fn a_directory_is_not_an_explicit_file_anchor() {
        let repo = tempfile::tempdir().expect("tempdir");
        init_repo(repo.path());
        std::fs::create_dir(repo.path().join("src")).expect("src");
        std::fs::write(repo.path().join("src/a.rs"), "fn a() {}\n").expect("write");
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-qm", "src"]);

        let db = Db::connect_in_memory().await.expect("db");
        db.migrate().await.expect("migrate");
        let id = save_note(&db, "Directory").await;
        let err = db
            .anchor_memory(id, repo.path(), &["src".to_string()])
            .await
            .expect_err("a directory has no blob");
        assert!(err.to_string().contains("none of these files"), "{err}");
        let anchors = db.memory_anchors(id).await.expect("anchors");
        assert_eq!(anchors, Vec::new());
    }

    #[tokio::test]
    async fn an_explicit_file_anchor_does_not_hide_an_orphaned_symbol() {
        use crate::anchor::index_repo;

        let repo = tempfile::tempdir().expect("tempdir");
        init_repo(repo.path());
        std::fs::create_dir(repo.path().join("src")).expect("src");
        std::fs::write(
            repo.path().join("src/lib.rs"),
            "pub fn gone() -> u8 { 1 }\n",
        )
        .expect("write");
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-qm", "lib"]);

        let db = Db::connect_in_memory().await.expect("db");
        db.migrate().await.expect("migrate");
        index_repo(&db, repo.path(), true).await.expect("index");
        let id = save_note(&db, "Gone").await;
        db.anchor_memory(id, repo.path(), &["src/lib.rs".to_string()])
            .await
            .expect("file anchor");
        let symbol_id: i64 = sqlx::query_scalar(
            "SELECT id FROM symbols WHERE file_path = 'src/lib.rs'
             AND qualified_name = 'gone' AND removed_at IS NULL",
        )
        .fetch_one(db.pool())
        .await
        .expect("symbol");
        db.add_symbol_anchor(id, symbol_id, AnchorKind::Body)
            .await
            .expect("symbol anchor");

        // The file still matches its anchor while the index tombstones the
        // symbol: only the fresh explicit row could hide the removal.
        sqlx::query("UPDATE symbols SET removed_at = 'now' WHERE id = ?1")
            .bind(symbol_id)
            .execute(db.pool())
            .await
            .expect("tombstone");

        assert_eq!(
            db.anchor_states(&[id]).await.expect("states").get(&id),
            Some(&AnchorState::Orphaned),
            "a fresh file attachment must not hide the removed symbol"
        );
        assert_eq!(
            db.memory_anchors_live(id).await.expect("live")[0].state,
            AnchorState::Fresh,
            "the explicit row itself stays fresh"
        );
    }

    #[tokio::test]
    async fn a_staged_change_keeps_the_old_row_when_the_baseline_is_installed() {
        let repo = tempfile::tempdir().expect("tempdir");
        let head = init_repo(repo.path());
        let old_bytes = read_anchor_file(&root_key(repo.path()), "app.rs")
            .bytes()
            .expect("read");
        let old_blob = commit_blob(repo.path(), &head, "app.rs").expect("blob");

        let db = Db::connect_in_memory().await.expect("db");
        db.migrate().await.expect("migrate");
        let id = save_note(&db, "Staged install").await;
        sqlx::query(
            "INSERT INTO memory_anchors
               (memory_id, repo_root, file_path, anchor_commit, blob_sha, baseline_kind,
                origin, staleness_state, created_at)
             VALUES (?1, ?2, 'app.rs', ?3, ?4, 'commit', 'selected', 'stale', 'now')",
        )
        .bind(id)
        .bind(root_key(repo.path()))
        .bind(&head)
        .bind(&old_blob)
        .execute(db.pool())
        .await
        .expect("old row");

        // Stage a change and put the anchored bytes back in the worktree.
        std::fs::write(repo.path().join("app.rs"), "fn main() { changed(); }\n").expect("edit");
        git(repo.path(), &["add", "app.rs"]);
        std::fs::write(repo.path().join("app.rs"), &old_bytes).expect("restore");

        let anchor = MemoryAnchor {
            repo_root: root_key(repo.path()),
            file_path: "app.rs".to_string(),
            anchor_commit: head.clone(),
            blob_sha: Some(old_blob.clone()),
            baseline_kind: "commit".to_string(),
            origin: "selected".to_string(),
            state: AnchorState::Stale,
        };
        let blob = Some(old_blob.clone());
        let digest = Some(blake3::hash(&old_bytes).to_hex().to_string());
        let key = (anchor.repo_root.clone(), anchor.file_path.clone());
        let keys: BTreeSet<(String, String)> = [key].into();
        let checks = [(
            &anchor,
            AnchorCheck::Refresh {
                commit: head.clone(),
                blob: blob.clone(),
                baseline: "commit",
                digest: digest.clone(),
            },
        )];

        let mut tx = db.pool().begin().await.expect("tx");
        let deleted = delete_refreshed_rows(&mut tx, id, &checks, &keys)
            .await
            .expect("delete");
        assert!(deleted.is_empty(), "a staged change keeps the old row");
        let refreshed: Vec<RefreshedRow<'_>> = vec![(&anchor, &head, &blob, "commit", &digest)];
        let (inserted, advanced) = insert_refreshed(&mut tx, id, &refreshed, &keys, Utc::now())
            .await
            .expect("insert");
        tx.commit().await.expect("commit");

        assert_eq!(inserted, 0, "the refreshed row is not installed");
        assert!(advanced.is_empty());
        let (blob, state): (Option<String>, String) = sqlx::query_as(
            "SELECT blob_sha, staleness_state FROM memory_anchors
             WHERE memory_id = ?1 AND file_path = 'app.rs'",
        )
        .bind(id)
        .fetch_one(db.pool())
        .await
        .expect("row");
        assert_eq!(blob, Some(old_blob), "the old row survives");
        assert_eq!(state, "stale");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_can_reappear_with_a_shorter_path() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("dir")).expect("dir");
        std::fs::write(dir.path().join("dir/f.rs"), "fn f() {}").expect("file");
        symlink("dir", dir.path().join("a")).expect("a");
        symlink("../a", dir.path().join("dir/again")).expect("again");

        let hashes = path_link_hashes(dir.path(), "a/again/f.rs").expect("finite path");
        assert_eq!(hashes.len(), 3, "the shared link is part of both visits");
    }
}
