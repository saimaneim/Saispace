//! Rendering. Only foreground colors from the ANSI base set and modifiers:
//! backgrounds stay `Color::Reset` so the user's terminal theme shows through.

use crate::app::{App, Detail, Lang, Mode, Notice, StatusInfo, View};
use chrono::Local;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{List, ListItem, ListState, Paragraph, Wrap};
use saispace_core::{
    LinkDirection, MemoryKind, TechRule, TimelineDay, TimelineItem, TimelineKind, short_id,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const ACCENT: Color = Color::Blue;

fn accent() -> Style {
    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
}

fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

fn heading(text: &str) -> Line<'static> {
    Line::styled(text.to_string(), accent())
}

/// Picks the English or Spanish text without allocating.
fn tr<'a>(lang: Lang, en: &'a str, es: &'a str) -> &'a str {
    match lang {
        Lang::En => en,
        Lang::Es => es,
    }
}

#[must_use]
pub fn kind_label(kind: MemoryKind, lang: Lang) -> &'static str {
    match (kind, lang) {
        (MemoryKind::Decision, Lang::En) => "decision",
        (MemoryKind::Decision, Lang::Es) => "decisión",
        (MemoryKind::Architecture, Lang::En) => "architecture",
        (MemoryKind::Architecture, Lang::Es) => "arquitectura",
        (MemoryKind::Bugfix, Lang::En) => "bugfix",
        (MemoryKind::Bugfix, Lang::Es) => "arreglo",
        (MemoryKind::Pattern, Lang::En) => "pattern",
        (MemoryKind::Pattern, Lang::Es) => "patrón",
        (MemoryKind::Config, Lang::En | Lang::Es) => "config",
        (MemoryKind::Discovery, Lang::En) => "discovery",
        (MemoryKind::Discovery, Lang::Es) => "hallazgo",
        (MemoryKind::Preference, Lang::En) => "preference",
        (MemoryKind::Preference, Lang::Es) => "preferencia",
        (MemoryKind::SessionSummary, Lang::En) => "session",
        (MemoryKind::SessionSummary, Lang::Es) => "sesión",
        (MemoryKind::Note, Lang::En) => "note",
        (MemoryKind::Note, Lang::Es) => "nota",
    }
}

fn timeline_label(kind: TimelineKind, lang: Lang) -> &'static str {
    match (kind, lang) {
        (TimelineKind::Release, Lang::En) => "release",
        (TimelineKind::Release, Lang::Es) => "versión",
        (TimelineKind::Commit, Lang::En) => "change",
        (TimelineKind::Commit, Lang::Es) => "cambio",
        (TimelineKind::Memory, Lang::En) => "memory",
        (TimelineKind::Memory, Lang::Es) => "memoria",
    }
}

fn timeline_item_label(item: &TimelineItem, lang: Lang) -> String {
    let Some(raw) = item.label.as_deref().filter(|s| !s.is_empty()) else {
        return timeline_label(item.kind, lang).to_string();
    };
    let label = match lang {
        Lang::En => raw,
        Lang::Es => match raw {
            "New" => "nuevo",
            "Fix" => "arreglo",
            "Faster" => "rendimiento",
            "Internal" => "interno",
            "Docs" => "docs",
            "Tests" => "tests",
            "Style" => "estilo",
            "Maintenance" => "tarea",
            "Reverted" => "revertido",
            "Security" => "seguridad",
            "Release" => "versión",
            "Decision" => "decisión",
            "Architecture" => "arquitectura",
            "Note" => "nota",
            other => other,
        },
    };
    // Kind fallbacks are lowercase, so labels are too: one column, one case.
    label.to_lowercase()
}

