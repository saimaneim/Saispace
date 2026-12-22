use crate::{CliError, CliResult};
use clap::{Args, Subcommand, ValueEnum};
use saispace_rules::{
    Check, Engine, Finding, Report, RuleDef, Severity, evaluate, find_root, fix, load_links,
    load_rules, remove_rule, watchers, write_rule,
};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Args)]
#[allow(clippy::struct_excessive_bools)]
pub struct CheckArgs {
    #[arg(help = "Only these paths (files or folders)")]
    pub paths: Vec<PathBuf>,
    #[arg(help = "Only these rules")]
    #[arg(long = "rule")]
    pub rules: Vec<String>,
    #[arg(help = "JSON output for agents")]
    #[arg(long)]
    pub json: bool,
    #[arg(help = "Fail on warnings too")]
    #[arg(long)]
    pub strict: bool,
    #[arg(help = "Rewrite deterministic link targets before checking")]
    #[arg(long)]
    pub fix: bool,
    #[arg(help = "Only files changed in the working tree")]
    #[arg(long, conflicts_with = "paths")]
    pub changed: bool,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum SeverityArg {
    Error,
    Warn,
}

#[derive(Args)]
pub struct AddArgs {
    #[arg(help = "Lowercase identifier with dashes")]
    #[arg(long)]
    pub id: String,
    #[arg(help = "Message shown to whoever breaks the rule")]
    #[arg(long)]
    pub description: String,
    #[arg(help = "File globs it applies to (repeatable)")]
    #[arg(long = "files", required = true)]
    pub files: Vec<String>,
    #[arg(help = "Excluded globs (repeatable)")]
    #[arg(long = "exclude")]
    pub exclude: Vec<String>,
    #[arg(help = "Regex forbidden on each line")]
    #[arg(long, conflicts_with_all = ["require", "max_lines"])]
    pub forbid: Option<String>,
    #[arg(help = "Stop searching from the line matching this regex (e.g. test modules)")]
    #[arg(long, requires = "forbid")]
    pub stop_at: Option<String>,
    #[arg(help = "Regex that must appear in every file")]
    #[arg(long, conflicts_with = "max_lines")]
    pub require: Option<String>,
    #[arg(help = "Maximum lines per file")]
    #[arg(long)]
    pub max_lines: Option<usize>,
    #[arg(help = "How to fix it")]
    #[arg(long)]
    pub fix: Option<String>,
    #[arg(help = "Context guide (not verified) for `sai context`")]
    #[arg(long)]
    pub guide: Option<String>,
    #[arg(long, value_enum, default_value = "error")]
    pub severity: SeverityArg,
    #[arg(help = "Replace a rule with the same id")]
    #[arg(long)]
    pub force: bool,
}

#[derive(Subcommand)]
pub enum RuleCommand {
    #[command(about = "Add a rule and show how many violations it already finds")]
    Add(Box<AddArgs>),
    #[command(about = "List the rules")]
    List {
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Show a rule as JSON")]
    Show { id: String },
    #[command(about = "Delete a rule")]
    Rm { id: String },
}

#[derive(Args)]
pub struct ContextArgs {
    pub files: Vec<PathBuf>,
    #[arg(long)]
    pub json: bool,
}

fn root() -> CliResult<PathBuf> {
    Ok(find_root(&std::env::current_dir()?))
}

fn absolute(root: &Path, path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| root.join(path), |cwd| cwd.join(path))
    };
    joined.canonicalize().unwrap_or(joined)
}

fn print_findings(findings: &[Finding]) {
    for f in findings {
        let severity = match f.severity {
            Severity::Error => crate::style::red(f.severity.label()),
            Severity::Warn => crate::style::yellow(f.severity.label()),
        };
        crate::out!(
            "{}:{}:{}  {}  [{}] {}",
            crate::style::dim(&f.path),
            f.line,
            f.column,
            severity,
            f.rule,
            f.message
        );
        if !f.snippet.is_empty() {
            crate::out!("    {}", f.snippet);
        }
        if let Some(fix) = &f.fix {
            crate::out!("    fix: {fix}");
        }
    }
}

