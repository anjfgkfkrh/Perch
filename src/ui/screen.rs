use std::{
    io::{self, Stdout, Write},
    num::NonZeroU16,
    sync::Arc,
};

use anyhow::Result;
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    buffer::CellDiffOption,
    crossterm::{
        cursor::Show,
        event::{
            DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
            KeyCode, KeyEvent, KeyModifiers, KeyboardEnhancementFlags, MouseButton, MouseEvent,
            MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
        },
        execute,
        terminal::{
            EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
            supports_keyboard_enhancement,
        },
    },
    layout::Rect,
    style::{Color, Modifier, Style as WidgetStyle, Stylize},
    text::{Line, Span},
    widgets::{Block, BorderType, List, ListItem, ListState, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::{
    markdown::LinkMark,
    render::{UserAnchor, render_message_links, render_sticky_prompt, user_anchor},
    room::{Message, MessageKind, Room},
    settings::{Style, Tools},
    theme::Theme,
};

use super::{input::InputLine, logo, scroll::History};

pub(super) struct Screen {
    pub(super) terminal: Terminal<CrosstermBackend<Stdout>>,
    pub(super) history: History,
    pub(super) theme: Arc<Theme>,
    history_area: Rect,
    sticky_rows: u16,
    pub(super) history_width: u16,
    /// What to suggest above the notices of a room with no conversation yet.
    pub(super) welcome: Option<Welcome>,
    restore: RestoreTerminal,
}

/// The faint starting guide under the icon, until the first user or AI message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Welcome {
    /// No AI in the room yet.
    NoAi,
    /// The room has an AI (named for the tag example) but no conversation.
    Ready(String),
}

impl Welcome {
    pub(super) fn of(room: &Room) -> Option<Self> {
        if room
            .messages
            .iter()
            .any(|message| !matches!(message.kind, MessageKind::System))
        {
            return None;
        }
        Some(match room.participants.first() {
            None => Self::NoAi,
            Some(ai) => Self::Ready(ai.name.clone()),
        })
    }

    fn lines(&self) -> Vec<Line<'static>> {
        let (rows, note): (Vec<(String, &str)>, _) = match self {
            Self::NoAi => (
                vec![
                    (
                        "/add".into(),
                        "AI 하네스 넣기 (새 세션 · 기존 세션 불러오기)",
                    ),
                    ("/resume".into(), "이전 방 열기"),
                    ("/".into(), "명령 목록"),
                ],
                Some("첫 메시지를 보내면 이 방이 저장됩니다"),
            ),
            Self::Ready(name) => (
                vec![
                    ("메시지".into(), "방의 모든 AI에게"),
                    (format!("@{name} 질문"), "태그한 AI에게만"),
                    ("//명령".into(), "하네스 자체 명령 (예: //compact)"),
                    ("/attach @이름".into(), "하네스 화면으로 직접 들어가기"),
                ],
                None,
            ),
        };
        let faint = Theme::dim(None);
        let column = rows.iter().map(|(key, _)| key.width()).max().unwrap_or(0) + 3;
        let mut lines: Vec<_> = rows
            .into_iter()
            .map(|(key, text)| {
                let gap = " ".repeat(column - key.width());
                Line::styled(format!("{key}{gap}{text}"), faint)
            })
            .collect();
        if let Some(note) = note {
            lines.push(Line::default());
            lines.push(Line::styled(note, faint));
        }
        lines
    }
}

struct RestoreTerminal {
    mouse: bool,
    keyboard_enhancement: bool,
    active: bool,
}

const KEYBOARD_ENHANCEMENT: PushKeyboardEnhancementFlags =
    PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES);

impl RestoreTerminal {
    fn enter(&mut self) -> io::Result<()> {
        enable_raw_mode()?;
        self.active = true;
        let mut output = io::stdout();
        execute!(output, EnterAlternateScreen, EnableBracketedPaste)?;
        if self.mouse {
            execute!(output, EnableMouseCapture)?;
        }
        if self.keyboard_enhancement {
            execute!(output, KEYBOARD_ENHANCEMENT)?;
        }
        Ok(())
    }

