use ratatui::style::Color;
use ratatui::{
    layout::Alignment,
    style::Modifier,
    text::{Line, Span},
};
use unicode_width::UnicodeWidthChar;

use crate::markdown::LinkMark;
use crate::render::{UserAnchor, is_plain_gutter, is_plain_right_gutter};

type Point = (usize, usize);

#[derive(Default)]
pub(super) struct History {
    lines: Vec<Line<'static>>,
    links: Vec<LinkMark>,
    anchors: Vec<UserAnchor>,
    tail: Vec<Line<'static>>,
    tail_links: Vec<LinkMark>,
    offset: usize,
    unread: bool,
    selection: Option<(Point, Point)>,
}

impl History {
    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn len(&self) -> usize {
        self.lines.len() + self.tail.len()
    }

    pub(super) fn append(&mut self, lines: Vec<Line<'static>>, mut links: Vec<LinkMark>) {
        for link in &mut links {
            link.line += self.lines.len();
        }
        self.links.extend(links);
        if self.offset != 0 && !lines.is_empty() {
            self.offset += lines.len();
            self.unread = true;
        }
        if let Some((start, end)) = &mut self.selection {
            for point in [start, end] {
                if point.0 >= self.lines.len() {
                    point.0 += lines.len();
                }
            }
        }
        self.lines.extend(lines);
    }

    pub(super) fn append_anchored(
        &mut self,
        lines: Vec<Line<'static>>,
        links: Vec<LinkMark>,
        anchor: Option<UserAnchor>,
    ) {
        if let Some(mut anchor) = anchor {
            anchor.line = self.lines.len();
            self.anchors.push(anchor);
        }
        self.append(lines, links);
    }

    pub(super) fn replace(&mut self, lines: Vec<Line<'static>>, links: Vec<LinkMark>) {
        self.lines = lines;
        self.links = links;
        self.anchors.clear();
        self.selection = None;
    }

    pub(super) fn replace_anchored(
        &mut self,
        lines: Vec<Line<'static>>,
        links: Vec<LinkMark>,
        anchors: Vec<UserAnchor>,
    ) {
        self.replace(lines, links);
        self.anchors = anchors;
    }

    pub(super) fn replace_tail(&mut self, lines: Vec<Line<'static>>, links: Vec<LinkMark>) {
        if self.offset != 0 {
            if lines.len() > self.tail.len() {
                self.unread = true;
            }
            self.offset = (self.offset + lines.len()).saturating_sub(self.tail.len());
            self.unread &= self.offset != 0;
        }
        self.tail = lines;
        self.tail_links = links;
        if self
            .selection
            .is_some_and(|(a, b)| a.0.max(b.0) >= self.len())
        {
            self.selection = None;
        }
    }

    pub(super) fn clear_fixed(&mut self) {
        self.replace(Vec::new(), Vec::new());
        self.offset = 0;
        self.unread = false;
    }

