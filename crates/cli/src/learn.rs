//! `sai learn pr <number>`: turn the review comments of a PR (`CodeRabbit` and
//! humans) into the cheapest durable lever that would have caught them.
//!
//! Nothing leaves the machine: `gh api` reads the PR with the token the user
//! already has, and the classification is keyword based, never a model call.

use crate::{CliError, CliResult};
use chrono::{SecondsFormat, Utc};
use clap::{Args, Subcommand};
use saispace_core::promote::{code_regex, quotes};
use saispace_core::{Db, MemoryKind, SaveMemoryInput, default_db_path};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, ExitCode};

#[derive(Subcommand)]
pub enum LearnCommand {
    #[command(about = "Read a PR's reviews and map each finding to a learning rung")]
    Pr(PrArgs),
}

#[derive(Args)]
pub struct PrArgs {
    /// Pull request number.
    pub number: u64,
    #[arg(long, help = "Show the report without writing drafts or events")]
    pub dry_run: bool,
    #[arg(long)]
    pub json: bool,
    #[arg(
        long,
        help = "Write rung 1/2 drafts and rung 4 memory commands under .agents/learn"
    )]
    pub save: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rung {
    Link = 1,
    Check = 2,
    Test = 3,
    Memory = 4,
}

impl Rung {
    fn label(self) -> &'static str {
        match self {
            Self::Link => "1 link",
            Self::Check => "2 check",
            Self::Test => "3 test",
            Self::Memory => "4 memory",
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Finding {
    pub rung: &'static str,
    pub category: String,
    pub author: String,
    pub file: String,
    pub line: Option<u64>,
    pub excerpt: String,
    #[serde(skip)]
    body: String,
}

impl Finding {
    fn location(&self) -> Option<String> {
        if self.file.is_empty() {
            return None;
        }
        Some(match self.line {
            Some(line) => format!("{}:{line}", self.file),
            None => self.file.clone(),
        })
    }

    fn has_draft(&self) -> bool {
        self.rung.starts_with('1') || self.rung.starts_with('2')
    }
}

#[derive(Debug, Deserialize)]
struct Comment {
    #[serde(default)]
    body: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    line: Option<u64>,
    /// Where the comment was written, kept when a later push outdated `line`.
    #[serde(default)]
    original_line: Option<u64>,
    #[serde(default)]
    in_reply_to_id: Option<u64>,
    #[serde(default)]
    user: User,
}

#[derive(Debug, Default, Deserialize)]
struct User {
    #[serde(default)]
    login: String,
}

pub fn run(command: &LearnCommand) -> CliResult<ExitCode> {
    match command {
        LearnCommand::Pr(args) => pr(args),
    }
}

fn pr(args: &PrArgs) -> CliResult<ExitCode> {
    let root = saispace_rules::find_root(&std::env::current_dir()?);
    let repo = repository(&root)?;
    let mut comments = fetch(&format!("repos/{repo}/pulls/{}/comments", args.number))?;
    comments.extend(fetch(&format!(
        "repos/{repo}/issues/{}/comments",
        args.number
    ))?);
    comments.extend(fetch(&format!(
        "repos/{repo}/pulls/{}/reviews",
        args.number
    ))?);
    comments.retain(is_finding);
    let findings: Vec<Finding> = comments.iter().map(classify).collect();
    let mut by_rung: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut categories: BTreeMap<String, usize> = BTreeMap::new();
    for finding in &findings {
        *by_rung.entry(finding.rung).or_default() += 1;
        *categories.entry(finding.category.clone()).or_default() += 1;
    }

    if args.json {
        crate::out!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "pr": args.number,
                "repo": repo,
                "comments": comments.len(),
                "by_rung": by_rung,
                "categories": categories,
                "findings": findings,
            }))?
        );
    } else {
        crate::out!(
            "PR #{} · {} review comment(s) · {} CodeRabbit",
            args.number,
            comments.len(),
            comments
                .iter()
                .filter(|comment| is_bot(&comment.user.login))
                .count()
        );
        for finding in &findings {
            let location = finding.location().unwrap_or_else(|| "-".to_string());
            crate::out!(
                "  {}  {:<18} {:<28} {}",
                finding.rung,
                finding.category,
                location,
                crate::style::dim(&finding.excerpt)
            );
        }
    }

    if args.save && !args.dry_run {
        save(args, &root, &findings, &categories, args.json)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn repository(root: &Path) -> CliResult<String> {
    let output = Command::new("gh")
        .args(["repo", "view", "--json", "nameWithOwner", "--jq", ".nameWithOwner"])
        .current_dir(root)
        .output()
        .map_err(|err| {
            CliError::Usage(format!(
                "the gh CLI is required for `sai learn pr`: {err} (install it and run `gh auth login`)"
            ))
        })?;
    if !output.status.success() {
        return Err(CliError::Usage(format!(
            "gh cannot read this repository: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn fetch(endpoint: &str) -> CliResult<Vec<Comment>> {
    let output = Command::new("gh")
        .args(["api", "--paginate", endpoint])
        .output()
        .map_err(|err| CliError::Usage(format!("cannot run gh: {err}")))?;
    if !output.status.success() {
        return Err(CliError::Usage(format!(
            "gh api {endpoint} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_pages(&text).map_err(CliError::Usage)
}

/// `gh api --paginate` concatenates one JSON array per page, separated by
/// newlines. A streaming deserializer reads every page instead of guessing at
/// the separators.
fn parse_pages(text: &str) -> Result<Vec<Comment>, String> {
    let mut comments = Vec::new();
    let stream = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    for value in stream {
        let value = value.map_err(|err| format!("gh returned invalid JSON: {err}"))?;
        match value {
            Value::Array(items) => {
                for item in items {
                    if let Ok(comment) = serde_json::from_value::<Comment>(item) {
                        comments.push(comment);
                    }
                }
            }
            other => {
                if let Ok(comment) = serde_json::from_value::<Comment>(other) {
                    comments.push(comment);
                }
            }
        }
    }
    Ok(comments)
}

fn classify(comment: &Comment) -> Finding {
    let body = comment.body.trim();
    let haystack = format!(
        "{} {}",
        body.to_lowercase(),
        comment.path.as_deref().unwrap_or_default().to_lowercase()
    );
    let (rung, category) = if contains_any(
        &haystack,
        &[
            "version",
            "package.json",
            "cargo.toml",
            "tauri.conf",
            "readme",
            "docs/",
            "documentation",
            "out of sync",
            "changelog",
            "drift",
        ],
    ) {
        (Rung::Link, "docs-or-version-parity")
    } else if contains_any(
        &haystack,
        &[
            "unwrap",
            "expect(",
            "console.log",
            "dbg!",
            "clippy",
            "lint",
            "style",
            "naming",
            "convention",
            ": any",
            "as any",
            "`any`",
            "raw color",
            "regex",
            "duplicate",
        ],
    ) {
        (Rung::Check, "code-pattern")
    } else if contains_any(
        &haystack,
        &[
            "test",
            "edge case",
            "regression",
            "panic",
            "null",
            "off-by-one",
            "race",
            "bug",
            "fails when",
            "coverage",
        ],
    ) {
        (Rung::Test, "logic-edge-case")
    } else {
        (Rung::Memory, "architecture-convention")
    };
    Finding {
        rung: rung.label(),
        category: category.to_string(),
        author: if comment.user.login.is_empty() {
            "unknown".to_string()
        } else {
            comment.user.login.clone()
        },
        file: comment.path.clone().unwrap_or_default(),
        line: comment.line.or(comment.original_line),
        excerpt: excerpt(body),
        body: detail(body),
    }
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| contains_word(text, needle))
}

/// `needle` as a word of its own, also inflected ("tests", "duplicated"):
/// "race" is not in "trace", nor "test" in "latest".
fn contains_word(text: &str, needle: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric();
    text.match_indices(needle).any(|(at, _)| {
        let starts = !needle.starts_with(is_word) || !text[..at].ends_with(is_word);
        let rest = &text[at + needle.len()..];
        let tail = &rest[..rest.find(|c| !is_word(c)).unwrap_or(rest.len())];
        starts
            && (!needle.ends_with(is_word) || matches!(tail, "" | "s" | "d" | "ed" | "es" | "ing"))
    })
}

/// A review thread's opening comment. Replies ("Fixed in abc123") and a bot's
/// walkthrough, which is not tied to a file, say nothing new.
fn is_finding(comment: &Comment) -> bool {
    comment.in_reply_to_id.is_none()
        && (comment.path.is_some() || !is_bot(&comment.user.login))
        && is_actionable(&comment.body)
}

/// Approval-only bodies are not findings: saving them would turn "LGTM" into an architecture convention.
fn is_actionable(body: &str) -> bool {
    const APPROVAL: [&str; 8] = [
        "lgtm",
        "looks good",
        "approved",
        "approve",
        "ship it",
        "thanks",
        "thank you",
        "+1",
    ];
    let text = strip_html_comments(body).trim().to_lowercase();
    if text.is_empty() {
        return false;
    }
    !APPROVAL.iter().any(|word| {
        if text == *word {
            return true;
        }
        let Some(rest) = text.strip_prefix(word) else {
            return false;
        };
        if !rest.starts_with(['!', '.', ',', ' ', ':']) {
            return false;
        }
        // An approval prefix with a short tail ("thanks for the update")
        // is still approval; a whole sentence after it is a finding.
        rest.trim_matches(['!', '.', ',', ' ', ':'])
            .split_whitespace()
            .count()
            <= 3
    })
}

fn strip_html_comments(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn is_bot(login: &str) -> bool {
    login.contains("coderabbit") || login.ends_with("[bot]")
}

/// Lines of prose: no markup, no code blocks, no collapsed sections, and no
/// severity row (`_⚠️ Potential issue_ | _🟠 Major_`, or the same with icons),
/// which every comment of a review bot starts with.
fn prose(body: &str) -> Vec<String> {
    let text = strip_html_comments(body);
    let mut lines = Vec::new();
    let mut in_code = false;
    let mut collapsed = 0_usize;
    for line in text.lines().map(str::trim) {
        if line.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        let closes = line.matches("</details>").count();
        collapsed += line.matches("<details").count();
        let hidden = collapsed > 0;
        collapsed = collapsed.saturating_sub(closes);
        let badge = (line.starts_with('_') && line.ends_with('_'))
            || line.contains("<picture")
            || line.contains("<img");
        if hidden || badge || line.is_empty() || line.starts_with(['#', '>', '<']) {
            continue;
        }
        lines.push(line.to_string());
    }
    lines
}

fn excerpt(body: &str) -> String {
    let lines = prose(body);
    // A bold sentence is the finding itself; labels (`**CWE:** …`) may precede it.
    lines
        .iter()
        .find(|line| line.starts_with("**") && line.ends_with(".**"))
        .or_else(|| lines.first())
        .map_or_else(String::new, |line| {
            line.replace("**", "").chars().take(80).collect()
        })
}

/// Enough of the comment to act on it later without opening the PR.
fn detail(body: &str) -> String {
    prose(body)
        .join("\n")
        .replace("**", "")
        .chars()
        .take(600)
        .collect()
}

fn save(
    args: &PrArgs,
    root: &Path,
    findings: &[Finding],
    categories: &BTreeMap<String, usize>,
    quiet: bool,
) -> CliResult<()> {
    let dir = root.join(format!(".agents/learn/pr-{}", args.number));
    fs::create_dir_all(&dir)?;
    fs::write(
        dir.join("report.json"),
        serde_json::to_string_pretty(findings)?,
    )?;
    let mut drafts = 0;
    for (index, finding) in findings.iter().enumerate() {
        match finding.rung {
            rung if finding.has_draft() => {
                let slug = format!("pr{}-{}-{index}", args.number, finding.category);
                let path = dir.join(format!("{slug}.toml"));
                let scaffold = if rung.starts_with('1') {
                    format!(
                        "# draft from PR #{n}: link two files that drift\nid = \"{slug}\"\nkind = \"value\"\nsource = \"TODO::path\"\ntarget = \"TODO::path\"\ndescription = {excerpt}\n",
                        n = args.number,
                        excerpt = toml::Value::from(finding.excerpt.as_str())
                    )
                } else {
                    check_draft(args.number, &slug, finding)
                };
                fs::write(&path, scaffold)?;
                drafts += 1;
            }
            _ => {}
        }
    }
    let promoted = findings
        .iter()
        .filter(|finding| !finding.rung.starts_with('4'))
        .count();
    let event = serde_json::json!({
        "ts": Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        "event": "pr_review",
        "pr": args.number,
        "findings": findings.len(),
        "promoted": promoted,
        "categories": categories.keys().collect::<Vec<_>>(),
    });
    if let Ok(db_path) = saispace_core::default_db_path() {
        let log = saispace_core::kpi_events_path_for(&db_path);
        if let Some(parent) = log.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut line) = fs::OpenOptions::new().create(true).append(true).open(&log) {
            use std::io::Write as _;
            let _ = writeln!(line, "{event}");
        }
    }
    let memories = persist_memories(args.number, findings)?;
    if quiet {
        return Ok(());
    }
    crate::out!(
        "saved {} drafts in {} · {} memories · {} promoted · event recorded for `sai kpi`",
        drafts,
        dir.strip_prefix(root).unwrap_or(&dir).display(),
        memories,
        promoted
    );
    Ok(())
}

/// A comment that quotes the code it rejects fills the pattern in; any other
/// leaves it to whoever finishes the draft.
fn check_draft(number: u64, slug: &str, finding: &Finding) -> String {
    let rejected = quotes("", &finding.body, &|_| false)
        .rejected
        .into_iter()
        .next();
    let pattern = rejected.map_or_else(|| "TODO".to_string(), |code| code_regex(&code));
    let files = Path::new(&finding.file)
        .extension()
        .and_then(|extension| extension.to_str())
        .map_or_else(
            || "**/*".to_string(),
            |extension| format!("**/*.{extension}"),
        );
    format!(
        "# draft from PR #{number}: describe the repeated pattern\nid = \"{slug}\"\ndescription = {}\nseverity = \"warn\"\nfiles = [{}]\n\n[check]\nkind = \"forbid\"\npattern = {}\n",
        toml::Value::from(finding.excerpt.as_str()),
        toml::Value::from(files),
        toml::Value::from(pattern),
    )
}

/// A stable topic per finding, from its text: the line is missing on outdated
/// comments and moves with every push, and a long path would be cut off with
/// whatever follows it.
fn topic_key(finding: &Finding) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in finding.file.bytes().chain(finding.body.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("review/{}/{hash:016x}", finding.category)
}

/// Rung 4 findings are conventions no link, check or test can hold: they are
/// saved as active memories with a stable topic so a later PR updates the note
/// instead of piling duplicates.
fn persist_memories(number: u64, findings: &[Finding]) -> CliResult<usize> {
    let selected: Vec<&Finding> = findings
        .iter()
        .filter(|finding| finding.rung.starts_with('4'))
        .collect();
    if selected.is_empty() {
        return Ok(0);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let db = Db::open(&default_db_path()?).await?;
        let Some(project) = crate::memory::current_project(&db, true).await? else {
            return Ok(0);
        };
        let mut saved = 0;
        for finding in selected {
            let location = finding
                .location()
                .unwrap_or_else(|| "a review comment".to_string());
            db.save_memory(SaveMemoryInput {
                project_id: Some(project.id),
                project_name: Some(project.name.clone()),
                kind: MemoryKind::Pattern,
                title: if finding.excerpt.is_empty() {
                    format!("PR #{number} review: {}", finding.category)
                } else {
                    finding.excerpt.clone()
                },
                content: format!(
                    "{}\n\nFrom the review of PR #{number} by {} at {location}.",
                    finding.body, finding.author
                ),
                topic_key: Some(topic_key(finding)),
            })
            .await?;
            saved += 1;
        }
        Ok(saved)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(body: &str, path: &str) -> Comment {
        Comment {
            body: body.to_string(),
            path: Some(path.to_string()),
            line: Some(10),
            original_line: None,
            in_reply_to_id: None,
            user: User {
                login: "coderabbitai[bot]".to_string(),
            },
        }
    }

    #[test]
    fn classifies_on_the_lowest_rung() {
        let link = classify(&comment("README still says version 0.1.11", "README.md"));
        assert_eq!(link.rung, "1 link");
        let check = classify(&comment(
            "Please avoid unwrap() here",
            "crates/core/src/x.rs",
        ));
        assert_eq!(check.rung, "2 check");
        let test = classify(&comment("This fails when the value is null", "src/x.rs"));
        assert_eq!(test.rung, "3 test");
        let memory = classify(&comment(
            "This module should own the retry policy",
            "src/x.rs",
        ));
        assert_eq!(memory.rung, "4 memory");
    }

    #[test]
    fn a_draft_forbids_the_code_the_comment_rejects() {
        let quoted = classify(&comment("Use `expect` instead of `unwrap()`.", "src/x.rs"));
        let draft = check_draft(7, "pr7-code-pattern-0", &quoted);
        let rule: saispace_rules::RuleDef = toml::from_str(&draft).expect("draft");
        assert_eq!(rule.files, ["**/*.rs"]);
        assert!(draft.contains("unwrap"), "{draft}");
        let vague = classify(&comment("This naming is odd", "src/x.rs"));
        assert!(check_draft(7, "pr7-code-pattern-1", &vague).contains("TODO"));
    }

    #[test]
    fn parses_every_paginated_page() {
        let text = "[{\"body\":\"avoid unwrap()\",\"path\":\"a.rs\"}]\n[{\"body\":\"add a test\",\"path\":\"b.rs\"}]";
        let comments = parse_pages(text).expect("pages");
        assert_eq!(comments.len(), 2);
        assert_eq!(comments[1].body, "add a test");
    }

    #[test]
    fn approval_bodies_are_not_findings() {
        assert!(!is_actionable("LGTM!"));
        assert!(!is_actionable("Looks good to me"));
        assert!(!is_actionable("<!-- coderabbit-ai-generated:v1 -->"));
        assert!(is_actionable("This panics on an empty list"));
        assert!(is_actionable("<!-- note -->\nThis panics on an empty list"));
        assert!(is_actionable(
            "Thanks for the update. This panics on an empty list."
        ));
        assert!(!is_actionable("Thanks for the update."));
    }

    #[test]
    fn classifies_on_whole_words() {
        for body in [
            "The latest conversion keeps many traces",
            "This anyhow error bubbles up to the caller",
        ] {
            assert_eq!(
                classify(&comment(body, "src/x.rs")).rung,
                "4 memory",
                "{body}"
            );
        }
        assert_eq!(
            classify(&comment("Duplicated branches", "src/x.rs")).rung,
            "2 check"
        );
    }

    #[test]
    fn a_bot_comment_keeps_its_finding_not_its_badge() {
        let body = "_⚠️ Potential issue_ | _🟠 Major_\n\n<details>\n<summary>Script</summary>\nrg foo\n</details>\n\n**Close the pool on `C:\\tmp`.**\n\nThe handle leaks.\n\n```diff\n-a\n+b\n```\n";
        let finding = classify(&comment(body, "src/x.rs"));
        assert_eq!(finding.excerpt, "Close the pool on `C:\\tmp`.");
        assert_eq!(
            finding.body,
            "Close the pool on `C:\\tmp`.\nThe handle leaks."
        );
    }

    #[test]
    fn the_bold_sentence_wins_over_icons_and_labels() {
        let body = "**<picture><img src=\"x.svg\"></picture> Major** · **Security**\n\n**Exposure**\n\n**CWE:** CWE-1\n\n**The save leaves the note public.**\n\nDetails.";
        assert_eq!(excerpt(body), "The save leaves the note public.");
    }

    #[test]
    fn replies_and_bot_walkthroughs_are_not_findings() {
        let opening = comment("This leaks the handle", "src/x.rs");
        assert!(is_finding(&opening));
        let mut reply = comment("Fixed in abc1234, the handle is closed now", "src/x.rs");
        reply.in_reply_to_id = Some(1);
        assert!(!is_finding(&reply));
        let mut walkthrough = comment("## Walkthrough\nThis PR changes many files", "");
        walkthrough.path = None;
        assert!(!is_finding(&walkthrough));
    }

    #[test]
    fn outdated_comments_of_a_file_keep_their_own_topic() {
        let mut first = comment("The module should own the retry policy", "src/x.rs");
        let mut second = comment("The caller should own the timeout", "src/x.rs");
        first.line = None;
        second.line = None;
        assert_ne!(topic_key(&classify(&first)), topic_key(&classify(&second)));
    }

    #[test]
    fn excerpt_skips_html_and_headings() {
        let body = "<!-- review -->\n## Summary\nUse a link for the version.";
        assert!(!excerpt(body).contains("Summary"));
    }
}