    fn leave(&mut self) -> io::Result<()> {
        if !std::mem::take(&mut self.active) {
            return Ok(());
        }
        let mut output = io::stdout();
        let keyboard = if self.keyboard_enhancement {
            execute!(output, PopKeyboardEnhancementFlags)
        } else {
            Ok(())
        };
        let mouse = if self.mouse {
            execute!(output, DisableMouseCapture)
        } else {
            Ok(())
        };
        let screen = execute!(output, DisableBracketedPaste, LeaveAlternateScreen, Show);
        let raw_mode = disable_raw_mode();
        keyboard.and(mouse).and(screen).and(raw_mode)
    }
}

impl Drop for RestoreTerminal {
    fn drop(&mut self) {
        let _ = self.leave();
    }
}

fn mouse_capture(disabled: Option<&std::ffi::OsStr>) -> bool {
    disabled != Some(std::ffi::OsStr::new("1"))
}

impl Screen {
    pub(super) fn suspend(&mut self) -> Result<()> {
        self.restore.leave()?;
        Ok(())
    }

    pub(super) fn resume(&mut self) -> Result<()> {
        self.restore.enter()?;
        self.terminal.clear()?;
        self.history_width = self.terminal.size()?.width;
        Ok(())
    }

    pub(super) fn new() -> Result<Self> {
        let mut restore = RestoreTerminal {
            mouse: mouse_capture(std::env::var_os("PERCH_DISABLE_MOUSE").as_deref()),
            keyboard_enhancement: false,
            active: false,
        };
        restore.enter()?;
        let terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        let history_width = terminal.size()?.width;
        Ok(Self {
            terminal,
            history: History::default(),
            theme: Arc::default(),
            history_area: Rect::default(),
            sticky_rows: 0,
            history_width,
            welcome: None,
            restore,
        })
    }

    pub(super) fn enable_keyboard_enhancement(&mut self) -> Result<()> {
        if supports_keyboard_enhancement().unwrap_or(false) {
            self.restore.keyboard_enhancement = true;
            execute!(self.terminal.backend_mut(), KEYBOARD_ENHANCEMENT)?;
        }
        Ok(())
    }

    pub(super) fn draw(&mut self, draw_chat: impl FnOnce(&mut Frame<'_>) -> Rect) -> Result<()> {
        self.terminal.draw(|frame| {
            let area = draw_chat(frame);
            let used = match &self.welcome {
                Some(welcome) => draw_welcome(frame, area, welcome, self.history.len()),
                None => 0,
            };
            self.history_area = Rect {
                y: area.y + used,
                height: area.height - used,
                ..area
            };
            self.history.resize(usize::from(self.history_area.height));
            if self.welcome.is_some() {
                self.sticky_rows = 0;
                let lines = self.history.visible(
                    usize::from(self.history_area.height),
                    usize::from(self.history_area.width),
                    self.theme.selection,
                );
                frame.render_widget(Paragraph::new(lines), self.history_area);
            } else {
                self.sticky_rows =
                    draw_history(frame, self.history_area, &self.history, &self.theme);
            }
        })?;
        Ok(())
    }

    pub(super) fn scroll_key(&mut self, key: KeyEvent) -> bool {
        let height = usize::from(self.history_area.height);
        match key.code {
            KeyCode::PageUp | KeyCode::PageDown => {
                self.history.page(key.code == KeyCode::PageUp, height)
            }
            KeyCode::Home | KeyCode::End if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.history.edge(key.code == KeyCode::Home, height);
            }
            KeyCode::Up | KeyCode::Down if key.modifiers.contains(KeyModifiers::ALT) => {
                self.history.jump_user(key.code == KeyCode::Up, height);
            }
            _ => return false,
        }
        true
    }

