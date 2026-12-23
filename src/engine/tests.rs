use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use tokio::sync::oneshot;

use super::*;
use crate::{
    cli::Responder,
    config::Company,
    room::{
        MessageKind,
        MessageRef::{Ai, User},
    },
};

struct Fake {
    calls: mpsc::UnboundedSender<Call>,
    closed: mpsc::UnboundedSender<String>,
    google_checks: Option<mpsc::UnboundedSender<GoogleCheck>>,
}

type GoogleCheck = oneshot::Sender<Result<Vec<String>, CliError>>;

struct Call {
    request: CliRequest,
    reply: oneshot::Sender<Result<CliReply, CliError>>,
    events: mpsc::UnboundedSender<CliEvent>,
}

impl Call {
    fn start_tool(&self, id: &str, label: &str) {
        self.events
            .send(CliEvent::ToolStarted {
                id: id.into(),
                label: label.into(),
            })
            .unwrap();
    }

    fn finish_tool(&self, id: &str, result: &str) {
        self.events
            .send(CliEvent::ToolFinished {
                id: id.into(),
                result: result.into(),
            })
            .unwrap();
    }

    fn text(&self, text: &str) {
        self.events.send(CliEvent::TextDelta(text.into())).unwrap();
    }

    fn commentary(&self, text: &str) {
        self.events.send(CliEvent::Commentary(text.into())).unwrap();
    }

    fn request(&self, title: &str) -> (RequestView, oneshot::Receiver<RequestAnswer>) {
        let (sender, receiver) = oneshot::channel();
        let request = HarnessRequest {
            kind: RequestKind::Question,
            title: title.into(),
            detail: Some("질문 설명".into()),
            options: Vec::new(),
            questions: vec![Question {
                title: title.into(),
                header: None,
                options: vec![RequestOption {
                    id: "yes".into(),
                    label: "예".into(),
                    description: None,
                }],
                multi_select: false,
                allow_text: true,
            }],
            deny_text: false,
            reply: Responder::new(sender),
        };
        let view = RequestView::from(&request);
        self.events.send(CliEvent::Request(request)).unwrap();
        (view, receiver)
    }

    fn answer(self, text: &str) {
        self.reply
            .send(Ok(CliReply {
                text: text.into(),
                session_id: format!("{}-session", self.request.model),
                context_now: None,
                context_max: None,
            }))
            .unwrap();
    }
}

impl Backend for Fake {
    async fn send(
        &self,
        request: CliRequest,
        events: mpsc::UnboundedSender<CliEvent>,
    ) -> Result<CliReply, CliError> {
        let (reply, wait) = oneshot::channel();
        self.calls
            .send(Call {
                request,
                reply,
                events,
            })
            .unwrap();
        wait.await.unwrap()
    }

    async fn close(&self, session_id: &str) {
        let _ = self.closed.send(session_id.to_owned());
    }

    async fn models(&self, company: Company) -> Result<Vec<String>, CliError> {
        if company == Company::Google
            && let Some(checks) = &self.google_checks
        {
            let (result, wait) = oneshot::channel();
            checks.send(result).unwrap();
            return wait.await.unwrap();
        }
        let models: &[_] = match company {
            Company::Anthropic => config::CLAUDE_MODELS,
            Company::OpenAI => &["gpt-6.3-astra", "gpt-6.2-sol"],
            Company::Google => &[
                "gemini-pro-orchestrator",
                "gemini-4-neon",
                "gemini-4-carbon",
            ],
        };
        Ok(models.iter().map(|model| (*model).into()).collect())
    }
}

struct Fixture {
    commands: mpsc::Sender<Cmd>,
    events: mpsc::Receiver<Event>,
    room: Arc<Mutex<Room>>,
    calls: mpsc::UnboundedReceiver<Call>,
    closed: mpsc::UnboundedReceiver<String>,
    root: PathBuf,
    files: SharedRoomFiles,
}

impl Fixture {
    fn new(room: Room) -> Self {
        Self::with_google_checks(room, None)
    }

    fn with_google_checks(
        room: Room,
        google_checks: Option<mpsc::UnboundedSender<GoogleCheck>>,
    ) -> Self {
        Self::spawn(room, google_checks, true)
    }

    fn spawn(
        room: Room,
        google_checks: Option<mpsc::UnboundedSender<GoogleCheck>>,
        saved: bool,
    ) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "perch-engine-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let (calls_tx, calls) = mpsc::unbounded_channel();
        let (closed_tx, closed) = mpsc::unbounded_channel();
        let store = Store::new(root.clone(), &root.join("launch"));
        if saved {
            store.save(&room).unwrap();
        }
        let files = crate::store::RoomFiles::shared(saved);
        let (commands, events, room) = Engine::spawn_with_files(
            Arc::new(Fake {
                calls: calls_tx,
                closed: closed_tx,
                google_checks,
            }),
            room,
            files.clone(),
            store,
            root.join("launch"),
        );
        Self {
            commands,
            events,
            room,
            calls,
            closed,
            root,
            files,
        }
    }

    fn store(&self) -> Store {
        Store::new(self.root.clone(), &self.root.join("launch"))
    }

    async fn input(&self, text: &str) {
        self.commands
            .send(Cmd::UserInput(text.into(), Vec::new()))
            .await
            .unwrap();
    }

    async fn expect(&mut self, event: Event) {
        if matches!(event, Event::Commands { .. }) {
            assert_eq!(self.next_without_lifecycle().await, Some(event));
            return;
        }
        loop {
            let next = self.next_without_lifecycle().await;
            if matches!(next, Some(Event::Commands { .. })) {
                continue;
            }
            assert_eq!(next, Some(event));
            return;
        }
    }

    async fn expect_exact(&mut self, event: Event) {
        assert_eq!(self.events.recv().await, Some(event));
    }

    async fn next_without_lifecycle(&mut self) -> Option<Event> {
        loop {
            let event = self.events.recv().await;
            if !matches!(event, Some(Event::TurnStart { .. } | Event::TurnEnd { .. })) {
                return event;
            }
        }
    }

    async fn answer(&self, id: u64, answer: RequestAnswer) {
        self.commands
            .send(Cmd::Answer { id, answer })
            .await
            .unwrap();
    }

    async fn call(&mut self) -> Call {
        self.calls.recv().await.unwrap()
    }

    async fn expect_tool_started(&mut self, from: u32, id: &str, label: &str) {
        self.expect(Event::ToolStarted {
            from,
            id: id.into(),
            label: label.into(),
        })
        .await;
    }

    async fn expect_tool_line(&mut self, from: u32, tool: Option<&str>, line: &ToolLine) {
        self.expect(Event::ToolLine {
            from,
            tool: tool.map(str::to_owned),
            line: line.clone(),
        })
        .await;
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn harness_request(id: u64, from: u32, request: RequestView) -> PendingView {
    PendingView {
        id,
        from,
        body: PendingViewBody::Harness(request),
    }
}

fn forward_request(id: u64, from: u32, to: u32) -> PendingView {
    PendingView {
        id,
        from,
        body: PendingViewBody::Forward { to },
    }
}

fn two_ais() -> Room {
    let mut room = Room::new("test");
    room.add_participant(Company::Anthropic, "opus", "high");
    room.add_participant(Company::OpenAI, "gpt-6", "medium");
    room
}

#[tokio::test]
async fn attachments_reach_request() {
    let mut fixture = Fixture::new(two_ais());
    let text = "[file #1] [image #2]";
    let paths = vec![
        fixture.root.join("note.txt"),
        fixture.root.join("image.png"),
    ];
    fixture
        .commands
        .send(Cmd::UserInput(format!("@claude {text}"), paths.clone()))
        .await
        .unwrap();
    let call = fixture.call().await;
    assert!(call.request.message.ends_with(text));
    assert_eq!(call.request.attachments, paths);
    let room = fixture.store().load("test").unwrap().unwrap();
    assert_eq!(room.messages[0].body, text);
    assert_eq!(room.messages[0].attachments, paths);

    call.answer("@gpt [image #2]");
    let forwarded = fixture.call().await;
    assert!(forwarded.request.message.contains("[image #2]"));
    assert!(forwarded.request.attachments.is_empty());
    forwarded.answer("확인");

    fixture.input("/send U1 @gpt").await;
    let resent = fixture.call().await;
    assert!(resent.request.message.contains(text));
    assert!(resent.request.attachments.is_empty());
    resent.answer("확인");
}

#[tokio::test]
async fn attach_closes_session_and_emits_event() {
    let mut room = two_ais();
    room.participants[0].session_id = Some("claude-session".into());
    let mut fixture = Fixture::new(room);
    fixture.input("/attach @claude").await;
    fixture
        .expect(Event::Attach {
            from: 1,
            company: Company::Anthropic,
            session_id: "claude-session".into(),
            workdir: fixture.root.join("launch"),
        })
        .await;
    assert_eq!(fixture.closed.try_recv().unwrap(), "claude-session");
}

#[tokio::test]
async fn attach_refuses_busy_or_sessionless() {
    let mut room = two_ais();
    room.participants[0].session_id = Some("claude-session".into());
    let mut fixture = Fixture::new(room);
    fixture.input("/attach @gpt").await;
    fixture
        .expect(Event::System("gpt는 아직 세션이 없습니다".into()))
        .await;
    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    let call = fixture.call().await;
    fixture.input("/attach @claude").await;
    fixture
        .expect(Event::System("claude가 답하는 중입니다".into()))
        .await;
    assert!(fixture.closed.try_recv().is_err());
    call.answer("답");
    fixture.expect(Event::Message(4)).await;
    fixture.expect(Event::Busy(vec![])).await;
}

#[tokio::test]
async fn send_after_attach_resumes_same_session() {
    let mut room = two_ais();
    room.participants[1].session_id = Some("gpt-session".into());
    let mut fixture = Fixture::new(room);
    fixture.input("/attach @gpt").await;
    fixture
        .expect(Event::Attach {
            from: 2,
            company: Company::OpenAI,
            session_id: "gpt-session".into(),
            workdir: fixture.root.join("launch"),
        })
        .await;
    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    fixture.call().await.answer("@gpt 확인해 줘");
    fixture.expect(Event::Message(2)).await;
    fixture
        .expect(Event::System("claude → @gpt 전달함".into()))
        .await;
    fixture.expect(Event::Busy(vec![])).await;
    assert!(fixture.calls.try_recv().is_err());

    fixture.commands.send(Cmd::Detached(2)).await.unwrap();
    fixture.expect(Event::Busy(vec![2])).await;
    let forwarded = fixture.call().await;
    assert_eq!(forwarded.request.session_id.as_deref(), Some("gpt-session"));
    forwarded.answer("확인했어");
    fixture.expect(Event::Message(4)).await;
    fixture.expect(Event::Busy(vec![])).await;
}

fn tool_line(text: &str, result: Option<&str>) -> ToolLine {
    ToolLine {
        kind: ToolKind::Tool,
        text: text.into(),
        result: result.map(str::to_owned),
    }
}

#[tokio::test]
async fn streams_text_and_tool_ids_in_order() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect_exact(Event::TurnStart { from: 2 }).await;
    fixture.expect_exact(Event::Busy(vec![2])).await;
    let call = fixture.call().await;

    call.text("답");
    fixture
        .expect_exact(Event::Text {
            from: 2,
            text: "답".into(),
        })
        .await;
    call.start_tool("first", "파일 읽기");
    fixture.expect_tool_started(2, "first", "파일 읽기").await;
    call.start_tool("second", "파일 검색");
    fixture.expect_tool_started(2, "second", "파일 검색").await;
    call.start_tool("third", "다른 파일 읽기");
    fixture
        .expect_tool_started(2, "third", "다른 파일 읽기")
        .await;

    call.finish_tool("third", "2줄");
    let third = tool_line("다른 파일 읽기", Some("2줄"));
    fixture.expect_tool_line(2, Some("third"), &third).await;

    let commentary = ToolLine {
        kind: ToolKind::Commentary,
        text: "내용을 확인했습니다.".into(),
        result: None,
    };
    let first = tool_line("파일 읽기", Some("3줄"));
    let second = tool_line("파일 검색", None);
    call.commentary(&commentary.text);
    call.finish_tool("first", "3줄");
    call.text("답변");
    call.answer("답변");
    fixture.expect_tool_line(2, None, &commentary).await;
    fixture.expect_tool_line(2, Some("first"), &first).await;
    fixture
        .expect_exact(Event::Text {
            from: 2,
            text: "답변".into(),
        })
        .await;
    fixture.expect_tool_line(2, Some("second"), &second).await;
    fixture.expect_exact(Event::Message(2)).await;
    fixture.expect_exact(Event::TurnEnd { from: 2 }).await;
    fixture.expect(Event::Busy(vec![])).await;

    let stored = fixture.store().load("test").unwrap().unwrap();
    assert!(stored.message_by_no(User(1)).unwrap().tools.is_empty());
    let reply = stored.message_by_no(Ai(1)).unwrap();
    assert_eq!(reply.tools, [third, commentary, first, second]);
}

