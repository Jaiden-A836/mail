//! Background tasks and the handling of their results.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use super::{App, Dialog, Event, Focus, OpenMessage, ReaderState, Screen, Tone};
use crate::attachments;
use crate::model::{AccountId, Flags, FolderRole, MessageSummary};
use crate::provider::{ErrorKind, FlagKind, MailProvider, ProviderError};
use crate::render::{self, BodyMode, ParsedMessage};
use crate::sync::{self, SendOutcome, SyncReport};

pub enum TaskResult {
    Synced {
        account: AccountId,
        folder: String,
        manual: bool,
        result: Result<SyncReport, ProviderError>,
    },
    Page {
        account: AccountId,
        folder: String,
        result: Result<usize, ProviderError>,
    },
    Body {
        id: i64,
        result: Result<(Arc<Vec<u8>>, Box<ParsedMessage>), ProviderError>,
    },
    Flag {
        id: i64,
        label: &'static str,
        quiet: bool,
        result: Result<Flags, ProviderError>,
    },
    Moved {
        verb: &'static str,
        result: Result<(), ProviderError>,
    },
    Sent {
        draft_id: i64,
        result: Result<SendOutcome, ProviderError>,
    },
    Tested {
        result: Result<(), ProviderError>,
    },
    Attachment {
        opened: bool,
        result: Result<PathBuf, String>,
    },
}

