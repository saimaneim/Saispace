use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use saispace_core::{Memory, MemoryKind, Visibility};
use saispace_tui::app::{App, Detail, KpiValue, StatusInfo, View};
use saispace_tui::ui;
use uuid::Uuid;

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

fn detail(content: &str) -> Detail {
    Detail {
        memory: memory("t", content),
        links: Vec::new(),
        timeline: Vec::new(),
    }
}

fn screen(app: &mut App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(80, 30)).unwrap();
    terminal.draw(|frame| ui::draw(frame, app)).unwrap();
    let buffer = terminal.backend().buffer();
    buffer
        .content
        .chunks(usize::from(buffer.area.width))
        .map(|row| {
            row.iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>()
                + "\n"
        })
        .collect()
}

#[test]
fn tabs_in_a_memory_keep_their_indentation() {
    let mut app = App::new(None, vec![memory("t", "a\tb")]);
    assert!(screen(&mut app).contains("a    b"), "{}", screen(&mut app));
    app.view = View::Detail;
    app.set_detail(detail("fn x() {\n\treturn;\n}"));
    assert!(
        screen(&mut app).contains("    return;"),
        "{}",
        screen(&mut app)
    );
}

#[test]
fn a_search_without_results_does_not_show_the_previous_memory_as_its_detail() {
    let mut app = App::new(None, Vec::new());
    app.set_detail(detail("old"));
    app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
    assert!(screen(&mut app).contains("No memory open"));
}

#[test]
fn a_label_as_wide_as_its_column_keeps_a_space_before_the_value() {
    let mut app = App::new(None, Vec::new());
    app.view = View::Status;
    app.set_status(StatusInfo {
        kpis: vec![KpiValue {
            name: "promoted_to_rule_or_link_7d".to_string(),
            value: 7.0,
        }],
        ..StatusInfo::default()
    });
    assert!(screen(&mut app).contains("(7d) 7"), "{}", screen(&mut app));
}
