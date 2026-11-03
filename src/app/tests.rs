use std::sync::Arc;
use std::time::Duration;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::config::{AccountConfig, AppConfig, Security, ServerConfig};
use crate::credentials::{CredentialStore, MemoryCredentials};
use crate::model::{Contact, Flags};
use crate::oauth::testing::{callback, token_server};
use crate::oauth::{Endpoints, OAuthProvider, OAuthSettings};
use crate::provider::mock::MockProvider;
use crate::provider::{ErrorKind, RemoteHeader};
use crate::tui::theme::{ColorMode, Theme};
use crate::tui::{self, Ui};

const ID: &str = "me_example_com";

fn account() -> AccountConfig {
    let server = |host: &str| ServerConfig {
        host: host.into(),
        port: 993,
        security: Security::Tls,
        username: "me@example.com".into(),
    };
    AccountConfig {
        id: ID.into(),
        email: "me@example.com".into(),
        display_name: Some("Me".into()),
        imap: server("imap.example.com"),
        smtp: server("smtp.example.com"),
        auth: crate::config::AuthMethod::Password,
        signature: None,
        save_sent_copy: true,
    }
}

fn header(subject: &str, date: i64, seen: bool) -> RemoteHeader {
    RemoteHeader {
        message_id: format!("<{subject}@x>"),
        from: Contact {
            name: Some("Ann".into()),
            address: "ann@x.org".into(),
        },
        to: "me@example.com".into(),
        subject: subject.into(),
        date,
        flags: Flags {
            seen,
            ..Flags::default()
        },
        ..Default::default()
    }
}

struct Harness {
    app: App,
    rx: UnboundedReceiver<Event>,
    mock: Arc<MockProvider>,
    credentials: Arc<MemoryCredentials>,
}

fn harness(with_account: bool) -> Harness {
    let mut setup = Setup::default();
    if with_account {
        setup.account = Some(account());
        setup.password = true;
    }
    harness_with(setup)
}

struct Setup {
    account: Option<AccountConfig>,
    password: bool,
    tokens: Option<crate::oauth::TokenSet>,
    browser: BrowserOpener,
    endpoints: Option<crate::oauth::Endpoints>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            account: None,
            password: false,
            tokens: None,
            browser: Arc::new(|_| {}),
            endpoints: None,
        }
    }
}

fn harness_with(setup: Setup) -> Harness {
    let mock = Arc::new(MockProvider::new());
    for (name, role) in [
        ("INBOX", FolderRole::Inbox),
        ("Trash", FolderRole::Trash),
        ("Archive", FolderRole::Archive),
        ("Sent", FolderRole::Sent),
    ] {
        mock.add_folder(name, role, 1);
    }
    let raw = b"From: Ann <ann@x.org>\r\nTo: me@example.com\r\nSubject: Hello\r\nMessage-ID: <hello@x>\r\n\r\nFirst line\r\nsecond line\r\n";
    mock.add_message("INBOX", header("Hello", 200, false), raw);
    mock.add_message("INBOX", header("Older", 100, true), raw);

    let credentials = Arc::new(MemoryCredentials::default());
    if setup.password {
        credentials.set(ID, "secret");
    }
    if let Some(tokens) = &setup.tokens {
        crate::oauth::save_tokens(credentials.as_ref(), ID, tokens);
    }
    let provider: Arc<dyn MailProvider> = mock.clone();
    let factory: ProviderFactory = Arc::new(move |_, _| provider.clone());
    let config = AppConfig {
        accounts: setup.account.into_iter().collect(),
        ..Default::default()
    };
    let creds: Arc<dyn CredentialStore> = credentials.clone();
    let (mut app, rx) = App::new(AppDeps {
        config,
        paths: None,
        store: Store::open_in_memory().unwrap(),
        credentials: creds,
        factory,
        browser: setup.browser,
        oauth_endpoints: setup.endpoints,
    });
    app.preview_delay = Duration::ZERO;
    Harness {
        app,
        rx,
        mock,
        credentials,
    }
}

