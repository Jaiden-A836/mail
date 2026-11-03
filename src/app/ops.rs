//! User-level operations: messages, composing, accounts and settings.

use std::path::Path;
use std::sync::Arc;

use super::forms::FormSecret;
use super::{
    App, Composer, ConfirmAction, Dialog, Focus, PendingAccount, PendingSecret, ReaderState,
    Screen, Search, SearchScope, SettingsForm, TextField, Tone,
};
use crate::attachments::{default_downloads_dir, expand_home};
use crate::compose::{self, MAX_OUTGOING_BYTES, Outgoing};
use crate::config::AuthMethod;
use crate::credentials::Persistence;
use crate::model::{Contact, Draft, FolderRole};
use crate::oauth::{self, OAuthApp, TokenManager, TokenSet};
use crate::provider::Credential;
use crate::provider::{FlagKind, ProviderError};
use crate::sync::{self, SendOutcome};

impl App {
    // ----- message operations -----

    pub fn toggle_star(&mut self) {
        let Some(message) = self.selected_message().cloned() else {
            return;
        };
        let value = !message.flags.flagged;
        let label = if value { "Starred" } else { "Star removed" };
        self.spawn_flag(&message, FlagKind::Flagged, value, label, false);
    }

    pub fn toggle_read(&mut self) {
        let Some(message) = self.selected_message().cloned() else {
            return;
        };
        let value = !message.flags.seen;
        let label = if value {
            "Marked as read"
        } else {
            "Marked as unread"
        };
        self.spawn_flag(&message, FlagKind::Seen, value, label, false);
    }

    pub fn archive_selected(&mut self) {
        let Some(message) = self.selected_message().cloned() else {
            return;
        };
        let target = self
            .folders_of(&message.account)
            .iter()
            .find(|f| f.role == FolderRole::Archive)
            .map(|f| f.name.clone());
        match target {
            Some(folder) => self.spawn_move(message, folder, "Archived"),
            None => self.say(
                "This account has no Archive folder. Use m to move the message.",
                Tone::Warning,
            ),
        }
    }

    pub fn delete_selected(&mut self) {
        let Some(message) = self.selected_message().cloned() else {
            return;
        };
        if self.current_folder_role() == Some(FolderRole::Trash) {
            self.dialog = Some(Dialog::Confirm {
                title: "Delete permanently".into(),
                body: format!(
                    "Permanently delete \"{}\"? This cannot be undone.",
                    message.subject
                ),
                action: ConfirmAction::DeletePermanently(message.id),
            });
        } else {
            self.spawn_delete(message);
        }
    }

    pub fn begin_move(&mut self) {
        let Some(message) = self.selected_message() else {
            return;
        };
        let folders: Vec<String> = self
            .folders_of(&message.account)
            .iter()
            .filter(|f| f.name != message.folder)
            .map(|f| f.name.clone())
            .collect();
        if folders.is_empty() {
            self.say("No other folders to move to", Tone::Warning);
            return;
        }
        self.dialog = Some(Dialog::MoveTo {
            folders,
            selected: 0,
        });
    }

    pub fn copy_to_clipboard(&mut self) {
        let Some(reader) = &self.reader else { return };
        let text = match &reader.state {
            ReaderState::Ready { parsed, .. } => parsed.body(reader.mode).0.to_string(),
            _ => return,
        };
        self.clipboard_request = Some(text);
        self.say(
            "Copied message text (needs a terminal that supports OSC 52)",
            Tone::Info,
        );
    }

    pub fn toggle_headers(&mut self) {
        if let Some(reader) = &mut self.reader {
            reader.show_headers = !reader.show_headers;
            reader.scroll = 0;
            self.dirty = true;
        }
    }

    // ----- attachments (reading) -----

    pub fn begin_attachments(&mut self) {
        let count = match self.reader.as_ref().map(|r| &r.state) {
            Some(ReaderState::Ready { parsed, .. }) => parsed.attachments.len(),
            _ => 0,
        };
        if count == 0 {
            self.say("This message has no attachments", Tone::Info);
        } else {
            self.dialog = Some(Dialog::Attachments { selected: 0 });
        }
    }