#[must_use]
pub fn kpi_label(name: &str, lang: Lang) -> &'static str {
    match (name, lang) {
        ("memories_active", Lang::En) => "Active memories",
        ("memories_active", Lang::Es) => "Memorias activas",
        ("memories_archived", Lang::En) => "Archived memories",
        ("memories_archived", Lang::Es) => "Memorias archivadas",
        ("preferences_active", Lang::En) => "Active preferences",
        ("preferences_active", Lang::Es) => "Preferencias activas",
        ("duplicate_pairs", Lang::En) => "Duplicate pairs",
        ("duplicate_pairs", Lang::Es) => "Pares duplicados",
        ("stale_memories", Lang::En) => "Stale memories",
        ("stale_memories", Lang::Es) => "Memorias desactualizadas",
        ("orphan_memories", Lang::En) => "Orphan memories",
        ("orphan_memories", Lang::Es) => "Memorias huérfanas",
        ("trigger_coverage", Lang::En) => "Trigger coverage",
        ("trigger_coverage", Lang::Es) => "Cobertura de triggers",
        ("link_density", Lang::En) => "Link density",
        ("link_density", Lang::Es) => "Densidad de enlaces",
        ("topic_key_ratio", Lang::En) => "Topic key usage",
        ("topic_key_ratio", Lang::Es) => "Uso de topic key",
        ("reuse_rate_30d", Lang::En) => "Reuse rate (30d)",
        ("reuse_rate_30d", Lang::Es) => "Reutilización (30d)",
        ("saves_7d", Lang::En) => "Saved (7d)",
        ("saves_7d", Lang::Es) => "Guardadas (7d)",
        ("agents_active_7d", Lang::En) => "Active agents (7d)",
        ("agents_active_7d", Lang::Es) => "Agentes activos (7d)",
        ("index_bytes", Lang::En) => "Index size",
        ("index_bytes", Lang::Es) => "Tamaño del índice",
        ("corrections_7d", Lang::En) => "Corrections (7d)",
        ("corrections_7d", Lang::Es) => "Correcciones (7d)",
        ("stop_blocks_7d", Lang::En) => "Stop blocks (7d)",
        ("stop_blocks_7d", Lang::Es) => "Paradas (7d)",
        ("recalls_7d", Lang::En) => "Recalls (7d)",
        ("recalls_7d", Lang::Es) => "Recuperaciones (7d)",
        ("lesson_conversion_7d", Lang::En) => "Lesson conversion (7d)",
        ("lesson_conversion_7d", Lang::Es) => "Conversión de lecciones (7d)",
        ("pr_reviews_ingested_7d", Lang::En) => "PR reviews ingested (7d)",
        ("pr_reviews_ingested_7d", Lang::Es) => "Revisiones de PR (7d)",
        ("promoted_to_rule_or_link_7d", Lang::En) => "Review findings promoted (7d)",
        ("promoted_to_rule_or_link_7d", Lang::Es) => "Hallazgos promovidos (7d)",
        ("repeated_review_categories_7d", Lang::En) => "Repeated review categories (7d)",
        ("repeated_review_categories_7d", Lang::Es) => "Categorías repetidas (7d)",
        _ => "",
    }
}

pub fn draw(frame: &mut Frame, app: &mut App) {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    draw_header(frame, header, app);
    match app.view {
        View::Memories => draw_list(frame, body, app),
        View::Detail => draw_detail(frame, body, app),
        View::History => {
            let text = history_text(app.history.as_deref(), app.project.is_some(), app.lang);
            render_scroll(frame, body, text, &mut app.history_scroll);
        }
        View::Status => {
            let text = status_text(app.status.as_ref(), app.lang);
            render_scroll(frame, body, text, &mut app.status_scroll);
        }
    }
    draw_footer(frame, footer, app);
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    let mut spans = Vec::new();
    for (index, view) in View::ALL.into_iter().enumerate() {
        let style = if view == app.view {
            accent().add_modifier(Modifier::UNDERLINED)
        } else {
            dim()
        };
        spans.push(Span::styled(
            format!("{} {}", index + 1, view.title(app.lang)),
            style,
        ));
        spans.push(Span::raw("  "));
    }
    if let Some(project) = &app.project {
        spans.push(Span::styled(format!("· {}", project.name), dim()));
    }
    if app.global {
        spans.push(Span::styled(
            tr(app.lang, "  · global only", "  · solo global"),
            dim(),
        ));
    }
    frame.render_widget(Line::from(spans), area);
}

/// Clips `text` to `width` characters, ending in `…` when it had to cut.
fn fit(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    // Ratatui lays text out in terminal cells, so a CJK or emoji character
    // costs two: counting chars would push the next column out of the row.
    if UnicodeWidthStr::width(text) <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w >= width {
            break;
        }
        used += w;
        out.push(ch);
    }
    out.push('…');
    out
}

