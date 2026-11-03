//! Building outgoing messages: recipient parsing, reply/forward drafts and
//! MIME serialization (via `mail-builder`).

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use mail_builder::MessageBuilder;
use mail_builder::headers::address::Address as BuilderAddress;

use crate::attachments::{format_size, sanitize_filename};
use crate::model::{Contact, Draft};
use crate::render::ParsedMessage;

/// Largest total attachment payload accepted for one outgoing message.
pub const MAX_OUTGOING_BYTES: u64 = 25 * 1024 * 1024;

/// Structural check for `local@domain`. Deliberately conservative: it rejects
/// anything that could break header serialization.
pub fn is_valid_address(address: &str) -> bool {
    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    if local.is_empty() || local.len() > 64 || domain.len() > 253 || domain.contains('@') {
        return false;
    }
    if address
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || "<>(),;:\\\"[]".contains(c))
    {
        return false;
    }
    domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_alphanumeric() || c == '-')
        })
}

/// Parse a comma/semicolon separated recipient list such as
/// `Ann <ann@x.org>, bob@y.org`. Returns a readable error naming the bad entry.
pub fn parse_recipients(input: &str) -> Result<Vec<Contact>, String> {
    let mut contacts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut entries = Vec::new();
    for c in input.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                current.push(c);
            }
            ',' | ';' if !in_quotes => entries.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    entries.push(current);

    for entry in entries.iter().map(|e| e.trim()).filter(|e| !e.is_empty()) {
        let (name, address) = match (entry.rfind('<'), entry.ends_with('>')) {
            (Some(start), true) => {
                let name = entry[..start].trim().trim_matches('"').trim();
                (
                    (!name.is_empty()).then(|| name.to_string()),
                    entry[start + 1..entry.len() - 1].trim(),
                )
            }
            _ => (None, entry),
        };
        if !is_valid_address(address) {
            return Err(format!("'{address}' is not a valid email address"));
        }
        contacts.push(Contact {
            name,
            address: address.to_string(),
        });
    }
    Ok(contacts)
}

/// A draft that passed validation and is ready to serialize.
#[derive(Clone, Debug)]
pub struct Outgoing {
    pub from: Contact,
    pub to: Vec<Contact>,
    pub cc: Vec<Contact>,
    pub bcc: Vec<Contact>,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<String>,
    pub in_reply_to: Option<String>,
    pub references: Option<String>,
}

impl Outgoing {
    /// Validate a draft. Errors are phrased for display to the user.
    pub fn from_draft(draft: &Draft, from: Contact) -> Result<Self, String> {
        let field =
            |label: &str, text: &str| parse_recipients(text).map_err(|e| format!("{label}: {e}"));
        let to = field("To", &draft.to)?;
        let cc = field("Cc", &draft.cc)?;
        let bcc = field("Bcc", &draft.bcc)?;
        if to.is_empty() && cc.is_empty() && bcc.is_empty() {
            return Err("Add at least one recipient".to_string());
        }
        if draft.subject.chars().any(|c| c.is_control()) {
            return Err("Subject contains invalid characters".to_string());
        }
        Ok(Self {
            from,
            to,
            cc,
            bcc,
            subject: draft.subject.trim().to_string(),
            body: draft.body.clone(),
            attachments: draft.attachments.clone(),
            in_reply_to: draft.in_reply_to.clone(),
            references: draft.references.clone(),
        })
    }

    /// Every envelope recipient, including Bcc.
    pub fn recipients(&self) -> impl Iterator<Item = &Contact> {
        self.to.iter().chain(&self.cc).chain(&self.bcc)
    }

    /// Serialize to RFC 5322 bytes. Bcc recipients are not written to headers.
    pub fn build(&self) -> Result<Vec<u8>> {
        let mut builder = MessageBuilder::new()
            .from(address_of(&self.from))
            .subject(self.subject.clone())
            .message_id(generate_message_id(&self.from.address))
            .text_body(self.body.replace("\r\n", "\n"));
        if !self.to.is_empty() {
            builder = builder.to(addresses_of(&self.to));
        }
        if !self.cc.is_empty() {
            builder = builder.cc(addresses_of(&self.cc));
        }
        if let Some(id) = &self.in_reply_to {
            builder = builder.in_reply_to(strip_brackets(id));
        }
        if let Some(refs) = &self.references {
            let ids: Vec<String> = refs.split_whitespace().map(strip_brackets).collect();
            if !ids.is_empty() {
                builder = builder.references(ids);
            }
        }

        let mut total = 0u64;
        for path in &self.attachments {
            let path = Path::new(path);
            let meta = fs::metadata(path).with_context(|| {
                format!("attachment {} is missing or unreadable", path.display())
            })?;
            if !meta.is_file() {
                bail!("attachment {} is not a regular file", path.display());
            }
            total += meta.len();
            if total > MAX_OUTGOING_BYTES {
                bail!(
                    "attachments exceed the {} limit",
                    format_size(MAX_OUTGOING_BYTES as usize)
                );
            }
            let data = fs::read(path)
                .with_context(|| format!("cannot read attachment {}", path.display()))?;
            let name = sanitize_filename(
                &path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
            builder = builder.attachment(guess_content_type(&name), name, data);
        }

        builder.write_to_vec().context("cannot serialize message")
    }
}

fn address_of(contact: &Contact) -> BuilderAddress<'static> {
    match &contact.name {
        Some(name) => BuilderAddress::from((name.clone(), contact.address.clone())),
        None => BuilderAddress::from(contact.address.clone()),
    }
}

