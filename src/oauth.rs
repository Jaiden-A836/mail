//! OAuth 2.0 sign-in (authorization code grant with PKCE and a loopback
//! redirect, RFC 8252) built on the Pimalaya `oauth-lib` crate.
//!
//! Mail ships no client credentials: the user registers their own OAuth
//! client with the provider and supplies its client ID (and secret, where the
//! provider requires one). Tokens live in the credential store, never in the
//! configuration file.

use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use oauth::v2_0::{AuthorizationCodeGrant, Client, RefreshAccessToken};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::credentials::CredentialStore;
use crate::provider::{ErrorKind, ProviderError};

/// How long the browser sign-in may take before it is abandoned.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);
/// Access tokens last about an hour; renew well before that.
const TOKEN_MAX_AGE_SECS: i64 = 45 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OAuthProvider {
    Google,
    Microsoft,
}

impl OAuthProvider {
    pub fn label(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::Microsoft => "Microsoft",
        }
    }

    pub fn endpoints(self) -> Endpoints {
        match self {
            Self::Google => Endpoints {
                auth_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
                token_url: "https://oauth2.googleapis.com/token".into(),
            },
            Self::Microsoft => Endpoints {
                auth_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".into(),
                token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token".into(),
            },
        }
    }

    pub fn scopes(self) -> &'static [&'static str] {
        match self {
            Self::Google => &["https://mail.google.com/"],
            Self::Microsoft => &[
                "https://outlook.office.com/IMAP.AccessAsUser.All",
                "https://outlook.office.com/SMTP.Send",
                "offline_access",
            ],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoints {
    pub auth_url: String,
    pub token_url: String,
}

/// Public, non-secret part of an account's OAuth setup (stored in config).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthSettings {
    pub provider: OAuthProvider,
    pub client_id: String,
}

/// Everything needed to talk to the authorization server.
#[derive(Clone, Debug)]
pub struct OAuthApp {
    pub provider: OAuthProvider,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub endpoints: Endpoints,
}

impl OAuthApp {
    pub fn new(settings: &OAuthSettings, client_secret: Option<String>) -> Self {
        Self {
            provider: settings.provider,
            client_id: settings.client_id.clone(),
            client_secret: client_secret.filter(|s| !s.is_empty()),
            endpoints: settings.provider.endpoints(),
        }
    }

    fn client(&self, port: u16) -> Result<Client, ProviderError> {
        Client::new(
            &self.client_id,
            self.client_secret.as_deref(),
            &self.endpoints.auth_url,
            &self.endpoints.token_url,
            "http",
            "localhost",
            port,
        )
        .map_err(|e| ProviderError::new(ErrorKind::Rejected, format!("invalid OAuth setup: {e}")))
    }
}

/// Access and refresh tokens. `Debug` is implemented by hand so tokens can
/// never reach a log or panic message.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Unix time the access token was obtained.
    pub obtained_at: i64,
}

impl std::fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSet")
            .field("obtained_at", &self.obtained_at)
            .finish_non_exhaustive()
    }
}

