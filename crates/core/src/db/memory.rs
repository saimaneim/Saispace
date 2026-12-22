use crate::db::Db;
use crate::db::search::STOPWORDS;
use crate::db::validation::{one_line, text_with_limit};
use crate::error::{CoreError, CoreResult};
use crate::models::{
    ConsolidateHint, Memory, MemoryContext, MemoryKind, MemoryScope, SaveMemoryInput, SearchKind,
    SimilarMemory, Visibility,
};
use crate::secret_scrub::scrub;
use crate::topic_key::normalize_topic_key;
use chrono::{DateTime, Utc};
use std::collections::HashSet;
use uuid::Uuid;

pub const MAX_MEMORY_TITLE_CHARS: usize = 200;
pub const MAX_MEMORY_CONTENT_CHARS: usize = 20_000;
/// Duplicate pairs listed at session start: enough to prompt a merge,
/// few enough not to cost much.
pub(crate) const MAX_CONSOLIDATE_HINTS: usize = 3;
/// Preferences and pinned memories loaded per context, each with its own
/// bound: the byte budget still trims what is rendered, but a pile of newer
/// pinned memories must not hide the preferences.
const CONTEXT_SPECIAL_ROWS: usize = 200;
/// The rows behind a session context, before they are grouped.
struct ContextRows {
    /// Preferences, pinned memories and the newest session summary.
    special: Vec<Memory>,
    recent: Vec<Memory>,
    recurring: Vec<Memory>,
}

/// Times a lesson must have been recalled before the session start lists it.
pub(crate) const RECURRING_MIN_USES: i64 = 3;
/// Recurring lessons listed at session start.
pub(crate) const MAX_RECURRING: usize = 5;

/// Keeps expired temporary facts out of a query over `memories`.
pub(crate) const NOT_EXPIRED: &str = "NOT EXISTS (SELECT 1 FROM memory_expiry e \
     WHERE e.memory_id = memories.id AND julianday(e.expires_at) <= julianday('now'))";

pub(crate) const MEMORY_COLUMNS: &str = "id, project_id, NULLIF(project_name, '') AS project_name, kind, title, content, NULLIF(topic_key, '') AS topic_key, pinned, created_at, updated_at, last_used_at, use_count, superseded_by, superseded_at, scope";

/// Share of meaningful title words two memories must have in common (Jaccard)
/// to count as possible duplicates. One shared word such as a client name
/// ("Onix", "Pujades") is not enough.
pub(crate) const MIN_TITLE_SIMILARITY: f64 = 0.5;
pub(crate) const BORDERLINE_TITLE_SIMILARITY: f64 = 0.3;
pub(crate) const MIN_CONTENT_OVERLAP: f64 = 0.25;
pub(crate) const MIN_SHARED_CONTENT_WORDS: usize = 4;
/// Titles that share only a word or two (often because one is written in
/// Spanish and the other in English) still pair up when the bodies agree on
/// at least this many words.
pub(crate) const WEAK_TITLE_SIMILARITY: f64 = 0.1;
pub(crate) const MIN_SHARED_CONTENT_WORDS_WEAK_TITLE: usize = 10;

const EXTRA_STOPWORDS: &[&str] = &[
    "an", "ante", "are", "as", "at", "bajo", "be", "by", "contra", "cuando", "desde", "donde",
    "durante", "entre", "esa", "esas", "ese", "esos", "esta", "estas", "este", "estos", "from",
    "fue", "han", "hasta", "into", "it", "its", "mas", "mediante", "over", "segun", "sobre",
    "that", "these", "this", "those", "through", "tras", "under", "via", "was", "were",
];

fn fold_char(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        'ý' | 'ÿ' => 'y',
        other => other,
    }
}

pub(crate) fn fold_accents_lowercase(word: &str) -> String {
    word.chars()
        .flat_map(char::to_lowercase)
        .map(fold_char)
        .collect()
}

fn is_stopword(word: &str) -> bool {
    STOPWORDS.contains(&word) || EXTRA_STOPWORDS.contains(&word)
}

fn is_vowel(b: u8) -> bool {
    matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'y')
}

fn has_vowel(s: &str) -> bool {
    s.bytes().any(is_vowel)
}

fn vc_measure(s: &str) -> usize {
    let mut measure = 0_usize;
    let mut prev_vowel = false;
    for b in s.bytes() {
        let vowel = is_vowel(b);
        if !vowel && prev_vowel {
            measure += 1;
        }
        prev_vowel = vowel;
    }
    measure
}

fn collapse_double_consonant(s: &mut String) {
    let bytes = s.as_bytes();
    if bytes.len() >= 4 {
        let last = bytes[bytes.len() - 1];
        if last == bytes[bytes.len() - 2]
            && matches!(
                last,
                b'b' | b'd' | b'f' | b'g' | b'm' | b'n' | b'p' | b'r' | b't'
            )
        {
            s.pop();
        }
    }
}

