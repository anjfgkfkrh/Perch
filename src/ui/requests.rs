use std::collections::BTreeMap;

use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::{
    cli::{QuestionAnswer, RequestAnswer, RequestKind},
    engine::{Cmd, PendingView, PendingViewBody, RequestView},
    render::participant_color,
    room::Room,
    text::fitting_prefix,
    theme::Theme,
};

use super::{input::InputLine, screen, status::truncate_line};

#[derive(Default)]
pub(super) struct Requests {
    queue: Vec<PendingView>,
    current: Option<u64>,
    states: BTreeMap<u64, CardState>,
}

#[derive(Default)]
struct CardState {
    selected: usize,
    input: Option<InputLine>,
    answering: bool,
    step: usize,
    answers: Vec<QuestionAnswer>,
    checked: BTreeMap<usize, Vec<usize>>,
    scroll: usize,
    max_scroll: usize,
    page: usize,
}

struct Choices<'a> {
    options: &'a [crate::cli::RequestOption],
    allow_text: bool,
}

fn choices(request: &RequestView, question: usize) -> Choices<'_> {
    request.questions.get(question).map_or(
        Choices {
            options: &request.options,
            allow_text: request.deny_text,
        },
        |question| Choices {
            options: &question.options,
            allow_text: question.allow_text,
        },
    )
}

impl Requests {
    pub(super) fn update(&mut self, queue: Vec<PendingView>) {
        if let Some(id) = self.current
            && !queue.iter().any(|request| request.id == id)
        {
            self.current = if self.states.get(&id).is_some_and(|state| state.answering) {
                let index = self
                    .queue
                    .iter()
                    .position(|request| request.id == id)
                    .unwrap_or(0);
                self.queue
                    .iter()
                    .skip(index + 1)
                    .chain(&self.queue[..index])
                    .find(|old| queue.iter().any(|new| old.id == new.id))
                    .map(|request| request.id)
            } else {
                None
            };
        }
        self.states
            .retain(|id, _| queue.iter().any(|request| request.id == *id));
        self.queue = queue;
    }

    pub(super) fn waiting(&self) -> Vec<u32> {
        self.queue
            .iter()
            .filter(|request| !self.answered(request.id))
            .map(|request| request.from)
            .collect()
    }

    fn answered(&self, id: u64) -> bool {
        self.states.get(&id).is_some_and(|state| state.answering)
    }

    pub(super) fn open(&self) -> bool {
        self.pending().is_some()
    }

    fn pending(&self) -> Option<&PendingView> {
        self.current
            .and_then(|id| self.queue.iter().find(|request| request.id == id))
            .or_else(|| self.queue.first())
    }

    /// Returns whether the new focus is a request.
    pub(super) fn cycle(&mut self, backwards: bool, on_card: bool, alternate: bool) -> bool {
        let ids: Vec<_> = self
            .queue
            .iter()
            .filter(|request| !self.answered(request.id))
            .map(|request| request.id)
            .collect();
        if ids.is_empty() {
            return false;
        }
        let count = ids.len() + usize::from(alternate);
        let index = if on_card {
            self.pending()
                .and_then(|request| ids.iter().position(|id| *id == request.id))
                .unwrap_or(ids.len().min(count - 1))
        } else {
            count - 1
        };
        let next = if backwards {
            (index + count - 1) % count
        } else {
            (index + 1) % count
        };
        self.current = ids.get(next).copied();
        self.current.is_some()
    }

