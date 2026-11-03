//! Application state and behavior, independent of rendering.
//!
//! `App` owns all state. The terminal layer feeds it input and renders its
//! fields; background work reports back through `TaskResult` events.

mod composer;
mod field;
mod forms;
mod keys;
mod ops;
mod tasks;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::Event as TerminalEvent;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

pub use composer::{ComposeField, Composer};
pub use field::TextField;
pub use forms::{AccountForm, FormField, SettingsField, SettingsForm};
pub use tasks::TaskResult;

use crate::config::{AccountConfig, AppConfig, Paths};
use crate::credentials::CredentialStore;
use crate::model::{
    AccountId, Draft, Folder, FolderRole, MessageQuery, MessageSummary, ReadFilter, SortKey,
};
use crate::oauth::{Endpoints, OAuthProvider, TokenSet};
use crate::provider::{Credential, MailProvider, ProviderError};
use crate::render::{BodyMode, ParsedMessage};
use crate::store::Store;

/// Builds a provider for an account and its password.
pub type ProviderFactory =
    Arc<dyn Fn(&AccountConfig, Credential) -> Arc<dyn MailProvider> + Send + Sync>;

/// Opens a URL in the user's browser (replaced in tests).
pub type BrowserOpener = Arc<dyn Fn(&str) + Send + Sync>;

pub enum Event {
    Input(TerminalEvent),
    Tick,
    Task(Box<TaskResult>),
}

