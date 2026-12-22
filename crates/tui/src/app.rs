//! Pure state machine: keys in, state changes and [`Effect`]s out. No IO here,
//! so every interaction can be tested without a terminal or a database.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use saispace_core::doctor::Check;
use saispace_core::{Memory, MemoryLink, MemoryScope, Project, TimelineDay};
use uuid::Uuid;

/// Interface language. English is the default; Spanish is optional.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Es,
}

impl Lang {
    /// Parses `en` or `es` (case-insensitive, including locale prefixes like `es_ES.UTF-8`).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().to_lowercase();
        let primary = normalized.split(['_', '-', '.']).next().unwrap_or("");
        match normalized.as_str() {
            "en" | "english" | "eng" => Some(Self::En),
            "es" | "spanish" | "espanol" | "español" => Some(Self::Es),
            _ => match primary {
                "en" => Some(Self::En),
                "es" => Some(Self::Es),
                _ => None,
            },
        }
    }

    #[must_use]
    pub fn toggle(self) -> Self {
        match self {
            Self::En => Self::Es,
            Self::Es => Self::En,
        }
    }

    #[must_use]
    pub fn copied(self) -> &'static str {
        match self {
            Self::En => "Copied",
            Self::Es => "Copiado",
        }
    }

    #[must_use]
    pub fn could_not_copy(self) -> &'static str {
        match self {
            Self::En => "Could not copy",
            Self::Es => "No se pudo copiar",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Memories,
    Detail,
    History,
    Status,
}

impl View {
    pub const ALL: [Self; 4] = [Self::Memories, Self::Detail, Self::History, Self::Status];

    #[must_use]
    pub fn title(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Self::Memories, Lang::En) => "Memories",
            (Self::Memories, Lang::Es) => "Memorias",
            (Self::Detail, Lang::En) => "Detail",
            (Self::Detail, Lang::Es) => "Detalle",
            (Self::History, Lang::En) => "History",
            (Self::History, Lang::Es) => "Historial",
            (Self::Status, Lang::En) => "Status",
            (Self::Status, Lang::Es) => "Estado",
        }
    }

    fn from_digit(digit: char) -> Option<Self> {
        match digit {
            '1' => Some(Self::Memories),
            '2' => Some(Self::Detail),
            '3' => Some(Self::History),
            '4' => Some(Self::Status),
            _ => None,
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Memories => Self::Detail,
            Self::Detail => Self::History,
            Self::History => Self::Status,
            Self::Status => Self::Memories,
        }
    }

    fn previous(self) -> Self {
        match self {
            Self::Memories => Self::Status,
            Self::Detail => Self::Memories,
            Self::History => Self::Detail,
            Self::Status => Self::History,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Search,
}

/// Work the IO layer must do after a key press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Quit,
    ShowRecent,
    Search(String),
    OpenDetail(Uuid),
    LoadStatus,
    Copy(String),
    NextProject,
    LoadHistory,
}

#[derive(Debug, Clone)]
pub struct Detail {
    pub memory: Memory,
    pub links: Vec<MemoryLink>,
    pub timeline: Vec<TimelineDay>,
}

/// Two memories that contradict each other and wait for a decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingConflict {
    pub left: String,
    pub right: String,
}

/// One KPI name and value, kept as the database returns them so the UI can
/// translate the label and format the number.
#[derive(Debug, Clone, PartialEq)]
pub struct KpiValue {
    pub name: String,
    pub value: f64,
}

#[derive(Debug, Clone, Default)]
pub struct StatusInfo {
    pub checks: Vec<Check>,
    pub total_memories: i64,
    pub never_used: i64,
    pub conflicts: Vec<PendingConflict>,
    pub kpis: Vec<KpiValue>,
    pub kpis_all_projects: bool,
    pub tech_rules: Vec<saispace_core::TechRule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Info(String),
    Error(String),
}

#[derive(Debug, Clone)]
pub struct App {
    pub view: View,
    pub mode: Mode,
    pub lang: Lang,
    pub query: String,
    pub memories: Vec<Memory>,
    pub selected: usize,
    /// First visible row of the list, kept between frames so it scrolls smoothly.
    pub list_offset: usize,
    pub detail: Option<Detail>,
    pub detail_scroll: u16,
    pub history: Option<Vec<TimelineDay>>,
    pub history_scroll: u16,
    pub status: Option<StatusInfo>,
    pub status_scroll: u16,
    pub projects: Vec<Project>,
    pub project: Option<Project>,
    /// `true` shows only cross-project memories; `false` shows the project
    /// plus those same global ones.
    pub global: bool,
    pub notice: Option<Notice>,
    pub should_quit: bool,
}

