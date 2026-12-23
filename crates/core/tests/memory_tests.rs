use chrono::{Duration, Utc};
use saispace_core::models::{
    CreateProjectInput, MemoryKind, MemoryScope, SaveMemoryInput, SearchKind, UpdateMemoryInput,
};
use saispace_core::{CoreError, Db};
use std::path::Path;
use uuid::Uuid;

async fn setup() -> Db {
    let db = Db::connect_in_memory().await.expect("db");
    db.migrate().await.expect("migrate");
    db
}

fn input(title: &str, content: &str, topic: Option<&str>) -> SaveMemoryInput {
    SaveMemoryInput {
        project_id: None,
        project_name: None,
        kind: MemoryKind::Decision,
        title: title.to_string(),
        content: content.to_string(),
        topic_key: topic.map(str::to_string),
    }
}

#[tokio::test]
async fn topic_key_upserts_within_a_project_and_search_follows() {
    let db = setup().await;
    let project = db
        .create_project(CreateProjectInput {
            name: "alpha".into(),
            path: "/p/alpha".into(),
        })
        .await
        .expect("project");

    let first = db
        .save_memory(SaveMemoryInput {
            project_id: Some(project.id),
            ..input(
                "Auth model",
                "Usamos sesiones con cookie",
                Some("arch/auth"),
            )
        })
        .await
        .expect("save");
    assert_eq!(first.project_name.as_deref(), Some("alpha"));

    let updated = db
        .save_memory(SaveMemoryInput {
            project_id: Some(project.id),
            ..input("Auth model", "Migramos a JWT rotativo", Some("arch/auth"))
        })
        .await
        .expect("upsert");
    assert_eq!(updated.id, first.id);
    assert_eq!(updated.content, "Migramos a JWT rotativo");

    let global = db
        .save_memory(input(
            "Regla global",
            "Nunca usar unwrap",
            Some("arch/auth"),
        ))
        .await
        .expect("same topic, other scope");
    assert_ne!(global.id, first.id);
    assert_eq!(global.project_id, None);

    let hits = db
        .search("jwt", Some(project.id), None)
        .await
        .expect("search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].kind, SearchKind::Memory);
    assert_eq!(hits[0].id, first.id);
    assert_eq!(db.search("cookie", None, None).await.expect("old").len(), 0);

    let recent = db
        .recent_memories(MemoryScope::Project(project.id), 10)
        .await
        .expect("recent");
    assert_eq!(recent.len(), 2);

    db.delete_memory(global.id).await.expect("delete");
    assert!(matches!(
        db.get_memory(global.id).await,
        Err(CoreError::NotFound {
            entity: "memory",
            ..
        })
    ));
    assert_eq!(
        db.search("unwrap", None, None).await.expect("gone").len(),
        0
    );
}

#[tokio::test]
async fn validation_unknown_project_and_import_timestamps() {
    let db = setup().await;
    assert!(matches!(
        db.save_memory(input("  ", "x", None)).await,
        Err(CoreError::Validation(_))
    ));
    assert!(matches!(
        db.save_memory(SaveMemoryInput {
            project_id: Some(Uuid::now_v7()),
            ..input("t", "c", None)
        })
        .await,
        Err(CoreError::NotFound {
            entity: "project",
            ..
        })
    ));

    let old = Utc::now() - Duration::days(30);
    let imported = db
        .save_memory_at(
            SaveMemoryInput {
                project_name: Some("rome_store".into()),
                ..input("Importada", "desde engram", None)
            },
            old,
            Some(old),
        )
        .await
        .expect("import");
    assert_eq!(imported.created_at.timestamp(), old.timestamp());
    assert_eq!(imported.project_id, None);

    let project = db
        .create_project(CreateProjectInput {
            name: "rome_store".into(),
            path: "/p/rome".into(),
        })
        .await
        .expect("project");
    // create_project links orphan memories saved under its name.
    assert_eq!(
        db.link_memories_by_name(project.id, "rome_store")
            .await
            .expect("link"),
        0
    );
    assert_eq!(
        db.get_memory(imported.id).await.expect("get").project_id,
        Some(project.id)
    );

    let found = db
        .find_project_for_path(Path::new("/p/rome/src/lib.rs"))
        .await
        .expect("lookup");
    assert_eq!(found.map(|p| p.id), Some(project.id));
    assert_eq!(
        db.find_project_for_path(Path::new("/p/romeo"))
            .await
            .expect("no match")
            .map(|p| p.id),
        None
    );
}

#[tokio::test]
async fn open_creates_file_database_with_migrations() {
    let dir = std::env::temp_dir().join(format!("sai db {}", Uuid::now_v7()));
    // `?` is not a valid file name character on Windows; `#` and spaces
    // exercise the same quoting path everywhere.
    let path = dir.join("weird #name.db");
    let db = Db::open(&path).await.expect("open path with spaces and #");
    db.save_memory(input("t", "c", None)).await.expect("write");
    assert!(path.is_file());
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

fn kind(kind: MemoryKind, title: &str, content: &str) -> SaveMemoryInput {
    SaveMemoryInput {
        kind,
        ..input(title, content, None)
    }
}

#[tokio::test]
async fn unregistered_project_memories_stay_out_of_other_projects() {
    let db = setup().await;
    let mine = db
        .create_project(CreateProjectInput {
            name: "mine".into(),
            path: "/p/mine".into(),
        })
        .await
        .expect("project");
    let orphan = db
        .save_memory(SaveMemoryInput {
            project_name: Some("onix gestoria".into()),
            ..input("Despliegue NAS cliente", "Cloud Sync del cliente", None)
        })
        .await
        .expect("orphan");
    db.save_memory(input("Regla global", "Despliegue siempre con backup", None))
        .await
        .expect("global");

    let visible = db
        .recent_memories(MemoryScope::Project(mine.id), 10)
        .await
        .expect("recent");
    assert_eq!(visible.len(), 1, "only the true global memory");
    assert!(
        db.project_memories(mine.id, 10)
            .await
            .expect("own")
            .is_empty(),
        "the project's own list leaves globals and orphans out"
    );
    assert_eq!(
        db.recent_memories(MemoryScope::GlobalOnly, 10)
            .await
            .expect("global")
            .len(),
        1
    );
    assert_eq!(
        db.recent_memories(MemoryScope::All, 10)
            .await
            .expect("all")
            .len(),
        2
    );
    let hits = db
        .search("despliegue", Some(mine.id), None)
        .await
        .expect("search");
    assert_eq!(hits.len(), 1);
    assert_ne!(hits[0].id, orphan.id);

    // Opening the client's folder registers it because memories carry its name.
    let dir = tempfile::tempdir().expect("tempdir");
    let folder = dir.path().join("ONIX GESTORIA");
    std::fs::create_dir_all(folder.join("src")).expect("mkdir");
    let found = db
        .project_for_path(&folder.join("src"), false)
        .await
        .expect("resolve")
        .expect("auto project");
    assert_eq!(found.path, folder.to_string_lossy());
    let linked = db.get_memory(orphan.id).await.expect("linked");
    assert_eq!(linked.project_id, Some(found.id));
    assert_eq!(linked.project_name.as_deref(), Some("ONIX GESTORIA"));

    // A folder without memories is only registered when saving.
    let other = dir.path().join("nuevo");
    std::fs::create_dir_all(other.join(".git")).expect("mkdir");
    std::fs::write(other.join(".git/HEAD"), "ref: refs/heads/main\n").expect("head");
    assert!(
        db.project_for_path(&other, false)
            .await
            .expect("read")
            .is_none()
    );
    assert!(
        db.project_for_path(&other, true)
            .await
            .expect("save")
            .is_some()
    );
}

#[tokio::test]
async fn context_keeps_preferences_and_only_the_last_session() {
    let db = setup().await;
    let now = Utc::now();
    for (i, item) in [
        kind(MemoryKind::SessionSummary, "Sesión vieja", "Goal: a"),
        kind(
            MemoryKind::Preference,
            "Clippy pedantic",
            "Pasar clippy pedantic",
        ),
        kind(MemoryKind::Decision, "Usar sqlx", "Por migraciones"),
        kind(MemoryKind::SessionSummary, "Sesión nueva", "Goal: b"),
    ]
    .into_iter()
    .enumerate()
    {
        let at = now + Duration::seconds(i64::try_from(i).expect("small"));
        db.save_memory_at(item, at, None).await.expect("save");
    }
    let context = db
        .memory_context(MemoryScope::GlobalOnly, 10)
        .await
        .expect("context");
    assert_eq!(context.preferences.len(), 1);
    assert_eq!(
        context.last_session.map(|m| m.title).as_deref(),
        Some("Sesión nueva")
    );
    assert_eq!(context.memories.len(), 1);
}

/// With no memory that holds every word, one that holds most of them answers
/// better than one that holds the rarest.
#[tokio::test]
async fn a_memory_with_more_of_the_words_comes_first() {
    let db = setup().await;
    let save = |title: &str, content: &str| {
        db.save_memory(SaveMemoryInput {
            project_id: None,
            project_name: None,
            kind: MemoryKind::Note,
            title: title.to_string(),
            content: content.to_string(),
            topic_key: None,
        })
    };
    for n in 0..12 {
        save(
            &format!("Filler {n}"),
            if n < 4 {
                "The nightly backup of the server finished."
            } else {
                "Nothing to report."
            },
        )
        .await
        .expect("save");
    }
    save("Zoo visit", "We saw a quokka there.")
        .await
        .expect("save");
    let most = save(
        "Restore drill",
        "We took the nightly copy, checked the server and kept the backup for a month in the vault next to the office.",
    )
    .await
    .expect("save");
    let hits = db
        .search("nightly server backup vault quokka", None, Some(3))
        .await
        .expect("search");
    assert_eq!(hits[0].id, most.id, "{hits:?}");
}

#[tokio::test]
async fn search_falls_back_to_any_term_and_finds_similar_memories() {
    let db = setup().await;
    let vault = db
        .save_memory(input("Baúl de claves", "ChaCha20 con clave local", None))
        .await
        .expect("save");
    let hits = db
        .search("cifrado claves", None, None)
        .await
        .expect("search");
    assert_eq!(hits.first().map(|h| h.id), Some(vault.id));

    let twin = db
        .save_memory(input("Claves del baúl cifradas", "duplicado", None))
        .await
        .expect("twin");
    let similar = db.similar_memories(&twin, 3).await.expect("similar");
    assert_eq!(
        similar.iter().map(|s| s.hit.id).collect::<Vec<_>>(),
        vec![vault.id]
    );
}

#[tokio::test]
async fn topic_keys_normalize_on_save_and_update() {
    let db = setup().await;

    // Messy input, unknown project prefix: the stored key is kebab-case.
    let saved = db
        .save_memory(input("Norm", "c", Some(" Proj/My_Topic ")))
        .await
        .expect("save");
    assert_eq!(saved.topic_key.as_deref(), Some("proj-my-topic"));

    // Legacy engram keys name a row id, not a topic.
    let legacy = db
        .save_memory(input("Legacy", "c", Some("engram/14")))
        .await
        .expect("legacy");
    assert_eq!(legacy.topic_key, None);

    // Updates use the row's own project name to strip the prefix.
    let project = db
        .create_project(CreateProjectInput {
            name: "Saispace".into(),
            path: "/p/saispace".into(),
        })
        .await
        .expect("project");
    let in_project = db
        .save_memory(SaveMemoryInput {
            project_id: Some(project.id),
            ..input("In project", "c", None)
        })
        .await
        .expect("save");
    let updated = db
        .update_memory(
            in_project.id,
            UpdateMemoryInput {
                topic_key: Some("Saispace/UI_Design.Rules".into()),
                ..Default::default()
            },
        )
        .await
        .expect("update");
    assert_eq!(updated.topic_key.as_deref(), Some("ui-design-rules"));

    // The same topic written differently upserts instead of duplicating.
    let again = db
        .save_memory(SaveMemoryInput {
            project_id: Some(project.id),
            ..input("In project", "c2", Some("saispace/ui_design-rules"))
        })
        .await
        .expect("upsert");
    assert_eq!(again.id, updated.id);
    assert_eq!(again.content, "c2");
}

#[tokio::test]
async fn update_memory_updates_fields_and_bumps_updated_at() {
    let db = setup().await;
    let old_time = Utc::now() - Duration::hours(1);
    let original = db
        .save_memory_at(
            input("Titulo original", "Contenido original", Some("tema/orig")),
            old_time,
            Some(old_time),
        )
        .await
        .expect("save");

    let updated = db
        .update_memory(
            original.id,
            UpdateMemoryInput {
                title: Some("Titulo editado".into()),
                content: Some("Contenido editado".into()),
                kind: Some(MemoryKind::Bugfix),
                topic_key: Some("tema/editado".into()),
            },
        )
        .await
        .expect("update");

    assert_eq!(updated.id, original.id);
    assert_eq!(updated.title, "Titulo editado");
    assert_eq!(updated.content, "Contenido editado");
    assert_eq!(updated.kind, MemoryKind::Bugfix);
    assert_eq!(updated.topic_key.as_deref(), Some("tema-editado"));
    assert!(updated.updated_at > original.updated_at);

    let partial = db
        .update_memory(
            original.id,
            UpdateMemoryInput {
                title: Some("Solo titulo".into()),
                content: None,
                kind: None,
                topic_key: None,
            },
        )
        .await
        .expect("partial");

    assert_eq!(partial.title, "Solo titulo");
    assert_eq!(partial.content, "Contenido editado");
    assert_eq!(partial.kind, MemoryKind::Bugfix);
    assert_eq!(partial.topic_key.as_deref(), Some("tema-editado"));
}

#[tokio::test]
async fn update_memory_clears_topic_key_when_empty_string() {
    let db = setup().await;
    let original = db
        .save_memory(input("Con tema", "Contenido", Some("tema/a_borrar")))
        .await
        .expect("save");
    assert_eq!(original.topic_key.as_deref(), Some("tema-a-borrar"));

    let cleared = db
        .update_memory(
            original.id,
            UpdateMemoryInput {
                title: None,
                content: None,
                kind: None,
                topic_key: Some(String::new()),
            },
        )
        .await
        .expect("clear");
    assert_eq!(cleared.topic_key, None);

    let re_get = db.get_memory(original.id).await.expect("get");
    assert_eq!(re_get.topic_key, None);

    let reset = db
        .update_memory(
            original.id,
            UpdateMemoryInput {
                title: None,
                content: None,
                kind: None,
                topic_key: Some("  \t  ".into()),
            },
        )
        .await
        .expect("clear whitespace");
    assert_eq!(reset.topic_key, None);
}

#[tokio::test]
async fn update_memory_validations_and_not_found() {
    let db = setup().await;
    let mem = db.save_memory(input("T", "C", None)).await.expect("save");

    assert!(matches!(
        db.update_memory(
            mem.id,
            UpdateMemoryInput {
                title: Some("   ".into()),
                ..Default::default()
            }
        )
        .await,
        Err(CoreError::Validation(_))
    ));

    assert!(matches!(
        db.update_memory(
            mem.id,
            UpdateMemoryInput {
                title: Some("a".repeat(201)),
                ..Default::default()
            }
        )
        .await,
        Err(CoreError::Validation(_))
    ));

    assert!(matches!(
        db.update_memory(
            mem.id,
            UpdateMemoryInput {
                content: Some("   ".into()),
                ..Default::default()
            }
        )
        .await,
        Err(CoreError::Validation(_))
    ));

    assert!(matches!(
        db.update_memory(
            mem.id,
            UpdateMemoryInput {
                content: Some("a".repeat(20_001)),
                ..Default::default()
            }
        )
        .await,
        Err(CoreError::Validation(_))
    ));

    // Over-long keys no longer error: they are truncated at a `-` boundary.
    let long = db
        .update_memory(
            mem.id,
            UpdateMemoryInput {
                topic_key: Some("ab-".repeat(23)),
                ..Default::default()
            },
        )
        .await
        .expect("long topic truncates");
    assert_eq!(long.topic_key, Some(format!("{}ab", "ab-".repeat(20))));

    let missing = Uuid::now_v7();
    assert!(matches!(
        db.update_memory(
            missing,
            UpdateMemoryInput {
                title: Some("Nuevo".into()),
                ..Default::default()
            }
        )
        .await,
        Err(CoreError::NotFound {
            entity: "memory",
            id
        }) if id == missing
    ));
}

#[tokio::test]
async fn update_memory_conflict_on_unique_topic_returns_validation_error() {
    let db = setup().await;
    let project = db
        .create_project(CreateProjectInput {
            name: "beta".into(),
            path: "/p/beta".into(),
        })
        .await
        .expect("project");

    let first = db
        .save_memory(SaveMemoryInput {
            project_id: Some(project.id),
            ..input("Primero", "Contenido 1", Some("arch/dup"))
        })
        .await
        .expect("save first");

    let second = db
        .save_memory(SaveMemoryInput {
            project_id: Some(project.id),
            ..input("Segundo", "Contenido 2", Some("arch/unique"))
        })
        .await
        .expect("save second");

    let conflict = db
        .update_memory(
            second.id,
            UpdateMemoryInput {
                title: None,
                content: None,
                kind: None,
                topic_key: Some("arch/dup".into()),
            },
        )
        .await;

    match conflict {
        Err(CoreError::Validation(msg)) => {
            assert!(msg.contains("arch-dup"), "Message was: {msg}");
        }
        other => panic!("Expected Validation error, got {other:?}"),
    }

    let self_update = db
        .update_memory(
            first.id,
            UpdateMemoryInput {
                title: Some("Primero actualizado".into()),
                content: None,
                kind: None,
                topic_key: Some("arch/dup".into()),
            },
        )
        .await;
    assert!(self_update.is_ok());

    let other_project = db
        .create_project(CreateProjectInput {
            name: "gamma".into(),
            path: "/p/gamma".into(),
        })
        .await
        .expect("other project");

    let cross_project = db
        .save_memory(SaveMemoryInput {
            project_id: Some(other_project.id),
            ..input("Tercero", "Contenido 3", Some("arch/other"))
        })
        .await
        .expect("save cross");

    let cross_update = db
        .update_memory(
            cross_project.id,
            UpdateMemoryInput {
                title: None,
                content: None,
                kind: None,
                topic_key: Some("arch/dup".into()),
            },
        )
        .await;
    assert!(cross_update.is_ok());
}

#[tokio::test]
async fn core_reads_do_not_auto_touch_usage() {
    let db = setup().await;
    let mem = db
        .save_memory(input("Lectura pasiva", "Contenido desktop_pasivo", None))
        .await
        .expect("save");

    let fetched = db.get_memory(mem.id).await.expect("get");
    let recent = db
        .recent_memories(MemoryScope::All, 10)
        .await
        .expect("recent");
    let hits = db
        .search_scoped("desktop_pasivo", MemoryScope::All, Some(10))
        .await
        .expect("search");
    let ctx = db
        .memory_context(MemoryScope::All, 10)
        .await
        .expect("context");

    assert_eq!(hits.len(), 1);
    assert_eq!(recent.len(), 1);
    assert_eq!(ctx.memories.len(), 1);
    assert_eq!(fetched.use_count, 0);
    assert!(fetched.last_used_at.is_none());

    let after = db.get_memory(mem.id).await.expect("re-get");
    assert_eq!(after.use_count, 0);
    assert!(after.last_used_at.is_none());
}

#[tokio::test]
async fn temporary_facts_show_once_while_valid_and_vanish_after() {
    let db = setup().await;
    let now = Utc::now();
    let quota = db
        .save_memory(SaveMemoryInput {
            kind: MemoryKind::Preference,
            ..input("Antigravity sin cuota", "No delegues a Antigravity.", None)
        })
        .await
        .expect("quota");
    let old = db
        .save_memory(input("VPS en mantenimiento", "Ya pasó.", None))
        .await
        .expect("old");
    db.set_memory_triggers(quota.id, &["quota_exhausted"])
        .await
        .expect("trigger");
    db.set_memory_expiry(quota.id, Some(now + Duration::days(2)))
        .await
        .expect("expiry");
    db.set_memory_expiry(old.id, Some(now - Duration::hours(1)))
        .await
        .expect("past");

    let mut context = db
        .memory_context(MemoryScope::All, 10)
        .await
        .expect("context");
    db.attach_temporary(&mut context, now)
        .await
        .expect("attach");
    assert_eq!(context.temporary.len(), 1);
    assert_eq!(context.temporary[0].memory.id, quota.id);
    assert!(
        context.preferences.iter().all(|m| m.id != quota.id),
        "shown once, under its own section"
    );
    assert!(
        context.memories.iter().all(|m| m.id != old.id),
        "expired facts leave the context"
    );

    let fired = |at| {
        let db = &db;
        async move {
            db.set_memory_expiry(quota.id, Some(at)).await.expect("set");
            db.triggered_memories(MemoryScope::All, "error: quota_exhausted", &[], false)
                .await
                .expect("triggers")
                .len()
        }
    };
    assert_eq!(fired(now + Duration::days(1)).await, 1);
    assert_eq!(
        fired(now - Duration::minutes(1)).await,
        0,
        "expired lessons stop firing"
    );
}

#[tokio::test]
async fn a_batch_is_searchable_and_keeps_its_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(&dir.path().join("batch.db")).await.expect("open");
    let project = db
        .create_project(saispace_core::CreateProjectInput {
            name: "batch".to_string(),
            path: "/tmp/batch".to_string(),
        })
        .await
        .expect("project");
    let rows = (0..25)
        .map(|i| saispace_core::SaveMemoryInput {
            project_id: Some(project.id),
            project_name: None,
            kind: saispace_core::MemoryKind::Note,
            title: format!("Turn {i}"),
            content: format!("the deploy pipeline needs approval {i}"),
            topic_key: None,
        })
        .collect();
    let saved = db.save_memories_batch(rows).await.expect("batch");
    assert_eq!(saved.len(), 25);
    assert_eq!(saved[0].title, "Turn 0");
    assert_eq!(saved[24].title, "Turn 24");
    let hits = db
        .search("deploy approval", Some(project.id), Some(50))
        .await
        .expect("search");
    assert_eq!(hits.len(), 25, "every batched row is indexed");
}

#[tokio::test]
async fn preferences_and_pinned_memories_have_their_own_limits() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(&dir.path().join("context.db"))
        .await
        .expect("open");
    let project = db
        .create_project(saispace_core::CreateProjectInput {
            name: "ctx".to_string(),
            path: "/tmp/ctx".to_string(),
        })
        .await
        .expect("project");
    for i in 0..45 {
        db.save_memory(saispace_core::SaveMemoryInput {
            project_id: Some(project.id),
            project_name: None,
            kind: saispace_core::MemoryKind::Preference,
            title: format!("Preference {i}"),
            content: "prefer small diffs".to_string(),
            topic_key: None,
        })
        .await
        .expect("preference");
    }
    for i in 0..45 {
        let memory = db
            .save_memory(saispace_core::SaveMemoryInput {
                project_id: Some(project.id),
                project_name: None,
                kind: saispace_core::MemoryKind::Note,
                title: format!("Pinned {i}"),
                content: "pinned note".to_string(),
                topic_key: None,
            })
            .await
            .expect("note");
        db.set_memory_pinned(memory.id, true).await.expect("pin");
    }
    let context = db
        .memory_context(saispace_core::MemoryScope::Project(project.id), 12)
        .await
        .expect("context");
    assert_eq!(context.preferences.len(), 45);
    assert_eq!(context.pinned.len(), 45);
}

