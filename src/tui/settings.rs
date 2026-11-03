//! Settings screen.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};

use super::mail::{draw_status, draw_toolbar_simple};
use super::text::pad;
use super::theme::Tint;
use super::{Target, Ui};
use crate::app::{App, SettingsField};

pub fn draw(frame: &mut Frame<'_>, app: &mut App, ui: &mut Ui, area: Rect) {
    let [toolbar, body, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_toolbar_simple(
        frame,
        ui,
        toolbar,
        &[
            ("^S", "Save", Target::SettingsSave),
            ("Esc", "Cancel", Target::SettingsCancel),
        ],
    );
    draw_status(frame, app, ui, status);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(ui.theme.border(true))
        .style(ui.theme.panel())
        .title(Line::from(Span::styled(
            " Settings ",
            ui.theme.accent_bold(),
        )));
    let inner = block.inner(body);
    frame.render_widget(block, body);

    let config_note = app
        .config_path()
        .map_or_else(String::new, |p| format!(" Config file: {}", p.display()));
    frame.render_widget(
        Paragraph::new(config_note)
            .style(ui.theme.muted())
            .wrap(Wrap { trim: true }),
        Rect::new(inner.x, inner.y, inner.width, 2),
    );

    let width = inner.width.saturating_sub(4).min(60);
    let mut y = inner.y + 3;
    let mut cursor = None;
    let form = &mut app.settings_form;
    for field in SettingsField::ORDER {
        let focused = form.focus == field;
        let label_style = if focused {
            ui.theme.accent_bold()
        } else {
            ui.theme.muted()
        };
        if y + 2 > inner.bottom() {
            break;
        }
        frame.render_widget(
            Paragraph::new(format!(" {}", field.label())).style(label_style),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
        let style = if focused {
            ui.theme.field_focused()
        } else {
            ui.theme.field()
        };
        if field == SettingsField::Signature {
            let height = inner.bottom().saturating_sub(y + 2).clamp(1, 5);
            let rect = Rect::new(inner.x + 1, y, width, height);
            form.signature.set_style(style);
            form.signature.set_cursor_line_style(Style::default());
            form.signature.set_cursor_style(if focused {
                style.add_modifier(Modifier::REVERSED)
            } else {
                style
            });
            frame.render_widget(&form.signature, rect);
            ui.hits.push(rect, Target::SettingsField(field));
            y += height + 1;
        } else {
            let rect = Rect::new(inner.x + 1, y, width, 1);
            let text_field = match field {
                SettingsField::SyncInterval => &form.sync_interval,
                SettingsField::PageSize => &form.page_size,
                _ => &form.downloads,
            };
            frame.render_widget(
                Paragraph::new(pad(&text_field.display(), width as usize, "")).style(style),
                rect,
            );
            ui.hits.push(rect, Target::SettingsField(field));
            if focused {
                cursor = Some(Position::new(
                    rect.x + (text_field.cursor_column() as u16).min(width - 1),
                    y,
                ));
            }
            y += 2;
        }
    }
    if let Some(error) = &form.error {
        let rect = Rect::new(inner.x, inner.bottom().saturating_sub(2), inner.width, 2);
        frame.render_widget(
            Paragraph::new(format!(" {error}"))
                .style(ui.theme.tone(Tint::Error))
                .wrap(Wrap { trim: true }),
            rect,
        );
    }
    if let Some(position) = cursor {
        frame.set_cursor_position(position);
    }
}
