//! Account setup and settings forms.

use anyhow::{Result, bail};
use ratatui_textarea::TextArea;

use super::field::TextField;
use crate::config::{
    AccountConfig, AuthMethod, PRESETS, Security, ServerConfig, Settings, account_id_for,
};
use crate::oauth::OAuthSettings;

/// The secret collected by the form, to be stored after a successful test.
/// `Debug` is hand-written so secrets cannot leak into logs or panics.
pub enum FormSecret {
    Password(String),
    /// Browser sign-in; the client secret is optional (Google needs one).
    OAuth {
        client_secret: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormField {
    Preset,
    Auth,
    Email,
    Name,
    Username,
    Password,
    ClientId,
    ClientSecret,
    ImapHost,
    ImapPort,
    ImapSecurity,
    SmtpHost,
    SmtpPort,
    SmtpSecurity,
    Submit,
}

impl std::fmt::Debug for FormSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Password(_) => "FormSecret::Password(..)",
            Self::OAuth { .. } => "FormSecret::OAuth { .. }",
        })
    }
}

impl FormField {
    pub const ORDER: [FormField; 15] = [
        Self::Preset,
        Self::Auth,
        Self::Email,
        Self::Name,
        Self::Username,
        Self::Password,
        Self::ClientId,
        Self::ClientSecret,
        Self::ImapHost,
        Self::ImapPort,
        Self::ImapSecurity,
        Self::SmtpHost,
        Self::SmtpPort,
        Self::SmtpSecurity,
        Self::Submit,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Preset => "Provider",
            Self::Auth => "Sign in with",
            Self::ClientId => "OAuth client ID",
            Self::ClientSecret => "Client secret",
            Self::Email => "Email address",
            Self::Name => "Your name",
            Self::Username => "Username",
            Self::Password => "Password",
            Self::ImapHost => "IMAP server",
            Self::ImapPort => "IMAP port",
            Self::ImapSecurity => "IMAP security",
            Self::SmtpHost => "SMTP server",
            Self::SmtpPort => "SMTP port",
            Self::SmtpSecurity => "SMTP security",
            Self::Submit => "",
        }
    }
}

pub struct AccountForm {
    pub preset: usize,
    pub email: TextField,
    pub name: TextField,
    pub username: TextField,
    pub password: TextField,
    /// Use browser sign-in (OAuth 2.0) instead of a password.
    pub oauth: bool,
    pub client_id: TextField,
    pub client_secret: TextField,
    pub imap_host: TextField,
    pub imap_port: TextField,
    pub imap_security: Security,
    pub smtp_host: TextField,
    pub smtp_port: TextField,
    pub smtp_security: Security,
    pub save_sent_copy: bool,
    pub focus: FormField,
    pub error: Option<String>,
    pub testing: bool,
    username_edited: bool,
}

impl Default for AccountForm {
    fn default() -> Self {
        let mut form = Self {
            preset: 0,
            email: TextField::default(),
            name: TextField::default(),
            username: TextField::default(),
            password: TextField::masked(),
            oauth: false,
            client_id: TextField::default(),
            client_secret: TextField::masked(),
            imap_host: TextField::default(),
            imap_port: TextField::new("993"),
            imap_security: Security::Tls,
            smtp_host: TextField::default(),
            smtp_port: TextField::new("465"),
            smtp_security: Security::Tls,
            save_sent_copy: true,
            focus: FormField::Email,
            error: None,
            testing: false,
            username_edited: false,
        };
        form.apply_preset(0);
        form
    }
}

impl AccountForm {
    pub fn text_field(&mut self, field: FormField) -> Option<&mut TextField> {
        match field {
            FormField::Email => Some(&mut self.email),
            FormField::Name => Some(&mut self.name),
            FormField::Username => Some(&mut self.username),
            FormField::Password => Some(&mut self.password),
            FormField::ClientId => Some(&mut self.client_id),
            FormField::ClientSecret => Some(&mut self.client_secret),
            FormField::ImapHost => Some(&mut self.imap_host),
            FormField::ImapPort => Some(&mut self.imap_port),
            FormField::SmtpHost => Some(&mut self.smtp_host),
            FormField::SmtpPort => Some(&mut self.smtp_port),
            FormField::Preset
            | FormField::Auth
            | FormField::ImapSecurity
            | FormField::SmtpSecurity
            | FormField::Submit => None,
        }
    }

