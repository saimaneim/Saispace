//! Contradicting memories: two live memories of one project about the same
//! thing (file or rule subject) that say opposite things ("Usar biome" vs "No
//! usar biome"). One topic key never needs this: a project holds it once.
//! They are only reported; `resolve_conflict` archives the loser.

use crate::db::Db;
use crate::db::memory::{fold_accents_lowercase, title_words};
use crate::db::memory_graph::short_id;
use crate::error::{CoreError, CoreResult};
use crate::models::{Memory, MemoryKind, MemoryScope};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Characters of content read per memory: file paths and the gist sit at the start.
const CONTENT_PREFIX_CHARS: i64 = 600;
/// Leading content words that decide polarity when the title has no marker:
/// further in, a "no" is prose, not the rule.
const POLARITY_CONTENT_WORDS: usize = 3;
/// Buckets larger than this share something too generic to mean "same thing".
const MAX_BUCKET: usize = 40;
/// Leading subject words that make up a rule's key.
const RULE_SUBJECT_WORDS: usize = 2;

const NEGATIVE_MARKERS: &[&str] = &[
    "no",
    "nunca",
    "jamas",
    "evitar",
    "evita",
    "evites",
    "prohibido",
    "prohibida",
    "never",
    "not",
    "dont",
    "doesnt",
    "avoid",
    "avoids",
];
const POSITIVE_MARKERS: &[&str] = &[
    "usar",
    "usa",
    "uses",
    "utilizar",
    "utiliza",
    "siempre",
    "preferir",
    "prefiere",
    "preferimos",
    "debe",
    "deben",
    "use",
    "using",
    "always",
    "prefer",
    "prefers",
    "must",
];
const FILE_EXTENSIONS: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "json", "jsonc", "toml", "md", "yml", "yaml", "sql",
    "py", "sh", "css", "html", "lock", "env", "conf",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictReason {
    /// One says do it, the other says do not.
    OppositePolarity,
}

