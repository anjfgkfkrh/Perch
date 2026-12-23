use std::borrow::Cow;
use std::cmp::Reverse;
use std::ops::Range;

use pulldown_cmark::Alignment;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::StyledText;

const SEPARATOR: &str = " │ ";
const DIVIDER: &str = "─┼─";
const SEPARATOR_WIDTH: usize = 3;
const MIN_COLUMN_WIDTH: usize = 3;

pub(super) struct Table {
    alignments: Vec<Alignment>,
    rows: Vec<Vec<StyledText>>,
    source: Range<usize>,
    file_links: Vec<(Range<usize>, String)>,
}

impl Table {
    pub(super) fn new(alignments: Vec<Alignment>, source: Range<usize>) -> Self {
        Self {
            alignments,
            rows: Vec::new(),
            source,
            file_links: Vec::new(),
        }
    }

    pub(super) fn start_row(&mut self) {
        self.rows.push(Vec::new());
    }

    pub(super) fn push_cell(&mut self, cell: StyledText) {
        self.rows.last_mut().unwrap().push(cell);
    }

    pub(super) fn file_link(&mut self, range: Range<usize>, label: String) {
        self.file_links.push((range, label));
    }

    pub(super) fn source<'a>(&self, body: &'a str) -> Cow<'a, str> {
        if self.file_links.is_empty() {
            return Cow::Borrowed(&body[self.source.clone()]);
        }
        let mut source = String::new();
        let mut start = self.source.start;
        for (range, label) in &self.file_links {
            source.push_str(&body[start..range.start]);
            source.push_str(label);
            start = range.end;
        }
        source.push_str(&body[start..self.source.end]);
        Cow::Owned(source)
    }

    fn column_widths(&self, width: usize) -> Option<Vec<usize>> {
        let mut widths = vec![1; self.alignments.len()];
        for row in &self.rows {
            for (width, cell) in widths.iter_mut().zip(row) {
                let natural = cell
                    .segments(0..cell.text.len())
                    .map(|(text, _)| text.width())
                    .sum::<usize>();
                *width = (*width).max(natural);
            }
        }
        let available = width.checked_sub(SEPARATOR_WIDTH * widths.len().saturating_sub(1))?;
        let total = widths.iter().sum::<usize>();
        if total > available {
            if available < MIN_COLUMN_WIDTH * widths.len() {
                return None;
            }
            for _ in available..total {
                let widest = widths
                    .iter_mut()
                    .enumerate()
                    .max_by_key(|(column, width)| (**width, Reverse(*column)))
                    .unwrap()
                    .1;
                // While the total exceeds the budget, the widest column exceeds the minimum.
                *widest -= 1;
            }
        }
        Some(widths)
    }

    pub(super) fn render(&self, width: usize, base: Style) -> Option<Vec<Line<'static>>> {
        let widths = self.column_widths(width)?;
        let mut lines = Vec::new();
        for (index, row) in self.rows.iter().enumerate() {
            let mut wrapped = row
                .iter()
                .zip(&widths)
                .map(|(cell, &width)| cell.wrap(width, true).into_iter())
                .collect::<Vec<_>>();
            let height = wrapped
                .iter()
                .map(ExactSizeIterator::len)
                .max()
                .unwrap_or(1);
            for _ in 0..height {
                let mut spans = Vec::new();
                for (column, (&width, &alignment)) in
                    widths.iter().zip(&self.alignments).enumerate()
                {
                    if column > 0 {
                        spans.push(Span::styled(SEPARATOR, base));
                    }
                    let cell = wrapped
                        .get_mut(column)
                        .and_then(Iterator::next)
                        .unwrap_or_default();
                    let padding = width - cell.width();
                    let left = match alignment {
                        Alignment::None | Alignment::Left => 0,
                        Alignment::Center => padding / 2,
                        Alignment::Right => padding,
                    };
                    if left > 0 {
                        spans.push(Span::styled(" ".repeat(left), base));
                    }
                    spans.extend(cell.spans);
                    if padding > left {
                        spans.push(Span::styled(" ".repeat(padding - left), base));
                    }
                }
                lines.push(Line::from(spans));
            }
            if index == 0 {
                let divider = widths
                    .iter()
                    .map(|&width| "─".repeat(width))
                    .collect::<Vec<_>>();
                lines.push(Line::from(Span::styled(divider.join(DIVIDER), base)));
            }
        }
        Some(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Company;
    use crate::markdown::{Theme, render};
    use crate::room::Room;
    use crate::{render::render_message, settings::Style as MessageStyle};
    use ratatui::style::{Color, Modifier};

    fn theme() -> Theme {
        Theme {
            base: Style::new().fg(Color::White).bg(Color::Rgb(28, 38, 66)),
            accent: Color::Cyan,
            colors: Default::default(),
        }
    }

    #[test]
    fn aligns_columns_by_display_width_and_bolds_header() {
        let body = "| Left | Center | Right |\n| :-- | :-: | --: |\n| 한 | abc | x |\n| z | 글 |";
        let theme = theme();
        let lines = render(body, 40, &theme);
        assert_eq!(
            lines.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                "Left │ Center │ Right",
                "─────┼────────┼──────",
                "한   │  abc   │     x",
                "z    │   글   │      ",
            ],
        );
        for span in &lines[0].spans {
            if span.content == SEPARATOR {
                assert_eq!(span.style, theme.base);
            } else {
                assert!(span.style.add_modifier.contains(Modifier::BOLD));
            }
        }
        assert!(lines.iter().all(|line| line.width() == 21));
    }

    #[test]
    fn preserves_cell_formatting() {
        let body = "| 제목 | [link](url) |\n| -- | -- |\n| **굵게** *기울임* | `code` |";
        let mut room = Room::new("방");
        let id = room.add_participant(Company::Anthropic, "opus", "high").id;
        let no = room.push_ai(id, body, vec![]);
        let lines = render_message(
            &room,
            room.message_by_no(crate::room::MessageRef::Ai(no)).unwrap(),
            MessageStyle::Plain,
            60,
            crate::settings::Tools::Off,
            &Default::default(),
        );
        let spans = lines[1..4].iter().flat_map(|line| &line.spans);
        for (content, modifier) in [
            ("link", Modifier::BOLD | Modifier::UNDERLINED),
            (" (url)", Modifier::BOLD | Modifier::DIM),
            ("굵게", Modifier::BOLD),
            ("기울임", Modifier::ITALIC),
        ] {
            assert!(
                spans
                    .clone()
                    .any(|span| span.content == content
                        && span.style.add_modifier.contains(modifier))
            );
        }
        assert!(spans.clone().any(
            |span| span.content == "code" && span.style.fg == Some(theme().colors.inline_code)
        ));
    }

    #[test]
    fn keeps_pipes_in_paragraphs_and_applies_container_styles_to_tables() {
        assert_eq!(render("a | b", 20, &theme())[0].to_string(), "a | b");
        let body = "> - a | bb\n>   -- | --\n>   c | d";
        let theme = theme();
        let lines = render(body, 12, &theme);
        assert_eq!(
            lines.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["│ • a │ bb", "│   ──┼───", "│   c │ d "],
        );
        assert!(
            lines.iter().flat_map(|line| &line.spans).all(|span| span
                .style
                .add_modifier
                .contains(Modifier::DIM)
                && span.style.bg == theme.base.bg)
        );
    }

    #[test]
    fn shrinks_the_widest_column_first_and_breaks_ties_on_the_left() {
        let body = "| Name | ID |\n| -- | -- |\n| one two? | abcdef |";
        let theme = theme();
        for (width, divider) in [(16, "────────┼───────"), (14, "──────┼───────")]
        {
            let lines = render(body, width, &theme);
            assert_eq!(lines[1].to_string(), divider);
        }
        let lines = render(body, 14, &theme);
        assert_eq!(lines[2].to_string(), "one   │ abcdef");
        assert_eq!(lines[3].to_string(), "two?  │       ");
    }

    #[test]
    fn fits_tables_and_source_within_widths_zero_through_sixty() {
        let body = "| 이름 | **설명** | 기호 |\n| :-- | :-: | --: |\n| 한글 칸 | 여러 단어와 `코드` | 👩‍🚀 |";
        let quoted = body
            .lines()
            .map(|row| format!("> {row}\n"))
            .collect::<String>();
        let theme = theme();
        for width in 0..=60 {
            for body in [body, quoted.as_str()] {
                assert!(
                    render(body, width, &theme)
                        .iter()
                        .all(|line| line.width() <= width),
                    "width {width}: {body}"
                );
            }
        }
    }

    #[test]
    fn preserves_source_text_and_base_style_when_columns_cannot_fit() {
        let body = "| **한글** | 긴 제목 |\n| :-- | --: |\n| `코드` | [링크](url) |";
        let theme = theme();
        let lines = render(body, 8, &theme);
        let text = lines.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(text, crate::text::wrap(body, 8));
        let non_whitespace = |text: &str| {
            text.chars()
                .filter(|ch| !ch.is_whitespace())
                .collect::<String>()
        };
        assert_eq!(non_whitespace(&text.concat()), non_whitespace(body));
        assert!(
            lines
                .iter()
                .flat_map(|line| &line.spans)
                .all(|span| span.style == theme.base)
        );
        assert!(
            render(body, 9, &theme)
                .iter()
                .any(|line| line.to_string() == "────┼────")
        );
    }
}