/// Ratatui drops control characters, so a tab would take its indentation along.
fn expand_tabs(text: &str) -> String {
    text.replace('\t', "    ")
}

/// Fits `text` into exactly `width` cells so the next column lines up.
fn pad(text: &str, width: usize) -> String {
    let fitted = fit(text, width);
    let used = UnicodeWidthStr::width(fitted.as_str());
    format!("{fitted}{}", " ".repeat(width.saturating_sub(used)))
}

fn draw_list(frame: &mut Frame, area: Rect, app: &mut App) {
    let searching = app.mode == Mode::Search || !app.query.is_empty();
    let [search, rows] =
        Layout::vertical([Constraint::Length(u16::from(searching)), Constraint::Min(0)])
            .areas(area);
    if searching {
        let mut line = vec![Span::styled("/ ", accent()), Span::raw(app.query.clone())];
        if app.mode == Mode::Search {
            line.push(Span::styled("_", accent()));
        }
        frame.render_widget(Line::from(line), search);
    }
    if app.memories.is_empty() {
        if app.query.is_empty() {
            let hint = Line::from(vec![
                Span::styled(tr(app.lang, "Save one with ", "Guarda una con "), dim()),
                Span::raw("sai memory save"),
            ]);
            frame.render_widget(
                Paragraph::new(Text::from(vec![
                    Line::styled(tr(app.lang, "No memories", "Sin memorias"), Style::new()),
                    hint,
                ])),
                rows,
            );
        } else {
            frame.render_widget(
                Line::styled(tr(app.lang, "No results", "Sin resultados"), dim()),
                rows,
            );
        }
        return;
    }

    // The list reserves two columns for the `› ` marker; the title column is
    // padded so every preview starts at the same place.
    let content = usize::from(rows.width).saturating_sub(2);
    let kind_width = 13;
    let show_preview = content >= kind_width + 18 + 2 + 14;
    let title_width = if show_preview {
        (content - kind_width - 2 - 14).clamp(16, 44)
    } else {
        content.saturating_sub(kind_width)
    };
    let preview_width = content.saturating_sub(kind_width + title_width + 2);

    let items: Vec<ListItem> = app
        .memories
        .iter()
        .map(|m| {
            let preview = expand_tabs(m.content.lines().next().unwrap_or_default());
            let mut spans = vec![
                Span::styled(pad(kind_label(m.kind, app.lang), kind_width), dim()),
                Span::raw(pad(&m.title, title_width)),
            ];
            if show_preview && preview_width > 0 {
                spans.push(Span::styled(
                    format!("  {}", fit(&preview, preview_width)),
                    dim(),
                ));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let list = List::new(items)
        .highlight_style(accent())
        .highlight_symbol("› ");
    let mut state = ListState::default()
        .with_offset(app.list_offset)
        .with_selected(Some(app.selected));
    frame.render_stateful_widget(list, rows, &mut state);
    app.list_offset = state.offset();
}

fn detail_text(detail: &Detail, lang: Lang) -> Text<'static> {
    let m = &detail.memory;
    let mut lines = vec![heading(&m.title)];
    let mut meta = vec![
        kind_label(m.kind, lang).to_string(),
        m.project_name
            .clone()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "global".to_string()),
        m.updated_at
            .with_timezone(&Local)
            .format("%Y-%m-%d %H:%M")
            .to_string(),
        short_id(m.id),
    ];
    if let Some(topic) = &m.topic_key {
        meta.push(topic.clone());
    }
    lines.push(Line::styled(meta.join(" · "), dim()));
    lines.push(Line::raw(""));
    lines.extend(m.content.lines().map(|l| Line::raw(expand_tabs(l))));

    if !detail.links.is_empty() {
        lines.push(Line::raw(""));
        lines.push(heading(tr(lang, "Links", "Enlaces")));
        for link in &detail.links {
            let arrow = match link.direction {
                LinkDirection::Out => "→",
                LinkDirection::In => "←",
            };
            let style = if link.archived { dim() } else { Style::new() };
            lines.push(Line::from(vec![
                Span::styled(format!("{arrow} {:<10} ", link.relation.as_str()), dim()),
                Span::styled(link.title.clone(), style),
                Span::styled(format!("  {}", short_id(link.id)), dim()),
            ]));
        }
    }

    if !detail.timeline.is_empty() {
        lines.push(Line::raw(""));
        lines.push(heading(tr(lang, "History", "Historial")));
        for day in &detail.timeline {
            lines.push(Line::styled(
                day.date.format("%Y-%m-%d").to_string(),
                Style::new().add_modifier(Modifier::BOLD),
            ));
            for item in &day.items {
                let label = timeline_item_label(item, lang);
                lines.push(Line::from(vec![
                    Span::styled(format!("  {label:<11} "), dim()),
                    Span::raw(item.title.clone()),
                ]));
            }
        }
    }
    Text::from(lines)
}

fn draw_detail(frame: &mut Frame, area: Rect, app: &mut App) {
    let Some(detail) = &app.detail else {
        frame.render_widget(
            Line::styled(
                tr(app.lang, "No memory open", "Ninguna memoria abierta"),
                dim(),
            ),
            area,
        );
        return;
    };
    let text = detail_text(detail, app.lang);
    render_scroll(frame, area, text, &mut app.detail_scroll);
}

fn history_text(history: Option<&[TimelineDay]>, has_project: bool, lang: Lang) -> Text<'static> {
    if !has_project {
        return Text::from(Line::styled(
            tr(lang, "No project selected", "Ningún proyecto seleccionado"),
            dim(),
        ));
    }
    let Some(history) = history else {
        return Text::from(Line::styled(tr(lang, "Loading…", "Cargando…"), dim()));
    };
    if history.is_empty() {
        return Text::from(Line::styled(tr(lang, "No history", "Sin historial"), dim()));
    }
    let mut lines = Vec::new();
    for day in history {
        lines.push(Line::styled(
            day.date.format("%Y-%m-%d").to_string(),
            accent(),
        ));
        for item in &day.items {
            let label = timeline_item_label(item, lang);
            lines.push(Line::from(vec![
                Span::styled(format!("  {label:<11} "), dim()),
                Span::raw(item.title.clone()),
            ]));
        }
    }
    Text::from(lines)
}