fn strip_plural(w: &str) -> String {
    if w.len() >= 5
        && let Some(stem) = w.strip_suffix("ies")
    {
        return format!("{stem}y");
    }
    if w.len() >= 5
        && (w.ends_with("ches")
            || w.ends_with("shes")
            || w.ends_with("xes")
            || w.ends_with("zes")
            || w.ends_with("sses"))
    {
        return w[..w.len() - 2].to_string();
    }
    if w.len() >= 6 && (w.ends_with("ciones") || w.ends_with("siones")) {
        return w[..w.len() - 2].to_string();
    }
    // No "-ores/-ales/-ades" shortcut: it jumped straight from "sales" to
    // "sal" and "grades" to "grad", merging unrelated common words. The
    // plain "-s" rule below plus final-e stripping already unifies real
    // plurals ("errores" -> "error") without those collisions.
    if w.len() >= 4
        && let Some(stem) = w.strip_suffix('s')
        && !stem.ends_with(['s', 'u', 'i'])
        && !(w.len() == 4 && stem.ends_with('r'))
    {
        return stem.to_string();
    }
    w.to_string()
}

fn stem_token(folded: &str) -> String {
    if !folded.is_ascii() || folded.len() <= 3 {
        return folded.to_string();
    }
    let mut w = strip_plural(folded);

    // Nominalization suffixes. ES/EN cognates must land on one stem:
    // "configuration"/"configuración", "rotation"/"rotación",
    // "session"/"sesión", "version"/"versión".
    if w.len() >= 11
        && let Some(stem) = w
            .strip_suffix("ificacion")
            .or_else(|| w.strip_suffix("ification"))
    {
        w = format!("{stem}if");
    } else if w.len() >= 8
        && let Some(stem) = w
            .strip_suffix("acion")
            .or_else(|| w.strip_suffix("ation"))
            .or_else(|| w.strip_suffix("icion"))
            .or_else(|| w.strip_suffix("ition"))
            .or_else(|| w.strip_suffix("ucion"))
            .or_else(|| w.strip_suffix("ution"))
        && stem.len() >= 4
    {
        w = stem.to_string();
    } else if w.len() >= 6
        && let Some(stem) = w.strip_suffix("ccion")
    {
        w = format!("{stem}ction");
    } else if w.len() >= 5
        && let Some(stem) = w.strip_suffix("cion")
    {
        w = format!("{stem}tion");
    } else if w.len() >= 6
        && let Some(stem) = w.strip_suffix("ion")
        && stem.ends_with(['s', 'x'])
    {
        // "-sión"/"-xión" cognates: "session"/"sesión", "mission"/"misión",
        // "expression"/"expresión". Only after s/x, so "billion", "opinion"
        // or "champion" keep their final syllable. English doubles the "s"
        // ("session" -> "sess") while Spanish does not ("sesión" -> "ses"),
        // so one "s" is folded away here — and only here, to keep pairs
        // like "process"/"processed" intact.
        let mut cand = stem.to_string();
        collapse_double_consonant(&mut cand);
        if cand.ends_with("ss") {
            cand.pop();
        }
        if cand.len() >= 3 {
            w = cand;
        }
    }

    // Gerunds and participles. The stem must stay at least four characters,
    // so "settings" never collapses onto the unrelated common word "set".
    if w.len() >= 6
        && let Some(stem) = w.strip_suffix("ing")
        && has_vowel(stem)
    {
        let mut cand = stem.to_string();
        collapse_double_consonant(&mut cand);
        if cand.len() >= 4 {
            w = cand;
        }
    } else if w.len() >= 5
        && let Some(stem) = w.strip_suffix("ied")
    {
        w = format!("{stem}y");
    } else if w.len() >= 5
        && !w.ends_with("eed")
        && let Some(stem) = w.strip_suffix("ed")
        && has_vowel(stem)
    {
        let mut cand = stem.to_string();
        collapse_double_consonant(&mut cand);
        if cand.len() >= 4 {
            w = cand;
        }
    }

    if w.len() >= 5
        && let Some(stem) = w.strip_suffix("ify")
    {
        w = format!("{stem}if");
    }

    // Final "e" is stripped by the same yardstick for base and inflected
    // forms (one vowel-consonant pair), so "cache"/"cached", "route"/
    // "routing" or "store"/"stored" share one stem instead of diverging.
    // Words of four characters or fewer keep their "e" ("care", "site").
    if w.len() >= 5
        && !w.ends_with("ee")
        && let Some(stem) = w.strip_suffix('e')
        && vc_measure(stem) >= 1
    {
        w = stem.to_string();
    }

    if w.len() >= 4 && w.ends_with('y') && !is_vowel(w.as_bytes()[w.len() - 2]) {
        w.pop();
        w.push('i');
    }

    w
}