    pub fn begin_save_attachment(&mut self, index: usize) {
        let Some(info) = self.attachment_info(index) else {
            return;
        };
        let dir = default_downloads_dir(self.config.settings.downloads_dir.as_deref());
        let mut path = dir.display().to_string();
        if !path.ends_with(std::path::MAIN_SEPARATOR) {
            path.push(std::path::MAIN_SEPARATOR);
        }
        self.dialog = Some(Dialog::SavePath {
            part: info.part,
            filename: info.filename,
            field: TextField::new(path),
        });
    }

    pub fn open_attachment(&mut self, index: usize) {
        if let Some(info) = self.attachment_info(index) {
            self.open_attachment_task(info.part, info.filename);
            self.dialog = None;
        }
    }

    fn attachment_info(&self, index: usize) -> Option<crate::render::AttachmentInfo> {
        match &self.reader.as_ref()?.state {
            ReaderState::Ready { parsed, .. } => parsed.attachments.get(index).cloned(),
            _ => None,
        }
    }

    pub fn confirm_save_attachment(&mut self) {
        let Some(Dialog::SavePath {
            part,
            filename,
            field,
        }) = self.dialog.take()
        else {
            return;
        };
        if field.text().trim().is_empty() {
            self.say("Enter a destination folder", Tone::Warning);
            self.dialog = Some(Dialog::SavePath {
                part,
                filename,
                field,
            });
            return;
        }
        let target = expand_home(field.text());
        self.save_attachment_task(part, target, filename);
    }

    // ----- search / filters -----

    pub fn start_search(&mut self) {
        if self.search.is_none() {
            self.search = Some(Search {
                field: TextField::default(),
                editing: true,
                scope: SearchScope::Folder,
            });
        }
        if let Some(search) = &mut self.search {
            search.editing = true;
        }
        self.focus = Focus::List;
        self.dirty = true;
    }

    pub fn search_changed(&mut self) {
        self.list_limit = 200;
        self.list_sel = 0;
        self.refresh_list();
        self.reader = None;
        self.schedule_preview_public();
    }

    pub fn clear_search(&mut self) {
        if self.search.take().is_some() {
            self.list_limit = 200;
            self.refresh_list();
        }
    }

    pub fn cycle_filter(&mut self) {
        self.filter = self.filter.next();
        self.list_sel = 0;
        self.refresh_list();
        self.say(
            format!("Showing {} messages", self.filter.label()),
            Tone::Info,
        );
    }

    pub fn cycle_sort(&mut self) {
        self.sort = self.sort.next();
        self.refresh_list();
        self.say(format!("Sorted by {}", self.sort.label()), Tone::Info);
    }

    pub(super) fn schedule_preview_public(&mut self) {
        self.preview_at = Some(std::time::Instant::now() + self.preview_delay);
    }

    // ----- composing -----

    fn signature_for(&self, account: &str) -> String {
        self.account(account)
            .and_then(|a| a.signature.clone())
            .unwrap_or_else(|| self.config.settings.signature.clone())
    }

    fn compose_account(&self) -> Option<String> {
        self.current
            .as_ref()
            .map(|c| c.0.clone())
            .or_else(|| self.config.accounts.first().map(|a| a.id.clone()))
    }

    fn start_compose(&mut self, draft: Draft) {
        self.previous = self.screen;
        self.compose = Some(Composer::from_draft(draft));
        self.screen = Screen::Compose;
        self.last_autosave = std::time::Instant::now();
        self.dirty = true;
    }

    pub fn compose_new(&mut self) {
        let Some(account) = self.compose_account() else {
            self.say("Add an account before composing", Tone::Warning);
            return;
        };
        let signature = self.signature_for(&account);
        self.start_compose(compose::new_draft(&account, &signature));
    }