impl Harness {
    async fn pump(&mut self) {
        while self.app.is_busy() {
            let event = tokio::time::timeout(Duration::from_secs(5), self.rx.recv())
                .await
                .expect("task result in time")
                .expect("channel open");
            if let Event::Task(result) = event {
                self.app.handle_task(*result);
            }
        }
    }

    fn press(&mut self, code: KeyCode) {
        self.app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn ctrl(&mut self, c: char) {
        self.app
            .on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.press(KeyCode::Char(c));
        }
    }

    async fn started(with_account: bool) -> Self {
        let mut h = harness(with_account);
        h.app.start();
        h.pump().await;
        h
    }

    /// Select the first message and wait for it to be displayed.
    async fn open_first(&mut self) {
        self.app.select_message(0);
        self.app.on_tick();
        self.pump().await;
    }
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let mut ui = Ui::new(Theme::new(ColorMode::TrueColor, true));
    terminal
        .draw(|frame| tui::draw(frame, app, &mut ui))
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol().to_string())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn first_run_shows_account_setup() {
    let mut h = harness(false);
    h.app.start();
    assert_eq!(h.app.screen, Screen::AccountForm);
    assert!(render(&mut h.app, 100, 30).contains("add your first account"));
}

#[tokio::test]
async fn startup_syncs_and_lists_messages() {
    let mut h = Harness::started(true).await;
    assert_eq!(h.app.messages.len(), 2);
    assert_eq!(h.app.messages[0].subject, "Hello");
    let inbox = h.app.sidebar.iter().find(|e| e.label == "Inbox").unwrap();
    assert_eq!(inbox.unread, 1);
    let screen = render(&mut h.app, 120, 30);
    assert!(screen.contains("Hello") && screen.contains("Inbox") && screen.contains("Folders"));
}

#[tokio::test]
async fn opening_a_message_marks_it_read_on_the_server() {
    let mut h = Harness::started(true).await;
    h.open_first().await;
    assert!(matches!(
        h.app.reader.as_ref().unwrap().state,
        ReaderState::Ready { .. }
    ));
    assert!(
        h.mock
            .messages("INBOX")
            .iter()
            .any(|m| m.header.subject == "Hello" && m.header.flags.seen)
    );
    assert!(h.app.messages[0].flags.seen);
    let screen = render(&mut h.app, 120, 30);
    assert!(screen.contains("First line"));
}

#[tokio::test]
async fn star_toggles_on_server_and_failure_reports_error() {
    let mut h = Harness::started(true).await;
    h.press(KeyCode::Char('s'));
    h.pump().await;
    assert!(h.app.messages[0].flags.flagged);

    h.mock
        .fail_next(ProviderError::new(ErrorKind::Network, "connection reset"));
    h.press(KeyCode::Char('s'));
    h.pump().await;
    assert!(
        h.app.messages[0].flags.flagged,
        "cache must not claim success"
    );
    assert_eq!(h.app.status.tone, Tone::Error);
}

#[tokio::test]
async fn delete_moves_to_trash_and_archive_moves_to_archive() {
    let mut h = Harness::started(true).await;
    h.press(KeyCode::Char('d'));
    h.pump().await;
    assert_eq!(h.mock.messages("Trash").len(), 1);
    assert_eq!(h.app.messages.len(), 1);
    h.press(KeyCode::Char('e'));
    h.pump().await;
    assert_eq!(h.mock.messages("Archive").len(), 1);
    assert!(h.app.messages.is_empty());
}

