//! `sai export obsidian`: one Markdown note per memory with YAML frontmatter
//! and real `[[wikilinks]]` built from the memory graph, so Obsidian's graph
//! view shows the same connections agents follow.

use crate::db::Db;
use crate::db::memory::{MEMORY_COLUMNS, NOT_EXPIRED};
use crate::db::memory_graph::short_id;
use crate::db::sync::SyncLink;
use crate::error::{CoreError, CoreResult};
use crate::models::{Memory, MemoryScope};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use uuid::Uuid;

const MAX_TITLE_BYTES: usize = 200;

/// File name (without `.md`) of a memory: its title, made safe for every OS,
/// plus the short id so equal titles never collide.
#[must_use]
pub fn note_name(memory: &Memory) -> String {
    let safe: String = memory
        .title
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#' | '^' | '[' | ']' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let words: Vec<&str> = safe.split_whitespace().collect();
    // A leading dot would hide the note from Obsidian.
    let joined = words.join(" ");
    let mut title: String = joined
        .trim_start_matches(['.', ' '])
        .chars()
        .take(80)
        .collect();
    // File systems limit a name in bytes, not in characters.
    while title.len() > MAX_TITLE_BYTES {
        title.pop();
    }
    format!("{} ({})", title.trim_end(), short_id(memory.id))
}

