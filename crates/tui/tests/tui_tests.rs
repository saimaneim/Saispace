use chrono::{Local, Utc};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use saispace_core::{
    CreateProjectInput, Db, Memory, MemoryKind, MemoryRelation, MemoryScope, SaveMemoryInput,
    UpsertTechRuleInput, Visibility, kpi_catalog,
};
use saispace_tui::app::{App, Detail, Effect, Lang, Mode, StatusInfo, View};
use saispace_tui::data::Loader;
use saispace_tui::{event_loop, osc52, ui};
use std::io;
use uuid::Uuid;

const NO_EFFECTS: Vec<Effect> = Vec::new();

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ch(c: char) -> KeyEvent {
    key(KeyCode::Char(c))
}

fn memory(title: &str, content: &str) -> Memory {
    Memory {
        id: Uuid::new_v4(),
        project_id: None,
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
        scope: Visibility::Project,
    }
}

fn app_with(titles: &[&str]) -> App {
    App::new(
        None,
        titles.iter().map(|t| memory(t, "contenido")).collect(),
    )
}

// ---- pure state machine ----

#[test]
fn j_and_k_move_within_bounds() {
    let mut app = app_with(&["a", "b", "c"]);
    app.handle_key(ch('k'));
    assert_eq!(app.selected, 0);
    for _ in 0..5 {
        app.handle_key(ch('j'));
    }
    assert_eq!(app.selected, 2);
    app.handle_key(key(KeyCode::Up));
    assert_eq!(app.selected, 1);
}

#[test]
fn moving_in_an_empty_list_does_not_panic() {
    let mut app = app_with(&[]);
    app.handle_key(ch('j'));
    app.handle_key(ch('k'));
    assert_eq!(app.selected, 0);
    assert_eq!(app.handle_key(key(KeyCode::Enter)), NO_EFFECTS);
    assert_eq!(app.handle_key(ch('c')), NO_EFFECTS);
}

#[test]
fn typing_after_slash_searches_live_and_esc_clears() {
    let mut app = app_with(&["a"]);
    assert_eq!(app.handle_key(ch('/')), NO_EFFECTS);
    assert_eq!(app.mode, Mode::Search);
    assert_eq!(app.handle_key(ch('q')), vec![Effect::Search("q".into())]);
    assert!(!app.should_quit, "q is text while searching");
    assert_eq!(
        app.handle_key(key(KeyCode::Backspace)),
        vec![Effect::ShowRecent]
    );
    app.handle_key(ch('r'));
    assert_eq!(app.handle_key(key(KeyCode::Esc)), vec![Effect::ShowRecent]);
    assert_eq!(app.mode, Mode::Normal);
    assert_eq!(app.query, "");
}

#[test]
fn enter_keeps_the_filter_and_esc_in_list_clears_it() {
    let mut app = app_with(&["a"]);
    app.handle_key(ch('/'));
    app.handle_key(ch('x'));
    assert_eq!(app.handle_key(key(KeyCode::Enter)), NO_EFFECTS);
    assert_eq!(app.mode, Mode::Normal);
    assert_eq!(app.query, "x");
    assert_eq!(app.handle_key(key(KeyCode::Esc)), vec![Effect::ShowRecent]);
    assert_eq!(app.query, "");
}

#[test]
fn alt_key_while_searching_is_esc_then_key() {
    let mut app = app_with(&["a"]);
    app.handle_key(ch('/'));
    app.handle_key(ch('t'));
    let effects = app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::ALT));
    assert_eq!(effects, vec![Effect::ShowRecent, Effect::Quit]);
    assert!(app.should_quit);
}

#[test]
fn enter_opens_detail_and_tab_cycles_four_views() {
    let mut app = app_with(&["a", "b"]);
    app.handle_key(ch('j'));
    let id = app.memories[1].id;
    assert_eq!(
        app.handle_key(key(KeyCode::Enter)),
        vec![Effect::OpenDetail(id)]
    );
    assert_eq!(app.view, View::Detail);
    assert_eq!(app.handle_key(key(KeyCode::Tab)), vec![Effect::LoadHistory]);
    assert_eq!(app.view, View::History);
    assert_eq!(app.handle_key(key(KeyCode::Tab)), vec![Effect::LoadStatus]);
    assert_eq!(app.view, View::Status);
    assert_eq!(app.handle_key(key(KeyCode::Tab)), NO_EFFECTS);
    assert_eq!(app.view, View::Memories);
    assert_eq!(
        app.handle_key(key(KeyCode::BackTab)),
        vec![Effect::LoadStatus]
    );
    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.view, View::Memories);
}