    fn reply_inner(&mut self, reply_all: bool) {
        let Some(reader) = &self.reader else {
            self.say("Select a message first", Tone::Warning);
            return;
        };
        let ReaderState::Ready { parsed, .. } = &reader.state else {
            self.say("The message is still loading", Tone::Warning);
            return;
        };
        let account = reader.summary.account.clone();
        let Some(own) = self.account(&account).map(|a| a.email.clone()) else {
            return;
        };
        let signature = self.signature_for(&account);
        let body = parsed.body(reader.mode).0.to_string();
        let draft = compose::reply_draft(&account, &own, parsed, &body, &signature, reply_all);
        self.start_compose(draft);
    }

    pub fn reply(&mut self) {
        self.reply_inner(false);
    }

    pub fn reply_all(&mut self) {
        self.reply_inner(true);
    }

    pub fn forward(&mut self) {
        let Some(reader) = &self.reader else {
            self.say("Select a message first", Tone::Warning);
            return;
        };
        let ReaderState::Ready { parsed, .. } = &reader.state else {
            self.say("The message is still loading", Tone::Warning);
            return;
        };
        let account = reader.summary.account.clone();
        let signature = self.signature_for(&account);
        let body = parsed.body(reader.mode).0.to_string();
        let draft = compose::forward_draft(&account, parsed, &body, &signature);
        self.start_compose(draft);
    }

    pub fn begin_drafts(&mut self) {
        match self.store.drafts(None) {
            Ok(drafts) if drafts.is_empty() => self.say("No saved drafts", Tone::Info),
            Ok(drafts) => {
                self.dialog = Some(Dialog::Drafts {
                    drafts,
                    selected: 0,
                })
            }
            Err(err) => self.say(format!("Cannot read drafts: {err:#}"), Tone::Error),
        }
    }

    pub fn restore_draft(&mut self, draft: Draft) {
        self.dialog = None;
        self.start_compose(draft);
        if let Some(c) = &mut self.compose {
            c.dirty = false;
        }
    }

    pub fn delete_draft(&mut self, id: i64) {
        if let Err(err) = self.store.delete_draft(id) {
            self.say(format!("Cannot delete draft: {err:#}"), Tone::Error);
        }
    }

    /// Persist the composer to the local drafts table.
    pub fn autosave_draft(&mut self) {
        let Some(composer) = &mut self.compose else {
            return;
        };
        if !composer.dirty || composer.sending {
            return;
        }
        let draft = composer.to_draft();
        match self.store.save_draft(&draft) {
            Ok(id) => {
                composer.draft_id = id;
                composer.dirty = false;
            }
            Err(err) => composer.error = Some(format!("Draft could not be saved: {err:#}")),
        }
    }

    pub fn save_draft_now(&mut self) {
        if let Some(c) = &mut self.compose {
            c.dirty = true;
        }
        self.autosave_draft();
        let failed = self
            .compose
            .as_ref()
            .is_some_and(|c| c.error.is_some() && c.dirty);
        if !failed {
            self.say("Draft saved", Tone::Success);
        }
    }

    /// Leave the composer. The content is saved as a draft unless empty;
    /// nothing is ever sent from here.
    pub fn leave_compose(&mut self) {
        let Some(composer) = &mut self.compose else {
            self.screen = Screen::Mail;
            return;
        };
        if composer.sending {
            self.say("Wait for the message to finish sending", Tone::Warning);
            return;
        }
        if composer.is_blank() {
            if composer.draft_id > 0 {
                let id = composer.draft_id;
                self.delete_draft(id);
            }
            self.say("Discarded empty message", Tone::Info);
        } else {
            composer.dirty = true;
            self.autosave_draft();
            if self.compose.as_ref().is_some_and(|c| c.dirty) {
                // Saving failed: stay in the composer so nothing is lost.
                return;
            }
            self.say("Draft saved. Press D to restore it.", Tone::Info);
        }
        self.compose = None;
        self.screen = if self.previous == Screen::Compose {
            Screen::Mail
        } else {
            self.previous
        };
    }

    pub fn cycle_compose_account(&mut self, delta: isize) {
        let ids: Vec<String> = self.config.accounts.iter().map(|a| a.id.clone()).collect();
        if let Some(composer) = &mut self.compose
            && ids.len() > 1
        {
            let index = ids.iter().position(|a| *a == composer.account).unwrap_or(0) as isize;
            composer.account = ids[(index + delta).rem_euclid(ids.len() as isize) as usize].clone();
            composer.dirty = true;
        }
    }

