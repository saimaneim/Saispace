use crate::db::Db;
use crate::db::memory::NOT_EXPIRED;
use crate::error::{CoreError, CoreResult};
use crate::models::{AnchorState, MemoryScope, SearchHit, SearchKind};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use uuid::Uuid;

const MAX_TERMS: usize = 16;
/// Rows holding only some of the words are fetched when fewer than this many
/// rows hold all of them: enough exact hits answer the query on their own,
/// and the second query would double the cost of every ordinary search.
const LOOSE_FILL_BELOW: usize = 5;
pub const DEFAULT_SEARCH_LIMIT: i64 = 20;
pub const MAX_SEARCH_LIMIT: i64 = 100;

/// Candidates fetched per requested hit, so recency and diversity can
/// re-order them without extra queries. Deterministic: no randomness.
const RERANK_FACTOR: i64 = 4;
const MAX_CANDIDATES: i64 = 400;
/// Relevance halves every 90 days without use, but never below the floor:
/// age may decide a tie, never bury a good memory on its own.
const DECAY_HALF_LIFE_DAYS: f64 = 90.0;
const DECAY_FLOOR: f64 = 0.75;
/// At most this many memories of one topic in the visible top-K.
const MAX_PER_TOPIC: usize = 2;
/// A memory whose files moved since it was written is demoted, not hidden:
/// the note may still be right, it just needs a look.
const STALE_PENALTY: f64 = 0.85;
/// One whose files are gone is demoted further.
const ORPHANED_PENALTY: f64 = 0.75;
/// A neighbor reached through one link scores this fraction of its seed.
const HOP_DECAY: f64 = 0.5;
/// Neighbors added per query, so the visible list does not fill with them.
const MAX_NEIGHBORS: usize = 5;

/// Anything the ranking needs from `memories` besides the FTS row.
struct RankMeta {
    pinned: bool,
    protected: bool,
    topic: Option<String>,
    last_seen: DateTime<Utc>,
}

/// One row of [`Db::rank_meta`].
type RankRow = (
    Uuid,
    bool,
    String,
    String,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    bool,
);

/// SQLite's `bm25` is negative and better when smaller: flip it so bigger is
/// better, and keep odd positive values from dominating.
fn relevance(rank: f64) -> f64 {
    if rank < 0.0 {
        -rank
    } else {
        1.0 / (1.0 + rank)
    }
}

/// Soft recency factor in `[DECAY_FLOOR, 1]`.
fn decay(age_days: f64) -> f64 {
    let fresh = 0.5_f64.powf(age_days.max(0.0) / DECAY_HALF_LIFE_DAYS);
    DECAY_FLOOR + (1.0 - DECAY_FLOOR) * fresh
}

/// Re-ranks FTS hits: relevance times a soft recency factor for memories,
/// pinned memories and preferences untouched, and no topic may take more
/// than [`MAX_PER_TOPIC`] slots of the visible top-K. Ties keep id order, so
/// the output is stable for the same data and query.
/// Relevance times recency and anchor penalties; the anchor state is also
/// recorded on the hit so callers can show it.
fn score_hit(
    hit: &mut SearchHit,
    meta: &HashMap<Uuid, RankMeta>,
    anchors: &HashMap<Uuid, AnchorState>,
    now: DateTime<Utc>,
) -> f64 {
    let mut score = relevance(hit.rank);
    if hit.kind == SearchKind::Memory
        && let Some(m) = meta.get(&hit.id)
        && !m.pinned
        && !m.protected
    {
        #[allow(clippy::cast_precision_loss)] // days as a float is exact enough
        let age_days = (now - m.last_seen).num_seconds() as f64 / 86_400.0;
        score *= decay(age_days);
    }
    if hit.kind == SearchKind::Memory
        && let Some(state) = anchors.get(&hit.id)
        && *state != AnchorState::Fresh
    {
        score *= if *state == AnchorState::Orphaned {
            ORPHANED_PENALTY
        } else {
            STALE_PENALTY
        };
        hit.anchor = Some(state.as_str().to_string());
    }
    score
}

