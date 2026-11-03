//! Synchronization and message operations between the provider and the cache.
//!
//! These functions are UI-independent: they take a store and a provider and
//! return plain results. Every mutation is applied locally first only when it
//! can be reverted; a failed server call never leaves the cache claiming the
//! operation succeeded.

use anyhow::Context as _;

use crate::model::{Contact, Flags, Folder, FolderRole, FolderState, MessageSummary};
use crate::provider::{
    ErrorKind, FlagKind, MailProvider, ProviderError, ProviderResult, RemoteHeader, SendRequest,
};
use crate::render::{self, ParsedMessage};
use crate::store::Store;

/// Raw messages above this size are shown but not cached.
pub const MAX_CACHED_BODY: usize = 30 * 1024 * 1024;
const MAX_INDEXED_CHARS: usize = 200_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub new: usize,
    pub removed: usize,
}

/// Failure of a local operation (cache) as opposed to a server operation.
fn local(err: impl std::fmt::Display) -> ProviderError {
    ProviderError::new(ErrorKind::Rejected, format!("local cache error: {err}"))
}

/// Convert a server header into a cache row. Server-supplied text is stripped
/// of terminal control sequences before it is stored or displayed.
fn to_summary(account: &str, folder: &str, header: RemoteHeader) -> MessageSummary {
    let clean = render::clean_line;
    MessageSummary {
        id: 0,
        account: account.to_string(),
        folder: folder.to_string(),
        uid: header.uid,
        message_id: clean(&header.message_id),
        in_reply_to: header.in_reply_to.as_deref().map(clean),
        from: Contact {
            name: header
                .from
                .name
                .as_deref()
                .map(clean)
                .filter(|n| !n.is_empty()),
            address: clean(&header.from.address),
        },
        to: clean(&header.to),
        subject: clean(&header.subject),
        date: header.date,
        flags: header.flags,
        has_attachment: header.has_attachment,
    }
}

/// Refresh the folder list of an account.
pub async fn sync_folders(
    store: &Store,
    account: &str,
    provider: &dyn MailProvider,
) -> ProviderResult<Vec<Folder>> {
    let mut folders = provider.list_folders().await?;
    // A server without any INBOX would be unusable; keep the list as given.
    folders.sort_by(|a, b| a.0.cmp(&b.0));
    store.replace_folders(account, &folders).map_err(local)?;
    store.folders(account).map_err(local)
}

/// Bring the newest page of a folder up to date.
///
/// Fetches one page of headers (never bodies), detects UIDVALIDITY resets and
/// server-side deletions inside the fetched window, and records the
/// checkpoint only after everything succeeded.
pub async fn sync_folder(
    store: &Store,
    account: &str,
    folder: &str,
    provider: &dyn MailProvider,
    page_size: usize,
) -> ProviderResult<SyncReport> {
    let status = provider.folder_status(folder).await?;
    let previous = store.folder_state(account, folder).map_err(local)?;
    let mut report = SyncReport::default();

    if let Some(previous) = previous
        && previous.uid_validity != 0
        && previous.uid_validity != status.uid_validity
    {
        report.removed += store.count_messages(account, folder).map_err(local)?;
        store.clear_folder(account, folder).map_err(local)?;
    }

    if status.exists == 0 {
        report.removed += store.count_messages(account, folder).map_err(local)?;
        store.clear_folder(account, folder).map_err(local)?;
    } else {
        let headers = provider.fetch_page(folder, 0, page_size).await?;
        let window_full = headers.len() >= page_size && status.exists as usize > headers.len();
        let live: Vec<u32> = headers.iter().map(|h| h.uid).collect();
        let floor = live.iter().copied().min().unwrap_or(0);

        let summaries: Vec<MessageSummary> = headers
            .into_iter()
            .map(|h| to_summary(account, folder, h))
            .collect();
        report.new = store.upsert_messages(&summaries).map_err(local)?;

        let stale: Vec<u32> = store
            .cached_uids(account, folder)
            .map_err(local)?
            .into_iter()
            .filter(|uid| !live.contains(uid) && (!window_full || *uid >= floor))
            .collect();
        report.removed += stale.len();
        store
            .delete_by_uids(account, folder, &stale)
            .map_err(local)?;
    }

    store
        .set_folder_state(
            account,
            folder,
            FolderState {
                uid_validity: status.uid_validity,
                uid_next: status.uid_next,
            },
        )
        .map_err(local)?;
    Ok(report)
}

/// Fetch an older page of headers ("load more"). Returns how many were new.
pub async fn load_page(
    store: &Store,
    account: &str,
    folder: &str,
    provider: &dyn MailProvider,
    page: usize,
    page_size: usize,
) -> ProviderResult<usize> {
    let headers = provider.fetch_page(folder, page, page_size).await?;
    let summaries: Vec<MessageSummary> = headers
        .into_iter()
        .map(|h| to_summary(account, folder, h))
        .collect();
    store.upsert_messages(&summaries).map_err(local)
}

