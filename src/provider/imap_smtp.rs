//! IMAP + SMTP provider built on the Pimalaya `email-lib` crate.
//!
//! Receiving goes through email-lib's IMAP backend. Sending uses `mail-send`
//! (the SMTP client email-lib itself is built on) directly so the SMTP
//! envelope is explicit and Bcc recipients are never exposed in headers.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use email::account::config::AccountConfig as LibAccountConfig;
use email::account::config::oauth2::{OAuth2Config, OAuth2Method};
use email::backend::{Backend, BackendBuilder};
use email::envelope::Id;
use email::envelope::flag::{Flag, Flags as LibFlags};
use email::envelope::list::{ListEnvelopes, ListEnvelopesOptions};
use email::flag::add::AddFlags;
use email::flag::remove::RemoveFlags;
use email::folder::FolderKind;
use email::folder::expunge::ExpungeFolder;
use email::folder::list::ListFolders;
use email::imap::config::{ImapAuthConfig, ImapConfig};
use email::imap::{ImapContext, ImapContextBuilder};
use email::message::add::AddMessage;
use email::message::r#move::MoveMessages;
use email::message::peek::PeekMessages;
use email::tls::{Encryption, Tls};
use mail_send::smtp::message::{Address as SmtpAddress, Message as SmtpMessage};
use mail_send::{Credentials, SmtpClientBuilder};
use secret::Secret;
use tokio::sync::Mutex;

use super::{
    Credential, ErrorKind, FlagKind, FolderStatus, MailProvider, ProviderError, ProviderResult,
    RemoteHeader, SendRequest,
};
use crate::config::{AccountConfig, AuthMethod, Security};
use crate::model::{Contact, Flags, FolderRole};

const SMTP_TIMEOUT: Duration = Duration::from_secs(30);

type ImapBackend = Backend<ImapContext>;

pub struct ImapSmtpProvider {
    config: AccountConfig,
    credential: Credential,
    backend: Mutex<Option<Arc<ImapBackend>>>,
    /// The next connection must use a freshly renewed OAuth access token.
    renew_token: AtomicBool,
}

/// Text that suggests the server refused our credentials, including the
/// errors email-lib raises when its own OAuth refresh cannot run.
fn looks_like_auth_failure(error: &ProviderError) -> bool {
    let lower = error.message.to_lowercase();
    error.kind == ErrorKind::Auth
        || ["refresh token", "oauth", "xoauth2", "access token"]
            .iter()
            .any(|n| lower.contains(n))
}

impl ImapSmtpProvider {
    pub fn new(config: AccountConfig, credential: Credential) -> Self {
        Self {
            config,
            credential,
            backend: Mutex::new(None),
            renew_token: AtomicBool::new(false),
        }
    }

    fn is_oauth(&self) -> bool {
        matches!(self.credential, Credential::OAuth(_))
    }

    /// The password, or a valid OAuth access token.
    async fn secret(&self) -> ProviderResult<String> {
        match &self.credential {
            Credential::Password(password) => Ok(password.clone()),
            Credential::OAuth(manager) => {
                manager
                    .access_token(self.renew_token.swap(false, Ordering::SeqCst))
                    .await
            }
        }
    }

    fn lib_account(&self) -> Arc<LibAccountConfig> {
        Arc::new(LibAccountConfig {
            name: self.config.id.clone(),
            email: self.config.email.clone(),
            display_name: self.config.display_name.clone(),
            ..Default::default()
        })
    }

    fn imap_config(&self, secret: &str) -> Arc<ImapConfig> {
        let imap = &self.config.imap;
        let tls = Tls::default();
        Arc::new(ImapConfig {
            host: imap.host.clone(),
            port: imap.port,
            encryption: Some(match imap.security {
                Security::Tls => Encryption::Tls(tls),
                Security::StartTls => Encryption::StartTls(tls),
            }),
            login: imap.username.clone(),
            auth: match &self.config.auth {
                AuthMethod::Password => ImapAuthConfig::Password(
                    email::account::config::passwd::PasswordConfig(Secret::new_raw(secret)),
                ),
                // Only the access token is handed over. Renewal is done by
                // `TokenManager`, so email-lib has no refresh token to use
                // and rotated tokens are never lost.
                AuthMethod::Oauth2(settings) => ImapAuthConfig::OAuth2(OAuth2Config {
                    method: OAuth2Method::XOAuth2,
                    client_id: settings.client_id.clone(),
                    access_token: Secret::new_raw(secret),
                    ..Default::default()
                }),
            },
            ..Default::default()
        })
    }

