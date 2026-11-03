//! State of the message composer.

use ratatui_textarea::{TextArea, WrapMode};

use crate::model::{AccountId, Draft};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposeField {
    From,
    To,
    Cc,
    Bcc,
    Subject,
    Body,
}

impl ComposeField {
    pub const ORDER: [ComposeField; 6] = [
        Self::From,
        Self::To,
        Self::Cc,
        Self::Bcc,
        Self::Subject,
        Self::Body,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::From => "From",
            Self::To => "To",
            Self::Cc => "Cc",
            Self::Bcc => "Bcc",
            Self::Subject => "Subject",
            Self::Body => "",
        }
    }
}

pub struct Composer {
    /// Draft row id once persisted; 0 before the first save.
    pub draft_id: i64,
    pub account: AccountId,
    pub in_reply_to: Option<String>,
    pub references: Option<String>,
    pub to: TextArea<'static>,
    pub cc: TextArea<'static>,
    pub bcc: TextArea<'static>,
    pub subject: TextArea<'static>,
    pub body: TextArea<'static>,
    pub attachments: Vec<String>,
    pub focus: ComposeField,
    /// Validation or sending error shown above the form.
    pub error: Option<String>,
    pub sending: bool,
    /// Changed since the last save.
    pub dirty: bool,
    pub original: Draft,
}

fn line(text: &str) -> TextArea<'static> {
    let mut area = TextArea::new(vec![text.replace(['\n', '\r'], " ")]);
    area.set_max_histories(100);
    area
}

impl Composer {
    pub fn from_draft(draft: Draft) -> Self {
        let mut body = TextArea::new(draft.body.lines().map(String::from).collect::<Vec<_>>());
        if draft.body.ends_with('\n') || draft.body.is_empty() {
            body.insert_newline();
            body.delete_char();
        }
        body.set_wrap_mode(WrapMode::WordOrGlyph);
        body.set_tab_length(4);
        let focus = if draft.to.is_empty() {
            ComposeField::To
        } else {
            ComposeField::Body
        };
        let mut composer = Self {
            draft_id: draft.id,
            account: draft.account.clone(),
            in_reply_to: draft.in_reply_to.clone(),
            references: draft.references.clone(),
            to: line(&draft.to),
            cc: line(&draft.cc),
            bcc: line(&draft.bcc),
            subject: line(&draft.subject),
            body,
            attachments: draft.attachments.clone(),
            focus,
            error: None,
            sending: false,
            dirty: false,
            original: draft,
        };
        if composer.focus == ComposeField::Body {
            composer.body.move_cursor(ratatui_textarea::CursorMove::Top);
        }
        composer
    }

    pub fn field_mut(&mut self, field: ComposeField) -> Option<&mut TextArea<'static>> {
        match field {
            ComposeField::From => None,
            ComposeField::To => Some(&mut self.to),
            ComposeField::Cc => Some(&mut self.cc),
            ComposeField::Bcc => Some(&mut self.bcc),
            ComposeField::Subject => Some(&mut self.subject),
            ComposeField::Body => Some(&mut self.body),
        }
    }

    pub fn next_field(&mut self) {
        self.shift_field(1);
    }

    pub fn prev_field(&mut self) {
        self.shift_field(-1);
    }

    fn shift_field(&mut self, delta: isize) {
        let order = ComposeField::ORDER;
        let index = order.iter().position(|f| *f == self.focus).unwrap_or(0) as isize;
        let next = (index + delta).rem_euclid(order.len() as isize) as usize;
        self.focus = order[next];
    }

    fn joined(area: &TextArea<'_>) -> String {
        area.lines().join(" ").trim().to_string()
    }

    /// Snapshot the editable state as a draft.
    pub fn to_draft(&self) -> Draft {
        Draft {
            id: self.draft_id,
            account: self.account.clone(),
            to: Self::joined(&self.to),
            cc: Self::joined(&self.cc),
            bcc: Self::joined(&self.bcc),
            subject: Self::joined(&self.subject),
            body: self.body.lines().join("\n"),
            attachments: self.attachments.clone(),
            in_reply_to: self.in_reply_to.clone(),
            references: self.references.clone(),
            updated: chrono::Utc::now().timestamp(),
        }
    }

    /// Nothing worth saving: no recipients, subject, attachments, and the
    /// body is only what the template provided.
    pub fn is_blank(&self) -> bool {
        let draft = self.to_draft();
        draft.to.is_empty()
            && draft.cc.is_empty()
            && draft.bcc.is_empty()
            && draft.subject.is_empty()
            && draft.attachments.is_empty()
            && draft.body.trim() == self.original.body.trim()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_draft() {
        let draft = Draft {
            account: "a".into(),
            to: "x@y.org".into(),
            subject: "Hi".into(),
            body: "line1\nline2\n".into(),
            attachments: vec!["/tmp/f".into()],
            ..Default::default()
        };
        let composer = Composer::from_draft(draft.clone());
        let back = composer.to_draft();
        assert_eq!(back.to, draft.to);
        assert_eq!(back.subject, "Hi");
        assert_eq!(back.body.trim_end(), "line1\nline2");
        assert_eq!(back.attachments, draft.attachments);
        assert_eq!(composer.focus, ComposeField::Body);
    }

    #[test]
    fn blank_detection_and_field_cycling() {
        let mut composer = Composer::from_draft(Draft {
            account: "a".into(),
            body: "\n\n-- \nsig\n".into(),
            ..Default::default()
        });
        assert!(composer.is_blank());
        composer.subject.insert_str("hello");
        assert!(!composer.is_blank());
        composer.focus = ComposeField::Body;
        composer.next_field();
        assert_eq!(composer.focus, ComposeField::From);
        composer.prev_field();
        assert_eq!(composer.focus, ComposeField::Body);
    }

    #[test]
    fn single_line_fields_never_hold_newlines() {
        let composer = Composer::from_draft(Draft {
            subject: "a\nb".into(),
            ..Default::default()
        });
        assert_eq!(composer.subject.lines().len(), 1);
    }
}
