use std::{ops::Range, sync::Arc};

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::text::fitting_prefix;

mod code;
mod table;

pub struct Theme {
    pub base: Style,
    pub accent: Color,
    pub colors: Arc<crate::theme::Theme>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct LinkMark {
    pub line: usize,
    pub column: usize,
    pub width: usize,
    pub url: String,
}

#[derive(Default)]
struct StyledText {
    text: String,
    runs: Vec<(usize, Style)>,
    links: Vec<(Range<usize>, String)>,
}

impl StyledText {
    fn push(&mut self, text: &str, style: Style) {
        if text.is_empty() {
            return;
        }
        self.text.push_str(text);
        if let Some((end, last_style)) = self.runs.last_mut()
            && *last_style == style
        {
            *end = self.text.len();
        } else {
            self.runs.push((self.text.len(), style));
        }
    }

    fn segments(&self, range: Range<usize>) -> impl Iterator<Item = (&str, Style)> {
        let mut start = range.start;
        let first = self.runs.partition_point(|(end, _)| *end <= start);
        self.runs[first..].iter().map_while(move |&(end, style)| {
            if start >= range.end {
                return None;
            }
            let end = end.min(range.end);
            let segment = &self.text[start..end];
            start = end;
            Some((segment, style))
        })
    }

    fn fitting_end(&self, start: usize, width: usize) -> usize {
        let end = start + fitting_prefix(&self.text[start..], width).len();
        let mut remaining = width;
        let mut fitted = start;
        // Ratatui measures each span separately, including sequences split by a style change.
        for (segment, _) in self.segments(start..end) {
            let columns = segment.width();
            if columns > remaining {
                return fitted + fitting_prefix(segment, remaining).len();
            }
            fitted += segment.len();
            remaining -= columns;
        }
        end
    }

    fn wrap(&self, width: usize, words: bool) -> Vec<Line<'static>> {
        self.wrap_links(width, words).0
    }

    fn wrap_links(&self, width: usize, words: bool) -> (Vec<Line<'static>>, Vec<LinkMark>) {
        if width == 0 || self.text.is_empty() {
            return (vec![Line::default()], Vec::new());
        }
        let mut marks = Vec::new();
        let mut rows = Vec::new();
        let mut start = 0;
        while start < self.text.len() {
            let fit = self.fitting_end(start, width);
            if start == fit {
                let style = self.segments(start..self.text.len()).next().unwrap().1;
                let next = start + self.text[start..].chars().next().unwrap().len_utf8();
                if let Some((_, url)) = self.links.iter().find(|(range, _)| range.contains(&start))
                {
                    marks.push(LinkMark {
                        line: rows.len(),
                        column: 0,
                        width: 1,
                        url: url.clone(),
                    });
                }
                rows.push(Line::from(Span::styled("…", style)));
                start = next;
                continue;
            }

            let (end, next) = if words && fit < self.text.len() {
                self.word_boundary(start, fit)
            } else {
                (fit, fit)
            };
            for (range, url) in &self.links {
                let left = start.max(range.start);
                let right = end.min(range.end);
                if left < right {
                    let width = self
                        .segments(left..right)
                        .map(|(text, _)| text.width())
                        .sum();
                    if width > 0 {
                        let column = self
                            .segments(start..left)
                            .map(|(text, _)| text.width())
                            .sum();
                        marks.push(LinkMark {
                            line: rows.len(),
                            column,
                            width,
                            url: url.clone(),
                        });
                    }
                }
            }
            rows.push(Line::from(
                self.segments(start..end)
                    .map(|(text, style)| Span::styled(text.to_owned(), style))
                    .collect::<Vec<_>>(),
            ));
            start = next;
        }
        (rows, marks)
    }

