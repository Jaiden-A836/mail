//! The three-pane mail view: folders, message list and reading pane.

use chrono::Local;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use super::text::{fit, full_date, one_line, pad, short_date, wrap_line};
use super::theme::Tint;
use super::{Button, ReaderCache, Target, Ui};
use crate::app::{App, Focus, ReaderState, SidebarKind, Tone};
use crate::attachments::format_size;
use crate::model::Contact;
use crate::render::BodyMode;

pub struct Panes {
    pub sidebar: Option<Rect>,
    pub list: Option<Rect>,
    pub reader: Option<Rect>,
}

pub fn panes(area: Rect, app: &App) -> Panes {
    if app.zoom {
        return Panes {
            sidebar: None,
            list: None,
            reader: Some(area),
        };
    }
    let settings = &app.config.settings;
    if area.width >= 100 {
        let sidebar_width = settings.sidebar_width.clamp(16, 40).min(area.width / 3);
        let [sidebar, rest] =
            Layout::horizontal([Constraint::Length(sidebar_width), Constraint::Min(20)])
                .areas(area);
        let list_width =
            (u32::from(rest.width) * u32::from(settings.list_percent.clamp(20, 70)) / 100) as u16;
        let [list, reader] =
            Layout::horizontal([Constraint::Length(list_width.max(24)), Constraint::Min(20)])
                .areas(rest);
        return Panes {
            sidebar: Some(sidebar),
            list: Some(list),
            reader: Some(reader),
        };
    }
    if area.width >= 64 {
        if app.focus == Focus::Sidebar {
            let [sidebar, list] =
                Layout::horizontal([Constraint::Length(26), Constraint::Min(20)]).areas(area);
            return Panes {
                sidebar: Some(sidebar),
                list: Some(list),
                reader: None,
            };
        }
        let list_width = area.width * 2 / 5;
        let [list, reader] =
            Layout::horizontal([Constraint::Length(list_width), Constraint::Min(20)]).areas(area);
        return Panes {
            sidebar: None,
            list: Some(list),
            reader: Some(reader),
        };
    }
    match app.focus {
        Focus::Sidebar => Panes {
            sidebar: Some(area),
            list: None,
            reader: None,
        },
        Focus::List => Panes {
            sidebar: None,
            list: Some(area),
            reader: None,
        },
        Focus::Reader => Panes {
            sidebar: None,
            list: None,
            reader: Some(area),
        },
    }
}

