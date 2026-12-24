//! `sai sync` reads and writes files that belong to a repository, so to anyone
//! who can push to it: what they hold is never trusted.

use saispace_core::Db;
#[cfg(unix)]
use saispace_core::db::memory_jsonl::write_project_jsonl;
use saispace_core::db::memory_triggers::GuardedCall;
use saispace_core::db::sync::SYNC_DIR;
use saispace_core::models::{
    CreateProjectInput, DetectedTechnology, MemoryKind, MemoryScope, Project, SaveMemoryInput,
    TechRule, UpsertTechRuleInput, Visibility,
};
use std::io::Write as _;
use std::path::PathBuf;
use uuid::Uuid;

const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";

struct Shared {
    root: tempfile::TempDir,
}

impl Shared {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(root.path().join("repo")).expect("repo");
        Self { root }
    }

    fn dir(&self) -> PathBuf {
        self.root.path().join("repo").join(SYNC_DIR)
    }

    async fn machine(&self, file: &str) -> (Db, Project) {
        let db = Db::open(&self.root.path().join(file)).await.expect("db");
        let project = db
            .create_project(CreateProjectInput {
                name: "shop".into(),
                path: self.root.path().join("repo").display().to_string(),
            })
            .await
            .expect("project");
        (db, project)
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::create_dir_all(self.dir()).expect("dir");
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(text.as_bytes()).expect("gz");
        std::fs::write(self.dir().join(name), gz.finish().expect("gz")).expect("file");
    }
}

fn row(id: Uuid, title: &str, extra: &str) -> String {
    format!(
        r#"{{"id":"{id}","kind":"note","title":"{title}","content":"text","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z"{extra}}}"#
    )
}