#[tokio::test]
async fn reports_interrupted_tools_without_saving_a_failed_chat() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    let call = fixture.call().await;

    call.start_tool("finished", "검색");
    fixture.expect_tool_started(1, "finished", "검색").await;
    call.finish_tool("finished", "1줄");
    fixture
        .expect_tool_line(1, Some("finished"), &tool_line("검색", Some("1줄")))
        .await;
    call.start_tool("unfinished", "읽기");
    fixture.expect_tool_started(1, "unfinished", "읽기").await;
    call.reply.send(Err(CliError::Timeout)).unwrap();
    fixture
        .expect_tool_line(1, Some("unfinished"), &tool_line("읽기", Some("중단됨")))
        .await;
    fixture
        .expect(Event::System(
            "claude: CLI 응답 시간이 초과되었습니다".into(),
        ))
        .await;
    fixture.expect(Event::Busy(vec![])).await;

    let stored = fixture.store().load("test").unwrap().unwrap();
    assert_eq!(stored.messages.len(), 2);
    assert!(stored.messages[0].tools.is_empty());
}

#[tokio::test]
async fn cancel_closes_each_active_tool_and_discards_late_events() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    let first = fixture.call().await;
    let second = fixture.call().await;
    let (claude, gpt) = if first.request.company == Company::Anthropic {
        (first, second)
    } else {
        (second, first)
    };
    claude.start_tool("first", "검색");
    fixture.expect_tool_started(1, "first", "검색").await;
    claude.start_tool("second", "읽기");
    fixture.expect_tool_started(1, "second", "읽기").await;
    gpt.start_tool("first", "명령");
    fixture.expect_tool_started(2, "first", "명령").await;

    fixture.commands.send(Cmd::Cancel).await.unwrap();
    fixture
        .expect_tool_line(1, Some("first"), &tool_line("검색", Some("취소됨")))
        .await;
    fixture
        .expect_tool_line(1, Some("second"), &tool_line("읽기", Some("취소됨")))
        .await;
    fixture
        .expect_tool_line(2, Some("first"), &tool_line("명령", Some("취소됨")))
        .await;
    fixture.expect(Event::System("취소함".into())).await;
    fixture.expect(Event::Busy(vec![])).await;

    fixture.input("@gpt 새 질문").await;
    fixture.expect(Event::Message(3)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let next = fixture.call().await;
    assert!(
        gpt.events
            .send(CliEvent::Commentary("늦은 설명".into()))
            .is_err()
    );
    next.answer("새 답");
    fixture.expect(Event::Message(4)).await;
    fixture.expect(Event::Busy(vec![])).await;
    let stored = fixture.store().load("test").unwrap().unwrap();
    assert_eq!(stored.messages.len(), 4);
    assert!(
        stored
            .messages
            .iter()
            .all(|message| message.tools.is_empty())
    );
}

#[tokio::test]
async fn ignores_tool_events_from_native_compaction() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("/compact @claude").await;
    fixture.expect_exact(Event::Busy(vec![1])).await;
    let call = fixture.call().await;
    call.start_tool("compact", "압축");
    call.finish_tool("compact", "완료");
    call.commentary("압축 설명");
    call.text("압축 결과");
    call.answer("압축 결과");
    fixture
        .expect_exact(Event::System("claude 압축함".into()))
        .await;
    fixture.expect_exact(Event::Busy(vec![])).await;
}

#[tokio::test]
async fn queued_turn_ends_before_next_starts() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt 첫 질문").await;
    fixture.expect_exact(Event::Message(1)).await;
    fixture.expect_exact(Event::TurnStart { from: 2 }).await;
    fixture.expect_exact(Event::Busy(vec![2])).await;
    let first = fixture.call().await;
    fixture.input("@gpt 다음 질문").await;
    fixture.expect_exact(Event::Message(2)).await;
    first.answer("첫 답");
    fixture.expect_exact(Event::Message(3)).await;
    fixture.expect_exact(Event::TurnEnd { from: 2 }).await;
    fixture.expect_exact(Event::TurnStart { from: 2 }).await;
    fixture.call().await.answer("다음 답");
    fixture.expect_exact(Event::Message(4)).await;
    fixture.expect_exact(Event::TurnEnd { from: 2 }).await;
    fixture.expect_exact(Event::Busy(vec![])).await;
}

#[tokio::test]
async fn resume_retry_discards_failed_chat_and_summary_tools() {
    let mut room = two_ais();
    let gpt = &mut room.participants[1];
    gpt.model = "gpt-6.2-sol".into();
    gpt.session_id = Some("old".into());
    let mut fixture = Fixture::new(room);
    fixture.input("/effort @gpt high").await;
    fixture
        .expect(Event::System("gpt effort: high".into()))
        .await;
    fixture.input("@gpt 질문").await;
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![2])).await;

    let first_attempt = fixture.call().await;
    first_attempt.start_tool("read", "첫 시도");
    fixture.expect_tool_started(2, "read", "첫 시도").await;
    first_attempt
        .reply
        .send(Err(CliError::ResumeFailed))
        .unwrap();
    fixture
        .expect_tool_line(2, Some("read"), &tool_line("첫 시도", Some("중단됨")))
        .await;

    fixture.expect_exact(Event::TurnEnd { from: 2 }).await;
    let summary = fixture.call().await;
    assert_eq!(summary.request.message, config::SUMMARY_REQUEST);
    summary.start_tool("read", "요약 도구");
    summary.finish_tool("read", "1줄");
    summary.commentary("요약 설명");
    summary.text("요약");
    summary.answer("요약");
    fixture.expect_exact(Event::Message(3)).await;
    fixture
        .expect(Event::System("gpt 세션을 새로 시작했습니다".into()))
        .await;

    let retry = fixture.call().await;
    retry.start_tool("read", "재시도");
    fixture.expect_tool_started(2, "read", "재시도").await;
    retry.finish_tool("read", "2줄");
    retry.answer("답");
    let line = tool_line("재시도", Some("2줄"));
    fixture.expect_tool_line(2, Some("read"), &line).await;
    fixture.expect(Event::Message(5)).await;
    fixture.expect(Event::Busy(vec![])).await;

    let stored = fixture.store().load("test").unwrap().unwrap();
    assert!(stored.message_by_no(Ai(1)).unwrap().tools.is_empty());
    assert_eq!(stored.message_by_no(Ai(2)).unwrap().tools, [line]);
}

#[tokio::test]
async fn broadcasts_original_text_and_records_only_completed_replies() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("  질문 @gpt  ").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1, 2])).await;

    let first = fixture.call().await;
    let second = fixture.call().await;
    let (claude, gpt) = if first.request.company == Company::Anthropic {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(gpt.request.message, "[수신: claude, gpt]\n  질문 @gpt  ");
    gpt.answer("빠른 답");
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    claude.answer("늦은 답");
    fixture.expect(Event::Message(3)).await;
    fixture.expect(Event::Busy(vec![])).await;

    let stored = fixture.store().load("test").unwrap().unwrap();
    assert_eq!(
        stored.messages[0].kind,
        MessageKind::User {
            no: 1,
            targets: vec![1, 2],
            tagged: false,
        }
    );
    assert_eq!(stored.messages[1].body, "빠른 답");
    assert_eq!(stored.messages[2].body, "늦은 답");
    assert!(fixture.calls.try_recv().is_err());
}

#[tokio::test]
async fn leading_tags_select_and_unknown_name_rejects_entire_message() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt @claude, 보낼 수 없는 질문").await;
    fixture
        .expect(Event::System("없는 참여자: claude,".into()))
        .await;
    fixture.input("@gpt @gpt 질문 @claude").await;
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let call = fixture.call().await;
    assert_eq!(call.request.company, Company::OpenAI);
    assert_eq!(call.request.message, "질문 @claude");
    call.answer("답");
    fixture.expect(Event::Message(3)).await;
    fixture.expect(Event::Busy(vec![])).await;
    assert!(fixture.calls.try_recv().is_err());
}

#[tokio::test]
async fn waits_for_previous_reply_and_uses_current_session_and_pending_notices() {
    let mut room = two_ais();
    room.rename("gpt", "reviewer").unwrap();
    let notices = room
        .find_by_name("claude")
        .unwrap()
        .pending_notices
        .join("\n");
    let mut fixture = Fixture::new(room);
    fixture.input("@claude 첫 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    let call = fixture.call().await;
    assert_eq!(
        call.request.guidance,
        Some(config::guidance(&["claude", "reviewer"]))
    );
    assert_eq!(call.request.message, format!("{notices}\n\n첫 질문"));
    // CLIs run where the user launched the app, not in the room's storage folder.
    assert_eq!(call.request.workdir, fixture.root.join("launch"));
    fixture.input("@claude 둘째 질문").await;
    fixture.expect(Event::Message(2)).await;
    assert!(fixture.calls.try_recv().is_err());

    call.reply
        .send(Ok(CliReply {
            text: "첫 답".into(),
            session_id: "resume".into(),
            context_now: Some(123),
            context_max: Some(456),
        }))
        .unwrap();
    fixture.expect(Event::Message(3)).await;
    let call = fixture.call().await;
    assert_eq!(call.request.session_id.as_deref(), Some("resume"));
    assert_eq!(call.request.guidance, None);
    assert_eq!(call.request.message, "둘째 질문");
    call.answer("둘째 답");
    fixture.expect(Event::Message(4)).await;
    fixture.expect(Event::Busy(vec![])).await;
    let room = fixture.room.lock().unwrap();
    let ai = room.find_by_name("claude").unwrap();
    assert!(ai.pending_notices.is_empty());
    assert_eq!((ai.context_now, ai.context_max), (Some(123), Some(456)));
}

#[tokio::test]
async fn reports_cli_error_and_runs_next_job_without_waiting_for_other_ai() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@claude 오류").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    let failing = fixture.call().await;

    fixture.input("두 번째").await;
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    let other = fixture.call().await;
    assert_eq!(other.request.company, Company::OpenAI);
    failing
        .reply
        .send(Err(CliError::Failed("첫 줄\n둘째 줄".into())))
        .unwrap();
    fixture
        .expect(Event::System(
            "claude: CLI 실행에 실패했습니다: 첫 줄".into(),
        ))
        .await;
    let next = fixture.call().await;
    assert_eq!(next.request.company, Company::Anthropic);
    other.answer("GPT 답");
    fixture.expect(Event::Message(4)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    next.answer("Claude 답");
    fixture.expect(Event::Message(5)).await;
    fixture.expect(Event::Busy(vec![])).await;
}

#[tokio::test]
async fn reports_missing_participants_and_unimplemented_commands() {
    let mut fixture = Fixture::new(Room::new("test"));
    fixture.input("질문").await;
    fixture
        .expect(Event::System("참여 AI가 없습니다. /add로 넣으세요".into()))
        .await;
    for command in ["/unknown", "/fwd 1 @claude"] {
        fixture.input(command).await;
        fixture.expect(Event::System("아직 없는 명령".into())).await;
    }
    assert!(
        fixture
            .room
            .lock()
            .unwrap()
            .messages
            .iter()
            .all(|message| message.kind == MessageKind::System)
    );
}

#[tokio::test]
async fn forwards_whole_reply_to_valid_targets_only() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    let body = "본문\n@claude @없는이름, @gpt. @gpt";
    fixture.call().await.answer(body);
    fixture.expect(Event::Message(2)).await;
    fixture
        .expect(Event::System("claude → @gpt 전달함".into()))
        .await;
    fixture.expect(Event::Busy(vec![2])).await;

    let call = fixture.call().await;
    assert_eq!(call.request.company, Company::OpenAI);
    assert_eq!(call.request.message, format!("[claude의 메시지]\n{body}"));
    call.answer("답");
    fixture.expect(Event::Message(4)).await;
    fixture.expect(Event::Busy(vec![])).await;
    let room = fixture.room.lock().unwrap();
    assert!(matches!(
        &room.message_by_no(Ai(1)).unwrap().kind,
        MessageKind::Ai { forward_to, .. } if forward_to == &[2]
    ));
}