    async fn connect(&self) -> ProviderResult<Arc<ImapBackend>> {
        let mut guard = self.backend.lock().await;
        if let Some(backend) = guard.as_ref() {
            return Ok(backend.clone());
        }
        let secret = self.secret().await?;
        let builder = BackendBuilder::new(
            self.lib_account(),
            ImapContextBuilder::new(self.lib_account(), self.imap_config(&secret)),
        );
        let backend = lib(builder.build().await).map_err(|e| ProviderError::classify(&e))?;
        let backend = Arc::new(backend);
        *guard = Some(backend.clone());
        Ok(backend)
    }

    async fn reset(&self) {
        *self.backend.lock().await = None;
    }

    /// Run an operation, reconnecting once if the connection looks broken or
    /// the OAuth access token was refused.
    async fn run<T, F, Fut>(&self, op: F) -> ProviderResult<T>
    where
        F: Fn(Arc<ImapBackend>) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<T>>,
    {
        let mut last =
            ProviderError::new(ErrorKind::Network, "connection could not be re-established");
        for attempt in 0..2 {
            let result = match self.connect().await {
                Ok(backend) => op(backend).await.map_err(|e| ProviderError::classify(&e)),
                Err(err) => Err(err),
            };
            let err = match result {
                Ok(value) => return Ok(value),
                Err(err) => err,
            };
            let renew = self.is_oauth() && looks_like_auth_failure(&err);
            if attempt == 0 && (err.is_transient() || renew) {
                if renew {
                    self.renew_token.store(true, Ordering::SeqCst);
                }
                self.reset().await;
                last = err;
                continue;
            }
            return Err(err);
        }
        Err(last)
    }

    /// Open an authenticated SMTP connection, renewing an OAuth token once if
    /// the server refuses it.
    async fn smtp_connect(
        &self,
    ) -> ProviderResult<
        mail_send::SmtpClient<impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>,
    > {
        let smtp = &self.config.smtp;
        for attempt in 0..2 {
            let secret = self.secret().await?;
            let credentials = match self.credential {
                Credential::Password(_) => Credentials::Plain {
                    username: smtp.username.clone(),
                    secret,
                },
                Credential::OAuth(_) => Credentials::XOauth2 {
                    username: smtp.username.clone(),
                    secret,
                },
            };
            let builder = SmtpClientBuilder::new(smtp.host.clone(), smtp.port)
                .implicit_tls(smtp.security == Security::Tls)
                .credentials(credentials)
                .timeout(SMTP_TIMEOUT);
            match builder.connect().await {
                Ok(client) => return Ok(client),
                Err(mail_send::Error::AuthenticationFailed(_))
                    if attempt == 0 && self.is_oauth() =>
                {
                    self.renew_token.store(true, Ordering::SeqCst);
                }
                Err(err) => return Err(smtp_error(err)),
            }
        }
        Err(ProviderError::new(
            ErrorKind::Auth,
            "SMTP: authentication failed",
        ))
    }
}

fn smtp_error(err: mail_send::Error) -> ProviderError {
    let kind = match &err {
        mail_send::Error::AuthenticationFailed(_) => ErrorKind::Auth,
        mail_send::Error::Tls(_)
        | mail_send::Error::InvalidTLSName
        | mail_send::Error::MissingStartTls => ErrorKind::Tls,
        mail_send::Error::Io(_) | mail_send::Error::Timeout => ErrorKind::Network,
        _ => ErrorKind::Rejected,
    };
    ProviderError::new(kind, format!("SMTP: {err}"))
}

/// Convert email-lib's boxed error into an `anyhow` error carrying the whole
/// source chain, so classification can see the root cause.
fn lib<T>(result: email::AnyResult<T>) -> anyhow::Result<T> {
    result.map_err(|err| {
        let mut text = err.to_string();
        let mut source = std::error::Error::source(&*err);
        while let Some(cause) = source {
            text.push_str(": ");
            text.push_str(&cause.to_string());
            source = cause.source();
        }
        anyhow::anyhow!(text)
    })
}

fn id_of(uid: u32) -> Id {
    Id::single(uid.to_string())
}

fn lib_flag(kind: FlagKind) -> Flag {
    match kind {
        FlagKind::Seen => Flag::Seen,
        FlagKind::Flagged => Flag::Flagged,
        FlagKind::Answered => Flag::Answered,
    }
}

#[async_trait]
impl MailProvider for ImapSmtpProvider {
    async fn check(&self) -> ProviderResult<()> {
        let backend = self.connect().await?;
        lib(backend.list_folders().await).map_err(|e| ProviderError::classify(&e))?;
        drop(self.smtp_connect().await?);
        Ok(())
    }

