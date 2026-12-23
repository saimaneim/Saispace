use saispace_core::Db;
use saispace_core::models::{AnchorState, CreateProjectInput, MemoryKind, SaveMemoryInput};
use std::process::Command;

fn git(dir: &std::path::Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@e.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@e.com")
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?}");
}

fn commit(dir: &std::path::Path, message: &str, file: &str) {
    let path = dir.join(file);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("dirs");
    }
    std::fs::write(path, "x\n").expect("write");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", message]);
}

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            // Git exports these to hooks; inheriting them would init and
            // commit into the repository running the tests.
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .expect("git")
            .success()
    );
    dir
}

#[tokio::test]
async fn conventional_commits_become_anchored_memories_once() {
    let repo = repo();
    commit(repo.path(), "fix: guard the empty port", "port.rs");
    commit(
        repo.path(),
        "feat: add the retry budget\n\nDecision: one minute, not two.\nGotcha: the clock is monotonic.",
        "retry.rs",
    );

    let db = Db::open(&repo.path().join("saispace.db"))
        .await
        .expect("db");
    let project = db
        .create_project(CreateProjectInput {
            name: "app".to_string(),
            path: repo.path().display().to_string(),
        })
        .await
        .expect("project");

    let report = db
        .capture_commits(repo.path(), Some(project.id), Some("app"), 10)
        .await
        .expect("capture");
    assert_eq!(report.commits, 2);
    assert_eq!(report.saved, 2, "{report:?}");

    let memories = db
        .recent_memories(saispace_core::MemoryScope::Project(project.id), 10)
        .await
        .expect("memories");
    let kinds: Vec<MemoryKind> = memories.iter().map(|m| m.kind).collect();
    assert!(kinds.contains(&MemoryKind::Bugfix), "{kinds:?}");
    assert!(kinds.contains(&MemoryKind::Decision), "{kinds:?}");
    let decision = memories
        .iter()
        .find(|m| m.kind == MemoryKind::Decision)
        .expect("decision");
    assert!(
        decision.content.contains("Decision: one minute"),
        "{}",
        decision.content
    );
    let anchors = db.memory_anchors(decision.id).await.expect("anchors");
    assert_eq!(anchors.len(), 1, "{anchors:?}");

    // Running it again updates the same rows: no duplicates.
    let again = db
        .capture_commits(repo.path(), Some(project.id), Some("app"), 10)
        .await
        .expect("capture again");
    assert_eq!(again.saved, 0, "{again:?}");
    let count = db
        .recent_memories(saispace_core::MemoryScope::Project(project.id), 10)
        .await
        .expect("memories")
        .len();
    assert_eq!(count, 2);
}

#[tokio::test]
async fn a_failing_rule_is_explained_by_its_memory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = repo();
    let db = Db::open(&dir.path().join("s.db")).await.expect("db");
    assert!(
        db.memory_for_file(root.path(), "src/a.rs")
            .await
            .expect("lookup")
            .is_none()
    );

    let memory = db
        .save_memory(saispace_core::SaveMemoryInput {
            project_id: None,
            project_name: None,
            kind: MemoryKind::Bugfix,
            title: "Unwrap panics on empty rows".to_string(),
            content: "Use expect with a message.".to_string(),
            topic_key: None,
        })
        .await
        .expect("save");
    commit(root.path(), "feat: seed", "src/a.rs");
    db.set_memory_anchors(memory.id, root.path(), &["src/a.rs".to_string()], "HEAD")
        .await
        .expect("anchor");
    assert_eq!(
        db.memory_for_file(root.path(), "src/a.rs")
            .await
            .expect("lookup")
            .as_deref(),
        Some("Unwrap panics on empty rows")
    );
}

#[tokio::test]
async fn a_git_captured_deletion_stays_deleted_when_the_file_returns() {
    let repo = repo();
    commit(repo.path(), "feat: add a", "a.rs");
    git(repo.path(), &["rm", "-q", "a.rs"]);
    git(repo.path(), &["commit", "-qm", "fix: delete a"]);
    let deleted_at =
        saispace_core::db::memory_anchors::head_commit(repo.path()).expect("deletion commit");
    commit(repo.path(), "feat: restore a", "a.rs");

    let db = Db::open(&repo.path().join("saispace.db"))
        .await
        .expect("db");
    let memory = db
        .save_memory(SaveMemoryInput {
            project_id: None,
            project_name: None,
            kind: MemoryKind::Bugfix,
            title: "The file is gone".to_string(),
            content: "a.rs was deleted on purpose.".to_string(),
            topic_key: None,
        })
        .await
        .expect("save");
    db.set_memory_anchors_at_commit(memory.id, repo.path(), &["a.rs".to_string()], &deleted_at)
        .await
        .expect("capture anchor");

    let anchors = db.memory_anchors(memory.id).await.expect("anchors");
    assert_eq!(anchors.len(), 1, "{anchors:?}");
    assert_eq!(anchors[0].baseline_kind, "commit");
    assert_eq!(anchors[0].blob_sha, None);
    let live = db.memory_anchors_live(memory.id).await.expect("live");
    assert_ne!(
        live[0].state,
        AnchorState::Fresh,
        "a recreated file must not make the captured deletion fresh"
    );
}

#[tokio::test]
async fn reads_every_commit_of_a_short_history() {
    let repo = repo();
    commit(repo.path(), "fix: one", "a.rs");
    commit(repo.path(), "feat: two", "b.rs");
    let commits = saispace_core::db::capture::recent_commits(repo.path(), 10).expect("log");
    assert_eq!(commits.len(), 2, "{commits:#?}");
    assert_eq!(commits[0].subject, "feat: two");
    assert_eq!(commits[1].subject, "fix: one");
}

#[cfg(unix)]
#[tokio::test]
async fn a_captured_symlink_keeps_its_commit_blob() {
    let repo = repo();
    std::fs::create_dir_all(repo.path().join("store")).expect("dirs");
    std::fs::write(repo.path().join("store/keep.txt"), "keep\n").expect("write");
    std::os::unix::fs::symlink("store", repo.path().join("link")).expect("link");
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-qm", "fix: keep the store link"]);

    let db = Db::open(&repo.path().join("saispace.db"))
        .await
        .expect("db");
    let project = db
        .create_project(CreateProjectInput {
            name: "app".to_string(),
            path: repo.path().display().to_string(),
        })
        .await
        .expect("project");
    db.capture_commits(repo.path(), Some(project.id), Some("app"), 10)
        .await
        .expect("capture");
    let memory = db
        .recent_memories(saispace_core::MemoryScope::Project(project.id), 10)
        .await
        .expect("memories")
        .into_iter()
        .find(|memory| memory.title.contains("store link"))
        .expect("memory");
    let anchors = db.memory_anchors(memory.id).await.expect("anchors");
    let link = anchors
        .iter()
        .find(|anchor| anchor.file_path == "link")
        .expect("link anchor");
    assert_eq!(link.baseline_kind, "commit");
    assert!(link.blob_sha.is_some(), "{link:?}");
    assert_eq!(
        db.anchor_states(&[memory.id])
            .await
            .expect("states")
            .get(&memory.id),
        Some(&AnchorState::Fresh)
    );
}