#[tokio::test]
async fn counts_chain_per_user_message_even_when_queues_overlap() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@claude 첫 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    let first = fixture.call().await;
    fixture.input("@claude 다음 질문").await;
    fixture.expect(Event::Message(2)).await;

    first.answer("@gpt 첫 전달");
    fixture.expect(Event::Message(3)).await;
    fixture
        .expect(Event::System("claude → @gpt 전달함".into()))
        .await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    let call1 = fixture.call().await;
    let call2 = fixture.call().await;
    let (second, first_forward) = if call1.request.company == Company::Anthropic {
        (call1, call2)
    } else {
        (call2, call1)
    };
    assert_eq!(second.request.message, "다음 질문");
    first_forward.answer("@claude 두 번째 전달");
    fixture.expect(Event::Message(5)).await;
    fixture
        .expect(Event::System("gpt → @claude 전달함".into()))
        .await;
    fixture.expect(Event::Busy(vec![1])).await;

    second.answer("별도 답변");
    fixture.expect(Event::Message(7)).await;
    let queued_forward = fixture.call().await;
    assert_eq!(
        queued_forward.request.message,
        "[gpt의 메시지]\n@claude 두 번째 전달"
    );
    queued_forward.answer("@gpt 세 번째 전달");
    fixture.expect(Event::Message(8)).await;
    fixture
        .expect(Event::System("claude → @gpt 전달함".into()))
        .await;
    fixture.expect(Event::Busy(vec![2])).await;

    fixture.call().await.answer("@claude 네 번째 전달");
    fixture.expect(Event::Message(10)).await;
    fixture
        .expect(Event::System("gpt → @claude 제한 도달, 전달 안 됨".into()))
        .await;
    fixture.expect(Event::Busy(vec![])).await;
    assert!(fixture.calls.try_recv().is_err());

    fixture.input("@claude 새 질문").await;
    fixture.expect(Event::Message(12)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    fixture.call().await.answer("@gpt 새 전달");
    fixture.expect(Event::Message(13)).await;
    fixture
        .expect(Event::System("claude → @gpt 전달함".into()))
        .await;
    fixture.expect(Event::Busy(vec![2])).await;
    fixture.call().await.answer("끝");
    fixture.expect(Event::Message(15)).await;
    fixture.expect(Event::Busy(vec![])).await;
}

#[tokio::test]
async fn unlimited_forwarding_continues_past_default_limit() {
    let mut room = two_ais();
    room.limit = None;
    let mut fixture = Fixture::new(room);
    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;

    for i in 0..4 {
        let (from, to, id) = if i % 2 == 0 {
            ("claude", "gpt", 2)
        } else {
            ("gpt", "claude", 1)
        };
        fixture.call().await.answer(&format!("@{to}"));
        fixture.expect(Event::Message(2 * i + 2)).await;
        fixture
            .expect(Event::System(format!("{from} → @{to} 전달함")))
            .await;
        fixture.expect(Event::Busy(vec![id])).await;
    }
    fixture.call().await.answer("끝");
    fixture.expect(Event::Message(10)).await;
    fixture.expect(Event::Busy(vec![])).await;
}

#[tokio::test]
async fn applies_limit_to_each_target_and_keeps_all_targets_in_reply() {
    let mut room = two_ais();
    room.add_participant(Company::Google, "gemini", "low");
    room.limit = Some(1);
    let mut fixture = Fixture::new(room);
    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    fixture.call().await.answer("@gemini @gpt");
    fixture.expect(Event::Message(2)).await;
    fixture
        .expect(Event::System("claude → @gemini 전달함".into()))
        .await;
    fixture
        .expect(Event::System("claude → @gpt 제한 도달, 전달 안 됨".into()))
        .await;
    fixture.expect(Event::Busy(vec![3])).await;
    assert!(matches!(
        &fixture.room.lock().unwrap().message_by_no(Ai(1)).unwrap().kind,
        MessageKind::Ai { forward_to, .. } if forward_to == &[3, 2]
    ));
    let call = fixture.call().await;
    assert_eq!(call.request.company, Company::Google);
    call.answer("답");
    fixture.expect(Event::Message(5)).await;
    fixture.expect(Event::Busy(vec![])).await;
}

