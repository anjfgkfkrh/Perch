use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ratatui::{
    Frame,
    crossterm::event::{
        KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    },
    layout::Rect,
    text::{Line, Span},
    widgets::{ListState, Paragraph},
};
use tokio::{sync::mpsc, time::Instant};

use crate::{
    cli::{
        Backend, CliBackend, CliError, HarnessCommand,
        sessions::{HarnessSession, display_time},
    },
    config::Company,
    engine::{Cmd, Event},
    markdown::LinkMark,
    parse::{Input, parse_input},
    render::{AiBlock, render_ai, render_message_links, user_anchor},
    room::{Message, MessageKind, Participant, Room, ToolKind, ToolLine},
    settings::{Settings, Style, Tools},
    store::{SharedRoomFiles, Store},
    theme::{self, DetectedTerminal, Theme},
};

use super::{
    harness_menu,
    history::History,
    input::InputLine,
    palette, paste,
    picker::{Picker, SessionPicker, picker_hint, picker_title},
    requests,
    screen::{self, Screen},
    scroll,
    status::{status_line, truncate_line},
};

pub(super) fn edit(input: &mut InputLine, key: KeyEvent) {
    match key.code {
        KeyCode::Char(ch)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            input.insert(ch)
        }
        KeyCode::Left => input.left(),
        KeyCode::Right => input.right(),
        KeyCode::Backspace => input.backspace(),
        KeyCode::Delete => input.delete(),
        KeyCode::Home => input.home(),
        KeyCode::End => input.end(),
        _ => {}
    }
}

enum KeyAction {
    Engine(Cmd),
    Submit(String, Vec<PathBuf>),
    SubmitPaste { line: String, command: Cmd },
}

pub(super) struct Chat {
    room: Arc<Mutex<Room>>,
    files: SharedRoomFiles,
    models: ModelCache,
    store: Store,
    settings: Settings,
    theme: Arc<Theme>,
    detected_theme: DetectedTerminal,
    displayed_through: usize,
    /// Messages up to this number were wiped from the screen by `/clear`.
    hidden_through: usize,
    input: InputLine,
    input_area: Rect,
    input_dragging: bool,
    history: History,
    completion: Completion,
    add_picker: Option<AddPicker>,
    busy: Vec<u32>,
    live: Vec<LiveBlock>,
    tail_dirty: bool,
    copy_notice: Option<(Instant, usize)>,
    requests: requests::Requests,
    request_focus: bool,
    harness_commands: BTreeMap<u32, Vec<HarnessCommand>>,
}

struct LiveBlock {
    from: u32,
    traces: Vec<LiveTrace>,
    text: String,
}

struct LiveTrace {
    // Present until this tool's completion arrives.
    running: Option<String>,
    line: ToolLine,
}

impl LiveBlock {
    fn render(
        &self,
        room: &Room,
        settings: &Settings,
        width: u16,
        theme: &Arc<Theme>,
        live: bool,
    ) -> (Vec<Line<'static>>, Vec<LinkMark>) {
        let participant = room
            .participants
            .iter()
            .chain(&room.removed)
            .find(|ai| ai.id == self.from);
        let (name, model) =
            participant.map_or(("?", "?"), |ai| (ai.name.as_str(), ai.model.as_str()));
        render_ai(
            AiBlock {
                from: self.from,
                name,
                forward_to: &[],
                model,
                body: if live { &self.text } else { "" },
                traces: self
                    .traces
                    .iter()
                    .filter(|trace| settings.tools.shows(&trace.line.kind))
                    .map(|trace| (&trace.line, trace.running.is_some())),
                live,
            },
            settings.style,
            width,
            theme,
        )
    }
}

pub(super) enum ModelList {
    Loading,
    Ready(Vec<String>),
    Failed(String),
}

impl ModelList {
    fn names(&self) -> &[String] {
        match self {
            Self::Ready(names) => names,
            _ => &[],
        }
    }

    fn notice(&self) -> Option<&str> {
        match self {
            Self::Loading => Some("불러오는 중…"),
            Self::Failed(error) => Some(error),
            Self::Ready(_) => None,
        }
    }
}

struct ModelCache {
    backend: Arc<CliBackend>,
    updates: mpsc::Sender<(Company, ModelList)>,
    lists: Vec<(Company, ModelList)>,
}

impl ModelCache {
    fn request(&mut self, company: Company) -> &ModelList {
        if let Some(index) = self.lists.iter().position(|(key, _)| *key == company) {
            return &self.lists[index].1;
        }
        let backend = self.backend.clone();
        let updates = self.updates.clone();
        tokio::spawn(async move {
            let list = match backend.models(company).await {
                Ok(models) => ModelList::Ready(models),
                Err(error) => {
                    ModelList::Failed(format!("모델 목록을 불러오지 못했습니다: {error}"))
                }
            };
            let _ = updates.send((company, list)).await;
        });
        self.lists.push((company, ModelList::Loading));
        &self.lists.last().expect("requested model list").1
    }

    fn retry_failed(&mut self) {
        self.lists
            .retain(|(_, list)| !matches!(list, ModelList::Failed(_)));
    }

    fn set(&mut self, company: Company, list: ModelList) {
        if let Some((_, entry)) = self.lists.iter_mut().find(|(key, _)| *key == company) {
            *entry = list;
        }
    }
}

#[derive(Default)]
struct Completion {
    choices: Vec<palette::Candidate>,
    notice: Option<String>,
    selection: ListState,
    dismissed: bool,
    harness: bool,
}

impl Completion {
    fn open(&self) -> bool {
        !self.choices.is_empty() || self.notice.is_some()
    }

    fn refresh(
        &mut self,
        input: &InputLine,
        participants: &[Participant],
        models: &mut ModelCache,
        commands: &BTreeMap<u32, Vec<HarnessCommand>>,
        store: &Store,
    ) {
        let (text, cursor) = input.contents();
        if let Some(menu) = harness_menu::candidates(text, cursor, participants, commands) {
            self.harness = true;
            self.choices = menu.choices;
            self.notice = menu.notice;
        } else {
            self.harness = false;
            let mut available = &[][..];
            if let Some(company) = palette::model_company(text, cursor, participants) {
                let list = models.request(company);
                self.notice = list.notice().map(str::to_owned);
                available = list.names();
            }
            self.choices = palette::candidates(
                text,
                cursor,
                &palette::Context {
                    participants,
                    models: &|_| available,
                    themes: &|| {
                        ["auto".to_owned(), "list".to_owned()]
                            .into_iter()
                            .chain(theme::list(&store.themes_dir()).into_keys())
                            .collect()
                    },
                },
            );
        }
        if !self.choices.is_empty() {
            let index = self
                .selection
                .selected()
                .unwrap_or(0)
                .min(self.choices.len() - 1);
            self.selection.select(Some(index));
        }
    }

    pub(super) fn draw(&mut self, frame: &mut Frame<'_>, area: Rect, theme: &Theme) {
        if let Some(notice) = &self.notice {
            frame.render_widget(
                Paragraph::new(notice.as_str()),
                Rect::new(area.x, area.bottom() - 1, area.width, 1),
            );
        } else if !self.choices.is_empty() {
            let rows = self.choices.len().min(usize::from(area.height)) as u16;
            screen::draw_choices(
                frame,
                Rect::new(area.x, area.bottom() - rows, area.width, rows),
                self.choices.iter().map(|candidate| {
                    if candidate.help.is_empty() {
                        Line::raw(candidate.label.clone())
                    } else {
                        Line::from(vec![
                            ratatui::text::Span::raw(format!("{}  ", candidate.label)),
                            ratatui::text::Span::styled(
                                candidate.help.clone(),
                                Theme::dim(theme.trace),
                            ),
                        ])
                    }
                }),
                &mut self.selection,
            );
        }
    }
}

fn clamp_input_point(area: Rect, row: u16, column: u16) -> (usize, usize) {
    if row < area.y {
        return (0, 0);
    }
    if row >= area.bottom() {
        return (usize::from(area.height.saturating_sub(1)), usize::MAX);
    }
    let r = usize::from(row - area.y);
    let c = if column < area.x {
        0
    } else if column >= area.right() {
        usize::MAX
    } else {
        usize::from(column - area.x)
    };
    (r, c)
}

fn move_selection(selection: &mut ListState, len: usize, down: bool) {
    let Some(last) = len.checked_sub(1) else {
        return;
    };
    let index = selection.selected().unwrap_or(0);
    let next = if down {
        (index + 1).min(last)
    } else {
        index.saturating_sub(1)
    };
    selection.select(Some(next));
}

fn session_label(session: &HarnessSession, workdir: Option<&Path>) -> (String, String) {
    let short: String = session.id.chars().take(8).collect();
    let label = format!(
        "{}  {}  {short}",
        display_time(session.updated),
        session.title
    );
    let folder = match (session.cwd.as_deref(), workdir) {
        (Some(cwd), Some(workdir)) if Path::new(cwd) != workdir => {
            let folder = Path::new(cwd)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(cwd);
            format!("({folder})")
        }
        _ => String::new(),
    };
    (label, folder)
}

#[derive(Default)]
struct AddPicker {
    step: Picker,
    selection: ListState,
    sessions: Option<SessionPicker>,
}

impl AddPicker {
    fn model_list<'a>(&self, models: &'a mut ModelCache) -> Option<&'a ModelList> {
        match self.step {
            Picker::Model(company) => Some(models.request(company)),
            _ => None,
        }
    }

    fn draw(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        models: &mut ModelCache,
        room: &Room,
        theme: &Theme,
    ) -> u16 {
        let (options, notice) = if let Some(sessions) = &self.sessions {
            let workdir = std::env::current_dir().ok();
            let options = sessions
                .available(room)
                .into_iter()
                .map(|session| session_label(session, workdir.as_deref()))
                .collect::<Vec<_>>();
            (options, sessions.notice())
        } else {
            let list = self.model_list(models);
            let options = self
                .step
                .options(list.map(ModelList::names).unwrap_or_default())
                .into_iter()
                .map(|label| (label.to_owned(), self.step.description(label).to_owned()))
                .collect();
            (
                options,
                list.and_then(ModelList::notice)
                    .unwrap_or("선택할 수 있는 항목이 없습니다"),
            )
        };
        let panel = screen::bottom_panel(area, options.len().clamp(1, 8));
        let inner = screen::draw_focus_box(
            frame,
            panel,
            theme.info,
            picker_title(&self.step, self.sessions.as_ref(), theme),
        );
        let mut rows = screen::focus_choices(
            &options,
            self.selection.selected().unwrap_or(0),
            inner.width,
            inner.height,
            theme,
        );
        if options.is_empty() {
            let mut line = Line::styled(
                notice.replace(['\r', '\n', '\t'], " "),
                Theme::dim(theme.trace),
            );
            truncate_line(&mut line, usize::from(inner.width));
            rows.push(line);
        }
        frame.render_widget(Paragraph::new(rows), inner);
        panel.height
    }
}