    pub fn focused_text(&mut self) -> Option<&mut TextField> {
        let focus = self.focus;
        self.text_field(focus)
    }

    /// Fields that apply to the chosen sign-in method.
    pub fn is_visible(&self, field: FormField) -> bool {
        match field {
            FormField::Password => !self.oauth,
            FormField::ClientId | FormField::ClientSecret => self.oauth,
            _ => true,
        }
    }

    pub fn move_focus(&mut self, delta: isize) {
        let order = FormField::ORDER;
        let len = order.len() as isize;
        let mut index = order.iter().position(|f| *f == self.focus).unwrap_or(0) as isize;
        for _ in 0..order.len() {
            index = (index + delta).rem_euclid(len);
            if self.is_visible(order[index as usize]) {
                break;
            }
        }
        self.focus = order[index as usize];
    }

    /// Switch between password and browser sign-in. Browser sign-in exists
    /// only for presets with a known OAuth provider.
    pub fn toggle_auth(&mut self) -> Result<()> {
        if self.oauth {
            self.oauth = false;
            return Ok(());
        }
        if PRESETS[self.preset].oauth.is_none() {
            bail!("Browser sign-in is available for the Gmail and Outlook / Microsoft 365 presets");
        }
        self.oauth = true;
        Ok(())
    }

    /// Called after the email field changes so the username follows it until
    /// the user edits the username themselves.
    pub fn sync_username(&mut self) {
        if self.focus == FormField::Username {
            self.username_edited = true;
        } else if !self.username_edited {
            let email = self.email.text().to_string();
            self.username.set(email);
        }
    }

    pub fn cycle_preset(&mut self, delta: isize) {
        let next = (self.preset as isize + delta).rem_euclid(PRESETS.len() as isize) as usize;
        self.apply_preset(next);
    }

    pub fn apply_preset(&mut self, index: usize) {
        self.preset = index;
        let preset = &PRESETS[index];
        if index != 0 {
            self.imap_host.set(preset.imap_host);
            self.imap_port.set("993");
            self.imap_security = Security::Tls;
            self.smtp_host.set(preset.smtp_host);
            self.smtp_port.set(preset.smtp_port.to_string());
            self.smtp_security = preset.smtp_security;
        }
        self.save_sent_copy = preset.save_sent_copy;
        if preset.oauth.is_none() {
            self.oauth = false;
        }
    }

    /// Flip a security setting and move the port to the matching default when
    /// the port was still at the other mode's default.
    pub fn toggle_security(&mut self, field: FormField) {
        match field {
            FormField::ImapSecurity => {
                let old = default_port(false, self.imap_security);
                self.imap_security = self.imap_security.toggle();
                if self.imap_port.text() == old.to_string() {
                    self.imap_port
                        .set(default_port(false, self.imap_security).to_string());
                }
            }
            FormField::SmtpSecurity => {
                let old = default_port(true, self.smtp_security);
                self.smtp_security = self.smtp_security.toggle();
                if self.smtp_port.text() == old.to_string() {
                    self.smtp_port
                        .set(default_port(true, self.smtp_security).to_string());
                }
            }
            _ => {}
        }
    }

