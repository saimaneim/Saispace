pub mod commands;
#[cfg(target_os = "linux")]
mod desktop_entry;
pub mod error;
pub mod error_log;
pub mod home;

use commands::about::StartupError;
use commands::{
    about::{app_about, available_update, install_update, startup_error},
    activity::{list_activity, list_activity_by_project},
    context::{list_context_files, read_context_file, write_context_file},
    favicon::project_favicon,
    fs::list_directory,
    global::{global_ai_inventory, tech_icon},
    memory::{
        agent_memory_context, delete_memory, get_memory, link_orphan_memories, list_memories,
        list_orphan_memory_groups, memory_duplicates, memory_links, memory_stale, memory_triggers,
        memory_usage_stats, set_memory_pinned, update_memory,
    },
    project::{
        create_project, delete_project, get_project, list_projects, reorder_projects,
        set_project_pinned, update_project,
    },
    technology::{
        delete_tech_rule, list_project_tech_rules, list_tech_rules, list_technologies, open_url,
        search_memory, sync_project_stack, upsert_tech_rule,
    },
    timeline::project_timeline,
};
use error_log::log_error;
use saispace_core::Db;
use std::time::Duration;
use tauri::{Emitter, Manager};

fn register_launcher() {
    #[cfg(target_os = "linux")]
    if let Err(err) = desktop_entry::ensure_installed() {
        log_error("desktop entry", &err);
    }
}

/// Polls the shared database and tells the UI when an agent or the CLI wrote
/// to it, so open screens refresh themselves.
fn spawn_activity_watcher(db: Db, handle: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut last_id: Option<uuid::Uuid> = None;
        let mut primed = false;
        let mut interval = tokio::time::interval(Duration::from_millis(1500));

        loop {
            interval.tick().await;

            let events = match db.list_activity(1).await {
                Ok(events) => events,
                Err(err) => {
                    log_error("watcher list_activity", &err);
                    continue;
                }
            };
            let current_id = events.first().map(|e| e.id);
            if primed
                && current_id != last_id
                && let Err(err) = handle.emit("saispace:activity", ())
            {
                log_error("watcher emit saispace:activity", &err);
            }
            last_id = current_id;
            primed = true;
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .setup(|app| {
            register_launcher();
            // Failing here would close the app without a word: the window
            // opens and says what is wrong.
            let opened = tauri::async_runtime::block_on(async {
                Db::open(&saispace_core::default_db_path()?).await
            });
            app.manage(StartupError(opened.as_ref().err().map(ToString::to_string)));
            match opened {
                Ok(db) => {
                    app.manage(db.clone());
                    spawn_activity_watcher(db, app.handle().clone());
                }
                Err(err) => log_error("open database", &err),
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_about,
            startup_error,
            available_update,
            install_update,
            list_projects,
            project_favicon,
            get_project,
            create_project,
            update_project,
            delete_project,
            set_project_pinned,
            reorder_projects,
            list_activity,
            list_activity_by_project,
            project_timeline,
            list_directory,
            list_context_files,
            read_context_file,
            write_context_file,
            list_technologies,
            sync_project_stack,
            list_tech_rules,
            list_project_tech_rules,
            upsert_tech_rule,
            delete_tech_rule,
            search_memory,
            open_url,
            list_memories,
            get_memory,
            memory_links,
            memory_triggers,
            delete_memory,
            update_memory,
            set_memory_pinned,
            agent_memory_context,
            list_orphan_memory_groups,
            link_orphan_memories,
            memory_duplicates,
            memory_usage_stats,
            memory_stale,
            global_ai_inventory,
            tech_icon
        ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        log_error("run", &err);
    }
}