    fn word_boundary(&self, start: usize, fit: usize) -> (usize, usize) {
        let prefix = &self.text[start..fit];
        let trimmed = prefix.trim_end();
        let next = &self.text[fit..];
        if next.starts_with(char::is_whitespace)
            || (!trimmed.is_empty() && trimmed.len() < prefix.len())
        {
            let end = if trimmed.is_empty() {
                fit
            } else {
                start + trimmed.len()
            };
            let next = self.text.len() - next.trim_start_matches(char::is_whitespace).len();
            (end, next)
        } else if let Some(space) = trimmed.rfind(char::is_whitespace)
            && !prefix[..space].trim().is_empty()
        {
            let end = start + prefix[..space].trim_end().len();
            let next = self.text.len()
                - self.text[start + space..]
                    .trim_start_matches(char::is_whitespace)
                    .len();
            (end, next)
        } else {
            (fit, fit)
        }
    }
}

struct Link {
    label: String,
    url: String,
    image: bool,
    start: usize,
}

impl Link {
    fn is_file(&self) -> bool {
        !self.image
            && self
                .url
                .get(..7)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"))
    }

    fn mark(&self, text: &mut StyledText) {
        let end = text.text.len();
        if self.start < end {
            text.links.push((self.start..end, self.url.clone()));
        }
    }
}

struct Inline {
    text: StyledText,
    styles: Vec<Style>,
    links: Vec<Link>,
}

impl Inline {
    fn new(theme: &Theme) -> Self {
        Self {
            text: StyledText::default(),
            styles: vec![theme.base],
            links: Vec::new(),
        }
    }

    fn push_style(&mut self, style: Style) {
        self.styles.push(self.styles.last().unwrap().patch(style));
    }

    fn push(&mut self, text: &str, style: Style) {
        let text = text.replace('\t', "    ");
        for link in &mut self.links {
            link.label.push_str(&text);
        }
        self.text
            .push(&text, self.styles.last().unwrap().patch(style));
    }

    fn start_link(&mut self, url: String, image: bool) {
        let modifier = if image {
            Modifier::DIM
        } else {
            Modifier::UNDERLINED
        };
        self.push_style(Style::new().add_modifier(modifier));
        self.links.push(Link {
            label: String::new(),
            url,
            image,
            start: self.text.text.len(),
        });
    }

    fn end_link(&mut self) {
        let link = self.links.pop().unwrap();
        self.styles.pop();
        if link.is_file() {
            link.mark(&mut self.text);
        } else if link.image || link.label != link.url {
            self.push(
                &format!(" ({})", link.url),
                Style::new().add_modifier(Modifier::DIM),
            );
        }
    }

    fn take_text(&mut self) -> StyledText {
        let mut text = std::mem::take(&mut self.text);
        for link in &mut self.links {
            if link.is_file() {
                link.mark(&mut text);
            }
            link.start = 0;
        }
        text
    }

    fn event(&mut self, event: Event<'_>, inline_code: Color) {
        let modifier = match event {
            Event::Start(Tag::Emphasis) => Modifier::ITALIC,
            Event::Start(Tag::Strong) => Modifier::BOLD,
            Event::Start(Tag::Strikethrough) => Modifier::CROSSED_OUT,
            Event::End(TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough) => {
                self.styles.pop();
                return;
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                self.start_link(dest_url.into_string(), false);
                return;
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                self.start_link(dest_url.into_string(), true);
                return;
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                self.end_link();
                return;
            }
            Event::Text(text) => {
                self.push(&text, Style::new());
                return;
            }
            Event::Code(text) => {
                self.push(&text, Style::new().fg(inline_code));
                return;
            }
            _ => return,
        };
        self.push_style(Style::new().add_modifier(modifier));
    }
}

enum Container {
    Quote { first_row: usize },
    List { ordered: bool },
    Item { marker: String, used: bool },
}

enum LiteralBlock {
    Code { language: String, raw: String },
    Html(String),
}

impl LiteralBlock {
    fn end(&self) -> TagEnd {
        match self {
            Self::Code { .. } => TagEnd::CodeBlock,
            Self::Html(_) => TagEnd::HtmlBlock,
        }
    }
}

struct Renderer<'a> {
    width: usize,
    theme: &'a Theme,
    lines: Vec<Line<'static>>,
    marks: Vec<LinkMark>,
    containers: Vec<Container>,
    inline: Inline,
    separate: bool,
}

