//! Modal dialogs.

use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};

use super::text::{fit, pad, short_date};
use super::{Target, Ui};
use crate::app::{App, Dialog, ReaderState};
use crate::attachments::format_size;

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let [vertical] = Layout::vertical([Constraint::Length(height.min(area.height))])
        .flex(Flex::Center)
        .areas(area);
    let [rect] = Layout::horizontal([Constraint::Length(width.min(area.width))])
        .flex(Flex::Center)
        .areas(vertical);
    rect
}

fn open_box(frame: &mut Frame<'_>, ui: &Ui, rect: Rect, title: &str) -> Rect {
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(ui.theme.border(true))
        .style(ui.theme.panel())
        .title(Line::from(Span::styled(
            format!(" {title} "),
            ui.theme.accent_bold(),
        )));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    inner
}

fn button_row(frame: &mut Frame<'_>, ui: &mut Ui, area: Rect, ok: &str, cancel: &str) {
    let y = area.bottom().saturating_sub(1);
    let mut x = area.x;
    if !ok.is_empty() {
        let label = format!(" {ok} ");
        let rect = Rect::new(x, y, label.chars().count() as u16, 1);
        frame.render_widget(Paragraph::new(label).style(ui.theme.button_primary()), rect);
        ui.hits.push(rect, Target::DialogOk);
        x += rect.width + 2;
    }
    let label = format!(" {cancel} ");
    let rect = Rect::new(x, y, label.chars().count() as u16, 1);
    frame.render_widget(Paragraph::new(label).style(ui.theme.button()), rect);
    ui.hits.push(rect, Target::DialogCancel);
}

fn draw_field(frame: &mut Frame<'_>, ui: &Ui, area: Rect, field: &crate::app::TextField) {
    let width = area.width as usize;
    let shown = fit(&field.display(), width, "");
    frame.render_widget(
        Paragraph::new(pad(&shown, width, "")).style(ui.theme.field_focused()),
        area,
    );
    let column = (field.cursor_column() as u16).min(area.width.saturating_sub(1));
    frame.set_cursor_position(Position::new(area.x + column, area.y));
}