    fn line(&self, index: usize) -> &Line<'static> {
        if index < self.lines.len() {
            &self.lines[index]
        } else {
            &self.tail[index - self.lines.len()]
        }
    }

    #[cfg(test)]
    pub(super) fn offset(&self) -> usize {
        self.offset
    }

    pub(super) fn resize(&mut self, height: usize) {
        self.offset = self.offset.min(self.len().saturating_sub(height));
        self.unread &= self.offset != 0;
    }

    pub(super) fn page(&mut self, up: bool, height: usize) {
        self.scroll(up, height.saturating_sub(1), height);
    }

    pub(super) fn wheel(&mut self, up: bool, height: usize) {
        self.scroll(up, 3, height);
    }

    pub(super) fn edge(&mut self, top: bool, height: usize) {
        self.offset = if top { self.len() } else { 0 };
        self.resize(height);
    }

    pub(super) fn sticky_anchor(&self, height: usize) -> Option<&UserAnchor> {
        let top = self.top(height);
        self.anchors
            .iter()
            .rfind(|anchor| anchor.line <= top)
            .filter(|anchor| anchor.line < top)
    }

    pub(super) fn jump_user(&mut self, up: bool, height: usize) {
        let top = self.top(height);
        let max = self.len().saturating_sub(height);
        if up {
            if let Some(anchor) = self.anchors.iter().rfind(|anchor| anchor.line < top) {
                self.offset = max.saturating_sub(anchor.line);
            }
        } else if let Some(anchor) = self.anchors.iter().find(|anchor| anchor.line > top) {
            self.offset = max.saturating_sub(anchor.line);
        } else {
            self.offset = 0;
        }
        self.resize(height);
    }

    pub(super) fn jump_to_sticky(&mut self, height: usize) {
        if let Some(line) = self.sticky_anchor(height).map(|anchor| anchor.line) {
            let max = self.len().saturating_sub(height);
            self.offset = max.saturating_sub(line);
            self.resize(height);
        }
    }

    fn scroll(&mut self, up: bool, amount: usize, height: usize) {
        let offset = self.offset.min(self.len().saturating_sub(height));
        self.offset = if up {
            offset.saturating_add(amount)
        } else {
            offset.saturating_sub(amount)
        };
        self.resize(height);
    }

    fn top(&self, height: usize) -> usize {
        let max = self.len().saturating_sub(height);
        max.saturating_sub(self.offset)
    }

    pub(super) fn visible(
        &self,
        height: usize,
        width: usize,
        selection: Color,
    ) -> Vec<Line<'static>> {
        let top = self.top(height);
        let mut rows = (top..self.len().min(top + height))
            .map(|index| {
                let line = self.line(index);
                let Some(columns) = self.selected_columns(index) else {
                    return line.clone();
                };
                let mut column = alignment_offset(line, width);
                let (left_gutter, right_gutter) = gutter_bounds(line);
                let spans = line
                    .spans
                    .iter()
                    .enumerate()
                    .flat_map(|(span_index, span)| {
                        if left_gutter.is_some_and(|end| span_index <= end)
                            || right_gutter.is_some_and(|start| span_index >= start)
                        {
                            column += span.width();
                            return vec![span.clone()];
                        }
                        span.content
                            .chars()
                            .map(|ch| {
                                let selected = touches(&columns, &mut column, ch);
                                let style = if selected {
                                    span.style.fg(selection).add_modifier(Modifier::REVERSED)
                                } else {
                                    span.style
                                };
                                Span::styled(ch.to_string(), style)
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>();
                let mut marked = line.clone();
                marked.spans = spans;
                marked
            })
            .collect::<Vec<_>>();
        if self.unread
            && self.offset != 0
            && rows.len() == height
            && let Some(last) = rows.last_mut()
        {
            *last = Line::raw("새 메시지 ↓");
        }
        rows
    }

    pub(super) fn visible_links(
        &self,
        height: usize,
        width: usize,
    ) -> impl Iterator<Item = (&LinkMark, usize, usize)> {
        let top = self.top(height);
        let end = top + height - usize::from(self.unread && self.offset != 0 && height > 0);
        [(&self.links, 0), (&self.tail_links, self.lines.len())]
            .into_iter()
            .flat_map(move |(links, offset)| {
                let start = links.partition_point(|link| link.line + offset < top);
                links[start..]
                    .iter()
                    .take_while(move |link| link.line + offset < end)
                    .map(move |link| {
                        let index = link.line + offset;
                        let column = alignment_offset(self.line(index), width) + link.column;
                        (link, index - top, column)
                    })
            })
    }

    pub(super) fn select(&mut self, row: usize, column: usize, height: usize, start: bool) {
        if row >= height || (self.unread && self.offset != 0 && row + 1 == height) {
            return;
        }
        let index = self.top(height) + row;
        if index >= self.len() {
            return;
        }
        let point = (index, column);
        if start {
            self.selection = Some((point, point));
        } else if let Some((_, end)) = &mut self.selection {
            *end = point;
        }
    }

    pub(super) fn finish_selection(&mut self, width: usize) -> Option<String> {
        let (first, last) = self.selection.take()?;
        if first == last {
            // A click without a drag selects nothing and keeps the clipboard.
            return None;
        }
        self.selection = Some((first, last));
        let mut rows = Vec::new();
        for index in first.min(last).0..=first.max(last).0 {
            let line = self.line(index);
            let columns = self.selected_columns(index).expect("selected row");
            let mut column = alignment_offset(line, width);
            let (left_gutter, right_gutter) = gutter_bounds(line);
            let text: String = line
                .spans
                .iter()
                .enumerate()
                .flat_map(|(span_index, span)| {
                    if left_gutter.is_some_and(|end| span_index <= end)
                        || right_gutter.is_some_and(|start| span_index >= start)
                    {
                        column += span.width();
                        return Vec::new();
                    }
                    span.content
                        .chars()
                        .filter(|&ch| touches(&columns, &mut column, ch))
                        .collect::<Vec<_>>()
                })
                .collect();
            rows.push(text.trim_end().to_owned());
        }
        self.selection = None;
        let joined = rows.join("\n");
        (!joined.is_empty()).then_some(joined)
    }

    fn selected_columns(&self, index: usize) -> Option<std::ops::RangeInclusive<usize>> {
        let (a, b) = self.selection?;
        let (first, last) = (a.min(b), a.max(b));
        (first.0..=last.0).contains(&index).then(|| {
            let start = if index == first.0 { first.1 } else { 0 };
            let end = if index == last.0 { last.1 } else { usize::MAX };
            start..=end
        })
    }
}

fn gutter_bounds(line: &Line<'_>) -> (Option<usize>, Option<usize>) {
    let left = line
        .spans
        .iter()
        .position(|span| !span.content.chars().all(|ch| ch == ' '))
        .filter(|&index| is_plain_gutter(&line.spans[index]));
    let right = line
        .spans
        .last()
        .is_some_and(is_plain_right_gutter)
        .then(|| line.spans.len() - 1);
    let left = left.or_else(|| {
        right.and_then(|_| {
            line.spans
                .first()
                .is_some_and(|span| span.content.chars().all(|ch| ch == ' '))
                .then_some(0)
        })
    });
    (left, right)
}

fn alignment_offset(line: &Line<'_>, width: usize) -> usize {
    let spare = width.saturating_sub(line.width());
    match line.alignment {
        Some(Alignment::Center) => spare / 2,
        Some(Alignment::Right) => spare,
        _ => 0,
    }
}

fn touches(columns: &std::ops::RangeInclusive<usize>, column: &mut usize, ch: char) -> bool {
    let start = *column;
    *column += ch.width().unwrap_or(0);
    start <= *columns.end() && *column > *columns.start()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history() -> History {
        let mut history = History::default();
        history.append(
            (0..20).map(|row| Line::raw(row.to_string())).collect(),
            Vec::new(),
        );
        history
    }

    #[test]
    fn scroll_keys_move_by_page() {
        let mut history = history();
        history.page(true, 6);
        assert_eq!(history.top(6), 9);
        history.page(false, 6);
        assert_eq!(history.top(6), 14);
        history.edge(true, 6);
        assert_eq!(history.top(6), 0);
        history.edge(false, 6);
        assert_eq!(history.top(6), 14);
    }

    #[test]
    fn wheel_scrolls_three_lines() {
        let mut history = history();
        history.wheel(true, 6);
        assert_eq!(history.top(6), 11);
        history.wheel(false, 6);
        assert_eq!(history.top(6), 14);
    }

    #[test]
    fn follows_at_bottom_and_holds_when_scrolled_up() {
        let mut history = history();
        history.append(vec![Line::raw("20")], Vec::new());
        assert_eq!(history.top(6), 15);
        history.page(true, 6);
        history.append(vec![Line::raw("21")], Vec::new());
        assert_eq!(history.top(6), 10);
        assert_eq!(
            history.visible(6, 20, crate::theme::Theme::default().selection)[5],
            Line::raw("새 메시지 ↓")
        );
        history.edge(false, 6);
        assert_eq!(
            history.visible(6, 20, crate::theme::Theme::default().selection)[5],
            Line::raw("21")
        );
    }

    #[test]
    fn scrolled_up_position_holds_while_tail_grows() {
        let mut history = history();
        history.replace_tail(vec![Line::raw("live")], Vec::new());
        history.page(true, 6);
        let top = history.top(6);
        let selection = crate::theme::Theme::default().selection;
        let before = history.visible(6, 20, selection);
        history.replace_tail(
            vec![
                Line::raw("live"),
                Line::raw("delta 1"),
                Line::raw("delta 2"),
            ],
            Vec::new(),
        );
        assert_eq!(history.top(6), top);
        let after = history.visible(6, 20, selection);
        assert_eq!(&after[..5], &before[..5]);
        assert_eq!(after[5], Line::raw("새 메시지 ↓"));
        history.replace_tail(vec![Line::raw("live")], Vec::new());
        assert_eq!(history.top(6), top);
        history.edge(false, 6);
        history.replace_tail(vec![Line::raw("live"), Line::raw("new delta")], Vec::new());
        assert_eq!(history.offset, 0);
        assert_eq!(history.visible(6, 20, selection)[5], Line::raw("new delta"));
    }

    #[test]
    fn selection_text_trims_and_joins_lines() {
        let mut history = History::default();
        history.replace(vec![Line::raw("가나   "), Line::raw("다라  ")], Vec::new());
        history.select(0, 1, 4, true);
        history.select(1, 2, 4, false);
        assert!(
            history.visible(4, 10, crate::theme::Theme::default().selection)[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::REVERSED)
        );
        assert_eq!(history.finish_selection(10).as_deref(), Some("가나\n다라"));
    }

    #[test]
    fn click_without_drag_copies_nothing() {
        let mut history = History::default();
        history.replace(vec![Line::raw("가나"), Line::raw("다라")], Vec::new());
        history.select(0, 1, 4, true);
        history.select(0, 1, 4, false);
        assert_eq!(history.finish_selection(10), None);
        assert!(history.selection.is_none());
    }

    #[test]
    fn selection_excludes_plain_left_bar_from_highlight_and_copy() {
        let mut room = crate::room::Room::new("방");
        let id = room
            .add_participant(crate::config::Company::Anthropic, "opus", "high")
            .id;
        room.push_ai(id, "첫째 줄\n둘째 줄", vec![]);
        let theme = std::sync::Arc::new(crate::theme::Theme::default());
        let rows = crate::render::render_message(
            &room,
            &room.messages[0],
            crate::settings::Style::Plain,
            40,
            crate::settings::Tools::Off,
            &theme,
        );
        let mut history = History::default();
        history.replace(rows, Vec::new());

        // Drag from col 0 (over the `▌ ` gutter) across header and body lines.
        history.select(0, 0, 10, true);
        history.select(2, 10, 10, false);
        let visible = history.visible(10, 40, theme.selection);
        for row in &visible[..3] {
            assert_eq!(row.spans[0].content, "▌ ");
            assert!(!row.spans[0].style.add_modifier.contains(Modifier::REVERSED));
            assert!(row.spans[1].style.add_modifier.contains(Modifier::REVERSED));
        }
        assert_eq!(
            history.finish_selection(40).as_deref(),
            Some("#1 claude · opus\n첫째 줄\n둘째 줄")
        );

        // Dragging only over the gutter copies nothing.
        history.select(1, 0, 10, true);
        history.select(1, 1, 10, false);
        assert_eq!(history.finish_selection(40), None);

        // Partial drag starting inside body text keeps exact column alignment.
        history.select(1, 2, 10, true);
        history.select(1, 5, 10, false);
        assert_eq!(history.finish_selection(40).as_deref(), Some("첫째"));

        // Plain user messages also exclude right-indent and `▌ ` gutter from copy.
        let mut user_room = crate::room::Room::new("방");
        user_room.push_user("사용자 질문\n둘째 줄", vec![], false);
        let user_rows = crate::render::render_message(
            &user_room,
            &user_room.messages[0],
            crate::settings::Style::Plain,
            40,
            crate::settings::Tools::Off,
            &theme,
        );
        history.replace(user_rows, Vec::new());
        history.select(2, 0, 10, true);
        history.select(3, 39, 10, false);
        assert_eq!(
            history.finish_selection(40).as_deref(),
            Some("사용자 질문\n둘째 줄")
        );
    }

    #[test]
    fn jump_user_moves_between_user_anchors_and_back_to_bottom() {
        let mut history = History::default();
        for i in 1..=3 {
            history.append_anchored(
                vec![Line::raw(format!("#U{i} 나")), Line::raw(format!("질문 {i}"))],
                Vec::new(),
                Some(UserAnchor {
                    line: 0,
                    label: format!("#U{i} 나"),
                    summary: format!("질문 {i}"),
                }),
            );
            history.append(
                (0..8).map(|n| Line::raw(format!("ai {i}-{n}"))).collect(),
                Vec::new(),
            );
        }
        // 30 lines total, anchors at 0, 10, 20. Viewport height = 6 -> bottom top = 24.
        assert_eq!(
            history.sticky_anchor(6).map(|a| a.label.as_str()),
            Some("#U3 나")
        );

        history.jump_user(true, 6);
        assert_eq!(history.top(6), 20);
        // When landed directly on #U3, no sticky banner for #U2 is shown above it.
        assert_eq!(history.sticky_anchor(6), None);

        // Scrolling 1 line up into #U2's replies switches the sticky banner to #U2.
        history.scroll(true, 1, 6);
        assert_eq!(history.top(6), 19);
        assert_eq!(
            history.sticky_anchor(6).map(|a| a.label.as_str()),
            Some("#U2 나")
        );

        history.jump_user(true, 6);
        assert_eq!(history.top(6), 10);
        assert_eq!(history.sticky_anchor(6), None);

        history.jump_user(true, 6);
        assert_eq!(history.top(6), 0);
        assert_eq!(history.sticky_anchor(6), None);

        // Moving forward visits 10, 20, then returns to the bottom (24).
        history.jump_user(false, 6);
        assert_eq!(history.top(6), 10);
        history.jump_user(false, 6);
        assert_eq!(history.top(6), 20);
        history.jump_user(false, 6);
        assert_eq!(history.top(6), 24);
        assert_eq!(history.offset(), 0);
    }
}