pub fn draw(frame: &mut Frame<'_>, app: &mut App, ui: &mut Ui, area: Rect) {
    let [toolbar, body, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_toolbar(frame, app, ui, toolbar);
    ui.body_area = body;
    let panes = panes(body, app);
    if let Some(rect) = panes.sidebar {
        draw_sidebar(frame, app, ui, rect);
        ui.hits.push(
            Rect::new(rect.right().saturating_sub(1), rect.y, 1, rect.height),
            Target::SidebarBorder,
        );
    }
    if let Some(rect) = panes.list {
        ui.list_area = rect;
        draw_list(frame, app, ui, rect);
        if panes.reader.is_some() {
            ui.hits.push(
                Rect::new(rect.right().saturating_sub(1), rect.y, 1, rect.height),
                Target::ListBorder,
            );
        }
    }
    if let Some(rect) = panes.reader {
        draw_reader(frame, app, ui, rect);
    }
    draw_status(frame, app, ui, status);
}

pub fn draw_toolbar(frame: &mut Frame<'_>, app: &App, ui: &mut Ui, area: Rect) {
    frame.render_widget(Block::new().style(ui.theme.bar()), area);
    let mut spans = vec![Span::styled(
        format!(" {} ", ui.theme.brand()),
        ui.theme.bar_accent(),
    )];
    let mut x = area.x + ui.theme.brand().chars().count() as u16 + 2;
    let has_message = app.selected_message().is_some();
    let buttons: [(Button, &str, &str); 11] = [
        (Button::Compose, "c", "Compose"),
        (Button::Reply, "r", "Reply"),
        (Button::ReplyAll, "R", "All"),
        (Button::Forward, "f", "Fwd"),
        (Button::Archive, "e", "Archive"),
        (Button::Delete, "d", "Delete"),
        (Button::Star, "s", "Star"),
        (Button::Search, "/", "Search"),
        (Button::Filter, "F", "Filter"),
        (Button::Sync, "^R", "Sync"),
        (Button::Help, "?", "Help"),
    ];
    for (button, key, label) in buttons {
        let width = (key.chars().count() + label.chars().count() + 3) as u16;
        if x + width > area.right() {
            break;
        }
        let needs_message = matches!(
            button,
            Button::Reply
                | Button::ReplyAll
                | Button::Forward
                | Button::Archive
                | Button::Delete
                | Button::Star
        );
        let enabled = !needs_message || has_message;
        let label_style = if enabled {
            ui.theme.tool_button()
        } else {
            ui.theme.tool_button_muted()
        };
        spans.push(Span::styled(" ", ui.theme.bar()));
        spans.push(Span::styled(format!(" {key}"), ui.theme.tool_button_key()));
        spans.push(Span::styled(format!(" {label} "), label_style));
        ui.hits.push(
            Rect::new(x + 1, area.y, width - 1, 1),
            Target::Toolbar(button),
        );
        x += width;
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(ui.theme.bar()),
        area,
    );
}

/// Toolbar with a fixed list of (key, label, target) buttons.
pub fn draw_toolbar_simple(
    frame: &mut Frame<'_>,
    ui: &mut Ui,
    area: Rect,
    buttons: &[(&str, &str, Target)],
) {
    frame.render_widget(Block::new().style(ui.theme.bar()), area);
    let mut spans = vec![Span::styled(
        format!(" {} ", ui.theme.brand()),
        ui.theme.bar_accent(),
    )];
    let mut x = area.x + ui.theme.brand().chars().count() as u16 + 2;
    for (key, label, target) in buttons {
        let width = (key.chars().count() + label.chars().count() + 3) as u16;
        if x + width > area.right() {
            break;
        }
        spans.push(Span::styled(" ", ui.theme.bar()));
        spans.push(Span::styled(format!(" {key}"), ui.theme.tool_button_key()));
        spans.push(Span::styled(format!(" {label} "), ui.theme.tool_button()));
        ui.hits
            .push(Rect::new(x + 1, area.y, width - 1, 1), *target);
        x += width;
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(ui.theme.bar()),
        area,
    );
}

fn panel_block<'a>(ui: &Ui, title: Line<'a>, focused: bool) -> Block<'a> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(ui.theme.border(focused))
        .style(ui.theme.panel())
        .title(title)
}

fn title_line(ui: &Ui, text: &str, focused: bool) -> Line<'static> {
    let style = if focused {
        ui.theme.accent_bold()
    } else {
        ui.theme.muted()
    };
    Line::from(Span::styled(format!(" {text} "), style))
}