#[tokio::test]
async fn reply_requires_explicit_confirmation_to_send() {
    let mut h = Harness::started(true).await;
    h.open_first().await;
    h.press(KeyCode::Char('r'));
    assert_eq!(h.app.screen, Screen::Compose);
    let composer = h.app.compose.as_ref().unwrap();
    assert_eq!(composer.to.lines()[0], "Ann <ann@x.org>");
    assert_eq!(composer.subject.lines()[0], "Re: Hello");

    h.ctrl('x');
    assert!(matches!(
        h.app.dialog,
        Some(Dialog::Confirm {
            action: ConfirmAction::Send,
            ..
        })
    ));
    assert!(h.mock.sent().is_empty(), "nothing sent before confirmation");
    h.press(KeyCode::Esc);
    assert!(h.mock.sent().is_empty());
    assert!(h.app.compose.is_some());

    h.ctrl('x');
    h.press(KeyCode::Enter);
    h.pump().await;
    let sent = h.mock.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].recipients, vec!["ann@x.org"]);
    assert!(String::from_utf8_lossy(&sent[0].raw).contains("In-Reply-To: <hello@x>"));
    assert!(h.app.compose.is_none());
    assert_eq!(h.app.screen, Screen::Mail);
    assert!(h.app.store.drafts(None).unwrap().is_empty());
    assert_eq!(h.mock.messages("Sent").len(), 1);
}

#[tokio::test]
async fn invalid_recipient_keeps_composer_open_with_message() {
    let mut h = Harness::started(true).await;
    h.press(KeyCode::Char('c'));
    h.type_text("not-an-address");
    h.press(KeyCode::Tab);
    h.ctrl('x');
    assert!(h.app.dialog.is_none());
    let error = h.app.compose.as_ref().unwrap().error.clone().unwrap();
    assert!(error.contains("not a valid email address"));
    assert!(render(&mut h.app, 100, 30).contains("not a valid email address"));
}

#[tokio::test]
async fn failed_send_preserves_content_and_warns_about_ambiguity() {
    let mut h = Harness::started(true).await;
    h.press(KeyCode::Char('c'));
    h.type_text("bob@example.org");
    h.press(KeyCode::Tab); // cc
    h.press(KeyCode::Tab); // bcc
    h.press(KeyCode::Tab); // subject
    h.type_text("Plans");
    h.press(KeyCode::Tab); // body
    h.type_text("Draft body");
    h.mock
        .fail_next(ProviderError::new(ErrorKind::Network, "connection reset"));
    h.ctrl('x');
    h.press(KeyCode::Enter);
    h.pump().await;
    let composer = h.app.compose.as_ref().expect("still composing");
    assert!(!composer.sending);
    assert!(composer.error.as_ref().unwrap().contains("check Sent"));
    assert!(composer.body.lines().join("\n").contains("Draft body"));
    assert!(
        !h.app.store.drafts(None).unwrap().is_empty(),
        "draft persisted before sending"
    );
}

#[tokio::test]
async fn leaving_composer_saves_draft_and_it_can_be_restored() {
    let mut h = Harness::started(true).await;
    h.press(KeyCode::Char('c'));
    h.type_text("bob@example.org");
    h.press(KeyCode::Esc);
    assert_eq!(h.app.screen, Screen::Mail);
    let drafts = h.app.store.drafts(None).unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].to, "bob@example.org");

    h.press(KeyCode::Char('D'));
    h.press(KeyCode::Enter);
    assert_eq!(h.app.screen, Screen::Compose);
    assert_eq!(
        h.app.compose.as_ref().unwrap().to.lines()[0],
        "bob@example.org"
    );

    // An untouched empty composer leaves nothing behind.
    h.press(KeyCode::Esc);
    h.press(KeyCode::Char('c'));
    h.press(KeyCode::Esc);
    assert_eq!(h.app.store.drafts(None).unwrap().len(), 1);
}

