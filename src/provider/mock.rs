//! In-memory provider used by tests and the `--demo` mode.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use async_trait::async_trait;

use super::{
    ErrorKind, FlagKind, FolderStatus, MailProvider, ProviderError, ProviderResult, RemoteHeader,
    SendRequest,
};
use crate::model::FolderRole;

#[derive(Clone, Debug)]
pub struct MockMessage {
    pub header: RemoteHeader,
    pub raw: Vec<u8>,
}

#[derive(Default)]
struct State {
    folders: BTreeMap<String, (FolderRole, u32, Vec<MockMessage>)>,
    next_uid: u32,
    sent: Vec<SendRequest>,
    fail_next: Vec<ProviderError>,
    check_error: Option<ProviderError>,
    operations: Vec<String>,
}

/// Scriptable fake server.
#[derive(Default)]
pub struct MockProvider {
    state: Mutex<State>,
}

impl MockProvider {
    pub fn new() -> Self {
        let provider = Self::default();
        provider.state().next_uid = 1;
        provider
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn add_folder(&self, name: &str, role: FolderRole, uid_validity: u32) {
        self.state()
            .folders
            .insert(name.to_string(), (role, uid_validity, Vec::new()));
    }

    /// Add a message and return its UID.
    pub fn add_message(&self, folder: &str, mut header: RemoteHeader, raw: &[u8]) -> u32 {
        let mut state = self.state();
        header.uid = state.next_uid;
        state.next_uid += 1;
        let uid = header.uid;
        if let Some((_, _, messages)) = state.folders.get_mut(folder) {
            messages.push(MockMessage {
                header,
                raw: raw.to_vec(),
            });
        }
        uid
    }

    pub fn remove_message(&self, folder: &str, uid: u32) {
        if let Some((_, _, messages)) = self.state().folders.get_mut(folder) {
            messages.retain(|m| m.header.uid != uid);
        }
    }

    pub fn set_uid_validity(&self, folder: &str, value: u32) {
        if let Some(entry) = self.state().folders.get_mut(folder) {
            entry.1 = value;
        }
    }

    /// Make the next call fail with this error (queued, consumed in order).
    pub fn fail_next(&self, error: ProviderError) {
        self.state().fail_next.push(error);
    }

    pub fn fail_check(&self, error: ProviderError) {
        self.state().check_error = Some(error);
    }

    pub fn state_clear_check(&self) {
        self.state().check_error = None;
    }

    pub fn sent(&self) -> Vec<SendRequest> {
        self.state().sent.clone()
    }

    pub fn messages(&self, folder: &str) -> Vec<MockMessage> {
        self.state()
            .folders
            .get(folder)
            .map(|f| f.2.clone())
            .unwrap_or_default()
    }

    pub fn operations(&self) -> Vec<String> {
        self.state().operations.clone()
    }

    fn begin(&self, operation: String) -> ProviderResult<MutexGuard<'_, State>> {
        let mut state = self.state();
        state.operations.push(operation);
        if state.fail_next.is_empty() {
            Ok(state)
        } else {
            Err(state.fail_next.remove(0))
        }
    }
}

fn missing(what: &str) -> ProviderError {
    ProviderError::new(ErrorKind::Rejected, format!("{what} does not exist"))
}

#[async_trait]
impl MailProvider for MockProvider {
    async fn check(&self) -> ProviderResult<()> {
        let state = self.begin("check".into())?;
        match &state.check_error {
            Some(err) => Err(err.clone()),
            None => Ok(()),
        }
    }

    async fn list_folders(&self) -> ProviderResult<Vec<(String, FolderRole)>> {
        let state = self.begin("list_folders".into())?;
        Ok(state
            .folders
            .iter()
            .map(|(n, f)| (n.clone(), f.0))
            .collect())
    }

    async fn folder_status(&self, folder: &str) -> ProviderResult<FolderStatus> {
        let state = self.begin(format!("status {folder}"))?;
        let (_, validity, messages) = state.folders.get(folder).ok_or_else(|| missing(folder))?;
        Ok(FolderStatus {
            uid_validity: *validity,
            uid_next: messages.iter().map(|m| m.header.uid).max().unwrap_or(0) + 1,
            exists: messages.len() as u32,
        })
    }