    pub(super) fn paste(&mut self, text: &str) {
        if let Some(id) = self.pending().map(|request| request.id)
            && let Some(input) = self
                .states
                .get_mut(&id)
                .and_then(|state| state.input.as_mut())
        {
            let text: String = text.chars().filter(|ch| !ch.is_control()).collect();
            input.insert_text(&text);
        }
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Option<Cmd> {
        let pending = self.pending()?;
        let id = pending.id;
        let body = &self.queue.iter().find(|request| request.id == id)?.body;
        self.current = Some(id);
        let state = self.states.entry(id).or_default();
        if state.answering || key.kind == KeyEventKind::Release {
            return None;
        }

        let answer = if let Some(input) = &mut state.input {
            match key.code {
                KeyCode::Esc if key.kind == KeyEventKind::Press => {
                    state.input = None;
                    return None;
                }
                KeyCode::Enter if key.kind == KeyEventKind::Press => {
                    if input.contents().0.trim().is_empty() {
                        return None;
                    }
                    let text = input.take();
                    match body {
                        PendingViewBody::Harness(request)
                            if request.kind == RequestKind::Question =>
                        {
                            state.confirm(request, QuestionAnswer::Text(text))?
                        }
                        _ => RequestAnswer::RejectWith(text),
                    }
                }
                _ => {
                    super::chat::edit(input, key);
                    return None;
                }
            }
        } else if key.code == KeyCode::Esc && key.kind == KeyEventKind::Press {
            RequestAnswer::Reject
        } else {
            match body {
                PendingViewBody::Harness(request) => state.choose(request, key)?,
                PendingViewBody::Forward { .. } => state.forward(key)?,
            }
        };
        state.answering = true;
        state.input = None;
        Some(Cmd::Answer { id, answer })
    }

    pub(super) fn scroll_key(&mut self, key: KeyEvent) -> bool {
        let Some(state) = self
            .pending()
            .map(|request| request.id)
            .and_then(|id| self.states.get_mut(&id))
            .filter(|state| state.max_scroll > 0)
        else {
            return false;
        };
        state.scroll = match key.code {
            KeyCode::PageDown => (state.scroll + state.page).min(state.max_scroll),
            KeyCode::PageUp => state.scroll.saturating_sub(state.page),
            _ => return false,
        };
        true
    }

    pub(super) fn draw(
        &mut self,
        frame: &mut Frame<'_>,
        area: Rect,
        room: &Room,
        theme: &Theme,
    ) -> u16 {
        let Some(id) = self.pending().map(|request| request.id) else {
            return 0;
        };
        let index = self
            .queue
            .iter()
            .position(|request| request.id == id)
            .expect("pending request");
        let pending = &self.queue[index];
        let state = self.states.entry(id).or_default();
        let capacity = screen::focus_height(area.height);
        let width = usize::from(area.width.saturating_sub(4));
        let mut card = Card::new(
            pending,
            (index, self.queue.len()),
            state,
            room,
            width,
            theme,
        );
        let rows = card.rows(state, usize::from(capacity.saturating_sub(2)));
        let panel = screen::bottom_panel(area, rows.len());
        let height = panel.height;
        let inner = screen::draw_focus_box(frame, panel, card.color, card.title);
        for (index, mut row) in rows.into_iter().enumerate() {
            truncate_line(&mut row, width);
            frame.render_widget(
                Paragraph::new(row),
                Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
            );
        }
        if let Some((row, prefix)) = card.inline
            && row < usize::from(inner.height)
            && let Some(input) = &mut state.input
        {
            let column = prefix.min(usize::from(inner.width.saturating_sub(1))) as u16;
            screen::draw_input(
                frame,
                Rect::new(
                    inner.x + column,
                    inner.y + row as u16,
                    inner.width - column,
                    1,
                ),
                "",
                input,
                theme.selection,
            );
        }
        let overflowing = state.max_scroll > 0;
        let others: Vec<_> = self
            .queue
            .iter()
            .filter(|other| other.id != id && !self.answered(other.id))
            .collect();
        if let [other] = others.as_slice() {
            let name = room.name_of(other.from).unwrap_or("?");
            card.hint
                .push_str(&format!(" · Tab 다음요청 ({name} 대기중)"));
        } else if !others.is_empty() {
            card.hint
                .push_str(&format!(" · Tab 다음요청 ({}개 대기중)", others.len()));
        }
        if overflowing {
            card.hint.push_str(" · PgUp/PgDn 자세히");
        }
        screen::draw_footer(
            frame,
            area,
            Line::styled(card.hint, Theme::dim(theme.status)),
        );
        height
    }
}

impl CardState {
    fn move_selection(&mut self, key: KeyCode, count: usize) {
        self.selected = if key == KeyCode::Down {
            (self.selected + 1).min(count.saturating_sub(1))
        } else {
            self.selected.saturating_sub(1)
        };
    }