    async fn list_folders(&self) -> ProviderResult<Vec<(String, FolderRole)>> {
        let folders = self
            .run(|b| async move { lib(b.list_folders().await) })
            .await?;
        Ok(folders
            .iter()
            .map(|f| {
                let role = match &f.kind {
                    Some(FolderKind::Inbox) => FolderRole::Inbox,
                    Some(FolderKind::Sent) => FolderRole::Sent,
                    Some(FolderKind::Drafts) => FolderRole::Drafts,
                    Some(FolderKind::Trash) => FolderRole::Trash,
                    _ => FolderRole::guess(&f.name),
                };
                (f.name.clone(), role)
            })
            .collect())
    }

    async fn folder_status(&self, folder: &str) -> ProviderResult<FolderStatus> {
        let encoded = utf7_imap::encode_utf7_imap(folder.to_string());
        self.run(|b| {
            let encoded = encoded.clone();
            async move {
                let mut client = b.context.client().await;
                let data = client.select_mailbox(encoded).await?;
                Ok(FolderStatus {
                    uid_validity: data.uid_validity.map_or(0, |v| v.get()),
                    uid_next: data.uid_next.map_or(0, |v| v.get()),
                    exists: data.exists.unwrap_or_default(),
                })
            }
        })
        .await
    }

    async fn fetch_page(
        &self,
        folder: &str,
        page: usize,
        page_size: usize,
    ) -> ProviderResult<Vec<RemoteHeader>> {
        let envelopes = self
            .run(|b| async move {
                lib(b
                    .list_envelopes(
                        folder,
                        ListEnvelopesOptions {
                            page,
                            page_size,
                            query: None,
                        },
                    )
                    .await)
            })
            .await?;
        Ok(envelopes
            .iter()
            .filter_map(|e| {
                let uid = e.id.parse().ok()?;
                Some(RemoteHeader {
                    uid,
                    message_id: e.message_id.clone(),
                    in_reply_to: e.in_reply_to.clone(),
                    from: Contact {
                        name: e.from.name.clone().filter(|n| !n.is_empty()),
                        address: e.from.addr.clone(),
                    },
                    to: e.to.addr.clone(),
                    subject: e.subject.clone(),
                    date: e.date.timestamp(),
                    flags: Flags {
                        seen: e.flags.contains(&Flag::Seen),
                        flagged: e.flags.contains(&Flag::Flagged),
                        answered: e.flags.contains(&Flag::Answered),
                    },
                    has_attachment: e.has_attachment,
                })
            })
            .collect())
    }

    async fn fetch_raw(&self, folder: &str, uid: u32) -> ProviderResult<Vec<u8>> {
        self.run(|b| async move {
            let messages = lib(b.peek_messages(folder, &id_of(uid)).await)?;
            let message = messages
                .first()
                .ok_or_else(|| anyhow::anyhow!("message {uid} not found"))?;
            Ok(message.raw()?.to_vec())
        })
        .await
    }

    async fn set_flag(
        &self,
        folder: &str,
        uid: u32,
        flag: FlagKind,
        value: bool,
    ) -> ProviderResult<()> {
        self.run(|b| async move {
            let flags = LibFlags::from_iter([lib_flag(flag)]);
            lib(if value {
                b.add_flags(folder, &id_of(uid), &flags).await
            } else {
                b.remove_flags(folder, &id_of(uid), &flags).await
            })
        })
        .await
    }

    async fn move_message(&self, folder: &str, uid: u32, destination: &str) -> ProviderResult<()> {
        self.run(|b| async move { lib(b.move_messages(folder, destination, &id_of(uid)).await) })
            .await
    }

    async fn expunge_message(&self, folder: &str, uid: u32) -> ProviderResult<()> {
        self.run(|b| async move {
            let flags = LibFlags::from_iter([Flag::Deleted]);
            lib(b.add_flags(folder, &id_of(uid), &flags).await)?;
            lib(b.expunge_folder(folder).await)
        })
        .await
    }

    async fn append(&self, folder: &str, raw: &[u8], seen: bool) -> ProviderResult<()> {
        self.run(|b| async move {
            let flags = if seen {
                LibFlags::from_iter([Flag::Seen])
            } else {
                LibFlags::default()
            };
            lib(b.add_message_with_flags(folder, raw, &flags).await).map(|_| ())
        })
        .await
    }

    async fn send(&self, request: &SendRequest) -> ProviderResult<()> {
        let message = SmtpMessage {
            mail_from: SmtpAddress {
                email: request.from.as_str().into(),
                ..Default::default()
            },
            rcpt_to: request
                .recipients
                .iter()
                .map(|r| SmtpAddress {
                    email: r.as_str().into(),
                    ..Default::default()
                })
                .collect(),
            body: request.raw.as_slice().into(),
        };
        let mut client = self.smtp_connect().await?;
        client.send(message).await.map_err(smtp_error)
    }
}