/// Return the raw message, from the cache when possible, and index it.
pub async fn fetch_body(
    store: &Store,
    provider: &dyn MailProvider,
    message: &MessageSummary,
) -> ProviderResult<Vec<u8>> {
    if let Some(raw) = store.body(message.id).map_err(local)? {
        return Ok(raw);
    }
    let raw = provider.fetch_raw(&message.folder, message.uid).await?;
    if raw.len() <= MAX_CACHED_BODY {
        let parsed = render::parse(&raw);
        let text = parsed.body(render::BodyMode::Auto).0;
        let indexed: String = text.chars().take(MAX_INDEXED_CHARS).collect();
        store.put_body(message.id, &raw, &indexed).map_err(local)?;
    }
    Ok(raw)
}

/// Change a flag on the server, then in the cache. On server failure the
/// cache is untouched and the error is returned.
pub async fn set_flag(
    store: &Store,
    provider: &dyn MailProvider,
    message: &MessageSummary,
    kind: FlagKind,
    value: bool,
) -> ProviderResult<Flags> {
    let mut flags = message.flags;
    match kind {
        FlagKind::Seen => flags.seen = value,
        FlagKind::Flagged => flags.flagged = value,
        FlagKind::Answered => flags.answered = value,
    }
    if flags == message.flags {
        return Ok(flags);
    }
    provider
        .set_flag(&message.folder, message.uid, kind, value)
        .await?;
    store.set_flags(message.id, flags).map_err(local)?;
    Ok(flags)
}

/// Move a message to another folder on the server, then drop it from the
/// source folder cache. It appears in the destination on its next sync.
pub async fn move_message(
    store: &Store,
    provider: &dyn MailProvider,
    message: &MessageSummary,
    destination: &str,
) -> ProviderResult<()> {
    if message.folder == destination {
        return Ok(());
    }
    provider
        .move_message(&message.folder, message.uid, destination)
        .await?;
    store.delete_message(message.id).map_err(local)
}

/// Delete: move to Trash, or erase permanently when already in Trash.
pub async fn delete_message(
    store: &Store,
    provider: &dyn MailProvider,
    message: &MessageSummary,
    folders: &[Folder],
) -> ProviderResult<()> {
    let in_trash = folders
        .iter()
        .any(|f| f.name == message.folder && f.role == FolderRole::Trash);
    if in_trash {
        provider
            .expunge_message(&message.folder, message.uid)
            .await?;
        return store.delete_message(message.id).map_err(local);
    }
    let trash = folders
        .iter()
        .find(|f| f.role == FolderRole::Trash)
        .ok_or_else(|| {
            ProviderError::new(ErrorKind::Rejected, "This account has no Trash folder")
        })?;
    move_message(store, provider, message, &trash.name).await
}

/// Result of sending: the message always went out; `warning` reports a
/// follow-up step (saving the Sent copy) that failed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendOutcome {
    pub warning: Option<String>,
}

pub async fn send_message(
    provider: &dyn MailProvider,
    outgoing: &crate::compose::Outgoing,
    save_copy_to: Option<&str>,
) -> Result<SendOutcome, ProviderError> {
    let raw = outgoing
        .build()
        .context("cannot build message")
        .map_err(|e| ProviderError::new(ErrorKind::Rejected, format!("{e:#}")))?;
    let request = SendRequest {
        from: outgoing.from.address.clone(),
        recipients: outgoing.recipients().map(|c| c.address.clone()).collect(),
        raw: raw.clone(),
    };
    provider.send(&request).await?;

    let warning = match save_copy_to {
        Some(folder) => provider.append(folder, &raw, true).await.err().map(|e| {
            format!(
                "Message sent, but saving a copy to '{folder}' failed: {}",
                e.summary()
            )
        }),
        None => None,
    };
    Ok(SendOutcome { warning })
}