    pub(super) fn mouse(&mut self, mouse: MouseEvent) -> Option<String> {
        let height = usize::from(self.history_area.height);
        if matches!(
            mouse.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            self.history
                .wheel(mouse.kind == MouseEventKind::ScrollUp, height);
        }
        let sticky_area = Rect {
            height: self.sticky_rows,
            ..self.history_area
        };
        let body_area = Rect {
            y: self.history_area.y + self.sticky_rows,
            height: self.history_area.height.saturating_sub(self.sticky_rows),
            ..self.history_area
        };
        let start = mouse.kind == MouseEventKind::Down(MouseButton::Left);
        if start && sticky_area.contains((mouse.column, mouse.row).into()) {
            self.history.jump_to_sticky(height);
            return None;
        }
        let inside = body_area.contains((mouse.column, mouse.row).into());
        let end = mouse.kind == MouseEventKind::Up(MouseButton::Left);
        if inside && (start || end || mouse.kind == MouseEventKind::Drag(MouseButton::Left)) {
            self.history.select(
                usize::from(mouse.row - body_area.y),
                usize::from(mouse.column - body_area.x),
                usize::from(body_area.height),
                start,
            );
        }
        if end {
            return self
                .history
                .finish_selection(usize::from(body_area.width));
        }
        None
    }

    pub(super) fn write(&mut self, text: &str) -> Result<()> {
        let output = self.terminal.backend_mut();
        output.write_all(text.as_bytes())?;
        Write::flush(output)?;
        Ok(())
    }

    pub(super) fn render(
        &self,
        room: &Room,
        message: &Message,
        style: Style,
        tools: Tools,
    ) -> (Vec<Line<'static>>, Vec<LinkMark>) {
        render_message_links(room, message, style, self.history_width, tools, &self.theme)
    }

    pub(super) fn insert(&mut self, lines: Vec<Line<'static>>, links: Vec<LinkMark>) {
        self.history.append(lines, links);
    }

    pub(super) fn clear_history(&mut self) {
        self.history.clear_fixed();
    }

    pub(super) fn history(
        &mut self,
        room: &Room,
        style: Style,
        tools: Tools,
        after: usize,
        through: usize,
    ) {
        let (lines, links, anchors) = history_lines(
            room,
            style,
            tools,
            after,
            through,
            self.history_width,
            &self.theme,
        );
        self.history.replace_anchored(lines, links, anchors);
    }
}

fn history_lines(
    room: &Room,
    style: Style,
    tools: Tools,
    after: usize,
    through: usize,
    width: u16,
    theme: &Arc<Theme>,
) -> (Vec<Line<'static>>, Vec<LinkMark>, Vec<UserAnchor>) {
    let mut lines = Vec::new();
    let mut links = Vec::new();
    let mut anchors = Vec::new();
    for message in room.messages.iter().take(through).skip(after) {
        let start = lines.len();
        if let Some(mut anchor) = user_anchor(room, message) {
            anchor.line = start;
            anchors.push(anchor);
        }
        let (rows, mut marks) = render_message_links(room, message, style, width, tools, theme);
        for mark in &mut marks {
            mark.line += start;
        }
        lines.extend(rows);
        links.extend(marks);
    }
    (lines, links, anchors)
}

/// Icon and faint guide at the top of `area`, leaving `notices` rows for the history below.
/// Returns the rows used. The icon goes first when space runs out, then the guide.
fn draw_welcome(frame: &mut Frame<'_>, area: Rect, welcome: &Welcome, notices: usize) -> u16 {
    let guide = welcome.lines();
    let guide_height = guide.len() as u16;
    let notices = u16::try_from(notices).unwrap_or(u16::MAX).min(area.height);
    let icon = logo::draw(frame, area, guide_height + 1 + notices);
    let top = area.y + icon + u16::from(icon > 0);
    if top + guide_height + notices > area.bottom() {
        return icon;
    }
    let width = guide
        .iter()
        .map(Line::width)
        .max()
        .unwrap_or(0)
        .min(usize::from(area.width)) as u16;
    frame.render_widget(
        Paragraph::new(guide),
        Rect::new(area.x + (area.width - width) / 2, top, width, guide_height),
    );
    (top + guide_height + 1 - area.y).min(area.height - notices)
}