impl<'a> Renderer<'a> {
    fn new(width: usize, theme: &'a Theme) -> Self {
        Self {
            width,
            theme,
            lines: Vec::new(),
            marks: Vec::new(),
            containers: Vec::new(),
            inline: Inline::new(theme),
            separate: false,
        }
    }

    fn prefix(&self, separator: bool) -> String {
        let mut prefix = String::new();
        let innermost_item = self
            .containers
            .iter()
            .rposition(|container| matches!(container, Container::Item { .. }));
        for (index, container) in self.containers.iter().enumerate() {
            match container {
                Container::Quote { .. } => prefix.push_str("│ "),
                Container::Item { marker, used } if !separator => {
                    if Some(index) != innermost_item {
                        prefix.push_str("  ");
                    } else if *used {
                        prefix.push_str(&" ".repeat(marker.width()));
                    } else {
                        prefix.push_str(marker);
                    }
                }
                _ => {}
            }
        }
        // Keep one column available for the body on very narrow terminals.
        prefix.truncate(fitting_prefix(&prefix, self.width.saturating_sub(1)).len());
        prefix
    }

    fn row_style(&self) -> Style {
        if self
            .containers
            .iter()
            .any(|container| matches!(container, Container::Quote { .. }))
        {
            Style::new().add_modifier(Modifier::DIM)
        } else {
            Style::new()
        }
    }

    fn emit(&mut self, text: &StyledText, words: bool) {
        let (lines, marks) = text.wrap_links(self.content_width(), words);
        let mut marks = marks.into_iter().peekable();
        for (row, line) in lines.into_iter().enumerate() {
            let prefix_width = self.prefix(false).width();
            while let Some(mut mark) = marks.next_if(|mark| mark.line == row) {
                mark.line = self.lines.len();
                mark.column += prefix_width;
                self.marks.push(mark);
            }
            self.emit_lines([line]);
        }
    }

    fn content_width(&self) -> usize {
        self.width - self.prefix(false).width()
    }

    fn emit_lines(&mut self, lines: impl IntoIterator<Item = Line<'static>>) {
        let style = self.row_style();
        for mut line in lines {
            let prefix = self.prefix(false);
            if !prefix.is_empty() {
                line.spans.insert(0, Span::styled(prefix, self.theme.base));
            }
            for span in &mut line.spans {
                span.style = span.style.patch(style);
            }
            self.lines.push(line);
            for container in &mut self.containers {
                if let Container::Item { used, .. } = container {
                    *used = true;
                }
            }
        }
    }

    fn flush(&mut self) {
        let text = self.inline.take_text();
        self.emit(&text, true);
    }

    fn end_inline(&mut self) {
        if !self.inline.text.text.is_empty() {
            self.flush();
        }
    }

    fn begin_block(&mut self) {
        if !self.inline.text.text.is_empty() {
            self.flush();
            self.separate = true;
        }
        if std::mem::take(&mut self.separate) && !self.lines.is_empty() {
            let prefix = self.prefix(true);
            let mut line = Line::default();
            if !prefix.is_empty() {
                line = Line::from(Span::styled(
                    prefix,
                    self.theme.base.patch(self.row_style()),
                ));
            }
            self.lines.push(line);
        }
    }

    fn literal(&mut self, raw: &str, words: bool) {
        for row in raw.lines().chain(raw.is_empty().then_some("")) {
            let mut text = StyledText::default();
            text.push(&row.replace('\t', "    "), self.theme.base);
            self.emit(&text, words);
        }
    }

    fn start_list(&mut self, ordered: bool) {
        if matches!(self.containers.last(), Some(Container::Item { .. })) {
            self.end_inline();
            if matches!(
                self.containers.last(),
                Some(Container::Item { used: false, .. })
            ) {
                self.flush();
            }
            // A nested list continues its parent item.
            self.separate = false;
        } else {
            self.begin_block();
        }
        self.containers.push(Container::List { ordered });
    }