fn status_text(status: Option<&StatusInfo>, lang: Lang) -> Text<'static> {
    let Some(status) = status else {
        return Text::from(Line::styled(tr(lang, "Loading…", "Cargando…"), dim()));
    };
    let mut lines = Vec::new();
    if !status.checks.is_empty() {
        lines.push(heading(tr(lang, "Checks", "Comprobaciones")));
        for check in &status.checks {
            let (mark, color) = if check.ok {
                ("ok  ", Color::Green)
            } else {
                ("FAIL", Color::Red)
            };
            lines.push(Line::from(vec![
                Span::styled(mark, Style::new().fg(color).add_modifier(Modifier::BOLD)),
                Span::raw(format!(" {}: ", check.name)),
                Span::styled(check.detail.clone(), dim()),
            ]));
        }
        lines.push(Line::raw(""));
    }
    lines.push(heading(tr(lang, "Memory", "Memoria")));
    let usage = match lang {
        Lang::En => format!(
            "{} memories · {} unused",
            status.total_memories, status.never_used
        ),
        Lang::Es => format!(
            "{} memorias · {} sin usar",
            status.total_memories, status.never_used
        ),
    };
    lines.push(Line::raw(usage));
    lines.push(Line::raw(""));
    lines.push(heading(if status.kpis_all_projects {
        tr(lang, "KPIs (all projects)", "KPIs (todos los proyectos)")
    } else {
        "KPIs"
    }));
    if status.kpis.is_empty() {
        lines.push(Line::styled(tr(lang, "No KPIs", "Sin KPIs"), dim()));
    }
    for kpi in &status.kpis {
        let label = kpi_label(&kpi.name, lang);
        let label = if label.is_empty() {
            kpi.name.as_str()
        } else {
            label
        };
        lines.push(Line::from(vec![
            Span::styled(format!("  {label:<25} "), dim()),
            Span::raw(format_kpi(kpi.value)),
        ]));
    }
    lines.push(Line::raw(""));
    lines.push(heading(tr(lang, "Tech rules", "Reglas técnicas")));
    if status.tech_rules.is_empty() {
        lines.push(Line::styled(
            tr(lang, "No tech rules", "Sin reglas técnicas"),
            dim(),
        ));
    }
    for rule in &status.tech_rules {
        lines.push(tech_rule_line(rule));
    }
    lines.push(Line::raw(""));
    let capped = if status.conflicts.len() == crate::data::CONFLICT_LIMIT {
        "+"
    } else {
        ""
    };
    lines.push(heading(&match lang {
        Lang::En => format!("Open conflicts: {}{capped}", status.conflicts.len()),
        Lang::Es => format!("Conflictos abiertos: {}{capped}", status.conflicts.len()),
    }));
    for conflict in &status.conflicts {
        lines.push(Line::raw(format!(
            "{}  ↔  {}",
            conflict.left, conflict.right
        )));
    }
    Text::from(lines)
}