    fn choose(&mut self, request: &RequestView, key: KeyEvent) -> Option<RequestAnswer> {
        let question = request.questions.get(self.step);
        let choices = choices(request, self.step);
        let multi = question.is_some_and(|question| question.multi_select);
        let count = choices.options.len() + usize::from(choices.allow_text);
        if matches!(key.code, KeyCode::Up | KeyCode::Down) {
            self.move_selection(key.code, count);
            return None;
        }
        if key.kind != KeyEventKind::Press {
            return None;
        }
        if matches!(key.code, KeyCode::Left | KeyCode::Backspace) && self.step > 0 {
            self.change_step(request, self.step - 1);
            return None;
        }
        if multi && key.code == KeyCode::Enter && self.selected < choices.options.len() {
            let checked = self.checked.get(&self.step)?;
            if checked.is_empty() {
                return None;
            }
            let ids = checked
                .iter()
                .map(|&index| choices.options[index].id.clone())
                .collect();
            return self.confirm(request, QuestionAnswer::Chosen(ids));
        }
        let index = match key.code {
            KeyCode::Char(ch @ '1'..='9') if key.modifiers.is_empty() => {
                (ch as usize) - ('1' as usize)
            }
            KeyCode::Enter => self.selected,
            KeyCode::Right if question.is_some() && !multi => self.selected,
            KeyCode::Char(' ') if multi && key.modifiers.is_empty() => self.selected,
            _ => return None,
        };
        if let Some(option) = choices.options.get(index) {
            if multi {
                self.selected = index;
                let checked = self.checked.entry(self.step).or_default();
                match checked.binary_search(&index) {
                    Ok(index) => {
                        checked.remove(index);
                    }
                    Err(position) => checked.insert(position, index),
                }
                return None;
            }
            let id = option.id.clone();
            if request.kind == RequestKind::Permission || question.is_none() {
                return Some(RequestAnswer::Option(id));
            }
            return self.confirm(request, QuestionAnswer::Chosen(vec![id]));
        }
        if choices.allow_text && index == choices.options.len() && key.code != KeyCode::Char(' ') {
            self.selected = index;
            let mut input = InputLine::default();
            // Returning to a typed answer starts from it, so it can be kept or edited.
            if let Some(QuestionAnswer::Text(text)) = self.answers.get(self.step) {
                input.insert_text(text);
            }
            self.input = Some(input);
        }
        None
    }

    fn confirm(&mut self, request: &RequestView, answer: QuestionAnswer) -> Option<RequestAnswer> {
        if let Some(previous) = self.answers.get_mut(self.step) {
            *previous = answer;
        } else {
            self.answers.push(answer);
        }
        if self.step + 1 == request.questions.len() {
            Some(RequestAnswer::Answers(self.answers.clone()))
        } else {
            self.change_step(request, self.step + 1);
            None
        }
    }

    fn change_step(&mut self, request: &RequestView, step: usize) {
        self.step = step;
        self.input = None;
        self.scroll = 0;
        self.max_scroll = 0;
        let choices = choices(request, step);
        self.selected = match self.answers.get(step) {
            Some(QuestionAnswer::Chosen(ids)) => choices
                .options
                .iter()
                .position(|option| ids.contains(&option.id))
                .unwrap_or(0),
            Some(QuestionAnswer::Text(_)) => choices.options.len(),
            None => 0,
        };
    }

