//! 单行文本输入框。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar as _;

#[derive(Debug, Clone, Default)]
pub(crate) struct TextInput {
    chars: Vec<char>,
    cursor: usize,
}

impl TextInput {
    pub(crate) fn new(value: &str) -> Self {
        let chars: Vec<char> = value.chars().collect();
        let cursor = chars.len();
        Self { chars, cursor }
    }

    pub(crate) fn value(&self) -> String {
        self.chars.iter().collect()
    }

    pub(crate) fn clear(&mut self) {
        self.chars.clear();
        self.cursor = 0;
    }

    /// 插入粘贴的文本。换行和控制字符丢弃，输入框只有一行。
    pub(crate) fn insert_str(&mut self, text: &str) {
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            self.chars.insert(self.cursor, ch);
            self.cursor += 1;
        }
    }

    /// 处理一次按键。返回 false 表示这个键不归输入框管。
    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = self.chars.len(),
            KeyCode::Char('u') if ctrl => {
                self.chars.drain(..self.cursor);
                self.cursor = 0;
            }
            KeyCode::Char('k') if ctrl => self.chars.truncate(self.cursor),
            KeyCode::Char('w') if ctrl => self.delete_word(),
            KeyCode::Char(ch) if !ctrl && !alt => {
                self.chars.insert(self.cursor, ch);
                self.cursor += 1;
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.chars.remove(self.cursor);
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.chars.len() {
                    self.chars.remove(self.cursor);
                }
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.chars.len()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.chars.len(),
            _ => return false,
        }
        true
    }

    fn delete_word(&mut self) {
        let mut start = self.cursor;
        while start > 0 && self.chars[start - 1].is_whitespace() {
            start -= 1;
        }
        while start > 0 && !self.chars[start - 1].is_whitespace() {
            start -= 1;
        }
        self.chars.drain(start..self.cursor);
        self.cursor = start;
    }

    /// 在 `columns` 列里能显示的那一段，以及光标在其中的列。内容过长时横向滚动，保证光标可见。
    pub(crate) fn view(&self, columns: usize) -> (String, usize) {
        let columns = columns.max(1);
        let char_width = |ch: &char| ch.width().unwrap_or(0);
        let mut start = self.cursor;
        let mut before = 0;
        while start > 0 {
            let w = char_width(&self.chars[start - 1]);
            // 给光标本身留一列。
            if before + w > columns - 1 {
                break;
            }
            before += w;
            start -= 1;
        }
        let mut text = String::new();
        let mut used = 0;
        for ch in &self.chars[start..] {
            let w = char_width(ch);
            if used + w > columns {
                break;
            }
            text.push(*ch);
            used += w;
        }
        (text, before)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(input: &mut TextInput, code: KeyCode) {
        input.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    #[test]
    fn edits_happen_at_the_cursor() {
        let mut input = TextInput::new("ac");
        press(&mut input, KeyCode::Left);
        press(&mut input, KeyCode::Char('b'));
        assert_eq!(input.value(), "abc");
        press(&mut input, KeyCode::Backspace);
        assert_eq!(input.value(), "ac");
        press(&mut input, KeyCode::Delete);
        assert_eq!(input.value(), "a");
    }

    #[test]
    fn pasted_text_loses_its_line_breaks() {
        let mut input = TextInput::default();
        input.insert_str("https://example.com/sub\n");
        assert_eq!(input.value(), "https://example.com/sub");
    }

    #[test]
    fn control_w_removes_the_previous_word() {
        let mut input = TextInput::new("one two  ");
        input.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(input.value(), "one ");
    }

    #[test]
    fn the_view_scrolls_to_keep_the_cursor_visible() {
        let input = TextInput::new("abcdefghij");
        let (text, cursor) = input.view(5);
        assert_eq!(text, "ghij");
        assert_eq!(cursor, 4);

        let wide = TextInput::new("中文输入");
        let (text, cursor) = wide.view(5);
        assert_eq!(text, "输入");
        assert_eq!(cursor, 4);
    }
}
