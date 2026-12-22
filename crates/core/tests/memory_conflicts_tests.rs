use chrono::{Duration, Utc};
use saispace_core::models::{
    CreateProjectInput, Memory, MemoryKind, MemoryScope, Project, SaveMemoryInput,
};
use saispace_core::{ConflictReason, Db};

async fn setup() -> (Db, Project) {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    let project = db
        .create_project(CreateProjectInput {
            name: "app".into(),
            path: "/p/app".into(),
        })
        .await
        .expect("project");
    (db, project)
}

async fn save(db: &Db, project: &Project, title: &str, content: &str) -> Memory {
    save_with(db, Some(project), title, content, None).await
}

async fn save_with(
    db: &Db,
    project: Option<&Project>,
    title: &str,
    content: &str,
    topic: Option<&str>,
) -> Memory {
    db.save_memory(SaveMemoryInput {
        project_id: project.map(|p| p.id),
        project_name: None,
        kind: MemoryKind::Decision,
        title: title.into(),
        content: content.into(),
        topic_key: topic.map(str::to_string),
    })
    .await
    .expect("save")
}

async fn conflicts(db: &Db, project: &Project) -> Vec<saispace_core::MemoryConflict> {
    db.memory_conflicts(MemoryScope::Project(project.id), 20)
        .await
        .expect("conflicts")
}

#[tokio::test]
async fn opposite_rules_in_spanish_conflict() {
    let (db, project) = setup().await;
    let yes = save(&db, &project, "Usar biome para formatear", "Rápido.").await;
    let no = save(
        &db,
        &project,
        "No usar biome para formatear",
        "Rompe el CI.",
    )
    .await;

    let found = conflicts(&db, &project).await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].reason, ConflictReason::OppositePolarity);
    assert_eq!(
        (found[0].a.id, found[0].b.id),
        (no.id, yes.id),
        "newer first"
    );
}

#[tokio::test]
async fn opposite_rules_in_english_and_accents_conflict() {
    let (db, project) = setup().await;
    save(&db, &project, "Always run migrations on startup", "x").await;
    save(&db, &project, "Never run migrations on startup", "y").await;
    save(&db, &project, "Siempre revisar la configuración", "a").await;
    save(&db, &project, "Jamás revisar la configuracion", "b").await;

    let found = conflicts(&db, &project).await;
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(
        found
            .iter()
            .all(|c| c.reason == ConflictReason::OppositePolarity)
    );
}

#[tokio::test]
async fn opposite_rules_about_one_file_conflict() {
    let (db, project) = setup().await;
    save(
        &db,
        &project,
        "Siempre editar a mano el lockfile",
        "Ver bun.lock",
    )
    .await;
    save(
        &db,
        &project,
        "Nunca tocar dependencias",
        "bun.lock se regenera",
    )
    .await;

    let found = conflicts(&db, &project).await;
    assert_eq!(found.len(), 1, "{found:?}");
}

#[tokio::test]
async fn a_large_group_still_reports_opposite_rules() {
    let (db, project) = setup().await;
    for n in 0..41 {
        save(
            &db,
            &project,
            "Usar biome para formatear",
            &format!("caso {n}"),
        )
        .await;
    }
    save(
        &db,
        &project,
        "No usar biome para formatear",
        "Rompe el CI.",
    )
    .await;

    let found = db
        .memory_conflicts(MemoryScope::Project(project.id), usize::MAX)
        .await
        .expect("conflicts");
    assert_eq!(found.len(), 41, "{found:?}");
    assert!(
        found
            .iter()
            .all(|c| c.reason == ConflictReason::OppositePolarity)
    );
}

#[tokio::test]
async fn a_large_group_flags_every_rule_without_pairing_them_all() {
    let (db, project) = setup().await;
    let mut ids = std::collections::HashSet::new();
    for n in 0..60 {
        for title in ["Usar biome para formatear", "No usar biome para formatear"] {
            ids.insert(save(&db, &project, title, &format!("caso {n}")).await.id);
        }
    }

    let found = db
        .memory_conflicts(MemoryScope::Project(project.id), usize::MAX)
        .await
        .expect("conflicts");
    // Every "do" against every "don't" would be 3600 pairs.
    assert_eq!(found.len(), 60, "{found:?}");
    let flagged: std::collections::HashSet<_> =
        found.iter().flat_map(|c| [c.a.id, c.b.id]).collect();
    assert_eq!(flagged, ids);
    assert!(
        found
            .iter()
            .all(|c| c.reason == ConflictReason::OppositePolarity)
    );
}

#[tokio::test]
async fn agreeing_or_separated_memories_do_not_conflict() {
    let (db, project) = setup().await;
    let other = db
        .create_project(CreateProjectInput {
            name: "other".into(),
            path: "/p/other".into(),
        })
        .await
        .expect("project");
    save(&db, &project, "Usar bun para scripts", "a").await;
    save(&db, &project, "Siempre usar bun para scripts", "b").await;
    save(&db, &project, "Usar pnpm para monorepos", "c").await;
    save(&db, &other, "No usar pnpm para monorepos", "d").await;
    let superseded = save(&db, &project, "Usar docker para tests", "e").await;
    let survivor = save(&db, &project, "Plan de pruebas", "f").await;
    save(&db, &project, "No usar docker para tests", "g").await;
    db.resolve_conflict(survivor.id, superseded.id)
        .await
        .expect("archive");
    let expired = save(&db, &project, "Usar cache remota", "h").await;
    save(&db, &project, "No usar cache remota", "i").await;
    db.set_memory_expiry(expired.id, Some(Utc::now() - Duration::hours(1)))
        .await
        .expect("expire");

    assert_eq!(conflicts(&db, &project).await, Vec::new());
}

#[tokio::test]
async fn resolving_archives_the_loser_and_clears_the_conflict() {
    let (db, project) = setup().await;
    let keep = save(&db, &project, "No usar biome para formatear", "x").await;
    let drop = save_with(
        &db,
        Some(&project),
        "Usar biome para formatear",
        "y",
        Some("formatter"),
    )
    .await;
    assert_eq!(conflicts(&db, &project).await.len(), 1);

    let plan = db
        .tidy_plan(MemoryScope::Project(project.id), 60, 3)
        .await
        .expect("plan");
    assert_eq!(plan.conflicts.len(), 1);
    assert!(
        plan.duplicates.is_empty(),
        "contradictions are never merged"
    );

    let kept = db
        .resolve_conflict(keep.id, drop.id)
        .await
        .expect("resolve");
    assert_eq!(
        kept.topic_key.as_deref(),
        Some("formatter"),
        "topic moves to the survivor"
    );
    assert_eq!(
        db.get_memory(drop.id).await.expect("drop").superseded_by,
        Some(keep.id)
    );
    assert_eq!(conflicts(&db, &project).await, Vec::new());
    assert!(db.resolve_conflict(keep.id, drop.id).await.is_err());
    assert!(db.resolve_conflict(keep.id, keep.id).await.is_err());
}
