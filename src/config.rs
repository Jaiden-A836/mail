//! Account and application configuration, persisted as TOML.
//!
//! Secrets never appear here; passwords live in the credential store.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::model::AccountId;
use crate::oauth::{OAuthProvider, OAuthSettings};

/// Transport security. Plaintext connections are deliberately unsupported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// TLS from the first byte (IMAP 993, SMTP 465).
    #[default]
    Tls,
    /// Upgrade a plain connection with STARTTLS (SMTP 587).
    StartTls,
}

impl Security {
    pub fn toggle(self) -> Self {
        match self {
            Self::Tls => Self::StartTls,
            Self::StartTls => Self::Tls,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tls => "TLS",
            Self::StartTls => "STARTTLS",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub security: Security,
    pub username: String,
}

/// How an account authenticates. Secrets are never stored here.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "lowercase")]
pub enum AuthMethod {
    /// Password or app password kept in the credential store.
    #[default]
    Password,
    /// Browser sign-in; tokens are kept in the credential store.
    Oauth2(OAuthSettings),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountConfig {
    pub id: AccountId,
    pub email: String,
    pub display_name: Option<String>,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    #[serde(default)]
    pub auth: AuthMethod,
    pub signature: Option<String>,
    /// Append a copy of sent mail to the Sent folder. Turn off for providers
    /// (such as Gmail) that already store sent mail themselves.
    #[serde(default = "default_true")]
    pub save_sent_copy: bool,
}

fn default_true() -> bool {
    true
}

impl AccountConfig {
    pub fn label(&self) -> &str {
        &self.email
    }

    /// Basic structural validation, run before any network attempt.
    pub fn validate(&self) -> Result<()> {
        if !crate::compose::is_valid_address(&self.email) {
            bail!("'{}' is not a valid email address", self.email);
        }
        for (name, server) in [("IMAP", &self.imap), ("SMTP", &self.smtp)] {
            if server.host.trim().is_empty() {
                bail!("{name} host is required");
            }
            if server.port == 0 {
                bail!("{name} port must be between 1 and 65535");
            }
            if server.username.trim().is_empty() {
                bail!("{name} username is required");
            }
        }
        Ok(())
    }
}

/// Well-known providers used to prefill the setup form. A preset is only a
/// convenience; it does not mean the provider has been verified.
#[derive(Clone, Copy, Debug)]
pub struct Preset {
    pub name: &'static str,
    pub imap_host: &'static str,
    pub smtp_host: &'static str,
    pub smtp_port: u16,
    pub smtp_security: Security,
    pub save_sent_copy: bool,
    /// Browser sign-in (OAuth 2.0) provider for this preset, if any.
    pub oauth: Option<OAuthProvider>,
    pub note: &'static str,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        name: "Custom",
        imap_host: "",
        smtp_host: "",
        smtp_port: 465,
        smtp_security: Security::Tls,
        save_sent_copy: true,
        oauth: None,
        note: "",
    },
    Preset {
        name: "Gmail",
        imap_host: "imap.gmail.com",
        smtp_host: "smtp.gmail.com",
        smtp_port: 465,
        smtp_security: Security::Tls,
        save_sent_copy: false,
        oauth: Some(OAuthProvider::Google),
        note: "App password, or browser sign-in with your own Google OAuth client",
    },
    Preset {
        name: "Outlook / Microsoft 365",
        imap_host: "outlook.office365.com",
        smtp_host: "smtp.office365.com",
        smtp_port: 587,
        smtp_security: Security::StartTls,
        save_sent_copy: false,
        oauth: Some(OAuthProvider::Microsoft),
        note: "Browser sign-in with your own Microsoft Entra app registration",
    },
    Preset {
        name: "iCloud",
        imap_host: "imap.mail.me.com",
        smtp_host: "smtp.mail.me.com",
        smtp_port: 587,
        smtp_security: Security::StartTls,
        save_sent_copy: true,
        oauth: None,
        note: "Requires an app-specific password",
    },
    Preset {
        name: "Fastmail",
        imap_host: "imap.fastmail.com",
        smtp_host: "smtp.fastmail.com",
        smtp_port: 465,
        smtp_security: Security::Tls,
        save_sent_copy: true,
        oauth: None,
        note: "Requires an app password",
    },
    Preset {
        name: "Yahoo",
        imap_host: "imap.mail.yahoo.com",
        smtp_host: "smtp.mail.yahoo.com",
        smtp_port: 465,
        smtp_security: Security::Tls,
        save_sent_copy: true,
        oauth: None,
        note: "Requires an app password",
    },
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Headers fetched per page when syncing a folder.
    pub page_size: usize,
    /// Seconds between background syncs; 0 disables.
    pub sync_interval_secs: u64,
    /// Sidebar width in columns.
    pub sidebar_width: u16,
    /// Message list width as a percentage of the remaining width.
    pub list_percent: u16,
    pub downloads_dir: Option<PathBuf>,
    /// Plain-text signature appended to new messages.
    pub signature: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            page_size: 100,
            sync_interval_secs: 120,
            sidebar_width: 24,
            list_percent: 42,
            downloads_dir: None,
            signature: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub accounts: Vec<AccountConfig>,
}

impl AppConfig {
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("invalid config {}", path.display()))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    /// Write atomically so an interrupted save cannot truncate the config.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        let text = toml::to_string_pretty(self).context("cannot serialize config")?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, text).with_context(|| format!("cannot write {}", tmp.display()))?;
        fs::rename(&tmp, path).with_context(|| format!("cannot replace {}", path.display()))?;
        Ok(())
    }