    pub fn begin_compose_attach(&mut self) {
        if self.compose.is_some() {
            self.dialog = Some(Dialog::ComposeAttach {
                field: TextField::default(),
                selected: 0,
            });
        }
    }

    pub fn add_compose_attachment(&mut self, input: &str) -> Result<(), String> {
        let path = expand_home(input);
        let meta =
            std::fs::metadata(&path).map_err(|_| format!("Cannot read {}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        let Some(composer) = &mut self.compose else {
            return Ok(());
        };
        let total: u64 = composer
            .attachments
            .iter()
            .filter_map(|p| std::fs::metadata(Path::new(p)).ok())
            .map(|m| m.len())
            .sum::<u64>()
            + meta.len();
        if total > MAX_OUTGOING_BYTES {
            return Err(format!(
                "Attachments would exceed the {} limit",
                crate::attachments::format_size(MAX_OUTGOING_BYTES as usize)
            ));
        }
        let canonical = path.canonicalize().unwrap_or(path).display().to_string();
        if !composer.attachments.contains(&canonical) {
            composer.attachments.push(canonical);
            composer.dirty = true;
        }
        Ok(())
    }

    pub fn remove_compose_attachment(&mut self, index: usize) {
        if let Some(c) = &mut self.compose
            && index < c.attachments.len()
        {
            c.attachments.remove(index);
            c.dirty = true;
        }
    }

    fn outgoing(&self) -> Result<Outgoing, String> {
        let composer = self.compose.as_ref().ok_or("Nothing to send")?;
        let account = self
            .account(&composer.account)
            .ok_or("Choose a sender account")?;
        let from = Contact {
            name: account.display_name.clone(),
            address: account.email.clone(),
        };
        Outgoing::from_draft(&composer.to_draft(), from)
    }

    /// Validate and ask for confirmation. Sending always needs this explicit step.
    pub fn begin_send(&mut self) {
        let Some(composer) = &mut self.compose else {
            return;
        };
        if composer.sending {
            return;
        }
        composer.error = None;
        match self.outgoing() {
            Ok(outgoing) => {
                let count = outgoing.recipients().count();
                let subject = if outgoing.subject.is_empty() {
                    "(no subject)".to_string()
                } else {
                    outgoing.subject.clone()
                };
                let warning = if outgoing.subject.is_empty() {
                    "\nThe subject is empty."
                } else {
                    ""
                };
                self.dialog = Some(Dialog::Confirm {
                    title: "Send message".into(),
                    body: format!("Send \"{subject}\" to {count} recipient(s)?{warning}"),
                    action: ConfirmAction::Send,
                });
            }
            Err(message) => {
                if let Some(c) = &mut self.compose {
                    c.error = Some(message);
                }
            }
        }
    }

    pub(super) fn confirm_send(&mut self) {
        let outgoing = match self.outgoing() {
            Ok(o) => o,
            Err(message) => {
                if let Some(c) = &mut self.compose {
                    c.error = Some(message);
                }
                return;
            }
        };
        let Some(composer) = &mut self.compose else {
            return;
        };
        // Persist first so a crash or failure can never lose the text.
        composer.dirty = true;
        self.autosave_draft();
        let Some(composer) = &mut self.compose else {
            return;
        };
        let account = composer.account.clone();
        let draft_id = composer.draft_id;
        let Some(provider) = self.provider(&account) else {
            return;
        };
        let Some(composer) = &mut self.compose else {
            return;
        };
        composer.sending = true;
        let save_to = self
            .account(&account)
            .filter(|a| a.save_sent_copy)
            .and_then(|_| {
                self.folders_of(&account)
                    .iter()
                    .find(|f| f.role == FolderRole::Sent)
                    .map(|f| f.name.clone())
            });
        self.say("Sending…", Tone::Info);
        self.spawn(async move {
            let result = sync::send_message(provider.as_ref(), &outgoing, save_to.as_deref()).await;
            super::TaskResult::Sent { draft_id, result }
        });
    }

    pub(super) fn finish_send(
        &mut self,
        draft_id: i64,
        result: Result<SendOutcome, ProviderError>,
    ) {
        match result {
            Ok(outcome) => {
                if draft_id > 0 {
                    self.delete_draft(draft_id);
                }
                self.compose = None;
                self.screen = if self.previous == Screen::Compose {
                    Screen::Mail
                } else {
                    self.previous
                };
                match outcome.warning {
                    Some(warning) => self.say(warning, Tone::Warning),
                    None => self.say("Message sent", Tone::Success),
                }
                if let Some(account) = self.current.as_ref().map(|c| c.0.clone()) {
                    // Show the sent copy soon without waiting for the interval.
                    self.last_sync.retain(|k, _| k.0 != account);
                }
            }
            Err(err) => {
                let ambiguous = if err.is_transient() {
                    " The server may have received it: check Sent before sending again."
                } else {
                    ""
                };
                let account = self.compose.as_ref().map(|c| c.account.clone());
                if let Some(c) = &mut self.compose {
                    c.sending = false;
                    c.error = Some(format!("{}{ambiguous}", err.summary()));
                }
                if let (Some(account), crate::provider::ErrorKind::Auth) = (account, err.kind) {
                    self.forget_provider(&account);
                }
                self.say("Message was not sent", Tone::Error);
            }
        }
    }

    // ----- dialogs -----

    pub fn confirm_dialog(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::Send => self.confirm_send(),
            ConfirmAction::DeletePermanently(id) => {
                if let Some(message) = self.messages.iter().find(|m| m.id == id).cloned() {
                    self.spawn_delete(message);
                }
            }
            ConfirmAction::RemoveAccount(id) => self.remove_account(&id),
            ConfirmAction::Quit => self.quit = true,
        }
    }

