//! Message parsing and safe text rendering.
//!
//! Parsing is delegated to `mail-parser`. HTML is only ever converted to
//! text; nothing is executed and no remote resource is requested. Text is
//! stripped of terminal control characters before it can reach the screen.

use mail_parser::{Address, MessageParser};

use crate::model::Contact;

/// Largest attachment `attachment_data` will return.
pub const MAX_ATTACHMENT_BYTES: usize = 100 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentInfo {
    /// Part id inside the message, used to extract the data later.
    pub part: u32,
    pub filename: String,
    pub content_type: String,
    pub size: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BodyMode {
    /// Plain text when present, otherwise converted HTML.
    #[default]
    Auto,
    Plain,
    Html,
}

#[derive(Clone, Debug, Default)]
pub struct ParsedMessage {
    pub from: Option<Contact>,
    pub to: Vec<Contact>,
    pub cc: Vec<Contact>,
    pub reply_to: Vec<Contact>,
    pub subject: String,
    pub date: Option<i64>,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub plain: Option<String>,
    pub html_text: Option<String>,
    /// Number of remote images the HTML part references (never fetched).
    pub remote_images: usize,
    pub attachments: Vec<AttachmentInfo>,
    pub headers: Vec<(String, String)>,
    /// The message structure or encoding was damaged.
    pub malformed: bool,
}

impl ParsedMessage {
    /// Return the body for `mode` and the mode actually used.
    pub fn body(&self, mode: BodyMode) -> (&str, BodyMode) {
        let plain = self.plain.as_deref().filter(|t| !t.trim().is_empty());
        let html = self.html_text.as_deref().filter(|t| !t.trim().is_empty());
        match (mode, plain, html) {
            (BodyMode::Html, _, Some(h)) => (h, BodyMode::Html),
            (BodyMode::Plain, Some(p), _) => (p, BodyMode::Plain),
            (_, Some(p), _) => (p, BodyMode::Plain),
            (_, None, Some(h)) => (h, BodyMode::Html),
            _ => ("", BodyMode::Plain),
        }
    }

    pub fn has_both_bodies(&self) -> bool {
        let non_empty = |t: &Option<String>| t.as_deref().is_some_and(|t| !t.trim().is_empty());
        non_empty(&self.plain) && non_empty(&self.html_text)
    }
}

/// Parse a raw RFC 5322 message. Never fails: unreadable input yields an
/// empty message flagged as malformed.
pub fn parse(raw: &[u8]) -> ParsedMessage {
    let Some(message) = MessageParser::new().parse(raw) else {
        return ParsedMessage {
            malformed: true,
            ..Default::default()
        };
    };

    let contacts = |list: Option<mail_parser::AddressList<'_>>| -> Vec<Contact> {
        list.map(|list| {
            list.mailboxes()
                .filter_map(|m| {
                    let address = m.address()?;
                    Some(Contact {
                        name: m.name().map(clean_line).filter(|n| !n.is_empty()),
                        address: clean_line(address),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
    };

    let plain_parts: Vec<String> = message
        .text_body()
        .filter(|p| !p.is_content_type("text", "html"))
        .filter_map(|p| p.text().map(|t| t.into_owned()))
        .collect();
    let plain = (!plain_parts.is_empty()).then(|| sanitize_text(&plain_parts.join("\n\n")));

    let html_parts: Vec<String> = message
        .html_body()
        .filter(|p| p.is_content_type("text", "html"))
        .filter_map(|p| p.html_utf8().map(|t| t.into_owned()))
        .collect();
    let remote_images = html_parts.iter().map(|h| count_remote_images(h)).sum();
    let html_text = (!html_parts.is_empty())
        .then(|| sanitize_text(&mail_parser::html_to_text(&html_parts.join("\n"))));

    let attachments = message
        .attachments()
        .map(|part| AttachmentInfo {
            part: part.id(),
            filename: part
                .attachment_name()
                .map(crate::attachments::sanitize_filename)
                .unwrap_or_else(|| "attachment".to_string()),
            content_type: part
                .content_type()
                .map(|ct| match ct.subtype() {
                    Some(sub) => format!("{}/{}", ct.ctype(), sub),
                    None => ct.ctype().to_string(),
                })
                .unwrap_or_else(|| "application/octet-stream".to_string()),
            size: part.decoded_len(),
        })
        .collect();

    let headers = message
        .headers()
        .iter()
        .map(|h| {
            (
                clean_line(h.raw_name()),
                clean_line(
                    &String::from_utf8_lossy(h.raw_value())
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
            )
        })
        .collect();

    ParsedMessage {
        from: contacts(message.from()).into_iter().next(),
        to: contacts(message.to()),
        cc: contacts(message.cc()),
        reply_to: contacts(message.reply_to()),
        subject: message.subject().map(clean_line).unwrap_or_default(),
        date: message.date().map(|d| d.to_timestamp()),
        message_id: message.message_id().map(clean_line),
        in_reply_to: message
            .in_reply_to()
            .and_then(|l| l.iter().next().map(clean_line)),
        references: message
            .references()
            .map(|l| l.iter().map(clean_line).collect())
            .unwrap_or_default(),
        plain,
        html_text,
        remote_images,
        attachments,
        headers,
        malformed: message.parts().any(|p| p.has_problems()),
    }
}

/// Extract the decoded bytes of one attachment part.
pub fn attachment_data(raw: &[u8], part: u32) -> Result<Vec<u8>, String> {
    let message = MessageParser::new()
        .parse(raw)
        .ok_or_else(|| "message cannot be parsed".to_string())?;
    let part = message
        .attachments()
        .find(|p| p.id() == part)
        .ok_or_else(|| "attachment not found in message".to_string())?;
    if part.decoded_len() > MAX_ATTACHMENT_BYTES {
        return Err("attachment is larger than the 100 MiB limit".to_string());
    }
    Ok(part.decoded().into_owned())
}

fn count_remote_images(html: &str) -> usize {
    let lower = html.to_ascii_lowercase();
    lower
        .match_indices("<img")
        .filter(|(start, _)| {
            let tag_end = lower[*start..].find('>').map_or(lower.len(), |e| start + e);
            let tag = &lower[*start..tag_end];
            tag.contains("src=\"http")
                || tag.contains("src='http")
                || tag.contains("src=\"//")
                || tag.contains("src=http")
        })
        .count()
}

/// Remove characters that could manipulate the terminal or visually spoof
/// text, keeping newlines and tabs. Carriage returns are normalized.
pub fn sanitize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    out.push('\n');
                }
            }
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{200B}'..='\u{200F}'
            | '\u{FEFF}' => {}
            c => out.push(c),
        }
    }
    out
}

/// Sanitize a value that must stay on one line.
pub fn clean_line(text: &str) -> String {
    sanitize_text(text)
        .replace(['\n', '\t'], " ")
        .trim()
        .to_string()
}

/// Whether a parsed `Address` list entry is a group; kept for callers that
/// need the distinction.
pub fn is_group(address: &Address<'_>) -> bool {
    matches!(address, Address::Group(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MULTIPART: &str = "From: Ann <ann@example.com>\r\nTo: Bob <bob@example.com>, carl@example.com\r\nSubject: =?UTF-8?Q?Caf=C3=A9?=\r\nDate: Tue, 14 Nov 2023 08:00:00 +0000\r\nMessage-ID: <m1@example.com>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"B\"\r\n\r\n--B\r\nContent-Type: multipart/alternative; boundary=\"A\"\r\n\r\n--A\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nplain body\r\n--A\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>html <b>body</b></p><img src=\"https://t.example/p.gif\"><script>alert(1)</script>\r\n--A--\r\n--B\r\nContent-Type: application/pdf; name=\"../../etc/report.pdf\"\r\nContent-Disposition: attachment; filename=\"../../etc/report.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nSGVsbG8=\r\n--B--\r\n";

    #[test]
    fn parses_multipart() {
        let m = parse(MULTIPART.as_bytes());
        assert_eq!(m.subject, "Café");
        assert_eq!(m.from.as_ref().unwrap().address, "ann@example.com");
        assert_eq!(m.to.len(), 2);
        assert_eq!(m.plain.as_deref().map(str::trim), Some("plain body"));
        assert!(m.html_text.as_deref().unwrap().contains("html body"));
        assert!(!m.html_text.as_deref().unwrap().contains("alert"));
        assert_eq!(m.remote_images, 1);
        assert_eq!(m.attachments.len(), 1);
        assert_eq!(m.attachments[0].filename, "report.pdf");
        assert_eq!(m.attachments[0].size, 5);
        assert!(m.has_both_bodies());
        assert_eq!(m.body(BodyMode::Html).1, BodyMode::Html);
        assert_eq!(m.body(BodyMode::Auto).1, BodyMode::Plain);
    }

    #[test]
    fn extracts_attachment_bytes() {
        let m = parse(MULTIPART.as_bytes());
        let data = attachment_data(MULTIPART.as_bytes(), m.attachments[0].part).unwrap();
        assert_eq!(data, b"Hello");
        assert!(attachment_data(MULTIPART.as_bytes(), 9999).is_err());
    }

    #[test]
    fn strips_terminal_escapes() {
        assert_eq!(
            sanitize_text("a\u{1b}[31mred\u{7}\r\nb\u{202E}c"),
            "a[31mred\nbc"
        );
        assert_eq!(clean_line("x\ny\t z"), "x y  z");
    }

    #[test]
    fn handles_garbage_and_latin1() {
        let _ = parse(b"\xff\xfe\x00 not an email");
        let latin = b"Subject: t\r\nContent-Type: text/plain; charset=iso-8859-1\r\nContent-Transfer-Encoding: 8bit\r\n\r\ncaf\xe9\r\n";
        assert!(parse(latin).plain.unwrap().contains("café"));
    }

    #[test]
    fn message_without_content_type_is_plain_text() {
        let m = parse(b"Subject: old\r\n\r\nno mime headers here\r\n");
        assert_eq!(
            m.plain.as_deref().map(str::trim),
            Some("no mime headers here")
        );
    }

    #[test]
    fn html_only_falls_back_to_html_text() {
        let raw = b"Subject: h\r\nContent-Type: text/html\r\n\r\n<h1>Title</h1><p>Hi</p>\r\n";
        let m = parse(raw);
        assert_eq!(m.body(BodyMode::Auto).1, BodyMode::Html);
        assert!(m.body(BodyMode::Auto).0.contains("Title"));
    }
}
