//! Mouse handling. Keyboard input lives in `app::keys`.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use super::{Button, Drag, Target, Ui};
use crate::app::{App, ComposeField, Dialog, Focus, FormField, Screen};

const DOUBLE_CLICK: Duration = Duration::from_millis(400);

fn press(app: &mut App, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
}

pub fn on_mouse(app: &mut App, ui: &mut Ui, mouse: MouseEvent) {
    app.dirty = true;
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            let target = ui.hits.at(mouse.column, mouse.row);
            let double = matches!(
                (ui.last_click, target),
                (Some((at, previous)), Some(now)) if previous == now && at.elapsed() < DOUBLE_CLICK
            );
            ui.last_click = target.map(|t| (Instant::now(), t));
            if let Some(target) = target {
                click(app, ui, target, double);
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => drag(app, ui, mouse.column),
        MouseEventKind::Up(MouseButton::Left) => ui.drag = None,
        MouseEventKind::ScrollDown => scroll(app, ui, mouse, 3),
        MouseEventKind::ScrollUp => scroll(app, ui, mouse, -3),
        _ => {}
    }
}

fn scroll(app: &mut App, ui: &Ui, mouse: MouseEvent, delta: isize) {
    if app.dialog.is_some() || app.screen != Screen::Mail {
        return;
    }
    match ui.hits.at(mouse.column, mouse.row) {
        Some(Target::ListRow(_)) => app.move_list(delta),
        Some(Target::Sidebar(_)) => app.move_sidebar(delta),
        Some(Target::Reader) => app.scroll_reader(delta),
        _ => {}
    }
}

fn drag(app: &mut App, ui: &Ui, column: u16) {
    let body = ui.body_area;
    match ui.drag {
        Some(Drag::Sidebar) => {
            let width = column.saturating_sub(body.x) + 1;
            app.config.settings.sidebar_width = width.clamp(16, 40);
        }
        Some(Drag::List) => {
            let list = ui.list_area;
            let total = body.right().saturating_sub(list.x).max(1);
            let width = (column + 1).saturating_sub(list.x);
            let percent = u32::from(width) * 100 / u32::from(total);
            app.config.settings.list_percent = percent.clamp(20, 70) as u16;
        }
        None => {}
    }
}

fn click(app: &mut App, ui: &mut Ui, target: Target, double: bool) {
    if app.dialog.is_some() {
        click_dialog(app, target);
        return;
    }
    match target {
        Target::Toolbar(button) => toolbar(app, button),
        Target::Sidebar(i) => app.activate_sidebar(i),
        Target::ListRow(i) => {
            app.set_focus(Focus::List);
            app.select_message(i);
            if double {
                app.open_in_zoom();
            } else {
                app.open_selected();
            }
        }
        Target::Reader => app.set_focus(Focus::Reader),
        Target::SidebarBorder => ui.drag = Some(Drag::Sidebar),
        Target::ListBorder => ui.drag = Some(Drag::List),
        Target::SearchBox => app.start_search(),
        Target::SearchScope => {
            if let Some(search) = &mut app.search {
                search.scope = search.scope.next();
            }
            app.search_changed();
        }
        Target::ComposeField(field) => {
            if let Some(composer) = &mut app.compose {
                composer.focus = field;
                if field == ComposeField::From {
                    app.cycle_compose_account(1);
                }
            }
        }
        Target::ComposeSend => app.begin_send(),
        Target::ComposeSave => app.save_draft_now(),
        Target::ComposeAttach => app.begin_compose_attach(),
        Target::ComposeClose => app.leave_compose(),
        Target::FormField(field) => {
            app.account_form.focus = field;
            match field {
                FormField::Submit => app.submit_account_form(),
                FormField::Preset => app.account_form.cycle_preset(1),
                FormField::Auth => app.toggle_form_auth(),
                FormField::ImapSecurity | FormField::SmtpSecurity => {
                    app.account_form.toggle_security(field)
                }
                _ => {}
            }
        }
        Target::FormCancel => press(app, KeyCode::Esc),
        Target::SettingsField(field) => app.settings_form.focus = field,
        Target::SettingsSave => app.apply_settings(),
        Target::SettingsCancel => app.close_screen(),
        Target::AccountRow(i) => app.accounts_sel = i,
        Target::AccountAdd => app.open_screen(Screen::AccountForm),
        Target::AccountRemove => app.request_remove_account(app.accounts_sel),
        Target::AccountPassword => app.update_account_password(app.accounts_sel),
        Target::AccountsClose => app.close_screen(),
        Target::DialogItem(_) | Target::DialogOk | Target::DialogCancel | Target::Backdrop => {}
    }
}

fn click_dialog(app: &mut App, target: Target) {
    match target {
        Target::DialogOk => press(app, KeyCode::Enter),
        Target::DialogCancel | Target::Backdrop => press(app, KeyCode::Esc),
        Target::DialogItem(usize::MAX) => {}
        Target::DialogItem(index) => {
            let activate = match &mut app.dialog {
                Some(
                    Dialog::MoveTo { selected, .. }
                    | Dialog::Attachments { selected }
                    | Dialog::Drafts { selected, .. }
                    | Dialog::ComposeAttach { selected, .. },
                ) => {
                    *selected = index;
                    !matches!(app.dialog, Some(Dialog::ComposeAttach { .. }))
                }
                _ => false,
            };
            if activate {
                press(app, KeyCode::Enter);
            }
        }
        _ => {}
    }
}

fn toolbar(app: &mut App, button: Button) {
    match button {
        Button::Compose => app.compose_new(),
        Button::Reply => app.reply(),
        Button::ReplyAll => app.reply_all(),
        Button::Forward => app.forward(),
        Button::Archive => app.archive_selected(),
        Button::Delete => app.delete_selected(),
        Button::Star => app.toggle_star(),
        Button::Search => app.start_search(),
        Button::Filter => app.cycle_filter(),
        Button::Sync => {
            app.sync_current(true);
            app.say("Syncing…", crate::app::Tone::Info);
        }
        Button::Accounts => app.open_screen(Screen::Accounts),
        Button::Settings => app.open_screen(Screen::Settings),
        Button::Help => app.open_screen(Screen::Help),
    }
}
