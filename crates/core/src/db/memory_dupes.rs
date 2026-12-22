use crate::db::Db;
use crate::db::memory::{
    BORDERLINE_TITLE_SIMILARITY, MEMORY_COLUMNS, MIN_CONTENT_OVERLAP, MIN_SHARED_CONTENT_WORDS,
    MIN_SHARED_CONTENT_WORDS_WEAK_TITLE, MIN_TITLE_SIMILARITY, NOT_EXPIRED, WEAK_TITLE_SIMILARITY,
    memory_tokens, title_words,
};
use crate::error::CoreResult;
use crate::models::{Memory, MemoryScope};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::QueryBuilder;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const CONTENT_BATCH_SIZE: usize = 500;
const PER_MEMORY_MATCH_CAP: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicatePair {
    pub a: Memory,
    pub b: Memory,
}

#[derive(Clone, sqlx::FromRow)]
struct DupeHeaderRow {
    id: Uuid,
    project_id: Option<Uuid>,
    project_name: Option<String>,
    title: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct ContentRow {
    id: Uuid,
    content: String,
}

#[derive(Clone, Copy)]
enum CandidateKind {
    Confirmed(usize),
    /// Titles close enough that a moderate content overlap confirms it.
    Borderline(usize),
    /// Titles that barely meet: the bodies must agree on many more words.
    Weak(usize),
}

struct CandidatePair {
    a_idx: usize,
    b_idx: usize,
    a_updated: DateTime<Utc>,
    a_created: DateTime<Utc>,
    b_updated: DateTime<Utc>,
    a_id: Uuid,
}

fn is_global(project_id: Option<Uuid>, project_name: Option<&str>) -> bool {
    project_id.is_none() && project_name.unwrap_or("").is_empty()
}

fn same_project(a: &DupeHeaderRow, b: &DupeHeaderRow) -> bool {
    match (a.project_id, b.project_id) {
        (Some(pa), Some(pb)) => pa == pb,
        (None, None) => {
            is_global(a.project_id, a.project_name.as_deref())
                && is_global(b.project_id, b.project_name.as_deref())
        }
        _ => false,
    }
}

fn pair_key(a_id: Uuid, b_id: Uuid) -> (Uuid, Uuid) {
    if a_id < b_id {
        (a_id, b_id)
    } else {
        (b_id, a_id)
    }
}

fn order_pair_indices(rows: &[DupeHeaderRow], i: usize, j: usize) -> (usize, usize) {
    let a = &rows[i];
    let b = &rows[j];
    if (a.updated_at, a.created_at, a.id) >= (b.updated_at, b.created_at, b.id) {
        (i, j)
    } else {
        (j, i)
    }
}

fn intersection_len_sorted(a: &[u32], b: &[u32]) -> usize {
    let (mut ia, mut ib, mut shared) = (0_usize, 0_usize, 0_usize);
    while ia < a.len() && ib < b.len() {
        match a[ia].cmp(&b[ib]) {
            std::cmp::Ordering::Less => ia += 1,
            std::cmp::Ordering::Greater => ib += 1,
            std::cmp::Ordering::Equal => {
                shared += 1;
                ia += 1;
                ib += 1;
            }
        }
    }
    shared
}

fn jaccard_sorted(a: &[u32], b: &[u32]) -> f64 {
    let shared = intersection_len_sorted(a, b);
    let union = a.len() + b.len() - shared;
    if union == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let ratio = shared as f64 / union as f64;
    ratio
}

fn combined_overlap_matches(a: &HashSet<String>, b: &HashSet<String>, min_shared: usize) -> bool {
    let shared = a.intersection(b).count();
    if shared < min_shared {
        return false;
    }
    let union = a.len() + b.len() - shared;
    if union == 0 {
        return false;
    }
    #[allow(clippy::cast_precision_loss)]
    let ratio = shared as f64 / union as f64;
    ratio >= MIN_CONTENT_OVERLAP
}

fn build_word_index(rows: &[DupeHeaderRow]) -> (Vec<Vec<u32>>, Vec<Vec<usize>>) {
    let mut vocab: HashMap<String, u32> = HashMap::new();
    let mut word_ids = Vec::with_capacity(rows.len());
    let mut inverted: Vec<Vec<usize>> = Vec::new();

    for (idx, row) in rows.iter().enumerate() {
        let words = title_words(&row.title);
        let mut ids = Vec::with_capacity(words.len());
        for word in words {
            let next_id = u32::try_from(vocab.len()).unwrap_or(u32::MAX);
            let wid = *vocab.entry(word).or_insert_with(|| {
                inverted.push(Vec::new());
                next_id
            });
            ids.push(wid);
        }
        ids.sort_unstable();
        ids.dedup();
        for &wid in &ids {
            inverted[wid as usize].push(idx);
        }
        word_ids.push(ids);
    }

    (word_ids, inverted)
}

fn collect_candidates(
    rows: &[DupeHeaderRow],
    word_ids: &[Vec<u32>],
    inverted: &[Vec<usize>],
    weak: bool,
) -> (Vec<Vec<CandidateKind>>, HashSet<usize>) {
    let mut per_row: Vec<Vec<CandidateKind>> = vec![Vec::new(); rows.len()];
    let mut borderline_indices = HashSet::new();
    let mut candidate_marks = vec![0_usize; rows.len()];
    let mut mark = 0_usize;
    let mut ordered_terms: Vec<u32> = Vec::new();
    let mut candidates: Vec<usize> = Vec::new();

    for (i, row) in rows.iter().enumerate() {
        let terms = &word_ids[i];
        if terms.is_empty() {
            continue;
        }
        mark += 1;
        ordered_terms.clear();
        ordered_terms.extend_from_slice(terms);
        ordered_terms.sort_unstable_by_key(|&wid| inverted[wid as usize].len());

        // A candidate shares at least `min_shared` title words, so it shows
        // up in the posting list of one of the rarest `len - min_shared + 1`
        // words. Weak pairs need only one shared word: every list is walked.
        let min_shared = if weak {
            1
        } else {
            (terms.len() * 3).div_ceil(10).max(1)
        };
        let prefix_len = terms.len().saturating_sub(min_shared) + 1;

        candidates.clear();
        for &wid in ordered_terms.iter().take(prefix_len) {
            for &j in &inverted[wid as usize] {
                if j != i && candidate_marks[j] != mark {
                    candidate_marks[j] = mark;
                    candidates.push(j);
                }
            }
        }
        candidates.sort_unstable();

        let mut confirmed = 0_usize;
        let mut row_borderline = Vec::new();
        for &j in &candidates {
            if !same_project(row, &rows[j]) {
                continue;
            }
            let sim = jaccard_sorted(terms, &word_ids[j]);
            if sim >= MIN_TITLE_SIMILARITY {
                per_row[i].push(CandidateKind::Confirmed(j));
                confirmed += 1;
                if confirmed >= PER_MEMORY_MATCH_CAP {
                    break;
                }
            } else if sim >= BORDERLINE_TITLE_SIMILARITY {
                per_row[i].push(CandidateKind::Borderline(j));
                row_borderline.push(j);
            } else if weak && sim >= WEAK_TITLE_SIMILARITY {
                per_row[i].push(CandidateKind::Weak(j));
                row_borderline.push(j);
            }
        }
        if !row_borderline.is_empty() {
            borderline_indices.insert(i);
            borderline_indices.extend(row_borderline);
        }
    }

    (per_row, borderline_indices)
}

/// Pair indexes (a, b) of look-alikes, best first. Pure: the caller brings
/// the headers and, for borderline pairs, the content.
fn rank_pairs(
    rows: &[DupeHeaderRow],
    contents: &HashMap<Uuid, String>,
    limit: usize,
) -> Vec<(usize, usize)> {
    let (word_ids, inverted) = build_word_index(rows);
    // The session hint runs on every start: it keeps to the cheap tiers.
    let (per_row_candidates, borderline_indices) =
        collect_candidates(rows, &word_ids, &inverted, false);
    rank_candidates(
        rows,
        contents,
        limit,
        &per_row_candidates,
        &borderline_indices,
    )
}

/// Ranks candidates that are already built: `duplicate_pairs_capped` needs
/// the borderline rows to fetch their contents, so rebuilding the index and
/// the candidates for it doubled that work.
fn rank_candidates(
    rows: &[DupeHeaderRow],
    contents: &HashMap<Uuid, String>,
    limit: usize,
    per_row_candidates: &[Vec<CandidateKind>],
    borderline_indices: &HashSet<usize>,
) -> Vec<(usize, usize)> {
    if limit == 0 || rows.len() < 2 {
        return Vec::new();
    }
    let content_tokens: HashMap<usize, HashSet<String>> = borderline_indices
        .iter()
        .filter_map(|idx| {
            let idx = *idx;
            let content = contents.get(&rows[idx].id)?;
            Some((idx, memory_tokens(&rows[idx].title, content)))
        })
        .collect();
    let mut candidate_pairs = Vec::new();
    let mut seen = HashSet::new();
    for (i, candidates) in per_row_candidates.iter().enumerate() {
        let mut matched = 0_usize;
        for cand in candidates {
            let (j, is_match) = match *cand {
                CandidateKind::Confirmed(j) => (j, true),
                CandidateKind::Borderline(j) | CandidateKind::Weak(j) => {
                    let min_shared = if matches!(cand, CandidateKind::Weak(_)) {
                        MIN_SHARED_CONTENT_WORDS_WEAK_TITLE
                    } else {
                        MIN_SHARED_CONTENT_WORDS
                    };
                    let ok = match (content_tokens.get(&i), content_tokens.get(&j)) {
                        (Some(ta), Some(tb)) => combined_overlap_matches(ta, tb, min_shared),
                        _ => false,
                    };
                    (j, ok)
                }
            };
            if !is_match {
                continue;
            }
            matched += 1;
            if seen.insert(pair_key(rows[i].id, rows[j].id)) {
                let (a_idx, b_idx) = order_pair_indices(rows, i, j);
                candidate_pairs.push(CandidatePair {
                    a_idx,
                    b_idx,
                    a_updated: rows[a_idx].updated_at,
                    a_created: rows[a_idx].created_at,
                    b_updated: rows[b_idx].updated_at,
                    a_id: rows[a_idx].id,
                });
            }
            if matched >= PER_MEMORY_MATCH_CAP {
                break;
            }
        }
    }
    candidate_pairs.sort_by(|p1, p2| {
        p2.a_updated
            .cmp(&p1.a_updated)
            .then_with(|| p2.a_created.cmp(&p1.a_created))
            .then_with(|| p2.b_updated.cmp(&p1.b_updated))
            .then_with(|| p1.a_id.cmp(&p2.a_id))
    });
    candidate_pairs.truncate(limit);
    candidate_pairs
        .into_iter()
        .map(|pair| (pair.a_idx, pair.b_idx))
        .collect()
}

impl Db {
    async fn fetch_dupe_headers(
        &self,
        scope: MemoryScope,
        max_rows: usize,
    ) -> CoreResult<Vec<DupeHeaderRow>> {
        let (mode, project_id) = match scope {
            MemoryScope::All => (0, None),
            MemoryScope::GlobalOnly => (1, None),
            MemoryScope::Project(id) => (2, Some(id)),
        };
        let sql = format!(
            r"
            SELECT id,
                   project_id,
                   NULLIF(project_name, '') AS project_name,
                   title,
                   created_at,
                   updated_at
            FROM memories
            WHERE superseded_by IS NULL AND {NOT_EXPIRED}
              AND kind <> 'session_summary'
              AND (?1 = 0
                   OR (project_id IS NULL AND project_name = '')
                   OR (?1 = 2 AND project_id = ?2))
            ORDER BY updated_at DESC, created_at DESC, id DESC
            LIMIT ?3
            "
        );
        let rows = sqlx::query_as::<_, DupeHeaderRow>(sqlx::AssertSqlSafe(sql))
            .bind(mode)
            .bind(project_id)
            .bind(i64::try_from(max_rows).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
    }

    async fn fetch_contents_map(&self, ids: &[Uuid]) -> CoreResult<HashMap<Uuid, String>> {
        let mut map = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(CONTENT_BATCH_SIZE) {
            let mut qb = QueryBuilder::new("SELECT id, content FROM memories WHERE id IN (");
            let mut separated = qb.separated(", ");
            for id in chunk {
                separated.push_bind(*id);
            }
            separated.push_unseparated(")");
            let rows = qb
                .build_query_as::<ContentRow>()
                .fetch_all(&self.pool)
                .await?;
            for row in rows {
                map.insert(row.id, row.content);
            }
        }
        Ok(map)
    }

    pub(crate) async fn fetch_memories_map(
        &self,
        ids: &[Uuid],
    ) -> CoreResult<HashMap<Uuid, Memory>> {
        let mut map = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(CONTENT_BATCH_SIZE) {
            let mut qb = QueryBuilder::new(format!(
                "SELECT {MEMORY_COLUMNS} FROM memories WHERE id IN ("
            ));
            let mut separated = qb.separated(", ");
            for id in chunk {
                separated.push_bind(*id);
            }
            separated.push_unseparated(")");
            let rows = qb.build_query_as::<Memory>().fetch_all(&self.pool).await?;
            for row in rows {
                map.insert(row.id, row);
            }
        }
        Ok(map)
    }

    /// # Errors
    ///
    /// Returns an error if the memories cannot be loaded.
    pub async fn duplicate_pairs(
        &self,
        scope: MemoryScope,
        limit: usize,
    ) -> CoreResult<Vec<DuplicatePair>> {
        self.duplicate_pairs_capped(scope, limit, usize::MAX).await
    }

    /// Like [`Self::duplicate_pairs`], looking only at the newest `max_rows`
    /// memories: a hint for the session context does not need the whole DB.
    ///
    /// # Errors
    ///
    /// Returns an error if the memories cannot be read.
    pub async fn duplicate_pairs_capped(
        &self,
        scope: MemoryScope,
        limit: usize,
        max_rows: usize,
    ) -> CoreResult<Vec<DuplicatePair>> {
        let rows = self.fetch_dupe_headers(scope, max_rows).await?;
        if rows.len() < 2 {
            return Ok(Vec::new());
        }
        let (word_ids, inverted) = build_word_index(&rows);
        let (per_row_candidates, borderline_indices) =
            collect_candidates(&rows, &word_ids, &inverted, true);
        let ids: Vec<Uuid> = borderline_indices.iter().map(|&idx| rows[idx].id).collect();
        let contents = if ids.is_empty() {
            HashMap::new()
        } else {
            self.fetch_contents_map(&ids).await?
        };
        let pairs = rank_candidates(
            &rows,
            &contents,
            limit,
            &per_row_candidates,
            &borderline_indices,
        );
        let needed_ids: Vec<Uuid> = pairs
            .iter()
            .flat_map(|(a, b)| [rows[*a].id, rows[*b].id])
            .collect();
        let memories = self.fetch_memories_map(&needed_ids).await?;
        Ok(pairs
            .into_iter()
            .filter_map(|(a_idx, b_idx)| {
                Some(DuplicatePair {
                    a: memories.get(&rows[a_idx].id)?.clone(),
                    b: memories.get(&rows[b_idx].id)?.clone(),
                })
            })
            .collect())
    }

    /// The same look-alike hint, computed from memories already in memory.
    /// The session context loads them anyway, so this saves a second scan.
    #[must_use]
    pub fn duplicate_hints(&self, memories: &[Memory], limit: usize) -> Vec<DuplicatePair> {
        let rows: Vec<DupeHeaderRow> = memories
            .iter()
            .filter(|m| m.kind != crate::models::MemoryKind::SessionSummary)
            .map(|m| DupeHeaderRow {
                id: m.id,
                project_id: m.project_id,
                project_name: m.project_name.clone(),
                title: m.title.clone(),
                created_at: m.created_at,
                updated_at: m.updated_at,
            })
            .collect();
        let contents: HashMap<Uuid, String> =
            memories.iter().map(|m| (m.id, m.content.clone())).collect();
        rank_pairs(&rows, &contents, limit)
            .into_iter()
            .filter_map(|(a_idx, b_idx)| {
                let a = memories.iter().find(|m| m.id == rows[a_idx].id)?;
                let b = memories.iter().find(|m| m.id == rows[b_idx].id)?;
                Some(DuplicatePair {
                    a: a.clone(),
                    b: b.clone(),
                })
            })
            .collect()
    }
}