fn rerank(
    hits: Vec<SearchHit>,
    meta: &HashMap<Uuid, RankMeta>,
    anchors: &HashMap<Uuid, AnchorState>,
    now: DateTime<Utc>,
    limit: usize,
) -> Vec<SearchHit> {
    let scored: Vec<(f64, SearchHit)> = hits
        .into_iter()
        .map(|mut hit| {
            let score = score_hit(&mut hit, meta, anchors, now);
            (score, hit)
        })
        .collect();
    visible_from(scored, meta, limit)
}

/// Sorts by score, keeps at most [`MAX_PER_TOPIC`] memories of one topic and
/// returns the first `limit`.
fn visible_from(
    mut scored: Vec<(f64, SearchHit)>,
    meta: &HashMap<Uuid, RankMeta>,
    limit: usize,
) -> Vec<SearchHit> {
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.id.cmp(&b.1.id))
    });

    let mut visible: Vec<SearchHit> = Vec::with_capacity(limit);
    let mut deferred: Vec<SearchHit> = Vec::new();
    let mut per_topic: HashMap<String, usize> = HashMap::new();
    for (_, hit) in scored {
        let topic = (hit.kind == SearchKind::Memory)
            .then(|| meta.get(&hit.id).and_then(|m| m.topic.clone()))
            .flatten();
        if let Some(topic) = topic {
            let seen = per_topic.entry(topic).or_insert(0);
            if *seen >= MAX_PER_TOPIC && visible.len() < limit {
                deferred.push(hit);
                continue;
            }
            *seen += 1;
        }
        visible.push(hit);
        if visible.len() == limit {
            break;
        }
    }
    visible.extend(
        deferred
            .into_iter()
            .take(limit.saturating_sub(visible.len())),
    );
    visible
}

/// Words that carry no meaning on their own; dropped unless nothing else is left.
pub(crate) const STOPWORDS: &[&str] = &[
    "a", "al", "como", "con", "de", "del", "el", "en", "es", "la", "las", "lo", "los", "o", "para",
    "pero", "por", "que", "se", "sin", "su", "sus", "un", "una", "unos", "unas", "y", "and", "for",
    "in", "is", "of", "on", "or", "the", "to", "with",
];

/// Question and function words: they say how a question is asked, not what
/// it is about. Dropped from searches like [`STOPWORDS`], but not from the
/// duplicate detector, which compares statements rather than questions.
const QUESTION_WORDS: &[&str] = &[
    "about", "after", "an", "any", "are", "as", "at", "be", "been", "before", "by", "can", "could",
    "cual", "cuando", "did", "do", "does", "donde", "from", "had", "has", "have", "he", "her",
    "him", "his", "how", "i", "it", "its", "me", "my", "she", "should", "some", "that", "their",
    "them", "there", "these", "they", "this", "those", "was", "we", "were", "what", "when",
    "where", "which", "who", "why", "will", "would", "you", "your",
];

/// Words at least this long match as a prefix of their root, so "ledger"
/// finds "ledgers" and "deadlock" finds "deadlocked". Shorter ones match
/// exactly: "id"* would match half the index.
const PREFIX_MIN_CHARS: usize = 4;

/// Inflection endings cut before the prefix match; what is left is still a
/// prefix of every inflected form ("policies" -> "polic", "timeouts" -> "timeout").
const INFLECTIONS: &[&str] = &["ies", "ing", "ed", "es", "s"];

/// `term` without its inflection ending, when enough of it is left.
fn root(term: &str) -> &str {
    INFLECTIONS
        .iter()
        .find_map(|ending| {
            term.strip_suffix(ending)
                .filter(|rest| rest.chars().count() >= PREFIX_MIN_CHARS)
        })
        .unwrap_or(term)
}

/// One word as an FTS5 phrase: a prefix of its root when it is long enough
/// (or the last word, which may still be being typed), else the exact word.
fn word_phrase(word: &str, last: bool) -> String {
    if word.chars().count() >= PREFIX_MIN_CHARS {
        format!("\"{}\"*", root(word))
    } else if last {
        format!("\"{word}\"*")
    } else {
        format!("\"{word}\"")
    }
}