pub(crate) fn title_words(title: &str) -> HashSet<String> {
    let mut words = HashSet::new();
    for raw in title.split(|c: char| !c.is_alphanumeric()) {
        if raw.chars().count() < 3 {
            continue;
        }
        let folded = fold_accents_lowercase(raw);
        if is_stopword(&folded) {
            continue;
        }
        let stem = stem_token(&crate::glossary::canonical(&folded));
        if stem.chars().count() >= 2 && !is_stopword(&stem) {
            words.insert(stem);
        }
    }
    words
}

pub(crate) fn memory_tokens(title: &str, content: &str) -> HashSet<String> {
    let mut words = title_words(title);
    for raw in content.split(|c: char| !c.is_alphanumeric()) {
        if raw.chars().count() < 3 {
            continue;
        }
        let folded = fold_accents_lowercase(raw);
        if matches!(folded.as_str(), "what" | "why" | "where" | "learned") || is_stopword(&folded) {
            continue;
        }
        let stem = stem_token(&crate::glossary::canonical(&folded));
        if stem.chars().count() >= 2 && !is_stopword(&stem) {
            words.insert(stem);
        }
    }
    words
}

/// Jaccard similarity of the meaningful normalized words of two titles, from 0.0 to 1.0.
#[must_use]
pub fn title_similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (title_words(a), title_words(b));
    let union = a.union(&b).count();
    if union == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let ratio = a.intersection(&b).count() as f64 / union as f64;
    ratio
}

impl Db {
    /// # Errors
    ///
    /// Returns an error if the input is invalid or the memory cannot be stored.
    pub async fn save_memory(&self, input: SaveMemoryInput) -> CoreResult<Memory> {
        let memory = self.save_memory_at(input, Utc::now(), None).await?;
        // Connections and housekeeping happen on save, so the agent never
        // has to remember them: references become links, and only the
        // latest session summaries stay active.
        self.link_references(&memory).await?;
        self.archive_old_sessions(&memory).await?;
        Ok(memory)
    }

    /// # Errors
    ///
    /// Returns an error if the input is invalid or the memory cannot be stored.
    pub async fn save_memory_at(
        &self,
        input: SaveMemoryInput,
        updated_at: DateTime<Utc>,
        created_at: Option<DateTime<Utc>>,
    ) -> CoreResult<Memory> {
        self.upsert_memory(input, updated_at, created_at, Overwrite::Always)
            .await?
            .ok_or_else(|| CoreError::Validation("memory not stored".to_string()))
    }

    /// Saves `input` and marks `supersedes` as replaced by it. The old row
    /// keeps its content and history with `superseded_by` and `superseded_at`
    /// set, so it leaves search and context but stays auditable. Triggers move
    /// to the new memory when it has none, so recall keeps firing.
    ///
    /// Saving over the same topic updates that very row, and then there is
    /// nothing to supersede.
    ///
    /// Replacing a personal memory makes the new one personal too, so `sai
    /// sync` never exports what was private.
    ///
    /// # Errors
    ///
    /// Returns a validation error when the id is unknown, is already
    /// superseded, or belongs to another project: nothing is saved then. Also
    /// when the topic it reuses is personal and the old memory is not.
    pub async fn save_memory_superseding(
        &self,
        input: SaveMemoryInput,
        supersedes: Uuid,
    ) -> CoreResult<Memory> {
        let previous = self.get_memory(supersedes).await?;
        if previous.superseded_by.is_some() {
            return Err(CoreError::Validation(format!(
                "memory {} was already superseded",
                crate::db::memory_graph::short_id(supersedes)
            )));
        }
        if previous.project_id != input.project_id {
            return Err(CoreError::Validation(
                "superseded and replacement must share project and visibility".to_string(),
            ));
        }
        let memory = self.save_memory(input).await?;
        if memory.id == supersedes {
            return Ok(memory);
        }
        if previous.scope == Visibility::Personal {
            self.set_memory_scope(memory.id, Visibility::Personal)
                .await?;
        }
        self.supersede_memory(supersedes, memory.id).await?;
        self.get_memory(memory.id).await
    }