#[tokio::test]
async fn authentication_failure_prompts_for_password() {
    let mut h = harness(true);
    h.mock
        .fail_next(ProviderError::new(ErrorKind::Auth, "AUTHENTICATIONFAILED"));
    h.app.start();
    h.pump().await;
    assert!(matches!(h.app.dialog, Some(Dialog::Password { .. })));
    assert!(h.app.account_errors.contains_key(ID));
    h.type_text("new-secret");
    h.press(KeyCode::Enter);
    h.pump().await;
    assert_eq!(h.credentials.get(ID).as_deref(), Some("new-secret"));
    assert_eq!(h.app.messages.len(), 2);
    assert!(h.app.account_errors.is_empty());
}

#[tokio::test]
async fn offline_start_shows_cached_mail() {
    let mut h = Harness::started(true).await;
    h.mock.fail_next(ProviderError::new(
        ErrorKind::Network,
        "network unreachable",
    ));
    h.press(KeyCode::F(5));
    h.pump().await;
    assert_eq!(h.app.messages.len(), 2, "cached messages stay visible");
    assert!(h.app.status.text.contains("showing cached mail"));
    // Retry succeeds once the network is back.
    h.press(KeyCode::F(5));
    h.pump().await;
    assert_eq!(h.app.status.tone, Tone::Success);
}

#[tokio::test]
async fn search_and_filters() {
    let mut h = Harness::started(true).await;
    h.open_first().await; // caches the body of "Hello"
    h.press(KeyCode::Char('F'));
    assert_eq!(h.app.messages.len(), 0, "all messages are read now");
    h.press(KeyCode::Char('F'));
    h.press(KeyCode::Char('F'));
    assert_eq!(h.app.filter, crate::model::ReadFilter::All);
    h.press(KeyCode::Char('/'));
    h.type_text("second");
    assert_eq!(h.app.messages.len(), 1);
    assert_eq!(h.app.messages[0].subject, "Hello");
    h.press(KeyCode::Esc);
    assert_eq!(h.app.messages.len(), 2);
    h.press(KeyCode::Char('o'));
    assert_eq!(h.app.sort, crate::model::SortKey::Sender);
}

#[tokio::test]
async fn account_setup_tests_connection_before_adding() {
    let mut h = harness(false);
    h.app.start();
    for (field, text) in [("email", "new@example.com"), ("password", "pw")] {
        let form = &mut h.app.account_form;
        match field {
            "email" => form.email.set(text),
            _ => form.password.set(text),
        }
    }
    h.app.account_form.imap_host.set("imap.example.com");
    h.app.account_form.smtp_host.set("smtp.example.com");
    h.app.account_form.sync_username();

    h.mock
        .fail_check(ProviderError::new(ErrorKind::Auth, "bad credentials"));
    h.app.submit_account_form();
    h.pump().await;
    assert!(h.app.config.accounts.is_empty());
    assert!(
        h.app
            .account_form
            .error
            .as_ref()
            .unwrap()
            .contains("Connection test failed")
    );

    h.mock
        .fail_check(ProviderError::new(ErrorKind::Network, "x"));
    h.app.submit_account_form();
    h.pump().await;
    assert!(h.app.config.accounts.is_empty());

    h.mock.state_clear_check();
    h.app.submit_account_form();
    h.pump().await;
    assert_eq!(h.app.config.accounts.len(), 1);
    assert_eq!(h.app.screen, Screen::Mail);
    assert_eq!(h.credentials.get("new_example_com").as_deref(), Some("pw"));
}

#[tokio::test]
async fn attachment_listing_and_safe_saving() {
    let mut h = Harness::started(true).await;
    let raw = b"From: Ann <ann@x.org>\r\nSubject: Files\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"B\"\r\n\r\n--B\r\nContent-Type: text/plain\r\n\r\nsee file\r\n--B\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"../../evil.txt\"\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n--B--\r\n";
    h.mock.add_message("INBOX", header("Files", 300, true), raw);
    h.app.sync_current(true);
    h.pump().await;
    h.open_first().await;
    h.press(KeyCode::Char('A'));
    assert!(matches!(h.app.dialog, Some(Dialog::Attachments { .. })));
    h.press(KeyCode::Enter);
    let dir = tempfile::tempdir().unwrap();
    if let Some(Dialog::SavePath { field, .. }) = &mut h.app.dialog {
        field.set(format!("{}/", dir.path().display()));
    } else {
        panic!("expected save dialog");
    }
    h.press(KeyCode::Enter);
    h.pump().await;
    let saved = dir.path().join("evil.txt");
    assert_eq!(std::fs::read(saved).unwrap(), b"hello");
}