impl Chat {
    pub(super) fn new(
        (room, files): (Arc<Mutex<Room>>, SharedRoomFiles),
        backend: Arc<CliBackend>,
        model_updates: mpsc::Sender<(Company, ModelList)>,
        store: Store,
        settings: Settings,
        detected_theme: DetectedTerminal,
        theme: Arc<Theme>,
    ) -> Self {
        let cwd = std::env::current_dir().unwrap_or_default();
        let (displayed_through, history, harness_commands) = {
            let room = room.lock().expect("room mutex poisoned");
            let mut commands = BTreeMap::new();
            for ai in &room.participants {
                let dir = ai.session_dir.as_deref().unwrap_or(&cwd);
                let cached = store.load_commands(dir, ai.company).unwrap_or_default();
                let merged = crate::cli::merge_commands(ai.company, &cached);
                if !merged.is_empty() {
                    commands.insert(ai.id, merged);
                }
            }
            (
                room.messages.len(),
                if files.lock().expect("room files mutex poisoned").saved() {
                    History::new(store.load_history(&room.name))
                } else {
                    History::default()
                },
                commands,
            )
        };
        Self {
            room,
            files,
            models: ModelCache {
                backend,
                updates: model_updates,
                lists: Vec::new(),
            },
            store,
            settings,
            theme,
            detected_theme,
            displayed_through,
            hidden_through: 0,
            input: InputLine::default(),
            input_area: Rect::default(),
            input_dragging: false,
            history,
            completion: Completion::default(),
            add_picker: None,
            busy: Vec::new(),
            live: Vec::new(),
            tail_dirty: false,
            copy_notice: None,
            requests: requests::Requests::default(),
            request_focus: false,
            harness_commands,
        }
    }

    pub(super) async fn session_result(&mut self) -> Result<Vec<HarnessSession>, CliError> {
        if let Some(sessions) = self
            .add_picker
            .as_mut()
            .and_then(|picker| picker.sessions.as_mut())
            && let Some(task) = &mut sessions.task
        {
            return task
                .await
                .map_err(|error| CliError::Failed(error.to_string()))?;
        }
        std::future::pending().await
    }

    pub(super) fn update_sessions(&mut self, result: Result<Vec<HarnessSession>, CliError>) {
        if let Some(sessions) = self
            .add_picker
            .as_mut()
            .and_then(|picker| picker.sessions.as_mut())
        {
            sessions.task = None;
            sessions.result =
                result.map_err(|error| format!("세션 목록을 불러오지 못했습니다: {error}"));
        }
    }

    pub(super) fn update_models(&mut self, company: Company, list: ModelList) {
        self.models.set(company, list);
    }

    pub(super) fn draw(&mut self, screen: &mut Screen) -> Result<()> {
        self.refresh_tail(&mut screen.history, screen.history_width);
        screen.welcome = screen::Welcome::of(&self.room.lock().expect("room mutex poisoned"));
        screen.draw(|frame| {
            let room = self.room.lock().expect("room mutex poisoned");
            let area = frame.area();
            let bottom = area.bottom();
            if self.card_open() {
                let height = self.requests.draw(frame, area, &room, &self.theme);
                return Rect {
                    height: area.height.saturating_sub(height + 1),
                    ..area
                };
            }
            self.completion.choices.clear();
            self.completion.notice = None;
            self.input_area = Rect::default();
            if let Some(picker) = &self.add_picker {
                let height = picker.draw(frame, area, &mut self.models, &room, &self.theme);
                let mut footer = Line::styled(
                    picker_hint(!matches!(picker.step, Picker::Company)),
                    Theme::dim(self.theme.status),
                );
                if let Some(badge) = self.request_badge(&room) {
                    let room_for_hint = usize::from(area.width).saturating_sub(badge.width() + 3);
                    truncate_line(&mut footer, room_for_hint);
                    if footer.width() > 0 {
                        footer.push_span(" · ");
                    }
                    footer.push_span(badge);
                }
                screen::draw_footer(frame, area, footer);
                return Rect {
                    height: area.height.saturating_sub(height + 1),
                    ..area
                };
            }
            let input_height =
                screen::input_box_height(&self.input).min(screen::focus_height(area.height));
            let input_top = bottom.saturating_sub(1 + input_height);
            let available_rows = input_top.saturating_sub(area.y);
            let menu_capacity = available_rows.min(8);
            let mut menu_rows = 0;
            if menu_capacity > 0 && area.width > 0 && !self.completion.dismissed {
                let menu_area = |rows| Rect::new(area.x, input_top - rows, area.width, rows);
                self.completion.refresh(
                    &self.input,
                    &room.participants,
                    &mut self.models,
                    &self.harness_commands,
                    &self.store,
                );
                menu_rows = (self.completion.choices.len()
                    + usize::from(self.completion.notice.is_some()))
                .min(usize::from(menu_capacity)) as u16;
                self.completion
                    .draw(frame, menu_area(menu_rows), &self.theme);
            }
            screen::draw_footer(frame, area, self.input_status(&room, area.width));
            if input_height >= 3 {
                let input_area = screen::draw_input_box(
                    frame,
                    Rect::new(area.x, input_top, area.width, input_height),
                    &self.theme,
                    self.copy_notice_title(),
                );
                self.input_area = screen::draw_input(
                    frame,
                    input_area,
                    "> ",
                    &mut self.input,
                    self.theme.selection,
                );
            }
            Rect::new(area.x, area.y, area.width, available_rows - menu_rows)
        })
    }