#[tokio::test]
async fn context_puts_project_memories_before_global_ones_and_lists_recurring_mistakes() {
    let db = setup().await;
    let project = db
        .create_project(CreateProjectInput {
            name: "alpha".into(),
            path: "/p/alpha".into(),
        })
        .await
        .expect("project");
    let own = db
        .save_memory(SaveMemoryInput {
            project_id: Some(project.id),
            ..input("Own decision", "made here", None)
        })
        .await
        .expect("own");
    // Saved later, so newer: still listed after the project's own memory.
    let global = db
        .save_memory(input("Global decision", "made elsewhere", None))
        .await
        .expect("global");

    let recurring = db
        .save_memory(SaveMemoryInput {
            kind: MemoryKind::Bugfix,
            ..input(
                "Quote the glob",
                "Learned: quote --include globs in zsh.",
                None,
            )
        })
        .await
        .expect("lesson");
    db.set_memory_triggers(recurring.id, &["no matches found"])
        .await
        .expect("trigger");
    let rare = db
        .save_memory(SaveMemoryInput {
            kind: MemoryKind::Bugfix,
            ..input("Rare lesson", "Learned: seen once.", None)
        })
        .await
        .expect("rare");
    db.set_memory_triggers(rare.id, &["rare failure line"])
        .await
        .expect("trigger");
    for _ in 0..3 {
        db.touch_memories(&[recurring.id]).await.expect("touch");
    }
    db.touch_memories(&[rare.id]).await.expect("touch");

    let context = db
        .memory_context(MemoryScope::Project(project.id), 10)
        .await
        .expect("context");
    let ids: Vec<Uuid> = context.memories.iter().map(|m| m.id).collect();
    assert_eq!(ids.first(), Some(&own.id), "{ids:?}");
    assert!(ids.contains(&global.id));
    let recurring_ids: Vec<Uuid> = context.recurring.iter().map(|m| m.id).collect();
    assert_eq!(recurring_ids, vec![recurring.id]);
}