    fn forward(&mut self, key: KeyEvent) -> Option<RequestAnswer> {
        if matches!(key.code, KeyCode::Up | KeyCode::Down) {
            self.move_selection(key.code, 2);
        }
        if key.kind != KeyEventKind::Press
            || key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return None;
        }
        match key.code {
            KeyCode::Char('y' | 'Y' | '1') => Some(RequestAnswer::Option("forward".into())),
            KeyCode::Char('n' | 'N' | '2') => Some(RequestAnswer::Reject),
            KeyCode::Enter if self.selected == 0 => Some(RequestAnswer::Option("forward".into())),
            KeyCode::Enter => Some(RequestAnswer::Reject),
            _ => None,
        }
    }
}

struct Card {
    title: Line<'static>,
    color: Color,
    body: Vec<Line<'static>>,
    options: Vec<Line<'static>>,
    inline: Option<(usize, usize)>,
    hint: String,
}

impl Card {
    fn new(
        pending: &PendingView,
        (index, count): (usize, usize),
        state: &CardState,
        room: &Room,
        width: usize,
        theme: &Theme,
    ) -> Self {
        let (heading, color) = match &pending.body {
            PendingViewBody::Harness(request) if request.kind == RequestKind::Permission => {
                ("! 권한", theme.warning)
            }
            PendingViewBody::Harness(_) => ("? 질문", theme.info),
            PendingViewBody::Forward { .. } => ("↪ 전달", theme.info),
        };
        let dim = Theme::dim(theme.trace);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let mut title = Line::from(vec![
            Span::styled(heading, bold.fg(color)),
            Span::styled(" · ", dim),
            Span::styled(
                room.name_of(pending.from).unwrap_or("?").to_owned(),
                bold.fg(participant_color(pending.from, theme)),
            ),
        ]);
        let mut card = Self {
            title: Line::default(),
            color,
            body: Vec::new(),
            options: Vec::new(),
            inline: None,
            hint: String::new(),
        };
        match &pending.body {
            PendingViewBody::Forward { to } => {
                title.push_span(Span::styled(" → @", dim));
                title.push_span(Span::styled(
                    room.name_of(*to).unwrap_or("?").to_owned(),
                    bold.fg(participant_color(*to, theme)),
                ));
                card.body.push(Line::styled("전달할까요?", bold));
                card.body.push(Line::default());
                for (index, label) in ["전달", "거절"].into_iter().enumerate() {
                    card.option(
                        state,
                        index,
                        (format!("{}. {label}", index + 1), false),
                        None,
                        theme,
                    );
                }
                card.hint = "y/1 전달 · n/2 거절 · Esc 거절".into();
            }
            PendingViewBody::Harness(request) => {
                let question = request.questions.get(state.step);
                let prompt = match request.kind {
                    RequestKind::Permission => format!("{} 허용할까요?", request.title),
                    RequestKind::Question => question
                        .map_or(&request.title, |question| &question.title)
                        .to_owned(),
                };
                card.body.extend(
                    wrap_cells(&prompt, width)
                        .into_iter()
                        .map(|row| Line::styled(row, bold)),
                );
                if request.kind == RequestKind::Permission {
                    card.body.push(Line::default());
                }
                let detail = question
                    .and_then(|question| question.header.as_deref())
                    .or(request.detail.as_deref());
                if let Some(detail) = detail.filter(|text| !text.is_empty()) {
                    card.body.extend(
                        wrap_cells(detail, width.saturating_sub(2))
                            .into_iter()
                            .map(|row| Line::styled(format!("  {row}"), dim)),
                    );
                }
                card.body.push(Line::default());

                let choices = choices(request, state.step);
                let answer = state.answers.get(state.step);
                let multi = question.is_some_and(|question| question.multi_select);
                for (index, option) in choices.options.iter().enumerate() {
                    let check = if multi {
                        if state
                            .checked
                            .get(&state.step)
                            .is_some_and(|checked| checked.contains(&index))
                        {
                            "[x] "
                        } else {
                            "[ ] "
                        }
                    } else {
                        ""
                    };
                    let chosen = matches!(answer, Some(QuestionAnswer::Chosen(ids)) if ids.contains(&option.id));
                    let label = format!("{check}{}. {}", index + 1, single_line(&option.label));
                    card.option(
                        state,
                        index,
                        (label, chosen),
                        option.description.as_deref(),
                        theme,
                    );
                }
                if choices.allow_text {
                    let label = format!("{}. 직접 입력", choices.options.len() + 1);
                    card.option(
                        state,
                        choices.options.len(),
                        (label, matches!(answer, Some(QuestionAnswer::Text(_)))),
                        None,
                        theme,
                    );
                }
                let step = state.step;
                let steps = request.questions.len();
                if steps > 1 {
                    title.push_span(Span::styled(format!(" ({}/{steps})", step + 1), dim));
                    for previous in 0..steps {
                        let (dot, style) = if previous == step {
                            (" ●", Style::default().fg(theme.info))
                        } else if previous < state.answers.len() {
                            (" ✓", Style::default().fg(theme.success))
                        } else {
                            (" ○", dim)
                        };
                        title.push_span(Span::styled(dot, style));
                    }
                }
                card.hint = if state.input.is_some() {
                    "Enter 확인 · Esc 돌아가기".into()
                } else if request.kind == RequestKind::Permission {
                    format!(
                        "1-{} 선택 · ↑↓ 이동 · Enter 확인 · Esc 거절",
                        card.options.len()
                    )
                } else {
                    let enter = if step + 1 == steps {
                        "제출"
                    } else {
                        "다음"
                    };
                    let space = if multi { "Space 선택 · " } else { "" };
                    let back = if step > 0 {
                        " · ←/Backspace 이전질문"
                    } else {
                        ""
                    };
                    format!(
                        "{space}1-{} 선택 · ↑↓ 이동 · Enter {enter}{back} · Esc 취소",
                        card.options.len()
                    )
                };
            }
        }
        if count > 1 && heading != "? 질문" {
            title.push_span(Span::styled(format!(" ({}/{count})", index + 1), dim));
        }
        card.title = title;
        card
    }

