use crate::db::memory_graph::short_id;
use crate::models::{Memory, MemoryContext, MemoryKind, MemoryLink, MemoryRelation, Project};
use std::fmt::Write as _;

/// Default size cap of the session context, in bytes. Sections are filled in
/// priority order (preferences, environment, recurring mistakes, temporary,
/// pinned, last session, memories) and stop when the cap is reached.
pub const CONTEXT_BUDGET: usize = 5_000;
/// Smallest accepted cap: enough for the header and the top preferences.
pub const MIN_CONTEXT_BUDGET: usize = 1_000;
/// Share of the budget preferences may take (in percent), so the project's
/// own memories still fit after them.
const PREFERENCES_SHARE_PERCENT: usize = 45;
/// Characters of each preference's rule in the index: the title names it, the
/// rule says what to do; the reason waits for `sai memory get`.
const PREFERENCE_CHARS: usize = 120;
/// Characters of the last session summary in the index.
const LAST_SESSION_CHARS: usize = 400;

/// Context budget from `SAISPACE_CONTEXT_BYTES`, or the default.
#[must_use]
pub fn context_budget_from_env() -> usize {
    std::env::var("SAISPACE_CONTEXT_BYTES")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map_or(CONTEXT_BUDGET, |n| n.max(MIN_CONTEXT_BUDGET))
}

const CUT_NOTE: &str = "- … more: `sai memory search`\n";

/// Appends `line` while it fits in `budget`; once one line does not fit,
/// every later line is dropped and a single cut note is written.
struct Budget {
    max: usize,
    full: bool,
}

impl Budget {
    fn push(&mut self, out: &mut String, line: &str) -> bool {
        if self.full {
            return false;
        }
        if out.len() + line.len() + CUT_NOTE.len() > self.max {
            self.full = true;
            out.push_str(CUT_NOTE);
            return false;
        }
        out.push_str(line);
        true
    }

    /// Writes `header` and then `lines` while they fit. The header only goes
    /// in together with its first line, so a section is never left empty.
    /// Lines are formatted lazily: nothing past the cap is built.
    fn section(&mut self, out: &mut String, header: &str, lines: impl Iterator<Item = String>) {
        if self.full {
            return;
        }
        let mut lines = lines.peekable();
        let Some(first) = lines.peek() else {
            return;
        };
        if out.len() + header.len() + first.len() + CUT_NOTE.len() > self.max {
            self.full = true;
            out.push_str(CUT_NOTE);
            return;
        }
        out.push_str(header);
        for line in lines {
            if !self.push(out, &line) {
                break;
            }
        }
    }

    /// [`Self::section`] limited to `cap` bytes of its own: past it the
    /// section ends with the cut note and later sections still get the rest.
    fn section_capped(
        &mut self,
        out: &mut String,
        header: &str,
        lines: impl Iterator<Item = String>,
        cap: usize,
    ) {
        if self.full {
            return;
        }
        let max = self.max;
        self.max = (out.len() + cap).min(max);
        self.section(out, header, lines);
        self.max = max;
        self.full = out.len() + CUT_NOTE.len() > max;
    }
}

/// Notice prepended to the session-start index after Claude Code compacts the
/// conversation, reminding the agent to persist what it worked on.
pub const COMPACT_NOTICE: &str = "## First action after compaction\nSave a `session_summary` of the work done before compaction (Goal, Discoveries, Accomplished, Next steps): `save_memory` with kind session_summary, or `sai memory save --kind session_summary`. Reuse the session topic_key if you already saved one.\n";

#[must_use]
pub fn render_compact_notice() -> &'static str {
    COMPACT_NOTICE
}

/// `## Goal` is a heading; `#123` and `#[derive]` are text.
fn without_heading_marks(line: &str) -> &str {
    let rest = line.trim_start_matches('#');
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        rest.trim()
    } else {
        line
    }
}

#[must_use]
pub fn excerpt(text: &str, max: usize) -> String {
    let flat = text
        .lines()
        .map(|l| without_heading_marks(l.trim()))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    if flat.chars().count() <= max {
        return flat;
    }
    let cut: String = flat.chars().take(max).collect();
    // End on a whole word when one ends close to the limit: half a word reads
    // as a different one.
    let next_is_space = flat.chars().nth(max).is_some_and(char::is_whitespace);
    let word_end = cut
        .char_indices()
        .rev()
        .take_while(|(_, c)| !c.is_whitespace())
        .last()
        .map_or(cut.len(), |(i, _)| i);
    let keep = if next_is_space || cut[..word_end].chars().count() * 4 < max * 3 {
        cut.as_str()
    } else {
        &cut[..word_end]
    };
    format!(
        "{}…",
        keep.trim_end()
            .trim_end_matches([',', ';', ':', '·'])
            .trim_end()
    )
}

