//! Single-line text input with a cursor, used by forms and prompts.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextField {
    text: String,
    /// Cursor position in characters.
    cursor: usize,
    masked: bool,
}

impl TextField {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.chars().count();
        Self {
            text,
            cursor,
            masked: false,
        }
    }

    pub fn masked() -> Self {
        Self {
            masked: true,
            ..Self::default()
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_masked(&self) -> bool {
        self.masked
    }

    pub fn set(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.cursor = self.text.chars().count();
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    fn byte_index(&self, chars: usize) -> usize {
        self.text
            .char_indices()
            .nth(chars)
            .map_or(self.text.len(), |(i, _)| i)
    }

    pub fn insert(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        let at = self.byte_index(self.cursor);
        self.text.insert(at, c);
        self.cursor += 1;
    }

    pub fn insert_str(&mut self, s: &str) {
        for c in s.chars().filter(|c| !c.is_control()) {
            self.insert(c);
        }
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor -= 1;
        let at = self.byte_index(self.cursor);
        self.text.remove(at);
    }

    pub fn delete(&mut self) {
        if self.cursor < self.text.chars().count() {
            let at = self.byte_index(self.cursor);
            self.text.remove(at);
        }
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.text.chars().count());
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.text.chars().count();
    }

    /// Delete the word before the cursor.
    pub fn delete_word(&mut self) {
        while self.cursor > 0 && self.char_before().is_some_and(char::is_whitespace) {
            self.backspace();
        }
        while self.cursor > 0 && self.char_before().is_some_and(|c| !c.is_whitespace()) {
            self.backspace();
        }
    }

    pub fn delete_to_start(&mut self) {
        let at = self.byte_index(self.cursor);
        self.text.drain(..at);
        self.cursor = 0;
    }

    fn char_before(&self) -> Option<char> {
        self.text.chars().nth(self.cursor.checked_sub(1)?)
    }

    /// Apply an editing key. Returns true when the key was an edit key.
    pub fn handle_key(&mut self, key: &KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('a') if ctrl => self.home(),
            KeyCode::Char('e') if ctrl => self.end(),
            KeyCode::Char('u') if ctrl => self.delete_to_start(),
            KeyCode::Char('w') if ctrl => self.delete_word(),
            KeyCode::Char(_) if ctrl || key.modifiers.contains(KeyModifiers::ALT) => return false,
            KeyCode::Char(c) => self.insert(c),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left => self.left(),
            KeyCode::Right => self.right(),
            KeyCode::Home => self.home(),
            KeyCode::End => self.end(),
            _ => return false,
        }
        true
    }

    /// Text as displayed (masked fields show bullets).
    pub fn display(&self) -> String {
        if self.masked {
            "•".repeat(self.text.chars().count())
        } else {
            self.text.clone()
        }
    }

    /// Display columns before the cursor.
    pub fn cursor_column(&self) -> usize {
        self.display()
            .chars()
            .take(self.cursor)
            .map(|c| c.width().unwrap_or(0))
            .sum()
    }

    /// Move the cursor to the character nearest a display column.
    pub fn set_cursor_column(&mut self, column: usize) {
        let mut width = 0;
        let mut index = 0;
        for c in self.display().chars() {
            let w = c.width().unwrap_or(0);
            if width + w > column {
                break;
            }
            width += w;
            index += 1;
        }
        self.cursor = index;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_text_with_unicode() {
        let mut f = TextField::default();
        f.insert_str("héllo");
        f.left();
        f.left();
        f.insert('X');
        assert_eq!(f.text(), "hélXlo");
        f.backspace();
        f.delete();
        assert_eq!(f.text(), "hélo");
        f.home();
        f.delete();
        assert_eq!(f.text(), "élo");
        f.end();
        assert_eq!(f.cursor_column(), 3);
    }

    #[test]
    fn ignores_control_characters_and_handles_bounds() {
        let mut f = TextField::new("ab");
        f.insert('\n');
        f.insert_str("\x1b[0m");
        assert_eq!(f.text(), "ab[0m");
        let mut empty = TextField::default();
        empty.backspace();
        empty.delete();
        empty.left();
        assert_eq!(empty.text(), "");
    }

    #[test]
    fn deletes_words_and_masks() {
        let mut f = TextField::new("one two  ");
        f.delete_word();
        assert_eq!(f.text(), "one ");
        f.delete_to_start();
        assert!(f.is_empty());
        let mut m = TextField::masked();
        m.insert_str("pw");
        assert_eq!(m.display(), "••");
        assert_eq!(m.text(), "pw");
    }

    #[test]
    fn places_cursor_by_column() {
        let mut f = TextField::new("abcd");
        f.set_cursor_column(2);
        f.insert('-');
        assert_eq!(f.text(), "ab-cd");
    }
}
