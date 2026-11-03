//! Domain types shared by the engine, storage and interface.

use std::fmt;

/// Stable identifier of a configured account (a short slug).
pub type AccountId = String;

/// The role a folder plays, independent of the provider's naming.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FolderRole {
    Inbox,
    Sent,
    Drafts,
    Archive,
    Trash,
    Spam,
    #[default]
    Other,
}

impl FolderRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Sent => "sent",
            Self::Drafts => "drafts",
            Self::Archive => "archive",
            Self::Trash => "trash",
            Self::Spam => "spam",
            Self::Other => "other",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "inbox" => Self::Inbox,
            "sent" => Self::Sent,
            "drafts" => Self::Drafts,
            "archive" => Self::Archive,
            "trash" => Self::Trash,
            "spam" => Self::Spam,
            _ => Self::Other,
        }
    }

    /// Display order in the sidebar; lower sorts first.
    pub fn rank(self) -> u8 {
        match self {
            Self::Inbox => 0,
            Self::Drafts => 1,
            Self::Sent => 2,
            Self::Archive => 3,
            Self::Spam => 4,
            Self::Trash => 5,
            Self::Other => 6,
        }
    }

    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Inbox => Some("Inbox"),
            Self::Sent => Some("Sent"),
            Self::Drafts => Some("Drafts"),
            Self::Archive => Some("Archive"),
            Self::Trash => Some("Trash"),
            Self::Spam => Some("Spam"),
            Self::Other => None,
        }
    }

    /// Guess a role from a raw IMAP folder name when the server gives no
    /// special-use attribute.
    pub fn guess(name: &str) -> Self {
        let lower = name.to_lowercase();
        let leaf = lower.rsplit(['/', '.']).next().unwrap_or(&lower);
        match leaf {
            "inbox" => Self::Inbox,
            "sent" | "sent items" | "sent mail" | "sent messages" => Self::Sent,
            "drafts" | "draft" => Self::Drafts,
            "archive" | "archives" | "all mail" => Self::Archive,
            "trash" | "deleted items" | "deleted messages" | "bin" => Self::Trash,
            "spam" | "junk" | "junk email" | "junk mail" => Self::Spam,
            _ => Self::Other,
        }
    }
}

/// A folder as stored locally.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub account: AccountId,
    pub name: String,
    pub role: FolderRole,
    pub unread: u32,
}

impl Folder {
    pub fn display_name(&self) -> String {
        match self.role.label() {
            Some(label) => label.to_string(),
            None => self.name.clone(),
        }
    }
}

/// An email address with an optional display name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contact {
    pub name: Option<String>,
    pub address: String,
}

impl Contact {
    /// Short label for list columns: the name if present, else the address.
    pub fn short(&self) -> &str {
        match self.name.as_deref() {
            Some(name) if !name.trim().is_empty() => name,
            _ => &self.address,
        }
    }
}

impl fmt::Display for Contact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name.as_deref() {
            Some(name) if !name.trim().is_empty() => write!(f, "{name} <{}>", self.address),
            _ => f.write_str(&self.address),
        }
    }
}

/// Message state flags that are synchronized with the server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
}

/// Message metadata shown in lists. The body is stored separately.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageSummary {
    /// Local row id; 0 until stored.
    pub id: i64,
    pub account: AccountId,
    pub folder: String,
    pub uid: u32,
    pub message_id: String,
    pub in_reply_to: Option<String>,
    pub from: Contact,
    pub to: String,
    pub subject: String,
    /// Seconds since the Unix epoch, UTC.
    pub date: i64,
    pub flags: Flags,
    pub has_attachment: bool,
}

/// Lightweight state the sync engine keeps per folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FolderState {
    pub uid_validity: u32,
    pub uid_next: u32,
}

/// Which messages to show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadFilter {
    #[default]
    All,
    Unread,
    Starred,
}

impl ReadFilter {
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Unread,
            Self::Unread => Self::Starred,
            Self::Starred => Self::All,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Unread => "unread",
            Self::Starred => "starred",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    #[default]
    Date,
    Sender,
    Subject,
}

impl SortKey {
    pub fn next(self) -> Self {
        match self {
            Self::Date => Self::Sender,
            Self::Sender => Self::Subject,
            Self::Subject => Self::Date,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Sender => "sender",
            Self::Subject => "subject",
        }
    }
}

/// Parameters for listing cached messages.
#[derive(Clone, Debug, Default)]
pub struct MessageQuery {
    pub account: Option<AccountId>,
    pub folder: Option<String>,
    pub filter: ReadFilter,
    pub sort: SortKey,
    pub text: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

/// A compose draft persisted locally.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    /// Local row id; 0 until stored.
    pub id: i64,
    pub account: AccountId,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<String>,
    pub in_reply_to: Option<String>,
    pub references: Option<String>,
    pub updated: i64,
}

/// Collapse "Re:"/"Fwd:" prefixes so replies group with the original.
pub fn normalize_subject(subject: &str) -> String {
    let mut rest = subject.trim();
    loop {
        let lower = rest.to_lowercase();
        let stripped = ["re:", "fwd:", "fw:"]
            .iter()
            .find(|prefix| lower.starts_with(*prefix))
            .map(|prefix| prefix.len());
        match stripped {
            Some(len) => rest = rest[len..].trim_start(),
            None => return rest.to_lowercase(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_roles_from_names() {
        assert_eq!(FolderRole::guess("INBOX"), FolderRole::Inbox);
        assert_eq!(FolderRole::guess("[Gmail]/Sent Mail"), FolderRole::Sent);
        assert_eq!(FolderRole::guess("Deleted Items"), FolderRole::Trash);
        assert_eq!(FolderRole::guess("Projects"), FolderRole::Other);
    }

    #[test]
    fn normalizes_reply_prefixes() {
        assert_eq!(normalize_subject("Re: RE: Fwd: Hello"), "hello");
        assert_eq!(normalize_subject("  Plan "), "plan");
    }

    #[test]
    fn role_round_trips() {
        for role in [FolderRole::Inbox, FolderRole::Spam, FolderRole::Other] {
            assert_eq!(FolderRole::parse(role.as_str()), role);
        }
    }
}