    pub fn submit_password(&mut self, account: &str, password: &str) {
        if password.is_empty() {
            return;
        }
        let persistence = self.credentials.set(account, password);
        self.forget_provider(account);
        self.account_errors.remove(account);
        self.failures.remove(account);
        if persistence == Persistence::SessionOnly {
            self.say(
                "No system keyring available: the password is kept for this session only",
                Tone::Warning,
            );
        }
        self.last_sync.clear();
        self.sync_current(true);
    }

    pub fn move_selected_to(&mut self, folder: &str) {
        if let Some(message) = self.selected_message().cloned() {
            self.spawn_move(message, folder.to_string(), "Moved");
        }
    }

    // ----- accounts -----

    pub fn open_screen(&mut self, screen: Screen) {
        if self.screen != screen {
            if self.screen != Screen::Help {
                self.previous = self.screen;
            }
            self.screen = screen;
        }
        match screen {
            Screen::Settings => {
                self.settings_form = SettingsForm::from_settings(&self.config.settings)
            }
            Screen::AccountForm => self.account_form = super::AccountForm::default(),
            _ => {}
        }
        self.dirty = true;
    }

    pub fn close_screen(&mut self) {
        let back = if self.previous == self.screen {
            Screen::Mail
        } else {
            self.previous
        };
        self.screen = if self.config.accounts.is_empty() {
            Screen::AccountForm
        } else {
            back
        };
        self.previous = Screen::Mail;
        self.dirty = true;
    }

    pub fn submit_account_form(&mut self) {
        if self.account_form.testing {
            return;
        }
        self.account_form.error = None;
        let (config, secret) = match self.account_form.to_account() {
            Ok(v) => v,
            Err(err) => {
                self.account_form.error = Some(format!("{err:#}"));
                return;
            }
        };
        if self
            .config
            .accounts
            .iter()
            .any(|a| a.email.eq_ignore_ascii_case(&config.email))
        {
            self.account_form.error = Some(format!("{} is already added", config.email));
            return;
        }
        match secret {
            FormSecret::Password(password) => {
                let provider = (self.factory)(&config, Credential::Password(password.clone()));
                self.account_form.testing = true;
                self.test_connection(PendingAccount {
                    config,
                    secret: PendingSecret::Password(password),
                    provider,
                });
            }
            FormSecret::OAuth { client_secret } => {
                let AuthMethod::Oauth2(settings) = &config.auth else {
                    return;
                };
                let mut app = OAuthApp::new(settings, client_secret.clone());
                if let Some(endpoints) = &self.oauth_endpoints {
                    app.endpoints = endpoints.clone();
                }
                self.account_form.testing = true;
                self.pending_oauth = Some((config, client_secret));
                self.start_sign_in(None, app);
            }
        }
    }