    fn option(
        &mut self,
        state: &CardState,
        index: usize,
        (label, chosen): (String, bool),
        description: Option<&str>,
        theme: &Theme,
    ) {
        let mut line = super::screen::choice_line(index == state.selected, self.color);
        line.push_span(label);
        let inline = state.input.is_some() && state.selected == index;
        if chosen && !inline {
            line.push_span(Span::styled(" (선택됨)", theme.success));
        }
        if let Some(description) = description.filter(|text| !text.is_empty()) {
            line.push_span(Span::styled(
                format!("  {}", single_line(description)),
                Theme::dim(theme.trace),
            ));
        }
        if inline {
            line.push_span(": ");
            self.inline = Some((index, line.width()));
        }
        self.options.push(line);
    }

    fn rows(&mut self, state: &mut CardState, capacity: usize) -> Vec<Line<'static>> {
        let mut options = capacity.min(self.options.len());
        // Keep part of the body visible (and scrollable) when options alone would fill the card.
        if options == capacity {
            options -= self.body.len().min(capacity / 2);
        }
        let body = (capacity - options).min(self.body.len());
        state.page = body;
        state.max_scroll = if body > 0 { self.body.len() - body } else { 0 };
        state.scroll = state.scroll.min(state.max_scroll);
        let first = state
            .selected
            .saturating_sub(options.saturating_sub(1))
            .min(self.options.len() - options);
        self.inline = self
            .inline
            .filter(|(index, _)| (*index >= first) && (*index < first + options))
            .map(|(index, prefix)| (body + index - first, prefix));
        self.body
            .drain(state.scroll..state.scroll + body)
            .chain(self.options.drain(first..first + options))
            .collect()
    }
}