#[test]
fn number_keys_jump_to_each_view() {
    let mut app = app_with(&["a"]);
    for (digit, view) in [
        ('2', View::Detail),
        ('3', View::History),
        ('4', View::Status),
        ('1', View::Memories),
    ] {
        app.handle_key(ch(digit));
        assert_eq!(app.view, view, "key {digit}");
    }
}

#[test]
fn c_copies_the_selected_content_and_q_quits() {
    let mut app = App::new(None, vec![memory("a", "texto a copiar")]);
    assert_eq!(
        app.handle_key(ch('c')),
        vec![Effect::Copy("texto a copiar".into())]
    );
    assert_eq!(app.handle_key(ch('q')), vec![Effect::Quit]);
    assert!(app.should_quit);
}

#[test]
fn ctrl_c_quits_even_while_searching() {
    let mut app = app_with(&[]);
    app.handle_key(ch('/'));
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(app.should_quit);
}

#[test]
fn g_toggles_global_scope_and_refreshes_the_list() {
    let project = saispace_core::Project {
        id: Uuid::new_v4(),
        name: "demo".into(),
        path: "/tmp/demo".into(),
        status: saispace_core::ProjectStatus::Active,
        pinned: false,
        sort_order: 0,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let mut app = App::new(Some(project.clone()), vec![]);
    assert!(!app.global);
    assert_eq!(app.scope(), MemoryScope::Project(project.id));
    assert_eq!(app.handle_key(ch('g')), vec![Effect::ShowRecent]);
    assert!(app.global);
    assert_eq!(app.scope(), MemoryScope::GlobalOnly);
    app.handle_key(ch('g'));
    assert!(!app.global);
    assert_eq!(app.scope(), MemoryScope::Project(project.id));
}

#[test]
fn p_asks_for_the_next_project() {
    let mut app = app_with(&[]);
    assert_eq!(app.handle_key(ch('p')), vec![Effect::NextProject]);
}

#[test]
fn lang_toggles_with_l_and_parse_is_case_insensitive() {
    let mut app = app_with(&[]);
    assert_eq!(app.lang, Lang::En);
    assert_eq!(app.handle_key(ch('L')), NO_EFFECTS);
    assert_eq!(app.lang, Lang::Es);
    app.handle_key(ch('L'));
    assert_eq!(app.lang, Lang::En);
    assert_eq!(Lang::parse("ES"), Some(Lang::Es));
    assert_eq!(Lang::parse("english"), Some(Lang::En));
    assert_eq!(Lang::parse("fr"), None);
}

#[test]
fn osc52_encodes_base64() {
    assert_eq!(osc52::base64(b""), "");
    assert_eq!(osc52::base64(b"f"), "Zg==");
    assert_eq!(osc52::base64(b"fo"), "Zm8=");
    assert_eq!(osc52::base64(b"foo"), "Zm9v");
    assert_eq!(osc52::base64("ñ!".as_bytes()), "w7Eh");
    assert_eq!(osc52::sequence("hi"), "\x1b]52;c;aGk=\x07");
}

// ---- rendering and IO ----

struct Fixture {
    loader: Loader,
    second: Uuid,
    other: Uuid,
}

fn fixture() -> Fixture {
    let mut second = Uuid::nil();
    let mut other = Uuid::nil();
    let loader = Loader::from_db(async || {
        let db = Db::connect_in_memory().await?;
        db.migrate().await?;
        let p = db
            .create_project(CreateProjectInput {
                name: "demo".into(),
                path: "/nonexistent/saispace-tui-demo".into(),
            })
            .await?;
        let p2 = db
            .create_project(CreateProjectInput {
                name: "other".into(),
                path: "/nonexistent/saispace-tui-other".into(),
            })
            .await?;
        other = p2.id;
        let save = |title: &str, content: &str| SaveMemoryInput {
            project_id: Some(p.id),
            project_name: Some(p.name.clone()),
            kind: MemoryKind::Decision,
            title: title.into(),
            content: content.into(),
            topic_key: None,
        };
        let a = db
            .save_memory(save(
                "Usar SQLite con FTS5",
                "La busqueda usa FTS5 sobre sqlite",
            ))
            .await?;
        let b = db
            .save_memory(save("Terminal con ratatui", "Interfaz de terminal"))
            .await?;
        db.link_memories(b.id, a.id, MemoryRelation::DependsOn)
            .await?;
        second = b.id;
        db.upsert_tech_rule(UpsertTechRuleInput {
            technology: "rust".into(),
            version: None,
            rule: "Use clippy pedantic".into(),
        })
        .await?;
        Ok((db, Some(p)))
    })
    .expect("fixture");
    Fixture {
        loader,
        second,
        other,
    }
}

fn screen(terminal: &Terminal<TestBackend>) -> String {
    let buffer = terminal.backend().buffer();
    let width = usize::from(buffer.area.width);
    buffer
        .content
        .chunks(width)
        .map(|row| {
            row.iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn run_keys(
    terminal: &mut Terminal<TestBackend>,
    app: &mut App,
    loader: &mut Loader,
    keys: Vec<KeyEvent>,
) -> Vec<u8> {
    let mut events = keys.into_iter().map(Event::Key);
    let mut clipboard = Vec::new();
    event_loop(
        terminal,
        app,
        loader,
        || {
            events
                .next()
                .ok_or_else(|| io::Error::other("sin más teclas"))
        },
        &mut clipboard,
    )
    .expect("loop ends with q");
    clipboard
}

fn new_app(f: &Fixture) -> App {
    let mut app = App::new(f.loader.project().cloned(), Vec::new());
    let memories = f
        .loader
        .search("FTS5 OR ratatui", app.scope())
        .unwrap_or_default();
    app.set_memories(memories);
    app
}

#[test]
fn renders_the_list_without_painting_backgrounds() {
    let f = fixture();
    let mut app = App::new(None, vec![]);
    let all = f
        .loader
        .search("terminal sqlite", MemoryScope::All)
        .expect("search");
    assert_eq!(all.len(), 2);
    app.set_memories(all);
    let mut terminal = Terminal::new(TestBackend::new(80, 10)).expect("terminal");
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw");
    let text = screen(&terminal);
    assert!(text.contains("Memories"), "{text}");
    assert!(text.contains("Usar SQLite con FTS5"), "{text}");
    assert!(text.contains("Terminal con ratatui"), "{text}");
    assert!(text.contains("q quit"), "{text}");
    let buffer = terminal.backend().buffer();
    assert!(buffer.content.iter().all(|c| c.bg == Color::Reset));
    assert!(buffer.content.iter().all(|c| c.fg != Color::Yellow));
}

#[test]
fn search_filters_the_list() {
    let mut f = fixture();
    let mut app = new_app(&f);
    let mut terminal = Terminal::new(TestBackend::new(60, 10)).expect("terminal");
    let mut keys: Vec<KeyEvent> = vec![ch('/')];
    keys.extend("ratatui".chars().map(ch));
    keys.push(key(KeyCode::Enter));
    keys.push(ch('q'));
    run_keys(&mut terminal, &mut app, &mut f.loader, keys);
    assert!(
        app.memories.iter().any(|m| m.id == f.second),
        "{:?}",
        app.memories.len()
    );
    assert_eq!(app.memories[0].id, f.second);
    assert_eq!(app.query, "ratatui");
}

#[test]
fn detail_shows_content_and_links() {
    let mut f = fixture();
    let mut app = App::new(
        None,
        vec![f.loader.detail(f.second).expect("detail").memory],
    );
    let mut terminal = Terminal::new(TestBackend::new(60, 14)).expect("terminal");
    let mut clipboard = Vec::new();
    let mut events = vec![key(KeyCode::Enter), ch('c'), ch('q')]
        .into_iter()
        .map(Event::Key);
    event_loop(
        &mut terminal,
        &mut app,
        &mut f.loader,
        || events.next().ok_or_else(|| io::Error::other("fin")),
        &mut clipboard,
    )
    .expect("loop");
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw");
    let text = screen(&terminal);
    assert_eq!(app.view, View::Detail);
    assert!(text.contains("Interfaz de terminal"), "{text}");
    assert!(text.contains("Links"), "{text}");
    assert!(text.contains("depends_on"), "{text}");
    assert!(text.contains("Usar SQLite con FTS5"), "{text}");
    assert_eq!(
        String::from_utf8(clipboard).expect("utf8"),
        osc52::sequence("Interfaz de terminal")
    );
}

#[test]
fn q_quits_the_loop() {
    let mut f = fixture();
    let mut app = new_app(&f);
    let mut terminal = Terminal::new(TestBackend::new(40, 6)).expect("terminal");
    run_keys(
        &mut terminal,
        &mut app,
        &mut f.loader,
        vec![ch('j'), ch('q')],
    );
    assert!(app.should_quit);
}

#[test]
fn history_view_groups_entries_by_day() {
    let mut f = fixture();
    let mut app = new_app(&f);
    let mut terminal = Terminal::new(TestBackend::new(80, 30)).expect("terminal");
    run_keys(
        &mut terminal,
        &mut app,
        &mut f.loader,
        vec![ch('3'), ch('q')],
    );
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw");
    let text = screen(&terminal);
    assert_eq!(app.view, View::History);
    assert!(
        text.contains(&Local::now().format("%Y-%m-%d").to_string()),
        "{text}"
    );
    assert!(text.contains("Usar SQLite con FTS5"), "{text}");
}

#[test]
fn status_view_lists_totals_conflicts_kpis_and_rules() {
    let mut f = fixture();
    let mut app = new_app(&f);
    let mut terminal = Terminal::new(TestBackend::new(100, 50)).expect("terminal");
    run_keys(
        &mut terminal,
        &mut app,
        &mut f.loader,
        vec![ch('4'), ch('q')],
    );
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw");
    let text = screen(&terminal);
    assert_eq!(app.view, View::Status);
    assert!(text.contains("2 memories"), "{text}");
    assert!(text.contains("Open conflicts: 0"), "{text}");
    assert!(text.contains("KPIs"), "{text}");
    assert!(text.contains("Active memories"), "{text}");
    assert!(text.contains("Tech rules"), "{text}");
    assert!(text.contains("Use clippy pedantic"), "{text}");
}

#[test]
fn p_cycles_to_the_next_project_and_refreshes_the_list() {
    let mut f = fixture();
    let mut app = new_app(&f);
    let first = app.project.as_ref().map(|p| p.id);
    let mut terminal = Terminal::new(TestBackend::new(60, 10)).expect("terminal");
    run_keys(
        &mut terminal,
        &mut app,
        &mut f.loader,
        vec![ch('p'), ch('q')],
    );
    let switched = app.project.as_ref().map(|p| p.id);
    assert_eq!(switched, Some(f.other));
    assert_ne!(first, switched);
    assert_eq!(app.projects.len(), 2);
    assert!(app.memories.is_empty(), "the other project has no memories");
    assert_eq!(
        f.loader.project().map(|p| p.id),
        Some(f.other),
        "the loader follows the switch"
    );
}

#[test]
fn spanish_translates_tabs_and_titles() {
    let mut f = fixture();
    let mut app = new_app(&f);
    let mut terminal = Terminal::new(TestBackend::new(80, 10)).expect("terminal");
    run_keys(
        &mut terminal,
        &mut app,
        &mut f.loader,
        vec![ch('L'), ch('q')],
    );
    assert_eq!(app.lang, Lang::Es);
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw");
    let text = screen(&terminal);
    assert!(text.contains("Memorias"), "{text}");
    assert!(text.contains("Estado"), "{text}");
    assert!(text.contains("salir"), "{text}");
    assert!(
        text.contains("Sin resultados") || text.contains("demo"),
        "{text}"
    );
}

#[test]
fn tiny_terminals_and_long_text_do_not_panic() {
    let long = "palabra ".repeat(2_000);
    let big = memory(&long, &format!("{long}\n{long}"));
    let mut app = App::new(None, vec![big.clone()]);
    app.set_detail(Detail {
        memory: big,
        links: vec![],
        timeline: vec![],
    });
    for (w, h) in [(0, 0), (1, 1), (3, 2), (10, 3), (200, 50)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).expect("terminal");
        for view in View::ALL {
            app.view = view;
            terminal
                .draw(|frame| ui::draw(frame, &mut app))
                .expect("draw");
        }
    }
    app.detail_scroll = u16::MAX;
    app.history_scroll = u16::MAX;
    app.status_scroll = u16::MAX;
    let mut terminal = Terminal::new(TestBackend::new(20, 5)).expect("terminal");
    app.view = View::Detail;
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw");
}

#[test]
fn every_catalog_kpi_has_bilingual_labels() {
    for def in kpi_catalog() {
        for lang in [Lang::En, Lang::Es] {
            let label = ui::kpi_label(def.name, lang);
            assert!(
                !label.is_empty(),
                "missing TUI label for KPI '{}' in {lang:?}",
                def.name
            );
        }
    }
}

#[test]
fn g_invalidates_cached_detail_and_status_views() {
    let project = saispace_core::Project {
        id: Uuid::new_v4(),
        name: "demo".into(),
        path: "/tmp/demo".into(),
        status: saispace_core::ProjectStatus::Active,
        pinned: false,
        sort_order: 0,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let mut app = App::new(Some(project), vec![memory("a", "content")]);
    app.set_detail(Detail {
        memory: app.memories[0].clone(),
        links: vec![],
        timeline: vec![],
    });
    app.set_status(StatusInfo::default());

    assert_eq!(app.handle_key(ch('g')), vec![Effect::ShowRecent]);
    assert!(app.global);
    assert!(app.detail.is_none());
    assert!(app.status.is_none());
    assert_eq!(app.handle_key(ch('4')), vec![Effect::LoadStatus]);
}

#[test]
fn history_shows_missing_project_message_instead_of_loading() {
    let mut app = App::new(None, vec![]);
    let mut terminal = Terminal::new(TestBackend::new(60, 8)).expect("terminal");
    app.handle_key(ch('3'));
    assert_eq!(app.view, View::History);
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw");
    let text = screen(&terminal);
    assert!(text.contains("No project selected"), "{text}");
}

#[test]
fn status_marks_all_projects_kpis_when_global_and_history_keeps_item_label() {
    let mut f = fixture();
    let mut app = new_app(&f);
    let mut terminal = Terminal::new(TestBackend::new(100, 40)).expect("terminal");
    run_keys(
        &mut terminal,
        &mut app,
        &mut f.loader,
        vec![ch('g'), ch('4'), ch('q')],
    );
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw");
    let text = screen(&terminal);
    assert!(text.contains("KPIs (all projects)"), "{text}");

    app.should_quit = false;
    run_keys(
        &mut terminal,
        &mut app,
        &mut f.loader,
        vec![ch('3'), ch('L'), ch('q')],
    );
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw");
    let text_es = screen(&terminal);
    assert!(text_es.contains("decisión"), "{text_es}");
}

#[test]
fn spanish_and_english_hints_fit_in_80_columns() {
    let mut app = App::new(None, vec![]);
    for lang in [Lang::En, Lang::Es] {
        app.lang = lang;
        for view in View::ALL {
            app.view = view;
            let mut terminal = Terminal::new(TestBackend::new(80, 6)).expect("terminal");
            terminal
                .draw(|frame| ui::draw(frame, &mut app))
                .expect("draw");
            let text = screen(&terminal);
            let quit_word = match lang {
                Lang::En => "q quit",
                Lang::Es => "q salir",
            };
            assert!(
                text.contains(quit_word),
                "footer truncated on {lang:?}/{view:?}:\n{text}"
            );
        }
    }
}