    /// Marks `old` as replaced by `new`, in one transaction.
    ///
    /// # Errors
    ///
    /// Returns a validation error when either id is unknown, when both are
    /// the same memory, when `old` was already superseded, or when they do
    /// not share project and visibility.
    pub async fn supersede_memory(&self, old: Uuid, new: Uuid) -> CoreResult<()> {
        if old == new {
            return Err(CoreError::Validation(
                "a memory cannot supersede itself".to_string(),
            ));
        }
        let previous = self.get_memory(old).await?;
        let replacement = self.get_memory(new).await?;
        if previous.superseded_by.is_some() {
            return Err(CoreError::Validation(format!(
                "memory {old} was already superseded"
            )));
        }
        if previous.project_id != replacement.project_id || previous.scope != replacement.scope {
            return Err(CoreError::Validation(
                "superseded and replacement must share project and visibility".to_string(),
            ));
        }
        let now = Utc::now();
        let mut tx = self.pool.begin().await?;
        let archived = sqlx::query(
            "UPDATE memories SET superseded_by = ?1, superseded_at = ?2 \
             WHERE id = ?3 AND superseded_by IS NULL",
        )
        .bind(new)
        .bind(now)
        .bind(old)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if archived == 0 {
            return Err(CoreError::Validation(format!(
                "memory {old} was already superseded"
            )));
        }
        if previous.pinned {
            sqlx::query("UPDATE memories SET pinned = 1 WHERE id = ?1")
                .bind(new)
                .execute(&mut *tx)
                .await?;
        }
        let inherited: Vec<(String,)> = sqlx::query_as(
            "SELECT pattern FROM memory_triggers WHERE memory_id = ?1 ORDER BY created_at, pattern",
        )
        .bind(old)
        .fetch_all(&mut *tx)
        .await?;
        if !inherited.is_empty() {
            let (own,): (i64,) =
                sqlx::query_as("SELECT COUNT(*) FROM memory_triggers WHERE memory_id = ?1")
                    .bind(new)
                    .fetch_one(&mut *tx)
                    .await?;
            if own == 0 {
                for (pattern,) in &inherited {
                    sqlx::query(
                        "INSERT INTO memory_triggers (memory_id, pattern, created_at) \
                         VALUES (?1, ?2, ?3)",
                    )
                    .bind(new)
                    .bind(pattern)
                    .bind(now)
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// Like [`Self::save_memory_at`], but leaves a stored row with the same
    /// topic alone (returning `None`) when it was updated after `updated_at`,
    /// or always when `updated_at` is unknown (the row is then only inserted,
    /// dated now). The check and the write are one statement, so a concurrent
    /// edit is never overwritten.
    ///
    /// # Errors
    ///
    /// Returns an error if the input is invalid or the memory cannot be stored.
    pub async fn save_memory_if_newer(
        &self,
        input: SaveMemoryInput,
        updated_at: Option<DateTime<Utc>>,
        created_at: Option<DateTime<Utc>>,
    ) -> CoreResult<Option<Memory>> {
        match updated_at {
            Some(at) => {
                self.upsert_memory(input, at, created_at, Overwrite::IfNewer)
                    .await
            }
            None => {
                self.upsert_memory(input, Utc::now(), created_at, Overwrite::Never)
                    .await
            }
        }
    }

    /// Inserts many memories in one transaction, in order.
    ///
    /// The bulk path for a benchmark haystack or an import: one commit instead
    /// of one per memory, with the same validation, secret scrubbing and topic
    /// upsert as [`Self::save_memory`]. Feed it empty topic keys to append.
    ///
    /// # Errors
    ///
    /// Returns the first validation error; nothing is stored in that case.
    pub async fn save_memories_batch(
        &self,
        inputs: Vec<SaveMemoryInput>,
    ) -> CoreResult<Vec<Memory>> {
        // Resolved before the transaction opens: the in-memory pool has a
        // single connection, and a read from inside the transaction would
        // wait for itself.
        let mut prepared = Vec::with_capacity(inputs.len());
        for input in inputs {
            prepared.push(self.prepare_memory(input, Utc::now(), None).await?);
        }
        let mut tx = self.pool.begin().await?;
        let mut saved = Vec::with_capacity(prepared.len());
        for row in &prepared {
            if let Some(memory) = insert_memory(&mut tx, row, Overwrite::Always).await? {
                saved.push(memory);
            }
        }
        tx.commit().await?;
        Ok(saved)
    }

    async fn upsert_memory(
        &self,
        input: SaveMemoryInput,
        updated_at: DateTime<Utc>,
        created_at: Option<DateTime<Utc>>,
        overwrite: Overwrite,
    ) -> CoreResult<Option<Memory>> {
        let row = self.prepare_memory(input, updated_at, created_at).await?;
        let mut connection = self.pool.acquire().await?;
        insert_memory(&mut connection, &row, overwrite).await
    }

    /// Validates, scrubs and resolves the names a memory row needs, without
    /// touching a transaction.
    async fn prepare_memory(
        &self,
        input: SaveMemoryInput,
        updated_at: DateTime<Utc>,
        created_at: Option<DateTime<Utc>>,
    ) -> CoreResult<PreparedMemory> {
        let title = text_with_limit("title", &one_line(&input.title), MAX_MEMORY_TITLE_CHARS)?;
        let content = text_with_limit("content", &input.content, MAX_MEMORY_CONTENT_CHARS)?;
        let title = scrub(&title).0;
        let content = scrub(&content).0;
        let project_name = match (input.project_id, input.project_name.as_deref()) {
            (Some(id), _) => {
                self.get_project(id)
                    .await?
                    .ok_or(CoreError::NotFound {
                        entity: "project",
                        id,
                    })?
                    .name
            }
            (None, Some(name)) => name.trim().to_string(),
            (None, None) => String::new(),
        };
        // Empty result = no topic: the upsert below only matches non-empty keys.
        let topic_key = match input.topic_key.as_deref() {
            None => String::new(),
            Some(raw) => normalize_topic_key(raw, &project_name),
        };
        Ok(PreparedMemory {
            id: Uuid::now_v7(),
            project_id: input.project_id,
            project_name,
            kind: input.kind,
            title,
            content,
            topic_key,
            created_at: created_at.unwrap_or(updated_at),
            updated_at,
        })
    }

    /// # Errors
    ///
    /// Returns an error if the memory does not exist or the query fails.
    pub async fn get_memory(&self, id: Uuid) -> CoreResult<Memory> {
        let sql = format!("SELECT {MEMORY_COLUMNS} FROM memories WHERE id = ?1");
        sqlx::query_as::<_, Memory>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(CoreError::NotFound {
                entity: "memory",
                id,
            })
    }

    /// # Errors
    ///
    /// Returns an error if the memories cannot be loaded.
    pub async fn recent_memories(&self, scope: MemoryScope, limit: i64) -> CoreResult<Vec<Memory>> {
        self.recent_memories_with(scope, None, limit, false).await
    }

    /// Like [`Self::recent_memories`], of one kind only and optionally with
    /// superseded and expired memories too (audit and history views).
    ///
    /// # Errors
    ///
    /// Returns an error if the memories cannot be loaded.
    pub async fn recent_memories_with(
        &self,
        scope: MemoryScope,
        kind: Option<MemoryKind>,
        limit: i64,
        include_superseded: bool,
    ) -> CoreResult<Vec<Memory>> {
        let limit = limit.clamp(1, 200);
        // Bound flags in the WHERE made SQLite scan and sort every memory; a
        // scope per query keeps the active-memories index in play.
        let hidden = if include_superseded {
            String::new()
        } else {
            format!("superseded_by IS NULL AND {NOT_EXPIRED} AND ")
        };
        let arms: Vec<(Option<Uuid>, &str)> = match scope {
            MemoryScope::All => vec![(None, "")],
            MemoryScope::GlobalOnly => {
                vec![(None, " AND project_id IS NULL AND project_name = ''")]
            }
            // A project lists its own rows and the global ones.
            MemoryScope::Project(id) => vec![
                (Some(id), " AND project_id = ?"),
                (None, " AND project_id IS NULL AND project_name = ''"),
            ],
        };
        let mut items = Vec::new();
        for (project_id, arm) in arms {
            let sql = format!(
                "SELECT {MEMORY_COLUMNS} FROM memories
                 WHERE {hidden}(? IS NULL OR kind = ?){arm}
                 ORDER BY updated_at DESC LIMIT ?"
            );
            let mut query = sqlx::query_as::<_, Memory>(sqlx::AssertSqlSafe(sql))
                .bind(kind)
                .bind(kind);
            if let Some(id) = project_id {
                query = query.bind(id);
            }
            items.extend(query.bind(limit).fetch_all(&self.pool).await?);
        }
        items.sort_by_key(|m| std::cmp::Reverse(m.updated_at));
        items.truncate(usize::try_from(limit).unwrap_or(0));
        Ok(items)
    }

    /// The project's own live memories, newest first (no global ones).
    ///
    /// # Errors
    ///
    /// Returns an error if the memories cannot be loaded.
    pub async fn project_memories(&self, project_id: Uuid, limit: i64) -> CoreResult<Vec<Memory>> {
        let sql = format!(
            r"
            SELECT {MEMORY_COLUMNS}
            FROM memories
            WHERE superseded_by IS NULL AND {NOT_EXPIRED} AND project_id = ?1
            ORDER BY updated_at DESC
            LIMIT ?2
            "
        );
        Ok(
            sqlx::query_as::<_, Memory>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(project_id)
                .bind(limit.clamp(1, 200))
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// Session-start context: every preference, pinned memories, the newest
    /// session summary (older ones are superseded) and up to `limit` others.
    ///
    /// # Errors
    ///
    /// Returns an error if the memories cannot be loaded.
    pub async fn memory_context(
        &self,
        scope: MemoryScope,
        limit: i64,
    ) -> CoreResult<MemoryContext> {
        let rows = self.context_lists(scope, limit).await?;
        let mut shown = rows.special.clone();
        shown.extend(rows.recent.iter().cloned());
        let dupes = self.duplicate_hints(&shown, MAX_CONSOLIDATE_HINTS);
        Ok(Self::build_context(limit, &dupes, rows))
    }

    /// # Errors
    ///
    /// Returns an error if the memories cannot be loaded.
    pub async fn memory_context_with_dupes(
        &self,
        scope: MemoryScope,
        limit: i64,
        dupes: &[crate::db::DuplicatePair],
    ) -> CoreResult<MemoryContext> {
        let rows = self.context_lists(scope, limit).await?;
        Ok(Self::build_context(limit, dupes, rows))
    }

    /// The rows a session context shows: every preference, pinned memory and
    /// the newest session summary, plus the newest ordinary memories. Two
    /// small queries instead of decoding the whole recent history.
    async fn context_lists(&self, scope: MemoryScope, limit: i64) -> CoreResult<ContextRows> {
        // Each category gets its own bound: one shared limit let newer pinned
        // memories push out every preference, or vice versa. One read
        // transaction so the sections come from the same snapshot and a
        // memory cannot land in two of them or in none.
        let bound = i64::try_from(CONTEXT_SPECIAL_ROWS).unwrap_or(40);
        let mut tx = self.pool.begin().await?;
        let mut special = self
            .scoped_context_rows_on(&mut tx, scope, "kind = 'preference'", bound)
            .await?;
        // A preference is reported as a preference even when pinned.
        special.extend(
            self.scoped_context_rows_on(
                &mut tx,
                scope,
                "pinned = 1 AND kind <> 'preference' AND kind <> 'session_summary'",
                bound,
            )
            .await?,
        );
        // Only the newest summary is shown.
        special.extend(
            self.scoped_context_rows_on(&mut tx, scope, "kind = 'session_summary'", 1)
                .await?,
        );
        let recent = self
            .scoped_context_rows_on(
                &mut tx,
                scope,
                "kind <> 'preference' AND kind <> 'session_summary' AND pinned = 0",
                limit.clamp(1, 100) * 2,
            )
            .await?;
        // A lesson with a `cmd:` guard is enforced before the command runs,
        // so its seat goes to one that can only be reminded.
        let recurring_filter = format!(
            "kind = 'bugfix' AND use_count >= {RECURRING_MIN_USES} \
             AND id IN (SELECT memory_id FROM memory_triggers) \
             AND id NOT IN (SELECT memory_id FROM memory_triggers WHERE pattern LIKE 'cmd:%')"
        );
        let mut recurring = self
            .scoped_context_rows_on(&mut tx, scope, &recurring_filter, bound)
            .await?;
        tx.rollback().await?;
        recurring.sort_by_key(|m| std::cmp::Reverse(m.use_count));
        recurring.truncate(MAX_RECURRING);
        Ok(ContextRows {
            special,
            recent,
            recurring,
        })
    }

    /// Context rows for one scope and filter, newest first. A project sees its
    /// own rows and the global ones: asking for both in one OR made SQLite
    /// sort every active memory in a temp b-tree, so each half is a plain
    /// equality that uses the active-memories index and they merge here.
    async fn scoped_context_rows_on(
        &self,
        connection: &mut sqlx::SqliteConnection,
        scope: MemoryScope,
        filter: &str,
        limit: i64,
    ) -> CoreResult<Vec<Memory>> {
        let arms: Vec<(Option<Uuid>, &str)> = match scope {
            MemoryScope::All => vec![(None, "")],
            MemoryScope::GlobalOnly => {
                vec![(None, " AND project_id IS NULL AND project_name = ''")]
            }
            MemoryScope::Project(id) => vec![
                (Some(id), " AND project_id = ?"),
                (None, " AND project_id IS NULL AND project_name = ''"),
            ],
        };
        let mut rows = Vec::new();
        for (project_id, arm) in arms {
            let sql = format!(
                "SELECT {MEMORY_COLUMNS} FROM memories
                 WHERE superseded_by IS NULL AND {NOT_EXPIRED} AND ({filter}){arm}
                 ORDER BY updated_at DESC LIMIT ?"
            );
            let mut query = sqlx::query_as::<_, Memory>(sqlx::AssertSqlSafe(sql));
            if let Some(id) = project_id {
                query = query.bind(id);
            }
            rows.extend(query.bind(limit).fetch_all(&mut *connection).await?);
        }
        // The project's own rows lead: global ones only fill what is left.
        rows.sort_by_key(|m| (m.project_id.is_none(), std::cmp::Reverse(m.updated_at)));
        rows.truncate(usize::try_from(limit).unwrap_or(0));
        Ok(rows)
    }

    /// Groups the loaded rows into the context sections.
    #[must_use]
    fn build_context(
        limit: i64,
        dupes: &[crate::db::DuplicatePair],
        ContextRows {
            special,
            recent,
            recurring,
        }: ContextRows,
    ) -> MemoryContext {
        let limit = usize::try_from(limit.clamp(1, 100)).unwrap_or(1);
        let mut context = MemoryContext {
            recurring,
            ..MemoryContext::default()
        };
        for memory in special {
            match memory.kind {
                MemoryKind::Preference => context.preferences.push(memory),
                MemoryKind::SessionSummary => {
                    if context.last_session.is_none() {
                        context.last_session = Some(memory);
                    }
                }
                _ => context.pinned.push(memory),
            }
        }
        // Each memory shows once: pinned wins over recurring, and recurring
        // over the plain list.
        let pinned = &context.pinned;
        context
            .recurring
            .retain(|m| !pinned.iter().any(|p| p.id == m.id));
        let recurring = &context.recurring;
        context.memories = recent
            .into_iter()
            .filter(|m| !recurring.iter().any(|r| r.id == m.id))
            .take(limit)
            .collect();
        context.consolidate = dupes
            .iter()
            .take(MAX_CONSOLIDATE_HINTS)
            .map(|pair| ConsolidateHint {
                a: pair.a.id,
                a_title: pair.a.title.clone(),
                b: pair.b.id,
                b_title: pair.b.title.clone(),
            })
            .collect();
        context
    }

    /// Memories in the same scope whose title shares words with `memory`'s
    /// title, so the caller can merge or delete duplicates instead of piling
    /// them up. Session summaries are history, never duplicates.
    ///
    /// # Errors
    ///
    /// Returns an error if the search or the follow-up lookups fail.
    pub async fn similar_memories(
        &self,
        memory: &Memory,
        limit: i64,
    ) -> CoreResult<Vec<SimilarMemory>> {
        if memory.kind == MemoryKind::SessionSummary {
            return Ok(Vec::new());
        }
        let scope = MemoryScope::for_project(memory.project_id);
        let hits = self
            .search_titles(&memory.title, scope, limit.saturating_add(10))
            .await?;
        let mut similar = Vec::new();
        for hit in hits {
            if hit.kind != SearchKind::Memory
                || hit.id == memory.id
                || title_similarity(&memory.title, &hit.title) < MIN_TITLE_SIMILARITY
            {
                continue;
            }
            let other = self.get_memory(hit.id).await?;
            if other.kind == MemoryKind::SessionSummary {
                continue;
            }
            similar.push(SimilarMemory {
                topic_key: other.topic_key.clone().unwrap_or_default(),
                hit,
            });
            if similar.len() >= usize::try_from(limit).unwrap_or(0) {
                break;
            }
        }
        Ok(similar)
    }

    /// # Errors
    ///
    /// Returns an error if the memory does not exist or the delete fails.
    pub async fn delete_memory(&self, id: Uuid) -> CoreResult<()> {
        let result = sqlx::query("DELETE FROM memories WHERE id = ?1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(CoreError::NotFound {
                entity: "memory",
                id,
            });
        }
        Ok(())
    }

    /// # Errors
    ///
    /// Returns an error if the memories cannot be updated.
    pub async fn link_memories_by_name(&self, project_id: Uuid, name: &str) -> CoreResult<u64> {
        let result = sqlx::query(
            "UPDATE OR IGNORE memories SET project_id = ?1 WHERE project_id IS NULL AND project_name = ?2",
        )
        .bind(project_id)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::title_similarity;

    #[test]
    fn title_similarity_ignores_a_single_shared_name() {
        assert!(
            title_similarity(
                "Onix: encargos duplicados por carrera con la IA",
                "Onix: trabajador 1 de Cegid empresa 552 sobrescrito",
            ) < 0.5
        );
        assert!(
            title_similarity(
                "Stack detection, tech_rules and FTS5 search",
                "saispace UI rules and AI context files",
            ) < 0.5
        );
        assert!(
            title_similarity(
                "Database connection pooling configuration",
                "Database connection pooling settings",
            ) >= 0.5
        );
        assert!(title_similarity("Baúl de claves", "Claves del baúl cifradas") >= 0.5);
        assert!(title_similarity("", "de la") < 0.5);
    }

    #[test]
    fn title_similarity_normalizes_plurals_stems_accents_and_cognates() {
        assert!(
            title_similarity(
                "PostgreSQL connection pool configuration",
                "PostgreSQL connection pooling settings",
            ) >= 0.5
        );
        assert!(
            title_similarity(
                "Stripe webhook signature verification",
                "Verify Stripe webhook HMAC signatures",
            ) >= 0.5
        );
        assert!(
            title_similarity(
                "Idempotency keys for payment charges",
                "Payment charge idempotency key handling",
            ) >= 0.5
        );
        assert!(
            title_similarity(
                "Configuración de rotación de claves",
                "Configuration key rotation",
            ) >= 0.5
        );
        assert!(
            title_similarity(
                "Retry failed webhook deliveries",
                "Retried failed webhook delivery",
            ) >= 0.5
        );
        assert!(title_similarity("CORS origins allowed", "Core engine limits",) < 0.5);
    }

    #[test]
    fn title_similarity_rejects_false_friend_stems() {
        let distinct = [
            // "-ing" must not collapse "settings" onto "set".
            ("Settings", "Set de datos"),
            // The plural rules must not merge unrelated words.
            ("Sales report", "Salt water"),
            ("Grades validation", "Grad student rules"),
            ("Locales comerciales", "Local development"),
            // Consistent e-stripping must not create new collisions.
            ("Cache invalidation", "Cash flow report"),
            ("Static analysis rules", "Stats collection rules"),
            ("Session handling", "SES email setup"),
            ("Care package", "Car rental"),
            ("Route limits", "Root causes"),
            ("Changed files", "Charge files"),
            // "-ion" stripping stays away from look-alikes.
            ("Billing totals", "Billion events"),
            ("Question answering", "Quest rewards"),
            ("Mission planning", "Miss meeting"),
            ("Production deploy", "Product catalog"),
            // Different topics sharing a single word are never duplicates.
            ("Connection pool", "Content pool"),
            ("Keys rotation", "Key performance"),
            ("Site reliability", "Sitemap generation"),
        ];
        for (a, b) in distinct {
            assert!(
                title_similarity(a, b) < 0.5,
                "false friends matched: {a:?} vs {b:?}"
            );
        }
    }

    #[test]
    fn title_similarity_matches_inflections_plurals_and_cognates() {
        let same_topic = [
            // Base and inflected forms now share one stem.
            ("Cache eviction policy", "Cached eviction policy"),
            ("Route matching rules", "Routing matching rules"),
            ("Score aggregation limits", "Scoring aggregation limits"),
            ("Share link expiry", "Sharing link expiry"),
            ("Store credentials safely", "Stored credentials safely"),
            ("Merge conflicts handling", "Merged conflicts handling"),
            ("Change password process", "Changed password process"),
            ("Streaming exports", "Streamed exports"),
            ("Copied files", "Copy files"),
            // ES/EN cognates converge through the nominalization suffixes.
            ("Session tokens", "Tokens de sesión"),
            ("Control de versiones", "Version control"),
            ("Expresión regular", "Regular expression"),
            ("Decisión final", "Final decision"),
            ("Extensión de browser", "Browser extension"),
            ("Errores de validación", "Validation errors"),
            // Plurals on both languages.
            ("Policy enforcement", "Policies enforcement"),
            ("Claves de acceso", "Clave de acceso"),
            ("Origins allowlist", "Origin allowlist"),
        ];
        for (a, b) in same_topic {
            assert!(
                title_similarity(a, b) >= 0.5,
                "expected duplicates failed to match: {a:?} vs {b:?}"
            );
        }
    }
}

/// A validated memory row, resolved and scrubbed, ready for one insert.
struct PreparedMemory {
    id: Uuid,
    project_id: Option<Uuid>,
    project_name: String,
    kind: MemoryKind,
    title: String,
    content: String,
    topic_key: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

async fn insert_memory(
    connection: &mut sqlx::SqliteConnection,
    row: &PreparedMemory,
    overwrite: Overwrite,
) -> CoreResult<Option<Memory>> {
    let sql = format!(
        r"
        INSERT INTO memories (id, project_id, project_name, kind, title, content, topic_key, created_at, updated_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
        ON CONFLICT (IIF(project_id IS NULL, 'name:' || project_name, hex(project_id)), topic_key)
        WHERE topic_key <> '' AND superseded_by IS NULL
        DO UPDATE SET kind = excluded.kind, title = excluded.title, content = excluded.content,
                      project_name = excluded.project_name, updated_at = excluded.updated_at
        WHERE ?10 = 0 OR (?10 = 1 AND julianday(memories.updated_at) <= julianday(excluded.updated_at))
        RETURNING {MEMORY_COLUMNS}
        "
    );
    Ok(sqlx::query_as::<_, Memory>(sqlx::AssertSqlSafe(sql))
        .bind(row.id)
        .bind(row.project_id)
        .bind(&row.project_name)
        .bind(row.kind)
        .bind(&row.title)
        .bind(&row.content)
        .bind(&row.topic_key)
        .bind(row.created_at)
        .bind(row.updated_at)
        .bind(overwrite as i64)
        .fetch_optional(&mut *connection)
        .await?)
}

/// What an upsert does to a stored row with the same topic.
#[derive(Clone, Copy)]
enum Overwrite {
    Always = 0,
    IfNewer = 1,
    Never = 2,
}