#[tokio::test]
async fn rejects_only_current_confirmation_and_charges_limit_on_acceptance() {
    let mut room = two_ais();
    room.add_participant(Company::Google, "gemini", "low");
    room.mode = Mode::Confirm;
    room.limit = Some(1);
    let mut fixture = Fixture::new(room);
    fixture.input("@gpt 다른 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let gpt = fixture.call().await;

    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    fixture.call().await.answer("@gpt @gemini");
    fixture.expect(Event::Message(3)).await;
    fixture
        .expect(Event::Requests(vec![
            forward_request(1, 1, 2),
            forward_request(2, 1, 3),
        ]))
        .await;
    fixture.expect(Event::Busy(vec![2])).await;

    fixture.answer(1, RequestAnswer::Reject).await;
    fixture
        .expect(Event::System("claude → @gpt 거절함, 전달 안 됨".into()))
        .await;
    fixture
        .expect(Event::Requests(vec![forward_request(2, 1, 3)]))
        .await;
    gpt.answer("다른 답변");
    fixture.expect(Event::Message(5)).await;
    fixture.expect(Event::Busy(vec![])).await;

    fixture
        .answer(2, RequestAnswer::Option("forward".into()))
        .await;
    fixture
        .expect(Event::System("claude → @gemini 전달함".into()))
        .await;
    fixture.expect(Event::Requests(vec![])).await;
    fixture.expect(Event::Busy(vec![3])).await;
    fixture.call().await.answer("@gpt");
    fixture.expect(Event::Message(7)).await;
    fixture
        .expect(Event::Requests(vec![forward_request(3, 3, 2)]))
        .await;
    fixture.expect(Event::Busy(vec![])).await;
    fixture
        .answer(3, RequestAnswer::Option("forward".into()))
        .await;
    fixture
        .expect(Event::System("gemini → @gpt 제한 도달, 전달 안 됨".into()))
        .await;
    fixture.expect(Event::Requests(vec![])).await;
    assert!(fixture.calls.try_recv().is_err());
}

#[tokio::test]
async fn overlapping_user_messages_each_get_their_own_forward_allowance() {
    let mut room = two_ais();
    room.limit = Some(1);
    let mut fixture = Fixture::new(room);
    fixture.input("@claude 첫 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    let first = fixture.call().await;
    fixture.input("@claude 둘째 질문").await;
    fixture.expect(Event::Message(2)).await;

    first.answer("@gpt 첫 답");
    fixture.expect(Event::Message(3)).await;
    fixture
        .expect(Event::System("claude → @gpt 전달함".into()))
        .await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    let call1 = fixture.call().await;
    let call2 = fixture.call().await;
    let (first_forward, second) = if call1.request.company == Company::OpenAI {
        (call1, call2)
    } else {
        (call2, call1)
    };
    second.answer("@gpt 둘째 답");
    fixture.expect(Event::Message(5)).await;
    fixture
        .expect(Event::System("claude → @gpt 전달함".into()))
        .await;
    fixture.expect(Event::Busy(vec![2])).await;
    first_forward.answer("첫 답 검토");
    fixture.expect(Event::Message(7)).await;
    let second_forward = fixture.call().await;
    assert_eq!(
        second_forward.request.message,
        "[claude의 메시지]\n@gpt 둘째 답"
    );
    second_forward.answer("둘째 답 검토");
    fixture.expect(Event::Message(8)).await;
    fixture.expect(Event::Busy(vec![])).await;
}

#[tokio::test]
async fn cancel_aborts_running_jobs_and_discards_queued_forward_and_user_jobs() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt 진행 중").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let mut gpt = fixture.call().await;

    fixture.input("@claude 전달 요청").await;
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    fixture.call().await.answer("@gpt 이미 기록한 답");
    fixture.expect(Event::Message(3)).await;
    fixture
        .expect(Event::System("claude → @gpt 전달함".into()))
        .await;
    fixture.expect(Event::Busy(vec![2])).await;

    fixture.input("@gpt 대기 중").await;
    fixture.expect(Event::Message(5)).await;
    fixture.input("@claude 또 진행 중").await;
    fixture.expect(Event::Message(6)).await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    let mut claude = fixture.call().await;

    fixture.commands.send(Cmd::Cancel).await.unwrap();
    fixture
        .expect(Event::System("claude → @gpt 취소됨".into()))
        .await;
    fixture.expect(Event::System("취소함".into())).await;
    fixture.expect(Event::Busy(vec![])).await;
    gpt.reply.closed().await;
    claude.reply.closed().await;
    assert!(fixture.calls.try_recv().is_err());
    assert_eq!(
        fixture
            .room
            .lock()
            .unwrap()
            .message_by_no(Ai(1))
            .unwrap()
            .body,
        "@gpt 이미 기록한 답"
    );

    fixture.commands.send(Cmd::Cancel).await.unwrap();
    fixture.input("@gpt 새 질문").await;
    fixture.expect(Event::Message(9)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let call = fixture.call().await;
    assert_eq!(call.request.company, Company::OpenAI);
    assert_eq!(call.request.message, "새 질문");
    call.answer("새 답");
    fixture.expect(Event::Message(10)).await;
    fixture.expect(Event::Busy(vec![])).await;
}

#[tokio::test]
async fn cancel_discards_current_and_waiting_confirmations_without_running_jobs() {
    let mut room = two_ais();
    room.add_participant(Company::Google, "gemini", "low");
    room.mode = Mode::Confirm;
    let mut fixture = Fixture::new(room);
    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    fixture.call().await.answer("@gpt @gemini 답");
    fixture.expect(Event::Message(2)).await;
    fixture
        .expect(Event::Requests(vec![
            forward_request(1, 1, 2),
            forward_request(2, 1, 3),
        ]))
        .await;
    fixture.expect(Event::Busy(vec![])).await;

    fixture.commands.send(Cmd::Cancel).await.unwrap();
    fixture.expect(Event::Requests(vec![])).await;
    fixture
        .expect(Event::System("claude → @gpt 취소됨".into()))
        .await;
    fixture
        .expect(Event::System("claude → @gemini 취소됨".into()))
        .await;
    fixture.expect(Event::System("취소함".into())).await;
    fixture
        .answer(1, RequestAnswer::Option("forward".into()))
        .await;

    fixture.input("@claude 새 질문").await;
    fixture.expect(Event::Message(6)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    fixture.call().await.answer("@gemini 새 답");
    fixture.expect(Event::Message(7)).await;
    fixture
        .expect(Event::Requests(vec![forward_request(3, 1, 3)]))
        .await;
    fixture.expect(Event::Busy(vec![])).await;
    assert!(fixture.calls.try_recv().is_err());
}

#[tokio::test]
async fn reports_save_failure_and_preserves_corrupt_room_file() {
    let mut room = Room::new("test");
    room.add_participant(Company::OpenAI, "gpt-6", "medium");
    let mut fixture = Fixture::new(room);
    let directory = fixture.store().room_dir("test").unwrap();
    fs::create_dir_all(&directory).unwrap();
    let file = directory.join("room.json");
    fs::write(&file, "broken").unwrap();

    fixture.input("질문").await;
    fixture.expect(Event::Message(1)).await;
    let event = fixture.next_without_lifecycle().await;
    assert!(matches!(event, Some(Event::System(text)) if text.starts_with("방 저장 실패:")));
    fixture.expect(Event::Busy(vec![1])).await;
    fixture.call().await.answer("답");
    fixture.expect(Event::Message(2)).await;
    let event = fixture.next_without_lifecycle().await;
    assert!(matches!(event, Some(Event::System(text)) if text.starts_with("방 저장 실패:")));
    fixture.expect(Event::Busy(vec![])).await;

    assert_eq!(fs::read_to_string(file).unwrap(), "broken");
    assert_eq!(
        fixture
            .room
            .lock()
            .unwrap()
            .message_by_no(Ai(1))
            .unwrap()
            .body,
        "답"
    );
}

#[tokio::test]
async fn commands_manage_participants_and_room_settings() {
    let mut fixture = Fixture::new(Room::new("test"));
    fixture.input("/add").await;
    fixture.input("/add codex gpt-6.3-astra max").await;
    fixture.expect(Event::System("gpt 참여".into())).await;
    fixture.input("/add anthropic invalid high").await;
    fixture
        .expect(Event::System("/add <회사> <모델> <effort>".into()))
        .await;
    fixture.input("/add agy gemini-4-neon -").await;
    fixture
        .expect(Event::System("/add <회사> <모델> <effort>".into()))
        .await;
    fixture.input("/add google gemini-pro-orchestrator -").await;
    fixture.expect(Event::System("gemini 참여".into())).await;
    fixture.input("/rename gpt reviewer").await;
    fixture.expect(Event::Redraw).await;
    fixture.input("/who").await;
    fixture
        .expect(Event::System(
            "reviewer · OpenAI · gpt-6.3-astra · max · 세션 없음".into(),
        ))
        .await;
    fixture
        .expect(Event::System(
            "gemini · Google · gemini-pro-orchestrator · - · 세션 없음".into(),
        ))
        .await;
    fixture.input("/mode confirm").await;
    fixture
        .expect(Event::System("전달 모드: confirm".into()))
        .await;
    fixture.input("/limit 0").await;
    fixture.expect(Event::System("/limit <n>|off".into())).await;
    fixture.input("/limit off").await;
    fixture.expect(Event::System("전달 제한: off".into())).await;
    fixture.input("/kick gemini").await;
    fixture.expect(Event::System("gemini 나감".into())).await;
    fixture.input("/name .bad").await;
    fixture
        .expect(Event::System("잘못된 방 이름: \".bad\"".into()))
        .await;
    fixture.input("/name 회의").await;
    fixture.expect(Event::System("방 이름: 회의".into())).await;
    assert_eq!(fixture.room.lock().unwrap().name, "회의");

    let store = fixture.store();
    assert_eq!(store.load("test").unwrap(), None);
    let room = store.load("회의").unwrap().unwrap();
    assert_eq!(room.mode, Mode::Confirm);
    assert_eq!(room.limit, None);
    assert_eq!(room.removed[0].effort, "");
    assert!(
        room.messages
            .iter()
            .all(|message| message.kind == MessageKind::System)
    );
}

#[tokio::test]
async fn commands_clear_in_queue_order_and_kick_aborts_active_work() {
    let mut room = two_ais();
    room.participants[0].session_id = Some("old".into());
    room.participants[0].context_now = Some(55);
    let mut fixture = Fixture::new(room);

    fixture.input("@claude 먼저").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    let call = fixture.call().await;
    assert_eq!(call.request.session_id.as_deref(), Some("old"));

    fixture.input("/clear @claude @missing").await;
    fixture
        .expect(Event::System("/clear [@이름...]".into()))
        .await;
    fixture.input("/clear @claude").await;
    fixture.expect(Event::ClearScreen).await;
    fixture.input("@claude 다음").await;
    fixture.expect(Event::Message(3)).await;
    call.answer("이전 세션의 답");
    fixture.expect(Event::Message(4)).await;
    fixture
        .expect(Event::System("claude 세션 새로 시작".into()))
        .await;

    let mut call = fixture.call().await;
    assert_eq!(call.request.session_id, None);
    assert!(call.request.guidance.is_some());
    assert_eq!(call.request.message, "다음");
    fixture.input("@claude 대기").await;
    fixture.expect(Event::Message(6)).await;
    fixture.input("/kick claude").await;
    fixture.expect(Event::System("claude 나감".into())).await;
    fixture.expect(Event::Busy(vec![])).await;
    call.reply.closed().await;
    assert!(fixture.calls.try_recv().is_err());
    let room = fixture.room.lock().unwrap();
    assert_eq!(room.removed[0].context_now, None);
    assert_eq!(room.messages.len(), 7);
}

#[tokio::test]
async fn commands_send_and_copy_bundle_history_and_handle_invalid_numbers() {
    let mut room = two_ais();
    room.push_user("질문", vec![1, 2], false);
    room.push_system("시스템 알림");
    room.push_ai(1, "  원문\n답  ", vec![]);
    let mut fixture = Fixture::new(room);
    for command in [
        "/send 1",
        "/send 1 @claude @missing",
        "/send 8 @claude",
        "/send 1~4000000000 @claude",
        "/send 1 코멘트 @claude",
    ] {
        fixture.input(command).await;
        fixture
            .expect(Event::System("/send <번호들> @이름... [코멘트]".into()))
            .await;
    }
    for command in ["/copy 9", "/copy 1~4000000000", "/copy"] {
        fixture.input(command).await;
        fixture.expect(Event::System("/copy <번호들>".into())).await;
    }
    fixture.input("/copy 1").await;
    fixture.expect(Event::Copy("  원문\n답  ".into())).await;
    fixture.input("/copy 1 U1").await;
    fixture
        .expect(Event::Copy(
            "[#U1 사용자]\n질문\n\n[#1 claude]\n  원문\n답  ".into(),
        ))
        .await;
    fixture
        .input("/send 1 U1~U1 @gpt @gpt @claude 확인해줘")
        .await;
    fixture
        .expect(Event::System("#U1, #1 → gpt, claude 넘김".into()))
        .await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    let bundle = "[#U1 사용자]\n질문\n\n[#1 claude]\n  원문\n답  \n\n[사용자 코멘트]\n확인해줘";
    let first = fixture.call().await;
    let second = fixture.call().await;
    assert!(first.request.message.ends_with(bundle));
    assert!(second.request.message.ends_with(bundle));
    let remaining = match first.request.company {
        Company::Anthropic => 2,
        _ => 1,
    };
    first.answer("첫 답");
    fixture.expect(Event::Message(13)).await;
    fixture.expect(Event::Busy(vec![remaining])).await;
    second.answer("둘째 답");
    fixture.expect(Event::Message(14)).await;
    fixture.expect(Event::Busy(vec![])).await;
}

fn export_fixture(room: Room) -> (Fixture, PathBuf) {
    let fixture = Fixture::new(room);
    let launch = fixture.root.join("launch");
    fs::create_dir(&launch).unwrap();
    (fixture, launch)
}

fn export_room() -> Room {
    let mut room = two_ais();
    room.push_user("질문", vec![1, 2], false);
    room.push_ai(1, "답변", vec![]);
    room.push_system("이전 알림");
    room
}

fn export_saved(path: &std::path::Path, count: usize) -> Event {
    Event::System(format!(
        "대화 저장함: {} (메시지 {count}개)",
        path.display()
    ))
}

#[tokio::test]
async fn export_default_name_adds_suffix() {
    let mut room = export_room();
    room.name = "v1.2".into();
    let (mut fixture, launch) = export_fixture(room);
    let mut exports = Vec::new();
    for name in ["v1.2.md", "v1.2-2.md", "v1.2-3.md"] {
        let path = launch.join(name);
        fixture.input("/export").await;
        fixture.expect(export_saved(&path, 2)).await;
        exports.push((path.clone(), fs::read_to_string(path).unwrap()));
    }
    assert_eq!(fs::read_dir(launch).unwrap().count(), 3);
    assert!(!exports[0].1.contains("대화 저장함:"));
    assert!(exports[1].1.contains("> 대화 저장함:"));
    for (path, expected) in exports {
        assert_eq!(fs::read_to_string(path).unwrap(), expected);
    }
}

#[tokio::test]
async fn export_path_forms() {
    let mut room = export_room();
    let answer = room.messages[1].reference().unwrap().number();
    room.attach_tools(answer, vec![tool_line("도구 결과", Some("완료"))]);
    let (mut fixture, launch) = export_fixture(room);
    let absolute = fixture.root.join("absolute.md");
    let cases = [
        ("/export v1.2".to_owned(), launch.join("v1.2.md"), false),
        (
            "/export --tools space  in name.md".to_owned(),
            launch.join("space in name.md"),
            true,
        ),
        (format!("/export {}", absolute.display()), absolute, false),
    ];
    for (command, path, include_tools) in cases {
        fixture.input(&command).await;
        fixture.expect(export_saved(&path, 2)).await;
        let text = fs::read_to_string(path).unwrap();
        assert_eq!(text.contains("> 도구: 도구 결과 — 완료"), include_tools);
    }
}

#[tokio::test]
async fn export_never_overwrites() {
    let (mut fixture, launch) = export_fixture(export_room());
    let existing = launch.join("existing.md");
    fs::write(&existing, "기존 파일").unwrap();
    fixture.input("/export existing").await;
    fixture
        .expect(Event::System(format!(
            "이미 있는 파일: {}",
            existing.display()
        )))
        .await;
    assert_eq!(fs::read_to_string(existing).unwrap(), "기존 파일");
    assert_eq!(fs::read_dir(launch).unwrap().count(), 1);
}

#[tokio::test]
async fn export_reports_missing_folder_and_write_error() {
    let (mut fixture, launch) = export_fixture(export_room());
    fixture.input("/export missing/out").await;
    fixture
        .expect(Event::System(format!(
            "폴더가 없습니다: {}",
            launch.join("missing").display()
        )))
        .await;
    assert!(!launch.join("missing").exists());

    let parent = launch.join("plain");
    fs::write(&parent, "일반 파일").unwrap();
    fixture.input("/export plain/out").await;
    let Some(Event::System(error)) = fixture.next_without_lifecycle().await else {
        panic!("expected export failure notice");
    };
    assert!(
        error.starts_with(&format!(
            "내보내기 실패: {}: ",
            parent.join("out.md").display()
        )),
        "{error}"
    );
    assert_eq!(fs::read_to_string(parent).unwrap(), "일반 파일");
    assert_eq!(fs::read_dir(launch).unwrap().count(), 1);
}

#[tokio::test]
async fn export_rejects_bad_arguments() {
    let (mut fixture, launch) = export_fixture(export_room());
    for args in ["--tool", "a.md --tools", "--tools --tools", "out/"] {
        fixture.input(&format!("/export {args}")).await;
        fixture
            .expect(Event::System("/export [--tools] [파일 경로]".into()))
            .await;
    }
    assert_eq!(fs::read_dir(launch).unwrap().count(), 0);
}

#[tokio::test]
async fn export_rejects_pasted_file() {
    let (mut fixture, launch) = export_fixture(export_room());
    let attachment = fixture.root.join("existing.txt");
    fs::write(&attachment, "첨부").unwrap();
    fixture
        .commands
        .send(Cmd::UserInput(
            "/export [file #1]".into(),
            vec![attachment.clone()],
        ))
        .await
        .unwrap();
    fixture
        .expect(Event::System(
            "이미 있는 파일은 내보낼 경로로 쓸 수 없습니다".into(),
        ))
        .await;
    assert_eq!(fs::read_dir(launch).unwrap().count(), 0);
    assert_eq!(fs::read_to_string(attachment).unwrap(), "첨부");
}

#[tokio::test]
async fn export_reports_path_and_count() {
    let (mut fixture, launch) = export_fixture(export_room());
    let path = launch.join("test.md");
    fixture.input("/export").await;
    fixture.expect(export_saved(&path, 2)).await;
    let text = fs::read_to_string(path).unwrap();
    assert!(text.contains("## #U1 사용자 → 전원 (claude, gpt)\n\n질문"));
    assert!(text.contains("## #1 claude\n\n답변"));
    assert!(text.contains("> 이전 알림"));
    assert!(!text.contains("대화 저장함:"));
}

#[tokio::test]
async fn export_without_messages_writes_nothing() {
    let mut room = two_ais();
    room.push_system("시스템 알림만");
    let (mut fixture, launch) = export_fixture(room);
    fixture.input("/export").await;
    fixture
        .expect(Event::System("내보낼 메시지가 없습니다".into()))
        .await;
    assert_eq!(fs::read_dir(launch).unwrap().count(), 0);
}

#[tokio::test]
async fn export_skips_answer_in_progress() {
    let (mut fixture, launch) = export_fixture(two_ais());
    fixture.input("@gpt 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let call = fixture.call().await;
    call.text("진행 중인 조각");
    fixture
        .expect(Event::Text {
            from: 2,
            text: "진행 중인 조각".into(),
        })
        .await;

    let path = launch.join("test.md");
    fixture.input("/export --tools").await;
    fixture.expect(export_saved(&path, 1)).await;
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("## #U1 사용자 → @gpt\n\n질문"));
    assert!(!text.contains("진행 중인 조각"));
    assert!(!text.contains("## #1"));

    call.answer("완료된 답");
    fixture.expect(Event::Message(3)).await;
    fixture.expect(Event::Busy(vec![])).await;
    assert_eq!(fixture.room.lock().unwrap().messages[2].body, "완료된 답");
    assert_eq!(fs::read_to_string(path).unwrap(), text);
}

#[tokio::test]
async fn commands_send_gets_its_own_forwarding_allowance() {
    let mut room = two_ais();
    room.limit = Some(1);
    let mut fixture = Fixture::new(room);

    fixture.input("@claude 첫 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    fixture.call().await.answer("@gpt 답변");
    fixture.expect(Event::Message(2)).await;
    fixture
        .expect(Event::System("claude → @gpt 전달함".into()))
        .await;
    fixture.expect(Event::Busy(vec![2])).await;
    let first_forward = fixture.call().await;

    fixture.input("/send U1 @gpt").await;
    fixture.expect(Event::System("#U1 → gpt 넘김".into())).await;
    first_forward.answer("@claude 첫 번째 흐름");
    fixture.expect(Event::Message(5)).await;
    fixture
        .expect(Event::System("gpt → @claude 제한 도달, 전달 안 됨".into()))
        .await;
    let manual_forward = fixture.call().await;
    assert_eq!(manual_forward.request.message, "[#U1 사용자]\n첫 질문");
    manual_forward.answer("@claude 두 번째 흐름");
    fixture.expect(Event::Message(7)).await;
    fixture
        .expect(Event::System("gpt → @claude 전달함".into()))
        .await;
    fixture.expect(Event::Busy(vec![1])).await;
    fixture.call().await.answer("@gpt 마무리");
    fixture.expect(Event::Message(9)).await;
    fixture
        .expect(Event::System("claude → @gpt 제한 도달, 전달 안 됨".into()))
        .await;
    fixture.expect(Event::Busy(vec![])).await;
}

#[tokio::test]
async fn commands_compact_uses_native_support_and_respects_queue_order() {
    let mut room = two_ais();
    room.participants[0].context_now = Some(100);
    let mut fixture = Fixture::new(room);
    fixture.input("@claude 먼저").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    let call = fixture.call().await;
    fixture.input("/compact @claude").await;
    fixture.input("@claude 나중").await;
    fixture.expect(Event::Message(2)).await;
    assert!(fixture.calls.try_recv().is_err());
    call.answer("이전 답");
    fixture.expect(Event::Message(3)).await;
    let call = fixture.call().await;
    assert_eq!(call.request.message, "/compact");
    assert_eq!(call.request.session_id.as_deref(), Some("opus-session"));
    call.answer("@gpt 압축 결과");
    fixture.expect(Event::System("claude 압축함".into())).await;
    let call = fixture.call().await;
    assert_eq!(call.request.session_id.as_deref(), Some("opus-session"));
    assert_eq!(call.request.message, "나중");
    assert_eq!(
        fixture.room.lock().unwrap().participants[0].context_now,
        None
    );
    call.answer("다음 답");
    fixture.expect(Event::Message(5)).await;
    fixture.expect(Event::Busy(vec![])).await;
}

#[tokio::test]
async fn commands_app_compact_uses_summary_as_part_of_next_message() {
    for (name, command) in [
        ("gpt", "/compact --summary @gpt"),
        ("claude", "/compact --summary @claude"),
    ] {
        let mut room = two_ais();
        let ai = room
            .participants
            .iter_mut()
            .find(|ai| ai.name == name)
            .unwrap();
        ai.session_id = Some("old".into());
        ai.context_now = Some(70);
        let id = ai.id;
        let mut fixture = Fixture::new(room);
        fixture.input(command).await;
        fixture.expect(Event::Busy(vec![id])).await;
        let call = fixture.call().await;
        assert_eq!(call.request.message, config::SUMMARY_REQUEST);
        assert_eq!(call.request.session_id.as_deref(), Some("old"));
        call.answer("요약 @gpt @claude");
        fixture.expect(Event::Message(1)).await;
        fixture
            .expect(Event::System(format!("{name} 압축함")))
            .await;
        fixture.expect(Event::Busy(vec![])).await;

        let room = fixture.store().load("test").unwrap().unwrap();
        let ai = room.find_by_name(name).unwrap();
        assert_eq!((ai.session_id.as_deref(), ai.context_now), (None, None));
        assert_eq!(ai.pending_notices[0], "[이전 대화 요약]\n요약 @gpt @claude");
        assert!(
            matches!(room.messages[0].kind, MessageKind::Ai { ref forward_to, .. } if forward_to.is_empty())
        );
        assert!(fixture.calls.try_recv().is_err());

        fixture.input(&format!("@{name} 이어서")).await;
        fixture.expect(Event::Message(3)).await;
        fixture.expect(Event::Busy(vec![id])).await;
        let call = fixture.call().await;
        assert_eq!(call.request.session_id, None);
        assert_eq!(
            call.request.guidance,
            Some(config::guidance(&["claude", "gpt"]))
        );
        assert!(
            call.request
                .message
                .starts_with("[이전 대화 요약]\n요약 @gpt @claude")
        );
        assert!(call.request.message.ends_with("\n\n이어서"));
        call.answer("새 세션 답");
        fixture.expect(Event::Message(4)).await;
        fixture.expect(Event::Busy(vec![])).await;
    }
}

#[tokio::test]
async fn commands_failed_resume_summarizes_with_original_settings_and_retries() {
    let mut room = two_ais();
    let ai = &mut room.participants[1];
    ai.model = "gpt-6.3-astra".into();
    ai.effort = "persistent".into();
    ai.session_id = Some("old".into());
    ai.pending_notices.push("참여자 알림".into());
    let mut fixture = Fixture::new(room);

    fixture.input("/model @gpt gpt-6.2-sol").await;
    fixture
        .expect(Event::System(
            "/model @이름 <모델> · 가능한 단계: low, medium, high, xhigh, max, ultra".into(),
        ))
        .await;
    fixture.input("/effort @gpt high").await;
    fixture
        .expect(Event::System("gpt effort: high".into()))
        .await;
    fixture.input("/model @gpt gpt-6.2-sol").await;
    fixture
        .expect(Event::System("gpt 모델: gpt-6.2-sol".into()))
        .await;
    fixture.input("@gpt 원래 메시지").await;
    fixture.expect(Event::Message(4)).await;
    fixture.expect(Event::Busy(vec![2])).await;

    let call = fixture.call().await;
    assert_eq!(call.request.session_id.as_deref(), Some("old"));
    assert_eq!(
        (call.request.model.as_str(), call.request.effort.as_str()),
        ("gpt-6.2-sol", "high")
    );
    assert_eq!(call.request.message, "참여자 알림\n\n원래 메시지");
    call.reply.send(Err(CliError::ResumeFailed)).unwrap();

    let call = fixture.call().await;
    assert_eq!(call.request.session_id.as_deref(), Some("old"));
    assert_eq!(
        (call.request.model.as_str(), call.request.effort.as_str()),
        ("gpt-6.3-astra", "persistent")
    );
    assert_eq!(call.request.message, config::SUMMARY_REQUEST);
    call.answer("이전 세션 요약 @claude");
    fixture.expect(Event::Message(5)).await;
    fixture
        .expect(Event::System("gpt 세션을 새로 시작했습니다".into()))
        .await;
    {
        let room = fixture.room.lock().unwrap();
        assert!(
            matches!(room.message_by_no(crate::room::MessageRef::Ai(1)).unwrap().kind, MessageKind::Ai { ref model, ref forward_to, .. } if model == "gpt-6.3-astra" && forward_to.is_empty())
        );
    }

    let call = fixture.call().await;
    assert_eq!(call.request.session_id, None);
    assert_eq!(
        call.request.guidance,
        Some(config::guidance(&["claude", "gpt"]))
    );
    assert_eq!(
        (call.request.model.as_str(), call.request.effort.as_str()),
        ("gpt-6.2-sol", "high")
    );
    assert_eq!(
        call.request.message,
        "[이전 대화 요약]\n이전 세션 요약 @claude\n참여자 알림\n\n원래 메시지"
    );
    call.answer("원래 메시지의 답");
    fixture.expect(Event::Message(7)).await;
    fixture.expect(Event::Busy(vec![])).await;

    fixture.input("@gpt 다음").await;
    fixture.expect(Event::Message(8)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let call = fixture.call().await;
    assert_eq!(
        call.request.session_id.as_deref(),
        Some("gpt-6.2-sol-session")
    );
    assert_eq!(call.request.message, "다음");
    call.reply.send(Err(CliError::ResumeFailed)).unwrap();
    fixture
        .expect(Event::System(
            "gpt: 이전 CLI 세션을 이어갈 수 없습니다".into(),
        ))
        .await;
    fixture.expect(Event::Busy(vec![])).await;
    assert!(fixture.calls.try_recv().is_err());
}

#[tokio::test]
async fn request_is_shown_and_answer_reaches_backend() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let call = fixture.call().await;

    let (view, response) = call.request("어느 옵션?");
    assert_eq!(view.kind, RequestKind::Question);
    assert_eq!(view.title, "어느 옵션?");
    assert_eq!(view.detail.as_deref(), Some("질문 설명"));
    assert_eq!(view.questions[0].options[0].id, "yes");
    assert!(view.questions[0].allow_text);
    fixture
        .expect(Event::Requests(vec![harness_request(1, 2, view)]))
        .await;

    let answer = RequestAnswer::Answers(vec![crate::cli::QuestionAnswer::Text("직접 입력".into())]);
    fixture.answer(1, answer.clone()).await;
    fixture.expect(Event::Requests(vec![])).await;
    assert_eq!(response.await.unwrap(), answer);
    call.answer("완료");
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![])).await;
}

#[tokio::test]
async fn requests_from_two_ais_are_answered_in_order() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    let first = fixture.call().await;
    let second = fixture.call().await;
    let (gpt, claude) = if first.request.company == Company::OpenAI {
        (first, second)
    } else {
        (second, first)
    };
    let (gpt_view, gpt_answer) = gpt.request("gpt 질문");
    fixture
        .expect(Event::Requests(vec![harness_request(
            1,
            2,
            gpt_view.clone(),
        )]))
        .await;
    let (claude_view, mut claude_answer) = claude.request("claude 질문");
    fixture
        .expect(Event::Requests(vec![
            harness_request(1, 2, gpt_view),
            harness_request(2, 1, claude_view.clone()),
        ]))
        .await;

    fixture.answer(1, RequestAnswer::Option("yes".into())).await;
    fixture
        .expect(Event::Requests(vec![harness_request(2, 1, claude_view)]))
        .await;
    assert_eq!(
        gpt_answer.await.unwrap(),
        RequestAnswer::Option("yes".into())
    );
    assert_eq!(
        claude_answer.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    );

    fixture.answer(2, RequestAnswer::Reject).await;
    fixture.expect(Event::Requests(vec![])).await;
    assert_eq!(claude_answer.await.unwrap(), RequestAnswer::Reject);
}

#[tokio::test]
async fn answer_by_id_reaches_that_request() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let gpt = fixture.call().await;
    let (view, mut gpt_answer) = gpt.request("첫 질문");
    let first = harness_request(1, 2, view);
    fixture.expect(Event::Requests(vec![first.clone()])).await;

    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    let claude = fixture.call().await;
    let (view, claude_answer) = claude.request("둘째 질문");
    fixture
        .expect(Event::Requests(vec![
            first.clone(),
            harness_request(2, 1, view),
        ]))
        .await;
    let answer =
        RequestAnswer::Answers(vec![crate::cli::QuestionAnswer::Chosen(vec!["yes".into()])]);
    fixture.answer(2, answer.clone()).await;
    fixture.expect(Event::Requests(vec![first])).await;
    assert_eq!(claude_answer.await.unwrap(), answer);
    assert_eq!(
        gpt_answer.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    );
}

