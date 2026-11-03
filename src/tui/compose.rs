//! Composer screen.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};

use super::mail::{draw_status, draw_toolbar_simple};
use super::theme::Tint;
use super::{Target, Ui};
use crate::app::{App, ComposeField};
use crate::attachments::format_size;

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
            ("^X", "Send", Target::ComposeSend),
            ("^S", "Save draft", Target::ComposeSave),
            ("^T", "Attach", Target::ComposeAttach),
            ("Esc", "Close", Target::ComposeClose),
        ],
    );
    draw_status(frame, app, ui, status);

    let from = app
        .compose
        .as_ref()
        .and_then(|c| app.account(&c.account))
        .map(|a| match &a.display_name {
            Some(name) => format!("{name} <{}>", a.email),
            None => a.email.clone(),
        })
        .unwrap_or_default();
    let multiple_accounts = app.config.accounts.len() > 1;
    let Some(composer) = &mut app.compose else {
        return;
    };

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(ui.theme.border(true))
        .style(ui.theme.panel())
        .title(Line::from(Span::styled(
            " New message ",
            ui.theme.accent_bold(),
        )));
    let inner = block.inner(body);
    frame.render_widget(block, body);

    let error_height = u16::from(composer.error.is_some()) * 2;
    let attach_height = u16::from(!composer.attachments.is_empty());
    let [form, error_area, attach_area, text_area] = Layout::vertical([
        Constraint::Length(5),
        Constraint::Length(error_height),
        Constraint::Length(attach_height),
        Constraint::Min(3),
    ])
    .areas(inner);

    let label_width = 9u16;
    let focus = composer.focus;
    let rows = [
        ComposeField::From,
        ComposeField::To,
        ComposeField::Cc,
        ComposeField::Bcc,
        ComposeField::Subject,
    ];
    for (i, field) in rows.into_iter().enumerate() {
        let y = form.y + i as u16;
        let focused = focus == field;
        let label = format!(" {:<w$}", field.label(), w = (label_width - 1) as usize);
        let label_style = if focused {
            ui.theme.accent_bold()
        } else {
            ui.theme.muted()
        };
        frame.render_widget(
            Paragraph::new(label).style(label_style),
            Rect::new(form.x, y, label_width, 1),
        );
        let input = Rect::new(
            form.x + label_width,
            y,
            form.width.saturating_sub(label_width + 1),
            1,
        );
        ui.hits.push(
            Rect::new(form.x, y, form.width, 1),
            Target::ComposeField(field),
        );
        let style = if focused {
            ui.theme.field_focused()
        } else {
            ui.theme.field()
        };
        match field {
            ComposeField::From => {
                let hint = if focused && multiple_accounts {
                    "  (←/→ change account)"
                } else {
                    ""
                };
                let text = format!("{from}{hint}");
                frame.render_widget(Paragraph::new(text).style(style), input);
            }
            _ => {
                if let Some(area) = composer.field_mut(field) {
                    area.set_style(style);
                    area.set_cursor_line_style(Style::default());
                    area.set_cursor_style(if focused {
                        style.add_modifier(ratatui::style::Modifier::REVERSED)
                    } else {
                        style
                    });
                    frame.render_widget(&*area, input);
                }
            }
        }
    }

    if let Some(error) = &composer.error {
        frame.render_widget(
            Paragraph::new(format!(" {error}"))
                .style(ui.theme.tone(Tint::Error))
                .wrap(Wrap { trim: true }),
            error_area,
        );
    }
    if attach_height > 0 {
        let total: u64 = composer
            .attachments
            .iter()
            .filter_map(|p| std::fs::metadata(p).ok())
            .map(|m| m.len())
            .sum();
        let names = composer
            .attachments
            .iter()
            .map(|p| {
                std::path::Path::new(p)
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
            })
            .collect::<Vec<_>>()
            .join(", ");
        let text = format!(" Attached ({}): {names}", format_size(total as usize));
        frame.render_widget(
            Paragraph::new(text).style(ui.theme.tone(Tint::Warning)),
            attach_area,
        );
    }

    let body_focused = focus == ComposeField::Body;
    let separator = Rect::new(text_area.x, text_area.y, text_area.width, 1);
    frame.render_widget(
        Paragraph::new("─".repeat(text_area.width as usize)).style(ui.theme.border(body_focused)),
        separator,
    );
    let editor = Rect::new(
        text_area.x + 1,
        text_area.y + 1,
        text_area.width.saturating_sub(2),
        text_area.height.saturating_sub(1),
    );
    ui.hits
        .push(text_area, Target::ComposeField(ComposeField::Body));
    let style = ui.theme.text();
    composer.body.set_style(style);
    composer.body.set_cursor_line_style(Style::default());
    composer.body.set_cursor_style(if body_focused {
        style.add_modifier(ratatui::style::Modifier::REVERSED)
    } else {
        style
    });
    frame.render_widget(&composer.body, editor);
    if composer.sending {
        frame.render_widget(
            Paragraph::new(format!(" {} Sending…", ui.theme.spinner(app.spinner)))
                .style(ui.theme.accent_bold()),
            Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1),
        );
    }
}
