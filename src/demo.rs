//! Offline demonstration mode (`mail --demo`): an in-memory account backed by
//! a scripted fake server, so the interface can be explored without
//! credentials or network access. Nothing is sent anywhere.

use std::sync::Arc;

use crate::app::{AppDeps, ProviderFactory};
use crate::config::{AccountConfig, AppConfig, Security, ServerConfig};
use crate::credentials::{CredentialStore, MemoryCredentials};
use crate::model::{Contact, Flags, FolderRole};
use crate::provider::mock::MockProvider;
use crate::provider::{MailProvider, RemoteHeader};
use crate::store::Store;

const ACCOUNT_ID: &str = "demo_example_com";

fn header(
    from: (&str, &str),
    subject: &str,
    age_hours: i64,
    seen: bool,
    flagged: bool,
    attach: bool,
) -> RemoteHeader {
    RemoteHeader {
        message_id: format!("<{}@demo>", subject.len() + age_hours as usize),
        from: Contact {
            name: Some(from.0.to_string()),
            address: from.1.to_string(),
        },
        to: "you@demo.example.com".into(),
        subject: subject.into(),
        date: chrono::Utc::now().timestamp() - age_hours * 3600,
        flags: Flags {
            seen,
            flagged,
            answered: false,
        },
        has_attachment: attach,
        ..Default::default()
    }
}

fn plain(from: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: You <you@demo.example.com>\r\nSubject: {subject}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    )
    .into_bytes()
}

fn seed(mock: &MockProvider) {
    for (name, role) in [
        ("INBOX", FolderRole::Inbox),
        ("Drafts", FolderRole::Drafts),
        ("Sent", FolderRole::Sent),
        ("Archive", FolderRole::Archive),
        ("Spam", FolderRole::Spam),
        ("Trash", FolderRole::Trash),
        ("Projects", FolderRole::Other),
    ] {
        mock.add_folder(name, role, 1);
    }
    let multipart = "From: Priya Nair <priya@forge.example.com>\r\nTo: You <you@demo.example.com>\r\nSubject: Q3 design review notes\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n--b1\r\nContent-Type: multipart/alternative; boundary=\"b2\"\r\n\r\n--b2\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHi,\r\n\r\nNotes from today are attached. Main decisions:\r\n\r\n  1. Keep the graphite base with a single orange accent.\r\n  2. Drop gradients everywhere.\r\n  3. Ship the compact list density first.\r\n\r\nCan you review before Friday?\r\n\r\nPriya\r\n--b2\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Hi,</p><p>Notes from today are attached.</p><img src=\"https://tracker.example.com/p.gif\">\r\n--b2--\r\n--b1\r\nContent-Type: text/plain; name=\"notes.txt\"\r\nContent-Disposition: attachment; filename=\"notes.txt\"\r\nContent-Transfer-Encoding: base64\r\n\r\nRGVzaWduIHJldmlldyBub3Rlcw==\r\n--b1--\r\n";
    let messages: Vec<(RemoteHeader, Vec<u8>)> = vec![
        (
            header(
                ("Priya Nair", "priya@forge.example.com"),
                "Q3 design review notes",
                2,
                false,
                true,
                true,
            ),
            multipart.as_bytes().to_vec(),
        ),
        (
            header(
                ("Build Bot", "ci@forge.example.com"),
                "Pipeline #4821 passed",
                5,
                false,
                false,
                false,
            ),
            plain(
                "Build Bot <ci@forge.example.com>",
                "Pipeline #4821 passed",
                "All 212 checks passed on main.\r\n\r\n> quoted log line\r\n> another line",
            ),
        ),
        (
            header(
                ("Marcus Webb", "marcus@example.org"),
                "Lunch on Thursday?",
                20,
                true,
                false,
                false,
            ),
            plain(
                "Marcus Webb <marcus@example.org>",
                "Lunch on Thursday?",
                "Are you free around noon? The new place near the harbour has a good set menu.",
            ),
        ),
        (
            header(
                ("Ledger", "billing@ledger.example.com"),
                "Your invoice for October",
                50,
                true,
                false,
                true,
            ),
            plain(
                "Ledger <billing@ledger.example.com>",
                "Your invoice for October",
                "Your invoice is ready. Amount due: $42.00.",
            ),
        ),
        (
            header(
                ("Aiko Tanaka", "aiko@example.jp"),
                "週末の予定について",
                72,
                true,
                false,
                false,
            ),
            plain(
                "Aiko Tanaka <aiko@example.jp>",
                "週末の予定について",
                "こんにちは。週末の予定を確認させてください。土曜日は空いていますか？",
            ),
        ),
    ];
    for (h, raw) in messages {
        mock.add_message("INBOX", h, &raw);
    }
    mock.add_message(
        "Archive",
        header(
            ("Newsletter", "news@example.net"),
            "Weekly digest",
            400,
            true,
            false,
            false,
        ),
        &plain(
            "Newsletter <news@example.net>",
            "Weekly digest",
            "Nothing urgent this week.",
        ),
    );
}

/// Dependencies for a self-contained demo session.
pub fn deps() -> anyhow::Result<AppDeps> {
    let mock = Arc::new(MockProvider::new());
    seed(&mock);
    let server = |host: &str, port| ServerConfig {
        host: host.into(),
        port,
        security: Security::Tls,
        username: "you@demo.example.com".into(),
    };
    let config = AppConfig {
        accounts: vec![AccountConfig {
            id: ACCOUNT_ID.into(),
            email: "you@demo.example.com".into(),
            display_name: Some("Demo User".into()),
            imap: server("imap.demo.invalid", 993),
            smtp: server("smtp.demo.invalid", 465),
            auth: crate::config::AuthMethod::Password,
            signature: None,
            save_sent_copy: true,
        }],
        ..Default::default()
    };
    let credentials = Arc::new(MemoryCredentials::default());
    credentials.set(ACCOUNT_ID, "demo");
    let provider: Arc<dyn MailProvider> = mock;
    let factory: ProviderFactory = Arc::new(move |_, _| provider.clone());
    Ok(AppDeps {
        browser: Arc::new(|_| {}),
        oauth_endpoints: None,
        config,
        paths: None,
        store: Store::open_in_memory()?,
        credentials,
        factory,
    })
}