fn addresses_of(contacts: &[Contact]) -> BuilderAddress<'static> {
    BuilderAddress::from(contacts.iter().map(address_of).collect::<Vec<_>>())
}

fn strip_brackets(id: &str) -> String {
    id.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .to_string()
}

fn generate_message_id(from: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let domain = from.rsplit('@').next().unwrap_or("localhost");
    format!(
        "{nanos:x}.{:x}.{:x}@{domain}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn guess_content_type(filename: &str) -> &'static str {
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "txt" | "log" | "md" => "text/plain",
        "html" | "htm" => "text/html",
        "csv" => "text/csv",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "zip" => "application/zip",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn signature_block(signature: &str) -> String {
    let sig = signature.trim_end();
    if sig.is_empty() {
        String::new()
    } else {
        format!("\n-- \n{sig}\n")
    }
}

fn quote(text: &str) -> String {
    text.lines()
        .map(|l| {
            if l.is_empty() {
                ">".to_string()
            } else {
                format!("> {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn prefixed(subject: &str, prefix: &str) -> String {
    let lower = subject.trim().to_lowercase();
    if lower.starts_with(&prefix.to_lowercase()) {
        subject.trim().to_string()
    } else {
        format!("{prefix} {}", subject.trim()).trim().to_string()
    }
}

fn join(contacts: &[Contact]) -> String {
    contacts
        .iter()
        .map(Contact::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_date(ts: Option<i64>) -> String {
    ts.and_then(|t| chrono::DateTime::from_timestamp(t, 0))
        .map(|d| d.format("%a, %d %b %Y %H:%M UTC").to_string())
        .unwrap_or_else(|| "an unknown date".to_string())
}

/// A blank draft for a new message.
pub fn new_draft(account: &str, signature: &str) -> Draft {
    Draft {
        account: account.to_string(),
        body: signature_block(signature).replacen('\n', "\n\n", 1),
        ..Default::default()
    }
}

/// Build a reply (or reply-all) draft from a parsed original.
pub fn reply_draft(
    account: &str,
    own_address: &str,
    original: &ParsedMessage,
    body: &str,
    signature: &str,
    reply_all: bool,
) -> Draft {
    let sender = original
        .reply_to
        .first()
        .or(original.from.as_ref())
        .cloned()
        .unwrap_or_default();
    let is_own = |c: &Contact| c.address.eq_ignore_ascii_case(own_address);

    let to = vec![sender.clone()];
    let mut cc = Vec::new();
    if reply_all {
        for c in original.to.iter().chain(&original.cc) {
            let duplicate = to
                .iter()
                .chain(&cc)
                .any(|e| e.address.eq_ignore_ascii_case(&c.address));
            if !is_own(c) && !duplicate {
                cc.push(c.clone());
            }
        }
    }
    let from_label = original
        .from
        .as_ref()
        .map(Contact::to_string)
        .unwrap_or_default();
    let mut references = original.references.clone();
    if let Some(id) = &original.message_id {
        references.push(id.clone());
    }
    Draft {
        account: account.to_string(),
        to: join(&to),
        cc: join(&cc),
        subject: prefixed(&original.subject, "Re:"),
        body: format!(
            "\n{}\nOn {}, {} wrote:\n{}\n",
            signature_block(signature),
            format_date(original.date),
            from_label,
            quote(body)
        ),
        in_reply_to: original.message_id.clone(),
        references: (!references.is_empty()).then(|| references.join(" ")),
        ..Default::default()
    }
}

/// Build a forward draft. Original attachments are not carried over.
pub fn forward_draft(
    account: &str,
    original: &ParsedMessage,
    body: &str,
    signature: &str,
) -> Draft {
    let from_label = original
        .from
        .as_ref()
        .map(Contact::to_string)
        .unwrap_or_default();
    Draft {
        account: account.to_string(),
        subject: prefixed(&original.subject, "Fwd:"),
        body: format!(
            "\n{}\n---------- Forwarded message ----------\nFrom: {}\nDate: {}\nSubject: {}\nTo: {}\n\n{}\n",
            signature_block(signature),
            from_label,
            format_date(original.date),
            original.subject,
            join(&original.to),
            body
        ),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::parse;

    #[test]
    fn validates_addresses() {
        for ok in ["a@b.co", "first.last+tag@sub.example.org"] {
            assert!(is_valid_address(ok), "{ok}");
        }
        for bad in [
            "", "a", "a@b", "@b.co", "a b@c.de", "a@@b.co", "a@b..co", "a<@b.co", "a@-b.co",
        ] {
            assert!(!is_valid_address(bad), "{bad}");
        }
    }

    #[test]
    fn parses_recipient_lists() {
        let list =
            parse_recipients("Ann Lee <ann@x.org>; bob@y.org, \"Doe, Jo\" <jo@z.org>").unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].name.as_deref(), Some("Ann Lee"));
        assert_eq!(list[2].name.as_deref(), Some("Doe, Jo"));
        assert!(
            parse_recipients("ann@x.org, nope")
                .unwrap_err()
                .contains("nope")
        );
        assert!(parse_recipients("  ").unwrap().is_empty());
    }

    fn outgoing(to: &str) -> Draft {
        Draft {
            to: to.into(),
            subject: "Hello".into(),
            body: "Body text".into(),
            ..Default::default()
        }
    }

    #[test]
    fn requires_a_recipient() {
        let me = Contact {
            name: None,
            address: "me@x.org".into(),
        };
        assert!(Outgoing::from_draft(&outgoing(""), me.clone()).is_err());
        assert!(
            Outgoing::from_draft(&outgoing("bad"), me)
                .unwrap_err()
                .starts_with("To:")
        );
    }

    #[test]
    fn builds_message_without_bcc_header() {
        let me = Contact {
            name: Some("Me".into()),
            address: "me@x.org".into(),
        };
        let mut draft = outgoing("ann@x.org");
        draft.bcc = "secret@x.org".into();
        draft.subject = "Café".into();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        fs::write(&file, "attached").unwrap();
        draft.attachments = vec![file.to_string_lossy().into_owned()];
        let out = Outgoing::from_draft(&draft, me).unwrap();
        assert_eq!(out.recipients().count(), 2);
        let raw = out.build().unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.to_lowercase().contains("bcc"));
        assert!(!text.contains("secret@x.org"));
        let parsed = parse(&raw);
        assert_eq!(parsed.subject, "Café");
        assert_eq!(parsed.attachments[0].filename, "note.txt");
        assert!(parsed.plain.unwrap().contains("Body text"));
    }

    #[test]
    fn missing_attachment_is_an_error() {
        let me = Contact {
            name: None,
            address: "me@x.org".into(),
        };
        let mut draft = outgoing("ann@x.org");
        draft.attachments = vec!["/definitely/missing.bin".into()];
        assert!(Outgoing::from_draft(&draft, me).unwrap().build().is_err());
    }

    fn original() -> ParsedMessage {
        parse(b"From: Ann <ann@x.org>\r\nTo: me@x.org, Bob <bob@x.org>\r\nCc: cy@x.org\r\nSubject: Plan\r\nMessage-ID: <abc@x.org>\r\nReferences: <root@x.org>\r\nDate: Tue, 14 Nov 2023 08:00:00 +0000\r\n\r\nline one\r\n\r\nline two\r\n")
    }

    #[test]
    fn reply_all_excludes_self_and_threads() {
        let d = reply_draft(
            "acc",
            "ME@x.org",
            &original(),
            "line one\n\nline two",
            "",
            true,
        );
        assert_eq!(d.subject, "Re: Plan");
        assert!(d.to.contains("ann@x.org"));
        assert!(!d.cc.contains("me@x.org"));
        assert!(d.cc.contains("bob@x.org") && d.cc.contains("cy@x.org"));
        assert_eq!(d.in_reply_to.as_deref(), Some("abc@x.org"));
        assert_eq!(d.references.as_deref(), Some("root@x.org abc@x.org"));
        assert!(d.body.contains("> line one\n>\n> line two"));
        let again = reply_draft(
            "acc",
            "me@x.org",
            &parse(b"Subject: Re: Plan\r\n\r\n"),
            "",
            "",
            false,
        );
        assert_eq!(again.subject, "Re: Plan");
    }

    #[test]
    fn forward_includes_original_details() {
        let d = forward_draft("acc", &original(), "line one", "Sig");
        assert_eq!(d.subject, "Fwd: Plan");
        assert!(d.body.contains("Forwarded message") && d.body.contains("line one"));
        assert!(d.body.contains("-- \nSig"));
        assert!(d.to.is_empty());
    }
}
