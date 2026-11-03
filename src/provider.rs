//! Provider abstraction: everything the application needs from a mail server.
//!
//! The UI and sync engine only see `MailProvider`. `imap_smtp` implements it
//! on top of the Pimalaya `email-lib` crate; `mock` is an in-memory
//! implementation for tests.

mod imap_smtp;
pub mod mock;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;

pub use imap_smtp::ImapSmtpProvider;

use crate::model::{Contact, Flags, FolderRole};
use crate::oauth::TokenManager;

/// What an account authenticates with.
#[derive(Clone)]
pub enum Credential {
    Password(String),
    OAuth(Arc<TokenManager>),
}

/// Header data for one remote message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteHeader {
    pub uid: u32,
    pub message_id: String,
    pub in_reply_to: Option<String>,
    pub from: Contact,
    pub to: String,
    pub subject: String,
    pub date: i64,
    pub flags: Flags,
    pub has_attachment: bool,
}

/// Server-side mailbox status used for incremental sync.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FolderStatus {
    pub uid_validity: u32,
    pub uid_next: u32,
    pub exists: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlagKind {
    Seen,
    Flagged,
    Answered,
}

/// A message ready to hand to the SMTP server. `recipients` is the full
/// envelope (To, Cc and Bcc); Bcc never appears in `raw`.
#[derive(Clone, Debug)]
pub struct SendRequest {
    pub from: String,
    pub recipients: Vec<String>,
    pub raw: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// Wrong or expired credentials.
    Auth,
    /// Connectivity problem that may resolve on retry.
    Network,
    /// TLS certificate or handshake problem. Never retried or bypassed.
    Tls,
    /// The request itself was rejected (missing folder, bad address...).
    Rejected,
}

#[derive(Clone, Debug)]
pub struct ProviderError {
    pub kind: ErrorKind,
    pub message: String,
}

impl ProviderError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn is_transient(&self) -> bool {
        self.kind == ErrorKind::Network
    }

    /// Classify an arbitrary library error by its text.
    pub fn classify(err: &anyhow::Error) -> Self {
        let message = format!("{err:#}");
        let lower = message.to_lowercase();
        let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
        let kind = if has(&[
            "authenticat",
            "invalid credentials",
            "login failed",
            "[auth",
            "username and password",
            "535 ",
        ]) {
            ErrorKind::Auth
        } else if has(&[
            "certificate",
            "handshake",
            "invalid peer",
            "unknownissuer",
            "tls",
        ]) && !has(&["timed out"])
        {
            ErrorKind::Tls
        } else if has(&[
            "timed out",
            "timeout",
            "connection",
            "broken pipe",
            "reset by peer",
            "dns",
            "resolve",
            "network",
            "unreachable",
            "eof",
            "io error",
            "tcp",
        ]) {
            ErrorKind::Network
        } else {
            ErrorKind::Rejected
        };
        Self { kind, message }
    }

    /// Short text for status lines.
    pub fn summary(&self) -> String {
        let prefix = match self.kind {
            ErrorKind::Auth => "Authentication failed",
            ErrorKind::Network => "Network problem",
            ErrorKind::Tls => "Secure connection failed",
            ErrorKind::Rejected => "Server rejected the request",
        };
        let detail = self.message.lines().next().unwrap_or_default();
        let detail: String = detail.chars().take(160).collect();
        format!("{prefix}: {detail}")
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.summary())
    }
}

impl std::error::Error for ProviderError {}

pub type ProviderResult<T> = Result<T, ProviderError>;

#[async_trait]
pub trait MailProvider: Send + Sync {
    /// Verify that both receiving and sending credentials work.
    async fn check(&self) -> ProviderResult<()>;
    async fn list_folders(&self) -> ProviderResult<Vec<(String, FolderRole)>>;
    async fn folder_status(&self, folder: &str) -> ProviderResult<FolderStatus>;
    /// Headers of one page, newest first. Page 0 is the newest.
    async fn fetch_page(
        &self,
        folder: &str,
        page: usize,
        page_size: usize,
    ) -> ProviderResult<Vec<RemoteHeader>>;
    /// Full raw message. Must not change the seen flag.
    async fn fetch_raw(&self, folder: &str, uid: u32) -> ProviderResult<Vec<u8>>;
    async fn set_flag(
        &self,
        folder: &str,
        uid: u32,
        flag: FlagKind,
        value: bool,
    ) -> ProviderResult<()>;
    async fn move_message(&self, folder: &str, uid: u32, destination: &str) -> ProviderResult<()>;
    /// Permanently remove a message.
    async fn expunge_message(&self, folder: &str, uid: u32) -> ProviderResult<()>;
    async fn append(&self, folder: &str, raw: &[u8], seen: bool) -> ProviderResult<()>;
    async fn send(&self, request: &SendRequest) -> ProviderResult<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_errors() {
        let kind = |m: &str| ProviderError::classify(&anyhow::anyhow!(m.to_string())).kind;
        assert_eq!(
            kind("A1 NO [AUTHENTICATIONFAILED] Invalid credentials"),
            ErrorKind::Auth
        );
        assert_eq!(kind("connection timed out"), ErrorKind::Network);
        assert_eq!(
            kind("invalid peer certificate: UnknownIssuer"),
            ErrorKind::Tls
        );
        assert_eq!(kind("mailbox does not exist"), ErrorKind::Rejected);
        assert!(ProviderError::new(ErrorKind::Network, "x").is_transient());
        assert!(!ProviderError::new(ErrorKind::Auth, "x").is_transient());
    }
}