pub struct AppDeps {
    pub config: AppConfig,
    pub paths: Option<Paths>,
    pub store: Store,
    pub credentials: Arc<dyn CredentialStore>,
    pub factory: ProviderFactory,
    pub browser: BrowserOpener,
    /// Replaces the provider's authorization server (tests only).
    pub oauth_endpoints: Option<Endpoints>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Mail,
    Compose,
    Accounts,
    AccountForm,
    Settings,
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Sidebar,
    List,
    Reader,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub struct StatusLine {
    pub text: String,
    pub tone: Tone,
    since: Instant,
}

impl StatusLine {
    fn new(text: impl Into<String>, tone: Tone) -> Self {
        Self {
            text: text.into(),
            tone,
            since: Instant::now(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarKind {
    Account(AccountId),
    Folder {
        account: AccountId,
        name: String,
        role: FolderRole,
    },
}

#[derive(Clone, Debug)]
pub struct SidebarEntry {
    pub kind: SidebarKind,
    pub label: String,
    pub depth: usize,
    pub unread: u32,
}

pub enum ReaderState {
    Loading,
    Ready {
        parsed: Box<ParsedMessage>,
        raw: Arc<Vec<u8>>,
    },
    Failed(String),
}

pub struct OpenMessage {
    pub summary: MessageSummary,
    pub state: ReaderState,
    pub mode: BodyMode,
    pub show_headers: bool,
    pub scroll: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchScope {
    #[default]
    Folder,
    Account,
    All,
}

impl SearchScope {
    pub fn next(self) -> Self {
        match self {
            Self::Folder => Self::Account,
            Self::Account => Self::All,
            Self::All => Self::Folder,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Folder => "this folder",
            Self::Account => "this account",
            Self::All => "all accounts",
        }
    }
}

pub struct Search {
    pub field: TextField,
    /// The box has keyboard focus.
    pub editing: bool,
    pub scope: SearchScope,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmAction {
    Send,
    DeletePermanently(i64),
    RemoveAccount(AccountId),
    Quit,
}

pub enum Dialog {
    Confirm {
        title: String,
        body: String,
        action: ConfirmAction,
    },
    Password {
        account: AccountId,
        field: TextField,
        note: String,
    },
    SavePath {
        part: u32,
        filename: String,
        field: TextField,
    },
    MoveTo {
        folders: Vec<String>,
        selected: usize,
    },
    /// Browser sign-in. `url` is set once the sign-in is running.
    SignIn {
        account: Option<AccountId>,
        provider: OAuthProvider,
        url: Option<String>,
    },
    Attachments {
        selected: usize,
    },
    ComposeAttach {
        field: TextField,
        selected: usize,
    },
    Drafts {
        drafts: Vec<Draft>,
        selected: usize,
    },
}

pub struct App {
    pub config: AppConfig,
    pub store: Store,
    pub screen: Screen,
    pub focus: Focus,
    pub quit: bool,
    pub zoom: bool,

    pub sidebar: Vec<SidebarEntry>,
    pub sidebar_sel: usize,
    pub current: Option<(AccountId, String)>,

    pub messages: Vec<MessageSummary>,
    pub list_sel: usize,
    pub list_limit: usize,
    pub filter: ReadFilter,
    pub sort: SortKey,
    pub search: Option<Search>,
    pub reader: Option<OpenMessage>,

    pub status: StatusLine,
    pub busy: usize,
    pub spinner: usize,
    pub dialog: Option<Dialog>,
    pub compose: Option<Composer>,
    pub account_form: AccountForm,
    pub settings_form: SettingsForm,
    pub accounts_sel: usize,
    /// Screen to return to when leaving a secondary view.
    pub previous: Screen,
    /// Per-account connection problem shown in the sidebar.
    pub account_errors: HashMap<AccountId, String>,

    paths: Option<Paths>,
    credentials: Arc<dyn CredentialStore>,
    factory: ProviderFactory,
    browser: BrowserOpener,
    oauth_endpoints: Option<Endpoints>,
    sign_in_task: Option<tokio::task::AbortHandle>,
    providers: HashMap<AccountId, Arc<dyn MailProvider>>,
    tx: UnboundedSender<Event>,
    folders: HashMap<AccountId, Vec<Folder>>,
    pending_syncs: HashSet<(AccountId, String)>,
    loading_pages: HashSet<(AccountId, String)>,
    folder_pages: HashMap<(AccountId, String), usize>,
    exhausted: HashSet<(AccountId, String)>,
    last_sync: HashMap<(AccountId, String), Instant>,
    failures: HashMap<AccountId, (u32, Instant)>,
    preview_at: Option<Instant>,
    last_autosave: Instant,
    pub preview_delay: Duration,
    /// Set when state changed and the screen needs a redraw.
    pub dirty: bool,
    /// Text the terminal layer should place on the clipboard (OSC 52).
    pub clipboard_request: Option<String>,
    pending_account: Option<PendingAccount>,
    /// New OAuth account waiting for its browser sign-in to finish.
    pending_oauth: Option<(AccountConfig, Option<String>)>,
}

struct PendingAccount {
    config: AccountConfig,
    secret: PendingSecret,
    provider: Arc<dyn MailProvider>,
}

/// What to store in the credential store once the account tests successfully.
enum PendingSecret {
    Password(String),
    OAuth {
        tokens: TokenSet,
        client_secret: Option<String>,
    },
}

impl App {
    pub fn new(deps: AppDeps) -> (Self, UnboundedReceiver<Event>) {
        let (tx, rx) = unbounded_channel();
        let settings_form = SettingsForm::from_settings(&deps.config.settings);
        let app = Self {
            config: deps.config,
            store: deps.store,
            screen: Screen::Mail,
            focus: Focus::List,
            quit: false,
            zoom: false,
            sidebar: Vec::new(),
            sidebar_sel: 0,
            current: None,
            messages: Vec::new(),
            list_sel: 0,
            list_limit: 200,
            filter: ReadFilter::All,
            sort: SortKey::Date,
            search: None,
            reader: None,
            status: StatusLine::new("", Tone::Info),
            busy: 0,
            spinner: 0,
            dialog: None,
            compose: None,
            account_form: AccountForm::default(),
            settings_form,
            accounts_sel: 0,
            previous: Screen::Mail,
            account_errors: HashMap::new(),
            paths: deps.paths,
            credentials: deps.credentials,
            factory: deps.factory,
            browser: deps.browser,
            oauth_endpoints: deps.oauth_endpoints,
            sign_in_task: None,
            providers: HashMap::new(),
            tx,
            folders: HashMap::new(),
            pending_syncs: HashSet::new(),
            loading_pages: HashSet::new(),
            folder_pages: HashMap::new(),
            exhausted: HashSet::new(),
            last_sync: HashMap::new(),
            failures: HashMap::new(),
            preview_at: None,
            last_autosave: Instant::now(),
            preview_delay: Duration::from_millis(250),
            dirty: true,
            clipboard_request: None,
            pending_account: None,
            pending_oauth: None,
        };
        (app, rx)
    }

    /// Sender used by the terminal layer to deliver input events.
    pub fn sender(&self) -> UnboundedSender<Event> {
        self.tx.clone()
    }

    /// Load cached state and start the first sync (or first-run setup).
    pub fn start(&mut self) {
        if self.config.accounts.is_empty() {
            self.screen = Screen::AccountForm;
            self.say(
                "Welcome to Mail. Add an email account to get started.",
                Tone::Info,
            );
            return;
        }
        self.reload_folders();
        let first = self.config.accounts[0].id.clone();
        self.select_inbox_of(&first);
        let drafts = self.store.drafts(None).map(|d| d.len()).unwrap_or(0);
        if drafts > 0 {
            self.say(
                format!("{drafts} saved draft(s). Press D to open them."),
                Tone::Info,
            );
        }
    }

    // ----- status -----

    pub fn say(&mut self, text: impl Into<String>, tone: Tone) {
        self.status = StatusLine::new(text, tone);
        self.dirty = true;
    }

    pub fn status_visible(&self) -> bool {
        !self.status.text.is_empty()
            && (self.status.tone == Tone::Error
                || self.status.since.elapsed() < Duration::from_secs(8))
    }

    pub fn is_busy(&self) -> bool {
        self.busy > 0
    }

    // ----- accessors -----

    pub fn account(&self, id: &str) -> Option<&AccountConfig> {
        self.config.account(id)
    }

    pub fn current_account(&self) -> Option<&AccountConfig> {
        self.current
            .as_ref()
            .and_then(|(a, _)| self.config.account(a))
    }

    pub fn folders_of(&self, account: &str) -> &[Folder] {
        self.folders.get(account).map_or(&[], Vec::as_slice)
    }

    pub fn selected_message(&self) -> Option<&MessageSummary> {
        self.messages.get(self.list_sel)
    }

    pub fn current_folder_role(&self) -> Option<FolderRole> {
        let (account, name) = self.current.as_ref()?;
        self.folders_of(account)
            .iter()
            .find(|f| &f.name == name)
            .map(|f| f.role)
    }

    pub fn current_title(&self) -> String {
        match &self.current {
            Some((account, name)) => {
                let label = self
                    .folders_of(account)
                    .iter()
                    .find(|f| &f.name == name)
                    .map_or_else(|| name.clone(), Folder::display_name);
                if self.config.accounts.len() > 1 {
                    format!(
                        "{label} · {account_label}",
                        account_label = self.account(account).map_or("", AccountConfig::label)
                    )
                } else {
                    label
                }
            }
            None => "Mail".to_string(),
        }
    }

    pub fn pending_sync(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|c| self.pending_syncs.contains(c))
    }

    // ----- sidebar and list data -----

    pub fn reload_folders(&mut self) {
        for account in &self.config.accounts {
            if let Ok(folders) = self.store.folders(&account.id) {
                self.folders.insert(account.id.clone(), folders);
            }
        }
        self.rebuild_sidebar();
    }

    fn rebuild_sidebar(&mut self) {
        let selected = self.sidebar.get(self.sidebar_sel).map(|e| e.kind.clone());
        let mut entries = Vec::new();
        for account in &self.config.accounts {
            let folders = self.folders_of(&account.id);
            entries.push(SidebarEntry {
                kind: SidebarKind::Account(account.id.clone()),
                label: account.email.clone(),
                depth: 0,
                unread: folders
                    .iter()
                    .filter(|f| f.role == FolderRole::Inbox)
                    .map(|f| f.unread)
                    .sum(),
            });
            for folder in folders {
                let (label, depth) = match folder.role.label() {
                    Some(label) => (label.to_string(), 0),
                    None => folder_label(&folder.name),
                };
                entries.push(SidebarEntry {
                    kind: SidebarKind::Folder {
                        account: account.id.clone(),
                        name: folder.name.clone(),
                        role: folder.role,
                    },
                    label,
                    depth,
                    unread: folder.unread,
                });
            }
        }
        self.sidebar = entries;
        self.sidebar_sel = selected
            .and_then(|k| self.sidebar.iter().position(|e| e.kind == k))
            .or_else(|| {
                let (a, n) = self.current.as_ref()?;
                self.sidebar.iter().position(|e| {
                    matches!(&e.kind, SidebarKind::Folder { account, name, .. } if account == a && name == n)
                })
            })
            .unwrap_or(0)
            .min(self.sidebar.len().saturating_sub(1));
        self.dirty = true;
    }

    pub fn query(&self) -> MessageQuery {
        let text = self
            .search
            .as_ref()
            .map(|s| s.field.text().trim().to_string())
            .filter(|t| !t.is_empty());
        let scope = self
            .search
            .as_ref()
            .map_or(SearchScope::Folder, |s| s.scope);
        let (account, folder) = match (&self.current, text.is_some(), scope) {
            (_, true, SearchScope::All) | (None, ..) => (None, None),
            (Some((a, _)), true, SearchScope::Account) => (Some(a.clone()), None),
            (Some((a, f)), ..) => (Some(a.clone()), Some(f.clone())),
        };
        MessageQuery {
            account,
            folder,
            filter: self.filter,
            sort: self.sort,
            text,
            limit: self.list_limit,
            offset: 0,
        }
    }

    /// Reload the message list from the cache, keeping the selection on the
    /// same message when it is still present.
    pub fn refresh_list(&mut self) {
        let selected = self.selected_message().map(|m| m.id);
        match self.store.list_messages(&self.query()) {
            Ok(messages) => {
                self.messages = messages;
                self.list_sel = selected
                    .and_then(|id| self.messages.iter().position(|m| m.id == id))
                    .unwrap_or_else(|| self.list_sel.min(self.messages.len().saturating_sub(1)));
            }
            Err(err) => self.say(format!("Cannot read the local cache: {err:#}"), Tone::Error),
        }
        self.reload_folders();
        self.dirty = true;
    }

    // ----- navigation -----

    pub fn select_inbox_of(&mut self, account: &str) {
        let inbox = self
            .folders_of(account)
            .iter()
            .find(|f| f.role == FolderRole::Inbox)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| "INBOX".to_string());
        self.select_folder(account, &inbox);
    }

    pub fn select_folder(&mut self, account: &str, folder: &str) {
        self.current = Some((account.to_string(), folder.to_string()));
        self.list_limit = 200;
        self.list_sel = 0;
        self.reader = None;
        self.zoom = false;
        self.search = None;
        self.refresh_list();
        if let Some(i) = self.sidebar.iter().position(|e| {
            matches!(&e.kind, SidebarKind::Folder { account: a, name, .. } if a == account && name == folder)
        }) {
            self.sidebar_sel = i;
        }
        self.focus = Focus::List;
        self.sync_current(true);
        self.schedule_preview();
    }

    pub fn activate_sidebar(&mut self, index: usize) {
        let Some(entry) = self.sidebar.get(index).cloned() else {
            return;
        };
        self.sidebar_sel = index;
        match entry.kind {
            SidebarKind::Account(id) => self.select_inbox_of(&id),
            SidebarKind::Folder { account, name, .. } => self.select_folder(&account, &name),
        }
    }

    pub fn move_sidebar(&mut self, delta: isize) {
        if self.sidebar.is_empty() {
            return;
        }
        let max = self.sidebar.len() as isize - 1;
        self.sidebar_sel = (self.sidebar_sel as isize + delta).clamp(0, max) as usize;
        self.dirty = true;
    }

    pub fn select_message(&mut self, index: usize) {
        if self.messages.is_empty() {
            return;
        }
        let index = index.min(self.messages.len() - 1);
        if index != self.list_sel {
            self.list_sel = index;
            self.schedule_preview();
        }
        self.dirty = true;
        self.maybe_load_more();
    }

    pub fn move_list(&mut self, delta: isize) {
        let target =
            (self.list_sel as isize + delta).clamp(0, self.messages.len().max(1) as isize - 1);
        self.select_message(target as usize);
    }

    fn schedule_preview(&mut self) {
        self.preview_at = Some(Instant::now() + self.preview_delay);
    }

    /// Fetch more headers when the user nears the end of the loaded list.
    fn maybe_load_more(&mut self) {
        if self.messages.len().saturating_sub(self.list_sel) > 25 {
            return;
        }
        if self.messages.len() >= self.list_limit {
            self.list_limit += 200;
            self.refresh_list();
            return;
        }
        if self.search.as_ref().is_some_and(|s| !s.field.is_empty()) {
            return;
        }
        self.load_older();
    }

    pub fn open_in_zoom(&mut self) {
        if self.selected_message().is_some() {
            self.open_selected();
            self.zoom = true;
            self.focus = Focus::Reader;
        }
    }

    pub fn toggle_body_mode(&mut self) {
        if let Some(reader) = &mut self.reader
            && let ReaderState::Ready { parsed, .. } = &reader.state
        {
            if !parsed.has_both_bodies() {
                let note = "This message has only one text version";
                self.say(note, Tone::Info);
                return;
            }
            let (_, current) = parsed.body(reader.mode);
            reader.mode = if current == BodyMode::Plain {
                BodyMode::Html
            } else {
                BodyMode::Plain
            };
            reader.scroll = 0;
            self.dirty = true;
        }
    }

    pub fn scroll_reader(&mut self, delta: isize) {
        if let Some(reader) = &mut self.reader {
            reader.scroll = (reader.scroll as isize + delta).max(0) as usize;
            self.dirty = true;
        }
    }

    // ----- periodic work -----

    pub fn on_tick(&mut self) {
        if self.is_busy() {
            self.spinner = self.spinner.wrapping_add(1);
            self.dirty = true;
        }
        if self.status.tone != Tone::Error
            && !self.status.text.is_empty()
            && self.status.since.elapsed() > Duration::from_secs(8)
        {
            self.status.text.clear();
            self.dirty = true;
        }
        if let Some(at) = self.preview_at
            && Instant::now() >= at
        {
            self.preview_at = None;
            if self.screen == Screen::Mail && self.dialog.is_none() {
                self.preview_selected();
            }
        }
        if self.screen == Screen::Compose && self.last_autosave.elapsed() > Duration::from_secs(5) {
            self.last_autosave = Instant::now();
            self.autosave_draft();
        }
        self.maybe_background_sync();
    }

    fn maybe_background_sync(&mut self) {
        let interval = self.config.settings.sync_interval_secs;
        if interval == 0 || self.screen == Screen::AccountForm {
            return;
        }
        let interval = Duration::from_secs(interval);
        let mut targets: Vec<(AccountId, String)> = Vec::new();
        if let Some(current) = &self.current {
            targets.push(current.clone());
        }
        for account in &self.config.accounts {
            if let Some(inbox) = self
                .folders_of(&account.id)
                .iter()
                .find(|f| f.role == FolderRole::Inbox)
            {
                let key = (account.id.clone(), inbox.name.clone());
                if !targets.contains(&key) {
                    targets.push(key);
                }
            }
        }
        for key in targets {
            let due = self
                .last_sync
                .get(&key)
                .is_none_or(|t| t.elapsed() >= interval);
            let backoff = self
                .failures
                .get(&key.0)
                .is_some_and(|(_, until)| Instant::now() < *until);
            if due
                && !backoff
                && !self.pending_syncs.contains(&key)
                && self.providers.contains_key(&key.0)
            {
                self.sync_folder_in_background(&key.0, &key.1, false);
            }
        }
    }

    pub fn config_path(&self) -> Option<PathBuf> {
        self.paths.as_ref().map(|p| p.config_file.clone())
    }

    /// Persist the configuration. Failures are surfaced, never ignored.
    pub fn save_config(&mut self) {
        let Some(paths) = &self.paths else { return };
        if let Err(err) = self.config.save(&paths.config_file) {
            self.say(format!("Cannot save settings: {err:#}"), Tone::Error);
        }
    }

    pub fn record_failure(&mut self, account: &str, error: &ProviderError) {
        let (count, _) = self
            .failures
            .get(account)
            .copied()
            .unwrap_or((0, Instant::now()));
        let count = count + 1;
        let delay = Duration::from_secs((30u64 << count.min(5)).min(600));
        self.failures
            .insert(account.to_string(), (count, Instant::now() + delay));
        self.account_errors
            .insert(account.to_string(), error.summary());
    }

    pub fn record_success(&mut self, account: &str) {
        self.failures.remove(account);
        self.account_errors.remove(account);
    }
}

/// Short label and nesting depth for a hierarchical folder name.
fn folder_label(name: &str) -> (String, usize) {
    let parts: Vec<&str> = name.split(['/', '.']).filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        [] => (name.to_string(), 0),
        [only] => ((*only).to_string(), 0),
        [.., leaf] => ((*leaf).to_string(), (parts.len() - 1).min(3)),
    }
}

#[cfg(test)]
mod tests;
