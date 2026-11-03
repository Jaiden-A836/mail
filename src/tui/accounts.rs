//! Account list and account setup form.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};

use super::mail::{draw_status, draw_toolbar_simple};
use super::text::pad;
use super::theme::Tint;
use super::{Target, Ui};
use crate::app::{App, FormField};
use crate::config::PRESETS;

fn frame_block<'a>(ui: &Ui, title: &'a str) -> Block<'a> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(ui.theme.border(true))
        .style(ui.theme.panel())
        .title(Line::from(Span::styled(
            format!(" {title} "),
            ui.theme.accent_bold(),
        )))
}

pub fn draw_list(frame: &mut Frame<'_>, app: &mut App, ui: &mut Ui, area: Rect) {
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
            ("a", "Add", Target::AccountAdd),
            ("d", "Remove", Target::AccountRemove),
            ("p", "Password", Target::AccountPassword),
            ("Esc", "Back", Target::AccountsClose),
        ],
    );
    draw_status(frame, app, ui, status);
    let block = frame_block(ui, "Accounts");
    let inner = block.inner(body);
    frame.render_widget(block, body);
    if app.config.accounts.is_empty() {
        frame.render_widget(
            Paragraph::new(" No accounts. Press a to add one.").style(ui.theme.muted()),
            inner,
        );
        return;
    }
    for (i, account) in app
        .config
        .accounts
        .iter()
        .enumerate()
        .take(inner.height as usize / 3)
    {
        let rect = Rect::new(inner.x, inner.y + i as u16 * 3, inner.width, 3);
        let selected = i == app.accounts_sel;
        let style = if selected {
            ui.theme.selected()
        } else {
            ui.theme.text()
        };
        let state = match app.account_errors.get(&account.id) {
            Some(error) => (error.clone(), ui.theme.tone(Tint::Error)),
            None => ("OK".to_string(), ui.theme.tone(Tint::Success)),
        };
        let lines = vec![
            Line::from(Span::styled(
                format!(" {}", account.email),
                style.add_modifier(ratatui::style::Modifier::BOLD),
            )),
            Line::from(Span::styled(
                format!(
                    " IMAP {}:{} ({})  SMTP {}:{} ({})",
                    account.imap.host,
                    account.imap.port,
                    account.imap.security.label(),
                    account.smtp.host,
                    account.smtp.port,
                    account.smtp.security.label()
                ),
                style,
            )),
            Line::from(vec![
                Span::styled(" Status: ", style),
                Span::styled(state.0, state.1.bg(style.bg.unwrap_or_default())),
            ]),
        ];
        frame.render_widget(Paragraph::new(lines).style(style), rect);
        ui.hits.push(rect, Target::AccountRow(i));
    }
}