fn yaml(value: &str) -> String {
    // A JSON string is a valid YAML double-quoted scalar.
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

fn kind_name(m: &Memory) -> String {
    serde_json::to_value(m.kind)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default()
}

fn render_note(m: &Memory, links: &[(String, String)]) -> String {
    let kind = kind_name(m);
    let mut out = String::from("---\n");
    let _ = writeln!(out, "id: {}", m.id);
    let _ = writeln!(out, "kind: {}", yaml(&kind));
    if let Some(p) = &m.project_name {
        let _ = writeln!(out, "project: {}", yaml(p));
    }
    if let Some(t) = &m.topic_key {
        let _ = writeln!(out, "topic_key: {}", yaml(t));
    }
    let _ = writeln!(out, "created: {}", m.created_at.to_rfc3339());
    let _ = writeln!(out, "updated: {}", m.updated_at.to_rfc3339());
    if m.pinned {
        out.push_str("pinned: true\n");
    }
    let _ = writeln!(out, "tags: [{}]", yaml(&format!("saispace/{kind}")));
    let _ = writeln!(out, "---\n\n# {}\n\n{}", m.title, m.content.trim_end());
    if !links.is_empty() {
        out.push_str("\n## Links\n");
        for (relation, target) in links {
            let _ = writeln!(out, "- {relation}: [[{target}]]");
        }
    }
    out
}

/// Deletes the notes an earlier export wrote for memories that were since
/// renamed, archived or expired. Only files that carry one of those ids.
fn remove_outdated_notes(
    out: &Path,
    ids: &[Uuid],
    current: &HashMap<Uuid, String>,
) -> std::io::Result<()> {
    let ids: HashSet<&Uuid> = ids.iter().collect();
    for entry in fs::read_dir(out)? {
        let path = entry?.path();
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if path.extension().is_none_or(|e| e != "md") || !stem.ends_with(')') {
            continue;
        }
        let written_for = fs::read_to_string(&path).ok().and_then(|text| {
            let id = text.strip_prefix("---\nid: ")?.lines().next()?;
            Uuid::parse_str(id).ok()
        });
        if let Some(id) = written_for
            && ids.contains(&id)
            && current.get(&id).is_none_or(|name| name != stem)
        {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

impl Db {
    /// Writes active memories in `scope` to `out` and returns how many.
    ///
    /// # Errors
    ///
    /// Returns an error if the memories cannot be read or a file written.
    pub async fn export_obsidian(&self, scope: MemoryScope, out: &Path) -> CoreResult<usize> {
        let io = |e: std::io::Error| CoreError::Validation(format!("{}: {e}", out.display()));
        let (mode, project_id) = match scope {
            MemoryScope::All => (0, None),
            MemoryScope::GlobalOnly => (1, None),
            MemoryScope::Project(id) => (2, Some(id)),
        };
        let sql = format!(
            "SELECT {MEMORY_COLUMNS} FROM memories
             WHERE superseded_by IS NULL AND {NOT_EXPIRED}
               AND (?1 = 0 OR (project_id IS NULL AND project_name = '')
                    OR (?1 = 2 AND project_id = ?2))
             ORDER BY id"
        );
        let memories: Vec<Memory> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(mode)
            .bind(project_id)
            .fetch_all(self.pool())
            .await?;
        let names: HashMap<Uuid, String> = memories.iter().map(|m| (m.id, note_name(m))).collect();
        let edges: Vec<SyncLink> =
            sqlx::query_as("SELECT from_id, to_id, relation FROM memory_links ORDER BY relation")
                .fetch_all(self.pool())
                .await?;
        let mut links: HashMap<Uuid, Vec<(String, String)>> = HashMap::new();
        for e in edges {
            let (Some(from), Some(to)) = (names.get(&e.from_id), names.get(&e.to_id)) else {
                continue;
            };
            links
                .entry(e.from_id)
                .or_default()
                .push((e.relation.replace('_', " "), to.clone()));
            links.entry(e.to_id).or_default().push((
                format!("{} (incoming)", e.relation.replace('_', " ")),
                from.clone(),
            ));
        }
        fs::create_dir_all(out).map_err(io)?;
        let in_scope: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM memories
             WHERE ?1 = 0 OR (project_id IS NULL AND project_name = '')
                OR (?1 = 2 AND project_id = ?2)",
        )
        .bind(mode)
        .bind(project_id)
        .fetch_all(self.pool())
        .await?;
        remove_outdated_notes(out, &in_scope, &names).map_err(io)?;
        for m in &memories {
            let note = render_note(m, links.get(&m.id).map_or(&[][..], Vec::as_slice));
            fs::write(out.join(format!("{}.md", names[&m.id])), note).map_err(io)?;
        }
        Ok(memories.len())
    }
}

#[cfg(test)]
mod tests {
    use crate::db::Db;
    use crate::models::{MemoryKind, MemoryRelation, MemoryScope, SaveMemoryInput};

    #[tokio::test]
    async fn notes_carry_frontmatter_and_wikilinks_both_ways() {
        let db = Db::connect_in_memory().await.expect("db");
        db.migrate().await.expect("migrate");
        let save = |title: &str| SaveMemoryInput {
            project_id: None,
            project_name: None,
            kind: MemoryKind::Decision,
            title: title.into(),
            content: "Cuerpo".into(),
            topic_key: None,
        };
        let a = db.save_memory(save("Usar WAL: lectores")).await.expect("a");
        let b = db.save_memory(save("Pool de 5")).await.expect("b");
        db.link_memories(a.id, b.id, MemoryRelation::DependsOn)
            .await
            .expect("link");

        let out = tempfile::tempdir().expect("tempdir");
        let n = db
            .export_obsidian(MemoryScope::All, out.path())
            .await
            .expect("export");
        assert_eq!(n, 2);
        let a_note =
            std::fs::read_to_string(out.path().join(format!("{}.md", super::note_name(&a))))
                .expect("note a");
        assert!(a_note.starts_with("---\nid: "), "{a_note}");
        assert!(a_note.contains("kind: \"decision\""), "{a_note}");
        assert!(
            a_note.contains(&format!("[[{}]]", super::note_name(&b))),
            "{a_note}"
        );
        assert!(!super::note_name(&a).contains(':'));
        let b_note =
            std::fs::read_to_string(out.path().join(format!("{}.md", super::note_name(&b))))
                .expect("note b");
        assert!(b_note.contains("(incoming)"), "{b_note}");
    }
}