impl TokenSet {
    pub fn is_stale(&self, now: i64) -> bool {
        now - self.obtained_at > TOKEN_MAX_AGE_SECS
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn chain(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

/// Ask the OS for an unused loopback port. Random ports keep concurrent
/// sign-ins from colliding.
fn free_port() -> Result<u16, ProviderError> {
    TcpListener::bind(("localhost", 0))
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .map_err(|e| {
            ProviderError::new(
                ErrorKind::Rejected,
                format!("no free local port for the sign-in redirect: {e}"),
            )
        })
}

/// Run the browser sign-in. `announce` receives the authorization URL (to
/// open the browser and to show the user as a fallback) before the wait
/// begins. The wait is bounded; dropping the future cancels it.
pub async fn authorize(
    app: &OAuthApp,
    announce: impl FnOnce(&str),
) -> Result<TokenSet, ProviderError> {
    let port = free_port()?;
    let client = app.client(port)?;
    let mut grant = AuthorizationCodeGrant::new().with_pkce();
    for scope in app.provider.scopes() {
        grant = grant.with_scope(scope);
    }
    let (mut url, state) = grant.get_redirect_url(&client);
    if app.provider == OAuthProvider::Google {
        // Without these Google may not return a refresh token.
        url.query_pairs_mut()
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent");
    }
    announce(url.as_str());

    let wait = grant.wait_for_redirection(&client, state);
    let (access_token, refresh_token) = tokio::time::timeout(SIGN_IN_TIMEOUT, wait)
        .await
        .map_err(|_| ProviderError::new(ErrorKind::Auth, "Sign-in timed out. Try again."))?
        .map_err(|e| {
            let text = chain(&e);
            let message = if text.contains("exchange code") {
                format!("The provider rejected the sign-in: {text}")
            } else {
                format!("Sign-in was cancelled or failed: {text}")
            };
            ProviderError::new(ErrorKind::Auth, message)
        })?;
    if refresh_token.is_none() {
        return Err(ProviderError::new(
            ErrorKind::Auth,
            "The provider did not return a refresh token, so the session could not be kept. Check the OAuth client settings.",
        ));
    }
    Ok(TokenSet {
        access_token,
        refresh_token,
        obtained_at: now(),
    })
}

/// Exchange a refresh token for a new access token. A rotated refresh token
/// replaces the old one.
pub async fn refresh(app: &OAuthApp, tokens: &TokenSet) -> Result<TokenSet, ProviderError> {
    let Some(refresh_token) = tokens.refresh_token.as_deref() else {
        return Err(ProviderError::new(
            ErrorKind::Auth,
            "No refresh token: sign in again.",
        ));
    };
    let client = app.client(free_port().unwrap_or(49_152))?;
    let (access_token, rotated) = RefreshAccessToken::new()
        .refresh_access_token(&client, refresh_token)
        .await
        .map_err(|e| {
            // The library boxes the cause without exposing it as a `source`,
            // so the failure kind is only visible through `Debug`. The debug
            // text is inspected here but never shown to the user.
            let text = chain(&e);
            let detail = format!("{e:?}");
            // The HTTP layer reports 4xx answers (invalid_grant, invalid_client)
            // as failed requests, so the status code decides.
            if detail.contains("ServerResponse") || detail.contains("StatusCode(4") {
                ProviderError::new(
                    ErrorKind::Auth,
                    "The sign-in has expired or was revoked: sign in again.",
                )
            } else {
                ProviderError::new(
                    ErrorKind::Network,
                    format!("cannot reach the sign-in server: {text}"),
                )
            }
        })?;
    Ok(TokenSet {
        access_token,
        refresh_token: rotated.or_else(|| tokens.refresh_token.clone()),
        obtained_at: now(),
    })
}

pub fn token_key(account: &str) -> String {
    format!("{account}#oauth-tokens")
}

pub fn secret_key(account: &str) -> String {
    format!("{account}#oauth-client-secret")
}

pub fn save_tokens(
    creds: &dyn CredentialStore,
    account: &str,
    tokens: &TokenSet,
) -> crate::credentials::Persistence {
    // Serializing plain strings and integers cannot fail.
    let json = serde_json::to_string(tokens).unwrap_or_default();
    creds.set(&token_key(account), &json)
}

pub fn load_tokens(creds: &dyn CredentialStore, account: &str) -> Option<TokenSet> {
    serde_json::from_str(&creds.get(&token_key(account))?).ok()
}

pub fn forget(creds: &dyn CredentialStore, account: &str) {
    creds.delete(&token_key(account));
    creds.delete(&secret_key(account));
}

/// Hands out valid access tokens, refreshing and persisting as needed.
pub struct TokenManager {
    account: String,
    app: OAuthApp,
    creds: Arc<dyn CredentialStore>,
    tokens: Mutex<TokenSet>,
}

impl TokenManager {
    pub fn new(
        account: &str,
        app: OAuthApp,
        creds: Arc<dyn CredentialStore>,
        tokens: TokenSet,
    ) -> Self {
        Self {
            account: account.to_string(),
            app,
            creds,
            tokens: Mutex::new(tokens),
        }
    }

    /// A usable access token. `force` renews it even if it looks fresh (after
    /// the server rejected it).
    pub async fn access_token(&self, force: bool) -> Result<String, ProviderError> {
        let mut tokens = self.tokens.lock().await;
        if force || tokens.is_stale(now()) {
            let renewed = refresh(&self.app, &tokens).await?;
            save_tokens(self.creds.as_ref(), &self.account, &renewed);
            *tokens = renewed;
        }
        Ok(tokens.access_token.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::testing::{callback, token_server};
    use super::*;
    use crate::credentials::MemoryCredentials;

    fn app(token_url: &str) -> OAuthApp {
        OAuthApp {
            provider: OAuthProvider::Microsoft,
            client_id: "client-123".into(),
            client_secret: None,
            endpoints: Endpoints {
                auth_url: "https://login.example.test/authorize".into(),
                token_url: token_url.into(),
            },
        }
    }

    #[tokio::test]
    async fn full_sign_in_uses_pkce_state_and_scopes() {
        let (token_url, _) = token_server(200).await;
        let app = app(&token_url);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let flow = {
            let app = app.clone();
            tokio::spawn(async move { authorize(&app, |url| drop(tx.send(url.to_string()))).await })
        };
        let url = rx.await.unwrap();
        let parsed = url::Url::parse(&url).unwrap();
        let pairs: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(pairs["client_id"], "client-123");
        assert_eq!(pairs["code_challenge_method"], "S256");
        assert!(
            pairs["scope"].contains("IMAP.AccessAsUser.All")
                && pairs["scope"].contains("offline_access")
        );
        assert!(pairs["redirect_uri"].starts_with("http://localhost:"));
        callback(&url, |state| format!("code=the-code&state={state}")).await;
        let tokens = flow.await.unwrap().unwrap();
        assert_eq!(tokens.access_token, "access-1");
        assert_eq!(tokens.refresh_token.as_deref(), Some("refresh-1"));
        assert!(!format!("{tokens:?}").contains("access-1"));
    }

    #[tokio::test]
    async fn rejects_a_forged_state() {
        let (token_url, hits) = token_server(200).await;
        let app = app(&token_url);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let flow = {
            let app = app.clone();
            tokio::spawn(async move { authorize(&app, |url| drop(tx.send(url.to_string()))).await })
        };
        let url = rx.await.unwrap();
        callback(&url, |_| "code=the-code&state=forged".to_string()).await;
        let error = flow.await.unwrap().unwrap_err();
        assert_eq!(error.kind, ErrorKind::Auth);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "no token request after a bad state"
        );
    }

    #[tokio::test]
    async fn denied_consent_is_reported() {
        let (token_url, _) = token_server(200).await;
        let app = app(&token_url);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let flow = {
            let app = app.clone();
            tokio::spawn(async move { authorize(&app, |url| drop(tx.send(url.to_string()))).await })
        };
        let url = rx.await.unwrap();
        callback(&url, |state| format!("error=access_denied&state={state}")).await;
        let error = flow.await.unwrap().unwrap_err();
        assert!(error.message.contains("cancelled or failed"));
    }

    #[tokio::test]
    async fn refresh_rotates_tokens_and_manager_persists_them() {
        let (token_url, hits) = token_server(200).await;
        let creds = Arc::new(MemoryCredentials::default());
        let old = TokenSet {
            access_token: "access-0".into(),
            refresh_token: Some("refresh-0".into()),
            obtained_at: 0,
        };
        let manager = TokenManager::new("acc", app(&token_url), creds.clone(), old);
        assert_eq!(
            manager.access_token(false).await.unwrap(),
            "access-2",
            "stale token is renewed"
        );
        let stored = load_tokens(creds.as_ref(), "acc").unwrap();
        assert_eq!(stored.refresh_token.as_deref(), Some("refresh-2"));
        // A fresh token is reused without another request.
        assert_eq!(manager.access_token(false).await.unwrap(), "access-2");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(manager.access_token(true).await.unwrap(), "access-2");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn revoked_refresh_token_is_an_auth_error_and_unreachable_server_is_network() {
        let (token_url, _) = token_server(400).await;
        let tokens = TokenSet {
            access_token: "a".into(),
            refresh_token: Some("r".into()),
            obtained_at: 0,
        };
        let error = refresh(&app(&token_url), &tokens).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Auth, "{}", error.message);

        let dead = refresh(&app("http://127.0.0.1:1/token"), &tokens)
            .await
            .unwrap_err();
        assert_eq!(dead.kind, ErrorKind::Network);

        let no_refresh = TokenSet {
            refresh_token: None,
            ..tokens
        };
        assert_eq!(
            refresh(&app(&token_url), &no_refresh)
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Auth
        );
    }

    #[test]
    fn staleness_and_storage() {
        let tokens = TokenSet {
            access_token: "a".into(),
            refresh_token: None,
            obtained_at: 1000,
        };
        assert!(!tokens.is_stale(1000 + 60));
        assert!(tokens.is_stale(1000 + 3600));
        let creds = MemoryCredentials::default();
        save_tokens(&creds, "x", &tokens);
        assert_eq!(load_tokens(&creds, "x"), Some(tokens));
        forget(&creds, "x");
        assert_eq!(load_tokens(&creds, "x"), None);
    }

    #[test]
    fn provider_scopes_match_the_mail_protocols() {
        assert_eq!(OAuthProvider::Google.scopes(), ["https://mail.google.com/"]);
        assert!(
            OAuthProvider::Microsoft
                .scopes()
                .iter()
                .any(|s| s.contains("SMTP.Send"))
        );
    }
}

/// Fakes shared by unit tests and the application tests: a token endpoint and
/// a stand-in for the user's browser.
#[cfg(test)]
pub(crate) mod testing {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener as AsyncListener, TcpStream};

    /// Minimal token endpoint. Returns (base url, request counter).
    pub async fn token_server(refresh_status: u16) -> (String, Arc<AtomicUsize>) {
        let listener = AsyncListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let counter = counter.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let n = stream.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf).to_string();
                        if let Some(split) = text.find("\r\n\r\n") {
                            let length = text[..split]
                                .lines()
                                .find_map(|l| {
                                    l.to_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if buf.len() >= split + 4 + length {
                                break;
                            }
                        }
                    }
                    counter.fetch_add(1, Ordering::SeqCst);
                    let request = String::from_utf8_lossy(&buf).to_string();
                    let (status, body) = if request.contains("grant_type=refresh_token") {
                        if refresh_status == 200 {
                            (
                                200,
                                r#"{"access_token":"access-2","token_type":"Bearer","refresh_token":"refresh-2","expires_in":3600}"#,
                            )
                        } else {
                            (400, r#"{"error":"invalid_grant"}"#)
                        }
                    } else if request.contains("code_verifier=")
                        && request.contains("code=the-code")
                    {
                        (
                            200,
                            r#"{"access_token":"access-1","token_type":"Bearer","refresh_token":"refresh-1","expires_in":3600}"#,
                        )
                    } else {
                        (400, r#"{"error":"invalid_request"}"#)
                    };
                    let reply = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });
        (url, hits)
    }

    /// Play the browser: follow the redirect with the given code and state override.
    pub async fn callback(url: &str, query: impl Fn(&str) -> String) {
        let parsed = url::Url::parse(url).unwrap();
        let get = |name: &str| {
            parsed
                .query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
                .unwrap()
        };
        let redirect = url::Url::parse(&get("redirect_uri")).unwrap();
        let mut stream = TcpStream::connect(("localhost", redirect.port().unwrap())).await;
        for _ in 0..50 {
            if stream.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            stream = TcpStream::connect(("localhost", redirect.port().unwrap())).await;
        }
        let mut stream = stream.unwrap();
        let request = format!(
            "GET /?{} HTTP/1.1\r\nHost: localhost\r\n\r\n",
            query(&get("state"))
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut sink = Vec::new();
        let _ = stream.read_to_end(&mut sink).await;
    }
}