pub fn draw_form(frame: &mut Frame<'_>, app: &mut App, ui: &mut Ui, area: Rect) {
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
            ("^S", "Test & add", Target::FormField(FormField::Submit)),
            ("Esc", "Cancel", Target::FormCancel),
        ],
    );
    draw_status(frame, app, ui, status);
    let first_run = app.config.accounts.is_empty();
    let block = frame_block(
        ui,
        if first_run {
            "Welcome — add your first account"
        } else {
            "Add account"
        },
    );
    let inner = block.inner(body);
    frame.render_widget(block, body);

    let form = &app.account_form;
    let mut y = inner.y;
    let note = format!(
        " {}",
        if form.preset == 0 {
            "Use an app password if your provider offers one. Passwords are stored in the system keyring."
        } else {
            PRESETS[form.preset].note
        }
    );
    frame.render_widget(
        Paragraph::new(note)
            .style(ui.theme.muted())
            .wrap(Wrap { trim: true }),
        Rect::new(inner.x + 1, y, inner.width.saturating_sub(2), 2),
    );
    y += 2;

    let label_width = 16u16;
    let field_width = inner.width.saturating_sub(label_width + 3).min(48);
    let mut cursor: Option<Position> = None;
    // Only fields that apply to the chosen sign-in method, scrolled so the
    // focused one stays on screen in short terminals.
    let shown: Vec<FormField> = FormField::ORDER
        .into_iter()
        .filter(|f| form.is_visible(*f) && *f != FormField::Submit)
        .collect();
    let capacity = (inner.height as usize).saturating_sub(2 + 3 + 3).max(1);
    let focus_index = shown
        .iter()
        .position(|f| *f == form.focus)
        .unwrap_or(shown.len());
    let start = if focus_index >= capacity {
        focus_index + 1 - capacity
    } else {
        0
    }
    .min(shown.len().saturating_sub(capacity));
    let window = shown
        .iter()
        .skip(start)
        .take(capacity)
        .copied()
        .chain([FormField::Submit]);
    for field in window {
        let focused = form.focus == field;
        let row = Rect::new(inner.x, y, inner.width, 1);
        if field == FormField::Submit {
            let label = if form.testing {
                format!(" {} Working… ", ui.theme.spinner(app.spinner))
            } else if form.oauth {
                " Sign in with browser & add account ".to_string()
            } else {
                " Test connection & add account ".to_string()
            };
            let style = if focused {
                ui.theme.button_primary()
            } else {
                ui.theme.button()
            };
            let width = label.chars().count() as u16;
            frame.render_widget(
                Paragraph::new(label).style(style),
                Rect::new(inner.x + label_width, y + 1, width, 1),
            );
            ui.hits.push(
                Rect::new(inner.x + label_width, y + 1, width, 1),
                Target::FormField(field),
            );
            y += 3;
            continue;
        }
        let label_style = if focused {
            ui.theme.accent_bold()
        } else {
            ui.theme.muted()
        };
        frame.render_widget(
            Paragraph::new(format!(" {}", field.label())).style(label_style),
            Rect::new(inner.x, y, label_width, 1),
        );
        let input = Rect::new(inner.x + label_width, y, field_width, 1);
        let style = if focused {
            ui.theme.field_focused()
        } else {
            ui.theme.field()
        };
        let value = match field {
            FormField::Preset => format!("◂ {} ▸", PRESETS[form.preset].name),
            FormField::Auth => format!(
                "◂ {} ▸",
                if form.oauth {
                    "Browser (OAuth 2.0)"
                } else {
                    "Password"
                }
            ),
            FormField::ClientId => form.client_id.display(),
            FormField::ClientSecret => form.client_secret.display(),
            FormField::ImapSecurity => format!("◂ {} ▸", form.imap_security.label()),
            FormField::SmtpSecurity => format!("◂ {} ▸", form.smtp_security.label()),
            FormField::Email => form.email.display(),
            FormField::Name => form.name.display(),
            FormField::Username => form.username.display(),
            FormField::Password => form.password.display(),
            FormField::ImapHost => form.imap_host.display(),
            FormField::ImapPort => form.imap_port.display(),
            FormField::SmtpHost => form.smtp_host.display(),
            FormField::SmtpPort => form.smtp_port.display(),
            FormField::Submit => String::new(),
        };
        frame.render_widget(
            Paragraph::new(pad(&value, field_width as usize, "")).style(style),
            input,
        );
        ui.hits.push(row, Target::FormField(field));
        if focused {
            let column = match field {
                FormField::Email => Some(form.email.cursor_column()),
                FormField::Name => Some(form.name.cursor_column()),
                FormField::Username => Some(form.username.cursor_column()),
                FormField::Password => Some(form.password.cursor_column()),
                FormField::ClientId => Some(form.client_id.cursor_column()),
                FormField::ClientSecret => Some(form.client_secret.cursor_column()),
                FormField::ImapHost => Some(form.imap_host.cursor_column()),
                FormField::ImapPort => Some(form.imap_port.cursor_column()),
                FormField::SmtpHost => Some(form.smtp_host.cursor_column()),
                FormField::SmtpPort => Some(form.smtp_port.cursor_column()),
                _ => None,
            };
            if let Some(column) = column {
                cursor = Some(Position::new(
                    input.x + (column as u16).min(field_width.saturating_sub(1)),
                    y,
                ));
            }
        }
        y += 1;
    }
    if let Some(error) = &form.error {
        let rect = Rect::new(inner.x, inner.bottom().saturating_sub(3), inner.width, 3);
        frame.render_widget(
            Paragraph::new(format!(" {error}"))
                .style(ui.theme.tone(Tint::Error))
                .wrap(Wrap { trim: true }),
            rect,
        );
    }
    if let (Some(position), false) = (cursor, app.dialog.is_some()) {
        frame.set_cursor_position(position);
    }
}