    fn test_connection(&mut self, pending: PendingAccount) {
        let test = pending.provider.clone();
        self.pending_account = Some(pending);
        self.spawn(async move {
            super::TaskResult::Tested {
                result: test.check().await,
            }
        });
    }

    /// Open the browser sign-in and show the progress dialog.
    pub(super) fn start_sign_in(&mut self, account: Option<String>, app: OAuthApp) {
        if let Some(handle) = self.sign_in_task.take() {
            handle.abort();
            self.busy = self.busy.saturating_sub(1);
        }
        self.dialog = Some(Dialog::SignIn {
            account: account.clone(),
            provider: app.provider,
            url: None,
        });
        let tx = self.tx.clone();
        let browser = self.browser.clone();
        let handle = self.spawn(async move {
            let result = oauth::authorize(&app, |url| {
                browser(url);
                // A closed channel only means the application is exiting.
                let _ = tx.send(super::Event::Task(Box::new(super::TaskResult::SignInUrl {
                    url: url.to_string(),
                })));
            })
            .await;
            super::TaskResult::SignedIn { account, result }
        });
        self.sign_in_task = Some(handle);
        self.dirty = true;
    }

    /// Start (or restart) browser sign-in for an existing account.
    pub fn begin_sign_in(&mut self, account: &str) {
        match self.oauth_app(account) {
            Some(app) => self.start_sign_in(Some(account.to_string()), app),
            None => self.say(
                "This account uses a password, not browser sign-in",
                Tone::Warning,
            ),
        }
    }

    pub fn sign_in_running(&self) -> bool {
        self.sign_in_task.is_some()
    }

    /// Abandon a running sign-in. Nothing has been stored at this point.
    pub fn cancel_sign_in(&mut self) {
        if let Some(handle) = self.sign_in_task.take() {
            handle.abort();
            self.busy = self.busy.saturating_sub(1);
        }
        self.pending_oauth = None;
        self.account_form.testing = false;
        if matches!(self.dialog, Some(Dialog::SignIn { .. })) {
            self.dialog = None;
        }
        self.say("Sign-in cancelled", Tone::Info);
    }

    pub(super) fn finish_sign_in(
        &mut self,
        account: Option<String>,
        result: Result<TokenSet, ProviderError>,
    ) {
        self.sign_in_task = None;
        if matches!(self.dialog, Some(Dialog::SignIn { .. })) {
            self.dialog = None;
        }
        let tokens = match result {
            Ok(tokens) => tokens,
            Err(err) => {
                self.pending_oauth = None;
                self.account_form.testing = false;
                if account.is_none() {
                    self.account_form.error = Some(err.message.clone());
                }
                self.say(err.message, Tone::Error);
                return;
            }
        };
        match account {
            Some(id) => {
                let persistence = oauth::save_tokens(self.credentials.as_ref(), &id, &tokens);
                self.forget_provider(&id);
                self.account_errors.remove(&id);
                self.failures.remove(&id);
                self.last_sync.clear();
                self.sync_current(true);
                if persistence == Persistence::SessionOnly {
                    self.say("Signed in. No system keyring available: the sign-in is kept for this session only.", Tone::Warning);
                } else {
                    self.say("Signed in", Tone::Success);
                }
            }
            None => {
                let Some((config, client_secret)) = self.pending_oauth.take() else {
                    return;
                };
                let AuthMethod::Oauth2(settings) = &config.auth else {
                    return;
                };
                let mut app = OAuthApp::new(settings, client_secret.clone());
                if let Some(endpoints) = &self.oauth_endpoints {
                    app.endpoints = endpoints.clone();
                }
                let manager = Arc::new(TokenManager::new(
                    &config.id,
                    app,
                    self.credentials.clone(),
                    tokens.clone(),
                ));
                let provider = (self.factory)(&config, Credential::OAuth(manager));
                self.test_connection(PendingAccount {
                    config,
                    secret: PendingSecret::OAuth {
                        tokens,
                        client_secret,
                    },
                    provider,
                });
            }
        }
    }