fn tech_rule_line(rule: &TechRule) -> Line<'static> {
    let version = rule
        .version_req
        .as_deref()
        .filter(|v| !v.is_empty())
        .map_or_else(String::new, |v| format!(" {v}"));
    Line::from(vec![
        Span::styled(format!("  {}{version}: ", rule.technology), dim()),
        Span::raw(rule.rule.clone()),
    ])
}

fn format_kpi(value: f64) -> String {
    if value.fract().abs() < f64::EPSILON {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

fn render_scroll(frame: &mut Frame, area: Rect, text: Text<'static>, scroll: &mut u16) {
    let paragraph = Paragraph::new(text).wrap(Wrap { trim: false });
    let total = paragraph.line_count(area.width);
    let max_scroll =
        u16::try_from(total.saturating_sub(usize::from(area.height))).unwrap_or(u16::MAX);
    *scroll = (*scroll).min(max_scroll);
    frame.render_widget(paragraph.scroll((*scroll, 0)), area);
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    let line = match &app.notice {
        Some(Notice::Info(text)) => Line::styled(text.clone(), Style::new().fg(ACCENT)),
        Some(Notice::Error(text)) => Line::styled(text.clone(), Style::new().fg(Color::Red)),
        None => Line::styled(hints(app), dim()),
    };
    frame.render_widget(line, area);
}

fn hints(app: &App) -> &'static str {
    match (app.lang, app.mode, app.view) {
        (Lang::En, Mode::Search, _) => "Enter keep · Esc clear · ↑↓ move",
        (Lang::Es, Mode::Search, _) => "Enter mantiene · Esc limpia · ↑↓ mover",
        (Lang::En, Mode::Normal, View::Memories) => {
            "j/k move · Enter open · / search · 1-4 · g scope · p proj · L lang · q quit"
        }
        (Lang::Es, Mode::Normal, View::Memories) => {
            "j/k mover · Enter abrir · / buscar · 1-4 · g ámbito · p proy · L · q salir"
        }
        (Lang::En, Mode::Normal, View::Detail) => {
            "j/k scroll · c copy · Esc back · 1-4 · g scope · p proj · L lang · q quit"
        }
        (Lang::Es, Mode::Normal, View::Detail) => {
            "j/k scroll · c copiar · Esc volver · 1-4 · g ámbito · p proy · L · q salir"
        }
        (Lang::En, Mode::Normal, View::History | View::Status) => {
            "j/k scroll · Esc back · 1-4 · g scope · p proj · L lang · q quit"
        }
        (Lang::Es, Mode::Normal, View::History | View::Status) => {
            "j/k scroll · Esc volver · 1-4 · g ámbito · p proy · L idioma · q salir"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{fit, pad};
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn wide_characters_take_two_cells() {
        // 44 copies of 界 occupy 88 cells: they must not spill out of 44.
        let text = "界".repeat(44);
        let fitted = fit(&text, 44);
        assert!(UnicodeWidthStr::width(fitted.as_str()) <= 44, "{fitted:?}");
        assert!(fitted.ends_with('…'));
        let padded = pad("界", 10);
        assert_eq!(UnicodeWidthStr::width(padded.as_str()), 10, "{padded:?}");
        assert_eq!(pad("abc", 5), "abc  ");
        assert_eq!(fit("abc", 0), "");
    }
}