/// The rule itself, without the "What:" label nor the "Why:" rationale:
/// the agent needs the rule every session, the reason only when it opens it.
#[must_use]
pub fn rule_preview(text: &str, max: usize) -> String {
    let flat = excerpt(text, usize::MAX);
    let body = ["What:", "**What**:", "Qué:", "**Qué**:"]
        .iter()
        .find_map(|label| flat.strip_prefix(label))
        .unwrap_or(&flat)
        .trim_start();
    let rule = ["· Why:", "· **Why**:", " Why:", "Por qué:"]
        .iter()
        .filter_map(|marker| body.find(marker))
        .min()
        .map_or(body, |cut| &body[..cut])
        .trim_end_matches([' ', '·']);
    excerpt(rule, max)
}

#[must_use]
pub fn kind_label(kind: MemoryKind) -> &'static str {
    match kind {
        MemoryKind::Decision => "decision",
        MemoryKind::Architecture => "architecture",
        MemoryKind::Bugfix => "bugfix",
        MemoryKind::Pattern => "pattern",
        MemoryKind::Config => "config",
        MemoryKind::Discovery => "discovery",
        MemoryKind::Preference => "preference",
        MemoryKind::SessionSummary => "session_summary",
        MemoryKind::Note => "note",
    }
}

/// Host lessons (`env:` triggers), shown in full: they apply right away.
fn render_environment(out: &mut String, budget: &mut Budget, context: &MemoryContext) {
    let hosts: Vec<&str> = context
        .hosts
        .iter()
        .map(|h| crate::recall::host_label(h))
        .collect();
    let header = format!(
        "\n## Environment: {} (apply without being reminded)\n",
        hosts.join(" + ")
    );
    let lines = context.environment.iter().map(|m| {
        format!(
            "- {}: {} [{}]\n",
            excerpt(&m.title, 90),
            crate::recall::lesson_text(&m.content, 200),
            short_id(m.id)
        )
    });
    budget.section(out, &header, lines);
}

/// Lessons recalled again and again: named up front so the agent avoids the
/// mistake instead of paying a failed call to be reminded.
fn render_recurring(out: &mut String, budget: &mut Budget, context: &MemoryContext) {
    let lines = context.recurring.iter().map(|m| {
        format!(
            "- {}: {} [{}]\n",
            excerpt(&m.title, 90),
            crate::recall::lesson_text(&m.content, 160),
            short_id(m.id)
        )
    });
    budget.section(
        out,
        "\n## Recurring mistakes (avoid before running the command)\n",
        lines,
    );
}

fn render_temporary(out: &mut String, budget: &mut Budget, context: &MemoryContext) {
    let lines = context.temporary.iter().map(|t| {
        format!(
            "- {}: {} · until {} [{}]\n",
            t.memory.title,
            rule_preview(&t.memory.content, 160),
            t.expires_at.format("%Y-%m-%d %H:%M UTC"),
            short_id(t.memory.id)
        )
    });
    budget.section(
        out,
        "\n## Temporary state\nFacts that expire: weigh them before acting (e.g. do not delegate to a provider out of quota).\n",
        lines,
    );
}

/// Sections of a session summary worth reading at the next start: where it
/// was going and what was left. What was found and done is one
/// `sai memory get` away.
const SESSION_KEPT_SECTIONS: &[&str] = &["goal", "what", "next steps", "next", "pending"];

/// The goal and next steps of a session summary, or its opening when it has
/// no such sections.
fn session_brief(content: &str) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut keeping = false;
    for line in content.lines() {
        let trimmed = line.trim().trim_start_matches('#').trim();
        let label = trimmed
            .split_once(':')
            .map(|(label, _)| label.trim().trim_matches('*').to_lowercase());
        let is_header = label
            .as_deref()
            .is_some_and(|label| !label.is_empty() && label.len() <= 24 && !label.starts_with('-'))
            && !line.starts_with([' ', '\t', '-', '*']);
        if is_header {
            keeping = label
                .as_deref()
                .is_some_and(|label| SESSION_KEPT_SECTIONS.contains(&label));
        }
        if keeping && !trimmed.is_empty() {
            kept.push(trimmed.to_string());
        }
    }
    if kept.is_empty() {
        return excerpt(content, LAST_SESSION_CHARS);
    }
    excerpt(&kept.join("\n"), LAST_SESSION_CHARS)
}