fn single_line(text: &str) -> String {
    text.replace(['\r', '\n', '\t'], " ")
}

fn wrap_cells(text: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    for line in text.split('\n') {
        let line = line.trim_end_matches('\r').replace('\t', "    ");
        let mut rest = line.as_str();
        if rest.is_empty() || width == 0 {
            rows.push(String::new());
            continue;
        }
        while !rest.is_empty() {
            let prefix = fitting_prefix(rest, width);
            if prefix.is_empty() {
                rows.push("…".into());
                rest = &rest[rest.chars().next().expect("nonempty").len_utf8()..];
            } else {
                rows.push(prefix.to_owned());
                rest = &rest[prefix.len()..];
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cli::{Question, RequestOption},
        config::Company,
    };

    fn room() -> Room {
        let mut room = Room::new("방");
        room.add_participant(Company::Anthropic, "opus", "");
        room.add_participant(Company::OpenAI, "gpt", "");
        room.participants[1].name = "codex".into();
        room
    }

    fn option(id: &str) -> RequestOption {
        RequestOption {
            id: id.into(),
            label: id.into(),
            description: None,
        }
    }

    fn permission(deny_text: bool) -> PendingView {
        PendingView {
            id: 5,
            from: room().participants[0].id,
            body: PendingViewBody::Harness(RequestView {
                kind: RequestKind::Permission,
                title: "Bash".into(),
                detail: Some("0123456789".repeat(15)),
                options: vec![option("once"), option("always")],
                questions: Vec::new(),
                deny_text,
            }),
        }
    }

    fn press(requests: &mut Requests, code: KeyCode) -> Option<Cmd> {
        requests.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn requests(pending: PendingView) -> Requests {
        let mut requests = Requests::default();
        requests.update(vec![pending]);
        requests
    }

    #[test]
    fn permission_card_wraps_detail_and_scrolls() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut requests = requests(permission(false));
        let mut terminal = Terminal::new(TestBackend::new(20, 20)).unwrap();
        let room = room();
        let theme = Theme::default();
        let mut draw = |requests: &mut Requests| {
            terminal
                .draw(|frame| {
                    requests.draw(frame, frame.area(), &room, &theme);
                })
                .unwrap();
            terminal.backend().buffer().clone()
        };
        let top = draw(&mut requests);
        assert!(requests.states[&5].max_scroll > 0);
        assert!(requests.states[&5].page > 2);
        assert!(requests.scroll_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE)));
        let down = draw(&mut requests);
        assert_eq!(top[(4, 12)].symbol(), "0");
        assert_eq!(top[(4, 13)].symbol(), "4");
        assert_ne!(top[(4, 12)], down[(4, 12)]);
        assert!(requests.states[&5].scroll > 0);
        assert!(requests.scroll_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE)));
        assert_eq!(draw(&mut requests)[(4, 12)], top[(4, 12)]);
    }

    #[test]
    fn short_card_keeps_body_rows_when_options_fill_capacity() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut pending = permission(false);
        if let PendingViewBody::Harness(request) = &mut pending.body {
            request.options = ["a", "b", "c", "d"].map(option).to_vec();
        }
        let mut requests = requests(pending);
        // Height 12 gives the card a capacity of four rows, all taken by options before.
        let mut terminal = Terminal::new(TestBackend::new(40, 12)).unwrap();
        terminal
            .draw(|frame| {
                requests.draw(frame, frame.area(), &room(), &Theme::default());
            })
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("Bash"), "{screen}");
        assert!(requests.states[&5].max_scroll > 0);
        assert!(requests.scroll_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE)));

        // With room to spare, every option stays visible and the body scrolls instead.
        let mut terminal = Terminal::new(TestBackend::new(40, 16)).unwrap();
        terminal
            .draw(|frame| {
                requests.draw(frame, frame.area(), &room(), &Theme::default());
            })
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("4. d"), "{screen}");
        assert!(requests.states[&5].max_scroll > 0);
    }

    #[test]
    fn permission_number_and_arrow_select() {
        for keys in [
            vec![KeyCode::Char('2')],
            vec![KeyCode::Down, KeyCode::Enter],
        ] {
            let mut requests = requests(permission(false));
            let answer = keys.into_iter().find_map(|key| press(&mut requests, key));
            assert_eq!(
                answer,
                Some(Cmd::Answer {
                    id: 5,
                    answer: RequestAnswer::Option("always".into())
                })
            );
        }
    }

    #[test]
    fn permission_custom_input_sends_reject_with() {
        let mut cards = requests(permission(false));
        press(&mut cards, KeyCode::Char('3'));
        assert!(cards.states[&5].input.is_none());
        let mut cards = requests(permission(true));
        assert_eq!(press(&mut cards, KeyCode::Char('3')), None);
        assert_eq!(press(&mut cards, KeyCode::Enter), None);
        assert_eq!(press(&mut cards, KeyCode::Esc), None);
        assert!(cards.states[&5].input.is_none());
        press(&mut cards, KeyCode::Enter);
        cards.paste("다른 명령");
        assert_eq!(
            press(&mut cards, KeyCode::Enter),
            Some(Cmd::Answer {
                id: 5,
                answer: RequestAnswer::RejectWith("다른 명령".into())
            })
        );
    }

    #[test]
    fn forward_card_accepts_y_n_and_numbers() {
        for (key, answer) in [
            ('y', RequestAnswer::Option("forward".into())),
            ('Y', RequestAnswer::Option("forward".into())),
            ('1', RequestAnswer::Option("forward".into())),
            ('n', RequestAnswer::Reject),
            ('N', RequestAnswer::Reject),
            ('2', RequestAnswer::Reject),
        ] {
            let mut requests = requests(PendingView {
                id: 7,
                from: 1,
                body: PendingViewBody::Forward { to: 2 },
            });
            assert_eq!(
                press(&mut requests, KeyCode::Char(key)),
                Some(Cmd::Answer { id: 7, answer })
            );
        }
    }

    fn question() -> Question {
        Question {
            title: "질문".into(),
            header: None,
            options: vec![option("a"), option("b")],
            multi_select: false,
            allow_text: true,
        }
    }

    fn questions(items: Vec<Question>) -> PendingView {
        let mut pending = permission(false);
        if let PendingViewBody::Harness(request) = &mut pending.body {
            request.kind = RequestKind::Question;
            request.questions = items;
        }
        pending
    }

    #[test]
    fn question_steps_forward_and_back_then_submits_all() {
        let pending = questions(vec![question(), question()]);
        let mut requests = requests(pending.clone());
        assert_eq!(press(&mut requests, KeyCode::Right), None);
        assert_eq!(requests.states[&5].step, 1);
        assert_eq!(press(&mut requests, KeyCode::Backspace), None);
        let card = Card::new(
            &pending,
            (0, 1),
            &requests.states[&5],
            &room(),
            80,
            &Theme::default(),
        );
        assert!(card.options[0].to_string().contains("(선택됨)"));
        assert_eq!(press(&mut requests, KeyCode::Down), None);
        assert_eq!(press(&mut requests, KeyCode::Enter), None);
        assert_eq!(press(&mut requests, KeyCode::Left), None);
        assert_eq!(press(&mut requests, KeyCode::Right), None);
        assert_eq!(
            press(&mut requests, KeyCode::Enter),
            Some(Cmd::Answer {
                id: 5,
                answer: RequestAnswer::Answers(vec![
                    QuestionAnswer::Chosen(vec!["b".into()]),
                    QuestionAnswer::Chosen(vec!["a".into()])
                ]),
            })
        );
        assert_eq!(press(&mut requests, KeyCode::Enter), None);
    }

    #[test]
    fn multi_select_space_toggles_and_enter_confirms() {
        let mut item = question();
        item.multi_select = true;
        let pending = questions(vec![item]);
        let mut requests = requests(pending.clone());
        assert_eq!(press(&mut requests, KeyCode::Enter), None);
        for ch in [' ', ' ', '2', '1'] {
            assert_eq!(press(&mut requests, KeyCode::Char(ch)), None);
        }
        let card = Card::new(
            &pending,
            (0, 1),
            &requests.states[&5],
            &room(),
            80,
            &Theme::default(),
        );
        assert_eq!(card.options[0].to_string(), "▸ [x] 1. a");
        assert_eq!(card.options[1].to_string(), "  [x] 2. b");
        assert_eq!(
            press(&mut requests, KeyCode::Enter),
            Some(Cmd::Answer {
                id: 5,
                answer: RequestAnswer::Answers(vec![QuestionAnswer::Chosen(vec![
                    "a".into(),
                    "b".into()
                ])])
            })
        );
    }

    #[test]
    fn question_custom_input_inline() {
        let mut requests = requests(questions(vec![question()]));
        assert_eq!(press(&mut requests, KeyCode::Char('3')), None);
        requests.paste("이전 답");
        assert_eq!(press(&mut requests, KeyCode::Esc), None);
        assert!(requests.states[&5].input.is_none());
        assert_eq!(press(&mut requests, KeyCode::Enter), None);
        assert_eq!(press(&mut requests, KeyCode::Enter), None);
        requests.paste("새 답");
        assert_eq!(
            press(&mut requests, KeyCode::Enter),
            Some(Cmd::Answer {
                id: 5,
                answer: RequestAnswer::Answers(vec![QuestionAnswer::Text("새 답".into())])
            })
        );
    }

    #[test]
    fn returning_to_text_answer_keeps_it_for_next_step() {
        for next in [KeyCode::Enter, KeyCode::Right] {
            let mut requests = requests(questions(vec![question(), question()]));
            assert_eq!(press(&mut requests, KeyCode::Char('3')), None);
            requests.paste("이전 답");
            assert_eq!(press(&mut requests, KeyCode::Enter), None);
            assert_eq!(requests.states[&5].step, 1);
            assert_eq!(press(&mut requests, KeyCode::Backspace), None);
            assert_eq!(press(&mut requests, next), None);
            assert_eq!(press(&mut requests, KeyCode::Enter), None);
            assert_eq!(requests.states[&5].step, 1, "{next:?}");
            assert_eq!(
                press(&mut requests, KeyCode::Enter),
                Some(Cmd::Answer {
                    id: 5,
                    answer: RequestAnswer::Answers(vec![
                        QuestionAnswer::Text("이전 답".into()),
                        QuestionAnswer::Chosen(vec!["a".into()])
                    ])
                })
            );
        }
    }

    #[test]
    fn card_header_titles() {
        let room = room();
        let state = CardState::default();
        let theme = Theme::default();
        let header = |pending: &PendingView, place| {
            Card::new(pending, place, &state, &room, 80, &theme)
                .title
                .to_string()
        };
        let mut pending = permission(false);
        assert_eq!(header(&pending, (0, 2)), "! 권한 · claude (1/2)");
        pending.from = room.participants[1].id;
        if let PendingViewBody::Harness(request) = &mut pending.body {
            request.kind = RequestKind::Question;
            request.questions = vec![question(), question()];
        }
        assert_eq!(header(&pending, (0, 2)), "? 질문 · codex (1/2) ● ○");
        pending.body = PendingViewBody::Forward { to: pending.from };
        pending.from = room.participants[0].id;
        assert_eq!(header(&pending, (0, 1)), "↪ 전달 · claude → @codex");
    }
}
