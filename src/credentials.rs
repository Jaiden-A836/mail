//! Credential storage backed by the operating system keyring.
//!
//! Passwords are never written to the config file, the cache database or logs.
//! When no keyring is available the secret is held in memory for the current
//! session only and the caller is told so.

use std::collections::HashMap;
use std::sync::Mutex;

const SERVICE: &str = "mail-tui";

/// Where a secret ended up after `set`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Persistence {
    /// Stored in the OS credential store.
    Keyring,
    /// Kept in memory until the application exits.
    SessionOnly,
}

pub trait CredentialStore: Send + Sync {
    fn get(&self, account: &str) -> Option<String>;
    fn set(&self, account: &str, secret: &str) -> Persistence;
    fn delete(&self, account: &str);
}

/// OS keyring with an in-memory session fallback.
#[derive(Default)]
pub struct SystemCredentials {
    session: Mutex<HashMap<String, String>>,
}

impl SystemCredentials {
    pub fn new() -> Self {
        Self::default()
    }

    fn entry(account: &str) -> keyring::Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, account)
    }

    fn session(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.session.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl CredentialStore for SystemCredentials {
    fn get(&self, account: &str) -> Option<String> {
        if let Some(secret) = self.session().get(account) {
            return Some(secret.clone());
        }
        Self::entry(account).ok()?.get_password().ok()
    }

    fn set(&self, account: &str, secret: &str) -> Persistence {
        let stored = Self::entry(account).and_then(|entry| entry.set_password(secret));
        match stored {
            Ok(()) => {
                self.session().remove(account);
                Persistence::Keyring
            }
            Err(_) => {
                self.session()
                    .insert(account.to_string(), secret.to_string());
                Persistence::SessionOnly
            }
        }
    }

    fn delete(&self, account: &str) {
        self.session().remove(account);
        if let Ok(entry) = Self::entry(account) {
            // A missing entry is the desired end state; other failures leave
            // an orphaned secret the user can remove from their keyring.
            let _ = entry.delete_credential();
        }
    }
}

/// In-memory store for tests.
#[derive(Default)]
pub struct MemoryCredentials {
    secrets: Mutex<HashMap<String, String>>,
}

impl CredentialStore for MemoryCredentials {
    fn get(&self, account: &str) -> Option<String> {
        self.secrets.lock().ok()?.get(account).cloned()
    }

    fn set(&self, account: &str, secret: &str) -> Persistence {
        if let Ok(mut secrets) = self.secrets.lock() {
            secrets.insert(account.to_string(), secret.to_string());
        }
        Persistence::SessionOnly
    }

    fn delete(&self, account: &str) {
        if let Ok(mut secrets) = self.secrets.lock() {
            secrets.remove(account);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_round_trip() {
        let store = MemoryCredentials::default();
        assert_eq!(store.get("a"), None);
        store.set("a", "secret");
        assert_eq!(store.get("a").as_deref(), Some("secret"));
        store.delete("a");
        assert_eq!(store.get("a"), None);
    }
}
