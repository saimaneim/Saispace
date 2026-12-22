//! `sai init [name]`: pins the current repo to a project name with a
//! `.saispace.toml` at its root, so clones and renamed folders keep it.

use crate::{CliError, CliResult};
use saispace_core::models::{CreateProjectInput, UpdateProjectInput};
use saispace_core::{
    Db, PROJECT_MARKER, canonical_project_path, default_db_path, detect_project_root,
};
use std::path::Path;

/// # Errors
///
/// Returns an error if the marker cannot be written or the project saved.
pub fn run(name: Option<&str>) -> CliResult<()> {
    let cwd = std::env::current_dir()?;
    let cwd = cwd.canonicalize().unwrap_or(cwd);
    let root = detect_project_root(&cwd);
    let name = name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(String::from)
        .or_else(|| declared_name(&root.join(PROJECT_MARKER)))
        .or_else(|| root.file_name().map(|n| n.to_string_lossy().into_owned()))
        .ok_or_else(|| CliError::Usage("pass a name: sai init <name>".to_string()))?;
    if name.contains('"') || name.contains('\n') {
        return Err(CliError::Usage(
            "the name cannot contain quotes or line breaks".to_string(),
        ));
    }
    let marker = root.join(PROJECT_MARKER);
    let marker_text = with_project_name(&marker, &name)?;

    // A linked worktree belongs to the project of its main checkout.
    let root_str = canonical_project_path(&root).to_string_lossy().to_string();
    let project = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let db = Db::open(&default_db_path()?).await?;
            let project = match db.get_project_by_path(&root_str).await? {
                Some(p) if p.name == name => p,
                Some(p) => {
                    db.update_project(
                        p.id,
                        UpdateProjectInput {
                            name: Some(name.clone()),
                            ..UpdateProjectInput::default()
                        },
                    )
                    .await?
                }
                None => {
                    db.create_project(CreateProjectInput {
                        name: name.clone(),
                        path: root_str.clone(),
                    })
                    .await?
                }
            };
            CliResult::Ok(project)
        })?;
    std::fs::write(&marker, marker_text)?;
    crate::out!(
        "{} → project «{}». Commit {PROJECT_MARKER} so every clone uses this name.",
        marker.display(),
        project.name
    );
    Ok(())
}

fn marker_table(marker: &Path) -> CliResult<toml::Table> {
    match std::fs::read_to_string(marker) {
        Ok(text) => text.parse().map_err(|err| {
            CliError::Usage(format!("{} is not valid TOML: {err}", marker.display()))
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(err) => Err(err.into()),
    }
}

/// The name an existing marker declares, so `sai init` alone never renames a
/// project back to its folder.
fn declared_name(marker: &Path) -> Option<String> {
    marker_table(marker)
        .ok()?
        .get("project")?
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(String::from)
}

/// The marker with `project` set and any other key kept.
fn with_project_name(marker: &Path, name: &str) -> CliResult<String> {
    let mut table = marker_table(marker)?;
    table.insert("project".to_string(), toml::Value::from(name));
    toml::to_string(&table)
        .map_err(|err| CliError::Usage(format!("cannot write {}: {err}", marker.display())))
}