fn draw_history(frame: &mut Frame<'_>, area: Rect, history: &History, theme: &Theme) -> u16 {
    if history.is_empty() {
        logo::draw(frame, area, 0);
        return 0;
    }
    let total_height = usize::from(area.height);
    let sticky_rows = if total_height >= 4
        && let Some(anchor) = history.sticky_anchor(total_height)
    {
        let sticky_lines = render_sticky_prompt(anchor, area.width, theme);
        let rows = u16::try_from(sticky_lines.len())
            .unwrap_or(0)
            .min(area.height);
        frame.render_widget(
            Paragraph::new(sticky_lines),
            Rect::new(area.x, area.y, area.width, rows),
        );
        rows
    } else {
        0
    };
    let body_area = Rect {
        y: area.y + sticky_rows,
        height: area.height.saturating_sub(sticky_rows),
        ..area
    };
    let lines = history.visible(
        usize::from(body_area.height),
        usize::from(body_area.width),
        theme.selection,
    );
    frame.render_widget(Paragraph::new(lines), body_area);
    let width = usize::from(body_area.width);
    let height = usize::from(body_area.height);
    let buffer = frame.buffer_mut();
    for (link, row, column) in history.visible_links(height, width) {
        let end = (column + link.width).min(width);
        if column >= end || link.url.chars().any(char::is_control) {
            continue;
        }
        let y = body_area.y + row as u16;
        let open = format!("\x1b]8;;{}\x1b\\", link.url);
        let close = "\x1b]8;;\x1b\\";
        let mut cursor = column;
        while cursor < end {
            let cell = &mut buffer[(body_area.x + cursor as u16, y)];
            let symbol = cell.symbol();
            let cell_width = symbol.width().max(1);
            // The terminal diff may redraw a single glyph, for example when the selection moves.
            let linked = format!("{open}{symbol}{close}");
            cell.set_symbol(&linked);
            let width = NonZeroU16::new(cell_width as u16).expect("visible glyph width");
            cell.set_diff_option(CellDiffOption::ForcedWidth(width));
            cursor += cell_width;
        }
    }
    sticky_rows
}

pub(super) fn input_box_height(input: &InputLine) -> u16 {
    input.line_count().min(8) as u16 + 2
}

pub(super) fn focus_height(height: u16) -> u16 {
    (height / 2).max(6).min(height.saturating_sub(1))
}

pub(super) fn draw_input_box(
    frame: &mut Frame<'_>,
    area: Rect,
    theme: &Theme,
    title: Line<'_>,
) -> Rect {
    draw_focus_box(frame, area, theme.border, title)
}