    pub fn account(&self, id: &str) -> Option<&AccountConfig> {
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn add_account(&mut self, account: AccountConfig) -> Result<()> {
        if self
            .accounts
            .iter()
            .any(|a| a.email.eq_ignore_ascii_case(&account.email))
        {
            bail!("account {} already exists", account.email);
        }
        self.accounts.push(account);
        Ok(())
    }

    pub fn remove_account(&mut self, id: &str) {
        self.accounts.retain(|a| a.id != id);
    }
}

/// Make a filesystem- and key-safe identifier from an email address.
pub fn account_id_for(email: &str) -> AccountId {
    email
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Locations of the configuration file and cache database.
#[derive(Clone, Debug)]
pub struct Paths {
    pub config_file: PathBuf,
    pub database: PathBuf,
}

impl Paths {
    /// Resolve platform directories. `MAIL_CONFIG_DIR` and `MAIL_DATA_DIR`
    /// override them (used by tests and portable installs).
    pub fn discover() -> Result<Self> {
        let config_dir = match std::env::var_os("MAIL_CONFIG_DIR") {
            Some(dir) => PathBuf::from(dir),
            None => dirs::config_dir()
                .context("cannot determine the configuration directory")?
                .join("mail"),
        };
        let data_dir = match std::env::var_os("MAIL_DATA_DIR") {
            Some(dir) => PathBuf::from(dir),
            None => dirs::data_dir()
                .context("cannot determine the data directory")?
                .join("mail"),
        };
        Ok(Self {
            config_file: config_dir.join("config.toml"),
            database: data_dir.join("mail.db"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> AccountConfig {
        AccountConfig {
            id: account_id_for("me@example.com"),
            email: "me@example.com".into(),
            display_name: Some("Me".into()),
            imap: ServerConfig {
                host: "imap.example.com".into(),
                port: 993,
                security: Security::Tls,
                username: "me@example.com".into(),
            },
            smtp: ServerConfig {
                host: "smtp.example.com".into(),
                port: 587,
                security: Security::StartTls,
                username: "me@example.com".into(),
            },
            auth: AuthMethod::Password,
            signature: None,
            save_sent_copy: true,
        }
    }

    #[test]
    fn config_round_trips_without_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut config = AppConfig::default();
        config.add_account(account()).unwrap();
        config.save(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            !text.lines().any(|l| l.trim_start().starts_with("password")),
            "no password key"
        );
        assert_eq!(AppConfig::load(&path).unwrap(), config);
    }

    #[test]
    fn oauth_settings_round_trip_without_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut acct = account();
        acct.auth = AuthMethod::Oauth2(OAuthSettings {
            provider: OAuthProvider::Google,
            client_id: "id-1".into(),
        });
        let config = AppConfig {
            accounts: vec![acct],
            ..Default::default()
        };
        config.save(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("oauth2") && text.contains("id-1"));
        assert!(!text.to_lowercase().contains("token") && !text.to_lowercase().contains("secret"));
        assert_eq!(AppConfig::load(&path).unwrap(), config);
    }

    #[test]
    fn accounts_saved_before_oauth_load_as_password_accounts() {
        let text = r#"
[[accounts]]
id = "a_b_c"
email = "a@b.co"
[accounts.imap]
host = "imap.b.co"
port = 993
security = "tls"
username = "a@b.co"
[accounts.smtp]
host = "smtp.b.co"
port = 465
security = "tls"
username = "a@b.co"
"#;
        let config: AppConfig = toml::from_str(text).unwrap();
        assert_eq!(config.accounts[0].auth, AuthMethod::Password);
        assert!(config.accounts[0].save_sent_copy);
    }

    #[test]
    fn missing_file_yields_default() {
        let dir = tempfile::tempdir().unwrap();
        let config = AppConfig::load(&dir.path().join("none.toml")).unwrap();
        assert!(config.accounts.is_empty());
    }

    #[test]
    fn rejects_duplicates_and_bad_input() {
        let mut config = AppConfig::default();
        config.add_account(account()).unwrap();
        assert!(config.add_account(account()).is_err());
        let mut bad = account();
        bad.imap.port = 0;
        assert!(bad.validate().is_err());
        bad = account();
        bad.email = "nope".into();
        assert!(bad.validate().is_err());
    }
}
