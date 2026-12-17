use chrono::{NaiveDate, Utc};
use saispace_core::git_history::REPO_ENV_VARS;
use saispace_core::models::{
    CreateProjectInput, MemoryKind, SaveMemoryInput, TimelineDay, TimelineItem, TimelineKind,
};
use saispace_core::{CoreError, Db};
use std::path::Path;
use std::process::Command;
use uuid::Uuid;

fn git(dir: &Path, date: &str, args: &[&str]) {
    let mut command = Command::new("git");
    for var in REPO_ENV_VARS {
        command.env_remove(var);
    }
    let status = command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .status()
        .expect("git should run");
    assert!(status.success(), "git {args:?} failed");
}

fn commit_file(dir: &Path, date: &str, file: &str, message: &[&str]) {
    std::fs::write(dir.join(file), format!("{file} {date}\n")).expect("write file");
    git(dir, date, &["add", file]);
    let mut args = vec!["commit", "--quiet"];
    for paragraph in message {
        args.extend(["-m", paragraph]);
    }
    git(dir, date, &args);
}

async fn setup_db() -> Db {
    let db = Db::connect_in_memory().await.expect("in-memory db");
    db.migrate().await.expect("migrations");
    db
}

fn day<'a>(days: &'a [TimelineDay], date: &str) -> &'a TimelineDay {
    let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").expect("date");
    days.iter()
        .find(|d| d.date == date)
        .unwrap_or_else(|| panic!("missing day {date}"))
}

fn titled<'a>(day: &'a TimelineDay, title: &str) -> &'a TimelineItem {
    day.items
        .iter()
        .find(|item| item.title == title)
        .unwrap_or_else(|| panic!("missing item {title} in {:?}", day.items))
}

/// Main line: a direct commit, a merged PR (with a hidden branch commit), a
/// squashed PR, a sync merge, a direct commit and an annotated release tag.
fn build_repo(dir: &Path) {
    let d1 = "2026-11-01T10:00:00Z";
    let d2 = "2026-11-02T10:00:00Z";
    let d3 = "2026-11-03T12:00:00Z";
    git(dir, d1, &["init", "--quiet", "-b", "main"]);
    git(
        dir,
        d1,
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:acme/facturas.git",
        ],
    );
    commit_file(dir, d1, "README.md", &["chore: initial commit"]);

    git(dir, d2, &["checkout", "--quiet", "-b", "export"]);
    commit_file(dir, d2, "export.rs", &["wip export"]);
    git(dir, d2, &["checkout", "--quiet", "main"]);
    git(
        dir,
        d2,
        &[
            "merge",
            "--quiet",
            "--no-ff",
            "export",
            "-m",
            "Merge pull request #2 from acme/export",
            "-m",
            "feat: exportar facturas en PDF",
        ],
    );

    commit_file(
        dir,
        d3,
        "totals.rs",
        &["fix(billing): round invoice totals (#3)"],
    );
    git(dir, d3, &["checkout", "--quiet", "-b", "sync"]);
    commit_file(dir, d3, "sync.txt", &["sync work"]);
    git(dir, d3, &["checkout", "--quiet", "main"]);
    git(
        dir,
        d3,
        &[
            "merge",
            "--quiet",
            "--no-ff",
            "sync",
            "-m",
            "Merge branch 'sync' into main",
        ],
    );
    commit_file(dir, d3, "tidy.rs", &["refactor: tidy modules"]);
    git(dir, d3, &["tag", "-a", "v0.1.0", "-m", "Primera beta"]);
}

/// A project at `dir` with a decision and a plain note.
async fn seed_project(db: &Db, dir: &Path) -> Uuid {
    let project = db
        .create_project(CreateProjectInput {
            name: "facturas".to_string(),
            path: dir.display().to_string(),
        })
        .await
        .expect("create project");
    for (kind, title) in [
        (MemoryKind::Decision, "Generar los PDF con Typst"),
        (MemoryKind::Note, "Nota suelta"),
    ] {
        db.save_memory(SaveMemoryInput {
            project_id: Some(project.id),
            project_name: None,
            kind,
            title: title.to_string(),
            content: "What: x".to_string(),
            topic_key: None,
        })
        .await
        .expect("save memory");
    }
    project.id
}