#[tokio::test]
async fn renders_every_screen_at_many_sizes_without_panicking() {
    let mut h = Harness::started(true).await;
    h.open_first().await;
    for (width, height) in [(20, 5), (40, 10), (64, 20), (80, 24), (100, 30), (200, 60)] {
        for screen in [
            Screen::Mail,
            Screen::Accounts,
            Screen::AccountForm,
            Screen::Settings,
            Screen::Help,
        ] {
            h.app.screen = screen;
            render(&mut h.app, width, height);
        }
        h.app.screen = Screen::Mail;
        h.app.zoom = true;
        render(&mut h.app, width, height);
        h.app.zoom = false;
        h.press(KeyCode::Char('c'));
        render(&mut h.app, width, height);
        h.app.dialog = Some(Dialog::Attachments { selected: 0 });
        render(&mut h.app, width, height);
        h.app.dialog = None;
        h.press(KeyCode::Esc);
        h.app.screen = Screen::Mail;
    }
}

#[tokio::test]
async fn pane_focus_and_zoom_keys() {
    let mut h = Harness::started(true).await;
    h.press(KeyCode::Char('1'));
    assert_eq!(h.app.focus, Focus::Sidebar);
    h.press(KeyCode::Char('3'));
    assert_eq!(h.app.focus, Focus::Reader);
    h.press(KeyCode::Char('2'));
    h.press(KeyCode::Char('z'));
    h.pump().await;
    assert!(h.app.zoom);
    h.press(KeyCode::Esc);
    assert!(!h.app.zoom);
    assert_eq!(h.app.focus, Focus::List);
}

fn mouse(kind: ratatui::crossterm::event::MouseEventKind, column: u16, row: u16) -> Event {
    Event::Input(ratatui::crossterm::event::Event::Mouse(
        ratatui::crossterm::event::MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        },
    ))
}

#[tokio::test]
async fn mouse_selects_scrolls_resizes_and_uses_toolbar() {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    let mut h = Harness::started(true).await;
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
    let mut ui = Ui::new(Theme::new(ColorMode::TrueColor, true));
    terminal
        .draw(|f| tui::draw(f, &mut h.app, &mut ui))
        .unwrap();

    // Click the second message row.
    let row_y = (0..30)
        .find(|y| ui.hits.at(40, *y) == Some(tui::Target::ListRow(1)))
        .unwrap();
    tui::handle_event(
        &mut h.app,
        &mut ui,
        mouse(MouseEventKind::Down(MouseButton::Left), 40, row_y),
    );
    assert_eq!(h.app.list_sel, 1);
    assert_eq!(h.app.focus, Focus::List);
    h.pump().await;

    // A second click on the same row opens it full screen.
    tui::handle_event(
        &mut h.app,
        &mut ui,
        mouse(MouseEventKind::Down(MouseButton::Left), 40, row_y),
    );
    assert!(h.app.zoom);
    h.app.zoom = false;
    terminal
        .draw(|f| tui::draw(f, &mut h.app, &mut ui))
        .unwrap();

    // Scrolling moves the selection.
    tui::handle_event(
        &mut h.app,
        &mut ui,
        mouse(MouseEventKind::ScrollUp, 40, row_y),
    );
    assert_eq!(h.app.list_sel, 0);

    // Dragging the sidebar border resizes it.
    let before = h.app.config.settings.sidebar_width;
    let border_x = (0..120)
        .find(|x| ui.hits.at(*x, 10) == Some(tui::Target::SidebarBorder))
        .unwrap();
    tui::handle_event(
        &mut h.app,
        &mut ui,
        mouse(MouseEventKind::Down(MouseButton::Left), border_x, 10),
    );
    tui::handle_event(
        &mut h.app,
        &mut ui,
        mouse(MouseEventKind::Drag(MouseButton::Left), border_x + 6, 10),
    );
    tui::handle_event(
        &mut h.app,
        &mut ui,
        mouse(MouseEventKind::Up(MouseButton::Left), border_x + 6, 10),
    );
    assert_eq!(h.app.config.settings.sidebar_width, before + 6);

    // Toolbar buttons are clickable.
    let compose_x = (0..120)
        .find(|x| ui.hits.at(*x, 0) == Some(tui::Target::Toolbar(tui::Button::Compose)))
        .unwrap();
    tui::handle_event(
        &mut h.app,
        &mut ui,
        mouse(MouseEventKind::Down(MouseButton::Left), compose_x, 0),
    );
    assert_eq!(h.app.screen, Screen::Compose);
}