impl App {
    pub(super) fn spawn<F>(&mut self, future: F)
    where
        F: Future<Output = TaskResult> + Send + 'static,
    {
        self.busy += 1;
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = future.await;
            // The receiver is gone only when the application is shutting down.
            let _ = tx.send(Event::Task(Box::new(result)));
        });
    }

    /// Get (or create) the provider for an account. Prompts for the password
    /// when none is stored.
    pub(super) fn provider(&mut self, account: &str) -> Option<Arc<dyn MailProvider>> {
        if let Some(provider) = self.providers.get(account) {
            return Some(provider.clone());
        }
        let config = self.config.account(account)?.clone();
        match self.credentials.get(account) {
            Some(password) => {
                let provider = (self.factory)(&config, password);
                self.providers.insert(account.to_string(), provider.clone());
                Some(provider)
            }
            None => {
                self.dialog = Some(Dialog::Password {
                    account: account.to_string(),
                    field: super::TextField::masked(),
                    note: format!("Enter the password for {}", config.email),
                });
                self.dirty = true;
                None
            }
        }
    }

    /// Replace the cached provider (after a password change).
    pub(super) fn forget_provider(&mut self, account: &str) {
        self.providers.remove(account);
    }

    pub fn sync_current(&mut self, manual: bool) {
        if let Some((account, folder)) = self.current.clone() {
            self.start_sync(&account, &folder, manual);
        }
    }

    pub(super) fn sync_folder_in_background(&mut self, account: &str, folder: &str, manual: bool) {
        self.start_sync(account, folder, manual);
    }

    fn start_sync(&mut self, account: &str, folder: &str, manual: bool) {
        let key = (account.to_string(), folder.to_string());
        if self.pending_syncs.contains(&key) {
            return;
        }
        let Some(provider) = self.provider(account) else {
            return;
        };
        self.pending_syncs.insert(key.clone());
        self.last_sync.insert(key, std::time::Instant::now());
        let store = self.store.clone();
        let page_size = self.config.settings.page_size;
        let refresh_folders = manual || self.folders_of(account).is_empty();
        let (account, folder) = (account.to_string(), folder.to_string());
        if manual
            || self
                .current
                .as_ref()
                .is_some_and(|c| c.0 == account && c.1 == folder)
        {
            self.dirty = true;
        }
        self.spawn(async move {
            if refresh_folders
                && let Err(err) = sync::sync_folders(&store, &account, provider.as_ref()).await
            {
                return TaskResult::Synced {
                    account,
                    folder,
                    manual,
                    result: Err(err),
                };
            }
            let result =
                sync::sync_folder(&store, &account, &folder, provider.as_ref(), page_size).await;
            TaskResult::Synced {
                account,
                folder,
                manual,
                result,
            }
        });
    }

    /// Fetch the next older page of headers for the current folder.
    pub(super) fn load_older(&mut self) {
        let Some((account, folder)) = self.current.clone() else {
            return;
        };
        let key = (account.clone(), folder.clone());
        if self.exhausted.contains(&key) || self.loading_pages.contains(&key) {
            return;
        }
        let Some(provider) = self.providers.get(&account).cloned() else {
            return;
        };
        let page = *self.folder_pages.get(&key).unwrap_or(&1);
        self.loading_pages.insert(key);
        let store = self.store.clone();
        let page_size = self.config.settings.page_size;
        self.spawn(async move {
            let result = sync::load_page(
                &store,
                &account,
                &folder,
                provider.as_ref(),
                page,
                page_size,
            )
            .await;
            TaskResult::Page {
                account,
                folder,
                result,
            }
        });
    }

    /// Show the selected message in the reading pane.
    pub(super) fn preview_selected(&mut self) {
        let Some(message) = self.selected_message().cloned() else {
            self.reader = None;
            return;
        };
        if self
            .reader
            .as_ref()
            .is_some_and(|r| r.summary.id == message.id)
        {
            return;
        }
        self.open_message(message);
    }

    pub fn open_selected(&mut self) {
        if let Some(message) = self.selected_message().cloned() {
            if self
                .reader
                .as_ref()
                .is_some_and(|r| r.summary.id == message.id)
            {
                return;
            }
            self.open_message(message);
        }
    }

    fn open_message(&mut self, message: MessageSummary) {
        let Some(provider) = self.provider(&message.account) else {
            self.reader = None;
            return;
        };
        let store = self.store.clone();
        let id = message.id;
        let fetch = message.clone();
        self.reader = Some(OpenMessage {
            summary: message,
            state: ReaderState::Loading,
            mode: BodyMode::Auto,
            show_headers: false,
            scroll: 0,
        });
        self.dirty = true;
        self.spawn(async move {
            let result = async {
                let raw = sync::fetch_body(&store, provider.as_ref(), &fetch).await?;
                let parsed = tokio::task::spawn_blocking({
                    let raw = raw.clone();
                    move || render::parse(&raw)
                })
                .await
                .map_err(|e| {
                    ProviderError::new(ErrorKind::Rejected, format!("parser failed: {e}"))
                })?;
                Ok((Arc::new(raw), Box::new(parsed)))
            }
            .await;
            TaskResult::Body { id, result }
        });
    }

    pub(super) fn spawn_flag(
        &mut self,
        message: &MessageSummary,
        kind: FlagKind,
        value: bool,
        label: &'static str,
        quiet: bool,
    ) {
        let Some(provider) = self.provider(&message.account) else {
            return;
        };
        let store = self.store.clone();
        let message = message.clone();
        self.spawn(async move {
            let result = sync::set_flag(&store, provider.as_ref(), &message, kind, value).await;
            TaskResult::Flag {
                id: message.id,
                label,
                quiet,
                result,
            }
        });
    }

    pub(super) fn spawn_move(
        &mut self,
        message: MessageSummary,
        destination: String,
        verb: &'static str,
    ) {
        let Some(provider) = self.provider(&message.account) else {
            return;
        };
        let store = self.store.clone();
        self.spawn(async move {
            let result =
                sync::move_message(&store, provider.as_ref(), &message, &destination).await;
            TaskResult::Moved { verb, result }
        });
    }

    pub(super) fn spawn_delete(&mut self, message: MessageSummary) {
        let Some(provider) = self.provider(&message.account) else {
            return;
        };
        let store = self.store.clone();
        let folders = self.folders_of(&message.account).to_vec();
        self.spawn(async move {
            let in_trash = folders
                .iter()
                .any(|f| f.name == message.folder && f.role == FolderRole::Trash);
            let result = sync::delete_message(&store, provider.as_ref(), &message, &folders).await;
            TaskResult::Moved {
                verb: if in_trash {
                    "Deleted permanently"
                } else {
                    "Moved to Trash"
                },
                result,
            }
        });
    }

    /// Handle an authentication failure: forget the provider and ask for a
    /// new password so the user can recover without restarting.
    fn handle_auth_failure(&mut self, account: &str, error: &ProviderError) {
        self.forget_provider(account);
        let email = self
            .account(account)
            .map_or(account.to_string(), |a| a.email.clone());
        if self.dialog.is_none() {
            self.dialog = Some(Dialog::Password {
                account: account.to_string(),
                field: super::TextField::masked(),
                note: format!("{} Enter the password for {email} again.", error.summary()),
            });
        }
    }

    fn report_error(&mut self, account: Option<&str>, error: &ProviderError, context: &str) {
        if let Some(account) = account {
            match error.kind {
                ErrorKind::Auth => {
                    self.record_failure(account, error);
                    self.handle_auth_failure(account, error);
                }
                ErrorKind::Network | ErrorKind::Tls => self.record_failure(account, error),
                ErrorKind::Rejected => {}
            }
        }
        let text = if error.is_transient() {
            format!(
                "{context}: {} (showing cached mail; will retry)",
                error.summary()
            )
        } else {
            format!("{context}: {}", error.summary())
        };
        self.say(text, Tone::Error);
    }

    pub fn handle_task(&mut self, result: TaskResult) {
        self.busy = self.busy.saturating_sub(1);
        self.dirty = true;
        match result {
            TaskResult::Synced {
                account,
                folder,
                manual,
                result,
            } => {
                self.pending_syncs
                    .remove(&(account.clone(), folder.clone()));
                match result {
                    Ok(report) => {
                        self.record_success(&account);
                        self.folder_pages
                            .entry((account.clone(), folder.clone()))
                            .or_insert(1);
                        self.reload_folders();
                        if self
                            .current
                            .as_ref()
                            .is_some_and(|c| c.0 == account && c.1 == folder)
                        {
                            self.refresh_list();
                            if self.reader.is_none() {
                                self.schedule_preview();
                            }
                        }
                        if manual {
                            let text = if report.new > 0 {
                                format!("{} new message(s)", report.new)
                            } else {
                                "Up to date".to_string()
                            };
                            self.say(text, Tone::Success);
                        }
                    }
                    Err(err) => self.report_error(Some(&account), &err, "Sync failed"),
                }
            }
            TaskResult::Page {
                account,
                folder,
                result,
            } => {
                let key = (account.clone(), folder.clone());
                self.loading_pages.remove(&key);
                match result {
                    Ok(0) => {
                        self.exhausted.insert(key);
                    }
                    Ok(_) => {
                        *self.folder_pages.entry(key).or_insert(1) += 1;
                        self.list_limit += 200;
                        self.refresh_list();
                    }
                    Err(err) => {
                        self.report_error(Some(&account), &err, "Cannot load older messages")
                    }
                }
            }
            TaskResult::Body { id, result } => {
                let Some(reader) = self.reader.as_mut().filter(|r| r.summary.id == id) else {
                    return;
                };
                match result {
                    Ok((raw, parsed)) => {
                        let unread = !reader.summary.flags.seen;
                        reader.state = ReaderState::Ready { parsed, raw };
                        let summary = reader.summary.clone();
                        if unread {
                            self.spawn_flag(&summary, FlagKind::Seen, true, "Marked as read", true);
                        }
                    }
                    Err(err) => {
                        let account = reader.summary.account.clone();
                        reader.state = ReaderState::Failed(err.summary());
                        self.report_error(Some(&account), &err, "Cannot load message");
                    }
                }
            }
            TaskResult::Flag {
                id,
                label,
                quiet,
                result,
            } => match result {
                Ok(flags) => {
                    if let Some(reader) = self.reader.as_mut().filter(|r| r.summary.id == id) {
                        reader.summary.flags = flags;
                    }
                    self.refresh_list();
                    if !quiet {
                        self.say(label, Tone::Success);
                    }
                }
                Err(err) => {
                    let account = self
                        .messages
                        .iter()
                        .find(|m| m.id == id)
                        .map(|m| m.account.clone());
                    self.report_error(account.as_deref(), &err, "Change not applied");
                }
            },
            TaskResult::Moved { verb, result } => match result {
                Ok(()) => {
                    self.reader = None;
                    self.refresh_list();
                    self.schedule_preview();
                    self.say(verb, Tone::Success);
                }
                Err(err) => {
                    let account = self.current.as_ref().map(|c| c.0.clone());
                    self.report_error(account.as_deref(), &err, "Operation failed");
                }
            },
            TaskResult::Sent { draft_id, result } => self.finish_send(draft_id, result),
            TaskResult::Tested { result } => self.finish_account_test(result),
            TaskResult::Attachment { opened, result } => match result {
                Ok(path) if opened => self.say(format!("Opened {}", path.display()), Tone::Success),
                Ok(path) => self.say(format!("Saved to {}", path.display()), Tone::Success),
                Err(err) => self.say(err, Tone::Error),
            },
        }
    }

    pub(super) fn save_attachment_task(&mut self, part: u32, target: PathBuf, filename: String) {
        let Some(raw) = self.reader_raw() else { return };
        self.spawn(async move {
            let result = tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
                let data = render::attachment_data(&raw, part)?;
                let (dir, name) =
                    if target.is_dir() || target.to_string_lossy().ends_with(['/', '\\']) {
                        (target, filename)
                    } else {
                        let name = target
                            .file_name()
                            .map_or(filename, |n| n.to_string_lossy().into_owned());
                        (target.parent().map(PathBuf::from).unwrap_or_default(), name)
                    };
                attachments::save_unique(&dir, &name, &data).map_err(|e| format!("{e:#}"))
            })
            .await
            .unwrap_or_else(|e| Err(format!("save failed: {e}")));
            TaskResult::Attachment {
                opened: false,
                result,
            }
        });
    }

    pub(super) fn open_attachment_task(&mut self, part: u32, filename: String) {
        let Some(raw) = self.reader_raw() else { return };
        self.spawn(async move {
            let result = tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
                if attachments::is_executable_type(&filename) {
                    return Err(format!(
                        "'{filename}' is an executable type; save it instead of opening"
                    ));
                }
                let data = render::attachment_data(&raw, part)?;
                let dir = std::env::temp_dir().join(format!("mail-open-{}", std::process::id()));
                let path = attachments::save_unique(&dir, &filename, &data)
                    .map_err(|e| format!("{e:#}"))?;
                attachments::open_external(&path).map_err(|e| format!("{e:#}"))?;
                Ok(path)
            })
            .await
            .unwrap_or_else(|e| Err(format!("open failed: {e}")));
            TaskResult::Attachment {
                opened: true,
                result,
            }
        });
    }

    fn reader_raw(&self) -> Option<Arc<Vec<u8>>> {
        match &self.reader.as_ref()?.state {
            ReaderState::Ready { raw, .. } => Some(raw.clone()),
            _ => None,
        }
    }

    /// Switch to the mail view and focus the reading pane.
    pub fn focus_reader(&mut self) {
        self.screen = Screen::Mail;
        self.focus = Focus::Reader;
    }
}