    /// Validate the form. Returns the account and the password to store.
    pub fn to_account(&self) -> Result<(AccountConfig, FormSecret)> {
        let port = |text: &str, name: &str| -> Result<u16> {
            match text.trim().parse::<u16>() {
                Ok(p) if p > 0 => Ok(p),
                _ => bail!("{name} port must be a number between 1 and 65535"),
            }
        };
        let email = self.email.text().trim().to_string();
        let username = if self.username.text().trim().is_empty() {
            email.clone()
        } else {
            self.username.text().trim().to_string()
        };
        let (auth, secret) = if self.oauth {
            let Some(provider) = PRESETS[self.preset].oauth else {
                bail!("Browser sign-in is not available for this provider");
            };
            let client_id = self.client_id.text().trim().to_string();
            if client_id.is_empty() {
                bail!(
                    "Enter the OAuth client ID of your {} app registration",
                    provider.label()
                );
            }
            let client_secret = self.client_secret.text().trim().to_string();
            (
                AuthMethod::Oauth2(OAuthSettings {
                    provider,
                    client_id,
                }),
                FormSecret::OAuth {
                    client_secret: (!client_secret.is_empty()).then_some(client_secret),
                },
            )
        } else {
            if self.password.is_empty() {
                bail!("Password is required (use an app password where the provider offers one)");
            }
            (
                AuthMethod::Password,
                FormSecret::Password(self.password.text().to_string()),
            )
        };
        let name = self.name.text().trim();
        let account = AccountConfig {
            id: account_id_for(&email),
            email,
            display_name: (!name.is_empty()).then(|| name.to_string()),
            imap: ServerConfig {
                host: self.imap_host.text().trim().to_string(),
                port: port(self.imap_port.text(), "IMAP")?,
                security: self.imap_security,
                username: username.clone(),
            },
            smtp: ServerConfig {
                host: self.smtp_host.text().trim().to_string(),
                port: port(self.smtp_port.text(), "SMTP")?,
                security: self.smtp_security,
                username,
            },
            auth,
            signature: None,
            save_sent_copy: self.save_sent_copy,
        };
        account.validate()?;
        Ok((account, secret))
    }
}