#[tokio::test]
async fn unknown_request_id_is_ignored() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let gpt = fixture.call().await;
    let (view, response) = gpt.request("첫 질문");
    fixture
        .expect(Event::Requests(vec![harness_request(1, 2, view)]))
        .await;

    fixture.answer(99, RequestAnswer::Reject).await;
    let answer = RequestAnswer::Answers(vec![crate::cli::QuestionAnswer::Text("응답".into())]);
    fixture.answer(1, answer.clone()).await;
    fixture.expect(Event::Requests(vec![])).await;
    assert_eq!(response.await.unwrap(), answer);
}

#[tokio::test]
async fn forward_confirmation_joins_request_queue() {
    let mut room = two_ais();
    room.add_participant(Company::Google, "gemini", "low");
    room.mode = Mode::Confirm;
    let mut fixture = Fixture::new(room);
    fixture.input("@gpt 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let gpt = fixture.call().await;
    let (view, mut response) = gpt.request("하네스 질문");
    let harness = harness_request(1, 2, view);
    fixture.expect(Event::Requests(vec![harness.clone()])).await;

    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    fixture.call().await.answer("@gpt @gemini");
    fixture.expect(Event::Message(3)).await;
    let waiting = forward_request(2, 1, 2);
    fixture
        .expect(Event::Requests(vec![
            harness.clone(),
            waiting.clone(),
            forward_request(3, 1, 3),
        ]))
        .await;
    fixture.expect(Event::Busy(vec![2])).await;

    fixture
        .answer(3, RequestAnswer::Option("forward".into()))
        .await;
    fixture
        .expect(Event::System("claude → @gemini 전달함".into()))
        .await;
    fixture
        .expect(Event::Requests(vec![harness.clone(), waiting]))
        .await;
    fixture.expect(Event::Busy(vec![2, 3])).await;
    assert_eq!(fixture.call().await.request.company, Company::Google);

    fixture.answer(2, RequestAnswer::Reject).await;
    fixture
        .expect(Event::System("claude → @gpt 거절함, 전달 안 됨".into()))
        .await;
    fixture.expect(Event::Requests(vec![harness])).await;
    assert_eq!(
        response.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    );
    assert!(fixture.calls.try_recv().is_err());
}

#[tokio::test]
async fn cancel_and_kick_keep_forward_notices() {
    let mut room = two_ais();
    room.add_participant(Company::Google, "gemini", "low");
    room.mode = Mode::Confirm;
    let mut fixture = Fixture::new(room);
    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1])).await;
    fixture.call().await.answer("@gpt @gemini");
    fixture.expect(Event::Message(2)).await;
    let remaining = forward_request(2, 1, 3);
    fixture
        .expect(Event::Requests(vec![
            forward_request(1, 1, 2),
            remaining.clone(),
        ]))
        .await;
    fixture.expect(Event::Busy(vec![])).await;

    fixture.input("/kick gpt").await;
    fixture.expect(Event::Requests(vec![remaining])).await;
    fixture.expect(Event::System("gpt 나감".into())).await;
    fixture.commands.send(Cmd::Cancel).await.unwrap();
    fixture.expect(Event::Requests(vec![])).await;
    fixture
        .expect(Event::System("claude → @gemini 취소됨".into()))
        .await;
    fixture.expect(Event::System("취소함".into())).await;
    assert!(fixture.calls.try_recv().is_err());
}

