use std::{ops::Range, path::PathBuf};

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Default)]
pub struct InputLine {
    text: String,
    cursor: usize,
    first_visible: usize,
    prefilled: bool,
    first_row: usize,
    tokens: Vec<Token>,
}

struct Token {
    range: Range<usize>,
    content: TokenContent,
}

enum TokenContent {
    Paste(String),
    Attachment(PathBuf),
}

pub struct InputRows<'a> {
    pub lines: Vec<&'a str>,
    pub first_row: usize,
    pub cursor_row: u16,
    pub cursor_column: u16,
}

impl InputLine {
    pub fn contents(&self) -> (&str, usize) {
        (&self.text, self.cursor)
    }

    pub(super) fn has_draft(&self) -> bool {
        !self.prefilled && !self.text.is_empty()
    }

    pub(super) fn prefill(&mut self, text: String) {
        self.replace(text);
        self.prefilled = true;
    }

    pub fn complete(&mut self, range: Range<usize>, value: &str) {
        let start = range.start;
        let end = self.text[range.end..]
            .find(|ch: char| ch == '\n' || !ch.is_whitespace())
            .map_or(self.text.len(), |offset| range.end + offset);
        self.edit_range(start..end, &format!("{value} "));
    }

    fn edit_range(&mut self, mut range: Range<usize>, value: &str) {
        self.tokens.retain(|token| {
            let overlap = token.range.start < range.end && range.start < token.range.end;
            if overlap {
                range.start = range.start.min(token.range.start);
                range.end = range.end.max(token.range.end);
            }
            !overlap
        });
        for token in self
            .tokens
            .iter_mut()
            .filter(|token| token.range.start >= range.end)
        {
            token.range.start = token.range.start - range.len() + value.len();
            token.range.end = token.range.end - range.len() + value.len();
        }
        self.prefilled = false;
        self.text.replace_range(range.clone(), value);
        self.cursor = range.start + value.len();
        self.first_visible = self.first_visible.min(range.start);
    }

    pub fn insert_text(&mut self, text: &str) {
        self.edit_range(self.cursor..self.cursor, text);
    }

    pub fn insert(&mut self, ch: char) {
        if !ch.is_control() || ch == '\n' {
            self.insert_text(ch.encode_utf8(&mut [0; 4]));
        }
    }

    pub fn insert_collapsed(&mut self, number: u64, text: String, lines: usize) {
        self.insert_token(
            &format!("[붙여넣은 글 #{number} +{lines}줄]"),
            TokenContent::Paste(text),
        );
    }

    pub fn insert_attachment(&mut self, number: u64, path: PathBuf) {
        let kind = if crate::cli::image_mime(&path).is_some() {
            "image"
        } else {
            "file"
        };
        self.insert_token(
            &format!("[{kind} #{number}]"),
            TokenContent::Attachment(path),
        );
    }

    fn insert_token(&mut self, label: &str, content: TokenContent) {
        let start = self.cursor;
        self.insert_text(label);
        let index = self
            .tokens
            .partition_point(|token| token.range.start < start);
        self.tokens.insert(
            index,
            Token {
                range: start..self.cursor,
                content,
            },
        );
    }

    pub fn left(&mut self) {
        if let Some(token) = self
            .tokens
            .iter()
            .find(|token| token.range.end == self.cursor)
        {
            self.cursor = token.range.start;
        } else if let Some(ch) = self.text[..self.cursor]
            .chars()
            .next_back()
            .filter(|&ch| ch != '\n')
        {
            self.cursor -= ch.len_utf8();
        }
    }

    pub fn right(&mut self) {
        if let Some(token) = self
            .tokens
            .iter()
            .find(|token| token.range.start == self.cursor)
        {
            self.cursor = token.range.end;
        } else if let Some(ch) = self.text[self.cursor..]
            .chars()
            .next()
            .filter(|&ch| ch != '\n')
        {
            self.cursor += ch.len_utf8();
        }
    }

    pub fn backspace(&mut self) {
        if let Some(ch) = self.text[..self.cursor].chars().next_back() {
            self.edit_range(self.cursor - ch.len_utf8()..self.cursor, "");
        }
    }

    pub fn delete(&mut self) {
        if let Some(ch) = self.text[self.cursor..].chars().next() {
            self.edit_range(self.cursor..self.cursor + ch.len_utf8(), "");
        }
    }

    pub fn home(&mut self) {
        self.cursor = self.line_start();
    }