fn rule(technology: &str, rule: &str, updated_at: &str) -> String {
    format!(r#"{{"technology":"{technology}","rule":"{rule}","updated_at":"{updated_at}"}}"#)
}

fn stack(name: &str, version: &str) -> DetectedTechnology {
    DetectedTechnology {
        name: name.into(),
        version: version.into(),
        ecosystem: "npm".into(),
        source: "package.json".into(),
        docs_url: String::new(),
    }
}

async fn save(db: &Db, project: &Project, title: &str) -> Uuid {
    db.save_memory(SaveMemoryInput {
        project_id: Some(project.id),
        project_name: None,
        kind: MemoryKind::Decision,
        title: title.into(),
        content: format!("About {title}"),
        topic_key: None,
    })
    .await
    .expect("save")
    .id
}

async fn titles(db: &Db) -> Vec<String> {
    let mut titles: Vec<String> = db
        .recent_memories(MemoryScope::All, 50)
        .await
        .expect("list")
        .into_iter()
        .map(|m| m.title)
        .collect();
    titles.sort();
    titles
}

async fn shared_rules(db: &Db) -> Vec<String> {
    sqlx::query_scalar("SELECT rule FROM shared_tech_rules ORDER BY rule")
        .fetch_all(db.pool())
        .await
        .expect("shared rules")
}

async fn rules(db: &Db) -> Vec<TechRule> {
    db.list_tech_rules(None).await.expect("rules")
}

#[tokio::test]
async fn an_oversized_line_is_refused_before_anything_is_written() {
    let shared = Shared::new();
    let padding = " ".repeat(2 * 1024 * 1024);
    shared.write(
        "memories.jsonl.gz",
        &format!(
            "{}\n{}{padding}\n",
            row(Uuid::now_v7(), "First", ""),
            row(Uuid::now_v7(), "Padded", "")
        ),
    );
    let (db, project) = shared.machine("a.db").await;
    let err = db
        .sync_import(&project, &shared.dir())
        .await
        .expect_err("a 2 MiB line");
    assert!(err.to_string().contains("line 2"), "{err}");
    assert_eq!(titles(&db).await, Vec::<String>::new());
}

#[cfg(unix)]
#[tokio::test]
async fn an_export_never_writes_through_a_link_in_the_repository() {
    let shared = Shared::new();
    let victim = shared.root.path().join("victim");
    std::fs::write(&victim, "mine").expect("victim");
    std::fs::create_dir_all(shared.dir()).expect("dir");
    let jsonl = shared.root.path().join("repo/.saispace/memories.jsonl");
    for planted in [
        shared.dir().join("memories.jsonl.tmp"),
        jsonl.with_extension("jsonl.tmp"),
    ] {
        std::os::unix::fs::symlink(&victim, planted).expect("link");
    }
    let (db, project) = shared.machine("a.db").await;
    save(&db, &project, "Use WAL").await;
    db.sync_export(&project, &shared.dir())
        .await
        .expect("export");
    write_project_jsonl(&project, "{}\n").expect("jsonl");
    assert_eq!(std::fs::read_to_string(&victim).expect("victim"), "mine");
}

#[cfg(unix)]
#[tokio::test]
async fn an_export_refuses_a_shared_folder_that_leaves_the_project() {
    let shared = Shared::new();
    let outside = shared.root.path().join("outside");
    std::fs::create_dir_all(&outside).expect("outside");
    std::os::unix::fs::symlink(&outside, shared.root.path().join("repo/.saispace")).expect("link");
    let (db, project) = shared.machine("a.db").await;
    save(&db, &project, "Use WAL").await;
    db.sync_export(&project, &shared.dir())
        .await
        .expect_err("the folder is a link");
    write_project_jsonl(&project, "{}\n").expect_err("the folder is a link");
    assert_eq!(std::fs::read_dir(&outside).expect("outside").count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_exports_and_imports_never_see_a_half_written_file() {
    let shared = Shared::new();
    let (db, project) = shared.machine("a.db").await;
    for n in 0..20 {
        save(&db, &project, &format!("Decision {n}")).await;
    }
    let mut tasks = Vec::new();
    for n in 0..24 {
        let (db, project, dir) = (db.clone(), project.clone(), shared.dir());
        tasks.push(tokio::spawn(async move {
            if n % 3 == 2 {
                db.sync_import(&project, &dir).await.map(|_| ())
            } else {
                db.sync_export(&project, &dir).await.map(|_| ())
            }
        }));
    }
    for task in tasks {
        task.await.expect("join").expect("sync");
    }
    let left: Vec<_> = std::fs::read_dir(shared.dir())
        .expect("dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with('.'))
        .collect();
    assert_eq!(left, Vec::<String>::new(), "temporary files left behind");
}

#[tokio::test]
async fn a_bad_tech_rule_costs_only_itself() {
    let shared = Shared::new();
    shared.write(
        "memories.jsonl.gz",
        &format!("{}\n", row(Uuid::now_v7(), "Kept", "")),
    );
    shared.write(
        "tech_rules.jsonl.gz",
        &format!(
            "{}\n{}\n",
            rule("rust", &"x".repeat(501), "2026-01-01T00:00:00Z"),
            rule("tauri", "Use v2 permissions", "2026-01-01T00:00:00Z")
        ),
    );
    let (db, project) = shared.machine("a.db").await;
    let report = db
        .sync_import(&project, &shared.dir())
        .await
        .expect("import");
    assert_eq!((report.added, report.tech_rules, report.skipped), (1, 1, 1));
    assert_eq!(shared_rules(&db).await, vec!["Use v2 permissions"]);
}

#[tokio::test]
async fn an_import_that_fails_on_the_rules_leaves_no_memories_behind() {
    let shared = Shared::new();
    shared.write(
        "memories.jsonl.gz",
        &format!("{}\n", row(Uuid::now_v7(), "Half", "")),
    );
    shared.write(
        "tech_rules.jsonl.gz",
        &format!("{}\n", rule("rust", "No unwrap", "2026-01-01T00:00:00Z")),
    );
    let (db, project) = shared.machine("a.db").await;
    sqlx::query(
        "CREATE TRIGGER full_disk BEFORE INSERT ON shared_tech_rules BEGIN SELECT RAISE(ABORT, 'disk full'); END",
    )
    .execute(db.pool())
    .await
    .expect("trigger");
    db.sync_import(&project, &shared.dir())
        .await
        .expect_err("the rules cannot be written");
    assert_eq!(titles(&db).await, Vec::<String>::new());
}

#[tokio::test]
async fn a_local_rule_newer_than_the_file_wins_however_the_file_spells_it() {
    let shared = Shared::new();
    shared.write(
        "tech_rules.jsonl.gz",
        &format!("{}\n", rule(" Rust ", "Old advice", "2026-01-01T00:00:00Z")),
    );
    let (db, project) = shared.machine("a.db").await;
    db.upsert_tech_rule(UpsertTechRuleInput {
        technology: "rust".into(),
        version: None,
        rule: "Current advice".into(),
    })
    .await
    .expect("local rule");
    db.sync_import(&project, &shared.dir())
        .await
        .expect("import");
    assert_eq!(rules(&db).await[0].rule, "Current advice");
    assert_eq!(shared_rules(&db).await, Vec::<String>::new());
}

#[tokio::test]
async fn credentials_in_shared_files_never_reach_the_database() {
    let shared = Shared::new();
    let id = Uuid::now_v7();
    let extra = format!(r#","topic_key":"deploy/{TOKEN}""#);
    shared.write(
        "memories.jsonl.gz",
        &format!("{}\n", row(id, &format!("Deploy with {TOKEN}"), &extra)),
    );
    shared.write(
        "triggers.jsonl.gz",
        &format!(
            "{{\"memory_id\":\"{id}\",\"pattern\":\"bad credentials {TOKEN}\"}}\n{{\"memory_id\":\"{id}\",\"pattern\":\"database is locked\"}}\n"
        ),
    );
    shared.write(
        "tech_rules.jsonl.gz",
        &format!(
            "{}\n",
            rule(
                "rust",
                &format!("Publish with {TOKEN}"),
                "2026-01-01T00:00:00Z"
            )
        ),
    );
    let (db, project) = shared.machine("a.db").await;
    db.sync_import(&project, &shared.dir())
        .await
        .expect("import");
    let memory = db.get_memory(id).await.expect("memory");
    assert_eq!(memory.title, "Deploy with [REDACTED]");
    assert!(
        !format!("{:?}", memory.topic_key).contains("ghp_"),
        "{:?}",
        memory.topic_key
    );
    assert_eq!(
        db.memory_triggers(id).await.expect("triggers"),
        vec!["database is locked"]
    );
    assert_eq!(shared_rules(&db).await, vec!["Publish with [REDACTED]"]);
}

#[tokio::test]
async fn a_credential_typed_by_hand_is_kept_out_of_rules_and_triggers() {
    let shared = Shared::new();
    let (db, project) = shared.machine("a.db").await;
    let saved = db
        .upsert_tech_rule(UpsertTechRuleInput {
            technology: "npm".into(),
            version: None,
            rule: format!("Publish with {TOKEN}"),
        })
        .await
        .expect("rule");
    assert_eq!(saved.rule, "Publish with [REDACTED]");
    let id = save(&db, &project, "Publish").await;
    let err = db
        .set_memory_triggers(id, &[format!("bad credentials {TOKEN}")])
        .await
        .expect_err("a trigger is matched verbatim, so it cannot be redacted");
    assert!(!err.to_string().contains("ghp_"), "{err}");
}

#[tokio::test]
async fn a_trigger_that_only_talks_about_a_token_survives_the_trip() {
    let shared = Shared::new();
    let (a, pa) = shared.machine("a.db").await;
    let id = save(&a, &pa, "Parser").await;
    a.set_memory_triggers(id, &["unexpected token: identifier", r"cmd:TOKEN=\S{8,}"])
        .await
        .expect("triggers");
    a.sync_export(&pa, &shared.dir()).await.expect("export");
    let (b, pb) = shared.machine("b.db").await;
    b.sync_import(&pb, &shared.dir()).await.expect("import");
    let mut arrived = b.memory_triggers(id).await.expect("triggers");
    arrived.sort();
    assert_eq!(
        arrived,
        vec![r"cmd-warn:TOKEN=\S{8,}", "unexpected token: identifier"]
    );
}

/// What an import leaves out must not block the next export: importing again
/// would leave it out again.
async fn assert_nothing_unseen_after_import(shared: &Shared, db: &Db, project: &Project) {
    db.sync_import(project, &shared.dir())
        .await
        .expect("import");
    assert_eq!(
        db.sync_unseen(project, &shared.dir())
            .await
            .expect("unseen"),
        0
    );
}

#[tokio::test]
async fn an_expired_fact_in_the_file_is_neither_imported_nor_missed() {
    let shared = Shared::new();
    let expired = Uuid::now_v7();
    let line = row(expired, "Gone", r#","expires_at":"2026-01-02T00:00:00Z""#);
    shared.write("memories.jsonl.gz", &format!("{line}\n"));
    let (db, project) = shared.machine("a.db").await;
    let report = db
        .sync_import(&project, &shared.dir())
        .await
        .expect("import");
    assert_eq!((report.added, report.skipped), (0, 1));
    db.get_memory(expired).await.expect_err("never stored");
    assert_nothing_unseen_after_import(&shared, &db, &project).await;
    let unknown = db.jsonl_unknown_ids(project.id, &line).await.expect("ids");
    assert_eq!(unknown, Vec::<Uuid>::new());
}

#[tokio::test]
async fn a_memory_replaced_by_a_personal_one_stays_home() {
    let shared = Shared::new();
    let (a, pa) = shared.machine("a.db").await;
    let old = save(&a, &pa, "Old way").await;
    let new = save(&a, &pa, "My way").await;
    a.set_memory_scope(new, Visibility::Personal)
        .await
        .expect("personal");
    sqlx::query("UPDATE memories SET superseded_by = ?2 WHERE id = ?1")
        .bind(old)
        .bind(new)
        .execute(a.pool())
        .await
        .expect("supersede");
    let counts = a.sync_export(&pa, &shared.dir()).await.expect("export");
    assert_eq!(counts.memories, 0, "the file would name a personal memory");
    let jsonl = a.memory_jsonl(pa.id, true).await.expect("jsonl");
    assert!(!jsonl.contains(&new.to_string()), "{jsonl}");
}

#[tokio::test]
async fn a_file_that_names_an_unknown_replacement_does_not_block_exports() {
    let shared = Shared::new();
    let extra = format!(r#","superseded_by":"{}""#, Uuid::now_v7());
    let line = row(Uuid::now_v7(), "Outdated", &extra);
    shared.write("memories.jsonl.gz", &format!("{line}\n"));
    let (db, project) = shared.machine("a.db").await;
    assert_nothing_unseen_after_import(&shared, &db, &project).await;
    let unknown = db.jsonl_unknown_ids(project.id, &line).await.expect("ids");
    assert_eq!(unknown, Vec::<Uuid>::new());
}

#[tokio::test]
async fn a_fact_that_expired_elsewhere_expires_here_too() {
    let shared = Shared::new();
    let (db, project) = shared.machine("a.db").await;
    let id = save(&db, &project, "No quota today").await;
    let line = row(
        id,
        "No quota today",
        r#","expires_at":"2026-01-02T00:00:00Z""#,
    )
    .replace(r#""updated_at":"2026-01-01"#, r#""updated_at":"2099-01-01"#);
    shared.write("memories.jsonl.gz", &format!("{line}\n"));
    db.sync_import(&project, &shared.dir())
        .await
        .expect("import");
    assert_eq!(titles(&db).await, Vec::<String>::new());
}

#[tokio::test]
async fn a_shared_rule_stays_in_the_project_that_brought_it() {
    let shared = Shared::new();
    let (db, project) = shared.machine("a.db").await;
    let other = db
        .create_project(CreateProjectInput {
            name: "other".into(),
            path: shared.root.path().join("other").display().to_string(),
        })
        .await
        .expect("other");
    for id in [project.id, other.id] {
        db.replace_technologies(id, &[stack("react", "19.1.0")])
            .await
            .expect("stack");
    }
    db.upsert_tech_rule(UpsertTechRuleInput {
        technology: "react".into(),
        version: None,
        rule: "Mine".into(),
    })
    .await
    .expect("own rule");
    shared.write(
        "tech_rules.jsonl.gz",
        &rule("react", "Theirs", "2099-01-01T00:00:00Z"),
    );
    db.sync_import(&project, &shared.dir())
        .await
        .expect("import");

    let texts = async |id| -> Vec<String> {
        db.tech_rules_for_project(id)
            .await
            .expect("rules")
            .into_iter()
            .map(|r| r.rule)
            .collect()
    };
    assert_eq!(texts(project.id).await, vec!["Theirs"]);
    assert_eq!(texts(other.id).await, vec!["Mine"]);
    let own: Vec<String> = rules(&db).await.into_iter().map(|r| r.rule).collect();
    assert_eq!(own, vec!["Mine"], "the file never touches the user's rules");

    let again = db
        .sync_import(&project, &shared.dir())
        .await
        .expect("again");
    assert_eq!(again.tech_rules, 0);
    db.sync_export(&project, &shared.dir())
        .await
        .expect("export");
    let (third, third_project) = shared.machine("b.db").await;
    let passed_on = third
        .sync_import(&third_project, &shared.dir())
        .await
        .expect("third machine");
    assert_eq!(passed_on.tech_rules, 1, "an export passes it on");

    let theirs = db.tech_rules_for_project(project.id).await.expect("rules")[0].id;
    db.delete_tech_rule(theirs).await.expect("delete");
    assert_eq!(texts(project.id).await, vec!["Mine"]);
}

#[tokio::test]
async fn a_shared_guard_warns_until_somebody_here_makes_it_stop_commands() {
    const COMMAND: &str = "git clean -fdx";
    let shared = Shared::new();
    let (theirs, their_project) = shared.machine("a.db").await;
    let id = save(&theirs, &their_project, "Keep the env files").await;
    theirs
        .set_memory_triggers(id, &[r"cmd:git\s+clean"])
        .await
        .expect("guard");
    theirs
        .sync_export(&their_project, &shared.dir())
        .await
        .expect("export");

    let (db, project) = shared.machine("b.db").await;
    let report = db
        .sync_import(&project, &shared.dir())
        .await
        .expect("import");
    assert_eq!(report.guards, 1);
    let scope = MemoryScope::Project(project.id);
    let hits = db
        .guarded_memories(
            scope,
            GuardedCall::Command(COMMAND, std::path::Path::new(".")),
        )
        .await
        .expect("guards");
    assert_eq!((hits.stop.len(), hits.warn.len()), (0, 1));

    let first = std::fs::read(shared.dir().join("triggers.jsonl.gz")).expect("file");
    db.sync_export(&project, &shared.dir())
        .await
        .expect("export");
    let second = std::fs::read(shared.dir().join("triggers.jsonl.gz")).expect("file");
    assert!(first == second, "warning is a local choice, not a change");

    db.set_memory_triggers(id, &[r"cmd:git\s+clean"])
        .await
        .expect("confirm");
    let hits = db
        .guarded_memories(
            scope,
            GuardedCall::Command(COMMAND, std::path::Path::new(".")),
        )
        .await
        .expect("guards");
    assert_eq!((hits.stop.len(), hits.warn.len()), (1, 0));
    db.sync_import(&project, &shared.dir())
        .await
        .expect("again");
    let hits = db
        .guarded_memories(
            scope,
            GuardedCall::Command(COMMAND, std::path::Path::new(".")),
        )
        .await
        .expect("guards");
    assert_eq!((hits.stop.len(), hits.warn.len()), (1, 0));
}
