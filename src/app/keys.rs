//! Keyboard handling.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::{
    App, ComposeField, ConfirmAction, Dialog, Focus, FormField, ReaderState, Screen, SettingsField,
    Tone,
};

fn ctrl(key: &KeyEvent, c: char) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char(c)
}

impl App {
    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        self.dirty = true;
        if ctrl(&key, 'c') {
            self.handle_interrupt();
            return;
        }
        if self.dialog.is_some() {
            self.dialog_key(key);
            return;
        }
        match self.screen {
            Screen::Mail => self.mail_key(key),
            Screen::Compose => self.compose_key(key),
            Screen::Accounts => self.accounts_key(key),
            Screen::AccountForm => self.account_form_key(key),
            Screen::Settings => self.settings_key(key),
            Screen::Help => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Char('q' | '?')) {
                    self.close_screen();
                }
            }
        }
    }

    /// Ctrl+C never discards work: in the composer it saves the draft first.
    fn handle_interrupt(&mut self) {
        if self.screen == Screen::Compose {
            self.leave_compose();
        }
        if self.screen != Screen::Compose {
            self.quit = true;
        }
    }

    pub fn on_paste(&mut self, text: &str) {
        self.dirty = true;
        let first_line = text.lines().next().unwrap_or_default();
        if let Some(
            Dialog::Password { field, .. }
            | Dialog::SavePath { field, .. }
            | Dialog::ComposeAttach { field, .. },
        ) = &mut self.dialog
        {
            field.insert_str(first_line);
            return;
        }
        if self.dialog.is_some() {
            return;
        }
        match self.screen {
            Screen::Compose => {
                if let Some(composer) = &mut self.compose {
                    let focus = composer.focus;
                    if let Some(area) = composer.field_mut(focus) {
                        if focus == ComposeField::Body {
                            area.insert_str(text);
                        } else {
                            area.insert_str(text.replace(['\n', '\r'], " "));
                        }
                        composer.dirty = true;
                    }
                }
            }
            Screen::AccountForm => {
                if let Some(field) = self.account_form.focused_text() {
                    field.insert_str(first_line);
                }
                self.account_form.sync_username();
            }
            Screen::Settings => {
                let focus = self.settings_form.focus;
                if let Some(field) = self.settings_form.text_field(focus) {
                    field.insert_str(first_line);
                } else {
                    self.settings_form.signature.insert_str(text);
                }
            }
            Screen::Mail => {
                if let Some(search) = self.search.as_mut().filter(|s| s.editing) {
                    search.field.insert_str(first_line);
                    self.search_changed();
                }
            }
            _ => {}
        }
    }

    // ----- dialogs -----

    fn dialog_key(&mut self, key: KeyEvent) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        match dialog {
            Dialog::Confirm {
                title,
                body,
                action,
            } => match key.code {
                KeyCode::Enter | KeyCode::Char('y') => self.confirm_dialog(action),
                KeyCode::Esc | KeyCode::Char('n') => {}
                _ => {
                    self.dialog = Some(Dialog::Confirm {
                        title,
                        body,
                        action,
                    })
                }
            },
            Dialog::Password {
                account,
                mut field,
                note,
            } => match key.code {
                KeyCode::Enter => {
                    let password = field.text().to_string();
                    self.submit_password(&account, &password);
                }
                KeyCode::Esc => {}
                _ => {
                    field.handle_key(&key);
                    self.dialog = Some(Dialog::Password {
                        account,
                        field,
                        note,
                    });
                }
            },
            Dialog::SavePath {
                part,
                filename,
                mut field,
            } => match key.code {
                KeyCode::Enter => {
                    self.dialog = Some(Dialog::SavePath {
                        part,
                        filename,
                        field,
                    });
                    self.confirm_save_attachment();
                }
                KeyCode::Esc => {}
                _ => {
                    field.handle_key(&key);
                    self.dialog = Some(Dialog::SavePath {
                        part,
                        filename,
                        field,
                    });
                }
            },
            Dialog::MoveTo {
                folders,
                mut selected,
            } => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {}
                KeyCode::Down | KeyCode::Char('j') => {
                    selected = (selected + 1).min(folders.len() - 1);
                    self.dialog = Some(Dialog::MoveTo { folders, selected });
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    selected = selected.saturating_sub(1);
                    self.dialog = Some(Dialog::MoveTo { folders, selected });
                }
                KeyCode::Enter => {
                    let folder = folders[selected].clone();
                    self.move_selected_to(&folder);
                }
                _ => self.dialog = Some(Dialog::MoveTo { folders, selected }),
            },
            Dialog::SignIn {
                account,
                provider,
                url,
            } => {
                if self.sign_in_running() {
                    self.dialog = Some(Dialog::SignIn {
                        account,
                        provider,
                        url,
                    });
                    if key.code == KeyCode::Esc {
                        self.cancel_sign_in();
                    }
                } else if key.code == KeyCode::Enter
                    && let Some(id) = account
                {
                    self.begin_sign_in(&id);
                }
            }
            Dialog::Attachments { mut selected } => {
                let count = self.attachment_count();
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => {}
                    KeyCode::Down | KeyCode::Char('j') => {
                        selected = (selected + 1).min(count.saturating_sub(1));
                        self.dialog = Some(Dialog::Attachments { selected });
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        selected = selected.saturating_sub(1);
                        self.dialog = Some(Dialog::Attachments { selected });
                    }
                    KeyCode::Enter | KeyCode::Char('s') => self.begin_save_attachment(selected),
                    KeyCode::Char('o') => self.open_attachment(selected),
                    _ => self.dialog = Some(Dialog::Attachments { selected }),
                }
            }
            Dialog::ComposeAttach {
                mut field,
                mut selected,
            } => {
                let count = self.compose.as_ref().map_or(0, |c| c.attachments.len());
                match key.code {
                    KeyCode::Esc => return,
                    KeyCode::Enter => {
                        let path = field.text().trim().to_string();
                        if !path.is_empty() {
                            match self.add_compose_attachment(&path) {
                                Ok(()) => field.clear(),
                                Err(message) => self.say(message, Tone::Error),
                            }
                        }
                    }
                    KeyCode::Down => selected = (selected + 1).min(count.saturating_sub(1)),
                    KeyCode::Up => selected = selected.saturating_sub(1),
                    KeyCode::Delete if field.is_empty() => {
                        self.remove_compose_attachment(selected);
                        selected = selected.saturating_sub(1);
                    }
                    _ => {
                        field.handle_key(&key);
                    }
                }
                self.dialog = Some(Dialog::ComposeAttach { field, selected });
            }
            Dialog::Drafts {
                mut drafts,
                mut selected,
            } => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {}
                KeyCode::Down | KeyCode::Char('j') => {
                    selected = (selected + 1).min(drafts.len() - 1);
                    self.dialog = Some(Dialog::Drafts { drafts, selected });
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    selected = selected.saturating_sub(1);
                    self.dialog = Some(Dialog::Drafts { drafts, selected });
                }
                KeyCode::Enter => {
                    let draft = drafts.swap_remove(selected);
                    self.restore_draft(draft);
                }
                KeyCode::Char('x') | KeyCode::Delete => {
                    let draft = drafts.remove(selected);
                    self.delete_draft(draft.id);
                    if !drafts.is_empty() {
                        selected = selected.min(drafts.len() - 1);
                        self.dialog = Some(Dialog::Drafts { drafts, selected });
                    }
                }
                _ => self.dialog = Some(Dialog::Drafts { drafts, selected }),
            },
        }
    }

    fn attachment_count(&self) -> usize {
        match self.reader.as_ref().map(|r| &r.state) {
            Some(ReaderState::Ready { parsed, .. }) => parsed.attachments.len(),
            _ => 0,
        }
    }

    // ----- mail view -----

    fn mail_key(&mut self, key: KeyEvent) {
        if self.search.as_ref().is_some_and(|s| s.editing) {
            self.search_key(key);
            return;
        }
        if ctrl(&key, 'r') || key.code == KeyCode::F(5) {
            self.sync_current(true);
            self.say("Syncing…", Tone::Info);
            return;
        }
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') | KeyCode::F(1) => self.open_screen(Screen::Help),
            KeyCode::Char('a') => self.open_screen(Screen::Accounts),
            KeyCode::Char(',') => self.open_screen(Screen::Settings),
            KeyCode::Char('c') => self.compose_new(),
            KeyCode::Char('D') => self.begin_drafts(),
            KeyCode::Char('r') => self.reply(),
            KeyCode::Char('R') => self.reply_all(),
            KeyCode::Char('f') => self.forward(),
            KeyCode::Char('s') => self.toggle_star(),
            KeyCode::Char('u') => self.toggle_read(),
            KeyCode::Char('e') => self.archive_selected(),
            KeyCode::Char('d') | KeyCode::Delete => self.delete_selected(),
            KeyCode::Char('m') => self.begin_move(),
            KeyCode::Char('/') => self.start_search(),
            KeyCode::Char('F') => self.cycle_filter(),
            KeyCode::Char('o') => self.cycle_sort(),
            KeyCode::Char('v') => self.toggle_body_mode(),
            KeyCode::Char('H') => self.toggle_headers(),
            KeyCode::Char('A') => self.begin_attachments(),
            KeyCode::Char('y') => self.copy_to_clipboard(),
            KeyCode::Char('z') => {
                if self.zoom {
                    self.zoom = false;
                    self.focus = Focus::List;
                } else {
                    self.open_in_zoom();
                }
            }
            KeyCode::Char('1') => self.set_focus(Focus::Sidebar),
            KeyCode::Char('2') => self.set_focus(Focus::List),
            KeyCode::Char('3') => self.set_focus(Focus::Reader),
            KeyCode::Tab => self.cycle_focus(1),
            KeyCode::BackTab => self.cycle_focus(-1),
            KeyCode::Left | KeyCode::Char('h') => self.cycle_focus(-1),
            KeyCode::Right | KeyCode::Char('l') => self.cycle_focus(1),
            KeyCode::Esc => {
                if self.zoom {
                    self.zoom = false;
                    self.focus = Focus::List;
                } else if self.search.is_some() {
                    self.clear_search();
                } else if self.focus == Focus::Reader {
                    self.focus = Focus::List;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => self.step(1),
            KeyCode::Up | KeyCode::Char('k') => self.step(-1),
            KeyCode::PageDown | KeyCode::Char(' ') => self.page(1),
            KeyCode::PageUp | KeyCode::Char('b') => self.page(-1),
            KeyCode::Home | KeyCode::Char('g') => self.jump(false),
            KeyCode::End | KeyCode::Char('G') => self.jump(true),
            KeyCode::Enter => self.enter(),
            _ => {}
        }
    }

    pub fn set_focus(&mut self, focus: Focus) {
        if self.zoom && focus != Focus::Reader {
            self.zoom = false;
        }
        self.focus = focus;
        self.dirty = true;
    }

    fn cycle_focus(&mut self, delta: isize) {
        if self.zoom {
            return;
        }
        let order = [Focus::Sidebar, Focus::List, Focus::Reader];
        let index = order.iter().position(|f| *f == self.focus).unwrap_or(1) as isize;
        self.focus = order[(index + delta).clamp(0, 2) as usize];
    }

    fn step(&mut self, delta: isize) {
        match self.focus {
            Focus::Sidebar => self.move_sidebar(delta),
            Focus::List => self.move_list(delta),
            Focus::Reader => self.scroll_reader(delta * 2),
        }
    }

    fn page(&mut self, direction: isize) {
        match self.focus {
            Focus::Sidebar => self.move_sidebar(direction * 10),
            Focus::List => self.move_list(direction * 10),
            Focus::Reader => self.scroll_reader(direction * 15),
        }
    }

    fn jump(&mut self, end: bool) {
        match self.focus {
            Focus::Sidebar => {
                self.sidebar_sel = if end {
                    self.sidebar.len().saturating_sub(1)
                } else {
                    0
                };
            }
            Focus::List => {
                let target = if end {
                    self.messages.len().saturating_sub(1)
                } else {
                    0
                };
                self.select_message(target);
            }
            Focus::Reader => {
                if let Some(r) = &mut self.reader {
                    r.scroll = if end { usize::MAX / 2 } else { 0 };
                }
            }
        }
    }

    fn enter(&mut self) {
        match self.focus {
            Focus::Sidebar => self.activate_sidebar(self.sidebar_sel),
            Focus::List => {
                self.open_selected();
                self.focus = Focus::Reader;
            }
            Focus::Reader => {}
        }
    }

    fn search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.clear_search(),
            KeyCode::Enter | KeyCode::Down => {
                if let Some(s) = &mut self.search {
                    s.editing = false;
                }
            }
            KeyCode::Tab => {
                if let Some(s) = &mut self.search {
                    s.scope = s.scope.next();
                }
                self.search_changed();
            }
            _ => {
                let changed = self
                    .search
                    .as_mut()
                    .is_some_and(|s| s.field.handle_key(&key));
                if changed {
                    self.search_changed();
                }
            }
        }
    }

    // ----- compose -----

    fn compose_key(&mut self, key: KeyEvent) {
        let Some(composer) = &mut self.compose else {
            self.screen = Screen::Mail;
            return;
        };
        if composer.sending {
            return;
        }
        if ctrl(&key, 'x') {
            self.begin_send();
            return;
        }
        if ctrl(&key, 's') {
            self.save_draft_now();
            return;
        }
        if ctrl(&key, 't') {
            self.begin_compose_attach();
            return;
        }
        match key.code {
            KeyCode::Esc => self.leave_compose(),
            KeyCode::Tab => composer.next_field(),
            KeyCode::BackTab => composer.prev_field(),
            _ => {
                let focus = composer.focus;
                match focus {
                    ComposeField::From => match key.code {
                        KeyCode::Left => self.cycle_compose_account(-1),
                        KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ') => {
                            self.cycle_compose_account(1);
                        }
                        KeyCode::Down => composer.next_field(),
                        KeyCode::Up => composer.prev_field(),
                        _ => {}
                    },
                    ComposeField::Body => {
                        if let Some(area) = composer.field_mut(focus)
                            && area.input(key)
                        {
                            composer.dirty = true;
                        }
                    }
                    _ => match key.code {
                        KeyCode::Enter | KeyCode::Down => composer.next_field(),
                        KeyCode::Up => composer.prev_field(),
                        _ => {
                            if let Some(area) = composer.field_mut(focus)
                                && area.input(key)
                            {
                                composer.dirty = true;
                            }
                        }
                    },
                }
            }
        }
    }

    // ----- accounts -----

    fn accounts_key(&mut self, key: KeyEvent) {
        let count = self.config.accounts.len();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.close_screen(),
            KeyCode::Down | KeyCode::Char('j') => {
                self.accounts_sel = (self.accounts_sel + 1).min(count.saturating_sub(1));
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.accounts_sel = self.accounts_sel.saturating_sub(1);
            }
            KeyCode::Char('a' | 'n') => self.open_screen(Screen::AccountForm),
            KeyCode::Char('d') | KeyCode::Delete => self.request_remove_account(self.accounts_sel),
            KeyCode::Char('p') => self.update_account_password(self.accounts_sel),
            KeyCode::Enter => {
                if let Some(id) = self
                    .config
                    .accounts
                    .get(self.accounts_sel)
                    .map(|a| a.id.clone())
                {
                    self.screen = Screen::Mail;
                    self.select_inbox_of(&id);
                }
            }
            _ => {}
        }
    }

    fn account_form_key(&mut self, key: KeyEvent) {
        if self.account_form.testing {
            return;
        }
        if ctrl(&key, 's') {
            self.submit_account_form();
            return;
        }
        let focus = self.account_form.focus;
        let toggles = matches!(
            focus,
            FormField::Preset | FormField::Auth | FormField::ImapSecurity | FormField::SmtpSecurity
        );
        match key.code {
            KeyCode::Esc => {
                if self.config.accounts.is_empty() {
                    self.dialog = Some(Dialog::Confirm {
                        title: "Quit".into(),
                        body: "No account has been added yet. Quit Mail?".into(),
                        action: ConfirmAction::Quit,
                    });
                } else {
                    self.close_screen();
                }
            }
            KeyCode::Tab | KeyCode::Down => self.account_form.move_focus(1),
            KeyCode::BackTab | KeyCode::Up => self.account_form.move_focus(-1),
            KeyCode::Enter => match focus {
                FormField::Submit => self.submit_account_form(),
                FormField::ImapSecurity | FormField::SmtpSecurity => {
                    self.account_form.toggle_security(focus);
                }
                FormField::Preset => self.account_form.cycle_preset(1),
                FormField::Auth => self.toggle_form_auth(),
                _ => self.account_form.move_focus(1),
            },
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if toggles => match focus {
                FormField::Preset => {
                    let delta = if key.code == KeyCode::Left { -1 } else { 1 };
                    self.account_form.cycle_preset(delta);
                }
                FormField::Auth => self.toggle_form_auth(),
                _ => self.account_form.toggle_security(focus),
            },
            _ => {
                let edited = self
                    .account_form
                    .focused_text()
                    .is_some_and(|f| f.handle_key(&key));
                if edited && matches!(focus, FormField::Email | FormField::Username) {
                    self.account_form.sync_username();
                }
            }
        }
    }

    pub fn toggle_form_auth(&mut self) {
        self.account_form.error = self.account_form.toggle_auth().err().map(|e| e.to_string());
    }

    // ----- settings -----

    fn settings_key(&mut self, key: KeyEvent) {
        if ctrl(&key, 's') {
            self.apply_settings();
            return;
        }
        let focus = self.settings_form.focus;
        match key.code {
            KeyCode::Esc => self.close_screen(),
            KeyCode::Tab => self.settings_form.move_focus(1),
            KeyCode::BackTab => self.settings_form.move_focus(-1),
            KeyCode::Enter if focus != SettingsField::Signature => self.settings_form.move_focus(1),
            _ => {
                if focus == SettingsField::Signature {
                    self.settings_form.signature.input(key);
                } else if let Some(field) = self.settings_form.text_field(focus) {
                    field.handle_key(&key);
                }
            }
        }
    }
}