    pub fn end(&mut self) {
        self.cursor = self.line_end();
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor]
            .rfind('\n')
            .map_or(0, |index| index + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |offset| self.cursor + offset)
    }

    pub fn replace(&mut self, text: String) {
        *self = Self {
            cursor: text.len(),
            text,
            ..Self::default()
        };
    }

    pub fn move_line(&mut self, down: bool) -> bool {
        let start = self.line_start();
        let target = if down {
            let end = self.line_end();
            if end == self.text.len() {
                return false;
            }
            let next = end + 1;
            let next_end = self.text[next..]
                .find('\n')
                .map_or(self.text.len(), |offset| next + offset);
            next..next_end
        } else {
            if start == 0 {
                return false;
            }
            let end = start - 1;
            let previous = self.text[..end].rfind('\n').map_or(0, |index| index + 1);
            previous..end
        };
        let column = self.text[start..self.cursor].width();
        self.cursor = target.start + crate::text::fitting_prefix(&self.text[target], column).len();
        if let Some(token) = self
            .tokens
            .iter()
            .find(|token| token.range.start < self.cursor && self.cursor < token.range.end)
        {
            self.cursor = token.range.start;
        }
        self.first_visible = 0;
        true
    }

    pub fn line_count(&self) -> usize {
        self.text.bytes().filter(|&byte| byte == b'\n').count() + 1
    }

    pub fn visible_rows(&mut self, width: u16, height: u16) -> InputRows<'_> {
        let cursor_row = self.text[..self.cursor]
            .bytes()
            .filter(|&byte| byte == b'\n')
            .count();
        let height = usize::from(height.max(1));
        self.first_row = self
            .first_row
            .min(cursor_row)
            .max((cursor_row + 1).saturating_sub(height))
            .min(self.line_count().saturating_sub(height));
        let first_row = self.first_row;
        let cursor_start = self.line_start();
        let cursor_end = self.line_end();
        let (_, cursor_column) = self.visible(width);
        let visible_start = if width == 0 {
            cursor_end
        } else {
            self.first_visible
        };
        let mut lines: Vec<_> = self.text.split('\n').skip(first_row).take(height).collect();
        if let Some(line) = lines.get_mut(cursor_row - first_row) {
            *line = &self.text[visible_start.max(cursor_start)..cursor_end];
        }
        InputRows {
            lines,
            first_row,
            cursor_row: (cursor_row - first_row) as u16,
            cursor_column,
        }
    }

    pub fn first_collapsed_paste(&self) -> Option<usize> {
        self.tokens
            .iter()
            .find(|token| matches!(token.content, TokenContent::Paste(_)))
            .map(|token| token.range.start)
    }

    pub fn take(&mut self) -> String {
        self.take_submission().0
    }

    pub fn take_submission(&mut self) -> (String, Vec<PathBuf>) {
        let input = std::mem::take(self);
        let mut text = String::new();
        let mut attachments = Vec::new();
        let mut end = 0;
        for token in input.tokens {
            text.push_str(&input.text[end..token.range.start]);
            match token.content {
                TokenContent::Paste(original) => text.push_str(&original),
                TokenContent::Attachment(path) => {
                    text.push_str(&input.text[token.range.clone()]);
                    attachments.push(path);
                }
            }
            end = token.range.end;
        }
        text.push_str(&input.text[end..]);
        (text, attachments)
    }

    pub fn visible(&mut self, width: u16) -> (&str, u16) {
        if width == 0 {
            return ("", 0);
        }
        let line_start = self.line_start();
        let line_end = self.line_end();
        self.first_visible = self.first_visible.clamp(line_start, self.cursor);
        let width = usize::from(width);
        let mut column = self.text[self.first_visible..self.cursor].width();
        if column >= width {
            let mut start = self.cursor;
            let mut cells = 0;
            for (offset, ch) in self.text[self.first_visible..self.cursor]
                .char_indices()
                .rev()
            {
                cells += ch.width().unwrap_or(0);
                if cells >= width {
                    break;
                }
                start = self.first_visible + offset;
            }
            self.first_visible = start;
            column = self.text[start..self.cursor].width();
            while column >= width {
                let ch = self.text[self.first_visible..self.cursor]
                    .chars()
                    .next()
                    .expect("a nonzero display column has a character");
                self.first_visible += ch.len_utf8();
                column = self.text[self.first_visible..self.cursor].width();
            }
        } else if self.first_visible > line_start && self.text[line_start..line_end].width() < width
        {
            self.first_visible = line_start;
            column = self.text[line_start..self.cursor].width();
        }
        (&self.text[self.first_visible..line_end], column as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_korean_text_and_positions_the_cursor_in_columns() {
        let mut input = InputLine::default();
        for ch in "가나x".chars() {
            input.insert(ch);
        }
        input.left();
        assert_eq!(input.visible(10), ("가나x", 4));
        input.backspace();
        assert_eq!(input.visible(10), ("가x", 2));
        input.home();
        input.delete();
        input.right();
        input.insert('한');
        assert_eq!(input.visible(10), ("x한", 3));
        assert_eq!(input.take(), "x한");
        assert_eq!(input.visible(10), ("", 0));
    }

    #[test]
    fn backspace_at_start_preserves_text() {
        let mut input = InputLine::default();
        input.insert('한');
        input.home();
        input.backspace();
        assert_eq!(input.take(), "한");
    }

    #[test]
    fn scrolls_without_splitting_wide_characters() {
        let mut input = InputLine::default();
        for ch in "한글ab".chars() {
            input.insert(ch);
        }
        assert_eq!(input.visible(4), ("ab", 2));
        assert_eq!(input.visible(10), ("한글ab", 6));
        input.home();
        assert_eq!(input.visible(4), ("한글ab", 0));
        input.end();
        assert_eq!(input.visible(1), ("", 0));
    }
}