/// A browser stand-in that completes the sign-in with the given authorization
/// code (or an error), as the user clicking "Allow" would.
fn fake_browser(query: &'static str) -> BrowserOpener {
    Arc::new(move |url: &str| {
        let url = url.to_string();
        tokio::spawn(async move {
            callback(&url, |state| query.replace("{state}", state)).await;
        });
    })
}

fn oauth_account() -> AccountConfig {
    AccountConfig {
        auth: crate::config::AuthMethod::Oauth2(OAuthSettings {
            provider: OAuthProvider::Google,
            client_id: "client-123".into(),
        }),
        ..account()
    }
}

async fn fake_endpoints() -> Endpoints {
    let (token_url, _) = token_server(200).await;
    Endpoints {
        auth_url: "https://accounts.example.test/authorize".into(),
        token_url,
    }
}

#[tokio::test]
async fn adding_an_oauth_account_signs_in_through_the_browser() {
    let mut h = harness_with(Setup {
        browser: fake_browser("code=the-code&state={state}"),
        endpoints: Some(fake_endpoints().await),
        ..Setup::default()
    });
    h.app.start();
    h.app.account_form.cycle_preset(1); // Gmail
    h.app.account_form.email.set("me@example.com");
    h.app.account_form.sync_username();
    h.app.account_form.toggle_auth().unwrap();
    h.app.account_form.client_id.set("client-123");
    h.app.account_form.client_secret.set("shh");
    h.app.submit_account_form();
    assert!(matches!(
        h.app.dialog,
        Some(Dialog::SignIn { url: None, .. })
    ));
    assert!(h.app.sign_in_running());
    h.pump().await;

    assert_eq!(h.app.config.accounts.len(), 1);
    assert!(matches!(
        h.app.config.accounts[0].auth,
        crate::config::AuthMethod::Oauth2(_)
    ));
    assert!(h.app.dialog.is_none());
    assert_eq!(h.app.screen, Screen::Mail);
    let tokens = crate::oauth::load_tokens(h.credentials.as_ref(), ID).expect("tokens stored");
    assert_eq!(tokens.refresh_token.as_deref(), Some("refresh-1"));
    assert_eq!(
        h.credentials.get(&crate::oauth::secret_key(ID)).as_deref(),
        Some("shh")
    );
    assert!(h.credentials.get(ID).is_none(), "no password is stored");
    assert!(
        !toml::to_string(&h.app.config)
            .unwrap()
            .contains("refresh-1")
    );
    assert!(!h.mock.operations().is_empty());
}