pub(super) fn draw_focus_box(
    frame: &mut Frame<'_>,
    area: Rect,
    color: Color,
    mut title: Line<'_>,
) -> Rect {
    let border = WidgetStyle::default().fg(color);
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(border);
    if title.width() > 0 && area.width >= 7 {
        super::status::truncate_line(&mut title, usize::from(area.width - 6));
        title.spans.insert(0, Span::styled("─ ", border));
        title.push_span(" ");
        block = block.title(title.fg(Color::Reset));
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    Rect {
        x: inner.x.saturating_add(1).min(inner.right()),
        width: inner.width.saturating_sub(2),
        ..inner
    }
}

pub(super) fn draw_footer(frame: &mut Frame<'_>, area: Rect, mut line: Line<'_>) {
    if area.height > 0 {
        super::status::truncate_line(&mut line, usize::from(area.width));
        frame.render_widget(
            Paragraph::new(line),
            Rect::new(area.x, area.bottom() - 1, area.width, 1),
        );
    }
}

pub(super) fn draw_input(
    frame: &mut Frame<'_>,
    area: Rect,
    label: &str,
    input: &mut InputLine,
    selection: Color,
) -> Rect {
    if area.width == 0 || area.height == 0 {
        return Rect::default();
    }
    let label = if label.width() < usize::from(area.width) {
        label
    } else {
        ""
    };
    let label_width = label.width() as u16;
    let selected = input.selected_range();
    let rows = input.visible_rows(area.width - label_width, area.height);
    let indent = " ".repeat(usize::from(label_width));
    let selected_style = WidgetStyle::default()
        .fg(selection)
        .add_modifier(Modifier::REVERSED);
    let lines: Vec<_> = rows
        .lines
        .iter()
        .zip(&rows.ranges)
        .enumerate()
        .map(|(index, (text, range))| {
            let prefix = if index + rows.first_row == 0 {
                label
            } else {
                &indent
            };
            let mut spans = vec![Span::raw(prefix.to_owned())];
            if let Some(sel) = &selected
                && sel.start < range.end
                && range.start < sel.end
            {
                let start = sel.start.max(range.start) - range.start;
                let end = sel.end.min(range.end) - range.start;
                if start > 0 {
                    spans.push(Span::raw(text[..start].to_owned()));
                }
                spans.push(Span::styled(text[start..end].to_owned(), selected_style));
                if end < text.len() {
                    spans.push(Span::raw(text[end..].to_owned()));
                }
            } else {
                spans.push(Span::raw((*text).to_owned()));
            }
            Line::from(spans)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
    frame.set_cursor_position((
        area.x + label_width + rows.cursor_column,
        area.y + rows.cursor_row,
    ));
    Rect {
        x: area.x + label_width,
        width: area.width - label_width,
        ..area
    }
}

pub(super) fn choice_line(selected: bool, color: Color) -> Line<'static> {
    if selected {
        Line::from(Span::styled("▸ ", color)).style(Modifier::BOLD)
    } else {
        Line::raw("  ")
    }
}

pub(super) fn bottom_panel(area: Rect, body: usize) -> Rect {
    let height = (body.saturating_add(2)).min(usize::from(focus_height(area.height))) as u16;
    Rect::new(
        area.x,
        area.bottom().saturating_sub(1 + height),
        area.width,
        height,
    )
}

pub(super) fn focus_choices(
    items: &[(String, String)],
    selected: usize,
    width: u16,
    height: u16,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let width = usize::from(width);
    let height = usize::from(height);
    let column = items
        .iter()
        .map(|(label, _)| label.width() + 4)
        .max()
        .unwrap_or(0)
        .min(width / 2);
    let first = selected
        .saturating_sub(height.saturating_sub(1))
        .min(items.len().saturating_sub(height));
    items
        .iter()
        .enumerate()
        .skip(first)
        .take(height)
        .map(|(index, (label, description))| {
            let mut line = choice_line(index == selected, theme.info);
            let label = label.replace(['\r', '\n', '\t'], " ");
            if description.is_empty() {
                line.push_span(label);
            } else {
                let label = crate::text::ellipsize(&label, column.saturating_sub(4));
                line.push_span(label);
                line.push_span(" ".repeat(column.saturating_sub(line.width())));
                line.push_span(Span::styled(
                    description.replace(['\r', '\n', '\t'], " "),
                    Theme::dim(theme.trace),
                ));
            }
            super::status::truncate_line(&mut line, width);
            line
        })
        .collect()
}

pub(super) fn draw_choices<'a>(
    frame: &mut Frame<'_>,
    area: Rect,
    rows: impl IntoIterator<Item = impl Into<ListItem<'a>>>,
    selection: &mut ListState,
) {
    frame.render_stateful_widget(
        List::new(rows).highlight_style(WidgetStyle::default().add_modifier(Modifier::REVERSED)),
        area,
        selection,
    );
}

#[cfg(test)]
mod tests {
    use ratatui::backend::{Backend, TestBackend};

    use super::*;
    use ratatui::style::Color;

    #[test]
    fn welcome_until_the_first_conversation_message() {
        let mut room = Room::new("방");
        assert_eq!(Welcome::of(&room), Some(Welcome::NoAi));
        room.add_participant(crate::config::Company::Anthropic, "opus", "high");
        room.push_system("claude 참여");
        assert_eq!(Welcome::of(&room), Some(Welcome::Ready("claude".into())));
        room.push_user("안녕", Vec::new(), false);
        assert_eq!(Welcome::of(&room), None);
    }

    #[test]
    fn welcome_guide_is_faint_and_leaves_room_for_notices() {
        let text = |terminal: &Terminal<TestBackend>| {
            let buffer = terminal.backend().buffer();
            (0..buffer.area.height)
                .map(|y| {
                    (0..buffer.area.width)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
        };
        let mut terminal = Terminal::new(TestBackend::new(60, 30)).unwrap();
        let mut used = 0;
        terminal
            .draw(|frame| used = draw_welcome(frame, frame.area(), &Welcome::NoAi, 2))
            .unwrap();
        let rows = text(&terminal);
        let add = rows.iter().position(|row| row.contains("/add")).unwrap();
        assert!(
            rows.iter()
                .any(|row| row.replace(' ', "").contains("첫메시지를보내면"))
        );
        assert!(used <= 28);
        let buffer = terminal.backend().buffer();
        let x = rows[add].find("/add").unwrap() as u16;
        assert!(buffer[(x, add as u16)].modifier.contains(Modifier::DIM));

        let mut terminal = Terminal::new(TestBackend::new(60, 30)).unwrap();
        terminal
            .draw(|frame| {
                draw_welcome(frame, frame.area(), &Welcome::Ready("gpt".into()), 0);
            })
            .unwrap();
        assert!(
            text(&terminal)
                .iter()
                .any(|row| row.replace(' ', "").contains("@gpt질문"))
        );

        // Too short for the icon: the guide alone.
        let mut terminal = Terminal::new(TestBackend::new(60, 8)).unwrap();
        terminal
            .draw(|frame| {
                draw_welcome(frame, frame.area(), &Welcome::NoAi, 1);
            })
            .unwrap();
        let rows = text(&terminal);
        assert!(rows[0].contains("/add"));
    }

    /// Records every cell the terminal sends, as a real terminal cursor would receive them.
    struct Recording {
        inner: TestBackend,
        drawn: Vec<(u16, u16, String)>,
    }

    impl Backend for Recording {
        type Error = <TestBackend as Backend>::Error;

        fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
        where
            I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
        {
            let cells: Vec<_> = content.collect();
            self.drawn.extend(
                cells
                    .iter()
                    .map(|(x, y, cell)| (*x, *y, cell.symbol().to_owned())),
            );
            self.inner.draw(cells.into_iter())
        }
        fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
            self.inner.append_lines(n)
        }
        fn hide_cursor(&mut self) -> Result<(), Self::Error> {
            self.inner.hide_cursor()
        }
        fn show_cursor(&mut self) -> Result<(), Self::Error> {
            self.inner.show_cursor()
        }
        fn get_cursor_position(&mut self) -> Result<ratatui::layout::Position, Self::Error> {
            self.inner.get_cursor_position()
        }
        fn set_cursor_position<P: Into<ratatui::layout::Position>>(
            &mut self,
            position: P,
        ) -> Result<(), Self::Error> {
            self.inner.set_cursor_position(position)
        }
        fn clear(&mut self) -> Result<(), Self::Error> {
            self.inner.clear()
        }
        fn clear_region(
            &mut self,
            clear_type: ratatui::backend::ClearType,
        ) -> Result<(), Self::Error> {
            self.inner.clear_region(clear_type)
        }
        fn size(&self) -> Result<ratatui::layout::Size, Self::Error> {
            self.inner.size()
        }
        fn window_size(&mut self) -> Result<ratatui::backend::WindowSize, Self::Error> {
            self.inner.window_size()
        }
        fn flush(&mut self) -> Result<(), Self::Error> {
            self.inner.flush()
        }
    }

    #[test]
    fn history_wide_characters_preserve_terminal_cell_alignment() {
        // A terminal advances two columns after a wide character, so sending the blank
        // trailing cell as well shifts the rest of the row right.
        let mut terminal = Terminal::new(Recording {
            inner: TestBackend::new(12, 6),
            drawn: Vec::new(),
        })
        .unwrap();
        let mut history = History::default();
        history.append(vec![Line::from("│ 가나 다 │")], Vec::new());
        terminal
            .draw(|frame| {
                draw_history(frame, frame.area(), &history, &Default::default());
            })
            .unwrap();
        let drawn = &terminal.backend().drawn;
        for (x, y, symbol) in drawn {
            if symbol.width() == 2 {
                assert!(!drawn.iter().any(|(tx, ty, _)| *ty == *y && *tx == x + 1));
            }
        }
    }

    #[test]
    fn input_box_grows_to_eight_lines() {
        let mut input = InputLine::default();
        assert_eq!(input_box_height(&input), 3);
        input.insert('\n');
        assert_eq!(input_box_height(&input), 4);
        for _ in 0..10 {
            input.insert('\n');
        }
        assert_eq!(input_box_height(&input), 10);
    }

    #[test]
    fn cursor_line_stays_visible() {
        let mut input = InputLine::default();
        for ch in "one\ntwo\nthree\nfour".chars() {
            input.insert(ch);
        }
        let rows = input.visible_rows(20, 2);
        assert_eq!(rows.lines, ["three", "four"]);
        assert_eq!((rows.cursor_row, rows.cursor_column), (1, 4));
        input.home();
        input.backspace();
        input.home();
        input.backspace();
        let rows = input.visible_rows(20, 2);
        assert_eq!(rows.lines, ["one", "twothreefour"]);
        assert_eq!((rows.cursor_row, rows.cursor_column), (1, 3));
    }

    #[test]
    fn input_box_is_rounded_and_puts_the_cursor_after_the_prompt() {
        let mut terminal = Terminal::new(TestBackend::new(12, 3)).unwrap();
        let mut input = InputLine::default();
        "가나".chars().for_each(|ch| input.insert(ch));
        terminal
            .draw(|frame| {
                let inner =
                    draw_input_box(frame, frame.area(), &Default::default(), Line::default());
                draw_input(frame, inner, "> ", &mut input, Theme::default().selection);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let rows: Vec<String> = (0..3)
            .map(|y| (0..12).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect();
        // Trailing cells of wide characters hold a blank symbol.
        assert_eq!(rows, ["╭──────────╮", "│ > 가 나    │", "╰──────────╯"]);
        assert_eq!(buffer[(0, 0)].fg, Color::DarkGray);
        terminal.backend_mut().assert_cursor_position((8, 1));
    }

    #[test]
    fn draws_visible_history_in_order_and_keeps_line_alignment() {
        let mut terminal = Terminal::new(TestBackend::new(9, 5)).unwrap();
        let mut history = History::default();
        history.append(
            (0..11)
                .map(|n| Line::from(format!("#{n}")).centered())
                .collect(),
            Vec::new(),
        );
        terminal
            .draw(|frame| {
                draw_history(frame, frame.area(), &history, &Default::default());
            })
            .unwrap();
        let rows = (0..5)
            .map(|y| {
                (0..9)
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            (6..11)
                .map(|n| format!("{:^9}", format!("#{n}")))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn history_draws_osc8_around_file_link() {
        use crate::{
            config::Company,
            room::{ToolKind, ToolLine},
        };

        let mut room = Room::new("방");
        let ai = room.add_participant(Company::Anthropic, "opus", "").id;
        room.push_ai(ai, "[requests.rs](file:///a/b/requests.rs)", vec![]);
        room.messages[0].tools.push(ToolLine {
            kind: ToolKind::Tool,
            text: "Read(requests.rs)".into(),
            result: None,
        });
        for (style, inset) in [(Style::Box, 2), (Style::Plain, 2)] {
            let (lines, links, _) =
                history_lines(&room, style, Tools::On, 0, 1, 40, &Default::default());
            assert_eq!(links[0].line, 2);
            assert_eq!(links[0].column, inset);
            let mut terminal = Terminal::new(TestBackend::new(40, 8)).unwrap();
            let mut history = History::default();
            history.append(vec![Line::raw("older message")], Vec::new());
            history.append(lines, links);
            let area = Rect::new(0, 1, 40, if style == Style::Box { 6 } else { 5 });
            terminal
                .draw(|frame| {
                    draw_history(frame, area, &history, &Default::default());
                    let buffer = frame.buffer_mut();
                    assert!(
                        buffer[(inset as u16, 3)]
                            .symbol()
                            .starts_with("\x1b]8;;file:///a/b/requests.rs\x1b\\")
                    );
                    assert!(
                        buffer[(inset as u16 + 10, 3)]
                            .symbol()
                            .ends_with("\x1b]8;;\x1b\\")
                    );
                })
                .unwrap();
            history.select(2, inset, area.height.into(), true);
            history.select(2, inset + 10, area.height.into(), false);
            assert_eq!(history.finish_selection(40).as_deref(), Some("requests.rs"));
        }
    }

    #[test]
    fn history_link_tracks_alignment_and_wide_glyphs() {
        let mut terminal = Terminal::new(TestBackend::new(12, 3)).unwrap();
        let mut history = History::default();
        history.append(
            vec![Line::raw("a한").right_aligned(), Line::raw("last")],
            vec![LinkMark {
                line: 0,
                column: 0,
                width: 3,
                url: "file:///a".into(),
            }],
        );
        history.edge(true, 1);
        terminal
            .draw(|frame| {
                draw_history(frame, Rect::new(1, 1, 10, 1), &history, &Default::default());
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(
            buffer[(8, 1)].symbol(),
            "\x1b]8;;file:///a\x1b\\a\x1b]8;;\x1b\\"
        );
        assert_eq!(
            buffer[(9, 1)].symbol(),
            "\x1b]8;;file:///a\x1b\\한\x1b]8;;\x1b\\"
        );
    }

    #[test]
    fn resize_rerenders_history_at_new_width() {
        let mut room = Room::new("방");
        room.push_user("first second third fourth fifth sixth", vec![], false);
        let no = room.messages.len();
        let (wide, wide_links, _) = history_lines(
            &room,
            Style::Plain,
            Tools::On,
            0,
            no,
            42,
            &Default::default(),
        );
        let (narrow, narrow_links, _) = history_lines(
            &room,
            Style::Plain,
            Tools::On,
            0,
            no,
            12,
            &Default::default(),
        );
        assert!(narrow.len() > wide.len());
        assert!(narrow.iter().all(|line| line.width() <= 12));

        let mut history = History::default();
        history.replace(wide, wide_links);
        history.wheel(true, 2);
        let original_distance = history.offset();
        assert!(original_distance > 0);
        history.replace(narrow, narrow_links);
        history.resize(2);
        assert_eq!(history.offset(), original_distance);
        history.edge(false, 2);
        let (lines, links, _) = history_lines(
            &room,
            Style::Plain,
            Tools::On,
            0,
            no,
            42,
            &Default::default(),
        );
        history.replace(lines, links);
        history.resize(2);
        assert_eq!(history.offset(), 0);
    }

    #[test]
    fn sticky_prompt_shows_only_when_user_message_scrolls_off_top() {
        use crate::config::Company;

        let mut room = Room::new("방");
        let ai = room.add_participant(Company::Anthropic, "opus", "high").id;
        room.push_user("세션 만료 시 자동 갱신 구조", vec![ai], false);
        room.push_ai(ai, "1\n2\n3\n4\n5\n6\n7\n8", vec![]);
        let no = room.messages.len();
        let (lines, links, anchors) = history_lines(
            &room,
            Style::Plain,
            Tools::Off,
            0,
            no,
            60,
            &Default::default(),
        );
        let mut history = History::default();
        history.replace_anchored(lines, links, anchors);

        let mut terminal = Terminal::new(TestBackend::new(60, 6)).unwrap();
        let mut sticky_rows = 0;
        terminal
            .draw(|frame| {
                sticky_rows = draw_history(frame, frame.area(), &history, &Default::default());
            })
            .unwrap();
        assert_eq!(sticky_rows, 2);
        let top_row: String = (0..60)
            .map(|x| terminal.backend().buffer()[(x, 0)].symbol())
            .collect();
        let compact = top_row.replace(' ', "");
        assert!(compact.contains("#U1나"));
        assert!(compact.contains("세션만료시자동갱신구조"));
        let divider: String = (0..60)
            .map(|x| terminal.backend().buffer()[(x, 1)].symbol())
            .collect();
        assert!(divider.chars().all(|ch| ch == '─'));

        // Jumping to the user prompt brings it into view and hides the sticky bar.
        history.jump_to_sticky(6);
        terminal
            .draw(|frame| {
                sticky_rows = draw_history(frame, frame.area(), &history, &Default::default());
            })
            .unwrap();
        assert_eq!(sticky_rows, 0);
    }

    #[test]
    fn mouse_capture_follows_env() {
        assert!(mouse_capture(None));
        assert!(mouse_capture(Some(std::ffi::OsStr::new("0"))));
        assert!(!mouse_capture(Some(std::ffi::OsStr::new("1"))));
    }
}