    pub(super) fn mouse(&mut self, screen: &mut Screen, mouse: MouseEvent) -> Option<String> {
        let area = self.input_area;
        let has_input =
            area.width > 0 && area.height > 0 && !self.card_open() && self.add_picker.is_none();
        let in_input = has_input && area.contains((mouse.column, mouse.row).into());
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) if in_input => {
                self.input_dragging = true;
                self.input.set_cursor_at(
                    usize::from(mouse.row - area.y),
                    usize::from(mouse.column - area.x),
                    false,
                );
                return None;
            }
            MouseEventKind::Drag(MouseButton::Left) if self.input_dragging && has_input => {
                let (row, col) = clamp_input_point(area, mouse.row, mouse.column);
                self.input.set_cursor_at(row, col, true);
                return None;
            }
            MouseEventKind::Up(MouseButton::Left) if self.input_dragging => {
                self.input_dragging = false;
                if has_input {
                    let (row, col) = clamp_input_point(area, mouse.row, mouse.column);
                    self.input.set_cursor_at(row, col, true);
                    if let Some(text) = self.input.selected_text().map(str::to_owned) {
                        return Some(text);
                    }
                    self.input.clear_selection();
                }
                return None;
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.input_dragging = false;
                self.input.clear_selection();
            }
            _ => {}
        }
        screen.mouse(mouse)
    }

    pub(super) fn copy_selection(&mut self, screen: &mut Screen, text: &str) -> Result<()> {
        screen.write(&osc52(text))?;
        self.copy_notice = Some((
            Instant::now() + std::time::Duration::from_secs(2),
            text.chars().count(),
        ));
        Ok(())
    }

    pub(super) fn copy_deadline(&self) -> Option<Instant> {
        self.copy_notice.map(|(until, _)| until)
    }

    pub(super) fn expire_copy_notice(&mut self) {
        self.copy_notice = None;
    }

    fn copy_notice_title(&self) -> Line<'static> {
        if self.card_open() || self.add_picker.is_some() {
            return Line::default();
        }
        self.copy_notice
            .map(|(_, count)| Line::raw(format!("복사함 ({count}자)")))
            .unwrap_or_default()
    }

    fn live_mut(&mut self, from: u32) -> Option<&mut LiveBlock> {
        let block = self.live.iter_mut().find(|block| block.from == from)?;
        self.tail_dirty = true;
        Some(block)
    }

    fn remove_live(&mut self, from: u32) -> Option<LiveBlock> {
        let index = self.live.iter().position(|block| block.from == from)?;
        self.tail_dirty = true;
        Some(self.live.remove(index))
    }

    fn refresh_tail(&mut self, history: &mut scroll::History, width: u16) {
        if !std::mem::take(&mut self.tail_dirty) {
            return;
        }
        let room = self.room.lock().expect("room mutex poisoned");
        let mut lines = Vec::new();
        let mut links = Vec::new();
        for block in &self.live {
            let (rows, mut marks) = block.render(&room, &self.settings, width, &self.theme, true);
            for mark in &mut marks {
                mark.line += lines.len();
            }
            lines.extend(rows);
            links.extend(marks);
        }
        history.replace_tail(lines, links);
    }

    fn history_event(
        &mut self,
        history: &mut scroll::History,
        width: u16,
        event: Event,
    ) -> Result<Option<Event>> {
        match event {
            Event::TurnStart { from } => {
                self.live.push(LiveBlock {
                    from,
                    traces: Vec::new(),
                    text: String::new(),
                });
                self.tail_dirty = true;
            }
            Event::Text { from, text } => {
                if let Some(block) = self.live_mut(from) {
                    block.text.push_str(&text);
                }
            }
            Event::ToolStarted { from, id, label } => {
                if let Some(block) = self.live_mut(from) {
                    block.text.clear();
                    block.traces.push(LiveTrace {
                        running: Some(id),
                        line: ToolLine {
                            kind: ToolKind::Tool,
                            text: label,
                            result: None,
                        },
                    });
                }
            }
            Event::ToolLine { from, tool, line } => {
                if let Some(block) = self.live_mut(from) {
                    if line.kind == ToolKind::Commentary {
                        block.text.clear();
                    }
                    let running = tool.as_ref().and_then(|id| {
                        block
                            .traces
                            .iter_mut()
                            .find(|trace| trace.running.as_ref() == Some(id))
                    });
                    let trace = LiveTrace {
                        running: None,
                        line,
                    };
                    if let Some(running) = running {
                        *running = trace;
                    } else {
                        block.traces.push(trace);
                    }
                }
            }
            Event::Message(no) => {
                let (from, lines, links, anchor) = {
                    let room = self.room.lock().expect("room mutex poisoned");
                    let message = room
                        .messages
                        .get(no - 1)
                        .context("표시할 메시지를 찾을 수 없습니다")?;
                    let (lines, links) = render_message_links(
                        &room,
                        message,
                        self.settings.style,
                        width,
                        self.settings.tools,
                        &self.theme,
                    );
                    let anchor = user_anchor(&room, message);
                    let from = match message.kind {
                        MessageKind::Ai { from, .. } => Some(from),
                        _ => None,
                    };
                    (from, lines, links, anchor)
                };
                if let Some(from) = from {
                    self.remove_live(from);
                }
                history.append_anchored(lines, links, anchor);
                self.displayed_through = no;
            }
            Event::TurnEnd { from } => {
                if let Some(block) = self.remove_live(from)
                    && !block.traces.is_empty()
                {
                    let room = self.room.lock().expect("room mutex poisoned");
                    let (lines, links) =
                        block.render(&room, &self.settings, width, &self.theme, false);
                    history.append(lines, links);
                }
            }
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    pub(super) fn accepts_clipboard_image(&self) -> bool {
        self.add_picker.is_none() && !self.card_open()
    }

    pub(super) fn clipboard_image(
        &mut self,
        screen: &mut Screen,
        image: Option<Vec<u8>>,
    ) -> Result<()> {
        let Some(image) = image else {
            return self.system(screen, "클립보드 이미지를 읽을 수 없습니다 (터미널이 OSC 5522를 지원하지 않거나 클립보드에 그림이 없음)".into());
        };
        if let Err(error) = self.insert_clipboard_image(&image) {
            self.system(screen, format!("클립보드 이미지 저장 실패: {error}"))?;
        }
        Ok(())
    }

    fn insert_clipboard_image(&mut self, image: &[u8]) -> Result<()> {
        let mut room = self.room.lock().expect("room mutex poisoned");
        let mut files = self.files.lock().expect("room files mutex poisoned");
        let number = paste::reserve(&self.store, &mut room, 1, files.saved())?;
        let directory = files.attachments_dir(&self.store, &room.name)?;
        let path = paste::image_destination(&directory, number, "png")?;
        std::fs::write(&path, image)?;
        self.input.insert_attachment(number, path);
        self.completion.dismissed = false;
        self.completion.selection.select(None);
        Ok(())
    }

    pub(super) fn paste(&mut self, screen: &mut Screen, text: String) -> Result<()> {
        if let Err(error) = self.insert_paste(text) {
            self.system(screen, format!("붙여넣기 실패: {error}"))?;
        }
        Ok(())
    }

    fn insert_paste(&mut self, text: String) -> Result<()> {
        if self.card_open() {
            self.requests.paste(&text);
            return Ok(());
        }
        if self.add_picker.is_some() {
            return Ok(());
        }
        self.completion.dismissed = false;
        self.completion.selection.select(None);
        let lines = text.bytes().filter(|&byte| byte == b'\n').count() + 1;
        if let Some(paths) = paste::paths(&text) {
            let mut room = self.room.lock().expect("room mutex poisoned");
            let mut files = self.files.lock().expect("room files mutex poisoned");
            let first = paste::reserve(&self.store, &mut room, paths.len(), files.saved())?;
            let mut attachments = Vec::with_capacity(paths.len());
            for (offset, path) in paths.into_iter().enumerate() {
                let number = first + offset as u64;
                let path = if crate::cli::image_mime(&path).is_some() {
                    let extension = path
                        .extension()
                        .and_then(|value| value.to_str())
                        .unwrap_or("png");
                    let directory = files.attachments_dir(&self.store, &room.name)?;
                    let copy = paste::image_destination(&directory, number, extension)?;
                    std::fs::copy(&path, &copy)
                        .with_context(|| format!("{} 복사 실패", path.display()))?;
                    copy
                } else {
                    path
                };
                attachments.push((number, path));
            }
            for (index, (number, path)) in attachments.into_iter().enumerate() {
                if index > 0 {
                    self.input.insert(' ');
                }
                self.input.insert_attachment(number, path);
            }
        } else if lines >= 3 || text.chars().count() >= 800 {
            let mut room = self.room.lock().expect("room mutex poisoned");
            let saved = self
                .files
                .lock()
                .expect("room files mutex poisoned")
                .saved();
            let number = paste::reserve(&self.store, &mut room, 1, saved)?;
            self.input.insert_collapsed(number, text, lines);
        } else {
            self.input.insert_text(&text);
        }
        Ok(())
    }

    pub(super) fn key(&mut self, screen: &mut Screen, key: KeyEvent) -> Result<Option<Cmd>> {
        match self.key_action(key) {
            Some(KeyAction::Engine(command)) => Ok(Some(command)),
            Some(KeyAction::Submit(line, attachments)) => self.submit(screen, line, attachments),
            Some(KeyAction::SubmitPaste { line, command }) => {
                self.record_history(screen, &line, true)?;
                Ok(Some(command))
            }
            None => Ok(None),
        }
    }

    fn request_badge(&self, room: &Room) -> Option<Span<'static>> {
        let waiting = self.requests.waiting();
        let from = *waiting.first()?;
        let text = if waiting.iter().all(|&id| id == from) {
            format!(
                "! {} 요청 대기 (Tab으로 이동)",
                room.name_of(from).unwrap_or("?")
            )
        } else {
            format!("! 요청 {}개 대기 (Tab으로 이동)", waiting.len())
        };
        Some(Span::styled(text, self.theme.warning))
    }

    fn input_status(&self, room: &Room, width: u16) -> Line<'static> {
        let badge = self.request_badge(room);
        let remaining = badge.as_ref().map_or(width, |badge| {
            usize::from(width).saturating_sub(badge.width() + 1) as u16
        });
        let mut status = status_line(
            room,
            remaining,
            &self.busy,
            &self.requests.waiting(),
            &self.theme,
        );
        if let Some(badge) = badge {
            status.spans.insert(0, Span::raw(" "));
            status.spans.insert(0, badge);
        }
        status
    }

    fn alternate_focus(&self) -> bool {
        self.add_picker.is_some() || self.input.has_draft()
    }

    fn card_open(&self) -> bool {
        self.requests.open() && (self.request_focus || !self.alternate_focus())
    }

    fn update_requests(&mut self, queue: Vec<crate::engine::PendingView>) {
        self.requests.update(queue);
        self.request_focus &= self.requests.open();
    }

    pub(super) fn scroll_card(&mut self, key: KeyEvent) -> bool {
        self.card_open() && self.requests.scroll_key(key)
    }

    fn key_action(&mut self, key: KeyEvent) -> Option<KeyAction> {
        let on_card = self.card_open();
        let backwards = key.code == KeyCode::BackTab
            || (key.code == KeyCode::Tab && key.modifiers.contains(KeyModifiers::SHIFT));
        if matches!(key.code, KeyCode::Tab | KeyCode::BackTab)
            && key.kind == KeyEventKind::Press
            && self.requests.open()
            // Only a visible completion menu keeps Tab; Shift+Tab is never a completion key.
            && (on_card
                || backwards
                || self.completion.choices.is_empty()
                || self.completion.dismissed
                || self.add_picker.is_some())
        {
            self.request_focus = self
                .requests
                .cycle(backwards, on_card, self.alternate_focus());
            return None;
        }
        if on_card {
            let command = self.requests.key(key);
            if command.is_some() {
                self.request_focus = false;
            }
            return command.map(KeyAction::Engine);
        }
        if self.add_picker.is_some() {
            return self.pick(key).map(KeyAction::Engine);
        }
        let command = match key.code {
            KeyCode::Enter
                if key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
            {
                self.input.insert('\n');
                return None;
            }
            KeyCode::Char('j' | 'J') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.input.insert('\n');
                return None;
            }
            KeyCode::Esc if key.kind == KeyEventKind::Press && self.completion.open() => {
                self.completion.dismissed = true;
                self.models.retry_failed();
                None
            }
            KeyCode::Esc
                if key.kind == KeyEventKind::Press && !self.input.contents().0.is_empty() =>
            {
                self.input.take();
                self.history.stop_browsing();
                self.completion = Completion::default();
                None
            }
            KeyCode::Esc if key.kind == KeyEventKind::Press => Some(Cmd::Cancel),
            KeyCode::Up | KeyCode::Down if self.completion.open() => {
                move_selection(
                    &mut self.completion.selection,
                    self.completion.choices.len(),
                    key.code == KeyCode::Down,
                );
                None
            }
            KeyCode::Tab | KeyCode::Enter
                if key.kind == KeyEventKind::Press
                    && !self.completion.choices.is_empty()
                    && (key.code == KeyCode::Tab || !self.completion.harness) =>
            {
                if let Some(candidate) = self
                    .completion
                    .selection
                    .selected()
                    .and_then(|index| self.completion.choices.get(index))
                {
                    let (input, cursor) = self.input.contents();
                    self.input
                        .complete(palette::token_range(input, cursor), &candidate.insert);
                    self.completion.selection.select(None);
                }
                None
            }
            KeyCode::Up | KeyCode::Down => {
                self.history
                    .navigate(&mut self.input, key.code == KeyCode::Down);
                None
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                self.completion = Completion::default();
                let first_paste = self.input.first_collapsed_paste();
                let visible = self.input.contents().0;
                // Parse the visible tokens before expansion so pasted content cannot become
                // a slash command or an address tag.
                let parsed = parse_input(visible);
                let visible_len = visible.len();
                let (line, attachments) = self.input.take_submission();
                if let Input::Message { mut tags, text } = parsed {
                    let mut body_start = visible_len - text.len();
                    if let Some(start) = first_paste
                        && start < body_start
                    {
                        // A collapsed token can meet an address prefix with no space.
                        tags.clear();
                        body_start = 0;
                    }
                    if !tags.is_empty() {
                        let prefill = tags
                            .iter()
                            .map(|tag| format!("@{tag} "))
                            .collect::<String>();
                        self.input.prefill(prefill);
                    }
                    if first_paste.is_some() {
                        let text = line[body_start..].to_owned();
                        return Some(KeyAction::SubmitPaste {
                            line,
                            command: Cmd::UserChat {
                                tags,
                                text,
                                attachments,
                            },
                        });
                    }
                }
                return Some(KeyAction::Submit(line, attachments));
            }
            _ => {
                if matches!(key.code, KeyCode::Char(ch) if !ch.is_control())
                    && !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                {
                    self.completion.dismissed = false;
                }
                if matches!(
                    key.code,
                    KeyCode::Char(_)
                        | KeyCode::Backspace
                        | KeyCode::Delete
                        | KeyCode::Left
                        | KeyCode::Right
                        | KeyCode::Home
                        | KeyCode::End
                ) {
                    self.completion.selection.select(None);
                }
                edit(&mut self.input, key);
                None
            }
        };
        command.map(KeyAction::Engine)
    }

    fn pick(&mut self, key: KeyEvent) -> Option<Cmd> {
        let picker = self.add_picker.as_mut()?;
        if let Some(sessions) = &picker.sessions {
            if matches!(key.code, KeyCode::Left | KeyCode::Backspace | KeyCode::Esc)
                && key.kind == KeyEventKind::Press
            {
                if matches!(picker.step, Picker::Source(_)) {
                    picker.sessions = None;
                    picker.selection = ListState::default();
                } else if key.code == KeyCode::Esc {
                    self.add_picker = None;
                }
                return None;
            }
            let room = self.room.lock().expect("room mutex poisoned");
            let available = sessions.available(&room);
            match key.code {
                KeyCode::Up | KeyCode::Down => move_selection(
                    &mut picker.selection,
                    available.len(),
                    key.code == KeyCode::Down,
                ),
                KeyCode::Enter | KeyCode::Right if key.kind == KeyEventKind::Press => {
                    let index = picker.selection.selected().unwrap_or(0);
                    let session = (*available.get(index)?).clone();
                    let company = sessions.company;
                    let target = sessions.target;
                    self.add_picker = None;
                    return Some(Cmd::ImportSession {
                        company,
                        session,
                        target,
                    });
                }
                _ => {}
            }
            return None;
        }
        match key.code {
            KeyCode::Left | KeyCode::Backspace | KeyCode::Esc
                if key.kind == KeyEventKind::Press =>
            {
                if picker.step.back() {
                    picker.selection.select(None);
                } else if key.code == KeyCode::Esc {
                    self.add_picker = None;
                }
            }
            KeyCode::Up | KeyCode::Down => {
                let models = picker
                    .model_list(&mut self.models)
                    .map(ModelList::names)
                    .unwrap_or_default();
                move_selection(
                    &mut picker.selection,
                    picker.step.options(models).len(),
                    key.code == KeyCode::Down,
                );
            }
            KeyCode::Enter | KeyCode::Right if key.kind == KeyEventKind::Press => {
                let models = picker
                    .model_list(&mut self.models)
                    .map(ModelList::names)
                    .unwrap_or_default();
                let index = picker.selection.selected().unwrap_or(0);
                if let Picker::Source(company) = picker.step
                    && index == 1
                {
                    picker.sessions = Some(SessionPicker::load(company, None));
                    picker.selection = ListState::default();
                } else if let Some(command) = picker.step.select(index, models) {
                    self.add_picker = None;
                    return Some(Cmd::UserInput(command, Vec::new()));
                }
                picker.selection.select(None);
            }
            _ => {}
        }
        None
    }

    fn submit(
        &mut self,
        screen: &mut Screen,
        line: String,
        attachments: Vec<PathBuf>,
    ) -> Result<Option<Cmd>> {
        self.record_history(screen, &line, false)?;
        let mut words = line.split_whitespace();
        match words.next() {
            None => return Ok(None),
            Some("/style") => {}
            Some("/tools") => {
                self.submit_tools(screen, words.next(), words.next())?;
                return Ok(None);
            }
            Some("/theme") => {
                self.submit_theme(screen, words.next(), words.next())?;
                return Ok(None);
            }
            Some("/add") if words.next().is_none() => {
                self.models.retry_failed();
                self.request_focus = false;
                self.add_picker = Some(AddPicker::default());
                return Ok(None);
            }
            Some(_) => return Ok(Some(Cmd::UserInput(line, attachments))),
        }

        let style = words.next().and_then(|word| word.parse::<Style>().ok());
        match (style, words.next()) {
            (Some(style), None) => match self.store.save_style(&self.settings, style) {
                Ok(settings) => {
                    self.settings = settings;
                    self.redraw(screen)?;
                }
                Err(error) => self.system(screen, format!("모양 저장 실패: {error}"))?,
            },
            _ => self.system(screen, "사용법: /style box|plain".into())?,
        }
        Ok(None)
    }

    fn record_history(&mut self, screen: &mut Screen, line: &str, exact: bool) -> Result<()> {
        let entries = if exact {
            self.history.record_exact(line)
        } else {
            self.history.record(line)
        };
        if let Some(entries) = entries {
            let result = {
                let room = self.room.lock().expect("room mutex poisoned");
                self.files
                    .lock()
                    .expect("room files mutex poisoned")
                    .record_history(&self.store, &room.name, entries)
            };
            if let Err(error) = result {
                self.system(screen, format!("입력 기록 저장 실패: {error}"))?;
            }
        }
        Ok(())
    }

    fn submit_theme(
        &mut self,
        screen: &mut Screen,
        argument: Option<&str>,
        extra: Option<&str>,
    ) -> Result<()> {
        if extra.is_some() {
            return self.system(screen, "사용법: /theme [list|auto|<이름>]".into());
        }
        if let Some(name) = argument.filter(|name| *name != "list") {
            match self.apply_theme(name) {
                Ok(true) => {
                    screen.theme = self.theme.clone();
                    self.redraw(screen)?;
                    self.system(screen, format!("테마: {name}"))
                }
                Ok(false) => self.system(screen, format!("없는 테마: {name}")),
                Err(error) => self.system(screen, format!("{name}: 읽기 또는 저장 실패 {error}")),
            }
        } else {
            let current = if self.settings.theme == "auto" {
                format!("auto ({})", self.detected_theme.base.name())
            } else {
                self.settings.theme.clone()
            };
            self.system(screen, format!("테마: {current}"))?;
            for (name, result) in theme::list(&self.store.themes_dir()) {
                let line = result
                    .err()
                    .map_or(name.clone(), |error| format!("{name}: 읽기 실패 {error}"));
                self.system(screen, line)?;
            }
            Ok(())
        }
    }

    fn apply_theme(&mut self, name: &str) -> Result<bool> {
        let selected = theme::selected_name(name, self.detected_theme.base);
        let Some(theme) = theme::load(&self.store.themes_dir(), selected)? else {
            return Ok(false);
        };
        let settings = Settings {
            theme: name.to_owned(),
            ..self.settings.clone()
        };
        self.store.save_settings(&settings)?;
        self.settings = settings;
        self.theme = theme.with_terminal_background(self.detected_theme).into();
        Ok(true)
    }

    fn submit_tools(
        &mut self,
        screen: &mut Screen,
        argument: Option<&str>,
        extra: Option<&str>,
    ) -> Result<()> {
        let (tools, label) = match (argument, extra) {
            (Some("off"), None) => (Tools::Off, "끔"),
            (Some("on"), None) => (Tools::On, "켬"),
            (Some("all"), None) => (Tools::All, "전부"),
            _ => return self.system(screen, "사용법: /tools off|on|all".into()),
        };
        if let Err(error) = self.save_tools(tools) {
            return self.system(screen, format!("도구 표시 저장 실패: {error}"));
        }
        self.redraw(screen)?;
        self.system(screen, format!("도구 표시: {label}"))
    }

    fn save_tools(&mut self, tools: Tools) -> Result<()> {
        let settings = Settings {
            tools,
            ..self.settings.clone()
        };
        self.store.save_settings(&settings)?;
        self.settings = settings;
        Ok(())
    }

    pub(super) fn redraw(&mut self, screen: &mut Screen) -> Result<()> {
        let room = self.room.lock().expect("room mutex poisoned").clone();
        self.tail_dirty = true;
        // The engine may already have stored messages whose events are still queued.
        screen.history(
            &room,
            self.settings.style,
            self.settings.tools,
            self.hidden_through,
            self.displayed_through,
        );
        Ok(())
    }

    pub(super) fn system(&self, screen: &mut Screen, body: String) -> Result<()> {
        let message = Message {
            kind: MessageKind::System,
            body,
            tools: Vec::new(),
            attachments: Vec::new(),
        };
        let (lines, links) = {
            let room = self.room.lock().expect("room mutex poisoned");
            screen.render(&room, &message, self.settings.style, Tools::Off)
        };
        screen.insert(lines, links);
        Ok(())
    }

    pub(super) fn event(&mut self, screen: &mut Screen, event: Event) -> Result<()> {
        let Some(event) = self.history_event(&mut screen.history, screen.history_width, event)?
        else {
            return Ok(());
        };
        match event {
            Event::System(body) => {
                if !body.starts_with("방 저장 실패:") {
                    let room = self.room.lock().expect("room mutex poisoned");
                    if room
                        .messages
                        .get(self.displayed_through)
                        .is_some_and(|message| {
                            message.kind == MessageKind::System && message.body == body
                        })
                    {
                        self.displayed_through += 1;
                    }
                }
                self.system(screen, body)?;
            }
            Event::Busy(ids) => self.busy = ids,
            Event::Requests(queue) => self.update_requests(queue),
            Event::Commands { from, list } => {
                self.harness_commands.insert(from, list);
            }
            Event::Copy(text) => {
                screen.write(&osc52(&text))?;
                self.system(screen, format!("{}자 복사함", text.chars().count()))?;
            }
            Event::ChooseSession { company, target } => {
                self.request_focus = false;
                self.add_picker = Some(AddPicker {
                    sessions: Some(SessionPicker::load(company, target)),
                    ..AddPicker::default()
                });
            }
            Event::Redraw => self.redraw(screen)?,
            Event::Attach { .. } | Event::RoomList | Event::RoomSaved => {}
            Event::ClearScreen => {
                self.hidden_through = self.displayed_through;
                screen.clear_history();
            }
            Event::TurnStart { .. }
            | Event::TurnEnd { .. }
            | Event::Text { .. }
            | Event::ToolStarted { .. }
            | Event::ToolLine { .. }
            | Event::Message(_) => unreachable!("handled by history_event"),
        }
        Ok(())
    }
}

fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", STANDARD.encode(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cli::{QuestionAnswer, RequestAnswer},
        engine::{PendingView, PendingViewBody},
    };
    use std::path::PathBuf;

    fn chat(room: Room, store: Store) -> Chat {
        let (updates, _) = mpsc::channel(1);
        Chat {
            room: Arc::new(Mutex::new(room)),
            files: crate::store::RoomFiles::shared(true),
            models: ModelCache {
                backend: Arc::new(CliBackend::default()),
                updates,
                lists: Vec::new(),
            },
            settings: Settings::default(),
            store,
            theme: Arc::default(),
            detected_theme: DetectedTerminal::from_base(theme::Base::Dark),
            displayed_through: 0,
            hidden_through: 0,
            input: InputLine::default(),
            input_area: Rect::default(),
            input_dragging: false,
            history: History::default(),
            completion: Completion::default(),
            add_picker: None,
            busy: Vec::new(),
            live: Vec::new(),
            tail_dirty: false,
            copy_notice: None,
            requests: requests::Requests::default(),
            request_focus: false,
            harness_commands: BTreeMap::new(),
        }
    }

    #[test]
    fn session_label_shows_other_folder() {
        let mut session = HarnessSession {
            id: "123456789".into(),
            cwd: Some("/tmp/other".into()),
            updated: 1_797_406_631,
            title: "세션 제목".into(),
            model: None,
            effort: None,
        };
        assert_eq!(
            session_label(&session, Some(Path::new("/tmp/current"))),
            (
                "2026-12-16 07:37Z  세션 제목  12345678".into(),
                "(other)".into()
            )
        );
        assert_eq!(
            session_label(&session, Some(Path::new("/tmp/other"))),
            (
                "2026-12-16 07:37Z  세션 제목  12345678".into(),
                String::new()
            )
        );
        session.cwd = None;
        assert_eq!(
            session_label(&session, Some(Path::new("/tmp/current"))),
            (
                "2026-12-16 07:37Z  세션 제목  12345678".into(),
                String::new()
            )
        );
    }

    #[test]
    fn paste_text_goes_to_input() {
        let test = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("paste"), test.store());
        chat.input.insert('!');
        chat.input.home();
        chat.insert_paste("첫 줄\n둘째 줄".into()).unwrap();
        assert_eq!(chat.input.contents().0, "첫 줄\n둘째 줄!");
    }

    #[test]
    fn paste_paths_become_attachments() {
        let test = crate::store::tests::TestStore::new();
        let store = test.store();
        let file = store.room_dir("paste").unwrap();
        std::fs::create_dir_all(&file).unwrap();
        let image = file.join("drop.PNG");
        let plain = file.join("drop.txt");
        std::fs::write(&plain, b"hi").unwrap();
        std::fs::write(&image, b"image").unwrap();
        let mut chat = chat(Room::new("paste"), store.clone());
        chat.insert_paste(format!("{}\n{}", image.display(), plain.display()))
            .unwrap();
        let Some(KeyAction::Submit(text, paths)) =
            chat.key_action(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
        else {
            panic!("Enter should submit the attachments");
        };
        assert_eq!(text, "[image #1] [file #2]");
        assert_eq!(paths[1], plain);
        assert!(paths[0].starts_with(file.join("attachments")));
        assert_eq!(std::fs::read(&paths[0]).unwrap(), b"image");
        assert_eq!(store.load("paste").unwrap().unwrap().last_input_token, 2);
    }

    #[test]
    fn draft_paste_stages_clipboard_and_file_images() {
        let test = crate::store::tests::TestStore::new();
        let store = test.store();
        let directory = store.room_dir("paste").unwrap();
        let saved_image = store.room_dir("source").unwrap();
        std::fs::create_dir_all(&saved_image).unwrap();
        let source = saved_image.join("source.png");
        std::fs::write(&source, b"file image").unwrap();
        let mut chat = chat(Room::new("paste"), store);
        chat.files = crate::store::RoomFiles::shared(false);
        chat.insert_clipboard_image(b"clipboard image").unwrap();
        chat.insert_paste(source.to_str().unwrap().into()).unwrap();
        assert!(!directory.exists());
        let (_, attachments) = chat.input.take_submission();
        assert_eq!(attachments.len(), 2);
        assert_eq!(std::fs::read(&attachments[0]).unwrap(), b"clipboard image");
        assert_eq!(std::fs::read(&attachments[1]).unwrap(), b"file image");
        assert_eq!(attachments[0].parent(), attachments[1].parent());
        drop(chat);
        assert!(!attachments[0].parent().unwrap().exists());
    }

    #[test]
    fn paste_quoted_and_escaped_paths() {
        let test = crate::store::tests::TestStore::new();
        let store = test.store();
        let dir = store.room_dir("paste").unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let spaced = dir.join("with spaces.txt");
        std::fs::write(&spaced, "").unwrap();
        let path = spaced.to_str().unwrap();
        let escaped = path.replace(' ', "\\ ");
        let uri = path.replace(' ', "%20");
        let text = format!("'{path}' \"{path}\" {escaped} file://{uri}");
        let mut chat = chat(Room::new("paste"), store);
        chat.insert_paste(text).unwrap();
        assert_eq!(chat.input.take_submission().1, vec![spaced; 4]);
    }

    #[test]
    fn paste_mixed_text_stays_text() {
        let test = crate::store::tests::TestStore::new();
        let store = test.store();
        store.save(&Room::new("paste")).unwrap();
        let text = format!(
            "{}/room.json\nextra words",
            store.room_dir("paste").unwrap().display()
        );
        let mut chat = chat(Room::new("paste"), store);
        chat.insert_paste(text.clone()).unwrap();
        assert_eq!(chat.input.take_submission(), (text, Vec::new()));
    }

    #[test]
    fn long_paste_is_collapsed() {
        let test = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("paste"), test.store());
        chat.insert_paste("a\nb\nc".into()).unwrap();
        chat.insert_paste("가".repeat(800)).unwrap();
        assert_eq!(
            chat.input.contents().0,
            "[붙여넣은 글 #1 +3줄][붙여넣은 글 #2 +1줄]"
        );
    }

    #[test]
    fn short_paste_stays_inline() {
        let test = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("paste"), test.store());
        let short = format!("\t{}\n", "x".repeat(797));
        chat.insert_paste(short.clone()).unwrap();
        assert_eq!(chat.input.contents().0, short);
    }

    #[test]
    fn collapsed_paste_expands_on_send() {
        let test = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("paste"), test.store());
        for text in ["  a\nb\nc\n", "/clear\nb\nc", "@name\nb\nc"] {
            chat.insert_paste(text.into()).unwrap();
            assert!(matches!(
                chat.key_action(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
                Some(KeyAction::SubmitPaste {
                    line,
                    command: Cmd::UserChat { tags, text: body, attachments },
                }) if line == text && body == text && tags.is_empty() && attachments.is_empty()
            ));
        }
    }

    #[test]
    fn collapsed_token_deletes_as_one() {
        let mut input = InputLine::default();
        input.insert('a');
        input.insert_collapsed(1, "a\nb\nc".into(), 3);
        input.insert('b');
        input.left();
        input.backspace();
        assert_eq!(input.take(), "ab");
    }

    #[test]
    fn attachment_token_deletes_as_one() {
        let mut input = InputLine::default();
        input.insert_attachment(1, "one.png".into());
        input.insert_attachment(2, "two.txt".into());
        input.left();
        input.backspace();
        assert_eq!(
            input.take_submission(),
            ("[file #2]".into(), vec!["two.txt".into()])
        );
    }

    #[test]
    fn clipboard_image_is_saved_with_the_next_room_token() {
        let test = crate::store::tests::TestStore::new();
        let store = test.store();
        let mut first = chat(Room::new("paste"), store.clone());
        first.insert_paste("a\nb\nc".into()).unwrap();
        let mut reopened = chat(store.load("paste").unwrap().unwrap(), store);
        reopened
            .insert_clipboard_image(b"\x89PNG\r\n\x1a\n")
            .unwrap();
        let (text, paths) = reopened.input.take_submission();
        assert_eq!(text, "[image #2]");
        assert_eq!(paths.len(), 1);
        let name = paths[0].file_name().unwrap().to_str().unwrap();
        let stamp = name.strip_suffix("-2.png").unwrap();
        let (day, time) = stamp.split_once('-').unwrap();
        assert_eq!((day.len(), time.len()), (8, 6));
        assert!(
            day.bytes()
                .chain(time.bytes())
                .all(|byte| byte.is_ascii_digit())
        );
        assert_eq!(std::fs::read(&paths[0]).unwrap(), b"\x89PNG\r\n\x1a\n");
    }

    fn chat_with_requests() -> Chat {
        chat_with_request_queue(None)
    }

    fn question_request() -> crate::engine::RequestView {
        use crate::cli::{Question, RequestKind, RequestOption};
        use crate::engine::RequestView;

        RequestView {
            kind: RequestKind::Question,
            title: "질문".into(),
            detail: Some("질문의 세부 내용".into()),
            options: Vec::new(),
            questions: vec![Question {
                title: "질문".into(),
                header: None,
                options: ["yes", "no"]
                    .into_iter()
                    .map(|id| RequestOption {
                        id: id.into(),
                        label: id.into(),
                        description: None,
                    })
                    .collect(),
                multi_select: false,
                allow_text: true,
            }],
            deny_text: false,
        }
    }

    fn chat_with_request_queue(forward: Option<PendingView>) -> Chat {
        let mut room = Room::new("방");
        let from = room.add_participant(Company::OpenAI, "gpt-6", "medium").id;
        let mut chat = chat(room, Store::new(PathBuf::new(), std::path::Path::new(".")));
        let request = question_request();
        let mut queue = vec![
            PendingView {
                id: 1,
                from,
                body: PendingViewBody::Harness(request.clone()),
            },
            PendingView {
                id: 2,
                from,
                body: PendingViewBody::Harness(request),
            },
        ];
        queue.extend(forward);
        chat.requests.update(queue);
        chat
    }

    fn request_key(chat: &mut Chat, code: KeyCode) -> Option<Cmd> {
        match chat.key_action(KeyEvent::new(code, KeyModifiers::NONE)) {
            Some(KeyAction::Engine(cmd)) => Some(cmd),
            Some(KeyAction::Submit(..) | KeyAction::SubmitPaste { .. }) => {
                panic!("submitted chat input while choosing a request")
            }
            None => None,
        }
    }

    #[test]
    fn tags_are_prefilled_after_tagged_message() {
        let store = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("방"), store.store());
        let text = "@gpt @claude 질문\n다음 줄";
        chat.input.replace(text.into());
        assert!(matches!(
            chat.key_action(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Some(KeyAction::Submit(sent, _)) if sent == text
        ));
        assert_eq!(chat.input.contents().0, "@gpt @claude ");
    }

    #[test]
    fn no_prefill_after_untagged_or_command() {
        let store = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("방"), store.store());
        for line in [
            "질문",
            "/who",
            "@claude /compact",
            "@gpt //compact",
            "//compact",
        ] {
            chat.input.replace(line.into());
            assert!(matches!(
                chat.key_action(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
                Some(KeyAction::Submit(sent, _)) if sent == line
            ));
            assert_eq!(chat.input.contents().0, "");
        }
    }

    #[test]
    fn resume_without_arguments_submits_on_enter() {
        let store = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("방"), store.store());
        for input in ["/resume", "/resume "] {
            chat.input.replace(input.into());
            chat.completion.refresh(
                &chat.input,
                &[],
                &mut chat.models,
                &chat.harness_commands,
                &chat.store,
            );
            assert!(matches!(
                chat.key_action(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
                Some(KeyAction::Submit(line, _)) if line == input
            ));
        }
    }

    #[test]
    fn export_without_arguments_submits_on_enter() {
        let store = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("방"), store.store());
        for input in ["/export", "/export "] {
            chat.input.replace(input.into());
            chat.completion.refresh(
                &chat.input,
                &[],
                &mut chat.models,
                &chat.harness_commands,
                &chat.store,
            );
            assert!(chat.completion.choices.is_empty());
            assert!(matches!(
                chat.key_action(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
                Some(KeyAction::Submit(line, _)) if line == input
            ));
        }
    }

    #[test]
    fn concise_candidates_and_enter_submits() {
        let store = crate::store::tests::TestStore::new();
        let mut room = Room::new("방");
        room.add_participant(Company::Anthropic, "opus", "");
        let participants = room.participants.clone();
        let mut chat = chat(room, store.store());
        for (input, expected) in [
            ("/concise", &[][..]),
            ("/concise ", &[][..]),
            ("/concise o", &["on", "off"][..]),
            ("/concise @", &["@claude"][..]),
            ("/concise @claude of", &["off"][..]),
        ] {
            chat.input.replace(input.into());
            chat.completion.refresh(
                &chat.input,
                &participants,
                &mut chat.models,
                &chat.harness_commands,
                &chat.store,
            );
            let choices: Vec<_> = chat
                .completion
                .choices
                .iter()
                .map(|choice| choice.insert.as_str())
                .collect();
            assert_eq!(choices, expected);
            if expected.is_empty() {
                assert!(matches!(
                    chat.key_action(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
                    Some(KeyAction::Submit(line, _)) if line == input
                ));
            }
        }
    }

    #[test]
    fn escape_clears_input_before_cancelling() {
        let store = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("방"), store.store());
        chat.input.replace("@claude ".into());
        let escape = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert!(chat.key_action(escape).is_none());
        assert_eq!(chat.input.contents().0, "");
        assert!(matches!(
            chat.key_action(escape),
            Some(KeyAction::Engine(Cmd::Cancel))
        ));
    }

    #[test]
    fn escape_closes_completion_and_retries_failed_models() {
        let store = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("방"), store.store());
        let line = "/model @gpt gpt-6";
        chat.input.replace(line.into());
        chat.models
            .lists
            .push((Company::OpenAI, ModelList::Failed("오류".into())));
        chat.completion.notice = Some("오류".into());
        assert!(chat.completion.open());
        assert!(
            chat.key_action(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
                .is_none()
        );
        assert_eq!(chat.input.contents().0, line);
        assert!(chat.completion.dismissed);
        assert!(chat.models.lists.is_empty());
    }

    #[test]
    fn enter_submits_while_model_list_loading() {
        let store = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("방"), store.store());
        for models in [ModelList::Loading, ModelList::Failed("오류".into())] {
            let line = "/model @gpt gpt-6";
            chat.input.replace(line.into());
            chat.completion.notice = models.notice().map(str::to_owned);
            assert!(chat.completion.open());
            assert!(matches!(
                chat.key_action(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
                Some(KeyAction::Submit(sent, _)) if sent == line
            ));
        }
    }

    #[test]
    fn shift_enter_inserts_newline() {
        let store = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("방"), store.store());
        assert!(
            chat.key_action(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT))
                .is_none()
        );
        assert_eq!(chat.input.contents(), ("\n", 1));
    }

    #[test]
    fn alt_enter_and_ctrl_j_fallback() {
        let store = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("방"), store.store());
        for (key, modifiers) in [
            (KeyCode::Enter, KeyModifiers::ALT),
            (KeyCode::Char('j'), KeyModifiers::CONTROL),
        ] {
            assert!(chat.key_action(KeyEvent::new(key, modifiers)).is_none());
        }
        assert_eq!(chat.input.contents(), ("\n\n", 2));
    }

    #[test]
    fn theme_command_applies_and_saves() {
        let store = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("방"), store.store());
        chat.settings.tools = Tools::All;
        assert!(chat.apply_theme("light").unwrap());
        assert_eq!(*chat.theme, Theme::builtin(theme::Base::Light));
        assert_eq!(store.0.load_settings().theme, "light");
        assert_eq!(store.0.load_settings().tools, Tools::All);
    }

    #[test]
    fn unknown_theme_is_rejected() {
        let store = crate::store::tests::TestStore::new();
        let mut chat = chat(Room::new("방"), store.store());
        assert!(!chat.apply_theme("missing").unwrap());
        assert_eq!(chat.settings.theme, "auto");
    }

    #[test]
    fn draft_keeps_focus_and_shows_badge() {
        let mut chat = chat_with_requests();
        chat.input.replace("초안 ".into());
        assert!(!chat.card_open());
        let room = chat.room.lock().unwrap().clone();
        assert!(
            chat.input_status(&room, 100)
                .to_string()
                .starts_with("! gpt 요청 대기 (Tab으로 이동)")
        );
        assert_eq!(request_key(&mut chat, KeyCode::Char('1')), None);
        assert_eq!(chat.input.contents().0, "초안 1");
        assert_eq!(request_key(&mut chat, KeyCode::Tab), None);
        assert!(chat.card_open());
        assert!(matches!(
            request_key(&mut chat, KeyCode::Char('1')),
            Some(Cmd::Answer { id: 1, .. })
        ));
        assert!(!chat.card_open());
        assert_eq!(chat.input.contents().0, "초안 1");
        assert_eq!(request_key(&mut chat, KeyCode::Esc), None);
        assert!(chat.card_open());
    }

    #[test]
    fn completion_does_not_block_request_focus() {
        let completing = || {
            let mut chat = chat_with_requests();
            chat.input.replace("@g".into());
            chat.completion.choices = vec![palette::Candidate {
                insert: "@gpt ".into(),
                label: "@gpt".into(),
                help: String::new(),
            }];
            assert!(!chat.card_open());
            chat
        };
        let mut chat = completing();
        assert!(
            chat.key_action(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
                .is_none()
        );
        assert!(chat.card_open(), "Shift+Tab");

        let mut chat = completing();
        assert_eq!(request_key(&mut chat, KeyCode::Esc), None);
        assert_eq!(request_key(&mut chat, KeyCode::Tab), None);
        assert!(chat.card_open(), "Esc then Tab");
        assert_eq!(chat.input.contents().0, "@g");
    }

    #[test]
    fn draft_card_returns_to_input_by_tab() {
        let mut chat = chat_with_requests();
        chat.input.replace("@gpt ".into());
        assert!(!chat.card_open());
        assert_eq!(request_key(&mut chat, KeyCode::Tab), None);
        assert!(chat.card_open());
        assert_eq!(request_key(&mut chat, KeyCode::Char('3')), None);
        chat.insert_paste("답안".into()).unwrap();
        assert_eq!(request_key(&mut chat, KeyCode::Tab), None);
        assert!(chat.card_open());
        assert_eq!(request_key(&mut chat, KeyCode::Tab), None);
        assert!(!chat.card_open());
        assert_eq!(chat.input.contents().0, "@gpt ");
        assert_eq!(request_key(&mut chat, KeyCode::Tab), None);
        assert_eq!(
            request_key(&mut chat, KeyCode::Enter),
            Some(Cmd::Answer {
                id: 1,
                answer: RequestAnswer::Answers(vec![QuestionAnswer::Text("답안".into())]),
            })
        );
        assert_eq!(chat.input.contents().0, "@gpt ");
    }

    #[test]
    fn picker_is_not_covered_by_request() {
        let mut chat = chat_with_requests();
        chat.add_picker = Some(AddPicker::default());
        assert!(!chat.card_open());
        let room = chat.room.lock().unwrap().clone();
        assert!(
            chat.request_badge(&room)
                .unwrap()
                .content
                .contains("요청 대기")
        );
        assert_eq!(request_key(&mut chat, KeyCode::Left), None);
        assert_eq!(request_key(&mut chat, KeyCode::Backspace), None);
        assert!(chat.add_picker.is_some());
        assert_eq!(request_key(&mut chat, KeyCode::Tab), None);
        assert!(chat.card_open());
        assert!(matches!(
            request_key(&mut chat, KeyCode::Enter),
            Some(Cmd::Answer { id: 1, .. })
        ));
        assert!(!chat.card_open());
        assert!(chat.add_picker.is_some());
        chat.update_requests(vec![PendingView {
            id: 2,
            from: room.participants[0].id,
            body: PendingViewBody::Harness(question_request()),
        }]);
        assert_eq!(request_key(&mut chat, KeyCode::Esc), None);
        assert!(chat.card_open());

        chat.add_picker = Some(AddPicker {
            step: Picker::Effort {
                company: Company::OpenAI,
                model: "gpt-6.3-astra".into(),
            },
            ..AddPicker::default()
        });
        assert!(!chat.card_open());
        assert!(matches!(
            request_key(&mut chat, KeyCode::Right),
            Some(Cmd::UserInput(..))
        ));
        assert!(chat.card_open());
    }

    #[test]
    fn tab_cycles_requests_and_escape_rejects_shown() {
        let mut chat = chat_with_requests();
        assert_eq!(request_key(&mut chat, KeyCode::Tab), None);
        assert_eq!(request_key(&mut chat, KeyCode::Tab), None);
        assert_eq!(request_key(&mut chat, KeyCode::BackTab), None);
        assert_eq!(
            request_key(&mut chat, KeyCode::Esc),
            Some(Cmd::Answer {
                id: 2,
                answer: RequestAnswer::Reject
            })
        );
    }

    #[test]
    fn request_choice_sends_answer() {
        let mut chat = chat_with_requests();
        assert_eq!(request_key(&mut chat, KeyCode::Down), None);
        assert_eq!(
            request_key(&mut chat, KeyCode::Enter),
            Some(Cmd::Answer {
                id: 1,
                answer: RequestAnswer::Answers(vec![QuestionAnswer::Chosen(vec!["no".into()])])
            })
        );
    }

    #[test]
    fn request_number_key() {
        let mut chat = chat_with_requests();
        assert_eq!(
            request_key(&mut chat, KeyCode::Char('2')),
            Some(Cmd::Answer {
                id: 1,
                answer: RequestAnswer::Answers(vec![QuestionAnswer::Chosen(vec!["no".into()])])
            })
        );
    }

    #[test]
    fn request_text_answer() {
        let mut chat = chat_with_requests();
        assert_eq!(request_key(&mut chat, KeyCode::Char('3')), None);
        assert_eq!(request_key(&mut chat, KeyCode::Char('a')), None);
        assert_eq!(
            request_key(&mut chat, KeyCode::Enter),
            Some(Cmd::Answer {
                id: 1,
                answer: RequestAnswer::Answers(vec![QuestionAnswer::Text("a".into())])
            })
        );
    }

    #[test]
    fn request_escape_rejects_only_front() {
        let mut chat = chat_with_requests();
        assert_eq!(
            request_key(&mut chat, KeyCode::Esc),
            Some(Cmd::Answer {
                id: 1,
                answer: RequestAnswer::Reject
            })
        );
        assert_eq!(request_key(&mut chat, KeyCode::Esc), None);
    }

    #[test]
    fn tag_prefill_does_not_block_request_keys() {
        let prefilled = || {
            let mut chat = chat_with_requests();
            chat.input.prefill("@gpt ".into());
            chat
        };
        let mut chat = prefilled();
        assert_eq!(
            request_key(&mut chat, KeyCode::Char('1')),
            Some(Cmd::Answer {
                id: 1,
                answer: RequestAnswer::Answers(vec![QuestionAnswer::Chosen(vec!["yes".into()])])
            })
        );
        let mut chat = prefilled();
        assert_eq!(
            request_key(&mut chat, KeyCode::Esc),
            Some(Cmd::Answer {
                id: 1,
                answer: RequestAnswer::Reject
            })
        );
        let mut chat = prefilled();
        assert_eq!(request_key(&mut chat, KeyCode::Char('3')), None);
        assert_eq!(request_key(&mut chat, KeyCode::Char('a')), None);
        assert_eq!(
            request_key(&mut chat, KeyCode::Enter),
            Some(Cmd::Answer {
                id: 1,
                answer: RequestAnswer::Answers(vec![QuestionAnswer::Text("a".into())])
            })
        );
    }

    #[test]
    fn multi_question_request_sends_one_ordered_answer() {
        let mut chat = chat_with_requests();
        let mut request = question_request();
        let mut second = request.questions[0].clone();
        second.title = "두 번째 질문".into();
        second.options.clear();
        request.questions.push(second);
        chat.requests.update(vec![PendingView {
            id: 3,
            from: 1,
            body: PendingViewBody::Harness(request),
        }]);

        assert_eq!(request_key(&mut chat, KeyCode::Char('2')), None);
        assert_eq!(request_key(&mut chat, KeyCode::Enter), None);
        assert_eq!(request_key(&mut chat, KeyCode::Char('a')), None);
        assert_eq!(
            request_key(&mut chat, KeyCode::Enter),
            Some(Cmd::Answer {
                id: 3,
                answer: RequestAnswer::Answers(vec![
                    QuestionAnswer::Chosen(vec!["no".into()]),
                    QuestionAnswer::Text("a".into()),
                ]),
            })
        );
    }

    #[test]
    fn forward_confirmation_keys_answer_its_id() {
        for (key, answer) in [
            ('Y', RequestAnswer::Option("forward".into())),
            ('n', RequestAnswer::Reject),
        ] {
            let mut chat = chat_with_requests();
            chat.requests.update(vec![PendingView {
                id: 3,
                from: 1,
                body: PendingViewBody::Forward { to: 1 },
            }]);
            assert_eq!(
                request_key(&mut chat, KeyCode::Char(key)),
                Some(Cmd::Answer { id: 3, answer })
            );
        }
    }

    #[test]
    fn harness_request_precedes_later_forward() {
        let mut chat = chat_with_request_queue(Some(PendingView {
            id: 3,
            from: 1,
            body: PendingViewBody::Forward { to: 1 },
        }));
        assert_eq!(
            request_key(&mut chat, KeyCode::Esc),
            Some(Cmd::Answer {
                id: 1,
                answer: RequestAnswer::Reject
            })
        );
    }

    fn live_chat() -> (Chat, scroll::History, u32, u32) {
        let mut room = Room::new("방");
        let claude = room.add_participant(Company::Anthropic, "opus", "high").id;
        let gpt = room.add_participant(Company::OpenAI, "gpt-6", "medium").id;
        (
            chat(room, Store::new(PathBuf::new(), Path::new("."))),
            scroll::History::default(),
            claude,
            gpt,
        )
    }

    fn apply(
        chat: &mut Chat,
        history: &mut scroll::History,
        events: impl IntoIterator<Item = Event>,
    ) {
        for event in events {
            assert!(chat.history_event(history, 80, event).unwrap().is_none());
        }
    }

    fn shown(history: &scroll::History) -> Vec<String> {
        history
            .visible(40, 80, Theme::default().selection)
            .iter()
            .map(Line::to_string)
            .collect()
    }

    fn delta(from: u32, text: &str) -> Event {
        Event::Text {
            from,
            text: text.into(),
        }
    }

    fn tool_start(from: u32, id: &str, label: &str) -> Event {
        Event::ToolStarted {
            from,
            id: id.into(),
            label: label.into(),
        }
    }

    fn tool_line(from: u32, id: &str, label: &str, result: &str) -> Event {
        Event::ToolLine {
            from,
            tool: Some(id.into()),
            line: ToolLine {
                kind: ToolKind::Tool,
                text: label.into(),
                result: Some(result.into()),
            },
        }
    }

    #[test]
    fn two_live_blocks_update_independently() {
        for style in [Style::Box, Style::Plain] {
            let (mut chat, mut history, claude, gpt) = live_chat();
            chat.settings.style = style;
            apply(
                &mut chat,
                &mut history,
                [
                    Event::TurnStart { from: claude },
                    Event::TurnStart { from: gpt },
                    delta(claude, "cleared by tool"),
                    tool_start(claude, "same", "Read(a.txt)"),
                    tool_start(claude, "next", "Read(a.txt)"),
                    tool_start(gpt, "same", "Read(b.txt)"),
                    delta(gpt, "cleared by commentary"),
                    Event::ToolLine {
                        from: gpt,
                        tool: None,
                        line: ToolLine {
                            kind: ToolKind::Commentary,
                            text: "I'll read b.txt".into(),
                            result: None,
                        },
                    },
                    tool_line(claude, "next", "Read(a.txt)", "2줄"),
                    delta(claude, "Claude "),
                    delta(gpt, "GPT reply"),
                    delta(claude, "reply"),
                ],
            );
            assert!(history.is_empty());
            chat.refresh_tail(&mut history, 80);
            let rows = shown(&history);
            let middle = rows
                .iter()
                .position(|row| row.contains("gpt · gpt-6"))
                .unwrap();
            let left = rows[..middle].join("\n");
            let right = rows[middle..].join("\n");
            assert!(left.contains("Claude reply"));
            assert!(left.contains("Read(a.txt)  ⋯"));
            assert!(left.contains("Read(a.txt)  ⎿ 2줄"));
            assert!(left.find('⋯').unwrap() < left.find("2줄").unwrap());
            assert!(!left.contains("b.txt") && !left.contains("GPT reply"));
            assert!(right.contains("GPT reply") && right.contains("Read(b.txt)  ⋯"));
            assert!(right.contains("I'll read b.txt"));
            assert!(!right.contains("a.txt") && !right.contains("Claude reply"));
            assert!(!rows.join("\n").contains("cleared by"));
            if style == Style::Box {
                assert!(rows[middle - 3].starts_with('└'));
                assert!(rows[rows.len() - 3].starts_with('└'));
            }
        }
    }

    #[test]
    fn live_blocks_follow_turn_start_order() {
        let (mut chat, mut history, claude, gpt) = live_chat();
        chat.busy = vec![claude, gpt];
        apply(
            &mut chat,
            &mut history,
            [
                Event::TurnStart { from: gpt },
                Event::TurnStart { from: claude },
                delta(claude, "second"),
                delta(gpt, "first"),
            ],
        );
        chat.refresh_tail(&mut history, 80);
        let rows = shown(&history);
        assert_eq!(rows[0], "▌ gpt · gpt-6");
        assert_eq!(rows[5], "▌ claude · opus");
    }

    #[test]
    fn live_block_moves_into_history_on_reply() {
        let (mut chat, mut history, claude, gpt) = live_chat();
        let result = tool_line(claude, "read", "Read(a.txt)", "2줄");
        let Event::ToolLine { line, .. } = &result else {
            unreachable!()
        };
        {
            let mut room = chat.room.lock().unwrap();
            let no = room.push_ai(claude, "실제 답변", vec![]);
            room.attach_tools(no, vec![line.clone()]);
        }
        apply(
            &mut chat,
            &mut history,
            [
                Event::TurnStart { from: gpt },
                Event::TurnStart { from: claude },
                tool_start(claude, "read", "Read(a.txt)"),
                result,
                delta(claude, "초안"),
            ],
        );
        chat.refresh_tail(&mut history, 80);
        apply(
            &mut chat,
            &mut history,
            [Event::Message(1), Event::TurnEnd { from: claude }],
        );
        chat.refresh_tail(&mut history, 80);

        let rows = shown(&history);
        assert_eq!(
            &rows[..6],
            [
                "▌ #1 claude · opus",
                "▌ ▸ Read(a.txt)  ⎿ 2줄",
                "▌ 실제 답변",
                "",
                "",
                "▌ gpt · gpt-6"
            ]
        );
        assert!(!rows.join("\n").contains("초안"));
        history.replace_tail(Vec::new(), Vec::new());
        assert_eq!(shown(&history), &rows[..5]);
    }

    #[test]
    fn failed_turn_freezes_tool_lines() {
        let (mut chat, mut history, claude, gpt) = live_chat();
        apply(
            &mut chat,
            &mut history,
            [
                Event::TurnStart { from: claude },
                tool_start(claude, "read", "Read(a.txt)"),
                tool_line(claude, "read", "Read(a.txt)", "중단됨"),
                delta(claude, "초안"),
                Event::TurnEnd { from: claude },
                Event::TurnStart { from: gpt },
                delta(gpt, "취소한 초안"),
                Event::TurnEnd { from: gpt },
            ],
        );
        chat.refresh_tail(&mut history, 80);
        assert_eq!(
            shown(&history),
            ["▌ claude · opus", "▌ ▸ Read(a.txt)  ⎿ 중단됨", "", ""]
        );
        assert!(chat.room.lock().unwrap().messages.is_empty());
    }

    #[test]
    fn unclosed_code_fence_renders_while_streaming() {
        let (mut chat, mut history, claude, _) = live_chat();
        apply(
            &mut chat,
            &mut history,
            [
                Event::TurnStart { from: claude },
                delta(claude, "```rust\n"),
                delta(claude, "let x = 1;"),
            ],
        );
        chat.refresh_tail(&mut history, 80);
        let rows = history.visible(10, 80, chat.theme.selection);
        let code = rows
            .iter()
            .find(|row| row.to_string().contains("let x = 1;"))
            .unwrap();
        assert!(
            code.spans
                .iter()
                .any(|span| span.style.bg == Some(chat.theme.code_background))
        );
        assert!(!shown(&history).join("\n").contains("```"));
    }

    #[test]
    fn clear_keeps_live_rows_and_links() {
        let (mut chat, mut history, claude, _) = live_chat();
        history.append(vec![Line::raw("old")], Vec::new());
        apply(
            &mut chat,
            &mut history,
            [
                Event::TurnStart { from: claude },
                delta(claude, "[파일](file:///tmp/example)"),
            ],
        );
        chat.refresh_tail(&mut history, 80);
        let (link, row, column) = history.visible_links(40, 80).next().unwrap();
        assert_eq!(
            (link.url.as_str(), row, column),
            ("file:///tmp/example", 2, 2)
        );
        history.clear_fixed();
        let (link, row, column) = history.visible_links(40, 80).next().unwrap();
        assert_eq!(
            (link.url.as_str(), row, column),
            ("file:///tmp/example", 1, 2)
        );
        history.select(row, column, 40, true);
        history.select(row, column + 3, 40, false);
        assert_eq!(history.finish_selection(80).as_deref(), Some("파일"));
    }

    #[test]
    fn copy_notice_shows_in_input_border_only_when_input_is_focused() {
        let mut chat = chat_with_requests();
        chat.busy.push(1);
        chat.copy_notice = Some((Instant::now(), 3));
        assert_eq!(chat.copy_notice_title().width(), 0);
        chat.requests.update(Vec::new());
        assert_eq!(chat.copy_notice_title().to_string(), "복사함 (3자)");
        chat.add_picker = Some(AddPicker::default());
        assert_eq!(chat.copy_notice_title().width(), 0);
        chat.add_picker = None;
        chat.expire_copy_notice();
        assert_eq!(chat.copy_notice_title().width(), 0);
    }

    #[test]
    fn enter_sends_with_harness_candidates_open() {
        let mut room = Room::new("방");
        let id = room.add_participant(Company::Anthropic, "opus", "high").id;
        let mut chat = chat(
            room.clone(),
            Store::new(PathBuf::new(), std::path::Path::new(".")),
        );
        chat.harness_commands.insert(
            id,
            vec![HarnessCommand {
                name: "compact".into(),
                description: "요약".into(),
            }],
        );
        let input = "@claude /comp";
        for ch in input.chars() {
            chat.input.insert(ch);
        }
        chat.completion.refresh(
            &chat.input,
            &room.participants,
            &mut chat.models,
            &chat.harness_commands,
            &chat.store,
        );
        assert!(chat.completion.open());
        assert!(
            matches!(chat.key_action(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)), Some(KeyAction::Submit(text, _)) if text == input)
        );
    }

    #[test]
    fn enter_completes_then_submits_tools_and_style_arguments() {
        let room = Room::new("방");
        let store = Store::new(PathBuf::new(), std::path::Path::new("."));
        let mut chat = chat(room, store);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);

        for command in ["/tools on", "/style box"] {
            for ch in command.chars() {
                assert!(
                    chat.key_action(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                        .is_none()
                );
            }
            chat.completion.refresh(
                &chat.input,
                &[],
                &mut chat.models,
                &chat.harness_commands,
                &chat.store,
            );
            assert!(chat.key_action(enter).is_none());
            assert_eq!(chat.input.contents().0, format!("{command} "));

            chat.completion.refresh(
                &chat.input,
                &[],
                &mut chat.models,
                &chat.harness_commands,
                &chat.store,
            );
            assert!(matches!(
                chat.key_action(enter),
                Some(KeyAction::Submit(line, _)) if line == format!("{command} ")
            ));
            assert_eq!(chat.input.contents().0, "");
        }
    }

    #[test]
    fn tools_levels_filter_lines() {
        use crate::render::render_message;
        use std::fs;
        use std::time::{SystemTime, UNIX_EPOCH};

        struct TestDirectory(PathBuf);
        impl Drop for TestDirectory {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("perch-tools-{}-{timestamp}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let directory = TestDirectory(path);
        let store = Store::new(directory.0.clone(), std::path::Path::new("."));

        let mut room = Room::new("방");
        let gpt = room.add_participant(Company::OpenAI, "gpt-6", "medium").id;
        let lines = [
            ToolLine {
                kind: ToolKind::Tool,
                text: "Read(a.txt)".into(),
                result: Some("2줄".into()),
            },
            ToolLine {
                kind: ToolKind::Commentary,
                text: "파일을 읽겠습니다.".into(),
                result: None,
            },
            ToolLine {
                kind: ToolKind::Status,
                text: "진행 중".into(),
                result: None,
            },
            ToolLine {
                kind: ToolKind::Thinking,
                text: "검토 중".into(),
                result: None,
            },
        ];
        room.push_ai(gpt, "답변", vec![]);
        room.messages.last_mut().unwrap().tools = lines.to_vec();
        let message = room.messages.last().unwrap();

        let mut chat = chat(room.clone(), store);
        chat.settings = chat.store.save_style(&chat.settings, Style::Plain).unwrap();
        let mut history = scroll::History::default();
        apply(&mut chat, &mut history, [Event::TurnStart { from: gpt }]);
        apply(
            &mut chat,
            &mut history,
            lines.iter().cloned().map(|line| Event::ToolLine {
                from: gpt,
                tool: None,
                line,
            }),
        );
        chat.save_tools(Tools::Off).unwrap();
        assert_eq!(
            chat.store.load_settings(),
            Settings {
                style: Style::Plain,
                tools: Tools::Off,
                theme: "auto".into(),
            }
        );
        let live = |chat: &Chat| {
            chat.live[0]
                .render(&room, &chat.settings, 40, &chat.theme, true)
                .0
                .iter()
                .map(Line::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            live(&chat),
            ["▌ gpt · gpt-6", "▌ 답하는 중… (ESC 취소)", "", ""]
        );
        let hidden = render_message(
            &room,
            message,
            chat.settings.style,
            40,
            chat.settings.tools,
            &chat.theme,
        );
        assert!(hidden[0].to_string().contains("#1 gpt"));
        assert!(hidden.iter().all(|row| !row.to_string().starts_with("●")));

        chat.save_tools(Tools::On).unwrap();
        assert_eq!(
            chat.store.load_settings(),
            Settings {
                style: Style::Plain,
                tools: Tools::On,
                theme: "auto".into(),
            }
        );
        assert_eq!(
            &live(&chat)[1..4],
            [
                "▌ ▸ Read(a.txt)  ⎿ 2줄",
                "▌ 파일을 읽겠습니다.",
                "▌ 상태: 진행 중"
            ]
        );
        assert!(!live(&chat).iter().any(|row| row.contains("검토 중")));
        let shown = render_message(
            &room,
            message,
            chat.settings.style,
            40,
            chat.settings.tools,
            &chat.theme,
        );
        assert_eq!(shown[1].to_string(), "▌ ▸ Read(a.txt)  ⎿ 2줄");
        assert_eq!(shown[2].to_string(), "▌ 파일을 읽겠습니다.");
        assert_eq!(shown[3].to_string(), "▌ 상태: 진행 중");
        assert_eq!(shown[0], hidden[0]);
        assert_eq!(&shown[4..], &hidden[1..]);
        chat.save_tools(Tools::All).unwrap();
        assert_eq!(chat.store.load_settings().tools, Tools::All);
        let shown = render_message(
            &room,
            message,
            chat.settings.style,
            40,
            chat.settings.tools,
            &chat.theme,
        );
        assert_eq!(shown[4].to_string(), "▌ 생각: 검토 중");
        assert_eq!(live(&chat)[4], "▌ 생각: 검토 중");
    }

    #[tokio::test]
    async fn model_cache_requests_a_failed_list_again_after_retry() {
        let (updates, _receiver) = mpsc::channel(1);
        let mut cache = ModelCache {
            backend: Arc::new(CliBackend::default()),
            updates,
            lists: vec![(Company::Anthropic, ModelList::Failed("실패".to_owned()))],
        };
        cache.retry_failed();
        assert!(matches!(
            cache.request(Company::Anthropic),
            ModelList::Loading
        ));
    }

    #[test]
    fn osc52_encodes_unmodified_utf8_text() {
        assert_eq!(osc52("한글\n"), "\x1b]52;c;7ZWc6riACg==\x07");
        assert_eq!(osc52(""), "\x1b]52;c;\x07");
    }
}