#[must_use]
pub fn render_context(project: Option<&Project>, context: &MemoryContext) -> String {
    render_context_within(project, context, CONTEXT_BUDGET)
}

/// [`render_context`] capped at `max_bytes` (at least [`MIN_CONTEXT_BUDGET`]).
#[must_use]
pub fn render_context_within(
    project: Option<&Project>,
    context: &MemoryContext,
    max_bytes: usize,
) -> String {
    let mut out = String::new();
    let mut budget = Budget {
        max: max_bytes.max(MIN_CONTEXT_BUDGET),
        full: false,
    };
    match project {
        Some(p) => {
            let _ = writeln!(out, "# {} memory ({})", p.name, p.path);
        }
        None => out.push_str("# Global memory (this directory has no memories of its own yet)\n"),
    }
    out.push_str(
        "`sai memory get <id>`, `search \"<text>\"`, `save --topic X --title X --content X` (correction: `--kind preference`; always ban: `--never-run <cmd>[ on main]|--never-edit <glob>|--never-write \"<glob>:<code>\"`)\n",
    );
    let preferences = context.preferences.iter().map(|m| {
        format!(
            "- {}: {} [{}]\n",
            m.title,
            rule_preview(&m.content, PREFERENCE_CHARS),
            short_id(m.id)
        )
    });
    let preferences_cap = budget.max * PREFERENCES_SHARE_PERCENT / 100;
    budget.section_capped(&mut out, "\n## Preferences\n", preferences, preferences_cap);
    render_environment(&mut out, &mut budget, context);
    render_recurring(&mut out, &mut budget, context);
    render_temporary(&mut out, &mut budget, context);
    let pinned = context.pinned.iter().map(|m| {
        format!(
            "- [{}] {} · {}\n  {}\n",
            kind_label(m.kind),
            m.title,
            short_id(m.id),
            excerpt(&m.content, 240)
        )
    });
    budget.section(&mut out, "\n## Pinned\n", pinned);
    if let Some(m) = &context.last_session {
        let header = format!(
            "\n## Last session · {} · {}\n",
            m.updated_at.format("%Y-%m-%d"),
            short_id(m.id),
        );
        budget.section(
            &mut out,
            &header,
            std::iter::once(format!("{}\n", session_brief(&m.content))),
        );
    }
    let memories = context.memories.iter().map(|m| {
        format!(
            "- {} · {} {}\n",
            excerpt(&m.title, 90),
            kind_label(m.kind),
            short_id(m.id)
        )
    });
    budget.section(&mut out, "\n## Memories\n", memories);
    let consolidate = context.consolidate.iter().map(|hint| {
        format!(
            "- {} {} ≈ {} {}\n",
            short_id(hint.a),
            excerpt(&hint.a_title, 60),
            short_id(hint.b),
            excerpt(&hint.b_title, 60)
        )
    });
    budget.section(
        &mut out,
        "\n## To consolidate (same memory? `sai memory merge`, or save one with `supersedes`)\n",
        consolidate,
    );
    if context.preferences.is_empty()
        && context.environment.is_empty()
        && context.pinned.is_empty()
        && context.last_session.is_none()
        && context.memories.is_empty()
        && context.temporary.is_empty()
        && context.recurring.is_empty()
    {
        out.push_str("\nNo memories yet.\n");
    }
    cap_context(out, max_bytes)
}

/// A hard byte cap, cut on a character boundary: sections already stop before
/// the limit, but the header and the preamble can overshoot a tiny one.
fn cap_context(text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    cap_bytes(&text, max_bytes)
}

/// `text` cut to at most `max_bytes`, on a character boundary.
///
/// The CLI composes the compact notice around the index, so it needs the same
/// cut for the complete output.
#[must_use]
pub fn cap_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut cut = max_bytes.min(text.len());
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text[..cut].to_string()
}

#[must_use]
pub fn relation_label(link: &MemoryLink) -> &'static str {
    use crate::models::LinkDirection::{In, Out};
    match (link.relation, link.direction) {
        (MemoryRelation::Related, _) => "related",
        (MemoryRelation::DependsOn, Out) => "depends on",
        (MemoryRelation::DependsOn, In) => "needed by",
        (MemoryRelation::Supersedes, Out) => "absorbed",
        (MemoryRelation::Supersedes, In) => "absorbed by",
    }
}