impl App {
    #[must_use]
    pub fn new(project: Option<Project>, memories: Vec<Memory>) -> Self {
        Self {
            view: View::Memories,
            mode: Mode::Normal,
            lang: Lang::En,
            query: String::new(),
            memories,
            selected: 0,
            list_offset: 0,
            detail: None,
            detail_scroll: 0,
            history: None,
            history_scroll: 0,
            status: None,
            status_scroll: 0,
            projects: Vec::new(),
            project,
            global: false,
            notice: None,
            should_quit: false,
        }
    }

    #[must_use]
    pub fn selected_memory(&self) -> Option<&Memory> {
        self.memories.get(self.selected)
    }

    /// The memory scope of the current project and global toggle.
    #[must_use]
    pub fn scope(&self) -> MemoryScope {
        if self.global {
            MemoryScope::GlobalOnly
        } else {
            MemoryScope::for_project(self.project.as_ref().map(|p| p.id))
        }
    }

    pub fn set_memories(&mut self, memories: Vec<Memory>) {
        self.memories = memories;
        self.selected = 0;
        self.list_offset = 0;
    }

    pub fn set_detail(&mut self, detail: Detail) {
        self.detail = Some(detail);
        self.detail_scroll = 0;
    }

    pub fn set_history(&mut self, history: Vec<TimelineDay>) {
        self.history = Some(history);
        self.history_scroll = 0;
    }

    pub fn set_status(&mut self, status: StatusInfo) {
        self.status = Some(status);
    }

    pub fn set_projects(&mut self, projects: Vec<Project>) {
        self.projects = projects;
    }

    /// Clears views that depend on the active project or global scope.
    fn clear_scope_views(&mut self) {
        self.memories.clear();
        self.selected = 0;
        self.list_offset = 0;
        self.detail = None;
        self.detail_scroll = 0;
        self.status = None;
        self.status_scroll = 0;
        if self.view == View::Detail {
            self.view = View::Memories;
        }
    }

    /// Switches project and clears everything that belonged to the old one.
    pub fn set_project(&mut self, project: Option<Project>) {
        self.project = project;
        self.clear_scope_views();
        self.history = None;
        self.history_scroll = 0;
    }

    pub fn notify(&mut self, notice: Notice) {
        self.notice = Some(notice);
    }

    /// Keeps the detail scroll inside the rendered text.
    pub fn clamp_detail_scroll(&mut self, max: u16) {
        self.detail_scroll = self.detail_scroll.min(max);
    }

    pub fn clamp_history_scroll(&mut self, max: u16) {
        self.history_scroll = self.history_scroll.min(max);
    }