impl ConflictReason {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::OppositePolarity => "say the opposite",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryConflict {
    /// The newer of the two.
    pub a: Memory,
    pub b: Memory,
    pub reason: ConflictReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Polarity {
    Positive,
    Negative,
    Neutral,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Basis {
    File(String),
    Rule(String),
}

#[derive(sqlx::FromRow)]
struct ConflictRow {
    id: Uuid,
    project_id: Option<Uuid>,
    project_name: String,
    title: String,
    snippet: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl ConflictRow {
    fn from_memory(m: &Memory) -> Self {
        Self {
            id: m.id,
            project_id: m.project_id,
            project_name: m.project_name.clone().unwrap_or_default(),
            title: m.title.clone(),
            snippet: m
                .content
                .chars()
                .take(usize::try_from(CONTENT_PREFIX_CHARS).unwrap_or(usize::MAX))
                .collect(),
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }

    /// Memories conflict only within one project (or among global ones).
    fn project_key(&self) -> String {
        self.project_id.map_or_else(
            || format!("name:{}", self.project_name),
            |id| id.to_string(),
        )
    }
}

fn folded_words(text: &str) -> Vec<String> {
    text.replace(['\'', '’'], "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(fold_accents_lowercase)
        .collect()
}

fn is_marker(word: &str) -> bool {
    NEGATIVE_MARKERS.contains(&word) || POSITIVE_MARKERS.contains(&word)
}

/// Positive markers that a following negation turns around ("must not").
const MODAL_MARKERS: &[&str] = &["must", "debe", "deben"];

/// The first marker sets the stance: "Usar bun, no npm" is a positive rule,
/// but "Must not use biome" is a prohibition.
fn polarity_of(words: impl IntoIterator<Item = String>) -> Polarity {
    let mut words = words.into_iter().peekable();
    while let Some(w) = words.next() {
        if NEGATIVE_MARKERS.contains(&w.as_str()) {
            return Polarity::Negative;
        }
        if POSITIVE_MARKERS.contains(&w.as_str()) {
            let negated = MODAL_MARKERS.contains(&w.as_str())
                && words
                    .peek()
                    .is_some_and(|next| NEGATIVE_MARKERS.contains(&next.as_str()));
            return if negated {
                Polarity::Negative
            } else {
                Polarity::Positive
            };
        }
    }
    Polarity::Neutral
}

fn memory_polarity(title: &str, snippet: &str) -> Polarity {
    match polarity_of(folded_words(title)) {
        Polarity::Neutral => polarity_of(
            folded_words(snippet)
                .into_iter()
                .take(POLARITY_CONTENT_WORDS),
        ),
        polarity => polarity,
    }
}

/// The rule's subject: its first meaningful title words once the do/don't
/// markers are gone, so "No usar biome para formatear" and "Usar biome para
/// formatear" share `biome formate`. `None` for titles without a marker.
fn rule_subject(title: &str) -> Option<String> {
    let words = folded_words(title);
    if !words.iter().any(|w| is_marker(w)) {
        return None;
    }
    let subject: Vec<String> = words
        .iter()
        .filter(|w| !is_marker(w))
        .filter_map(|w| title_words(w).into_iter().next())
        .take(RULE_SUBJECT_WORDS)
        .collect();
    (!subject.is_empty()).then(|| subject.join(" "))
}

fn file_reference(token: &str) -> Option<String> {
    let token = token
        .trim_matches(|c: char| "()[]{}<>'\"`,;:!?*".contains(c))
        .trim_end_matches('.');
    if token.contains("://") || token.starts_with('-') {
        return None;
    }
    let token = token.trim_start_matches("./");
    let name = token.rsplit('/').next()?;
    let (stem, ext) = name.rsplit_once('.')?;
    let known = FILE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str());
    let path_like = token.contains('/') || !stem.is_empty();
    (known && path_like && !stem.chars().all(|c| c.is_ascii_digit())).then(|| token.to_lowercase())
}

fn file_references(text: &str) -> HashSet<String> {
    text.split_whitespace().filter_map(file_reference).collect()
}

fn bases(row: &ConflictRow) -> Vec<Basis> {
    let mut out = Vec::new();
    if let Some(subject) = rule_subject(&row.title) {
        out.push(Basis::Rule(subject));
    }
    // Only rule-like titles: two notes that merely cite one file are not
    // about the same decision.
    if polarity_of(folded_words(&row.title)) != Polarity::Neutral {
        let text = format!("{} {}", row.title, row.snippet);
        out.extend(file_references(&text).into_iter().map(Basis::File));
    }
    out
}

struct Found {
    newer: usize,
    older: usize,
    reason: ConflictReason,
}

/// Whether one says do it and the other says do not.
fn opposite(a: Polarity, b: Polarity) -> bool {
    matches!(
        (a, b),
        (Polarity::Positive, Polarity::Negative) | (Polarity::Negative, Polarity::Positive)
    )
}

/// Pairs of one bucket worth comparing. In an oversized bucket only a "do"
/// against a "don't" is, and only enough of them to flag every member once:
/// content there is too generic to compare, and pairing every "do" with every
/// "don't" would grow quadratically. `memories_conflict` guards tidy's merges.
fn candidate_pairs(members: &[usize], polarity: &[Polarity]) -> Vec<(usize, usize)> {
    if members.len() <= MAX_BUCKET {
        return members
            .iter()
            .enumerate()
            .flat_map(|(pos, &i)| members[pos + 1..].iter().map(move |&j| (i, j)))
            .collect();
    }
    let of = |wanted: Polarity| -> Vec<usize> {
        members
            .iter()
            .copied()
            .filter(|&k| polarity[k] == wanted)
            .collect()
    };
    let (positive, negative) = (of(Polarity::Positive), of(Polarity::Negative));
    let (longer, shorter) = if positive.len() >= negative.len() {
        (positive, negative)
    } else {
        (negative, positive)
    };
    longer
        .into_iter()
        .zip(shorter.into_iter().cycle())
        .collect()
}

fn find_conflicts(rows: &[ConflictRow]) -> Vec<Found> {
    let polarity: Vec<Polarity> = rows
        .iter()
        .map(|r| memory_polarity(&r.title, &r.snippet))
        .collect();
    let mut buckets: HashMap<(String, Basis), Vec<usize>> = HashMap::new();
    for (idx, row) in rows.iter().enumerate() {
        for basis in bases(row) {
            buckets
                .entry((row.project_key(), basis))
                .or_default()
                .push(idx);
        }
    }

    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for members in buckets.values() {
        for (i, j) in candidate_pairs(members, &polarity) {
            let key = (i.min(j), i.max(j));
            if seen.contains(&key) {
                continue;
            }
            if !opposite(polarity[i], polarity[j]) {
                continue;
            }
            seen.insert(key);
            let (newer, older) = if (rows[i].updated_at, rows[i].created_at, rows[i].id)
                >= (rows[j].updated_at, rows[j].created_at, rows[j].id)
            {
                (i, j)
            } else {
                (j, i)
            };
            found.push(Found {
                newer,
                older,
                reason: ConflictReason::OppositePolarity,
            });
        }
    }
    found.sort_by(|x, y| {
        let (a, b) = (&rows[x.newer], &rows[y.newer]);
        (b.updated_at, b.id, rows[y.older].id).cmp(&(a.updated_at, a.id, rows[x.older].id))
    });
    found
}

/// Whether two memories contradict each other, checked directly instead of
/// through `memory_conflicts`, which samples oversized groups.
pub(crate) fn memories_conflict(a: &Memory, b: &Memory) -> bool {
    if [a, b].iter().any(|m| m.kind == MemoryKind::SessionSummary) {
        return false;
    }
    let [ra, rb] = [a, b].map(ConflictRow::from_memory);
    if ra.project_key() != rb.project_key() {
        return false;
    }
    let (pa, pb) = (
        memory_polarity(&ra.title, &ra.snippet),
        memory_polarity(&rb.title, &rb.snippet),
    );
    if !opposite(pa, pb) {
        return false;
    }
    let shared_b = bases(&rb);
    bases(&ra).iter().any(|basis| shared_b.contains(basis))
}

impl Db {
    async fn fetch_conflict_rows(&self, scope: MemoryScope) -> CoreResult<Vec<ConflictRow>> {
        let (mode, project_id) = match scope {
            MemoryScope::All => (0, None),
            MemoryScope::GlobalOnly => (1, None),
            MemoryScope::Project(id) => (2, Some(id)),
        };
        let rows = sqlx::query_as::<_, ConflictRow>(
            r"
            SELECT id, project_id, project_name, title,
                   substr(content, 1, ?3) AS snippet, created_at, updated_at
            FROM memories
            WHERE superseded_by IS NULL
              AND kind <> 'session_summary'
              AND id NOT IN (SELECT memory_id FROM memory_expiry WHERE expires_at <= ?4)
              AND (?1 = 0
                   OR (project_id IS NULL AND project_name = '')
                   OR (?1 = 2 AND project_id = ?2))
            ",
        )
        .bind(mode)
        .bind(project_id)
        .bind(CONTENT_PREFIX_CHARS)
        .bind(Utc::now())
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Live memories of one project that contradict each other, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error if the memories cannot be loaded.
    pub async fn memory_conflicts(
        &self,
        scope: MemoryScope,
        limit: usize,
    ) -> CoreResult<Vec<MemoryConflict>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let rows = self.fetch_conflict_rows(scope).await?;
        let mut found = find_conflicts(&rows);
        found.truncate(limit);
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<Uuid> = found
            .iter()
            .flat_map(|f| [rows[f.newer].id, rows[f.older].id])
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let memories = self.fetch_memories_map(&ids).await?;
        Ok(found
            .into_iter()
            .filter_map(|f| {
                Some(MemoryConflict {
                    a: memories.get(&rows[f.newer].id)?.clone(),
                    b: memories.get(&rows[f.older].id)?.clone(),
                    reason: f.reason,
                })
            })
            .collect())
    }

    /// Settles a conflict: `drop` is archived pointing to `keep` (still
    /// readable by id) and `keep` records that it supersedes it.
    ///
    /// # Errors
    ///
    /// Returns an error if either memory is missing or already archived, both
    /// are the same, or they belong to different projects.
    pub async fn resolve_conflict(&self, keep: Uuid, drop: Uuid) -> CoreResult<Memory> {
        if keep == drop {
            return Err(CoreError::Validation(
                "keep and drop must be different memories".to_string(),
            ));
        }
        let (kept, dropped) = (self.get_memory(keep).await?, self.get_memory(drop).await?);
        for m in [&kept, &dropped] {
            if let Some(by) = m.superseded_by {
                return Err(CoreError::Validation(format!(
                    "memory {} is already archived into {}",
                    short_id(m.id),
                    short_id(by)
                )));
            }
        }
        let same_project = match (kept.project_id, dropped.project_id) {
            (Some(a), Some(b)) => a == b,
            (None, None) => kept.project_name == dropped.project_name,
            _ => false,
        };
        if !same_project {
            return Err(CoreError::Validation(
                "only memories of the same project can conflict".to_string(),
            ));
        }
        // Archiving a shared memory into a personal one would hide the
        // outcome from everyone it is synced to.
        if kept.scope != dropped.scope {
            return Err(CoreError::Validation(
                "keep and drop must have the same visibility (personal or project)".to_string(),
            ));
        }
        let mut tx = self.pool.begin().await?;
        // Re-checked inside the transaction: two agents resolving the same
        // pair in opposite directions must not archive both.
        let archived = sqlx::query(
            r"
            UPDATE memories SET superseded_by = ?1, superseded_at = ?3
            WHERE id = ?2 AND superseded_by IS NULL
              AND EXISTS (SELECT 1 FROM memories k WHERE k.id = ?1 AND k.superseded_by IS NULL)
            ",
        )
        .bind(keep)
        .bind(drop)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if archived == 0 {
            return Err(CoreError::Validation(
                "one of the memories was archived meanwhile".to_string(),
            ));
        }
        // The survivor takes over the topic, so the next save under it
        // updates the memory that won instead of reviving the loser.
        if kept.topic_key.is_none()
            && let Some(topic) = &dropped.topic_key
        {
            sqlx::query("UPDATE memories SET topic_key = ?1 WHERE id = ?2")
                .bind(topic)
                .bind(keep)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query(
            "INSERT OR IGNORE INTO memory_links (from_id, to_id, relation, created_at) VALUES (?1, ?2, 'supersedes', ?3)",
        )
        .bind(keep)
        .bind(drop)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.get_memory(keep).await
    }
}

#[cfg(test)]
mod tests {
    use super::{Polarity, file_references, memories_conflict, memory_polarity, rule_subject};
    use crate::models::{Memory, MemoryKind, Visibility};
    use chrono::Utc;
    use uuid::Uuid;

    fn memory(project_id: Uuid, title: &str, content: &str) -> Memory {
        Memory {
            id: Uuid::new_v4(),
            project_id: Some(project_id),
            project_name: None,
            kind: MemoryKind::Decision,
            title: title.to_string(),
            content: content.to_string(),
            topic_key: None,
            pinned: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_used_at: None,
            use_count: 0,
            superseded_by: None,
            superseded_at: None,
            scope: Visibility::default(),
        }
    }

    #[test]
    fn opposite_rules_conflict_when_checked_directly() {
        let project = Uuid::new_v4();
        let usar = memory(project, "Usar biome para formatear", "caso 1");
        let no_usar = memory(project, "No usar biome para formatear", "caso 1");
        let otra = memory(project, "Usar biome para formatear", "caso 2");
        assert!(memories_conflict(&usar, &no_usar));
        assert!(!memories_conflict(&usar, &otra));
        assert!(!memories_conflict(
            &usar,
            &memory(Uuid::new_v4(), "No usar biome para formatear", "caso 1")
        ));
    }

    #[test]
    fn polarity_reads_spanish_and_english_without_accents() {
        assert_eq!(memory_polarity("No usar biome", ""), Polarity::Negative);
        assert_eq!(memory_polarity("Jamás tocar main", ""), Polarity::Negative);
        assert_eq!(memory_polarity("Don't use npm", ""), Polarity::Negative);
        assert_eq!(memory_polarity("Always use bun", ""), Polarity::Positive);
        assert_eq!(
            memory_polarity("Formateo", "Usar biome."),
            Polarity::Positive
        );
        assert_eq!(memory_polarity("Usar bun, no npm", ""), Polarity::Positive);
        assert_eq!(memory_polarity("Must use biome", ""), Polarity::Positive);
        assert_eq!(
            memory_polarity("Must not use biome", ""),
            Polarity::Negative
        );
        assert_eq!(
            memory_polarity("Formateo", "Lo probamos y no funcionó"),
            Polarity::Neutral
        );
        assert_eq!(memory_polarity("Plan de pruebas", ""), Polarity::Neutral);
    }

    #[test]
    fn rule_subject_ignores_the_markers() {
        assert_eq!(
            rule_subject("No usar biome para formatear"),
            rule_subject("Usar biome para formatear")
        );
        assert_eq!(rule_subject("Siempre bun"), rule_subject("Nunca bun"));
        assert_eq!(rule_subject("Plan de pruebas"), None);
    }

    #[test]
    fn file_references_skip_urls_and_versions() {
        let found =
            file_references("Ver crates/core/src/db/mod.rs, (Cargo.toml) y https://x.io/a.md v1.2");
        assert!(found.contains("crates/core/src/db/mod.rs"));
        assert!(found.contains("cargo.toml"));
        assert_eq!(found.len(), 2);
    }
}