#[tokio::test]
async fn cancel_rejects_pending_requests() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let call = fixture.call().await;
    let (view, response) = call.request("취소할 질문");
    fixture
        .expect(Event::Requests(vec![harness_request(1, 2, view)]))
        .await;

    fixture.commands.send(Cmd::Cancel).await.unwrap();
    fixture.expect(Event::Requests(vec![])).await;
    fixture.expect(Event::System("취소함".into())).await;
    fixture.expect(Event::Busy(vec![])).await;
    assert_eq!(response.await.unwrap(), RequestAnswer::Reject);
}

#[tokio::test]
async fn kick_drops_that_ais_requests() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let gpt = fixture.call().await;
    let (gpt_view, gpt_answer) = gpt.request("gpt 질문");
    fixture
        .expect(Event::Requests(vec![harness_request(
            1,
            2,
            gpt_view.clone(),
        )]))
        .await;

    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    let claude = fixture.call().await;
    let (claude_view, mut claude_answer) = claude.request("claude 질문");
    fixture
        .expect(Event::Requests(vec![
            harness_request(1, 2, gpt_view),
            harness_request(2, 1, claude_view.clone()),
        ]))
        .await;

    fixture.input("/kick gpt").await;
    fixture
        .expect(Event::Requests(vec![harness_request(2, 1, claude_view)]))
        .await;
    fixture.expect(Event::System("gpt 나감".into())).await;
    fixture.expect(Event::Busy(vec![1])).await;
    assert_eq!(gpt_answer.await.unwrap(), RequestAnswer::Reject);
    assert_eq!(
        claude_answer.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    );
}

#[tokio::test]
async fn finished_job_drops_its_requests() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let call = fixture.call().await;
    let (view, response) = call.request("남은 질문");
    fixture
        .expect(Event::Requests(vec![harness_request(1, 2, view)]))
        .await;

    call.answer("완료");
    fixture.expect(Event::Requests(vec![])).await;
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![])).await;
    assert_eq!(response.await.unwrap(), RequestAnswer::Reject);
}

#[tokio::test]
async fn commands_event_is_forwarded() {
    let fixture = Fixture::new(two_ais());
    let (calls, mut call_rx) = mpsc::unbounded_channel();
    let (closed, _closed_rx) = mpsc::unbounded_channel();
    let (tasks, mut task_rx) = mpsc::unbounded_channel();
    let mut engine = Engine::new(
        Arc::new(Fake {
            calls,
            closed,
            google_checks: None,
        }),
        fixture.room.clone(),
        fixture.files.clone(),
        fixture.store(),
        fixture.root.clone(),
        tasks,
    );
    let mut events = Vec::new();
    engine
        .user_input("@gpt 질문", Vec::new(), &mut events)
        .await;
    let call = call_rx.recv().await.unwrap();
    for name in ["/old", "/compact"] {
        let list = vec![HarnessCommand {
            name: name.into(),
            description: "명령 설명".into(),
        }];
        call.events.send(CliEvent::Commands(list.clone())).unwrap();
        let Some(TaskMsg::Progress { to, origin, event }) = task_rx.recv().await else {
            panic!("expected backend progress");
        };
        events.clear();
        engine.progress(to, origin, event, &mut events);
        let expected = crate::cli::merge_commands(Company::OpenAI, &list);
        assert_eq!(
            events,
            [Event::Commands {
                from: 2,
                list: expected.clone()
            }]
        );
        assert_eq!(engine.harness_commands.get(&2), Some(&expected));
    }
}

#[tokio::test]
async fn kick_and_clear_close_the_session() {
    let mut room = two_ais();
    room.participants[0].session_id = Some("claude-session".into());
    room.participants[1].session_id = Some("gpt-session".into());
    let mut fixture = Fixture::new(room);

    fixture.input("/clear @claude").await;
    fixture.expect(Event::ClearScreen).await;
    fixture
        .expect(Event::System("claude 세션 새로 시작".into()))
        .await;
    assert_eq!(
        fixture.closed.recv().await.as_deref(),
        Some("claude-session")
    );
    assert!(
        fixture.room.lock().unwrap().participants[0]
            .session_id
            .is_none()
    );

    fixture.input("/kick gpt").await;
    fixture.expect(Event::System("gpt 나감".into())).await;
    assert_eq!(fixture.closed.recv().await.as_deref(), Some("gpt-session"));
}

#[tokio::test]
async fn thinking_and_status_are_saved_with_the_answer() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![2])).await;
    let call = fixture.call().await;

    let thinking = ToolLine {
        kind: ToolKind::Thinking,
        text: "@claude 검토 중".into(),
        result: None,
    };
    let status = ToolLine {
        kind: ToolKind::Status,
        text: "하네스 상태".into(),
        result: None,
    };
    call.events
        .send(CliEvent::Thinking(thinking.text.clone()))
        .unwrap();
    call.events
        .send(CliEvent::Status(status.text.clone()))
        .unwrap();
    call.answer("최종 답");
    fixture.expect_tool_line(2, None, &thinking).await;
    fixture.expect_tool_line(2, None, &status).await;
    fixture.expect(Event::Message(2)).await;
    fixture.expect(Event::Busy(vec![])).await;

    let stored = fixture.store().load("test").unwrap().unwrap();
    let reply = stored.message_by_no(Ai(1)).unwrap();
    assert_eq!(reply.body, "최종 답");
    assert_eq!(reply.tools, [thinking, status]);
    fixture.input("/copy 1").await;
    fixture.expect(Event::Copy("최종 답".into())).await;
}

#[tokio::test]
async fn google_model_check_does_not_block_the_loop() {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let (checks, mut pending) = mpsc::unbounded_channel();
        let mut fixture = Fixture::with_google_checks(two_ais(), Some(checks));

        fixture.input("/add google gemini-4-neon high").await;
        let add = pending.recv().await.unwrap();
        fixture.input("@gpt 질문").await;
        fixture.expect(Event::Message(1)).await;
        fixture.expect(Event::Busy(vec![2])).await;
        fixture.call().await.answer("모델 확인 중 받은 답");
        fixture.expect(Event::Message(2)).await;
        fixture.expect(Event::Busy(vec![])).await;
        add.send(Ok(vec!["gemini-4-neon".into()])).unwrap();
        fixture.expect(Event::System("gemini 참여".into())).await;

        fixture.input("/model @gemini gemini-4-carbon").await;
        let change = pending.recv().await.unwrap();
        fixture.expect(Event::Busy(vec![3])).await;
        fixture.input("@gemini 큐에 들어갈 질문").await;
        fixture.expect(Event::Message(4)).await;
        fixture.input("/limit 2").await;
        fixture.expect(Event::System("전달 제한: 2".into())).await;
        assert_eq!(
            fixture.calls.try_recv().err(),
            Some(mpsc::error::TryRecvError::Empty)
        );

        change.send(Ok(vec!["gemini-4-carbon".into()])).unwrap();
        fixture
            .expect(Event::System("gemini 모델: gemini-4-carbon".into()))
            .await;
        let call = fixture.call().await;
        assert_eq!(call.request.model, "gemini-4-carbon");
        call.answer("새 모델의 답");
        fixture.expect(Event::Message(7)).await;
        fixture.expect(Event::Busy(vec![])).await;

        fixture.input("/model @gemini gemini-4-neon").await;
        let cancelled = pending.recv().await.unwrap();
        fixture.expect(Event::Busy(vec![3])).await;
        fixture.input("@gpt 취소할 질문").await;
        fixture.expect(Event::Message(8)).await;
        fixture.expect(Event::Busy(vec![2, 3])).await;
        let chat = fixture.call().await;
        fixture.commands.send(Cmd::Cancel).await.unwrap();
        fixture.expect(Event::System("취소함".into())).await;
        fixture.expect(Event::Busy(vec![])).await;
        assert!(chat.reply.is_closed());
        assert!(cancelled.is_closed());
        assert_eq!(
            fixture.room.lock().unwrap().participants[2].model,
            "gemini-4-carbon"
        );
    })
    .await
    .expect("engine must process commands while Google model checks are pending");
}

#[tokio::test]
async fn tag_slash_passes_through_raw() {
    let mut fixture = Fixture::new(two_ais());
    // OpenAI has built-in /compact; verify raw args are preserved.
    fixture.input("@gpt /compact   reason \nmore ").await;
    fixture.expect(Event::Busy(vec![2])).await;
    let call = fixture.call().await;
    assert_eq!(call.request.message, "/compact   reason \nmore ");
    call.answer("결과");
    fixture.expect(Event::Message(1)).await;
    assert!(matches!(
        fixture.room.lock().unwrap().messages[0].kind,
        MessageKind::Ai { .. }
    ));
}

#[tokio::test]
async fn double_slash_to_all() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("//compact  example").await;
    fixture
        .expect(Event::System(
            "claude에게 원문으로 전달됨 · 명령 실행 아님".into(),
        ))
        .await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    for _ in 0..2 {
        let call = fixture.call().await;
        assert_eq!(call.request.message, "/compact  example");
        if call.request.company == Company::OpenAI {
            assert_eq!(call.request.guidance, None);
        }
        call.answer("");
    }
}

#[tokio::test]
async fn unknown_slash_with_one_participant_is_blocked() {
    let mut room = Room::new("test");
    room.add_participant(Company::Anthropic, "opus", "high");
    let mut fixture = Fixture::new(room);
    fixture.input("/unknown   arg").await;
    fixture
        .expect(Event::System(
            "claude: /unknown는 지원하지 않는 명령입니다 · 원문으로 보내려면 @claude //unknown"
                .into(),
        ))
        .await;
    assert!(fixture.calls.try_recv().is_err());
}