#[tokio::test]
async fn denied_sign_in_adds_nothing_and_reports_why() {
    let mut h = harness_with(Setup {
        browser: fake_browser("error=access_denied&state={state}"),
        endpoints: Some(fake_endpoints().await),
        ..Setup::default()
    });
    h.app.start();
    h.app.account_form.cycle_preset(1);
    h.app.account_form.email.set("me@example.com");
    h.app.account_form.toggle_auth().unwrap();
    h.app.account_form.client_id.set("client-123");
    h.app.submit_account_form();
    h.pump().await;
    assert!(h.app.config.accounts.is_empty());
    assert!(!h.app.account_form.testing);
    assert!(
        h.app
            .account_form
            .error
            .as_ref()
            .unwrap()
            .contains("cancelled or failed")
    );
    assert!(crate::oauth::load_tokens(h.credentials.as_ref(), ID).is_none());
}

#[tokio::test]
async fn escape_cancels_a_pending_sign_in() {
    let mut h = harness_with(Setup {
        endpoints: Some(fake_endpoints().await),
        ..Setup::default()
    });
    h.app.start();
    h.app.account_form.cycle_preset(1);
    h.app.account_form.email.set("me@example.com");
    h.app.account_form.toggle_auth().unwrap();
    h.app.account_form.client_id.set("client-123");
    h.app.submit_account_form();
    // Wait for the authorization URL to be announced.
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), h.rx.recv())
            .await
            .unwrap()
            .unwrap();
        if let Event::Task(result) = event {
            h.app.handle_task(*result);
        }
        if matches!(h.app.dialog, Some(Dialog::SignIn { url: Some(_), .. })) {
            break;
        }
    }
    assert!(render(&mut h.app, 100, 30).contains("Waiting for you to finish"));
    h.press(KeyCode::Esc);
    assert!(h.app.dialog.is_none());
    assert!(!h.app.is_busy() && !h.app.sign_in_running());
    assert!(!h.app.account_form.testing);
    assert!(h.app.config.accounts.is_empty());
}

#[tokio::test]
async fn expired_oauth_session_prompts_for_sign_in_not_a_password() {
    let mut h = harness_with(Setup {
        account: Some(oauth_account()),
        endpoints: Some(fake_endpoints().await),
        browser: fake_browser("code=the-code&state={state}"),
        ..Setup::default()
    });
    h.app.start();
    assert!(
        matches!(h.app.dialog, Some(Dialog::SignIn { url: None, .. })),
        "no tokens yet"
    );
    assert!(render(&mut h.app, 100, 30).contains("Sign in with Google"));
    h.press(KeyCode::Enter);
    h.pump().await;
    assert!(crate::oauth::load_tokens(h.credentials.as_ref(), ID).is_some());
    assert_eq!(h.app.messages.len(), 2, "mail loads after signing in");

    // A later authentication failure asks for sign-in again.
    h.app.dialog = None;
    h.mock
        .fail_next(ProviderError::new(ErrorKind::Auth, "AUTHENTICATIONFAILED"));
    h.press(KeyCode::F(5));
    h.pump().await;
    assert!(matches!(h.app.dialog, Some(Dialog::SignIn { .. })));
}

#[tokio::test]
async fn removing_an_oauth_account_deletes_its_tokens() {
    let tokens = crate::oauth::TokenSet {
        access_token: "a".into(),
        refresh_token: Some("r".into()),
        obtained_at: chrono::Utc::now().timestamp(),
    };
    let mut h = harness_with(Setup {
        account: Some(oauth_account()),
        tokens: Some(tokens),
        ..Setup::default()
    });
    h.credentials.set(&crate::oauth::secret_key(ID), "shh");
    h.app.start();
    h.pump().await;
    assert_eq!(
        h.app.messages.len(),
        2,
        "stored tokens are used without prompting"
    );
    h.app.request_remove_account(0);
    h.press(KeyCode::Enter);
    assert!(crate::oauth::load_tokens(h.credentials.as_ref(), ID).is_none());
    assert!(h.credentials.get(&crate::oauth::secret_key(ID)).is_none());
}