fn is_noise(term: &str) -> bool {
    let folded = crate::glossary::fold(term);
    STOPWORDS.contains(&folded.as_str()) || QUESTION_WORDS.contains(&folded.as_str())
}

/// One query word as an FTS5 expression: the word and its translations.
fn term_expression(term: &str, last: bool) -> String {
    let mut forms = vec![word_phrase(term, last)];
    forms.extend(
        crate::glossary::translations(term)
            .iter()
            .map(|word| word_phrase(word, false)),
    );
    forms.dedup();
    if forms.len() == 1 {
        forms.remove(0)
    } else {
        format!("({})", forms.join(" OR "))
    }
}

/// The words of `query` worth looking for, each one as an FTS5 expression.
fn search_terms(query: &str) -> CoreResult<Vec<String>> {
    let terms: Vec<&str> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let meaningful: Vec<&str> = terms.iter().copied().filter(|t| !is_noise(t)).collect();
    let terms = if meaningful.is_empty() {
        terms
    } else {
        meaningful
    };
    let terms = &terms[..terms.len().min(MAX_TERMS)];
    let Some((last, head)) = terms.split_last() else {
        return Err(CoreError::Validation(
            "search query must contain at least one letter or digit".to_string(),
        ));
    };
    let mut parts: Vec<String> = head.iter().map(|t| term_expression(t, false)).collect();
    parts.push(term_expression(last, true));
    Ok(parts)
}

fn build_match_query(query: &str, any: bool) -> CoreResult<String> {
    Ok(search_terms(query)?.join(if any { " OR " } else { " AND " }))
}

impl Db {
    /// Searches everything (`None`) or one project plus global rows.
    ///
    /// # Errors
    ///
    /// Returns an error if the search query fails.
    pub async fn search(
        &self,
        query: &str,
        project_id: Option<Uuid>,
        limit: Option<i64>,
    ) -> CoreResult<Vec<SearchHit>> {
        let scope = project_id.map_or(MemoryScope::All, MemoryScope::Project);
        self.search_scoped(query, scope, limit).await
    }

    /// Rows that hold every term first, then rows that hold some of them,
    /// ranked by relevance, so one missing word does not hide the answer.
    ///
    /// # Errors
    ///
    /// Returns an error if the search query fails.
    pub async fn search_scoped(
        &self,
        query: &str,
        scope: MemoryScope,
        limit: Option<i64>,
    ) -> CoreResult<Vec<SearchHit>> {
        self.search_scoped_with(query, scope, limit, false).await
    }

    /// Like [`Self::search_scoped`], optionally including memories that were
    /// superseded: they leave the visible results but stay searchable for audit.
    ///
    /// # Errors
    ///
    /// Returns an error if the search query fails.
    pub async fn search_scoped_with(
        &self,
        query: &str,
        scope: MemoryScope,
        limit: Option<i64>,
        include_superseded: bool,
    ) -> CoreResult<Vec<SearchHit>> {
        let limit = limit
            .unwrap_or(DEFAULT_SEARCH_LIMIT)
            .clamp(1, MAX_SEARCH_LIMIT);
        let terms = search_terms(query)?;
        let hits = self
            .run_search(&terms.join(" AND "), &[], scope, limit, include_superseded)
            .await?;
        let wanted = usize::try_from(limit).unwrap_or(usize::MAX);
        if hits.len() >= wanted.min(LOOSE_FILL_BELOW) {
            return Ok(hits);
        }
        // Rows holding every word come first; the free slots go to rows
        // that hold some of them, so a short exact list does not hide the
        // answer phrased with other words.
        let loose = self
            .run_search(
                &terms.join(" OR "),
                &terms,
                scope,
                limit,
                include_superseded,
            )
            .await?;
        let mut hits = hits;
        for hit in loose {
            if hits.len() >= wanted {
                break;
            }
            if !hits
                .iter()
                .any(|seen| seen.id == hit.id && seen.kind == hit.kind)
            {
                hits.push(hit);
            }
        }
        Ok(hits)
    }