/// Builds a repo whose main line mixes a merged PR, a squashed PR, a sync
/// merge, a direct commit and an annotated release tag, plus a decision, and
/// checks the timeline reads like a changelog.
#[tokio::test]
async fn timeline_mixes_decisions_and_first_parent_git_history() {
    let repo = tempfile::tempdir().expect("tempdir");
    let dir = repo.path();
    let db = setup_db().await;
    let project_id = seed_project(&db, dir).await;
    build_repo(dir);

    let days = db
        .project_timeline(project_id, &Utc)
        .await
        .expect("timeline");

    let dates: Vec<String> = days.iter().map(|d| d.date.to_string()).collect();
    let today = Utc::now().date_naive().to_string();
    assert_eq!(
        dates,
        vec![today.as_str(), "2026-11-03", "2026-11-02", "2026-11-01"]
    );

    let today_items = &days[0];
    let decision = titled(today_items, "Generar los PDF con Typst");
    assert_eq!(decision.kind, TimelineKind::Memory);
    assert_eq!(decision.label.as_deref(), Some("Decision"));
    assert!(today_items.items.iter().all(|i| i.title != "Nota suelta"));

    let release_day = day(&days, "2026-11-03");
    let titles: Vec<&str> = release_day.items.iter().map(|i| i.title.as_str()).collect();
    assert_eq!(titles.len(), 3, "sync merge must be skipped: {titles:?}");
    let release = titled(release_day, "v0.1.0");
    assert_eq!(release.kind, TimelineKind::Release);
    assert_eq!(release.detail.as_deref(), Some("Primera beta"));
    assert_eq!(
        release.link.as_deref(),
        Some("https://github.com/acme/facturas/releases/tag/v0.1.0")
    );
    let fix = titled(release_day, "Round invoice totals");
    assert_eq!(fix.label.as_deref(), Some("Fix"));
    assert_eq!(fix.pr, Some(3));
    assert_eq!(
        fix.link.as_deref(),
        Some("https://github.com/acme/facturas/pull/3")
    );
    assert_eq!(fix.files, vec!["totals.rs"]);
    let tidy = titled(release_day, "Tidy modules");
    assert_eq!(tidy.label.as_deref(), Some("Internal"));
    let tidy_hash = tidy.hash.as_deref().expect("hash");
    assert_eq!(tidy_hash.len(), 7);
    assert!(tidy.link.as_deref().is_some_and(|l| l.starts_with(&format!(
        "https://github.com/acme/facturas/commit/{tidy_hash}"
    ))));

    let merge_day = day(&days, "2026-11-02");
    assert_eq!(merge_day.items.len(), 1, "branch commits stay hidden");
    let merged = &merge_day.items[0];
    assert_eq!(merged.title, "Exportar facturas en PDF");
    assert_eq!(merged.label.as_deref(), Some("New"));
    assert_eq!(merged.pr, Some(2));
    assert_eq!(merged.files, vec!["export.rs"]);

    let first = day(&days, "2026-11-01");
    assert_eq!(first.items[0].label.as_deref(), Some("Maintenance"));
    assert_eq!(first.items[0].title, "Initial commit");
}

#[tokio::test]
async fn timeline_without_git_shows_decisions_and_unknown_project_fails() {
    let folder = tempfile::tempdir().expect("tempdir");
    let db = setup_db().await;
    let project = db
        .create_project(CreateProjectInput {
            name: "sin-git".to_string(),
            path: folder.path().display().to_string(),
        })
        .await
        .expect("create project");
    db.save_memory(SaveMemoryInput {
        project_id: Some(project.id),
        project_name: None,
        kind: MemoryKind::Decision,
        title: "Lanzar".to_string(),
        content: "What: x".to_string(),
        topic_key: None,
    })
    .await
    .expect("decision");

    let days = db
        .project_timeline(project.id, &Utc)
        .await
        .expect("timeline");
    assert_eq!(days.len(), 1);
    assert_eq!(days[0].items.len(), 1);
    assert_eq!(days[0].items[0].kind, TimelineKind::Memory);

    let missing = db.project_timeline(Uuid::now_v7(), &Utc).await;
    assert!(matches!(missing, Err(CoreError::NotFound { .. })));
}
