use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};

use crate::{
    cli::{
        self, Backend, CliError, CliEvent, CliReply, CliRequest, HarnessCommand, HarnessRequest,
        Question, RequestAnswer, RequestKind, RequestOption, sessions::HarnessSession,
    },
    commands::Setting,
    config::{self, Company},
    parse::{Input, find_tags, parse_input},
    room::{Mode, Room, ToolKind, ToolLine},
    store::{RoomFiles, SharedRoomFiles, Store},
};

#[derive(Debug, PartialEq, Eq)]
pub enum Cmd {
    UserInput(String, Vec<PathBuf>),
    UserChat {
        tags: Vec<String>,
        text: String,
        attachments: Vec<PathBuf>,
    },
    Answer {
        id: u64,
        answer: RequestAnswer,
    },
    Cancel,
    Detached(u32),
    ImportSession {
        company: Company,
        session: HarnessSession,
        target: Option<u32>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// One-based position in the room history.
    Message(usize),
    TurnStart {
        from: u32,
    },
    TurnEnd {
        from: u32,
    },
    Text {
        from: u32,
        text: String,
    },
    ToolStarted {
        from: u32,
        id: String,
        label: String,
    },
    ToolLine {
        from: u32,
        tool: Option<String>,
        line: ToolLine,
    },
    System(String),
    Busy(Vec<u32>),
    Copy(String),
    Requests(Vec<PendingView>),
    Commands {
        from: u32,
        list: Vec<HarnessCommand>,
    },
    Attach {
        from: u32,
        company: Company,
        session_id: String,
        workdir: PathBuf,
    },
    ChooseSession {
        company: Company,
        target: Option<u32>,
    },
    RoomList,
    RoomSaved,
    Redraw,
    /// Wipe the chat lines shown so far (`/clear`); the stored history stays.
    ClearScreen,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingView {
    pub id: u64,
    pub from: u32,
    pub body: PendingViewBody,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingViewBody {
    Harness(RequestView),
    Forward { to: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestView {
    pub kind: RequestKind,
    pub title: String,
    pub detail: Option<String>,
    pub options: Vec<RequestOption>,
    pub questions: Vec<Question>,
    pub deny_text: bool,
}

impl From<&HarnessRequest> for RequestView {
    fn from(request: &HarnessRequest) -> Self {
        Self {
            kind: request.kind,
            title: request.title.clone(),
            detail: request.detail.clone(),
            options: request.options.clone(),
            questions: request.questions.clone(),
            deny_text: request.deny_text,
        }
    }
}

struct Job {
    to: u32,
    text: String,
    origin: u64,
    purpose: Purpose,
    attachments: Vec<PathBuf>,
}

struct QueuedJob {
    job: Job,
    forwarded_from: Option<u32>,
}

#[derive(Clone)]
enum Purpose {
    Chat,
    Passthrough,
    Clear,
    ReplaceSession(Company, Box<HarnessSession>),
    ChangeSetting(Setting),
    ChangePermission(String),
    CheckGoogleModel(String),
    NativeCompact,
    AppSummary,
}

#[derive(Clone)]
struct SessionSettings {
    model: String,
    effort: String,
}

struct Running {
    origin: u64,
    task: JoinHandle<()>,
    is_chat: bool,
    active: Vec<(String, String)>,
    done: Vec<ToolLine>,
}

impl Running {
    fn new(origin: u64, task: JoinHandle<()>, is_chat: bool) -> Self {
        Self {
            origin,
            task,
            is_chat,
            active: Vec::new(),
            done: Vec::new(),
        }
    }

    fn progress(&mut self, from: u32, event: CliEvent, events: &mut Vec<Event>) {
        match event {
            CliEvent::TextDelta(text) => events.push(Event::Text { from, text }),
            CliEvent::ToolStarted { id, label } => {
                self.active.push((id.clone(), label.clone()));
                events.push(Event::ToolStarted { from, id, label });
            }
            CliEvent::ToolFinished { id, result } => {
                let label = self
                    .active
                    .iter()
                    .position(|(active, _)| *active == id)
                    .map_or_else(|| "도구".into(), |index| self.active.remove(index).1);
                let line = ToolLine {
                    kind: ToolKind::Tool,
                    text: label,
                    result: Some(result),
                };
                self.record_tool_line(from, Some(id), line, events);
            }
            CliEvent::Commentary(text) => {
                self.record_trace(from, ToolKind::Commentary, text, events)
            }
            CliEvent::Thinking(text) => self.record_trace(from, ToolKind::Thinking, text, events),
            CliEvent::Status(text) => self.record_trace(from, ToolKind::Status, text, events),
            CliEvent::Request(_) | CliEvent::Commands(_) => {}
        }
    }

    fn record_trace(&mut self, from: u32, kind: ToolKind, text: String, events: &mut Vec<Event>) {
        self.record_tool_line(
            from,
            None,
            ToolLine {
                kind,
                text,
                result: None,
            },
            events,
        );
    }

    fn record_tool_line(
        &mut self,
        from: u32,
        tool: Option<String>,
        line: ToolLine,
        events: &mut Vec<Event>,
    ) {
        events.push(Event::ToolLine {
            from,
            tool,
            line: line.clone(),
        });
        self.done.push(line);
    }

    fn close_tools(&mut self, from: u32, result: Option<&str>, events: &mut Vec<Event>) {
        for (id, text) in self.active.drain(..) {
            let line = ToolLine {
                kind: ToolKind::Tool,
                text,
                result: result.map(str::to_owned),
            };
            if result.is_none() {
                self.done.push(line.clone());
            }
            events.push(Event::ToolLine {
                from,
                tool: Some(id),
                line,
            });
        }
    }

    fn end_turn(&self, from: u32, events: &mut Vec<Event>) {
        if self.is_chat {
            events.push(Event::TurnEnd { from });
        }
    }
}

enum TaskMsg {
    Progress {
        to: u32,
        origin: u64,
        event: CliEvent,
    },
    Done(Finished),
    GoogleAddChecked(Result<Vec<String>, CliError>),
    GoogleModelChecked {
        to: u32,
        origin: u64,
        model: String,
        result: Result<Vec<String>, CliError>,
    },
    CommandsLoaded {
        from: u32,
        company: Company,
        workdir: PathBuf,
        result: Result<Option<Vec<HarnessCommand>>, CliError>,
    },
}

struct PendingHarnessCommand {
    targets: Vec<u32>,
    text: String,
    attachments: Vec<PathBuf>,
    waiting: HashSet<u32>,
}

struct Finished {
    job: Job,
    reply: Result<CliReply, CliError>,
    prompt: SentPrompt,
    retry: Option<Job>,
}

struct SentPrompt {
    notices: Box<[String]>,
    guidance_concise: Option<bool>,
}

struct Forward {
    from: u32,
    job: Job,
}

struct Pending {
    id: u64,
    from: u32,
    body: PendingBody,
}

enum PendingBody {
    Harness(HarnessRequest),
    Forward(Forward),
}

pub struct Engine<B: Backend> {
    backend: Arc<B>,
    room: Arc<Mutex<Room>>,
    store: Store,
    files: SharedRoomFiles,
    workdir: PathBuf,
    queues: BTreeMap<u32, VecDeque<QueuedJob>>,
    running: BTreeMap<u32, Running>,
    attached: BTreeSet<u32>,
    tasks: mpsc::UnboundedSender<TaskMsg>,
    next_origin: u64,
    forward_counts: BTreeMap<u64, u32>,
    next_request_id: u64,
    requests: VecDeque<Pending>,
    harness_commands: HashMap<u32, Vec<HarnessCommand>>,
    commands_warming: HashSet<u32>,
    pending_commands: Vec<PendingHarnessCommand>,
    closing: HashMap<u32, watch::Receiver<()>>,
    google_adds: VecDeque<(String, String)>,
    previous_settings: BTreeMap<u32, SessionSettings>,
}

impl<B: Backend> Engine<B> {
    pub fn spawn(
        backend: Arc<B>,
        room: Room,
        store: Store,
        workdir: PathBuf,
    ) -> (mpsc::Sender<Cmd>, mpsc::Receiver<Event>, Arc<Mutex<Room>>) {
        let saved = !matches!(store.load(&room.name), Ok(None));
        Self::spawn_with_files(backend, room, RoomFiles::shared(saved), store, workdir)
    }

    pub(crate) fn spawn_with_files(
        backend: Arc<B>,
        room: Room,
        files: SharedRoomFiles,
        store: Store,
        workdir: PathBuf,
    ) -> (mpsc::Sender<Cmd>, mpsc::Receiver<Event>, Arc<Mutex<Room>>) {
        let (commands, command_rx) = mpsc::channel(32);
        let (events, event_rx) = mpsc::channel(32);
        let (tasks, task_rx) = mpsc::unbounded_channel();
        let room = Arc::new(Mutex::new(room));
        let engine = Self::new(backend, room.clone(), files, store, workdir, tasks);
        tokio::spawn(engine.run(command_rx, events, task_rx));
        (commands, event_rx, room)
    }

    fn new(
        backend: Arc<B>,
        room: Arc<Mutex<Room>>,
        files: SharedRoomFiles,
        store: Store,
        workdir: PathBuf,
        tasks: mpsc::UnboundedSender<TaskMsg>,
    ) -> Self {
        let mut harness_commands = HashMap::new();
        {
            let room = room.lock().expect("room mutex poisoned");
            for ai in &room.participants {
                let dir = ai.session_dir.as_deref().unwrap_or(&workdir);
                let cached = store.load_commands(dir, ai.company).unwrap_or_default();
                let merged = cli::merge_commands(ai.company, &cached);
                if !merged.is_empty() {
                    harness_commands.insert(ai.id, merged);
                }
            }
        }
        Self {
            backend,
            room,
            store,
            files,
            workdir,
            queues: BTreeMap::new(),
            running: BTreeMap::new(),
            attached: BTreeSet::new(),
            tasks,
            next_origin: 0,
            forward_counts: BTreeMap::new(),
            next_request_id: 1,
            requests: VecDeque::new(),
            harness_commands,
            commands_warming: HashSet::new(),
            pending_commands: Vec::new(),
            closing: HashMap::new(),
            google_adds: VecDeque::new(),
            previous_settings: BTreeMap::new(),
        }
    }

    async fn run(
        mut self,
        mut commands: mpsc::Receiver<Cmd>,
        events: mpsc::Sender<Event>,
        mut tasks: mpsc::UnboundedReceiver<TaskMsg>,
    ) {
        let initial: Vec<_> = {
            let room = self.room.lock().expect("room mutex poisoned");
            room.participants
                .iter()
                .map(|ai| {
                    (
                        ai.id,
                        ai.company,
                        ai.session_dir
                            .clone()
                            .unwrap_or_else(|| self.workdir.clone()),
                        ai.session_id.clone(),
                    )
                })
                .collect()
        };
        for (id, company, dir, session_id) in initial {
            self.warm_participant_commands(id, company, dir, session_id);
        }
        loop {
            let before = self.busy();
            let mut changes = Vec::new();
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Cmd::UserInput(line, attachments)) => {
                        self.user_input(&line, attachments, &mut changes).await;
                    }
                    Some(Cmd::UserChat { tags, text, attachments }) => {
                        self.send_user_input(tags, text, Purpose::Chat, attachments, &mut changes);
                    }
                    Some(Cmd::Answer { id, answer }) => self.answer(id, answer, &mut changes),
                    Some(Cmd::Cancel) => self.cancel(&mut changes).await,
                    Some(Cmd::ImportSession { company, session, target }) => {
                        if let Some(target) = target {
                            let origin = self.take_origin();
                            self.enqueue(Job {
                                to: target,
                                text: String::new(),
                                origin,
                                purpose: Purpose::ReplaceSession(company, Box::new(session)),
                                attachments: Vec::new(),
                            }, None, &mut changes);
                        } else {
                            self.import_session(company, session, &mut changes);
                        }
                    }
                    Some(Cmd::Detached(from)) => {
                        self.attached.remove(&from);
                        self.start_next(from, &mut changes);
                    }
                    None => break,
                },
                Some(message) = tasks.recv() => match message {
                    TaskMsg::Progress { to, origin, event } => {
                        self.progress(to, origin, event, &mut changes);
                    }
                    TaskMsg::Done(result) => self.finish(result, &mut changes),
                    TaskMsg::GoogleAddChecked(result) => {
                        self.finish_google_add(result, &mut changes);
                    }
                    TaskMsg::GoogleModelChecked { to, origin, model, result } => {
                        if self.running.get(&to).is_some_and(|running| running.origin == origin) {
                            self.running.remove(&to);
                            self.finish_google_model(to, model, result, &mut changes);
                            self.start_next(to, &mut changes);
                        }
                    }
                    TaskMsg::CommandsLoaded {
                        from,
                        company,
                        workdir,
                        result,
                    } => {
                        self.finish_commands_loaded(from, company, &workdir, result, &mut changes);
                    }
                },
                _ = events.closed() => break,
            }
            if changes.contains(&Event::RoomList) {
                self.close_room().await;
                let _ = events.send(Event::RoomList).await;
                return;
            }
            self.closing.retain(|_, close| close.has_changed().is_ok());
            self.release_finished_origins();
            let busy = self.busy();
            if busy != before {
                changes.push(Event::Busy(busy));
            }
            if changes.iter().any(
                |event| matches!(event, Event::System(text) if !text.starts_with("방 저장 실패:")),
            ) {
                let room = self.room.lock().expect("room mutex poisoned");
                self.save(&room, &mut Vec::new());
            }
            for event in changes {
                if events.send(event).await.is_err() {
                    return;
                }
            }
        }
    }

    fn progress(&mut self, from: u32, origin: u64, event: CliEvent, events: &mut Vec<Event>) {
        let Some(running) = self
            .running
            .get_mut(&from)
            .filter(|running| running.origin == origin)
        else {
            if let CliEvent::Request(request) = event {
                request.reply.send(RequestAnswer::Reject);
            }
            return;
        };
        match event {
            CliEvent::Request(request) => {
                self.push_request(from, PendingBody::Harness(request));
                self.show_requests(events);
            }
            CliEvent::Commands(list) => {
                let info = {
                    let room = self.room.lock().expect("room mutex poisoned");
                    room.participants.iter().find(|ai| ai.id == from).map(|ai| {
                        (
                            ai.company,
                            ai.session_dir
                                .clone()
                                .unwrap_or_else(|| self.workdir.clone()),
                        )
                    })
                };
                if let Some((company, workdir)) = info {
                    self.record_harness_commands(from, company, &workdir, list, events);
                } else {
                    self.harness_commands.insert(from, list.clone());
                    events.push(Event::Commands { from, list });
                }
            }
            event if running.is_chat => running.progress(from, event, events),
            _ => {}
        }
    }

    fn push_request(&mut self, from: u32, body: PendingBody) {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.requests.push_back(Pending { id, from, body });
    }

    fn show_requests(&self, events: &mut Vec<Event>) {
        let views = self
            .requests
            .iter()
            .map(|pending| PendingView {
                id: pending.id,
                from: pending.from,
                body: match &pending.body {
                    PendingBody::Harness(request) => {
                        PendingViewBody::Harness(RequestView::from(request))
                    }
                    PendingBody::Forward(forward) => {
                        PendingViewBody::Forward { to: forward.job.to }
                    }
                },
            })
            .collect();
        events.push(Event::Requests(views));
    }

    fn answer(&mut self, id: u64, answer: RequestAnswer, events: &mut Vec<Event>) {
        let Some(index) = self.requests.iter().position(|pending| pending.id == id) else {
            return;
        };
        let pending = self.requests.remove(index).expect("request is in queue");
        match pending.body {
            PendingBody::Harness(request) => request.reply.send(answer),
            PendingBody::Forward(forward) => {
                if matches!(answer, RequestAnswer::Option(option) if option == "forward") {
                    self.forward(forward, events);
                } else {
                    self.forward_status(forward.from, forward.job.to, "거절함, 전달 안 됨", events);
                }
            }
        }
        self.show_requests(events);
    }

    fn remove_requests(&mut self, remove: impl Fn(&Pending) -> bool, events: &mut Vec<Event>) {
        let before = self.requests.len();
        self.requests.retain(|pending| {
            if !remove(pending) {
                return true;
            }
            if let PendingBody::Harness(request) = &pending.body {
                request.reply.send(RequestAnswer::Reject);
            }
            false
        });
        if self.requests.len() != before {
            self.show_requests(events);
        }
    }

    async fn close_room(&mut self) {
        self.remove_requests(|_| true, &mut Vec::new());
        let running = std::mem::take(&mut self.running);
        for task in running.values() {
            task.task.abort();
        }
        for (_, task) in running {
            let _ = task.task.await;
        }
        for (_, mut close) in self.closing.drain() {
            let _ = close.changed().await;
        }
        let sessions: BTreeSet<_> = self
            .room
            .lock()
            .expect("room mutex poisoned")
            .participants
            .iter()
            .filter_map(|ai| ai.session_id.clone())
            .collect();
        for id in sessions {
            self.backend.close(&id).await;
        }
    }

    fn close_session(
        &self,
        session_id: String,
        active: Option<JoinHandle<()>>,
    ) -> watch::Receiver<()> {
        let backend = self.backend.clone();
        let (finished, wait) = watch::channel(());
        tokio::spawn(async move {
            if let Some(active) = active {
                let _ = active.await;
            }
            backend.close(&session_id).await;
            drop(finished);
        });
        wait
    }

    fn busy(&self) -> Vec<u32> {
        self.running.keys().copied().collect()
    }

    async fn user_input(&mut self, line: &str, attachments: Vec<PathBuf>, events: &mut Vec<Event>) {
        let (tags, text, purpose) = match parse_input(line) {
            Input::Message { tags, text } => (tags, text, Purpose::Chat),
            Input::Passthrough { tags, text, raw } => {
                self.handle_harness_command(tags, text, raw, attachments, events);
                return;
            }
            Input::Command { name, args, .. } => {
                if name == "/export" && !attachments.is_empty() {
                    self.notice(
                        events,
                        "이미 있는 파일은 내보낼 경로로 쓸 수 없습니다".into(),
                    );
                    return;
                }
                self.command(&name, &args, events).await;
                return;
            }
            Input::UnknownCommand(_) => {
                let single = {
                    let mut room = self.room.lock().expect("room mutex poisoned");
                    match room.participants.as_slice() {
                        [] => {
                            Self::record_notice(&mut room, events, "아직 없는 명령".into());
                            None
                        }
                        [ai] => Some(ai.name.clone()),
                        _ => {
                            Self::record_notice(
                                &mut room,
                                events,
                                "perch 명령이 아닙니다. @이름 /명령 또는 //명령으로 하네스에 보내세요"
                                    .into(),
                            );
                            None
                        }
                    }
                };
                if let Some(name) = single {
                    self.handle_harness_command(
                        vec![name],
                        line.trim_start().to_owned(),
                        false,
                        attachments,
                        events,
                    );
                }
                return;
            }
            Input::Empty => return,
        };

        self.send_user_input(tags, text, purpose, attachments, events);
    }

    pub(super) fn load_cached_commands(
        &mut self,
        id: u32,
        company: Company,
        workdir: &Path,
        events: &mut Vec<Event>,
    ) {
        let cached = self.store.load_commands(workdir, company).unwrap_or_default();
        let merged = cli::merge_commands(company, &cached);
        if merged.is_empty() {
            self.harness_commands.remove(&id);
            events.push(Event::Commands {
                from: id,
                list: Vec::new(),
            });
        } else {
            self.harness_commands.insert(id, merged.clone());
            events.push(Event::Commands {
                from: id,
                list: merged,
            });
        }
    }

    pub(super) fn warm_participant_commands(
        &mut self,
        from: u32,
        company: Company,
        workdir: PathBuf,
        session_id: Option<String>,
    ) {
        if !self.commands_warming.insert(from) {
            return;
        }
        let backend = self.backend.clone();
        let tasks = self.tasks.clone();
        tokio::spawn(async move {
            tokio::select! {
                result = backend.commands(company, workdir.clone(), session_id) => {
                    let _ = tasks.send(TaskMsg::CommandsLoaded {
                        from,
                        company,
                        workdir,
                        result,
                    });
                }
                _ = tasks.closed() => {}
            }
        });
    }

    fn record_harness_commands(
        &mut self,
        from: u32,
        company: Company,
        workdir: &Path,
        protocol: Vec<HarnessCommand>,
        events: &mut Vec<Event>,
    ) {
        let _ = self.store.save_commands(workdir, company, &protocol);
        let merged = cli::merge_commands(company, &protocol);
        self.harness_commands.insert(from, merged.clone());
        events.push(Event::Commands {
            from,
            list: merged,
        });
    }

    fn finish_commands_loaded(
        &mut self,
        from: u32,
        company: Company,
        workdir: &Path,
        result: Result<Option<Vec<HarnessCommand>>, CliError>,
        events: &mut Vec<Event>,
    ) {
        self.commands_warming.remove(&from);
        let exists = self
            .room
            .lock()
            .expect("room mutex poisoned")
            .participants
            .iter()
            .any(|ai| ai.id == from);
        if exists && let Ok(Some(list)) = result {
            self.record_harness_commands(from, company, workdir, list, events);
        }
        let mut ready = Vec::new();
        let mut remaining = Vec::new();
        for mut pending in std::mem::take(&mut self.pending_commands) {
            pending.waiting.remove(&from);
            if pending.waiting.is_empty() {
                ready.push(pending);
            } else {
                remaining.push(pending);
            }
        }
        self.pending_commands = remaining;
        for pending in ready {
            self.finalize_harness_command(
                pending.targets,
                pending.text,
                pending.attachments,
                events,
            );
        }
    }

    fn participant_supports_command(&self, id: u32, cmd: &str) -> bool {
        self.harness_commands.get(&id).is_some_and(|list| {
            list.iter()
                .any(|item| item.name.trim_start_matches('/') == cmd)
        })
    }

    fn handle_harness_command(
        &mut self,
        tags: Vec<String>,
        text: String,
        raw: bool,
        attachments: Vec<PathBuf>,
        events: &mut Vec<Event>,
    ) {
        let targets = {
            let mut room = self.room.lock().expect("room mutex poisoned");
            let mut targets = Vec::new();
            if tags.is_empty() {
                targets.extend(room.participants.iter().map(|ai| ai.id));
            } else {
                for tag in tags {
                    let Some(ai) = room.find_by_name(&tag) else {
                        Self::record_notice(&mut room, events, format!("없는 참여자: {tag}"));
                        return;
                    };
                    if !targets.contains(&ai.id) {
                        targets.push(ai.id);
                    }
                }
            }
            if targets.is_empty() {
                Self::record_notice(
                    &mut room,
                    events,
                    "참여 AI가 없습니다. /add로 넣으세요".into(),
                );
                return;
            }
            targets
        };

        let Some(cmd_name) = cli::command_name(&text) else {
            return;
        };

        if raw {
            let unverified: Vec<String> = {
                let room = self.room.lock().expect("room mutex poisoned");
                targets
                    .iter()
                    .filter(|&&id| !self.participant_supports_command(id, cmd_name))
                    .filter_map(|&id| room.name_of(id).map(str::to_owned))
                    .collect()
            };
            if !unverified.is_empty() {
                let mut room = self.room.lock().expect("room mutex poisoned");
                Self::record_notice(
                    &mut room,
                    events,
                    format!("{}에게 원문으로 전달됨 · 명령 실행 아님", unverified.join(", ")),
                );
            }
            self.dispatch_passthrough(targets, text, attachments, events);
            return;
        }

        let missing: Vec<_> = {
            let room = self.room.lock().expect("room mutex poisoned");
            targets
                .iter()
                .copied()
                .filter(|&id| !self.participant_supports_command(id, cmd_name))
                .filter_map(|id| {
                    let ai = room.participants.iter().find(|ai| ai.id == id)?;
                    Some((
                        id,
                        ai.company,
                        ai.session_dir
                            .clone()
                            .unwrap_or_else(|| self.workdir.clone()),
                        ai.session_id.clone(),
                    ))
                })
                .collect()
        };

        if missing.is_empty() {
            self.dispatch_passthrough(targets, text, attachments, events);
            return;
        }

        let mut waiting = HashSet::new();
        for (id, company, dir, session_id) in missing {
            waiting.insert(id);
            self.warm_participant_commands(id, company, dir, session_id);
        }
        self.pending_commands.push(PendingHarnessCommand {
            targets,
            text,
            attachments,
            waiting,
        });
    }

    fn finalize_harness_command(
        &mut self,
        targets: Vec<u32>,
        text: String,
        attachments: Vec<PathBuf>,
        events: &mut Vec<Event>,
    ) {
        let Some(cmd_name) = cli::command_name(&text) else {
            return;
        };
        let unsupported: Vec<(String, Company)> = {
            let room = self.room.lock().expect("room mutex poisoned");
            targets
                .iter()
                .filter(|&&id| !self.participant_supports_command(id, cmd_name))
                .filter_map(|&id| {
                    let ai = room.participants.iter().find(|ai| ai.id == id)?;
                    Some((ai.name.clone(), ai.company))
                })
                .collect()
        };
        if !unsupported.is_empty() {
            let mut room = self.room.lock().expect("room mutex poisoned");
            for (name, company) in unsupported {
                let notice = if cli::is_tui_only(company, cmd_name) {
                    format!(
                        "{name}: /{cmd_name}는 TUI 전용 명령입니다 · /attach @{name} 에서 사용하세요"
                    )
                } else {
                    format!(
                        "{name}: /{cmd_name}는 지원하지 않는 명령입니다 · 원문으로 보내려면 @{name} //{cmd_name}"
                    )
                };
                Self::record_notice(&mut room, events, notice);
            }
            return;
        }
        self.dispatch_passthrough(targets, text, attachments, events);
    }

    fn dispatch_passthrough(
        &mut self,
        targets: Vec<u32>,
        text: String,
        attachments: Vec<PathBuf>,
        events: &mut Vec<Event>,
    ) {
        if !attachments.is_empty() {
            self.files
                .lock()
                .expect("room files mutex poisoned")
                .keep_passthrough_attachments(&attachments);
        }
        self.send_to_all(targets, text, Purpose::Passthrough, attachments, events);
    }

    fn send_user_input(
        &mut self,
        tags: Vec<String>,
        text: String,
        purpose: Purpose,
        attachments: Vec<PathBuf>,
        events: &mut Vec<Event>,
    ) {
        let tagged = !tags.is_empty();
        let mut attachments = attachments;
        let (targets, text) = {
            let mut room = self.room.lock().expect("room mutex poisoned");
            let mut targets = Vec::new();
            if tags.is_empty() {
                targets.extend(room.participants.iter().map(|ai| ai.id));
            } else {
                for tag in tags {
                    let Some(ai) = room.find_by_name(&tag) else {
                        Self::record_notice(&mut room, events, format!("없는 참여자: {tag}"));
                        return;
                    };
                    if !targets.contains(&ai.id) {
                        targets.push(ai.id);
                    }
                }
            }
            if targets.is_empty() {
                Self::record_notice(
                    &mut room,
                    events,
                    "참여 AI가 없습니다. /add로 넣으세요".into(),
                );
                return;
            }

            let text = if matches!(purpose, Purpose::Chat) {
                let mut files = self.files.lock().expect("room files mutex poisoned");
                if files.saved() {
                    files.resolve_attachments(&self.store, &room.name, &mut attachments);
                }
                room.push_user(&text, targets.clone(), tagged);
                let message = room.messages.last_mut().expect("just added user message");
                message.attachments = attachments.clone();
                events.push(Event::Message(room.messages.len()));
                if files.saved() {
                    drop(files);
                    self.save(&room, events);
                } else {
                    match self.store.save_new(&mut room, &mut files) {
                        Ok(()) => {
                            attachments.clone_from(
                                &room
                                    .messages
                                    .last()
                                    .expect("just added user message")
                                    .attachments,
                            );
                            events.push(Event::RoomSaved);
                        }
                        Err(error) => events.push(Event::System(format!("방 저장 실패: {error}"))),
                    }
                }
                if targets.len() > 1 {
                    let mut recipients = targets.clone();
                    recipients.sort_unstable();
                    let names = recipients
                        .iter()
                        .filter_map(|id| room.name_of(*id))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("[수신: {names}]\n{text}")
                } else {
                    text
                }
            } else {
                text
            };
            (targets, text)
        };

        self.send_to_all(targets, text, purpose, attachments, events);
    }

    fn take_origin(&mut self) -> u64 {
        let origin = self.next_origin;
        self.next_origin += 1;
        origin
    }

    fn send_to_all(
        &mut self,
        targets: Vec<u32>,
        text: String,
        purpose: Purpose,
        mut attachments: Vec<PathBuf>,
        events: &mut Vec<Event>,
    ) {
        if !attachments.is_empty() && matches!(purpose, Purpose::Passthrough) {
            let room = self.room.lock().expect("room mutex poisoned");
            let mut files = self.files.lock().expect("room files mutex poisoned");
            if files.saved() {
                files.resolve_attachments(&self.store, &room.name, &mut attachments);
            } else {
                files.keep_passthrough_attachments(&attachments);
            }
        }
        let origin = self.take_origin();
        for to in targets {
            self.enqueue(
                Job {
                    to,
                    text: text.clone(),
                    origin,
                    purpose: purpose.clone(),
                    attachments: attachments.clone(),
                },
                None,
                events,
            );
        }
    }

    fn enqueue(&mut self, job: Job, forwarded_from: Option<u32>, events: &mut Vec<Event>) {
        let to = job.to;
        self.queues.entry(to).or_default().push_back(QueuedJob {
            job,
            forwarded_from,
        });
        self.start_next(to, events);
    }

    fn start_next(&mut self, to: u32, events: &mut Vec<Event>) {
        if self.running.contains_key(&to) || self.attached.contains(&to) {
            return;
        }
        let Some(mut queue) = self.queues.remove(&to) else {
            return;
        };
        while let Some(QueuedJob { job, .. }) = queue.pop_front() {
            match job.purpose {
                Purpose::Clear => self.clear(to, events),
                Purpose::ReplaceSession(company, session) => {
                    self.replace_session(to, company, *session, events);
                }
                Purpose::ChangeSetting(setting) => self.change_setting(to, &setting, events),
                Purpose::ChangePermission(mode) => self.change_permission(to, mode, events),
                Purpose::CheckGoogleModel(model) => {
                    let origin = job.origin;
                    let task =
                        self.check_google_models(move |result| TaskMsg::GoogleModelChecked {
                            to,
                            origin,
                            model,
                            result,
                        });
                    self.running.insert(to, Running::new(origin, task, false));
                    break;
                }
                _ => {
                    if self.start_job(job, None, events) {
                        break;
                    }
                }
            }
        }
        if !queue.is_empty() {
            self.queues.insert(to, queue);
        }
    }

    fn start_job(&mut self, job: Job, retry: Option<Job>, events: &mut Vec<Event>) -> bool {
        let to = job.to;
        let settings = retry.as_ref().and_then(|_| self.previous_settings.get(&to));
        let Some((request, prompt)) = self.request(&job, settings) else {
            return false;
        };
        let origin = job.origin;
        let is_chat = matches!(job.purpose, Purpose::Chat | Purpose::Passthrough);
        let backend = self.backend.clone();
        let tasks = self.tasks.clone();
        let closing = self.closing.get(&to).cloned();
        let launch = self.workdir.clone();
        let task = tokio::spawn(async move {
            if let Some(mut closing) = closing {
                // The sender is dropped when close finishes.
                let _ = closing.changed().await;
            }
            let (cli_events, mut receiver) = mpsc::unbounded_channel();
            let send = async {
                if !request.workdir.is_dir() && request.workdir != launch {
                    return Err(missing_session_dir(&request.workdir));
                }
                backend.send(request, cli_events).await
            };
            tokio::pin!(send);
            let reply = loop {
                tokio::select! {
                    reply = &mut send => break reply,
                    Some(event) = receiver.recv() => {
                        if tasks.send(TaskMsg::Progress { to, origin, event }).is_err() {
                            return;
                        }
                    }
                }
            };
            // Forward queued events before completing the job, even if a sender is retained.
            receiver.close();
            while let Ok(event) = receiver.try_recv() {
                if tasks.send(TaskMsg::Progress { to, origin, event }).is_err() {
                    return;
                }
            }
            let _ = tasks.send(TaskMsg::Done(Finished {
                job,
                reply,
                prompt,
                retry,
            }));
        });
        self.running.insert(to, Running::new(origin, task, is_chat));
        if is_chat {
            events.push(Event::TurnStart { from: to });
        }
        true
    }

    fn request(
        &self,
        job: &Job,
        settings: Option<&SessionSettings>,
    ) -> Option<(CliRequest, SentPrompt)> {
        let room = self.room.lock().expect("room mutex poisoned");
        let index = room.participants.iter().position(|ai| ai.id == job.to)?;
        let ai = &room.participants[index];
        // A passthrough or native compact must stay a raw harness command, so guidance that
        // would go into the message waits for chat.
        let imported_guidance = ai.guidance_pending && matches!(job.purpose, Purpose::Chat);
        let guidance = (imported_guidance
            || (ai.session_id.is_none()
                && (!matches!(job.purpose, Purpose::Passthrough | Purpose::NativeCompact)
                    || ai.company == Company::Anthropic)))
            .then(|| {
                let names: Vec<_> = room
                    .participants
                    .iter()
                    .map(|ai| ai.name.as_str())
                    .collect();
                config::guidance_for(&names, ai.concise)
            });
        let notices = if matches!(job.purpose, Purpose::Chat) {
            ai.pending_notices.as_slice()
        } else {
            &[]
        };
        let message = if notices.is_empty() {
            job.text.clone()
        } else {
            format!("{}\n\n{}", notices.join("\n"), job.text)
        };
        let (model, effort) = settings.map_or((&ai.model, &ai.effort), |previous| {
            (&previous.model, &previous.effort)
        });
        let guidance_concise = guidance.as_ref().map(|_| ai.concise);
        let (message, guidance) = match guidance {
            Some(text) if imported_guidance => (format!("{text}\n\n{message}"), None),
            guidance => (message, guidance),
        };
        let request = CliRequest {
            company: ai.company,
            model: model.clone(),
            effort: effort.clone(),
            message,
            session_id: ai.session_id.clone(),
            guidance,
            workdir: ai
                .session_dir
                .clone()
                .unwrap_or_else(|| self.workdir.clone()),
            permission_mode: ai.permission_mode.clone(),
            // Attachment paths were typed in perch's folder, wherever the session works.
            attachments: match ai.session_dir {
                Some(_) => job
                    .attachments
                    .iter()
                    .map(|path| self.workdir.join(path))
                    .collect(),
                None => job.attachments.clone(),
            },
        };
        let prompt = SentPrompt {
            notices: notices.into(),
            guidance_concise,
        };
        Some((request, prompt))
    }

    fn finish(&mut self, finished: Finished, events: &mut Vec<Event>) {
        let Finished {
            job,
            reply,
            prompt,
            retry,
        } = finished;
        let to = job.to;
        if !self
            .running
            .get(&to)
            .is_some_and(|running| running.origin == job.origin)
        {
            return;
        }
        let mut running = self.running.remove(&to).expect("matching job is running");
        self.remove_requests(
            |pending| pending.from == to && matches!(pending.body, PendingBody::Harness(_)),
            events,
        );
        match reply {
            Ok(reply) => {
                let previous = self.previous_settings.remove(&to);
                match job.purpose {
                    Purpose::Chat | Purpose::Passthrough => {
                        running.close_tools(to, None, events);
                        let tools = std::mem::take(&mut running.done);
                        self.record_reply(&job, reply, prompt, tools, events);
                    }
                    Purpose::NativeCompact => self.finish_native_compact(to, reply, events),
                    Purpose::AppSummary => {
                        let recovered = retry.is_some();
                        self.finish_app_summary(to, reply, previous.filter(|_| recovered), events);
                        if let Some(original) = retry
                            && matches!(original.purpose, Purpose::Chat)
                            && self.start_job(original, None, events)
                        {
                            return;
                        }
                    }
                    Purpose::Clear
                    | Purpose::ReplaceSession(_, _)
                    | Purpose::ChangeSetting(_)
                    | Purpose::ChangePermission(_)
                    | Purpose::CheckGoogleModel(_) => {
                        unreachable!("these commands do not send turns to the backend")
                    }
                }
            }
            Err(error) => {
                running.close_tools(to, Some("중단됨"), events);
                running.end_turn(to, events);
                if error == CliError::ResumeFailed
                    && !matches!(job.purpose, Purpose::Passthrough)
                    && retry.is_none()
                    && self.previous_settings.contains_key(&to)
                {
                    let summary = Job {
                        to,
                        origin: job.origin,
                        text: config::SUMMARY_REQUEST.into(),
                        purpose: Purpose::AppSummary,
                        attachments: Vec::new(),
                    };
                    if self.start_job(summary, Some(job), events) {
                        return;
                    }
                }
                let mut room = self.room.lock().expect("room mutex poisoned");
                let name = room.name_of(to).expect("known participant");
                let text = format!("{name}: {error}");
                Self::record_notice(&mut room, events, text);
            }
        }
        self.start_next(to, events);
    }

    fn record_reply(
        &mut self,
        job: &Job,
        reply: CliReply,
        prompt: SentPrompt,
        tools: Vec<ToolLine>,
        events: &mut Vec<Event>,
    ) {
        let from = job.to;
        let origin = job.origin;
        let passthrough = matches!(job.purpose, Purpose::Passthrough);
        let (targets, mode, name) = {
            let mut room = self.room.lock().expect("room mutex poisoned");
            if let Some(ai) = room.participants.iter_mut().find(|ai| ai.id == from) {
                for notice in prompt.notices {
                    if let Some(index) = ai
                        .pending_notices
                        .iter()
                        .position(|pending| *pending == notice)
                    {
                        ai.pending_notices.remove(index);
                    }
                }
                if !passthrough {
                    ai.guidance_pending = false;
                } else if ai.session_id.is_none()
                    && !reply.session_id.is_empty()
                    && ai.company != Company::Anthropic
                {
                    // The raw command started the session without guidance.
                    ai.guidance_pending = true;
                }
                if !reply.session_id.is_empty() {
                    ai.session_id = Some(reply.session_id);
                }
                if prompt
                    .guidance_concise
                    .is_some_and(|sent| sent != ai.concise)
                {
                    command::queue_concise_notice(ai);
                }
                ai.context_now = reply.context_now.or(ai.context_now);
                ai.context_max = reply.context_max.or(ai.context_max);
            }
            let name = room.name_of(from).expect("known participant").to_owned();
            if passthrough && reply.text.trim().is_empty() {
                let command = job.text.split_whitespace().next().unwrap_or("/");
                Self::record_notice(&mut room, events, format!("{name} {command} 완료"));
                self.save(&room, events);
                events.push(Event::TurnEnd { from });
                return;
            }
            let targets = if passthrough {
                Vec::new()
            } else {
                find_tags(&reply.text, &room, from)
            };
            let no = room.push_ai(from, &reply.text, targets.clone());
            room.attach_tools(no, tools);
            events.push(Event::Message(room.messages.len()));
            self.save(&room, events);
            (targets, room.mode, name)
        };
        events.push(Event::TurnEnd { from });
        if passthrough {
            return;
        }
        let pending_before = self.requests.len();
        for to in targets {
            let forward = Forward {
                from,
                job: Job {
                    to,
                    origin,
                    text: format!("[{name}의 메시지]\n{}", reply.text),
                    purpose: Purpose::Chat,
                    attachments: Vec::new(),
                },
            };
            match mode {
                Mode::Auto => self.forward(forward, events),
                Mode::Confirm => self.push_request(from, PendingBody::Forward(forward)),
            }
        }
        if self.requests.len() != pending_before {
            self.show_requests(events);
        }
    }

    fn forward(&mut self, forward: Forward, events: &mut Vec<Event>) {
        let limit = self.room.lock().expect("room mutex poisoned").limit;
        let count = self.forward_counts.entry(forward.job.origin).or_default();
        if limit.is_some_and(|limit| *count >= limit) {
            self.forward_status(
                forward.from,
                forward.job.to,
                "제한 도달, 전달 안 됨",
                events,
            );
            return;
        }
        *count = count.saturating_add(1);
        self.forward_status(forward.from, forward.job.to, "전달함", events);
        self.enqueue(forward.job, Some(forward.from), events);
    }

    fn forward_status(&self, from: u32, to: u32, status: &str, events: &mut Vec<Event>) {
        let mut room = self.room.lock().expect("room mutex poisoned");
        let from = room.name_of(from).expect("known participant");
        let to = room.name_of(to).expect("known participant");
        let text = format!("{from} → @{to} {status}");
        Self::record_notice(&mut room, events, text);
    }

    async fn cancel(&mut self, events: &mut Vec<Event>) {
        if self.running.is_empty() && self.queues.is_empty() && self.requests.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.requests);
        for request in &pending {
            if let PendingBody::Harness(request) = &request.body {
                request.reply.send(RequestAnswer::Reject);
            }
        }
        if !pending.is_empty() {
            self.show_requests(events);
        }
        let running = std::mem::take(&mut self.running);
        for active in running.values() {
            active.task.abort();
        }
        for (from, mut active) in running {
            active.close_tools(from, Some("취소됨"), events);
            active.end_turn(from, events);
            let _ = active.task.await;
        }

        for queued in std::mem::take(&mut self.queues).into_values().flatten() {
            if let Some(from) = queued.forwarded_from {
                self.forward_status(from, queued.job.to, "취소됨", events);
            }
        }
        for request in pending {
            if let PendingBody::Forward(forward) = request.body {
                self.forward_status(forward.from, forward.job.to, "취소됨", events);
            }
        }
        self.forward_counts.clear();
        self.notice(events, "취소함".into());
    }

    fn release_finished_origins(&mut self) {
        self.forward_counts.retain(|origin, _| {
            self.running
                .values()
                .any(|running| running.origin == *origin)
                || self
                    .queues
                    .values()
                    .flatten()
                    .any(|queued| queued.job.origin == *origin)
                || self
                    .requests
                    .iter()
                    .any(|pending| matches!(&pending.body, PendingBody::Forward(forward) if forward.job.origin == *origin))
        });
    }

    fn notice(&self, events: &mut Vec<Event>, text: String) {
        Self::record_notice(
            &mut self.room.lock().expect("room mutex poisoned"),
            events,
            text,
        );
    }

    fn record_notice(room: &mut Room, events: &mut Vec<Event>, text: String) {
        room.push_system(&text);
        events.push(Event::System(text));
    }

    fn save(&self, room: &Room, events: &mut Vec<Event>) {
        if self
            .files
            .lock()
            .expect("room files mutex poisoned")
            .saved()
            && let Err(error) = self.store.save(room)
        {
            events.push(Event::System(format!("방 저장 실패: {error}")));
        }
    }
}

impl<B: Backend> Drop for Engine<B> {
    fn drop(&mut self) {
        for pending in self.requests.drain(..) {
            if let PendingBody::Harness(request) = pending.body {
                request.reply.send(RequestAnswer::Reject);
            }
        }
        for running in self.running.values() {
            running.task.abort();
        }
    }
}

mod command;

fn missing_session_dir(dir: &Path) -> CliError {
    CliError::Failed(format!(
        "세션 폴더가 없습니다: {}. /clear로 새 세션을 시작하세요",
        dir.display()
    ))
}

#[cfg(test)]
mod tests;