    /// Rows whose title shares any word with `title`.
    pub(crate) async fn search_titles(
        &self,
        title: &str,
        scope: MemoryScope,
        limit: i64,
    ) -> CoreResult<Vec<SearchHit>> {
        self.run_search(
            &format!("title : ({})", build_match_query(title, true)?),
            &[],
            scope,
            limit.clamp(1, MAX_SEARCH_LIMIT),
            false,
        )
        .await
    }

    /// With `terms`, the share of them that a row holds counts too, up to twice
    /// the relevance: among rows that miss some words, one with a single rare
    /// word would come before one that holds nearly all of them.
    async fn run_search(
        &self,
        match_query: &str,
        terms: &[String],
        scope: MemoryScope,
        limit: i64,
        include_superseded: bool,
    ) -> CoreResult<Vec<SearchHit>> {
        // The shapes are built as text on purpose: a boolean bound parameter
        // in an OR made SQLite scan every FTS match (2x slower), and the
        // scope collapses to a simple equality for one project.
        let (scope_clause, scope_bind) = match scope {
            MemoryScope::All => ("1 = 1", None),
            // A project sees its own rows plus the global ones; a memory with
            // a project_name belongs to a project that is not registered yet.
            MemoryScope::Project(id) => (
                "(project_id = ? OR (project_id IS NULL AND NOT (kind = 'memory' AND EXISTS (
                   SELECT 1 FROM memories m
                   WHERE m.id = search_index.ref_id AND m.project_name <> ''))))",
                Some(id),
            ),
            MemoryScope::GlobalOnly => (
                "project_id IS NULL AND NOT (kind = 'memory' AND EXISTS (
                   SELECT 1 FROM memories m
                   WHERE m.id = search_index.ref_id AND m.project_name <> ''))",
                None,
            ),
        };
        let hidden = if include_superseded {
            ""
        } else {
            "AND NOT (kind = 'memory' AND EXISTS (
                 SELECT 1 FROM memories m
                 LEFT JOIN memory_expiry e ON e.memory_id = m.id
                 WHERE m.id = search_index.ref_id
                   AND (m.superseded_by IS NOT NULL
                        OR julianday(e.expires_at) <= julianday('now'))))"
        };
        let (coverage, share) = if terms.len() > 1 {
            let each = vec![
                "SELECT rowid AS id FROM search_index WHERE search_index MATCH ?";
                terms.len()
            ];
            (
                format!(
                    "JOIN (SELECT id, COUNT(*) * 1.0 / {} AS share FROM ({}) GROUP BY id) held
                       ON held.id = search_index.rowid",
                    terms.len(),
                    each.join(" UNION ALL ")
                ),
                "* (1.0 + held.share)",
            )
        } else {
            (String::new(), "")
        };
        let sql = format!(
            r"
            SELECT kind,
                   ref_id AS id,
                   project_id,
                   title,
                   snippet(search_index, -1, '[', ']', '…', 12) AS snippet,
                   bm25(search_index, 0.0, 0.0, 0.0, 4.0, 1.0, 2.0) {share} AS rank
            FROM search_index {coverage}
            WHERE search_index MATCH ?
              AND ({scope_clause})
              {hidden}
            ORDER BY rank
            LIMIT ?
            "
        );
        let mut query = sqlx::query_as::<_, SearchHit>(sqlx::AssertSqlSafe(sql));
        if !coverage.is_empty() {
            for term in terms {
                query = query.bind(term);
            }
        }
        query = query.bind(match_query);
        if let Some(project_id) = scope_bind {
            query = query.bind(project_id);
        }
        let hits = query
            .bind((limit * RERANK_FACTOR).min(MAX_CANDIDATES))
            .fetch_all(&self.pool)
            .await?;
        let mut meta = self.rank_meta(&hits).await?;
        let memory_ids: Vec<Uuid> = hits
            .iter()
            .filter(|h| h.kind == SearchKind::Memory)
            .map(|h| h.id)
            .collect();
        let anchors = self.anchor_states(&memory_ids).await?;
        let visible = usize::try_from(limit).unwrap_or(1);
        let now = Utc::now();
        let seeds = rerank(hits, &meta, &anchors, now, visible);
        self.expand_one_hop(seeds, &mut meta, &anchors, scope, visible, now)
            .await
    }

    /// Adds the neighbors of the seeds with a fraction of their score.
    async fn expand_one_hop(
        &self,
        seeds: Vec<SearchHit>,
        meta: &mut HashMap<Uuid, RankMeta>,
        anchors: &HashMap<Uuid, AnchorState>,
        scope: MemoryScope,
        visible: usize,
        now: DateTime<Utc>,
    ) -> CoreResult<Vec<SearchHit>> {
        let seed_ids: Vec<Uuid> = seeds
            .iter()
            .filter(|h| h.kind == SearchKind::Memory)
            .map(|h| h.id)
            .collect();
        if seed_ids.is_empty() {
            return Ok(seeds);
        }
        let weakest = seeds
            .iter()
            .filter(|h| h.kind == SearchKind::Memory)
            .map(|h| {
                let mut copy = h.clone();
                score_hit(&mut copy, meta, anchors, now)
            })
            .fold(f64::INFINITY, f64::min);
        let mut scored: Vec<(f64, SearchHit)> = Vec::new();
        for hit in &seeds {
            let mut copy = hit.clone();
            let seed_score = score_hit(&mut copy, meta, anchors, now);
            scored.push((seed_score, copy));
        }
        let neighbors = self
            .linked_neighbors(&seed_ids, scope, MAX_NEIGHBORS)
            .await?;
        let neighbor_ids: Vec<Uuid> = neighbors.iter().map(|(hit, _)| hit.id).collect();
        let mut neighbor_anchors = self.anchor_states(&neighbor_ids).await?;
        for (neighbor, weight) in neighbors {
            if seeds.iter().any(|hit| hit.id == neighbor.id) {
                continue;
            }
            let mut hit = neighbor;
            let mut hop_score = weakest * HOP_DECAY * weight;
            if let Some(state) = neighbor_anchors.remove(&hit.id)
                && state != AnchorState::Fresh
            {
                hop_score *= if state == AnchorState::Orphaned {
                    ORPHANED_PENALTY
                } else {
                    STALE_PENALTY
                };
                hit.anchor = Some(state.as_str().to_string());
            }
            meta.insert(
                hit.id,
                RankMeta {
                    pinned: false,
                    protected: false,
                    topic: None,
                    last_seen: now,
                },
            );
            scored.push((hop_score, hit));
        }
        Ok(visible_from(scored, meta, visible))
    }

    /// One hop through `memory_links` from the seed memories, keeping the
    /// strongest weight per neighbor and the search's scope.
    async fn linked_neighbors(
        &self,
        seed_ids: &[Uuid],
        scope: MemoryScope,
        limit: usize,
    ) -> CoreResult<Vec<(SearchHit, f64)>> {
        if seed_ids.is_empty() {
            return Ok(Vec::new());
        }
        let list = (1..=seed_ids.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT from_id, to_id, weight FROM memory_links
             WHERE from_id IN ({list}) OR to_id IN ({list})"
        );
        let mut query = sqlx::query_as::<_, (Uuid, Uuid, f64)>(sqlx::AssertSqlSafe(sql));
        for id in seed_ids {
            query = query.bind(*id);
        }
        let edges: Vec<(Uuid, Uuid, f64)> = query.fetch_all(&self.pool).await?;
        let mut weights: HashMap<Uuid, f64> = HashMap::new();
        for (from, to, weight) in edges {
            let neighbor = if seed_ids.contains(&from) { to } else { from };
            if seed_ids.contains(&neighbor) {
                continue;
            }
            weights
                .entry(neighbor)
                .and_modify(|current| *current = current.max(weight))
                .or_insert(weight);
        }
        if weights.is_empty() {
            return Ok(Vec::new());
        }
        let (mode, project_id) = match scope {
            MemoryScope::All => (0, None),
            MemoryScope::GlobalOnly => (1, None),
            MemoryScope::Project(id) => (2, Some(id)),
        };
        let ids: Vec<Uuid> = weights.keys().copied().collect();
        let list = (3..3 + ids.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT id, project_id, title, content FROM memories
             WHERE superseded_by IS NULL AND {NOT_EXPIRED}
               AND (?1 = 0
                    OR (?1 = 1 AND project_id IS NULL AND project_name = '')
                    OR (?1 = 2 AND (project_id = ?2
                        OR (project_id IS NULL AND project_name = ''))))
               AND id IN ({list})"
        );
        let mut query =
            sqlx::query_as::<_, (Uuid, Option<Uuid>, String, String)>(sqlx::AssertSqlSafe(sql))
                .bind(mode)
                .bind(project_id);
        for id in &ids {
            query = query.bind(*id);
        }
        let rows: Vec<(Uuid, Option<Uuid>, String, String)> = query.fetch_all(&self.pool).await?;
        let mut out = Vec::new();
        for (id, project_id, title, content) in rows {
            let Some(weight) = weights.get(&id).copied() else {
                continue;
            };
            let snippet: String = content.chars().take(160).collect();
            out.push((
                SearchHit {
                    kind: SearchKind::Memory,
                    id,
                    project_id,
                    title,
                    snippet,
                    rank: 0.0,
                    anchor: None,
                },
                weight,
            ));
        }
        out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.id.cmp(&b.0.id)));
        out.truncate(limit);
        Ok(out)
    }

    /// Metadata of the memory hits, in one query, for [`rerank`].
    async fn rank_meta(&self, hits: &[SearchHit]) -> CoreResult<HashMap<Uuid, RankMeta>> {
        let ids: Vec<Uuid> = hits
            .iter()
            .filter(|h| h.kind == SearchKind::Memory)
            .map(|h| h.id)
            .collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut query = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT m.id, m.pinned, m.kind, COALESCE(m.topic_key, ''), m.updated_at, \
                    m.last_used_at,
                    EXISTS(SELECT 1 FROM memory_triggers t
                           WHERE t.memory_id = m.id AND t.pattern LIKE 'env:%')
             FROM memories m WHERE m.id IN (",
        );
        let mut separated = query.separated(", ");
        for id in &ids {
            separated.push_bind(*id);
        }
        separated.push_unseparated(")");
        let rows: Vec<RankRow> = query.build_query_as().fetch_all(&self.pool).await?;
        Ok(rows
            .into_iter()
            .map(
                |(id, pinned, kind, topic, updated_at, last_used_at, host)| {
                    (
                        id,
                        RankMeta {
                            pinned,
                            protected: kind == "preference" || host,
                            topic: (!topic.is_empty()).then_some(topic),
                            last_seen: last_used_at.unwrap_or(updated_at),
                        },
                    )
                },
            )
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::{RankMeta, build_match_query, rerank};
    use crate::models::{SearchHit, SearchKind};
    use chrono::{Duration, Utc};
    use std::collections::HashMap;
    use uuid::Uuid;

    fn hit(kind: SearchKind, rank: f64) -> SearchHit {
        SearchHit {
            kind,
            id: Uuid::now_v7(),
            project_id: None,
            title: "Memory".to_string(),
            snippet: String::new(),
            rank,
            anchor: None,
        }
    }

    fn meta(
        pinned: bool,
        protected: bool,
        topic: Option<&str>,
        last_seen: chrono::DateTime<Utc>,
    ) -> RankMeta {
        RankMeta {
            pinned,
            protected,
            topic: topic.map(str::to_string),
            last_seen,
        }
    }

    #[test]
    fn a_fresh_memory_beats_an_old_one_with_the_same_relevance() {
        let now = Utc::now();
        let fresh = hit(SearchKind::Memory, -5.0);
        let old = hit(SearchKind::Memory, -5.0);
        let map = HashMap::from([
            (fresh.id, meta(false, false, None, now)),
            (old.id, meta(false, false, None, now - Duration::days(400))),
        ]);
        let ranked = rerank(
            vec![old.clone(), fresh.clone()],
            &map,
            &HashMap::new(),
            now,
            10,
        );
        assert_eq!(ranked[0].id, fresh.id, "recency decides the tie");
        assert_eq!(ranked[1].id, old.id);
    }

    #[test]
    fn pinned_and_preferences_ignore_decay() {
        let now = Utc::now();
        let old_at = now - Duration::days(900);
        let contender = hit(SearchKind::Memory, -5.0);
        let pinned = hit(SearchKind::Memory, -5.0);
        let preference = hit(SearchKind::Memory, -5.0);
        let stale = hit(SearchKind::Memory, -5.0);
        let stale_id = stale.id;
        let map = HashMap::from([
            (contender.id, meta(false, false, None, now)),
            (pinned.id, meta(true, false, None, old_at)),
            (preference.id, meta(false, true, None, old_at)),
            (stale.id, meta(false, false, None, old_at)),
        ]);
        let ranked = rerank(
            vec![stale, pinned, preference, contender],
            &map,
            &HashMap::new(),
            now,
            10,
        );
        let order: Vec<Uuid> = ranked.iter().map(|h| h.id).collect();
        assert_eq!(order.len(), 4);
        assert_eq!(order[3], stale_id, "only the plain old memory is decayed");
    }

    #[test]
    fn one_topic_cannot_take_the_whole_top_k() {
        let now = Utc::now();
        let first = hit(SearchKind::Memory, -9.0);
        let second = hit(SearchKind::Memory, -8.0);
        let third = hit(SearchKind::Memory, -7.0);
        let deferred_id = third.id;
        let other = hit(SearchKind::Memory, -1.0);
        let map = HashMap::from([
            (first.id, meta(false, false, Some("deploy"), now)),
            (second.id, meta(false, false, Some("deploy"), now)),
            (third.id, meta(false, false, Some("deploy"), now)),
            (other.id, meta(false, false, Some("storage"), now)),
        ]);
        let ranked = rerank(
            vec![first, second, third, other],
            &map,
            &HashMap::new(),
            now,
            10,
        );
        let ids: Vec<Uuid> = ranked.iter().map(|h| h.id).collect();
        assert_eq!(ids.len(), 4, "the deferred one still appears, later");
        assert!(
            !ids[..3].contains(&deferred_id),
            "a third memory of one topic does not take a top-3 slot: {ids:?}"
        );
        assert_eq!(ids[3], deferred_id);
    }

    #[test]
    fn quotes_terms_and_matches_long_words_by_root() {
        assert_eq!(
            build_match_query("tauri v2 perm", false).ok().as_deref(),
            Some("\"tauri\"* AND \"v2\" AND \"perm\"*")
        );
        assert_eq!(
            build_match_query("x\" NEAR b*", false).ok().as_deref(),
            Some("\"x\" AND \"NEAR\"* AND \"b\"*")
        );
        assert_eq!(
            build_match_query("ledgers timeouts", false).ok().as_deref(),
            Some("\"ledger\"* AND \"timeout\"*")
        );
        assert!(build_match_query("  -- \"\" ", false).is_err());
    }

    #[test]
    fn drops_stopwords_and_question_words_and_adds_translations() {
        assert_eq!(
            build_match_query("desplegar el CRM en la NAS", false)
                .ok()
                .as_deref(),
            Some("(\"desplegar\"* OR \"deploy\"*) AND \"CRM\" AND \"NAS\"*")
        );
        assert_eq!(
            build_match_query("when did the deploy fail", true)
                .ok()
                .as_deref(),
            Some("(\"deploy\"* OR \"desplegar\"* OR \"despliegue\"*) OR \"fail\"*")
        );
        assert_eq!(
            build_match_query("de la", false).ok().as_deref(),
            Some("\"de\" AND \"la\"*")
        );
    }
}