#[tokio::test]
async fn unknown_slash_with_many_is_rejected() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("/unknown").await;
    fixture
        .expect(Event::System(
            "perch 명령이 아닙니다. @이름 /명령 또는 //명령으로 하네스에 보내세요".into(),
        ))
        .await;
    assert!(fixture.calls.try_recv().is_err());
}

#[tokio::test]
async fn passthrough_keeps_pending_notices() {
    let mut room = two_ais();
    room.participants[0].pending_notices = vec!["변경 알림".into(), "요약".into()];
    let mut fixture = Fixture::new(room);
    fixture.input("@claude //compact").await;
    fixture
        .expect(Event::System(
            "claude에게 원문으로 전달됨 · 명령 실행 아님".into(),
        ))
        .await;
    fixture.expect(Event::Busy(vec![1])).await;
    let call = fixture.call().await;
    assert_eq!(call.request.message, "/compact");
    call.answer("");
    fixture
        .expect(Event::System("claude /compact 완료".into()))
        .await;
    fixture.expect(Event::Busy(Vec::new())).await;
    fixture.input("@claude 질문").await;
    let call = fixture.call().await;
    assert_eq!(call.request.message, "변경 알림\n요약\n\n질문");
    call.answer("답");
}

#[tokio::test]
async fn perm_lists_and_sets_mode() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("/perm @gpt").await;
    let choices = config::CODEX_PERMISSION_MODES.join(", ");
    fixture
        .expect(Event::System(format!(
            "gpt 권한 모드: 하네스 설정 · 가능한 모드: {choices}"
        )))
        .await;

    fixture.input("/perm @gpt on-request").await;
    fixture
        .expect(Event::System("gpt 권한 모드: on-request".into()))
        .await;
    fixture.input("/perm @gpt").await;
    fixture
        .expect(Event::System(format!(
            "gpt 권한 모드: on-request · 가능한 모드: {choices}"
        )))
        .await;

    fixture.input("@gpt 질문").await;
    let call = fixture.call().await;
    assert_eq!(call.request.permission_mode.as_deref(), Some("on-request"));
}

#[tokio::test]
async fn perm_rejects_unknown_mode() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("/perm @gpt unknown").await;
    fixture
        .expect(Event::System(format!(
            "/perm @이름 [모드] · 가능한 모드: {}",
            config::CODEX_PERMISSION_MODES.join(", ")
        )))
        .await;
    assert_eq!(
        fixture.room.lock().unwrap().participants[1].permission_mode,
        None
    );
}

#[tokio::test]
async fn recipients_prefix_only_for_shared_messages() {
    let mut room = two_ais();
    room.participants[0].pending_notices = vec!["알림".into()];
    let mut fixture = Fixture::new(room);
    fixture.input("@gpt @claude 질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![1, 2])).await;
    for _ in 0..2 {
        let call = fixture.call().await;
        let expected = if call.request.company == Company::Anthropic {
            "알림\n\n[수신: claude, gpt]\n질문"
        } else {
            "[수신: claude, gpt]\n질문"
        };
        assert_eq!(call.request.message, expected);
        call.answer("답");
    }
    while fixture.events.recv().await != Some(Event::Busy(vec![])) {}
    fixture.input("@claude 후속").await;
    let call = fixture.call().await;
    assert_eq!(call.request.message, "후속");
    call.answer("답");
}

#[tokio::test]
async fn passthrough_has_no_recipients_prefix() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("//compact").await;
    for _ in 0..2 {
        let call = fixture.call().await;
        assert_eq!(call.request.message, "/compact");
        call.answer("");
    }
}

#[tokio::test]
async fn system_notices_survive_reopen() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("/limit 2").await;
    let text = "전달 제한: 2";
    fixture.expect(Event::System(text.into())).await;
    fixture.input("@claude 질문").await;
    fixture.expect(Event::Message(2)).await;
    let room = fixture.store().load("test").unwrap().unwrap();
    assert_eq!(room.messages.len(), 2);
    assert_eq!(room.messages[0].kind, MessageKind::System);
    assert_eq!(room.messages[0].body, text);
    assert_eq!(room.messages[1].body, "질문");
}

fn saved_session(id: &str) -> HarnessSession {
    HarnessSession {
        id: id.into(),
        cwd: None,
        updated: 0,
        title: "저장된 대화".into(),
        model: None,
        effort: None,
    }
}

#[tokio::test]
async fn add_existing_session_binds_id() {
    let mut fixture = Fixture::new(Room::new("방"));
    fixture
        .commands
        .send(Cmd::ImportSession {
            company: Company::OpenAI,
            session: saved_session("codex-session"),
            target: None,
        })
        .await
        .unwrap();
    fixture.expect(Event::System("gpt 참여".into())).await;
    let room = fixture.store().load("방").unwrap().unwrap();
    let ai = &room.participants[0];
    assert_eq!(ai.name, "gpt");
    assert_eq!(ai.session_id.as_deref(), Some("codex-session"));
    assert_eq!(ai.model, config::default_model(Company::OpenAI));
    assert_eq!(ai.effort, "low");
    assert!(ai.guidance_pending);
}

#[tokio::test]
async fn imported_session_gets_guidance_once() {
    for company in [Company::Anthropic, Company::OpenAI, Company::Google] {
        let mut fixture = Fixture::new(Room::new("방"));
        fixture
            .commands
            .send(Cmd::ImportSession {
                company,
                session: saved_session("imported-session"),
                target: None,
            })
            .await
            .unwrap();
        let name = config::default_participant_name(company);
        fixture.expect(Event::System(format!("{name} 참여"))).await;

        fixture.input("첫 질문").await;
        let call = fixture.call().await;
        assert_eq!(call.request.session_id.as_deref(), Some("imported-session"));
        assert_eq!(call.request.guidance, None);
        assert_eq!(
            call.request.message,
            format!("{}\n\n첫 질문", config::guidance(&[name]))
        );
        call.answer("첫 답");

        fixture.input("둘째 질문").await;
        let call = fixture.call().await;
        assert_eq!(call.request.message, "둘째 질문");
        assert_eq!(call.request.guidance, None);
        call.answer("둘째 답");
    }
}

#[tokio::test]
async fn resume_tag_replaces_session_after_running_turn() {
    let mut room = Room::new("방");
    let id = room
        .add_participant(Company::OpenAI, "gpt-6.3-astra", "high")
        .id;
    room.participants[0].session_id = Some("original".into());
    let mut fixture = Fixture::new(room);
    fixture.input("@gpt 첫 질문").await;
    let first = fixture.call().await;
    assert_eq!(first.request.session_id.as_deref(), Some("original"));
    fixture.input("/resume @gpt").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::Busy(vec![id])).await;
    fixture
        .expect(Event::ChooseSession {
            company: Company::OpenAI,
            target: Some(id),
        })
        .await;
    fixture
        .commands
        .send(Cmd::ImportSession {
            company: Company::OpenAI,
            session: saved_session("replaced-session"),
            target: Some(id),
        })
        .await
        .unwrap();
    fixture.input("@gpt 둘째 질문").await;
    fixture.expect(Event::Message(2)).await;
    assert_eq!(
        fixture.room.lock().unwrap().participants[0]
            .session_id
            .as_deref(),
        Some("original")
    );
    assert!(fixture.closed.try_recv().is_err());
    first
        .reply
        .send(Ok(CliReply {
            text: "첫 답".into(),
            session_id: "original".into(),
            context_now: Some(10),
            context_max: Some(100),
        }))
        .unwrap();
    fixture.expect(Event::Message(3)).await;
    fixture
        .expect(Event::System("gpt 세션 불러옴: replaced".into()))
        .await;
    fixture
        .expect(Event::Commands {
            from: id,
            list: crate::cli::builtin_commands(Company::OpenAI),
        })
        .await;
    assert_eq!(fixture.closed.recv().await.as_deref(), Some("original"));
    let second = fixture.call().await;
    assert_eq!(
        second.request.session_id.as_deref(),
        Some("replaced-session")
    );
    assert!(
        second
            .request
            .message
            .starts_with(&config::guidance(&["gpt"]))
    );
    assert_eq!(second.request.effort, "high");
    second.answer("둘째 답");
}

#[tokio::test]
async fn resume_without_arguments_closes_sessions_and_returns_to_rooms() {
    let mut room = Room::new("방");
    room.add_participant(Company::Anthropic, "claude-opus-5-5", "low");
    room.participants[0].session_id = Some("claude-session".into());
    room.add_participant(Company::OpenAI, "gpt-6.3-astra", "medium");
    room.participants[1].session_id = Some("codex-session".into());
    let mut fixture = Fixture::new(room);
    fixture.input("/resume").await;
    fixture.expect(Event::RoomList).await;
    assert_eq!(fixture.closed.try_recv().unwrap(), "claude-session");
    assert_eq!(fixture.closed.try_recv().unwrap(), "codex-session");
    assert_eq!(
        fixture.room.lock().unwrap().participants[0]
            .session_id
            .as_deref(),
        Some("claude-session")
    );
}

#[tokio::test]
async fn who_shows_resume_commands() {
    let mut room = Room::new("방");
    for (company, id) in [
        (Company::Anthropic, "claude-full-session-id"),
        (Company::OpenAI, "codex-full-session-id"),
        (Company::Google, "agy-full-session-id"),
    ] {
        room.add_participant(company, config::default_model(company), "low");
        room.participants.last_mut().unwrap().session_id = Some(id.into());
    }
    room.add_participant(
        Company::OpenAI,
        config::default_model(Company::OpenAI),
        "high",
    );
    let mut fixture = Fixture::new(room);
    fixture.input("/who").await;
    for expected in [
        "세션 ID: claude-full-session-id · claude --resume claude-full-session-id",
        "세션 ID: codex-full-session-id · codex resume codex-full-session-id",
        "세션 ID: agy-full-session-id · agy --conversation agy-full-session-id",
        "세션 없음",
    ] {
        assert!(
            matches!(fixture.events.recv().await, Some(Event::System(text)) if text.ends_with(expected))
        );
    }
}

#[tokio::test]
async fn imported_session_passthrough_stays_raw() {
    let mut fixture = Fixture::new(Room::new("방"));
    fixture
        .commands
        .send(Cmd::ImportSession {
            company: Company::OpenAI,
            session: saved_session("imported-session"),
            target: None,
        })
        .await
        .unwrap();
    fixture.expect(Event::System("gpt 참여".into())).await;
    fixture.input("@gpt //status").await;
    fixture
        .expect(Event::System(
            "gpt에게 원문으로 전달됨 · 명령 실행 아님".into(),
        ))
        .await;
    let call = fixture.call().await;
    assert_eq!(call.request.message, "/status");
    call.answer("상태");
    fixture.input("첫 질문").await;
    let call = fixture.call().await;
    assert_eq!(
        call.request.message,
        format!("{}\n\n첫 질문", config::guidance(&["gpt"]))
    );
    call.answer("첫 답");
}

#[tokio::test]
async fn new_session_gets_guidance_after_raw_first_turn() {
    for (command, raw) in [("@gpt //status", "/status"), ("/compact @gpt", "/compact")] {
        let mut fixture = Fixture::new(two_ais());
        fixture.input(command).await;
        let call = fixture.call().await;
        assert_eq!(call.request.message, raw);
        assert_eq!(call.request.guidance, None);
        call.answer("");
        fixture.input("@gpt 첫 질문").await;
        let call = fixture.call().await;
        assert_eq!(
            call.request.message,
            format!("{}\n\n첫 질문", config::guidance(&["claude", "gpt"]))
        );
        call.answer("첫 답");
    }
}