fn default_port(smtp: bool, security: Security) -> u16 {
    match (smtp, security) {
        (false, Security::Tls) => 993,
        (false, Security::StartTls) => 143,
        (true, Security::Tls) => 465,
        (true, Security::StartTls) => 587,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsField {
    SyncInterval,
    PageSize,
    Downloads,
    Signature,
}

impl SettingsField {
    pub const ORDER: [SettingsField; 4] = [
        Self::SyncInterval,
        Self::PageSize,
        Self::Downloads,
        Self::Signature,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::SyncInterval => "Sync interval (seconds, 0 = manual)",
            Self::PageSize => "Messages per page",
            Self::Downloads => "Attachment folder",
            Self::Signature => "Signature",
        }
    }
}

pub struct SettingsForm {
    pub sync_interval: TextField,
    pub page_size: TextField,
    pub downloads: TextField,
    pub signature: TextArea<'static>,
    pub focus: SettingsField,
    pub error: Option<String>,
}

impl SettingsForm {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            sync_interval: TextField::new(settings.sync_interval_secs.to_string()),
            page_size: TextField::new(settings.page_size.to_string()),
            downloads: TextField::new(
                settings
                    .downloads_dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
            ),
            signature: TextArea::new(settings.signature.lines().map(String::from).collect()),
            focus: SettingsField::SyncInterval,
            error: None,
        }
    }

    pub fn text_field(&mut self, field: SettingsField) -> Option<&mut TextField> {
        match field {
            SettingsField::SyncInterval => Some(&mut self.sync_interval),
            SettingsField::PageSize => Some(&mut self.page_size),
            SettingsField::Downloads => Some(&mut self.downloads),
            SettingsField::Signature => None,
        }
    }

    pub fn move_focus(&mut self, delta: isize) {
        let order = SettingsField::ORDER;
        let index = order.iter().position(|f| *f == self.focus).unwrap_or(0) as isize;
        self.focus = order[(index + delta).rem_euclid(order.len() as isize) as usize];
    }

    /// Apply the form onto settings, validating every value.
    pub fn apply(&self, settings: &mut Settings) -> Result<()> {
        let interval: u64 = self
            .sync_interval
            .text()
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("Sync interval must be a whole number of seconds"))?;
        if interval != 0 && interval < 30 {
            bail!("Sync interval must be 0 (manual) or at least 30 seconds");
        }
        let page_size: usize = self
            .page_size
            .text()
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("Messages per page must be a number"))?;
        if !(20..=500).contains(&page_size) {
            bail!("Messages per page must be between 20 and 500");
        }
        settings.sync_interval_secs = interval;
        settings.page_size = page_size;
        let downloads = self.downloads.text().trim();
        settings.downloads_dir =
            (!downloads.is_empty()).then(|| crate::attachments::expand_home(downloads));
        settings.signature = self.signature.lines().join("\n").trim_end().to_string();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled() -> AccountForm {
        let mut form = AccountForm::default();
        form.email.set("me@example.com");
        form.sync_username();
        form.password.set("app-password");
        form.imap_host.set("imap.example.com");
        form.smtp_host.set("smtp.example.com");
        form
    }

    #[test]
    fn builds_an_account_from_the_form() {
        let (account, secret) = filled().to_account().unwrap();
        assert_eq!(account.id, "me_example_com");
        assert_eq!(account.imap.username, "me@example.com");
        assert_eq!(account.smtp.port, 465);
        assert!(matches!(secret, FormSecret::Password(p) if p == "app-password"));
    }

    #[test]
    fn rejects_bad_input_with_clear_messages() {
        let mut form = filled();
        form.password.clear();
        assert!(
            form.to_account()
                .unwrap_err()
                .to_string()
                .contains("Password")
        );
        let mut form = filled();
        form.imap_port.set("abc");
        assert!(
            form.to_account()
                .unwrap_err()
                .to_string()
                .contains("IMAP port")
        );
        let mut form = filled();
        form.email.set("nope");
        assert!(form.to_account().is_err());
    }

    #[test]
    fn oauth_needs_a_supported_preset_and_client_id() {
        let mut form = filled();
        assert!(
            form.toggle_auth().is_err(),
            "custom preset has no OAuth provider"
        );
        form.cycle_preset(1);
        form.toggle_auth().unwrap();
        form.password.clear();
        assert!(
            form.to_account()
                .unwrap_err()
                .to_string()
                .contains("client ID")
        );
        form.client_id.set("abc.apps.example");
        let (account, secret) = form.to_account().unwrap();
        assert!(
            matches!(account.auth, AuthMethod::Oauth2(ref o) if o.client_id == "abc.apps.example")
        );
        assert!(matches!(
            secret,
            FormSecret::OAuth {
                client_secret: None
            }
        ));
        // Focus skips the hidden password field and visits the OAuth fields.
        form.focus = FormField::Name;
        form.move_focus(1);
        form.move_focus(1);
        assert_eq!(form.focus, FormField::ClientId);
        // Changing to a preset without OAuth turns it off again.
        form.cycle_preset(3);
        assert!(!form.oauth);
    }

    #[test]
    fn presets_and_security_adjust_ports() {
        let mut form = AccountForm::default();
        form.cycle_preset(1);
        assert_eq!(form.imap_host.text(), "imap.gmail.com");
        assert!(!form.save_sent_copy);
        form.toggle_security(FormField::SmtpSecurity);
        assert_eq!(form.smtp_port.text(), "587");
        form.smtp_port.set("2525");
        form.toggle_security(FormField::SmtpSecurity);
        assert_eq!(form.smtp_port.text(), "2525");
    }

    #[test]
    fn settings_validate() {
        let mut settings = Settings::default();
        let mut form = SettingsForm::from_settings(&settings);
        form.page_size.set("10");
        assert!(form.apply(&mut settings).is_err());
        form.page_size.set("50");
        form.sync_interval.set("10");
        assert!(form.apply(&mut settings).is_err());
        form.sync_interval.set("0");
        form.apply(&mut settings).unwrap();
        assert_eq!(settings.page_size, 50);
        assert_eq!(settings.sync_interval_secs, 0);
    }
}