/// Parse helper shared by the UI: header-only fallback when the body is
/// unavailable.
pub fn placeholder_message(summary: &MessageSummary) -> ParsedMessage {
    ParsedMessage {
        from: Some(summary.from.clone()),
        to: vec![Contact {
            name: None,
            address: summary.to.clone(),
        }],
        subject: summary.subject.clone(),
        date: Some(summary.date),
        message_id: Some(summary.message_id.clone()),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::Outgoing;
    use crate::model::{Draft, MessageQuery};
    use crate::provider::mock::MockProvider;

    fn header(subject: &str, date: i64) -> RemoteHeader {
        RemoteHeader {
            message_id: format!("<{subject}@x>"),
            from: Contact {
                name: Some("Ann".into()),
                address: "ann@x.org".into(),
            },
            to: "me@x.org".into(),
            subject: subject.into(),
            date,
            ..Default::default()
        }
    }

    fn setup() -> (Store, MockProvider) {
        let store = Store::open_in_memory().unwrap();
        let mock = MockProvider::new();
        mock.add_folder("INBOX", FolderRole::Inbox, 1);
        mock.add_folder("Trash", FolderRole::Trash, 1);
        mock.add_folder("Archive", FolderRole::Archive, 1);
        mock.add_folder("Sent", FolderRole::Sent, 1);
        (store, mock)
    }

    async fn list(store: &Store) -> Vec<MessageSummary> {
        store
            .list_messages(&MessageQuery {
                account: Some("a".into()),
                folder: Some("INBOX".into()),
                ..Default::default()
            })
            .unwrap()
    }

    #[tokio::test]
    async fn syncs_folders_and_headers_incrementally() {
        let (store, mock) = setup();
        for i in 0..5 {
            mock.add_message(
                "INBOX",
                header(&format!("m{i}"), 100 + i),
                b"Subject: x\r\n\r\nbody",
            );
        }
        let folders = sync_folders(&store, "a", &mock).await.unwrap();
        assert_eq!(folders[0].role, FolderRole::Inbox);

        let first = sync_folder(&store, "a", "INBOX", &mock, 100).await.unwrap();
        assert_eq!(first, SyncReport { new: 5, removed: 0 });
        let again = sync_folder(&store, "a", "INBOX", &mock, 100).await.unwrap();
        assert_eq!(again, SyncReport { new: 0, removed: 0 });
        assert_eq!(list(&store).await.len(), 5);

        mock.add_message("INBOX", header("fresh", 500), b"x");
        let third = sync_folder(&store, "a", "INBOX", &mock, 100).await.unwrap();
        assert_eq!(third.new, 1);
        assert_eq!(list(&store).await[0].subject, "fresh");
    }

    #[tokio::test]
    async fn propagates_server_side_changes() {
        let (store, mock) = setup();
        let uid = mock.add_message("INBOX", header("a", 1), b"x");
        mock.add_message("INBOX", header("b", 2), b"x");
        sync_folder(&store, "a", "INBOX", &mock, 100).await.unwrap();
        mock.remove_message("INBOX", uid);
        let report = sync_folder(&store, "a", "INBOX", &mock, 100).await.unwrap();
        assert_eq!(report.removed, 1);
        assert_eq!(list(&store).await.len(), 1);

        mock.set_flag("INBOX", 2, FlagKind::Seen, true)
            .await
            .unwrap();
        sync_folder(&store, "a", "INBOX", &mock, 100).await.unwrap();
        assert!(list(&store).await[0].flags.seen);
    }

    #[tokio::test]
    async fn windowed_sync_keeps_older_cached_messages() {
        let (store, mock) = setup();
        for i in 0..6 {
            mock.add_message("INBOX", header(&format!("m{i}"), i), b"x");
        }
        sync_folder(&store, "a", "INBOX", &mock, 3).await.unwrap();
        assert_eq!(list(&store).await.len(), 3);
        assert_eq!(
            load_page(&store, "a", "INBOX", &mock, 1, 3).await.unwrap(),
            3
        );
        assert_eq!(list(&store).await.len(), 6);
        let report = sync_folder(&store, "a", "INBOX", &mock, 3).await.unwrap();
        assert_eq!(report.removed, 0);
        assert_eq!(list(&store).await.len(), 6);
    }

    #[tokio::test]
    async fn uid_validity_change_resets_cache() {
        let (store, mock) = setup();
        mock.add_message("INBOX", header("old", 1), b"x");
        sync_folder(&store, "a", "INBOX", &mock, 100).await.unwrap();
        mock.remove_message("INBOX", 1);
        mock.set_uid_validity("INBOX", 2);
        mock.add_message("INBOX", header("new", 2), b"x");
        sync_folder(&store, "a", "INBOX", &mock, 100).await.unwrap();
        let messages = list(&store).await;
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].subject, "new");
    }

    #[tokio::test]
    async fn failed_sync_does_not_move_checkpoint_and_recovers() {
        let (store, mock) = setup();
        mock.add_message("INBOX", header("a", 1), b"x");
        mock.fail_next(ProviderError::new(ErrorKind::Network, "connection reset"));
        let err = sync_folder(&store, "a", "INBOX", &mock, 100)
            .await
            .unwrap_err();
        assert!(err.is_transient());
        assert_eq!(store.folder_state("a", "INBOX").unwrap(), None);
        assert_eq!(
            sync_folder(&store, "a", "INBOX", &mock, 100)
                .await
                .unwrap()
                .new,
            1
        );
    }

    #[tokio::test]
    async fn headers_are_stripped_of_terminal_escapes() {
        let (store, mock) = setup();
        let mut hostile = header("hi\x1b]52;c;ZXZpbA==\x07there", 1);
        hostile.from.name = Some("\x1b[2JEvil\u{202E}".into());
        mock.add_message("INBOX", hostile, b"x");
        sync_folder(&store, "a", "INBOX", &mock, 100).await.unwrap();
        let m = list(&store).await.remove(0);
        assert!(!m.subject.contains('\x1b') && !m.subject.contains('\x07'));
        assert_eq!(m.from.name.as_deref(), Some("[2JEvil"));
    }

    #[tokio::test]
    async fn flag_failure_leaves_cache_unchanged() {
        let (store, mock) = setup();
        mock.add_message("INBOX", header("a", 1), b"x");
        sync_folder(&store, "a", "INBOX", &mock, 100).await.unwrap();
        let message = list(&store).await.remove(0);
        mock.fail_next(ProviderError::new(ErrorKind::Network, "down"));
        assert!(
            set_flag(&store, &mock, &message, FlagKind::Seen, true)
                .await
                .is_err()
        );
        assert!(!list(&store).await[0].flags.seen);
        let flags = set_flag(&store, &mock, &message, FlagKind::Seen, true)
            .await
            .unwrap();
        assert!(flags.seen);
        assert!(list(&store).await[0].flags.seen);
        assert!(mock.messages("INBOX")[0].header.flags.seen);
    }

    #[tokio::test]
    async fn archive_and_delete_move_messages() {
        let (store, mock) = setup();
        mock.add_message("INBOX", header("a", 1), b"x");
        mock.add_message("INBOX", header("b", 2), b"x");
        let folders = sync_folders(&store, "a", &mock).await.unwrap();
        sync_folder(&store, "a", "INBOX", &mock, 100).await.unwrap();
        let mut messages = list(&store).await;

        move_message(&store, &mock, &messages.remove(0), "Archive")
            .await
            .unwrap();
        assert_eq!(mock.messages("Archive").len(), 1);

        delete_message(&store, &mock, &messages.remove(0), &folders)
            .await
            .unwrap();
        assert_eq!(mock.messages("Trash").len(), 1);
        assert!(list(&store).await.is_empty());

        sync_folder(&store, "a", "Trash", &mock, 100).await.unwrap();
        let trashed = store
            .list_messages(&MessageQuery {
                account: Some("a".into()),
                folder: Some("Trash".into()),
                ..Default::default()
            })
            .unwrap()
            .remove(0);
        delete_message(&store, &mock, &trashed, &folders)
            .await
            .unwrap();
        assert!(mock.messages("Trash").is_empty());
    }

    #[tokio::test]
    async fn body_is_fetched_once_and_searchable() {
        let (store, mock) = setup();
        mock.add_message(
            "INBOX",
            header("a", 1),
            b"Subject: a\r\n\r\nthe quokka jumps",
        );
        sync_folder(&store, "a", "INBOX", &mock, 100).await.unwrap();
        let message = list(&store).await.remove(0);
        fetch_body(&store, &mock, &message).await.unwrap();
        let before = mock.operations().len();
        fetch_body(&store, &mock, &message).await.unwrap();
        assert_eq!(mock.operations().len(), before);
        let hits = store
            .list_messages(&MessageQuery {
                text: Some("quokka".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits.len(), 1);
    }

    fn outgoing() -> Outgoing {
        let draft = Draft {
            to: "ann@x.org".into(),
            bcc: "hidden@x.org".into(),
            subject: "Hi".into(),
            body: "text".into(),
            ..Default::default()
        };
        Outgoing::from_draft(
            &draft,
            Contact {
                name: None,
                address: "me@x.org".into(),
            },
        )
        .unwrap()
    }

    #[tokio::test]
    async fn send_uses_full_envelope_and_saves_copy() {
        let (_store, mock) = setup();
        let outcome = send_message(&mock, &outgoing(), Some("Sent"))
            .await
            .unwrap();
        assert_eq!(outcome.warning, None);
        let sent = mock.sent();
        assert_eq!(sent[0].recipients, vec!["ann@x.org", "hidden@x.org"]);
        assert!(!String::from_utf8_lossy(&sent[0].raw).contains("hidden@x.org"));
        assert_eq!(mock.messages("Sent").len(), 1);
    }

    #[tokio::test]
    async fn send_failure_is_reported_and_copy_failure_is_a_warning() {
        let (_store, mock) = setup();
        mock.fail_next(ProviderError::new(ErrorKind::Auth, "bad password"));
        let err = send_message(&mock, &outgoing(), Some("Sent"))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Auth);
        assert!(mock.sent().is_empty());

        let outcome = send_message(&mock, &outgoing(), Some("Missing"))
            .await
            .unwrap();
        assert!(outcome.warning.unwrap().contains("Message sent"));
        assert_eq!(mock.sent().len(), 1);
    }
}