#[tokio::test]
async fn new_room_saved_on_first_message() {
    let mut fixture = Fixture::spawn(Room::new("test"), None, false);
    fixture.input("/add codex gpt-6.3-astra max").await;
    fixture.expect(Event::System("gpt 참여".into())).await;
    fixture.input("//help").await;
    fixture
        .expect(Event::System(
            "gpt에게 원문으로 전달됨 · 명령 실행 아님".into(),
        ))
        .await;
    fixture.expect(Event::Busy(vec![1])).await;
    fixture.call().await.answer("도움말");
    while fixture.events.recv().await.unwrap() != Event::Busy(vec![]) {}
    fixture.input("/name 회의").await;
    fixture.expect(Event::System("방 이름: 회의".into())).await;
    let store = fixture.store();
    for name in ["test", "회의"] {
        assert!(!store.room_dir(name).unwrap().exists());
    }

    fixture.input("@gpt 질문").await;
    assert!(matches!(
        fixture.events.recv().await,
        Some(Event::Message(_))
    ));
    fixture.expect(Event::RoomSaved).await;
    fixture.expect(Event::Busy(vec![1])).await;
    let directory = store.room_dir("회의").unwrap();
    assert!(directory.join("room.json").is_file());
    assert!(directory.join("history.json").is_file());
    assert!(
        store
            .load("회의")
            .unwrap()
            .unwrap()
            .message_by_no(User(1))
            .is_some()
    );
}

#[tokio::test]
async fn first_save_takes_a_free_name() {
    let mut fixture = Fixture::spawn(two_ais(), None, false);
    let store = fixture.store();
    store.save(&Room::new("test")).unwrap();
    fixture.input("질문").await;
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::RoomSaved).await;
    assert_eq!(fixture.room.lock().unwrap().name, "test-2");
    assert!(store.load("test").unwrap().unwrap().messages.is_empty());
    assert!(
        store
            .load("test-2")
            .unwrap()
            .unwrap()
            .message_by_no(User(1))
            .is_some()
    );
}

#[tokio::test]
async fn image_before_first_message_leaves_no_room_folder() {
    let mut fixture = Fixture::spawn(two_ais(), None, false);
    let store = fixture.store();
    let room_dir = store.room_dir("test").unwrap();
    let staged = {
        let mut files = fixture.files.lock().unwrap();
        files
            .record_history(&store, "test", &["/who".into(), "@gpt [image #1]".into()])
            .unwrap();
        files
            .attachments_dir(&store, "test")
            .unwrap()
            .join("image.png")
    };
    fs::write(&staged, b"image data").unwrap();
    assert!(!room_dir.exists());

    fixture
        .commands
        .send(Cmd::UserInput(
            "@gpt [image #1]".into(),
            vec![staged.clone()],
        ))
        .await
        .unwrap();
    fixture.expect(Event::Message(1)).await;
    fixture.expect(Event::RoomSaved).await;
    let call = fixture.call().await;
    let saved = room_dir.join("attachments/image.png");
    assert_eq!(call.request.attachments, std::slice::from_ref(&saved));
    assert!(!staged.exists());
    assert_eq!(fs::read(&saved).unwrap(), b"image data");
    assert_eq!(
        store.load("test").unwrap().unwrap().messages[0].attachments,
        [saved]
    );
    assert_eq!(store.load_history("test"), ["/who", "@gpt [image #1]"]);
}

fn session_in(id: &str, folder: &std::path::Path) -> HarnessSession {
    HarnessSession {
        cwd: Some(folder.to_str().unwrap().into()),
        ..saved_session(id)
    }
}

async fn import(fixture: &mut Fixture, session: HarnessSession) {
    fixture
        .commands
        .send(Cmd::ImportSession {
            company: Company::OpenAI,
            session,
            target: None,
        })
        .await
        .unwrap();
    fixture.expect(Event::System("gpt 참여".into())).await;
}

#[tokio::test]
async fn imported_session_works_in_its_own_folder_until_clear() {
    let mut fixture = Fixture::new(Room::new("방"));
    let launch = fixture.root.join("launch");
    let other = fixture.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    import(&mut fixture, session_in("codex-session", &other)).await;

    // A relative attachment was typed in perch's folder, not the session's.
    fixture
        .commands
        .send(Cmd::UserInput("첫 질문".into(), vec!["note.txt".into()]))
        .await
        .unwrap();
    let call = fixture.call().await;
    assert_eq!(call.request.workdir, other);
    assert_eq!(call.request.attachments, vec![launch.join("note.txt")]);
    call.answer("답");

    fixture.input("/clear @gpt").await;
    fixture.input("@gpt 다시").await;
    let call = fixture.call().await;
    assert_eq!(call.request.session_id, None);
    assert_eq!(call.request.workdir, launch);
    call.answer("답");
}

#[tokio::test]
async fn resumed_participant_moves_to_the_new_sessions_folder() {
    let mut fixture = Fixture::new(Room::new("방"));
    let other = fixture.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    import(&mut fixture, saved_session("first")).await;
    fixture
        .commands
        .send(Cmd::ImportSession {
            company: Company::OpenAI,
            session: session_in("second", &other),
            target: Some(1),
        })
        .await
        .unwrap();
    fixture.input("질문").await;
    let call = fixture.call().await;
    assert_eq!(call.request.session_id.as_deref(), Some("second"));
    assert_eq!(call.request.workdir, other);
    call.answer("답");
}

#[tokio::test]
async fn missing_session_folder_is_reported_not_replaced() {
    let mut fixture = Fixture::new(Room::new("방"));
    let gone = fixture.root.join("gone");
    import(&mut fixture, session_in("codex-session", &gone)).await;
    fixture.input("질문").await;
    let expected = format!("세션 폴더가 없습니다: {}", gone.display());
    loop {
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), fixture.events.recv())
            .await
            .expect("no error for the missing folder")
            .unwrap();
        if format!("{event:?}").contains(&expected) {
            break;
        }
    }
    assert!(fixture.calls.try_recv().is_err());
}

#[tokio::test]
async fn attach_uses_the_sessions_folder() {
    let mut fixture = Fixture::new(Room::new("방"));
    let other = fixture.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    import(&mut fixture, session_in("codex-session", &other)).await;
    fixture.input("/attach @gpt").await;
    fixture
        .expect(Event::Attach {
            from: 1,
            company: Company::OpenAI,
            session_id: "codex-session".into(),
            workdir: other,
        })
        .await;
}

#[tokio::test]
async fn concise_off_skips_response_guidance_for_new_session() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("/concise off").await;
    fixture.expect(Event::System("간결 답변: 끔".into())).await;
    fixture.input("@gpt 질문").await;
    let call = fixture.call().await;
    assert_eq!(
        call.request.guidance,
        Some(config::guidance_for(&["claude", "gpt"], false))
    );
    assert_eq!(call.request.message, "질문");
    call.answer("답");
}

#[tokio::test]
async fn concise_change_notifies_live_sessions_once() {
    let mut room = two_ais();
    room.add_participant(Company::Google, "gemini", "");
    room.participants[0].session_id = Some("live".into());
    room.participants[1].session_id = Some("imported".into());
    room.participants[1].guidance_pending = true;
    for ai in &mut room.participants {
        ai.pending_notices.clear();
    }
    let mut fixture = Fixture::new(room);
    for (value, label, count) in [
        ("on", "켬", 0),
        ("off", "끔", 1),
        ("on", "켬", 1),
        ("on", "켬", 1),
    ] {
        fixture.input(&format!("/concise {value}")).await;
        fixture
            .expect(Event::System(format!("간결 답변: {label}")))
            .await;
        let room = fixture.room.lock().unwrap();
        assert!(
            room.participants[1..]
                .iter()
                .all(|ai| ai.pending_notices.is_empty())
        );
        assert_eq!(room.participants[0].pending_notices.len(), count);
        if value == "off" {
            assert!(room.participants[0].pending_notices[0].starts_with("[설정] 짧게 답하라는"));
        }
    }
    fixture.input("@claude 질문").await;
    let call = fixture.call().await;
    assert!(
        call.request
            .message
            .starts_with("[설정] 지금부터 중요한 것만")
    );
    assert!(call.request.message.ends_with("\n\n질문"));
    assert_eq!(call.request.message.matches("[설정]").count(), 1);

    fixture.input("/concise off").await;
    call.answer("답");
    fixture.input("@claude 두 번째").await;
    let call = fixture.call().await;
    assert!(call.request.message.starts_with("[설정] 짧게 답하라는"));
    call.answer("답");

    fixture.input("@claude 세 번째").await;
    let call = fixture.call().await;
    assert_eq!(call.request.message, "세 번째");
    call.answer("답");

    fixture.input("@gpt 질문").await;
    let call = fixture.call().await;
    let guidance = config::guidance_for(&["claude", "gpt", "gemini"], false);
    assert_eq!(call.request.message, format!("{guidance}\n\n질문"));
    call.answer("답");
}

#[tokio::test]
async fn concise_change_during_first_guidance_reaches_the_new_session() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt 첫 질문").await;
    let first = fixture.call().await;
    assert_eq!(
        first.request.guidance,
        Some(config::guidance(&["claude", "gpt"]))
    );
    fixture.input("/concise off").await;
    while fixture.events.recv().await.unwrap() != Event::System("간결 답변: 끔".into()) {}
    assert!(
        fixture.room.lock().unwrap().participants[1]
            .pending_notices
            .is_empty()
    );
    first.answer("답");
    fixture.input("@gpt 둘째 질문").await;
    let next = fixture.call().await;
    assert!(next.request.message.starts_with("[설정] 짧게 답하라는"));
    next.answer("답");
}

#[tokio::test]
async fn concise_notice_not_added_to_passthrough() {
    let mut room = two_ais();
    room.participants[0].session_id = Some("live".into());
    let mut fixture = Fixture::new(room);
    fixture.input("/concise off").await;
    fixture.expect(Event::System("간결 답변: 끔".into())).await;
    fixture.input("@claude //compact").await;
    let call = fixture.call().await;
    assert_eq!(call.request.message, "/compact");
    assert!(call.request.guidance.is_none());
    call.answer("");
    fixture.input("@claude 질문").await;
    let call = fixture.call().await;
    assert!(call.request.message.contains("[설정] 짧게 답하라는"));
    call.answer("답");
}

#[tokio::test]
async fn concise_tagged_changes_only_that_ai() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("/concise @claude off").await;
    fixture
        .expect(Event::System("claude 간결 답변: 끔".into()))
        .await;
    fixture.input("/concise").await;
    fixture
        .expect(Event::System("간결 답변: 켬(gpt) · 끔(claude)".into()))
        .await;
    let room = fixture.store().load("test").unwrap().unwrap();
    assert!(room.concise);
    assert!(!room.participants[0].concise);
    assert!(room.participants[1].concise);
}

#[tokio::test]
async fn multi_target_harness_command_cancels_all_if_any_unsupported() {
    let mut fixture = Fixture::new(two_ais());
    // gpt supports /review (built-in RPC), claude does not have it in cache.
    fixture.input("@claude @gpt /review").await;
    fixture
        .expect(Event::System(
            "claude: /review는 지원하지 않는 명령입니다 · 원문으로 보내려면 @claude //review"
                .into(),
        ))
        .await;
    assert!(fixture.calls.try_recv().is_err());
}

#[tokio::test]
async fn tui_only_harness_command_suggests_attach() {
    let mut fixture = Fixture::new(two_ais());
    fixture.input("@gpt /status").await;
    fixture
        .expect(Event::System(
            "gpt: /status는 TUI 전용 명령입니다 · /attach @gpt 에서 사용하세요".into(),
        ))
        .await;
    assert!(fixture.calls.try_recv().is_err());
}

#[tokio::test]
async fn cached_commands_allow_immediate_execution() {
    let root = std::env::temp_dir().join(format!(
        "perch-cmd-cache-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let launch = root.join("launch");
    let store = Store::new(root.clone(), &launch);
    store
        .save_commands(
            &launch,
            Company::Anthropic,
            &[HarnessCommand {
                name: "custom-skill".into(),
                description: "사용자 스킬".into(),
            }],
        )
        .unwrap();
    let room = two_ais();
    store.save(&room).unwrap();
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let (closed_tx, _closed) = mpsc::unbounded_channel();
    let (commands, mut events, _room) = Engine::spawn(
        Arc::new(Fake {
            calls: calls_tx,
            closed: closed_tx,
            google_checks: None,
        }),
        room,
        store,
        launch,
    );
    commands
        .send(Cmd::UserInput("@claude /custom-skill arg".into(), Vec::new()))
        .await
        .unwrap();
    let call = calls.recv().await.unwrap();
    assert_eq!(call.request.message, "/custom-skill arg");
    call.answer("실행됨");
    while let Some(event) = events.recv().await {
        if matches!(event, Event::Message(1)) {
            break;
        }
    }
    let _ = fs::remove_dir_all(&root);
}
