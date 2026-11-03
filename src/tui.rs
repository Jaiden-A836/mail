//! Terminal interface: rendering, mouse handling and the event loop.

mod accounts;
mod compose;
mod dialog;
mod help;
mod input;
mod mail;
mod settings;
pub mod text;
pub mod theme;

use std::io::{self, Write};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use base64::Engine;
use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event as TerminalEvent,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;
use ratatui::widgets::Block;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::app::{App, ComposeField, Event, FormField, Screen, SettingsField};
use theme::Theme;

/// Smallest terminal size the layout is designed for.
const MIN_WIDTH: u16 = 40;
const MIN_HEIGHT: u16 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Compose,
    Reply,
    ReplyAll,
    Forward,
    Archive,
    Delete,
    Star,
    Search,
    Filter,
    Sync,
    Accounts,
    Settings,
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Sidebar(usize),
    ListRow(usize),
    Reader,
    Toolbar(Button),
    SidebarBorder,
    ListBorder,
    SearchBox,
    SearchScope,
    ComposeField(ComposeField),
    ComposeSend,
    ComposeAttach,
    ComposeSave,
    ComposeClose,
    FormField(FormField),
    SettingsField(SettingsField),
    AccountRow(usize),
    AccountAdd,
    AccountRemove,
    AccountPassword,
    AccountsClose,
    FormCancel,
    SettingsSave,
    SettingsCancel,
    DialogItem(usize),
    DialogOk,
    DialogCancel,
    Backdrop,
}

#[derive(Default)]
pub struct Hits(Vec<(Rect, Target)>);

impl Hits {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn push(&mut self, area: Rect, target: Target) {
        if area.width > 0 && area.height > 0 {
            self.0.push((area, target));
        }
    }

    /// Topmost target under a point (later registrations draw on top).
    pub fn at(&self, x: u16, y: u16) -> Option<Target> {
        self.0
            .iter()
            .rev()
            .find(|(area, _)| area.contains(Position::new(x, y)))
            .map(|(_, target)| *target)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drag {
    Sidebar,
    List,
}

/// Cached wrapped reader content, valid for one (message, mode, width).
pub struct ReaderCache {
    pub key: (i64, u8, usize, bool),
    pub lines: Vec<Line<'static>>,
}

pub struct Ui {
    pub theme: Theme,
    pub hits: Hits,
    pub drag: Option<Drag>,
    pub list_offset: usize,
    pub sidebar_offset: usize,
    pub reader_cache: Option<ReaderCache>,
    pub body_area: Rect,
    pub list_area: Rect,
    last_click: Option<(Instant, Target)>,
}

impl Ui {
    pub fn new(theme: Theme) -> Self {
        Self {
            theme,
            hits: Hits::default(),
            drag: None,
            list_offset: 0,
            sidebar_offset: 0,
            reader_cache: None,
            body_area: Rect::default(),
            list_area: Rect::default(),
            last_click: None,
        }
    }
}

/// Render one frame.
pub fn draw(frame: &mut Frame<'_>, app: &mut App, ui: &mut Ui) {
    let area = frame.area();
    ui.hits.clear();
    frame.render_widget(Block::new().style(ui.theme.base()), area);
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let message = format!(
            "Terminal too small ({}x{}). Need {MIN_WIDTH}x{MIN_HEIGHT}.",
            area.width, area.height
        );
        frame.render_widget(
            ratatui::widgets::Paragraph::new(message).style(ui.theme.accent()),
            area,
        );
        return;
    }
    match app.screen {
        Screen::Mail => mail::draw(frame, app, ui, area),
        Screen::Compose => compose::draw(frame, app, ui, area),
        Screen::Accounts => accounts::draw_list(frame, app, ui, area),
        Screen::AccountForm => accounts::draw_form(frame, app, ui, area),
        Screen::Settings => settings::draw(frame, app, ui, area),
        Screen::Help => help::draw(frame, app, ui, area),
    }
    if app.dialog.is_some() {
        dialog::draw(frame, app, ui, area);
    }
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode().context("cannot enable raw mode")?;
        let mut out = io::stdout();
        if let Err(err) = execute!(
            out,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        ) {
            let _ = disable_raw_mode();
            return Err(err).context("cannot prepare the terminal");
        }
        Ok(Self)
    }
}

fn restore_terminal() {
    // Best effort: this runs on exit and during panics, where nothing more
    // can be done about a failure.
    let mut out = io::stdout();
    let _ = execute!(
        out,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    );
    let _ = disable_raw_mode();
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn install_panic_hook() {
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        original(info);
    }));
}

fn spawn_input_thread(tx: tokio::sync::mpsc::UnboundedSender<Event>) {
    std::thread::spawn(move || {
        let tick = Duration::from_millis(250);
        loop {
            let message = match event::poll(tick) {
                Ok(true) => match event::read() {
                    Ok(ev) => Event::Input(ev),
                    Err(_) => break,
                },
                Ok(false) => Event::Tick,
                Err(_) => break,
            };
            if tx.send(message).is_err() {
                break;
            }
        }
    });
}

fn write_clipboard(text: &str) -> io::Result<()> {
    const LIMIT: usize = 100_000;
    let clipped: String = text.chars().take(LIMIT).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(clipped);
    let mut out = io::stdout();
    write!(out, "\x1b]52;c;{encoded}\x07")?;
    out.flush()
}

/// Run the interface until the user quits.
pub async fn run(mut app: App, mut rx: UnboundedReceiver<Event>) -> Result<()> {
    install_panic_hook();
    let _guard = TerminalGuard::enter()?;
    let mut terminal =
        Terminal::new(CrosstermBackend::new(io::stdout())).context("cannot start terminal")?;
    let mut ui = Ui::new(Theme::detect());

    spawn_input_thread(app.sender());
    app.start();

    loop {
        if app.dirty {
            app.dirty = false;
            terminal
                .draw(|frame| draw(frame, &mut app, &mut ui))
                .context("cannot draw")?;
            if let Some(text) = app.clipboard_request.take()
                && let Err(err) = write_clipboard(&text)
            {
                app.say(
                    format!("Clipboard unavailable: {err}"),
                    crate::app::Tone::Warning,
                );
            }
        }
        let Some(first) = rx.recv().await else { break };
        let mut next = Some(first);
        // Handle everything already queued before the next draw.
        while let Some(event) = next {
            handle_event(&mut app, &mut ui, event);
            next = rx.try_recv().ok();
        }
        if app.quit {
            break;
        }
    }
    app.save_config();
    Ok(())
}

pub fn handle_event(app: &mut App, ui: &mut Ui, event: Event) {
    match event {
        Event::Tick => app.on_tick(),
        Event::Task(result) => app.handle_task(*result),
        Event::Input(TerminalEvent::Key(key)) => app.on_key(key),
        Event::Input(TerminalEvent::Mouse(mouse)) => input::on_mouse(app, ui, mouse),
        Event::Input(TerminalEvent::Paste(text)) => app.on_paste(&text),
        Event::Input(TerminalEvent::Resize(..)) => {
            ui.reader_cache = None;
            app.dirty = true;
        }
        Event::Input(_) => {}
    }
}
