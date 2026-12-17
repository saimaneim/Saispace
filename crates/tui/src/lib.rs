//! `sai tui`: read-only terminal browser for memories, their links, the plan
//! and the project's history. English by default, Spanish with `L` or
//! `--lang es`.

pub mod app;
pub mod data;
pub mod osc52;
pub mod ui;

use app::{App, Effect, Lang, Notice};
use crossterm::event::{self, Event};
pub use data::DoctorTarget;
use data::Loader;
use ratatui::Terminal;
use ratatui::backend::Backend;
use saispace_core::CoreResult;
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum TuiError {
    #[error(transparent)]
    Core(#[from] saispace_core::CoreError),
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("could not draw the screen: {0}")]
    Draw(String),
    #[error("no database at {}; save a memory first", .0.display())]
    MissingDb(PathBuf),
}

/// Opens the database read-only, takes over the terminal and returns it
/// restored, also when the loop fails or panics. English interface.
///
/// # Errors
///
/// Returns an error if the database cannot be read or the terminal fails.
pub fn run(target: DoctorTarget) -> Result<(), TuiError> {
    run_with_lang(target, Lang::En)
}

/// Same as [`run`], with the initial interface language.
///
/// # Errors
///
/// Returns an error if the database cannot be read or the terminal fails.
pub fn run_with_lang(target: DoctorTarget, lang: Lang) -> Result<(), TuiError> {
    let mut loader = Loader::open(target)?;
    let mut app = App::new(loader.project().cloned(), Vec::new());
    app.lang = lang;
    let memories = loader.recent(app.scope())?;
    app.set_memories(memories);
    let mut terminal = ratatui::try_init()?;
    let result = event_loop(
        &mut terminal,
        &mut app,
        &mut loader,
        event::read,
        &mut io::stdout(),
    );
    ratatui::restore();
    result
}

/// Draws, reads one event, applies it; until the app asks to quit.
///
/// # Errors
///
/// Returns an error if drawing or reading an event fails.
pub fn event_loop<B: Backend>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    loader: &mut Loader,
    mut next_event: impl FnMut() -> io::Result<Event>,
    clipboard: &mut impl Write,
) -> Result<(), TuiError> {
    while !app.should_quit {
        terminal
            .draw(|frame| ui::draw(frame, app))
            .map_err(|err| TuiError::Draw(err.to_string()))?;
        if let Event::Key(key) = next_event()? {
            for effect in app.handle_key(key) {
                apply(app, loader, effect, clipboard);
            }
        }
    }
    Ok(())
}

fn apply(app: &mut App, loader: &mut Loader, effect: Effect, clipboard: &mut impl Write) {
    let lang = app.lang;
    let outcome = match effect {
        Effect::Quit => Ok(()),
        Effect::ShowRecent => loader.recent(app.scope()).map(|m| app.set_memories(m)),
        Effect::Search(query) => loader
            .search(&query, app.scope())
            .map(|m| app.set_memories(m)),
        Effect::OpenDetail(id) => loader.detail(id).map(|d| app.set_detail(d)),
        Effect::LoadHistory => {
            if let Some(project_id) = app.project.as_ref().map(|p| p.id) {
                loader.history(project_id).map(|h| app.set_history(h))
            } else {
                app.history = None;
                Ok(())
            }
        }
        Effect::LoadStatus => loader.status(app.scope()).map(|s| app.set_status(s)),
        Effect::Copy(text) => {
            match osc52::copy(clipboard, &text) {
                Ok(()) => app.notify(Notice::Info(lang.copied().to_string())),
                Err(err) => app.notify(Notice::Error(format!("{}: {err}", lang.could_not_copy()))),
            }
            Ok(())
        }
        Effect::NextProject => next_project(app, loader, clipboard),
    };
    if let Err(err) = outcome {
        app.notify(Notice::Error(err.to_string()));
    }
}

/// Moves to the next project from `list_projects` and applies the effects
/// that reload the active view.
fn next_project(app: &mut App, loader: &mut Loader, clipboard: &mut impl Write) -> CoreResult<()> {
    let projects = loader.projects()?;
    if projects.is_empty() {
        loader.set_project(None);
        app.set_projects(projects);
        app.set_project(None);
    } else {
        let current = loader.project().map(|p| p.id);
        let index = projects
            .iter()
            .position(|p| Some(p.id) == current)
            .map_or(0, |index| (index + 1) % projects.len());
        loader.set_project(Some(projects[index].clone()));
        app.set_projects(projects);
        app.set_project(loader.project().cloned());
    }
    let effects = app.refresh_effects();
    for effect in effects {
        apply(app, loader, effect, clipboard);
    }
    Ok(())
}