fn draw_sidebar(frame: &mut Frame<'_>, app: &mut App, ui: &mut Ui, area: Rect) {
    let focused = app.focus == Focus::Sidebar;
    let block = panel_block(ui, title_line(ui, "Folders", focused), focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let height = inner.height as usize;
    if app.sidebar_sel < ui.sidebar_offset {
        ui.sidebar_offset = app.sidebar_sel;
    } else if app.sidebar_sel >= ui.sidebar_offset + height {
        ui.sidebar_offset = app.sidebar_sel + 1 - height;
    }
    let current = app.current.clone();
    let width = inner.width as usize;
    for (row, (index, entry)) in app
        .sidebar
        .iter()
        .enumerate()
        .skip(ui.sidebar_offset)
        .take(height)
        .enumerate()
    {
        let rect = Rect::new(inner.x, inner.y + row as u16, inner.width, 1);
        let is_account = matches!(entry.kind, SidebarKind::Account(_));
        let is_current = matches!(&entry.kind, SidebarKind::Folder { account, name, .. }
            if current.as_ref().is_some_and(|(a, n)| a == account && n == name));
        let selected = index == app.sidebar_sel;
        let base = if selected {
            if focused {
                ui.theme.selected()
            } else {
                ui.theme.selected_dim()
            }
        } else {
            ui.theme.text()
        };
        let label_style = if is_account {
            base.fg(ui.theme.color(Tint::Steel))
                .add_modifier(Modifier::BOLD)
        } else if is_current {
            base.fg(ui.theme.color(Tint::Orange))
                .add_modifier(Modifier::BOLD)
        } else {
            base
        };
        let indent = if is_account { 0 } else { 1 + entry.depth };
        let count = if entry.unread > 0 {
            entry.unread.to_string()
        } else {
            String::new()
        };
        let error = match &entry.kind {
            SidebarKind::Account(id) if app.account_errors.contains_key(id) => "!",
            _ => "",
        };
        let right = format!("{error}{count}");
        let label_width = width.saturating_sub(indent + right.chars().count() + 2);
        let label = pad(&entry.label, label_width, ui.theme.sym_ellipsis());
        let count_style = if error.is_empty() {
            base.fg(ui.theme.color(Tint::Orange))
        } else {
            base.fg(ui.theme.color(Tint::Error))
        };
        let line = Line::from(vec![
            Span::styled(" ".repeat(indent), base),
            Span::styled(label, label_style),
            Span::styled(
                format!("{right:>w$}", w = right.chars().count()),
                count_style,
            ),
            Span::styled(" ", base),
        ]);
        frame.render_widget(Paragraph::new(line).style(base), rect);
        ui.hits.push(rect, Target::Sidebar(index));
    }
}

fn draw_list(frame: &mut Frame<'_>, app: &mut App, ui: &mut Ui, area: Rect) {
    let focused = app.focus == Focus::List;
    let title = app.current_title();
    let block = panel_block(ui, title_line(ui, &title, focused), focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 2 {
        return;
    }

    let [header, rows_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    draw_list_header(frame, app, ui, header);

    if app.messages.is_empty() {
        draw_list_empty(frame, app, ui, rows_area);
        return;
    }
    let height = rows_area.height as usize;
    if app.list_sel < ui.list_offset {
        ui.list_offset = app.list_sel;
    } else if app.list_sel >= ui.list_offset + height {
        ui.list_offset = app.list_sel + 1 - height;
    }
    ui.list_offset = ui.list_offset.min(app.messages.len().saturating_sub(1));

    let now = Local::now();
    let width = rows_area.width as usize;
    let date_width = 8usize;
    let sender_width = (width / 3).clamp(10, 24);
    let ellipsis = ui.theme.sym_ellipsis();
    for (row, (index, message)) in app
        .messages
        .iter()
        .enumerate()
        .skip(ui.list_offset)
        .take(height)
        .enumerate()
    {
        let rect = Rect::new(rows_area.x, rows_area.y + row as u16, rows_area.width, 1);
        let selected = index == app.list_sel;
        let base = if selected {
            if focused {
                ui.theme.selected()
            } else {
                ui.theme.selected_dim()
            }
        } else {
            ui.theme.text()
        };
        let unread = !message.flags.seen;
        let weight = if unread {
            Modifier::BOLD
        } else {
            Modifier::empty()
        };
        let marker = if unread { ui.theme.sym_unread() } else { " " };
        let star = if message.flags.flagged {
            ui.theme.sym_star()
        } else if message.flags.answered {
            ui.theme.sym_answered()
        } else {
            " "
        };
        let attach = if message.has_attachment {
            ui.theme.sym_attach()
        } else {
            " "
        };
        let fixed = 2 + 2 + sender_width + 1 + 2 + date_width;
        let subject_width = width.saturating_sub(fixed).max(4);
        let sender = one_line(message.from.short());
        let subject = if message.subject.trim().is_empty() {
            "(no subject)".to_string()
        } else {
            one_line(&message.subject)
        };
        let line = Line::from(vec![
            Span::styled(marker, base.fg(ui.theme.color(Tint::Orange))),
            Span::styled(" ", base),
            Span::styled(star, base.fg(ui.theme.color(Tint::Warning))),
            Span::styled(" ", base),
            Span::styled(
                pad(&sender, sender_width, ellipsis),
                base.add_modifier(weight),
            ),
            Span::styled(" ", base),
            Span::styled(
                pad(&subject, subject_width, ellipsis),
                base.add_modifier(weight),
            ),
            Span::styled(attach, base.fg(ui.theme.color(Tint::Steel))),
            Span::styled(" ", base),
            Span::styled(
                format!("{:>date_width$}", short_date(message.date, now)),
                base.fg(ui.theme.color(Tint::Steel)),
            ),
        ]);
        frame.render_widget(Paragraph::new(line).style(base), rect);
        ui.hits.push(rect, Target::ListRow(index));
    }
}

fn draw_list_header(frame: &mut Frame<'_>, app: &App, ui: &mut Ui, area: Rect) {
    let muted = ui.theme.muted();
    if let Some(search) = &app.search {
        let prompt_style = if search.editing {
            ui.theme.accent_bold()
        } else {
            ui.theme.muted()
        };
        let scope = format!(" [{}] ", search.scope.label());
        let scope_width = scope.chars().count() as u16;
        let text_width = area.width.saturating_sub(scope_width + 2) as usize;
        let shown = fit(&search.field.display(), text_width, ui.theme.sym_ellipsis());
        let line = Line::from(vec![
            Span::styled("/ ", prompt_style),
            Span::styled(pad(&shown, text_width, ""), ui.theme.field()),
            Span::styled(scope, ui.theme.muted()),
        ]);
        frame.render_widget(Paragraph::new(line).style(ui.theme.panel()), area);
        ui.hits.push(
            Rect::new(area.x, area.y, area.width.saturating_sub(scope_width), 1),
            Target::SearchBox,
        );
        ui.hits.push(
            Rect::new(
                area.right().saturating_sub(scope_width),
                area.y,
                scope_width,
                1,
            ),
            Target::SearchScope,
        );
        if search.editing {
            let column = (search.field.cursor_column() as u16).min(text_width as u16);
            frame.set_cursor_position(Position::new(area.x + 2 + column, area.y));
        }
        return;
    }
    let spinner = if app.pending_sync() {
        format!(" {} syncing", ui.theme.spinner(app.spinner))
    } else {
        String::new()
    };
    let text = format!(
        " {} · by {} · {} msg{}{spinner}",
        app.filter.label(),
        app.sort.label(),
        app.messages.len(),
        if app.messages.len() == 1 { "" } else { "s" }
    );
    frame.render_widget(
        Paragraph::new(fit(&text, area.width as usize, "")).style(muted),
        area,
    );
}

fn draw_list_empty(frame: &mut Frame<'_>, app: &App, ui: &Ui, area: Rect) {
    let (text, style) = if app.pending_sync() && app.current.is_some() {
        (
            format!("{} Loading messages…", ui.theme.spinner(app.spinner)),
            ui.theme.accent(),
        )
    } else if let Some(error) = app
        .current
        .as_ref()
        .and_then(|(a, _)| app.account_errors.get(a))
    {
        (
            format!("Cannot reach the server.\n{error}\n\nPress Ctrl+R to retry."),
            ui.theme.tone(Tint::Error),
        )
    } else if app.search.as_ref().is_some_and(|s| !s.field.is_empty()) {
        (
            "No messages match your search.".to_string(),
            ui.theme.muted(),
        )
    } else if app.filter != crate::model::ReadFilter::All {
        (
            format!(
                "No {} messages.\nPress F to change the filter.",
                app.filter.label()
            ),
            ui.theme.muted(),
        )
    } else {
        ("This folder is empty.".to_string(), ui.theme.muted())
    };
    let paragraph = Paragraph::new(text)
        .style(style)
        .wrap(ratatui::widgets::Wrap { trim: true });
    frame.render_widget(
        paragraph,
        Rect::new(
            area.x + 1,
            area.y + 1,
            area.width.saturating_sub(2),
            area.height.saturating_sub(1),
        ),
    );
}

fn contacts_line(contacts: &[Contact]) -> String {
    contacts
        .iter()
        .map(Contact::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn styled_body_line(ui: &Ui, line: String) -> Line<'static> {
    let trimmed = line.trim_start();
    if trimmed.starts_with('>') {
        Line::from(Span::styled(line, ui.theme.muted()))
    } else {
        Line::from(Span::styled(line, ui.theme.text()))
    }
}

fn build_reader_lines(app: &App, ui: &Ui, width: usize) -> Vec<Line<'static>> {
    let Some(reader) = &app.reader else {
        return Vec::new();
    };
    let label = ui.theme.muted();
    let value = ui.theme.text();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let summary = &reader.summary;

    let push_field = |lines: &mut Vec<Line<'static>>, name: &str, text: &str, style: Style| {
        let prefix = format!("{name:<8}");
        let wrapped = wrap_line(text, width.saturating_sub(8).max(8));
        for (i, row) in wrapped.into_iter().enumerate() {
            let head = if i == 0 {
                prefix.clone()
            } else {
                " ".repeat(8)
            };
            lines.push(Line::from(vec![
                Span::styled(head, label),
                Span::styled(row, style),
            ]));
        }
    };

    match &reader.state {
        ReaderState::Ready { parsed, .. } => {
            let from = parsed
                .from
                .as_ref()
                .map(Contact::to_string)
                .unwrap_or_else(|| summary.from.to_string());
            push_field(
                &mut lines,
                "From",
                &from,
                value.add_modifier(Modifier::BOLD),
            );
            if !parsed.to.is_empty() {
                push_field(&mut lines, "To", &contacts_line(&parsed.to), value);
            }
            if !parsed.cc.is_empty() {
                push_field(&mut lines, "Cc", &contacts_line(&parsed.cc), value);
            }
            let date = parsed
                .date
                .map(full_date)
                .unwrap_or_else(|| full_date(summary.date));
            push_field(&mut lines, "Date", &date, value);
            let subject = if parsed.subject.is_empty() {
                "(no subject)"
            } else {
                &parsed.subject
            };
            push_field(&mut lines, "Subject", subject, ui.theme.accent_bold());
            if !parsed.attachments.is_empty() {
                let names = parsed
                    .attachments
                    .iter()
                    .map(|a| format!("{} ({})", a.filename, format_size(a.size)))
                    .collect::<Vec<_>>()
                    .join(", ");
                push_field(&mut lines, "Files", &names, ui.theme.tone(Tint::Warning));
            }
            if reader.show_headers {
                lines.push(Line::from(Span::styled("── headers ──", label)));
                for (name, text) in &parsed.headers {
                    let row = format!("{name}: {text}");
                    for part in wrap_line(&row, width) {
                        lines.push(Line::from(Span::styled(part, label)));
                    }
                }
            }
            lines.push(Line::from(Span::styled(
                "─".repeat(width),
                ui.theme.border(false),
            )));
            if parsed.malformed {
                lines.push(Line::from(Span::styled(
                    "This message is malformed; some content may be missing.",
                    ui.theme.tone(Tint::Warning),
                )));
            }
            let (body, shown) = parsed.body(reader.mode);
            if shown == BodyMode::Html {
                let mut note = String::from("Showing the HTML version as plain text.");
                if parsed.remote_images > 0 {
                    note.push_str(&format!(
                        " {} remote image(s) blocked.",
                        parsed.remote_images
                    ));
                }
                lines.push(Line::from(Span::styled(note, ui.theme.tone(Tint::Warning))));
            } else if parsed.remote_images > 0 {
                lines.push(Line::from(Span::styled(
                    format!("{} remote image(s) blocked.", parsed.remote_images),
                    ui.theme.tone(Tint::Warning),
                )));
            }
            if body.trim().is_empty() {
                lines.push(Line::from(Span::styled(
                    "(this message has no text content)",
                    label,
                )));
            }
            for raw in body.trim_end().lines() {
                for row in wrap_line(raw, width) {
                    lines.push(styled_body_line(ui, row));
                }
            }
        }
        _ => {
            push_field(
                &mut lines,
                "From",
                &summary.from.to_string(),
                value.add_modifier(Modifier::BOLD),
            );
            push_field(&mut lines, "Date", &full_date(summary.date), value);
            push_field(
                &mut lines,
                "Subject",
                &summary.subject,
                ui.theme.accent_bold(),
            );
        }
    }
    lines
}

fn draw_reader(frame: &mut Frame<'_>, app: &mut App, ui: &mut Ui, area: Rect) {
    let focused = app.focus == Focus::Reader;
    let title = if app.zoom {
        "Message (Esc to go back)"
    } else {
        "Message"
    };
    let block = panel_block(ui, title_line(ui, title, focused), focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    ui.hits.push(area, Target::Reader);
    if inner.width < 6 || inner.height < 1 {
        return;
    }
    let content = Rect::new(
        inner.x + 1,
        inner.y,
        inner.width.saturating_sub(2),
        inner.height,
    );

    let Some(reader) = &app.reader else {
        let text = if app.messages.is_empty() {
            "No message selected."
        } else {
            "Select a message to read it."
        };
        frame.render_widget(Paragraph::new(text).style(ui.theme.muted()), content);
        return;
    };

    let status_line = match &reader.state {
        ReaderState::Loading => Some((
            format!("{} Loading message…", ui.theme.spinner(app.spinner)),
            ui.theme.accent(),
        )),
        ReaderState::Failed(error) => Some((error.clone(), ui.theme.tone(Tint::Error))),
        ReaderState::Ready { .. } => None,
    };

    let mode_key = match reader.mode {
        BodyMode::Auto => 0,
        BodyMode::Plain => 1,
        BodyMode::Html => 2,
    };
    let key = (
        reader.summary.id,
        mode_key,
        content.width as usize,
        reader.show_headers,
    );
    let ready = matches!(reader.state, ReaderState::Ready { .. });
    let stale = ui.reader_cache.as_ref().is_none_or(|c| c.key != key) || !ready;
    if stale && (ready || status_line.is_some()) {
        let lines = build_reader_lines(app, ui, content.width as usize);
        if ready {
            ui.reader_cache = Some(ReaderCache { key, lines });
        } else {
            ui.reader_cache = None;
            let mut shown = lines;
            if let Some((text, style)) = status_line {
                shown.push(Line::raw(""));
                shown.push(Line::from(Span::styled(text, style)));
            }
            frame.render_widget(Paragraph::new(shown).style(ui.theme.panel()), content);
            return;
        }
    }
    let Some(cache) = &ui.reader_cache else {
        return;
    };
    let total = cache.lines.len();
    let height = content.height as usize;
    let max_scroll = total.saturating_sub(height);
    if let Some(reader) = &mut app.reader {
        reader.scroll = reader.scroll.min(max_scroll);
    }
    let scroll = app.reader.as_ref().map_or(0, |r| r.scroll);
    let visible: Vec<Line<'static>> = cache
        .lines
        .iter()
        .skip(scroll)
        .take(height)
        .cloned()
        .collect();
    frame.render_widget(Paragraph::new(visible).style(ui.theme.panel()), content);
    if total > height {
        let percent = (scroll * 100).checked_div(max_scroll).unwrap_or(100);
        let label = format!(" {percent}% ");
        let width = label.chars().count() as u16;
        if area.width > width + 2 {
            let rect = Rect::new(area.right() - width - 1, area.bottom() - 1, width, 1);
            frame.render_widget(Clear, rect);
            frame.render_widget(Paragraph::new(label).style(ui.theme.muted()), rect);
        }
    }
}

pub fn draw_status(frame: &mut Frame<'_>, app: &App, ui: &mut Ui, area: Rect) {
    frame.render_widget(Block::new().style(ui.theme.bar()), area);
    let mut spans: Vec<Span<'static>> = Vec::new();
    if app.is_busy() {
        spans.push(Span::styled(
            format!(" {} ", ui.theme.spinner(app.spinner)),
            ui.theme.bar_accent(),
        ));
    } else {
        spans.push(Span::styled(" ", ui.theme.bar()));
    }
    let hint = status_hint(app);
    let right_width = hint.chars().count() + 1;
    let left_width = (area.width as usize).saturating_sub(right_width + 3);
    if app.status_visible() {
        let tint = match app.status.tone {
            Tone::Info => Tint::Light,
            Tone::Success => Tint::Success,
            Tone::Warning => Tint::Warning,
            Tone::Error => Tint::Error,
        };
        let style = ui.theme.tone(tint).bg(ui.theme.color(Tint::Deep));
        let text = fit(
            &one_line(&app.status.text),
            left_width,
            ui.theme.sym_ellipsis(),
        );
        spans.push(Span::styled(pad(&text, left_width, ""), style));
    } else {
        spans.push(Span::styled(pad("", left_width, ""), ui.theme.bar()));
    }
    spans.push(Span::styled(format!("{hint} "), ui.theme.bar_muted()));
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(ui.theme.bar()),
        area,
    );
}

fn status_hint(app: &App) -> String {
    match app.focus {
        Focus::Sidebar => "Enter open folder · Tab next pane · ? help".to_string(),
        Focus::List => "Enter read · j/k move · / search · ? help".to_string(),
        Focus::Reader => "j/k scroll · v plain/html · A attachments · ? help".to_string(),
    }
}