    fn start_item(&mut self, source: &str) {
        let marker = if matches!(
            self.containers.last(),
            Some(Container::List { ordered: true })
        ) {
            let source = source.trim_start();
            let end = source
                .find(|ch: char| !ch.is_ascii_digit())
                .unwrap_or(source.len());
            format!("{}. ", &source[..end])
        } else {
            "• ".to_owned()
        };
        self.separate = false;
        self.containers.push(Container::Item {
            marker,
            used: false,
        });
    }
}

pub fn render(body: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    render_links(body, width, theme).0
}

pub fn render_links(
    body: &str,
    width: usize,
    theme: &Theme,
) -> (Vec<Line<'static>>, Vec<LinkMark>) {
    let mut renderer = Renderer::new(width, theme);
    let parser = Parser::new_ext(body, Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES);
    // With footnotes disabled, shortcut-shaped definitions can become link definitions.
    let mut footnotes: Vec<_> = parser
        .reference_definitions()
        .iter()
        .filter(|(label, _)| label.starts_with('^'))
        .map(|(_, def)| def.span.clone())
        .collect();
    footnotes.sort_unstable_by_key(|span| span.start);
    let mut footnotes = footnotes.into_iter().peekable();
    let mut literal = None::<LiteralBlock>;
    let mut table = None::<table::Table>;
    let mut skip = None;

    for (event, range) in parser.into_offset_iter() {
        if let Some(end) = skip {
            if event == Event::End(end) {
                skip = None;
            }
            continue;
        }
        let offset = if matches!(event, Event::End(_)) {
            range.end
        } else {
            range.start
        };
        while let Some(span) = footnotes.next_if(|span| span.end <= offset) {
            renderer.begin_block();
            renderer.literal(&body[span], true);
            renderer.separate = true;
        }
        if let Some(block) = literal.as_mut() {
            match event {
                Event::End(tag) if tag == block.end() => {
                    match block {
                        LiteralBlock::Code { language, raw } => {
                            renderer.emit_lines(code::render(
                                raw,
                                language,
                                renderer.content_width(),
                                theme.base,
                                &theme.colors,
                            ));
                        }
                        LiteralBlock::Html(raw) => renderer.literal(raw, true),
                    }
                    renderer.separate = true;
                    literal = None;
                }
                Event::Text(text) | Event::Html(text) => match block {
                    LiteralBlock::Code { raw, .. } | LiteralBlock::Html(raw) => raw.push_str(&text),
                },
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(Tag::Paragraph) => {
                renderer.begin_block();
                let source = &body[range];
                if source
                    .strip_prefix("[^")
                    .and_then(|source| source.lines().next())
                    .and_then(|line| line.split_once("]:"))
                    .is_some_and(|(label, _)| !label.is_empty() && !label.contains(']'))
                {
                    renderer.literal(source, true);
                    renderer.separate = true;
                    skip = Some(TagEnd::Paragraph);
                }
            }
            Event::Start(Tag::Heading { level, .. }) => {
                renderer.begin_block();
                let mut style = Style::new().add_modifier(Modifier::BOLD);
                if matches!(level, HeadingLevel::H1 | HeadingLevel::H2) {
                    style = style.fg(theme.accent);
                }
                if level == HeadingLevel::H1 {
                    style = style.add_modifier(Modifier::UNDERLINED);
                }
                renderer.inline.push_style(style);
            }
            Event::End(TagEnd::Heading(_)) => {
                renderer.flush();
                renderer.inline.styles.pop();
                renderer.separate = true;
            }
            Event::End(TagEnd::Paragraph) => {
                renderer.flush();
                renderer.separate = true;
            }
            Event::SoftBreak | Event::HardBreak => renderer.flush(),
            Event::Start(Tag::List(start)) => renderer.start_list(start.is_some()),
            Event::Start(Tag::Item) => renderer.start_item(&body[range]),
            Event::End(TagEnd::Item) => {
                renderer.end_inline();
                if matches!(
                    renderer.containers.last(),
                    Some(Container::Item { used: false, .. })
                ) {
                    renderer.flush();
                }
                renderer.containers.pop();
            }
            Event::Start(Tag::BlockQuote(_)) => {
                renderer.begin_block();
                renderer.containers.push(Container::Quote {
                    first_row: renderer.lines.len(),
                });
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                if let Some(Container::Quote { first_row }) = renderer.containers.last()
                    && *first_row == renderer.lines.len()
                {
                    renderer.flush();
                }
                renderer.containers.pop();
                renderer.separate = true;
            }
            Event::End(TagEnd::List(_)) => {
                renderer.containers.pop();
                renderer.separate = true;
            }
            Event::Rule => {
                renderer.begin_block();
                let mut rule = StyledText::default();
                rule.push(
                    &"─".repeat(width - renderer.prefix(false).width()),
                    theme.base.patch(Style::new().add_modifier(Modifier::DIM)),
                );
                renderer.emit(&rule, false);
                renderer.separate = true;
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                renderer.begin_block();
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                literal = Some(LiteralBlock::Code {
                    language,
                    raw: String::new(),
                });
            }
            Event::Start(Tag::HtmlBlock) => {
                renderer.begin_block();
                literal = Some(LiteralBlock::Html(String::new()));
            }
            Event::Start(Tag::Table(alignments)) => {
                renderer.begin_block();
                table = Some(table::Table::new(alignments, range));
            }
            Event::Start(Tag::TableHead) => {
                table.as_mut().unwrap().start_row();
                renderer
                    .inline
                    .push_style(Style::new().add_modifier(Modifier::BOLD));
            }
            Event::End(TagEnd::TableHead) => {
                renderer.inline.styles.pop();
            }
            Event::Start(Tag::TableRow) => table.as_mut().unwrap().start_row(),
            Event::End(TagEnd::TableCell) => {
                table
                    .as_mut()
                    .unwrap()
                    .push_cell(std::mem::take(&mut renderer.inline.text));
            }
            Event::End(TagEnd::Table) => {
                let table = table.take().unwrap();
                if let Some(lines) = table.render(renderer.content_width(), theme.base) {
                    renderer.emit_lines(lines);
                } else {
                    let source = table.source(body);
                    let quotes = renderer
                        .containers
                        .iter()
                        .filter(|container| matches!(container, Container::Quote { .. }))
                        .count();
                    if quotes == 0 {
                        renderer.literal(&source, true);
                    } else {
                        let source = source
                            .split_inclusive('\n')
                            .enumerate()
                            .map(|(index, mut line)| {
                                if index > 0 {
                                    for _ in 0..quotes {
                                        let Some(rest) =
                                            line.trim_start_matches([' ', '\t']).strip_prefix('>')
                                        else {
                                            break;
                                        };
                                        line = rest.strip_prefix([' ', '\t']).unwrap_or(rest);
                                    }
                                }
                                line
                            })
                            .collect::<String>();
                        renderer.literal(&source, true);
                    }
                }
                renderer.separate = true;
            }
            Event::InlineHtml(html) => {
                for part in html.split_inclusive('\n') {
                    if let Some(row) = part.strip_suffix('\n') {
                        renderer
                            .inline
                            .push(row.strip_suffix('\r').unwrap_or(row), Style::new());
                        renderer.flush();
                    } else {
                        renderer.inline.push(part, Style::new());
                    }
                }
            }
            Event::Start(Tag::Link {
                link_type: LinkType::Shortcut | LinkType::Collapsed | LinkType::Reference,
                id,
                ..
            }) if id.starts_with('^') => {
                renderer.inline.push(&body[range], Style::new());
                skip = Some(TagEnd::Link);
            }
            Event::End(TagEnd::Link) => {
                if let Some(table) = table.as_mut()
                    && let Some(link) = renderer.inline.links.last().filter(|link| link.is_file())
                {
                    table.file_link(range, link.label.clone());
                }
                renderer.inline.end_link();
            }
            event => renderer.inline.event(event, theme.colors.inline_code),
        }
    }

    for span in footnotes {
        renderer.begin_block();
        renderer.literal(&body[span], true);
        renderer.separate = true;
    }
    renderer.end_inline();
    if renderer.lines.is_empty() {
        renderer.flush();
    }
    (renderer.lines, renderer.marks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme() -> Theme {
        Theme {
            base: Style::new().bg(Color::Black),
            accent: Color::Cyan,
            colors: Arc::default(),
        }
    }

    fn text(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn plain_paragraph_wraps_like_messages() {
        let body = "well spaced words\n가나다라 👩‍🚀 abcdef\na\tb\nab  cd";
        for width in 0..=32 {
            assert_eq!(
                text(&render(body, width, &theme())),
                crate::text::wrap(body, width)
            );
        }
    }

    #[test]
    fn wraps_across_spans_and_respects_wide_characters() {
        let body = "x 한**글👩‍🚀단**어 끝";
        assert_eq!(text(&render(body, 10, &theme())), ["x", "한글👩‍🚀단어", "끝"]);
        for width in 0..=15 {
            let lines = render(body, width, &theme());
            assert!(lines.iter().all(|line| line.width() <= width));
        }
    }

    #[test]
    fn removes_inline_markers_and_applies_styles_over_base() {
        let lines = render(
            "**b *i*** ~~s~~ `x` [label](url) <https://x> ![alt](img)",
            100,
            &theme(),
        );
        assert_eq!(text(&lines), ["b i s x label (url) https://x alt (img)"]);
        let spans = &lines[0].spans;
        for (content, modifier) in [
            ("b ", Modifier::BOLD),
            ("i", Modifier::BOLD | Modifier::ITALIC),
            ("s", Modifier::CROSSED_OUT),
            ("label", Modifier::UNDERLINED),
            (" (url)", Modifier::DIM),
            ("https://x", Modifier::UNDERLINED),
            ("alt (img)", Modifier::DIM),
        ] {
            assert!(
                spans
                    .iter()
                    .any(|span| span.content == content
                        && span.style.add_modifier.contains(modifier))
            );
        }
        assert!(
            spans.iter().any(
                |span| span.content == "x" && span.style.fg == Some(theme().colors.inline_code)
            )
        );
        assert!(spans.iter().all(|span| span.style.bg == theme().base.bg));
    }

    #[test]
    fn file_link_shows_label_only() {
        let (lines, marks) = render_links(
            "[requests.rs](file:///a/b/requests.rs) [web](https://example.com) [upper](FILE:///a) ![image](file:///a.png)",
            100,
            &theme(),
        );
        assert_eq!(
            text(&lines),
            ["requests.rs web (https://example.com) upper image (file:///a.png)"]
        );
        assert!(
            lines[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::UNDERLINED)
        );
        assert_eq!(marks.len(), 2);
        assert_eq!(
            marks[0],
            LinkMark {
                line: 0,
                column: 0,
                width: 11,
                url: "file:///a/b/requests.rs".into()
            }
        );
        assert_eq!(marks[1].url, "FILE:///a");

        let table = "| [abc](file:///a) | def |\n| - | - |";
        for width in [8, 40] {
            let (lines, marks) = render_links(table, width, &theme());
            let text = text(&lines).join("\n");
            assert!(text.contains("abc"));
            assert!(!text.contains("file"));
            assert!(marks.is_empty());
        }
    }

    #[test]
    fn file_link_marks_follow_wrapping() {
        let (lines, marks) = render_links("> [한글 abc](file:///a)", 6, &theme());
        assert_eq!(text(&lines), ["│ 한글", "│ abc"]);
        assert_eq!(
            marks,
            [
                LinkMark {
                    line: 0,
                    column: 2,
                    width: 4,
                    url: "file:///a".into()
                },
                LinkMark {
                    line: 1,
                    column: 2,
                    width: 3,
                    url: "file:///a".into()
                },
            ]
        );

        let (lines, marks) = render_links("[a\nb](file:///a)", 6, &theme());
        assert_eq!(text(&lines), ["a", "b"]);
        assert_eq!(
            marks.iter().map(|mark| mark.line).collect::<Vec<_>>(),
            [0, 1]
        );
    }

    #[test]
    fn soft_and_hard_breaks_preserve_lines() {
        assert_eq!(
            text(&render("a\nb  \nc\n\nd", 20, &theme())),
            ["a", "b", "c", "", "d"]
        );
    }
    #[test]
    fn styles_heading_levels_and_separates_blocks() {
        let body = "# one\n\n## two\n\n### three\n\n#### four\n\n##### five\n\n###### six\n\n---";
        let lines = render(body, 8, &theme());
        assert_eq!(
            text(&lines),
            [
                "one",
                "",
                "two",
                "",
                "three",
                "",
                "four",
                "",
                "five",
                "",
                "six",
                "",
                "────────"
            ]
        );
        for (level, line) in lines.iter().step_by(2).take(6).enumerate() {
            let style = line.spans[0].style;
            assert!(style.add_modifier.contains(Modifier::BOLD));
            assert_eq!(
                style.add_modifier.contains(Modifier::UNDERLINED),
                level == 0
            );
            assert_eq!(style.fg, (level < 2).then_some(theme().accent));
        }
        let style = lines.last().unwrap().spans[0].style;
        assert!(style.add_modifier.contains(Modifier::DIM));
        assert_eq!(style.bg, theme().base.bg);
    }

    #[test]
    fn keeps_source_numbers_nested_items_and_hanging_indent() {
        let body = "3. one two three four\n8. next\n   - [ ] child item\n     - deep\n9. end";
        assert_eq!(
            text(&render(body, 13, &theme())),
            [
                "3. one two",
                "   three four",
                "8. next",
                "  • [ ] child",
                "    item",
                "    • deep",
                "9. end"
            ]
        );
    }

    #[test]
    fn repeats_quote_prefixes_and_dims_nested_styles() {
        let body = "> **one** two\n>\n> > inner text\n\noutside";
        let lines = render(body, 9, &theme());
        assert_eq!(
            text(&lines),
            ["│ one two", "│ ", "│ │ inner", "│ │ text", "", "outside"]
        );
        assert!(
            lines[..4]
                .iter()
                .flat_map(|line| &line.spans)
                .all(|span| span.style.add_modifier.contains(Modifier::DIM))
        );
        assert!(
            lines[0].spans[1]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
    }

    #[test]
    fn quoted_raw_table_has_single_quote_bar() {
        let source = "> | a | b |\n> | - | - |\n> | c | d |";
        let rows = text(&render(source, 8, &theme()));
        assert!(rows.len() >= 3);
        assert!(
            rows.iter()
                .all(|line| line.starts_with("│ ") && !line.contains('>')),
            "{rows:?}"
        );
    }

    #[test]
    fn folds_fenced_and_indented_code_by_character_and_keeps_indentation() {
        let body = "```rust\n  a bcd\n\n\t한글\n```\n\n    \tfn x";
        assert_eq!(
            text(&render(body, 5, &theme())),
            [
                " rus ", "   a ", "  bc ", " d   ", "     ", "     ", "  한 ", " 글  ", "",
                "     ", "  fn ", "  x  "
            ]
        );
    }

    #[test]
    fn preserves_html_and_unsupported_footnotes_as_text() {
        let body = "<div>\n  **raw** &amp;\n</div>\n\nA <b title=\"x\">tag</b>. [^x]\n\n[^x]: note\n\n[^y]: **raw** words";
        let lines = render(body, 40, &theme());
        assert_eq!(
            text(&lines),
            [
                "<div>",
                "  **raw** &amp;",
                "</div>",
                "",
                "A <b title=\"x\">tag</b>. [^x]",
                "",
                "[^x]: note",
                "",
                "[^y]: **raw** words"
            ]
        );
        assert!(
            lines
                .iter()
                .flat_map(|line| &line.spans)
                .all(|span| span.style == theme().base)
        );
    }
}