    async fn fetch_page(
        &self,
        folder: &str,
        page: usize,
        page_size: usize,
    ) -> ProviderResult<Vec<RemoteHeader>> {
        let state = self.begin(format!("page {folder} {page}"))?;
        let (_, _, messages) = state.folders.get(folder).ok_or_else(|| missing(folder))?;
        let mut headers: Vec<RemoteHeader> = messages.iter().map(|m| m.header.clone()).collect();
        headers.sort_by(|a, b| b.date.cmp(&a.date).then(b.uid.cmp(&a.uid)));
        Ok(headers
            .into_iter()
            .skip(page * page_size)
            .take(page_size)
            .collect())
    }

    async fn fetch_raw(&self, folder: &str, uid: u32) -> ProviderResult<Vec<u8>> {
        let state = self.begin(format!("raw {folder} {uid}"))?;
        let (_, _, messages) = state.folders.get(folder).ok_or_else(|| missing(folder))?;
        messages
            .iter()
            .find(|m| m.header.uid == uid)
            .map(|m| m.raw.clone())
            .ok_or_else(|| missing("message"))
    }

    async fn set_flag(
        &self,
        folder: &str,
        uid: u32,
        flag: FlagKind,
        value: bool,
    ) -> ProviderResult<()> {
        let mut state = self.begin(format!("flag {folder} {uid} {flag:?}={value}"))?;
        let (_, _, messages) = state
            .folders
            .get_mut(folder)
            .ok_or_else(|| missing(folder))?;
        let message = messages
            .iter_mut()
            .find(|m| m.header.uid == uid)
            .ok_or_else(|| missing("message"))?;
        match flag {
            FlagKind::Seen => message.header.flags.seen = value,
            FlagKind::Flagged => message.header.flags.flagged = value,
            FlagKind::Answered => message.header.flags.answered = value,
        }
        Ok(())
    }

    async fn move_message(&self, folder: &str, uid: u32, destination: &str) -> ProviderResult<()> {
        let mut state = self.begin(format!("move {folder} {uid} {destination}"))?;
        if !state.folders.contains_key(destination) {
            return Err(missing(destination));
        }
        let (_, _, source) = state
            .folders
            .get_mut(folder)
            .ok_or_else(|| missing(folder))?;
        let position = source
            .iter()
            .position(|m| m.header.uid == uid)
            .ok_or_else(|| missing("message"))?;
        let mut message = source.remove(position);
        let new_uid = state.next_uid;
        state.next_uid += 1;
        message.header.uid = new_uid;
        if let Some((_, _, target)) = state.folders.get_mut(destination) {
            target.push(message);
        }
        Ok(())
    }

    async fn expunge_message(&self, folder: &str, uid: u32) -> ProviderResult<()> {
        let mut state = self.begin(format!("expunge {folder} {uid}"))?;
        let (_, _, messages) = state
            .folders
            .get_mut(folder)
            .ok_or_else(|| missing(folder))?;
        messages.retain(|m| m.header.uid != uid);
        Ok(())
    }

    async fn append(&self, folder: &str, raw: &[u8], seen: bool) -> ProviderResult<()> {
        let mut state = self.begin(format!("append {folder}"))?;
        let uid = state.next_uid;
        state.next_uid += 1;
        let header = RemoteHeader {
            uid,
            subject: String::from_utf8_lossy(raw)
                .lines()
                .find_map(|l| l.strip_prefix("Subject: ").map(String::from))
                .unwrap_or_default(),
            flags: crate::model::Flags {
                seen,
                ..Default::default()
            },
            ..Default::default()
        };
        let (_, _, messages) = state
            .folders
            .get_mut(folder)
            .ok_or_else(|| missing(folder))?;
        messages.push(MockMessage {
            header,
            raw: raw.to_vec(),
        });
        Ok(())
    }

    async fn send(&self, request: &SendRequest) -> ProviderResult<()> {
        let mut state = self.begin("send".into())?;
        state.sent.push(request.clone());
        Ok(())
    }
}