/// Counts the findings, also when the output is JSON. Never fails the check.
fn record_failures(findings: &[Finding]) {
    if findings.is_empty() {
        return;
    }
    let pairs: Vec<(String, String)> = findings
        .iter()
        .map(|f| (f.rule.clone(), f.path.clone()))
        .collect();
    let Ok(path) = saispace_core::default_db_path() else {
        return;
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let Ok(db) = runtime.block_on(saispace_core::Db::open(&path)) else {
        return;
    };
    let _ = runtime.block_on(db.record_check_failures(&pairs));
}

/// Shows the memory anchored to each failing file, so a rule carries its
/// reason. Never fails the check: a missing or broken database just means no
/// context.
fn explain_findings(findings: &[Finding], root: &Path) {
    if findings.is_empty() {
        return;
    }
    let Ok(path) = saispace_core::default_db_path() else {
        return;
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let Ok(db) = runtime.block_on(saispace_core::Db::open(&path)) else {
        return;
    };
    let mut shown = std::collections::HashSet::new();
    for finding in findings {
        if !shown.insert(finding.path.clone()) {
            continue;
        }
        // Finding paths are relative to the project root, not the CWD.
        let joined = {
            let path = Path::new(&finding.path);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                root.join(path)
            }
        };
        let literal = joined.clone();
        let absolute = joined.canonicalize().unwrap_or(joined);
        let repo = saispace_core::db::memory_anchors::repo_root(&absolute)
            .unwrap_or_else(|| root.to_path_buf());
        // A nested checkout stores paths relative to itself, not to `root`.
        let relative = absolute
            .strip_prefix(&repo)
            .ok()
            .and_then(Path::to_str)
            .map_or_else(|| finding.path.clone(), path_key);
        let mut candidates = vec![(repo, relative)];
        // A file anchor attached through a symlink stores the alias path, not
        // the canonical target, so try the path the finding names as well.
        if let Some(alias_repo) = saispace_core::db::memory_anchors::repo_root(&literal)
            && let Ok(alias_relative) = literal.strip_prefix(&alias_repo)
            && let Some(alias_relative) = alias_relative.to_str()
        {
            let alias_relative = path_key(alias_relative);
            if !candidates.iter().any(|(candidate_repo, path)| {
                candidate_repo == &alias_repo && path == &alias_relative
            }) {
                candidates.push((alias_repo, alias_relative));
            }
        }
        for (candidate_repo, candidate_path) in candidates {
            if let Ok(Some(title)) =
                runtime.block_on(db.memory_for_file(&candidate_repo, &candidate_path))
            {
                crate::out!(
                    "    why: {} {}",
                    title,
                    crate::style::dim(format!("(sai memory search {})", finding.path))
                );
                break;
            }
        }
    }
}

/// The stored path key: Windows separators become `/`, while a Unix filename
/// keeps a literal backslash.
fn path_key(path: &str) -> String {
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.to_string()
    }
}