pub fn draw(frame: &mut Frame<'_>, app: &mut App, ui: &mut Ui, area: Rect) {
    // Clicking outside a dialog dismisses it.
    ui.hits.push(area, Target::Backdrop);
    let width = area.width.saturating_sub(4).min(64);
    let now = chrono::Local::now();
    let Some(dialog) = &app.dialog else { return };
    match dialog {
        Dialog::Confirm { title, body, .. } => {
            let rect = centered(area, width, 8);
            ui.hits.push(rect, Target::DialogItem(usize::MAX));
            let inner = open_box(frame, ui, rect, title);
            frame.render_widget(
                Paragraph::new(body.as_str())
                    .style(ui.theme.text())
                    .wrap(Wrap { trim: true }),
                inner,
            );
            button_row(frame, ui, inner, "Enter: Yes", "Esc: No");
        }
        Dialog::Password { field, note, .. } => {
            let rect = centered(area, width, 9);
            ui.hits.push(rect, Target::DialogItem(usize::MAX));
            let inner = open_box(frame, ui, rect, "Password required");
            frame.render_widget(
                Paragraph::new(note.as_str())
                    .style(ui.theme.text())
                    .wrap(Wrap { trim: true }),
                Rect::new(inner.x, inner.y, inner.width, 3),
            );
            draw_field(
                frame,
                ui,
                Rect::new(inner.x, inner.y + 4, inner.width, 1),
                field,
            );
            button_row(frame, ui, inner, "Enter: Save", "Esc: Cancel");
        }
        Dialog::SavePath {
            filename, field, ..
        } => {
            let rect = centered(area, width, 9);
            ui.hits.push(rect, Target::DialogItem(usize::MAX));
            let inner = open_box(frame, ui, rect, "Save attachment");
            let text = format!(
                "Save '{filename}' to this folder (or full file path). Existing files are never overwritten."
            );
            frame.render_widget(
                Paragraph::new(text)
                    .style(ui.theme.text())
                    .wrap(Wrap { trim: true }),
                Rect::new(inner.x, inner.y, inner.width, 3),
            );
            draw_field(
                frame,
                ui,
                Rect::new(inner.x, inner.y + 4, inner.width, 1),
                field,
            );
            button_row(frame, ui, inner, "Enter: Save", "Esc: Cancel");
        }
        Dialog::MoveTo { folders, selected } => {
            let height = (folders.len() as u16 + 4)
                .min(area.height.saturating_sub(2))
                .max(6);
            let rect = centered(area, width.min(44), height);
            ui.hits.push(rect, Target::DialogItem(usize::MAX));
            let inner = open_box(frame, ui, rect, "Move to folder");
            list_rows(
                frame,
                ui,
                inner,
                folders.iter().map(String::as_str),
                *selected,
            );
        }
        Dialog::SignIn {
            account,
            provider,
            url,
        } => {
            let running = app.sign_in_running();
            let rect = centered(area, width, 14);
            ui.hits.push(rect, Target::DialogItem(usize::MAX));
            let inner = open_box(
                frame,
                ui,
                rect,
                &format!("Sign in with {}", provider.label()),
            );
            let text = match (running, url) {
                (false, _) => {
                    let email = account
                        .as_deref()
                        .and_then(|id| app.account(id))
                        .map_or("this account", |a| a.email.as_str());
                    format!(
                        "Your sign-in for {email} is missing or has expired. Press Enter to open your browser and sign in again."
                    )
                }
                (true, None) => "Opening your browser…".to_string(),
                (true, Some(url)) => format!(
                    "{} Waiting for you to finish in the browser. If it did not open, copy this address into one:\n\n{url}",
                    ui.theme.spinner(app.spinner)
                ),
            };
            frame.render_widget(
                Paragraph::new(text)
                    .style(ui.theme.text())
                    .wrap(Wrap { trim: false }),
                Rect::new(
                    inner.x,
                    inner.y,
                    inner.width,
                    inner.height.saturating_sub(2),
                ),
            );
            if running {
                button_row(frame, ui, inner, "", "Esc: Cancel");
            } else {
                button_row(frame, ui, inner, "Enter: Open browser", "Esc: Later");
            }
        }
        Dialog::Attachments { selected } => {
            let items: Vec<String> = match app.reader.as_ref().map(|r| &r.state) {
                Some(ReaderState::Ready { parsed, .. }) => parsed
                    .attachments
                    .iter()
                    .map(|a| {
                        format!(
                            "{}  {}  {}",
                            a.filename,
                            a.content_type,
                            format_size(a.size)
                        )
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let height = (items.len() as u16 + 5)
                .min(area.height.saturating_sub(2))
                .max(7);
            let rect = centered(area, width, height);
            ui.hits.push(rect, Target::DialogItem(usize::MAX));
            let inner = open_box(frame, ui, rect, "Attachments");
            let list_area = Rect::new(
                inner.x,
                inner.y,
                inner.width,
                inner.height.saturating_sub(2),
            );
            list_rows(
                frame,
                ui,
                list_area,
                items.iter().map(String::as_str),
                *selected,
            );
            frame.render_widget(
                Paragraph::new("Enter/s save · o open with system app · Esc close")
                    .style(ui.theme.muted()),
                Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1),
            );
        }
        Dialog::ComposeAttach { field, selected } => {
            let attachments: Vec<String> = app
                .compose
                .as_ref()
                .map(|c| c.attachments.clone())
                .unwrap_or_default();
            let height = (attachments.len() as u16 + 8)
                .min(area.height.saturating_sub(2))
                .max(9);
            let rect = centered(area, width, height);
            ui.hits.push(rect, Target::DialogItem(usize::MAX));
            let inner = open_box(frame, ui, rect, "Attachments");
            frame.render_widget(
                Paragraph::new("File path to attach (Enter adds):").style(ui.theme.text()),
                Rect::new(inner.x, inner.y, inner.width, 1),
            );
            draw_field(
                frame,
                ui,
                Rect::new(inner.x, inner.y + 1, inner.width, 1),
                field,
            );
            let list_area = Rect::new(
                inner.x,
                inner.y + 3,
                inner.width,
                inner.height.saturating_sub(5),
            );
            if attachments.is_empty() {
                frame.render_widget(
                    Paragraph::new("No attachments yet.").style(ui.theme.muted()),
                    list_area,
                );
            } else {
                list_rows(
                    frame,
                    ui,
                    list_area,
                    attachments.iter().map(String::as_str),
                    *selected,
                );
            }
            frame.render_widget(
                Paragraph::new("↑/↓ select · Delete removes · Esc done").style(ui.theme.muted()),
                Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1),
            );
        }
        Dialog::Drafts { drafts, selected } => {
            let items: Vec<String> = drafts
                .iter()
                .map(|d| {
                    let subject = if d.subject.is_empty() {
                        "(no subject)"
                    } else {
                        &d.subject
                    };
                    let to = if d.to.is_empty() {
                        "(no recipient)"
                    } else {
                        &d.to
                    };
                    format!("{}  {subject} → {to}", short_date(d.updated, now))
                })
                .collect();
            let height = (items.len() as u16 + 5)
                .min(area.height.saturating_sub(2))
                .max(7);
            let rect = centered(area, width, height);
            ui.hits.push(rect, Target::DialogItem(usize::MAX));
            let inner = open_box(frame, ui, rect, "Saved drafts");
            let list_area = Rect::new(
                inner.x,
                inner.y,
                inner.width,
                inner.height.saturating_sub(2),
            );
            list_rows(
                frame,
                ui,
                list_area,
                items.iter().map(String::as_str),
                *selected,
            );
            frame.render_widget(
                Paragraph::new("Enter restore · x delete · Esc close").style(ui.theme.muted()),
                Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1),
            );
        }
    }
}

fn list_rows<'a>(
    frame: &mut Frame<'_>,
    ui: &mut Ui,
    area: Rect,
    items: impl Iterator<Item = &'a str>,
    selected: usize,
) {
    let height = area.height as usize;
    let offset = selected.saturating_sub(height.saturating_sub(1));
    for (row, (index, item)) in items.enumerate().skip(offset).take(height).enumerate() {
        let rect = Rect::new(area.x, area.y + row as u16, area.width, 1);
        let style = if index == selected {
            ui.theme.selected()
        } else {
            ui.theme.text()
        };
        let text = pad(
            &format!(" {item}"),
            area.width as usize,
            ui.theme.sym_ellipsis(),
        );
        frame.render_widget(Paragraph::new(text).style(style), rect);
        ui.hits.push(rect, Target::DialogItem(index));
    }
}