#[must_use]
pub fn render_memory(m: &Memory, links: &[MemoryLink]) -> String {
    let mut out = format!(
        "# {}\n{} · {} · {} · updated {}{}{}\n\n{}",
        m.title,
        kind_label(m.kind),
        m.project_name.as_deref().unwrap_or("global"),
        short_id(m.id),
        m.updated_at.format("%Y-%m-%d %H:%M"),
        m.topic_key
            .as_deref()
            .map_or_else(String::new, |t| format!(" · topic {t}")),
        m.superseded_by
            .map_or_else(String::new, |by| match m.superseded_at {
                Some(at) => format!(
                    " · archived: replaced by {} on {}",
                    short_id(by),
                    at.format("%Y-%m-%d")
                ),
                None => format!(" · archived: replaced by {}", short_id(by)),
            }),
        m.content.trim()
    );
    if !links.is_empty() {
        out.push_str("\n\n## Links\n");
        for link in links {
            let _ = writeln!(
                out,
                "- {} {} [{}]{}",
                relation_label(link),
                link.title,
                short_id(link.id),
                if link.archived { " (archived)" } else { "" }
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ProjectStatus, Visibility};
    use chrono::Utc;
    use uuid::Uuid;

    #[test]
    fn test_excerpt_flattens_newlines() {
        let input = "Primera línea\nSegunda línea\n\nTercera línea";
        assert_eq!(
            excerpt(input, 100),
            "Primera línea · Segunda línea · Tercera línea"
        );
    }

    #[test]
    fn test_excerpt_strips_leading_hashes() {
        let input = "# Título principal\n## Subtítulo con detalles";
        assert_eq!(
            excerpt(input, 100),
            "Título principal · Subtítulo con detalles"
        );
    }

    #[test]
    fn test_excerpt_truncates_with_ellipsis() {
        let input = "Esta es una frase relativamente larga para recortar";
        // "un" would read as a word of its own: the cut ends on a whole word.
        assert_eq!(excerpt(input, 10), "Esta es…");
        assert_eq!(excerpt(input, 11), "Esta es una…");
        // A word too long to back off from is cut where the limit falls.
        assert_eq!(excerpt("abc supercalifragilistico", 12), "abc supercal…");
    }

    #[test]
    fn test_render_context_empty_state() {
        let context = MemoryContext::default();
        let rendered = render_context(None, &context);
        assert!(rendered.contains("No memories yet."));
    }

    #[test]
    fn test_render_context_header_with_project() {
        let project = Project {
            id: Uuid::now_v7(),
            name: "mi-proyecto".to_string(),
            path: "/home/user/mi-proyecto".to_string(),
            status: ProjectStatus::Active,
            pinned: false,
            sort_order: 0,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let context = MemoryContext::default();
        let rendered = render_context(Some(&project), &context);
        assert!(rendered.contains("# mi-proyecto memory (/home/user/mi-proyecto)"));
        assert!(!rendered.contains("# Global memory"));
    }

    #[test]
    fn test_render_context_header_without_project() {
        let context = MemoryContext::default();
        let rendered = render_context(None, &context);
        assert!(
            rendered.contains("# Global memory (this directory has no memories of its own yet)")
        );
    }

    #[test]
    fn an_explicit_budget_is_a_hard_cap() {
        let prefs: Vec<Memory> = (0..5)
            .map(|i| memory(&format!("Preferencia {i}"), &"texto ".repeat(40)))
            .collect();
        let context = MemoryContext {
            preferences: prefs,
            ..MemoryContext::default()
        };
        for budget in [0, 1, 40, 80, 400] {
            let rendered = render_context_within(None, &context, budget);
            assert!(
                rendered.len() <= budget,
                "budget {budget} produced {} bytes",
                rendered.len()
            );
        }
        // A normal budget still keeps the header and the preferences.
        let rendered = render_context_within(None, &context, 2_000);
        assert!(rendered.contains("Preferencia 0"), "{rendered}");
        assert!(rendered.len() <= 2_000);
    }

    #[test]
    fn test_render_context_budget_cap() {
        let mut memories = Vec::new();
        let now = Utc::now();
        for i in 0..150 {
            memories.push(Memory {
                id: Uuid::now_v7(),
                project_id: None,
                project_name: None,
                kind: MemoryKind::Decision,
                title: format!("Decisión muy importante número {i} con descripción extensa para ocupar presupuesto"),
                content: "Contenido de prueba".to_string(),
                topic_key: None,
                pinned: false,
                created_at: now,
                updated_at: now,
                last_used_at: None,
                use_count: 0,
                superseded_by: None,
                superseded_at: None,
                scope: Visibility::Project,
            });
        }
        let context = MemoryContext {
            memories,
            ..MemoryContext::default()
        };
        let rendered = render_context(None, &context);
        assert!(rendered.contains("- … more: `sai memory search`"));
    }

    #[test]
    fn context_never_exceeds_its_budget_and_keeps_preferences_first() {
        let prefs: Vec<Memory> = (0..40)
            .map(|i| memory(&format!("Preferencia {i}"), &"texto largo ".repeat(20)))
            .collect();
        let context = MemoryContext {
            preferences: prefs,
            ..MemoryContext::default()
        };
        let rendered = render_context_within(None, &context, 2_000);
        assert!(rendered.len() <= 2_000, "{}", rendered.len());
        assert!(rendered.contains("Preferencia 0"));
        assert_eq!(rendered.matches("… more: ").count(), 1);
    }

    #[test]
    fn preferences_leave_room_for_recurring_mistakes_and_memories() {
        let prefs: Vec<Memory> = (0..80)
            .map(|i| memory(&format!("Preferencia {i}"), &"texto largo ".repeat(20)))
            .collect();
        let context = MemoryContext {
            preferences: prefs,
            recurring: vec![memory("Quote the glob", "Learned: quote it.")],
            memories: vec![memory("Own decision", "made here")],
            ..MemoryContext::default()
        };
        let rendered = render_context_within(None, &context, 4_000);
        assert!(rendered.len() <= 4_000, "{}", rendered.len());
        assert!(rendered.contains("## Recurring mistakes"), "{rendered}");
        assert!(rendered.contains("Quote the glob"), "{rendered}");
        assert!(rendered.contains("Own decision"), "{rendered}");
    }

    #[test]
    fn every_section_counts_against_the_budget() {
        let many = |prefix: &str| -> Vec<Memory> {
            (0..30)
                .map(|i| memory(&format!("{prefix} {i}"), &"lección larga ".repeat(20)))
                .collect()
        };
        let context = MemoryContext {
            environment: many("Entorno"),
            pinned: many("Fijada"),
            memories: many("Memoria"),
            ..MemoryContext::default()
        };
        let rendered = render_context_within(None, &context, 1_000);
        assert!(rendered.len() <= 1_000, "{}", rendered.len());
        assert_eq!(rendered.matches("… more: ").count(), 1);
    }

    fn memory(title: &str, content: &str) -> Memory {
        let now = Utc::now();
        Memory {
            id: Uuid::now_v7(),
            project_id: None,
            project_name: None,
            kind: MemoryKind::Preference,
            title: title.to_string(),
            content: content.to_string(),
            topic_key: None,
            pinned: false,
            created_at: now,
            updated_at: now,
            last_used_at: None,
            use_count: 0,
            superseded_by: None,
            superseded_at: None,
            scope: Visibility::Project,
        }
    }

    #[test]
    fn rule_preview_keeps_only_the_rule() {
        assert_eq!(
            rule_preview("What: commits en inglés\nWhy: lo pide el equipo", 200),
            "commits en inglés"
        );
        assert_eq!(rule_preview("Sin etiquetas", 200), "Sin etiquetas");
    }

    #[test]
    fn consolidate_hints_render_with_short_ids_and_an_instruction() {
        let a = memory("Auth con cookies", "x");
        let b = memory("Auth cookies v2", "y");
        let context = MemoryContext {
            memories: vec![a.clone(), b.clone()],
            consolidate: vec![crate::models::ConsolidateHint {
                a: a.id,
                a_title: a.title.clone(),
                b: b.id,
                b_title: b.title.clone(),
            }],
            ..MemoryContext::default()
        };
        let rendered = render_context(None, &context);
        assert!(rendered.contains("## To consolidate"));
        assert!(rendered.contains("sai memory merge"));
        assert!(rendered.contains(&format!(
            "- {} Auth con cookies ≈ {} Auth cookies v2",
            short_id(a.id),
            short_id(b.id)
        )));
    }

    #[test]
    fn render_memory_lists_links_and_archive_state() {
        let survivor = memory("Superviviente", "x");
        let mut archived = memory("Vieja", "y");
        archived.superseded_by = Some(survivor.id);
        archived.superseded_at = Some(Utc::now());
        let links = vec![MemoryLink {
            id: survivor.id,
            title: survivor.title.clone(),
            kind: MemoryKind::Preference,
            relation: MemoryRelation::Supersedes,
            direction: crate::models::LinkDirection::In,
            archived: false,
        }];
        let rendered = render_memory(&archived, &links);
        assert!(
            rendered.contains(&format!("archived: replaced by {}", short_id(survivor.id))),
            "{rendered}"
        );
        assert!(rendered.contains(&format!(
            "- absorbed by Superviviente [{}]",
            short_id(survivor.id)
        )));
    }
}
