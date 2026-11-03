//! SQLite cache: folders, message metadata, bodies, drafts and search.
//!
//! The database is a cache of server state plus local drafts. Message bodies
//! are stored only for messages the user has opened, and attachments are
//! never extracted into the database.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value};

use crate::model::{
    Contact, Draft, Flags, Folder, FolderRole, FolderState, MessageQuery, MessageSummary,
    ReadFilter, SortKey,
};

const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS folders (
    account TEXT NOT NULL,
    name TEXT NOT NULL,
    role TEXT NOT NULL,
    uid_validity INTEGER NOT NULL DEFAULT 0,
    uid_next INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (account, name)
);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY,
    account TEXT NOT NULL,
    folder TEXT NOT NULL,
    uid INTEGER NOT NULL,
    message_id TEXT NOT NULL DEFAULT '',
    in_reply_to TEXT,
    from_name TEXT,
    from_addr TEXT NOT NULL DEFAULT '',
    to_text TEXT NOT NULL DEFAULT '',
    subject TEXT NOT NULL DEFAULT '',
    date INTEGER NOT NULL DEFAULT 0,
    seen INTEGER NOT NULL DEFAULT 0,
    flagged INTEGER NOT NULL DEFAULT 0,
    answered INTEGER NOT NULL DEFAULT 0,
    has_attachment INTEGER NOT NULL DEFAULT 0,
    UNIQUE (account, folder, uid)
);
CREATE INDEX IF NOT EXISTS messages_by_date ON messages (account, folder, date DESC);
CREATE INDEX IF NOT EXISTS messages_by_seen ON messages (account, folder, seen);
CREATE TABLE IF NOT EXISTS bodies (
    message INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    raw BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS drafts (
    id INTEGER PRIMARY KEY,
    account TEXT NOT NULL,
    to_text TEXT NOT NULL DEFAULT '',
    cc TEXT NOT NULL DEFAULT '',
    bcc TEXT NOT NULL DEFAULT '',
    subject TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL DEFAULT '',
    attachments TEXT NOT NULL DEFAULT '',
    in_reply_to TEXT,
    refs TEXT,
    updated INTEGER NOT NULL DEFAULT 0
);
CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(
    sender, recipients, subject, body, tokenize = 'unicode61 remove_diacritics 2'
);
";

/// Shared handle to the cache database. Cheap to clone.
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("cannot open database {}", path.display()))?;
        restrict_permissions(path);
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            anyhow::bail!("database schema {version} is newer than this version of Mail supports");
        }
        conn.execute_batch(SCHEMA)
            .context("cannot initialize schema")?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ----- folders -----

    /// Replace the folder list for an account, preserving sync state of
    /// folders that still exist and dropping data of folders that vanished.
    pub fn replace_folders(&self, account: &str, folders: &[(String, FolderRole)]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let names: Vec<&str> = folders.iter().map(|(n, _)| n.as_str()).collect();
        let existing: Vec<String> = {
            let mut stmt = tx.prepare("SELECT name FROM folders WHERE account = ?1")?;
            stmt.query_map([account], |r| r.get(0))?
                .collect::<Result<_, _>>()?
        };
        for name in existing.iter().filter(|n| !names.contains(&n.as_str())) {
            delete_folder_messages(&tx, account, name)?;
            tx.execute(
                "DELETE FROM folders WHERE account = ?1 AND name = ?2",
                params![account, name],
            )?;
        }
        for (name, role) in folders {
            tx.execute(
                "INSERT INTO folders (account, name, role) VALUES (?1, ?2, ?3)
                 ON CONFLICT (account, name) DO UPDATE SET role = excluded.role",
                params![account, name, role.as_str()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn folders(&self, account: &str) -> Result<Vec<Folder>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT f.name, f.role,
                    (SELECT COUNT(*) FROM messages m
                      WHERE m.account = f.account AND m.folder = f.name AND m.seen = 0)
             FROM folders f WHERE f.account = ?1",
        )?;
        let mut folders: Vec<Folder> = stmt
            .query_map([account], |r| {
                Ok(Folder {
                    account: account.to_string(),
                    name: r.get(0)?,
                    role: FolderRole::parse(&r.get::<_, String>(1)?),
                    unread: r.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        folders.sort_by(|a, b| {
            a.role
                .rank()
                .cmp(&b.role.rank())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(folders)
    }

    pub fn folder_state(&self, account: &str, folder: &str) -> Result<Option<FolderState>> {
        let conn = self.conn();
        let state = conn
            .query_row(
                "SELECT uid_validity, uid_next FROM folders WHERE account = ?1 AND name = ?2",
                params![account, folder],
                |r| {
                    Ok(FolderState {
                        uid_validity: r.get(0)?,
                        uid_next: r.get(1)?,
                    })
                },
            )
            .optional()?;
        Ok(state)
    }

    pub fn set_folder_state(&self, account: &str, folder: &str, state: FolderState) -> Result<()> {
        self.conn().execute(
            "UPDATE folders SET uid_validity = ?3, uid_next = ?4 WHERE account = ?1 AND name = ?2",
            params![account, folder, state.uid_validity, state.uid_next],
        )?;
        Ok(())
    }

    /// Drop every cached message of a folder (UIDVALIDITY changed).
    pub fn clear_folder(&self, account: &str, folder: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        delete_folder_messages(&tx, account, folder)?;
        tx.commit()?;
        Ok(())
    }

    /// Remove all data for an account.
    pub fn remove_account(&self, account: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM search WHERE rowid IN (SELECT id FROM messages WHERE account = ?1)",
            [account],
        )?;
        tx.execute("DELETE FROM messages WHERE account = ?1", [account])?;
        tx.execute("DELETE FROM folders WHERE account = ?1", [account])?;
        tx.execute("DELETE FROM drafts WHERE account = ?1", [account])?;
        tx.commit()?;
        Ok(())
    }

    // ----- messages -----

    /// Insert or update headers. Existing rows keep their cached body.
    /// Returns how many rows were newly inserted.
    pub fn upsert_messages(&self, messages: &[MessageSummary]) -> Result<usize> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut inserted = 0;
        for m in messages {
            let existing: Option<i64> = tx
                .query_row(
                    "SELECT id FROM messages WHERE account = ?1 AND folder = ?2 AND uid = ?3",
                    params![m.account, m.folder, m.uid],
                    |r| r.get(0),
                )
                .optional()?;
            let id = match existing {
                Some(id) => {
                    tx.execute(
                        "UPDATE messages SET message_id = ?2, in_reply_to = ?3, from_name = ?4,
                         from_addr = ?5, to_text = ?6, subject = ?7, date = ?8, seen = ?9,
                         flagged = ?10, answered = ?11, has_attachment = ?12 WHERE id = ?1",
                        params![
                            id,
                            m.message_id,
                            m.in_reply_to,
                            m.from.name,
                            m.from.address,
                            m.to,
                            m.subject,
                            m.date,
                            m.flags.seen,
                            m.flags.flagged,
                            m.flags.answered,
                            m.has_attachment
                        ],
                    )?;
                    tx.execute(
                        "UPDATE search SET sender = ?2, recipients = ?3, subject = ?4 WHERE rowid = ?1",
                        params![id, sender_text(&m.from), m.to, m.subject],
                    )?;
                    id
                }
                None => {
                    tx.execute(
                        "INSERT INTO messages (account, folder, uid, message_id, in_reply_to,
                         from_name, from_addr, to_text, subject, date, seen, flagged, answered,
                         has_attachment) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                        params![
                            m.account,
                            m.folder,
                            m.uid,
                            m.message_id,
                            m.in_reply_to,
                            m.from.name,
                            m.from.address,
                            m.to,
                            m.subject,
                            m.date,
                            m.flags.seen,
                            m.flags.flagged,
                            m.flags.answered,
                            m.has_attachment
                        ],
                    )?;
                    let id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO search (rowid, sender, recipients, subject, body)
                         VALUES (?1, ?2, ?3, ?4, '')",
                        params![id, sender_text(&m.from), m.to, m.subject],
                    )?;
                    inserted += 1;
                    id
                }
            };
            debug_assert!(id > 0);
        }
        tx.commit()?;
        Ok(inserted)
    }

    pub fn message(&self, id: i64) -> Result<Option<MessageSummary>> {
        let conn = self.conn();
        let found = conn
            .query_row(
                &format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE id = ?1"),
                [id],
                row_to_message,
            )
            .optional()?;
        Ok(found)
    }

    pub fn find_by_uid(
        &self,
        account: &str,
        folder: &str,
        uid: u32,
    ) -> Result<Option<MessageSummary>> {
        let conn = self.conn();
        let found = conn
            .query_row(
                &format!(
                    "SELECT {MESSAGE_COLUMNS} FROM messages
                     WHERE account = ?1 AND folder = ?2 AND uid = ?3"
                ),
                params![account, folder, uid],
                row_to_message,
            )
            .optional()?;
        Ok(found)
    }

    pub fn list_messages(&self, query: &MessageQuery) -> Result<Vec<MessageSummary>> {
        let mut sql = format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE 1=1");
        let mut args: Vec<Value> = Vec::new();
        if let Some(account) = &query.account {
            sql.push_str(" AND account = ?");
            args.push(account.clone().into());
        }
        if let Some(folder) = &query.folder {
            sql.push_str(" AND folder = ?");
            args.push(folder.clone().into());
        }
        match query.filter {
            ReadFilter::All => {}
            ReadFilter::Unread => sql.push_str(" AND seen = 0"),
            ReadFilter::Starred => sql.push_str(" AND flagged = 1"),
        }
        if let Some(text) = query.text.as_deref().and_then(fts_query) {
            sql.push_str(" AND id IN (SELECT rowid FROM search WHERE search MATCH ?)");
            args.push(text.into());
        }
        sql.push_str(match query.sort {
            SortKey::Date => " ORDER BY date DESC, id DESC",
            SortKey::Sender => {
                " ORDER BY lower(coalesce(nullif(from_name, ''), from_addr)) ASC, date DESC"
            }
            SortKey::Subject => " ORDER BY lower(subject) ASC, date DESC",
        });
        let limit = if query.limit == 0 { 500 } else { query.limit };
        sql.push_str(" LIMIT ? OFFSET ?");
        args.push((limit as i64).into());
        args.push((query.offset as i64).into());

        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params_from_iter(args), row_to_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn count_messages(&self, account: &str, folder: &str) -> Result<usize> {
        let conn = self.conn();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE account = ?1 AND folder = ?2",
            params![account, folder],
            |r| r.get(0),
        )?;
        Ok(count as usize)
    }

    pub fn oldest_uid(&self, account: &str, folder: &str) -> Result<Option<u32>> {
        let conn = self.conn();
        let uid: Option<u32> = conn.query_row(
            "SELECT MIN(uid) FROM messages WHERE account = ?1 AND folder = ?2",
            params![account, folder],
            |r| r.get(0),
        )?;
        Ok(uid)
    }

    /// UIDs cached for a folder, used to detect server-side deletions.
    pub fn cached_uids(&self, account: &str, folder: &str) -> Result<Vec<u32>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT uid FROM messages WHERE account = ?1 AND folder = ?2")?;
        let uids = stmt
            .query_map(params![account, folder], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(uids)
    }

    pub fn delete_by_uids(&self, account: &str, folder: &str, uids: &[u32]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for uid in uids {
            let id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM messages WHERE account = ?1 AND folder = ?2 AND uid = ?3",
                    params![account, folder, uid],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(id) = id {
                delete_message_row(&tx, id)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_message(&self, id: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        delete_message_row(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_flags(&self, id: i64, flags: Flags) -> Result<()> {
        self.conn().execute(
            "UPDATE messages SET seen = ?2, flagged = ?3, answered = ?4 WHERE id = ?1",
            params![id, flags.seen, flags.flagged, flags.answered],
        )?;
        Ok(())
    }

    // ----- bodies -----

    /// Cache the raw message and index its text for search.
    pub fn put_body(&self, id: i64, raw: &[u8], search_text: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO bodies (message, raw) VALUES (?1, ?2)
             ON CONFLICT (message) DO UPDATE SET raw = excluded.raw",
            params![id, raw],
        )?;
        tx.execute(
            "UPDATE search SET body = ?2 WHERE rowid = ?1",
            params![id, search_text],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn body(&self, id: i64) -> Result<Option<Vec<u8>>> {
        let conn = self.conn();
        Ok(conn
            .query_row("SELECT raw FROM bodies WHERE message = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?)
    }

    // ----- drafts -----

    /// Insert or update a draft and return its id.
    pub fn save_draft(&self, draft: &Draft) -> Result<i64> {
        let conn = self.conn();
        let attachments = draft.attachments.join("\n");
        if draft.id > 0 {
            let changed = conn.execute(
                "UPDATE drafts SET account=?2, to_text=?3, cc=?4, bcc=?5, subject=?6, body=?7,
                 attachments=?8, in_reply_to=?9, refs=?10, updated=?11 WHERE id=?1",
                params![
                    draft.id,
                    draft.account,
                    draft.to,
                    draft.cc,
                    draft.bcc,
                    draft.subject,
                    draft.body,
                    attachments,
                    draft.in_reply_to,
                    draft.references,
                    draft.updated
                ],
            )?;
            if changed > 0 {
                return Ok(draft.id);
            }
        }
        conn.execute(
            "INSERT INTO drafts (account, to_text, cc, bcc, subject, body, attachments,
             in_reply_to, refs, updated) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                draft.account,
                draft.to,
                draft.cc,
                draft.bcc,
                draft.subject,
                draft.body,
                attachments,
                draft.in_reply_to,
                draft.references,
                draft.updated
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn drafts(&self, account: Option<&str>) -> Result<Vec<Draft>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, account, to_text, cc, bcc, subject, body, attachments, in_reply_to, refs, updated
             FROM drafts WHERE (?1 IS NULL OR account = ?1) ORDER BY updated DESC, id DESC",
        )?;
        let drafts = stmt
            .query_map([account], |r| {
                let attachments: String = r.get(7)?;
                Ok(Draft {
                    id: r.get(0)?,
                    account: r.get(1)?,
                    to: r.get(2)?,
                    cc: r.get(3)?,
                    bcc: r.get(4)?,
                    subject: r.get(5)?,
                    body: r.get(6)?,
                    attachments: attachments
                        .lines()
                        .filter(|l| !l.is_empty())
                        .map(String::from)
                        .collect(),
                    in_reply_to: r.get(8)?,
                    references: r.get(9)?,
                    updated: r.get(10)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(drafts)
    }

    pub fn delete_draft(&self, id: i64) -> Result<()> {
        self.conn()
            .execute("DELETE FROM drafts WHERE id = ?1", [id])?;
        Ok(())
    }
}

/// The cache holds private mail: keep it readable by the owner only.
#[cfg(unix)]
fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let apply = |p: &Path, mode: u32| {
        // Best effort: a filesystem without permissions (e.g. FAT) cannot comply.
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode));
    };
    if let Some(parent) = path.parent() {
        apply(parent, 0o700);
    }
    apply(path, 0o600);
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) {}

const MESSAGE_COLUMNS: &str = "id, account, folder, uid, message_id, in_reply_to, from_name,
    from_addr, to_text, subject, date, seen, flagged, answered, has_attachment";

fn row_to_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<MessageSummary> {
    Ok(MessageSummary {
        id: r.get(0)?,
        account: r.get(1)?,
        folder: r.get(2)?,
        uid: r.get(3)?,
        message_id: r.get(4)?,
        in_reply_to: r.get(5)?,
        from: Contact {
            name: r.get(6)?,
            address: r.get(7)?,
        },
        to: r.get(8)?,
        subject: r.get(9)?,
        date: r.get(10)?,
        flags: Flags {
            seen: r.get(11)?,
            flagged: r.get(12)?,
            answered: r.get(13)?,
        },
        has_attachment: r.get(14)?,
    })
}

fn sender_text(from: &Contact) -> String {
    match &from.name {
        Some(name) => format!("{name} {}", from.address),
        None => from.address.clone(),
    }
}

fn delete_message_row(tx: &rusqlite::Transaction<'_>, id: i64) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM search WHERE rowid = ?1", [id])?;
    tx.execute("DELETE FROM messages WHERE id = ?1", [id])?;
    Ok(())
}

fn delete_folder_messages(
    tx: &rusqlite::Transaction<'_>,
    account: &str,
    folder: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM search WHERE rowid IN
         (SELECT id FROM messages WHERE account = ?1 AND folder = ?2)",
        params![account, folder],
    )?;
    tx.execute(
        "DELETE FROM messages WHERE account = ?1 AND folder = ?2",
        params![account, folder],
    )?;
    Ok(())
}

/// Turn free text into a safe FTS5 query: every word becomes a quoted prefix
/// term, so user input can never be interpreted as query syntax.
fn fts_query(text: &str) -> Option<String> {
    let terms: Vec<String> = text
        .split_whitespace()
        .map(|w| w.replace('"', ""))
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\"*"))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(uid: u32, subject: &str, seen: bool) -> MessageSummary {
        MessageSummary {
            account: "a".into(),
            folder: "INBOX".into(),
            uid,
            message_id: format!("<{uid}@x>"),
            from: Contact {
                name: Some("Ada Lovelace".into()),
                address: "ada@example.com".into(),
            },
            to: "me@example.com".into(),
            subject: subject.into(),
            date: 1_700_000_000 + i64::from(uid),
            flags: Flags {
                seen,
                ..Flags::default()
            },
            ..Default::default()
        }
    }

    fn store() -> Store {
        let s = Store::open_in_memory().unwrap();
        s.replace_folders("a", &[("INBOX".into(), FolderRole::Inbox)])
            .unwrap();
        s
    }

    #[test]
    fn upsert_does_not_duplicate() {
        let s = store();
        assert_eq!(
            s.upsert_messages(&[msg(1, "Hello", false), msg(2, "World", true)])
                .unwrap(),
            2
        );
        assert_eq!(
            s.upsert_messages(&[msg(1, "Hello again", true)]).unwrap(),
            0
        );
        assert_eq!(s.count_messages("a", "INBOX").unwrap(), 2);
        let first = s.find_by_uid("a", "INBOX", 1).unwrap().unwrap();
        assert_eq!(first.subject, "Hello again");
        assert!(first.flags.seen);
    }

    #[test]
    fn upsert_keeps_cached_body() {
        let s = store();
        s.upsert_messages(&[msg(1, "Hello", false)]).unwrap();
        let id = s.find_by_uid("a", "INBOX", 1).unwrap().unwrap().id;
        s.put_body(id, b"raw", "text").unwrap();
        s.upsert_messages(&[msg(1, "Hello", true)]).unwrap();
        assert_eq!(s.body(id).unwrap().as_deref(), Some(&b"raw"[..]));
    }

    #[test]
    fn filters_and_sorts() {
        let s = store();
        s.upsert_messages(&[msg(1, "Banana", false), msg(2, "Apple", true)])
            .unwrap();
        let mut q = MessageQuery {
            account: Some("a".into()),
            folder: Some("INBOX".into()),
            ..Default::default()
        };
        assert_eq!(s.list_messages(&q).unwrap()[0].uid, 2);
        q.filter = ReadFilter::Unread;
        assert_eq!(s.list_messages(&q).unwrap().len(), 1);
        q.filter = ReadFilter::All;
        q.sort = SortKey::Subject;
        assert_eq!(s.list_messages(&q).unwrap()[0].subject, "Apple");
    }

    #[test]
    fn searches_headers_and_bodies_safely() {
        let s = store();
        s.upsert_messages(&[msg(1, "Invoice March", false), msg(2, "Lunch", false)])
            .unwrap();
        let id = s.find_by_uid("a", "INBOX", 2).unwrap().unwrap().id;
        s.put_body(id, b"raw", "let us meet at the harbour")
            .unwrap();
        let mut q = MessageQuery {
            account: Some("a".into()),
            ..Default::default()
        };
        q.text = Some("invo".into());
        assert_eq!(s.list_messages(&q).unwrap().len(), 1);
        q.text = Some("harbour".into());
        assert_eq!(s.list_messages(&q).unwrap()[0].uid, 2);
        q.text = Some("lovelace".into());
        assert_eq!(s.list_messages(&q).unwrap().len(), 2);
        q.text = Some("\" OR NEAR( ) *".into());
        assert!(s.list_messages(&q).is_ok());
    }

    #[test]
    fn deletes_and_clears() {
        let s = store();
        s.upsert_messages(&[msg(1, "a", false), msg(2, "b", false), msg(3, "c", false)])
            .unwrap();
        s.delete_by_uids("a", "INBOX", &[1]).unwrap();
        assert_eq!(s.cached_uids("a", "INBOX").unwrap().len(), 2);
        s.clear_folder("a", "INBOX").unwrap();
        assert_eq!(s.count_messages("a", "INBOX").unwrap(), 0);
    }

    #[test]
    fn folder_state_survives_folder_refresh() {
        let s = store();
        s.set_folder_state(
            "a",
            "INBOX",
            FolderState {
                uid_validity: 7,
                uid_next: 9,
            },
        )
        .unwrap();
        s.replace_folders(
            "a",
            &[
                ("INBOX".into(), FolderRole::Inbox),
                ("Work".into(), FolderRole::Other),
            ],
        )
        .unwrap();
        assert_eq!(
            s.folder_state("a", "INBOX").unwrap().unwrap().uid_validity,
            7
        );
        s.upsert_messages(&[msg(1, "x", false)]).unwrap();
        s.replace_folders("a", &[("Work".into(), FolderRole::Other)])
            .unwrap();
        assert_eq!(s.count_messages("a", "INBOX").unwrap(), 0);
    }

    #[test]
    fn drafts_persist_and_update() {
        let s = store();
        let mut d = Draft {
            account: "a".into(),
            subject: "Hi".into(),
            attachments: vec!["/tmp/x.txt".into()],
            updated: 5,
            ..Default::default()
        };
        d.id = s.save_draft(&d).unwrap();
        d.body = "text".into();
        assert_eq!(s.save_draft(&d).unwrap(), d.id);
        let all = s.drafts(None).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].body, "text");
        assert_eq!(all[0].attachments, vec!["/tmp/x.txt".to_string()]);
        s.delete_draft(d.id).unwrap();
        assert!(s.drafts(None).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn database_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data").join("mail.db");
        Store::open(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn counts_unread_per_folder() {
        let s = store();
        s.upsert_messages(&[msg(1, "a", false), msg(2, "b", true)])
            .unwrap();
        assert_eq!(s.folders("a").unwrap()[0].unread, 1);
    }
}

#[cfg(test)]
mod perf {
    use super::*;
    use std::time::Instant;

    /// Run with `cargo test --release perf -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing benchmark"]
    fn large_mailbox_timings() {
        let store = Store::open_in_memory().unwrap();
        store
            .replace_folders("a", &[("INBOX".into(), FolderRole::Inbox)])
            .unwrap();
        let batch: Vec<MessageSummary> = (0..50_000u32)
            .map(|uid| MessageSummary {
                account: "a".into(),
                folder: "INBOX".into(),
                uid: uid + 1,
                subject: format!("Subject number {uid}"),
                from: Contact {
                    name: Some(format!("Sender {}", uid % 300)),
                    address: "s@x.org".into(),
                },
                date: 1_700_000_000 + i64::from(uid),
                flags: Flags {
                    seen: uid % 7 != 0,
                    ..Flags::default()
                },
                ..Default::default()
            })
            .collect();
        let t = Instant::now();
        store.upsert_messages(&batch).unwrap();
        println!("insert 50k: {:?}", t.elapsed());
        let t = Instant::now();
        store.upsert_messages(&batch[..100]).unwrap();
        println!("re-sync page of 100: {:?}", t.elapsed());
        let q = MessageQuery {
            account: Some("a".into()),
            folder: Some("INBOX".into()),
            limit: 200,
            ..Default::default()
        };
        let t = Instant::now();
        store.list_messages(&q).unwrap();
        println!("list newest 200: {:?}", t.elapsed());
        let t = Instant::now();
        store.folders("a").unwrap();
        println!("folders + unread counts: {:?}", t.elapsed());
        let t = Instant::now();
        let hits = store
            .list_messages(&MessageQuery {
                text: Some("number 4999".into()),
                limit: 200,
                ..Default::default()
            })
            .unwrap();
        println!("search ({} hits): {:?}", hits.len(), t.elapsed());
        let t = Instant::now();
        store
            .list_messages(&MessageQuery {
                filter: ReadFilter::Unread,
                sort: SortKey::Sender,
                limit: 200,
                ..q.clone()
            })
            .unwrap();
        println!("unread sorted by sender: {:?}", t.elapsed());
    }
}