    pub(super) fn finish_account_test(&mut self, result: Result<(), ProviderError>) {
        self.account_form.testing = false;
        let Some(pending) = self.pending_account.take() else {
            return;
        };
        if let Err(err) = result {
            self.account_form.error = Some(format!("Connection test failed. {}", err.summary()));
            return;
        }
        let id = pending.config.id.clone();
        if let Err(err) = self.config.add_account(pending.config) {
            self.account_form.error = Some(format!("{err:#}"));
            return;
        }
        let (persistence, what) = match pending.secret {
            PendingSecret::Password(password) => (self.credentials.set(&id, &password), "password"),
            PendingSecret::OAuth {
                tokens,
                client_secret,
            } => {
                if let Some(secret) = client_secret {
                    self.credentials.set(&oauth::secret_key(&id), &secret);
                }
                (
                    oauth::save_tokens(self.credentials.as_ref(), &id, &tokens),
                    "sign-in",
                )
            }
        };
        self.providers.insert(id.clone(), pending.provider);
        self.save_config();
        self.screen = Screen::Mail;
        self.previous = Screen::Mail;
        self.reload_folders();
        self.select_inbox_of(&id);
        match persistence {
            Persistence::Keyring => self.say(format!("Account added. The {what} is saved in the system keyring."), Tone::Success),
            Persistence::SessionOnly => self.say(
                format!("Account added. No system keyring available: the {what} is kept for this session only."),
                Tone::Warning,
            ),
        }
    }

    pub fn request_remove_account(&mut self, index: usize) {
        if let Some(account) = self.config.accounts.get(index) {
            self.dialog = Some(Dialog::Confirm {
                title: "Remove account".into(),
                body: format!(
                    "Remove {} and delete its cached mail? Mail on the server is not affected.",
                    account.email
                ),
                action: ConfirmAction::RemoveAccount(account.id.clone()),
            });
        }
    }

    fn remove_account(&mut self, id: &str) {
        self.config.remove_account(id);
        self.credentials.delete(id);
        oauth::forget(self.credentials.as_ref(), id);
        self.forget_provider(id);
        if let Err(err) = self.store.remove_account(id) {
            self.say(format!("Cannot clear the cache: {err:#}"), Tone::Error);
        }
        self.folders.remove(id);
        self.save_config();
        self.accounts_sel = self
            .accounts_sel
            .min(self.config.accounts.len().saturating_sub(1));
        if self.current.as_ref().is_some_and(|c| c.0 == id) {
            self.current = None;
            self.messages.clear();
            self.reader = None;
        }
        self.reload_folders();
        match self.config.accounts.first().map(|a| a.id.clone()) {
            Some(first) if self.current.is_none() => self.select_inbox_of(&first),
            None => self.screen = Screen::AccountForm,
            _ => {}
        }
        self.say("Account removed", Tone::Success);
    }

    pub fn update_account_password(&mut self, index: usize) {
        if let Some(account) = self.config.accounts.get(index) {
            if matches!(account.auth, AuthMethod::Oauth2(_)) {
                let id = account.id.clone();
                self.begin_sign_in(&id);
                return;
            }
            self.dialog = Some(Dialog::Password {
                account: account.id.clone(),
                field: TextField::masked(),
                note: format!("New password for {}", account.email),
            });
        }
    }

    pub fn apply_settings(&mut self) {
        let mut settings = self.config.settings.clone();
        match self.settings_form.apply(&mut settings) {
            Ok(()) => {
                self.config.settings = settings;
                self.save_config();
                self.say("Settings saved", Tone::Success);
                self.close_screen();
            }
            Err(err) => self.settings_form.error = Some(format!("{err:#}")),
        }
    }
}