pub fn check(args: &CheckArgs) -> CliResult<ExitCode> {
    let root = root()?;
    let mut defs = load_rules(&root)?;
    if !args.rules.is_empty() {
        for id in &args.rules {
            if !defs.iter().any(|d| &d.id == id) {
                return Err(CliError::Usage(format!("rule {id} not found")));
            }
        }
        defs.retain(|d| args.rules.contains(&d.id));
    }
    let engine = Engine::new(&defs)?;
    let selected = selected_paths(&root, args)?;
    let report = match &selected {
        // An empty list means "everything" to the engine; no changed file
        // means there is nothing to check.
        Some(paths) if paths.is_empty() => Report {
            files_scanned: 0,
            rules: defs.len(),
            findings: Vec::new(),
        },
        Some(paths) => engine.check_tree(&root, paths),
        None => engine.check_tree(&root, &[]),
    };

    let links = load_links(&root)?;
    if args.fix {
        match fix(&root, &links) {
            Ok(fixed) => {
                for id in fixed {
                    if !args.json {
                        crate::out!("fixed link {id}");
                    }
                }
            }
            Err(err) => {
                eprintln!("warning: autofix skipped: {err}");
            }
        }
    }
    let link_findings = evaluate(&root, &links);

    let failed = report.errors() > 0
        || crate::link::failed(&link_findings, args.strict)
        || (args.strict && report.warnings() > 0);

    record_failures(&report.findings);
    if args.json {
        let mut value = serde_json::to_value(&report)?;
        if let serde_json::Value::Object(map) = &mut value {
            map.insert("links".to_string(), serde_json::to_value(&link_findings)?);
        }
        crate::out!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        print_findings(&report.findings);
        explain_findings(&report.findings, &root);
        crate::link::print_findings(&link_findings);
        let status = if report.findings.is_empty() && link_findings.is_empty() {
            crate::style::green("ok")
        } else if failed {
            crate::style::red("failures")
        } else {
            crate::style::yellow("warnings")
        };
        let link_errors = link_findings
            .iter()
            .filter(|finding| finding.severity == "error")
            .count();
        crate::out!(
            "\n{status}: {} errors, {} warnings · {} link errors · {} rules · {} files",
            crate::style::bold(report.errors() + link_errors),
            crate::style::bold(report.warnings()),
            link_errors,
            report.rules,
            report.files_scanned
        );
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// The files to check, or `None` for the whole tree.
fn selected_paths(root: &Path, args: &CheckArgs) -> CliResult<Option<Vec<PathBuf>>> {
    if args.changed {
        let changed = crate::git::changed_files(root)?
            .ok_or_else(|| CliError::Usage("--changed needs a Git repository".to_string()))?;
        return Ok(Some(changed.iter().map(|path| root.join(path)).collect()));
    }
    if args.paths.is_empty() {
        return Ok(None);
    }
    let real_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let paths: Vec<PathBuf> = args.paths.iter().map(|p| absolute(root, p)).collect();
    for (given, path) in args.paths.iter().zip(&paths) {
        if !path.exists() {
            return Err(CliError::Usage(format!(
                "{} does not exist",
                given.display()
            )));
        }
        if !path.starts_with(&real_root) {
            return Err(CliError::Usage(format!(
                "{} is outside {}",
                given.display(),
                root.display()
            )));
        }
    }
    Ok(Some(paths))
}

pub fn rule(cmd: RuleCommand) -> CliResult<()> {
    let root = root()?;
    match cmd {
        RuleCommand::Add(args) => add(&root, *args),
        RuleCommand::List { json } => {
            let rules = load_rules(&root)?;
            if json {
                crate::out!("{}", serde_json::to_string_pretty(&rules)?);
            } else if rules.is_empty() {
                crate::out!("no rules in {}", saispace_rules::rules_dir(&root).display());
            } else {
                for r in rules {
                    let kind = match &r.check {
                        Some(Check::Forbid { .. }) => "forbids",
                        Some(Check::Require { .. }) => "require",
                        Some(Check::MaxLines { .. }) => "max lines",
                        Some(Check::RefsExist { .. }) => "valid paths",
                        Some(Check::Block { .. }) => "blocks",
                        Some(Check::UnusedSymbols { .. }) => "unused",
                        Some(Check::SetCovered { .. }) => "sets",
                        Some(Check::Element(_)) => "elements",
                        Some(Check::Contrast(_) | Check::CssContrast { .. }) => "contrast",
                        Some(
                            Check::CssLength { .. }
                            | Check::CssLineHeight { .. }
                            | Check::CssScale { .. }
                            | Check::CssRefs { .. },
                        ) => "CSS tokens",
                        None => "guide",
                    };
                    crate::out!(
                        "{:<28} {:<5} {:<11} {}",
                        r.id,
                        r.severity.label(),
                        kind,
                        r.description
                    );
                }
            }
            Ok(())
        }
        RuleCommand::Show { id } => {
            let rules = load_rules(&root)?;
            let rule = rules
                .iter()
                .find(|r| r.id == id)
                .ok_or(saispace_rules::RulesError::NotFound(id))?;
            crate::out!("{}", serde_json::to_string_pretty(rule)?);
            Ok(())
        }
        RuleCommand::Rm { id } => {
            let path = remove_rule(&root, &id)?;
            crate::out!("deleted {}", path.display());
            Ok(())
        }
    }
}

fn add(root: &Path, args: AddArgs) -> CliResult<()> {
    let check = match (args.forbid, args.require, args.max_lines) {
        (Some(pattern), None, None) => Some(Check::Forbid {
            pattern,
            stop_at: args.stop_at,
            multiline: false,
            unless_line: None,
            except: None,
            within: None,
            unless_span: None,
            unless_before: None,
            before_chars: None,
        }),
        (None, Some(pattern), None) => Some(Check::Require { pattern }),
        (None, None, Some(max)) => Some(Check::MaxLines { max }),
        (None, None, None) => None,
        _ => {
            return Err(CliError::Usage(
                "use only one of --forbid, --require or --max-lines".to_string(),
            ));
        }
    };
    let rule = RuleDef {
        id: args.id,
        description: args.description,
        severity: match args.severity {
            SeverityArg::Error => Severity::Error,
            SeverityArg::Warn => Severity::Warn,
        },
        files: args.files,
        exclude: args.exclude,
        only_if: None,
        unless: None,
        check,
        fix: args.fix,
        guide: args.guide,
    };
    let path = write_rule(root, &rule, args.force)?;
    let report = Engine::new(std::slice::from_ref(&rule))?.check_tree(root, &[]);
    crate::out!("saved {}", path.display());
    crate::out!(
        "applies to {} files · {} current violations",
        report.files_scanned,
        report.findings.len()
    );
    print_findings(&report.findings.iter().take(10).cloned().collect::<Vec<_>>());
    Ok(())
}

pub fn context(args: &ContextArgs) -> CliResult<()> {
    if args.files.is_empty() {
        return Err(CliError::Usage("pass at least one file".to_string()));
    }
    let root = root()?;
    let rules = load_rules(&root)?;
    let links = load_links(&root)?;
    let engine = Engine::new(&rules)?;
    let mut out = Vec::new();
    for file in &args.files {
        let abs = absolute(&root, file);
        let rel = abs
            .strip_prefix(&root)
            .unwrap_or(&abs)
            .to_string_lossy()
            .replace('\\', "/");
        let applying: Vec<&RuleDef> = engine.rules_for(&rel);
        let dependent = watchers(&links, &rel);
        let links_json: Vec<serde_json::Value> = dependent
            .iter()
            .map(|link| {
                serde_json::json!({
                    "id": link.id,
                    "kind": link.kind,
                    "target": link.target,
                    "prompt": link.prompt,
                })
            })
            .collect();
        out.push(serde_json::json!({
            "file": rel,
            "rules": applying,
            "links": links_json,
        }));
        if !args.json {
            crate::out!("{rel}");
            if applying.is_empty() {
                crate::out!("  no rules");
            }
            for r in applying {
                crate::out!("  [{}] {}", r.id, r.description);
                if let Some(guide) = &r.guide {
                    for line in guide.lines() {
                        crate::out!("      {line}");
                    }
                }
            }
            for link in dependent {
                let action = if link.is_drift() {
                    format!("review {}: {}", link.target, link.prompt)
                } else {
                    format!("stays in step with {}", link.target)
                };
                crate::out!("  [link:{}] {action}", link.id);
            }
        }
    }
    if args.json {
        crate::out!("{}", serde_json::to_string_pretty(&out)?);
    }
    Ok(())
}