    pub fn clamp_status_scroll(&mut self, max: u16) {
        self.status_scroll = self.status_scroll.min(max);
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        self.notice = None;
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return self.quit();
        }
        match self.mode {
            Mode::Search => self.search_key(key),
            Mode::Normal => self.normal_key(key),
        }
    }

    fn quit(&mut self) -> Vec<Effect> {
        self.should_quit = true;
        vec![Effect::Quit]
    }

    fn search_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match key.code {
            // Terminals send Esc+key as one Alt+key event when typed fast.
            KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::ALT) => {
                let mut effects = self.leave_search();
                effects.extend(self.normal_key(KeyEvent::new(
                    KeyCode::Char(c),
                    key.modifiers - KeyModifiers::ALT,
                )));
                effects
            }
            KeyCode::Char(_) if key.modifiers.contains(KeyModifiers::CONTROL) => Vec::new(),
            KeyCode::Char(c) => {
                self.query.push(c);
                vec![self.query_effect()]
            }
            KeyCode::Backspace => {
                self.query.pop();
                vec![self.query_effect()]
            }
            KeyCode::Enter => {
                self.mode = Mode::Normal;
                Vec::new()
            }
            KeyCode::Esc => self.leave_search(),
            KeyCode::Down => {
                self.move_selection(1);
                Vec::new()
            }
            KeyCode::Up => {
                self.move_selection(-1);
                Vec::new()
            }
            KeyCode::Tab | KeyCode::BackTab => {
                self.mode = Mode::Normal;
                self.normal_key(key)
            }
            _ => Vec::new(),
        }
    }

    fn query_effect(&self) -> Effect {
        if self.query.trim().is_empty() {
            Effect::ShowRecent
        } else {
            Effect::Search(self.query.clone())
        }
    }

    fn leave_search(&mut self) -> Vec<Effect> {
        self.mode = Mode::Normal;
        self.clear_query()
    }

    fn clear_query(&mut self) -> Vec<Effect> {
        if self.query.is_empty() {
            return Vec::new();
        }
        self.query.clear();
        vec![Effect::ShowRecent]
    }

    fn normal_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match key.code {
            KeyCode::Char('q') => return self.quit(),
            KeyCode::Char('L') => {
                self.lang = self.lang.toggle();
                return Vec::new();
            }
            KeyCode::Tab => return self.switch_view(self.view.next()),
            KeyCode::BackTab => return self.switch_view(self.view.previous()),
            KeyCode::Char(digit @ '1'..='4') => {
                if let Some(view) = View::from_digit(digit) {
                    return self.switch_view(view);
                }
            }
            KeyCode::Char('/') => {
                self.view = View::Memories;
                self.mode = Mode::Search;
                return Vec::new();
            }
            KeyCode::Char('g') => {
                self.global = !self.global;
                self.clear_scope_views();
                return self.refresh_effects();
            }
            KeyCode::Char('p') => return vec![Effect::NextProject],
            _ => {}
        }
        match self.view {
            View::Memories => self.list_key(key),
            View::Detail => self.detail_key(key),
            View::History => self.scroll_key(key, Scroll::History),
            View::Status => self.scroll_key(key, Scroll::Status),
        }
    }

    fn list_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => self.move_selection(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_selection(-1),
            KeyCode::Enter => return self.switch_view(View::Detail),
            KeyCode::Esc => return self.clear_query(),
            KeyCode::Char('c') => {
                return self
                    .selected_memory()
                    .map(|m| Effect::Copy(m.content.clone()))
                    .into_iter()
                    .collect();
            }
            _ => {}
        }
        Vec::new()
    }

    fn detail_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                self.detail_scroll = self.detail_scroll.saturating_add(1);
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.detail_scroll = self.detail_scroll.saturating_sub(1);
            }
            KeyCode::Esc => self.view = View::Memories,
            KeyCode::Char('c') => {
                return self
                    .detail
                    .as_ref()
                    .map(|d| Effect::Copy(d.memory.content.clone()))
                    .into_iter()
                    .collect();
            }
            _ => {}
        }
        Vec::new()
    }

    fn scroll_key(&mut self, key: KeyEvent, target: Scroll) -> Vec<Effect> {
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => target.add(self, 1),
            KeyCode::Char('k') | KeyCode::Up => target.sub(self, 1),
            KeyCode::Esc => self.view = View::Memories,
            _ => {}
        }
        Vec::new()
    }

    fn switch_view(&mut self, view: View) -> Vec<Effect> {
        self.view = view;
        match view {
            View::Detail => {
                let wanted = self.selected_memory().map(|m| m.id);
                let shown = self.detail.as_ref().map(|d| d.memory.id);
                match wanted {
                    Some(id) if shown != Some(id) => vec![Effect::OpenDetail(id)],
                    _ => Vec::new(),
                }
            }
            View::History if self.history.is_none() => vec![Effect::LoadHistory],
            View::Status if self.status.is_none() => vec![Effect::LoadStatus],
            _ => Vec::new(),
        }
    }

    /// Data to load again after the project or the scope changed.
    #[must_use]
    pub fn refresh_effects(&self) -> Vec<Effect> {
        match self.view {
            View::Memories => vec![self.query_effect()],
            View::Detail => self.selected_memory().map_or_else(
                || vec![Effect::ShowRecent],
                |memory| vec![Effect::OpenDetail(memory.id)],
            ),
            // The memory list was cleared with the scope: reload it too, so
            // going back to Memories does not show an empty list.
            View::History => vec![Effect::LoadHistory, self.query_effect()],
            View::Status => vec![Effect::LoadStatus, self.query_effect()],
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let last = self.memories.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(last);
    }
}

#[derive(Debug, Clone, Copy)]
enum Scroll {
    History,
    Status,
}

impl Scroll {
    fn add(self, app: &mut App, delta: u16) {
        match self {
            Self::History => app.history_scroll = app.history_scroll.saturating_add(delta),
            Self::Status => app.status_scroll = app.status_scroll.saturating_add(delta),
        }
    }

    fn sub(self, app: &mut App, delta: u16) {
        match self {
            Self::History => app.history_scroll = app.history_scroll.saturating_sub(delta),
            Self::Status => app.status_scroll = app.status_scroll.saturating_sub(delta),
        }
    }
}
