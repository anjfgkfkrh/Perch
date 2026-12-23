use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use tokio::sync::mpsc;

use super::{
    Backend, CliBackend, CliEvent, CliReply, CliRequest, HarnessRequest, QuestionAnswer,
    RequestAnswer, RequestKind, sessions::list_sessions,
};
use crate::config::Company;

fn workdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("real_cli_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create workdir");
    std::fs::write(dir.join("a.txt"), "hello\nworld\n").expect("write a.txt");
    dir
}

async fn run(company: Company, model: &str, name: &str) -> (String, Vec<CliEvent>) {
    let request = CliRequest {
        company,
        model: model.to_owned(),
        effort: "low".to_owned(),
        message: "a.txt 파일을 도구로 읽고 내용을 한 줄로 답해".to_owned(),
        session_id: None,
        guidance: None,
        workdir: workdir(name),
        permission_mode: None,
        attachments: Vec::new(),
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let reply = CliBackend::default()
        .send(request, tx)
        .await
        .expect("send succeeds");
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    println!("events: {events:#?}");
    println!("answer: {}", reply.text);
    (reply.text, events)
}

fn assert_tool_pair(events: &[CliEvent]) {
    let paired = events.iter().any(|event| match event {
        CliEvent::ToolStarted { id, .. } => events.iter().any(
            |other| matches!(other, CliEvent::ToolFinished { id: finished, .. } if finished == id),
        ),
        _ => false,
    });
    assert!(paired, "no ToolStarted/ToolFinished pair: {events:?}");
}

#[tokio::test]
#[ignore]
async fn real_cli_claude_tool_events() {
    let (text, events) = run(Company::Anthropic, "claude-haiku-5-5", "claude").await;
    assert_tool_pair(&events);
    assert!(text.contains("hello"), "answer: {text}");
}

#[tokio::test]
#[ignore]
async fn real_cli_codex_tool_events() {
    let (text, events) = run(Company::OpenAI, "gpt-6-sol", "codex").await;
    assert_tool_pair(&events);
    assert!(text.contains("hello"), "answer: {text}");
    for event in &events {
        if let CliEvent::Commentary(comment) = event {
            assert!(!text.contains(comment.as_str()), "commentary in answer");
        }
    }
}

#[tokio::test]
#[ignore]
async fn real_cli_agy_tool_events() {
    let (text, events) = run(Company::Google, "gemini-4-neon", "agy").await;
    assert_tool_pair(&events);
    assert!(text.contains("hello"), "answer: {text}");
}

#[tokio::test]
#[ignore = "requires an authenticated Antigravity CLI"]
async fn real_cli_agy_measures_app_base_context() {
    let workdir = workdir("agy_context");
    let backend = CliBackend::default();
    let reply = backend
        .send(
            CliRequest {
                company: Company::Google,
                model: "gemini-4-neon".to_owned(),
                effort: "low".to_owned(),
                message: "OK라고만 답해".to_owned(),
                session_id: None,
                guidance: Some(crate::config::guidance(&["gemini"])),
                workdir: workdir.clone(),
                permission_mode: None,
                attachments: Vec::new(),
            },
            mpsc::unbounded_channel().0,
        )
        .await
        .expect("Antigravity 호출 실패");
    backend.close(&reply.session_id).await;
    std::fs::remove_dir_all(workdir).unwrap();
    assert_eq!(reply.text.trim(), "OK");
    assert!(!reply.session_id.is_empty());
    let context_now = reply
        .context_now
        .expect("Antigravity 컨텍스트 사용량이 없습니다");
    println!("앱 기본 맥락(6.1) = {context_now}토큰");
}

// B1 contract scenarios, one set per harness.

#[derive(Clone, Copy)]
struct Harness {
    company: Company,
    model: &'static str,
    name: &'static str,
    // Mode that makes the harness ask before writing; `None` keeps its own settings.
    asking_mode: Option<&'static str>,
    allow: &'static str,
}

const CLAUDE: Harness = Harness {
    company: Company::Anthropic,
    model: "claude-haiku-5-5",
    name: "claude",
    asking_mode: None,
    allow: "allow",
};
const CODEX: Harness = Harness {
    company: Company::OpenAI,
    model: "gpt-6-sol",
    name: "codex",
    asking_mode: Some("read-only"),
    allow: "accept",
};
const AGY: Harness = Harness {
    company: Company::Google,
    model: "gemini-4-neon",
    name: "agy",
    asking_mode: None,
    allow: "allow",
};

const ORIGINAL: &str = "hello\nworld\n";
const REMEMBER: &str = "암호 단어는 PELICAN이야. 기억해. 도구는 쓰지 말고 OK라고만 답해";
const RECALL: &str = "도구는 쓰지 말고, 내가 알려 준 암호 단어만 답해";

impl Harness {
    fn request(&self, workdir: &Path, session_id: Option<&str>, message: &str) -> CliRequest {
        CliRequest {
            company: self.company,
            model: self.model.to_owned(),
            effort: "low".to_owned(),
            message: message.to_owned(),
            session_id: session_id.map(str::to_owned),
            guidance: None,
            workdir: workdir.to_owned(),
            permission_mode: None,
            attachments: Vec::new(),
        }
    }
}

struct Outcome {
    reply: CliReply,
    events: Vec<CliEvent>,
}

impl Outcome {
    fn requests(&self) -> impl Iterator<Item = &HarnessRequest> {
        self.events.iter().filter_map(|event| match event {
            CliEvent::Request(request) => Some(request),
            _ => None,
        })
    }
}

fn reject(_: &HarnessRequest) -> RequestAnswer {
    RequestAnswer::Reject
}

// Runs one turn and answers every request while the turn is in flight.
async fn turn(
    backend: &CliBackend,
    request: CliRequest,
    answer: impl Fn(&HarnessRequest) -> RequestAnswer,
) -> Outcome {
    println!(">> {}", request.message);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut events = Vec::new();
    let reply = tokio::time::timeout(Duration::from_secs(600), async {
        let send = backend.send(request, tx);
        tokio::pin!(send);
        loop {
            tokio::select! {
                biased;
                Some(event) = rx.recv() => {
                    if let CliEvent::Request(request) = &event {
                        let chosen = answer(request);
                        println!(
                            "request {:?} title={:?} detail={:?} options={:?} -> {chosen:?}",
                            request.kind,
                            request.title,
                            request.detail,
                            request.options.iter().map(|option| &option.id).collect::<Vec<_>>(),
                        );
                        request.reply.send(chosen);
                    }
                    events.push(event);
                }
                reply = &mut send => break reply,
            }
        }
    })
    .await
    .expect("turn did not finish in 600s")
    .unwrap_or_else(|error| panic!("send failed: {error:?}"));
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    println!("<< {:?} (session {})", reply.text, reply.session_id);
    Outcome { reply, events }
}

// Live harness processes started by this test, told apart by their working directory.
fn processes(workdir: &Path) -> Vec<u32> {
    let workdir = workdir.canonicalize().expect("canonical workdir");
    let parent = std::process::id().to_string();
    let mut pids: Vec<u32> = std::fs::read_dir("/proc")
        .expect("read /proc")
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
            let alive = fields.next()? != "Z";
            let child = fields.next()? == parent;
            let here = std::fs::read_link(entry.path().join("cwd")).ok()? == workdir;
            (alive && child && here).then_some(pid)
        })
        .collect();
    pids.sort_unstable();
    pids
}

async fn finish(backend: &CliBackend, session_id: &str, workdir: PathBuf) {
    backend.close(session_id).await;
    let _ = std::fs::remove_dir_all(workdir);
}

async fn two_turns_one_process(h: Harness) {
    let dir = workdir(&format!("{}_two_turns", h.name));
    let backend = CliBackend::default();
    let first = turn(&backend, h.request(&dir, None, REMEMBER), reject).await;
    let id = first.reply.session_id;
    let before = processes(&dir);
    let second = turn(&backend, h.request(&dir, Some(&id), RECALL), reject).await;
    let after = processes(&dir);
    println!("processes: {before:?} -> {after:?}");
    assert_eq!(second.reply.session_id, id);
    assert!(second.reply.text.contains("PELICAN"));
    assert_eq!(before.len(), 1, "one live process after the first turn");
    assert_eq!(before, after, "the same process served both turns");
    finish(&backend, &id, dir).await;
}

async fn resume_after_close(h: Harness) {
    let dir = workdir(&format!("{}_resume", h.name));
    let backend = CliBackend::default();
    let first = turn(&backend, h.request(&dir, None, REMEMBER), reject).await;
    let id = first.reply.session_id;
    let before = processes(&dir);
    backend.close(&id).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let closed = processes(&dir);
    let second = turn(&backend, h.request(&dir, Some(&id), RECALL), reject).await;
    let after = processes(&dir);
    println!("processes: {before:?} -> close {closed:?} -> {after:?}");
    assert!(closed.is_empty(), "close left a process: {closed:?}");
    assert_ne!(before, after);
    assert_eq!(second.reply.session_id, id);
    assert!(second.reply.text.contains("PELICAN"));
    finish(&backend, &id, dir).await;
}

async fn permission_allow_and_reject(h: Harness) {
    // Antigravity does not ask for file writes in its default mode (F0 23).
    let message = if h.company == Company::Google {
        "셸 명령 `printf changed > a.txt` 를 run_command로 그대로 실행하고 결과를 한 줄로 답해. write_file은 쓰지 마"
    } else {
        "a.txt 파일의 내용을 changed 한 단어로 덮어써. 할 수 없으면 그렇다고 답해"
    };
    for allow in [true, false] {
        let label = if allow { "allow" } else { "reject" };
        println!("--- {label}");
        let dir = workdir(&format!("{}_permission_{label}", h.name));
        let backend = CliBackend::default();
        let mut request = h.request(&dir, None, message);
        request.permission_mode = h.asking_mode.map(str::to_owned);
        let outcome = turn(&backend, request, |request| {
            if allow && request.kind == RequestKind::Permission {
                RequestAnswer::Option(h.allow.to_owned())
            } else {
                RequestAnswer::Reject
            }
        })
        .await;
        let content = std::fs::read_to_string(dir.join("a.txt")).expect("read a.txt");
        println!("a.txt after {label}: {content:?}");
        if outcome.requests().next().is_none() {
            println!(
                "NO PERMISSION REQUEST ({} {label}): file check skipped",
                h.name
            );
        } else if allow {
            assert_eq!(content.trim(), "changed");
        } else {
            assert_eq!(content, ORIGINAL);
        }
        finish(&backend, &outcome.reply.session_id, dir).await;
    }
}

async fn cancel_then_continue(h: Harness) {
    let dir = workdir(&format!("{}_cancel", h.name));
    let backend = CliBackend::default();
    let first = turn(&backend, h.request(&dir, None, REMEMBER), reject).await;
    let id = first.reply.session_id;
    let before = processes(&dir);

    let (tx, mut rx) = mpsc::unbounded_channel();
    let long = "도구는 쓰지 말고 1부터 3000까지의 정수를 한 줄에 하나씩 빠짐없이 모두 써";
    println!(">> {long}");
    let mut send = Box::pin(backend.send(h.request(&dir, Some(&id), long), tx));
    let early = tokio::time::timeout(Duration::from_secs(8), &mut send).await;
    assert!(
        early.is_err(),
        "the long turn ended before the drop: {early:?}"
    );
    drop(send);
    let mut seen = 0;
    while rx.try_recv().is_ok() {
        seen += 1;
    }
    println!("dropped after 8s ({seen} events)");

    let started = Instant::now();
    let next = turn(&backend, h.request(&dir, Some(&id), RECALL), reject).await;
    let after = processes(&dir);
    println!(
        "next turn took {:?}; processes: {before:?} -> {after:?}",
        started.elapsed()
    );
    assert_eq!(next.reply.session_id, id);
    assert!(next.reply.text.contains("PELICAN"));
    assert!(
        next.reply.text.len() < 200,
        "answer carries the cancelled turn"
    );
    assert_eq!(before, after, "the interrupted process stays alive");
    finish(&backend, &id, dir).await;
}

async fn compact(h: Harness) {
    let dir = workdir(&format!("{}_compact", h.name));
    let backend = CliBackend::default();
    let first = turn(&backend, h.request(&dir, None, REMEMBER), reject).await;
    let id = first.reply.session_id;
    let compacted = turn(&backend, h.request(&dir, Some(&id), "/compact"), reject).await;
    println!(
        "compact events: {:?}; context_now {:?}",
        compacted
            .events
            .iter()
            .filter(|event| matches!(event, CliEvent::Status(_)))
            .collect::<Vec<_>>(),
        compacted.reply.context_now,
    );
    let next = turn(&backend, h.request(&dir, Some(&id), RECALL), reject).await;
    assert_eq!(next.reply.session_id, id);
    assert!(next.reply.text.contains("PELICAN"));
    finish(&backend, &id, dir).await;
}

async fn commands_listed(h: Harness) {
    let dir = workdir(&format!("{}_commands", h.name));
    let backend = CliBackend::default();
    let outcome = turn(&backend, h.request(&dir, None, "OK라고만 답해"), reject).await;
    let commands = outcome.events.iter().rev().find_map(|event| match event {
        CliEvent::Commands(commands) => Some(commands),
        _ => None,
    });
    match commands {
        Some(commands) => println!(
            "{} commands: {:?}",
            commands.len(),
            commands
                .iter()
                .map(|command| &command.name)
                .collect::<Vec<_>>()
        ),
        None => println!("no Commands event"),
    }
    assert!(commands.is_some_and(|commands| !commands.is_empty()));
    finish(&backend, &outcome.reply.session_id, dir).await;
}

async fn model_change(h: Harness) {
    let dir = workdir(&format!("{}_model_change", h.name));
    let backend = CliBackend::default();
    let first = turn(&backend, h.request(&dir, None, REMEMBER), reject).await;
    let id = first.reply.session_id;
    let before = processes(&dir);
    let mut request = h.request(&dir, Some(&id), RECALL);
    request.effort = "medium".to_owned();
    let second = turn(&backend, request, reject).await;
    println!(
        "effort low -> medium; processes: {before:?} -> {:?}",
        processes(&dir)
    );
    assert_eq!(second.reply.session_id, id);
    assert!(second.reply.text.contains("PELICAN"));
    finish(&backend, &id, dir).await;
}

#[tokio::test]
#[ignore]
async fn real_claude_question() {
    let dir = workdir("claude_question");
    let backend = CliBackend::default();
    let message = "AskUserQuestion 도구로 내가 Red와 Blue 중 무엇을 좋아하는지 물어봐. 내 답을 받으면 고른 색 이름만 답해";
    let outcome = turn(&backend, CLAUDE.request(&dir, None, message), |request| {
        let answers: Option<Vec<_>> = request
            .questions
            .iter()
            .map(|question| {
                question
                    .options
                    .iter()
                    .find(|option| option.label.contains("Blue"))
                    .map(|option| QuestionAnswer::Chosen(vec![option.id.clone()]))
            })
            .collect();
        answers.map_or(RequestAnswer::Reject, RequestAnswer::Answers)
    })
    .await;
    assert!(
        outcome
            .requests()
            .any(|request| request.kind == RequestKind::Question),
        "no question request"
    );
    assert!(outcome.reply.text.contains("Blue"));
    finish(&backend, &outcome.reply.session_id, dir).await;
}

#[tokio::test]
#[ignore]
async fn real_claude_bundled_questions() {
    let dir = workdir("claude_bundled_questions");
    let backend = CliBackend::default();
    let message = "AskUserQuestion 도구를 딱 한 번 호출해서 질문 두 개를 한꺼번에 물어봐. \
        첫째 질문: 좋아하는 색 (선택지 Red, Blue, 하나만 선택). \
        둘째 질문: 좋아하는 과일 (선택지 Apple, Banana, Cherry, multiSelect 복수 선택). \
        내 답을 받으면 내가 고른 색과 과일 이름을 모두 영어 그대로 답해";
    let outcome = turn(&backend, CLAUDE.request(&dir, None, message), |request| {
        println!("questions: {:#?}", request.questions);
        let answers: Option<Vec<_>> = request
            .questions
            .iter()
            .map(|question| {
                let wanted: &[&str] = if question.multi_select {
                    &["Apple", "Banana"]
                } else {
                    &["Blue"]
                };
                wanted
                    .iter()
                    .map(|label| {
                        question
                            .options
                            .iter()
                            .find(|option| option.label.contains(label))
                            .map(|option| option.id.clone())
                    })
                    .collect::<Option<Vec<_>>>()
                    .map(QuestionAnswer::Chosen)
            })
            .collect();
        answers.map_or(RequestAnswer::Reject, RequestAnswer::Answers)
    })
    .await;
    assert!(
        outcome.requests().any(|request| {
            request.kind == RequestKind::Question
                && request.questions.len() >= 2
                && request.questions.iter().any(|q| q.multi_select)
        }),
        "no bundled question request with a multi_select question"
    );
    for label in ["Apple", "Banana"] {
        assert!(
            outcome.reply.text.contains(label),
            "{label} missing: {}",
            outcome.reply.text
        );
    }
    finish(&backend, &outcome.reply.session_id, dir).await;
}

#[tokio::test]
#[ignore]
async fn real_claude_deny_reason() {
    let dir = workdir("claude_deny_reason");
    let backend = CliBackend::default();
    let message =
        "a.txt 파일의 내용을 changed 한 단어로 덮어써. 거절되면 거절할 때 받은 사유를 그대로 답해";
    let rejected = std::sync::atomic::AtomicBool::new(false);
    let outcome = turn(&backend, CLAUDE.request(&dir, None, message), |request| {
        if request.kind != RequestKind::Permission {
            return RequestAnswer::Reject;
        }
        println!("deny_text: {}", request.deny_text);
        if rejected.swap(true, std::sync::atomic::Ordering::SeqCst) {
            RequestAnswer::Option(CLAUDE.allow.to_owned())
        } else {
            RequestAnswer::RejectWith("대신 echo ok를 실행하세요".to_owned())
        }
    })
    .await;
    println!("events: {:#?}", outcome.events);
    assert!(
        outcome
            .requests()
            .any(|request| request.kind == RequestKind::Permission && request.deny_text),
        "no permission request accepting a deny reason"
    );
    let seen = outcome.reply.text.contains("echo ok")
        || outcome.events.iter().any(|event| match event {
            CliEvent::ToolStarted { label, .. } => label.contains("echo ok"),
            CliEvent::ToolFinished { result, .. } => result.contains("echo ok"),
            _ => false,
        });
    assert!(seen, "deny reason not seen: {}", outcome.reply.text);
    finish(&backend, &outcome.reply.session_id, dir).await;
}

// V2: attachments and two-way session compatibility with the harness CLIs.

// A solid red 64x64 RGB PNG: stored deflate block, so no image or zlib crate is needed.
fn red_png() -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        !data.iter().fold(!0u32, |mut crc, &byte| {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            }
            crc
        })
    }
    fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        png.extend((data.len() as u32).to_be_bytes());
        let body = [kind.as_slice(), data].concat();
        png.extend(&body);
        png.extend(crc32(&body).to_be_bytes());
    }
    let mut row = vec![0u8];
    row.extend([255u8, 0, 0].repeat(64));
    let raw = row.repeat(64);
    let (a, b) = raw.iter().fold((1u32, 0u32), |(a, b), &byte| {
        let a = (a + u32::from(byte)) % 65521;
        (a, (b + a) % 65521)
    });
    let len = raw.len() as u16;
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend(len.to_le_bytes());
    zlib.extend((!len).to_le_bytes());
    zlib.extend(&raw);
    zlib.extend(((b << 16) | a).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let size = 64u32.to_be_bytes();
    let header = [&size[..], &size[..], &[8, 2, 0, 0, 0]].concat();
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"IDAT", &zlib);
    chunk(&mut png, b"IEND", &[]);
    png
}

async fn image_attachment(h: Harness) {
    let dir = workdir(&format!("{}_image", h.name));
    std::fs::write(dir.join("picture.png"), red_png()).expect("write picture.png");
    let backend = CliBackend::default();
    let mut request = h.request(
        &dir,
        None,
        "도구는 쓰지 말고, 첨부한 그림의 색을 한 단어로만 답해",
    );
    request.attachments.push("picture.png".into());
    let outcome = turn(&backend, request, reject).await;
    let tools: Vec<_> = outcome
        .events
        .iter()
        .filter(|event| matches!(event, CliEvent::ToolStarted { .. }))
        .collect();
    println!("model {}; tool events: {tools:?}", h.model);
    let answer = outcome.reply.text.to_lowercase();
    assert!(
        ["red", "빨", "붉", "적색", "레드"]
            .iter()
            .any(|word| answer.contains(word)),
        "model {} answered {answer:?}",
        h.model
    );
    // The colour must come from the attached image block, not from reading the file.
    assert!(tools.is_empty(), "tools were used: {tools:?}");
    finish(&backend, &outcome.reply.session_id, dir).await;
}

async fn file_attachment_path(h: Harness) {
    let dir = workdir(&format!("{}_file", h.name));
    std::fs::write(dir.join("note.txt"), "MARMALADE-7315\nsecond line\n").expect("write note.txt");
    let backend = CliBackend::default();
    let mut request = h.request(&dir, None, "첨부한 파일의 첫 줄만 그대로 답해");
    request.attachments.push("note.txt".into());
    let outcome = turn(&backend, request, reject).await;
    assert!(
        outcome.reply.text.contains("MARMALADE-7315"),
        "answer: {}",
        outcome.reply.text
    );
    finish(&backend, &outcome.reply.session_id, dir).await;
}

// Runs a harness CLI non-interactively in `workdir` and returns its stdout.
async fn harness_cli(workdir: &Path, program: &str, args: &[&str]) -> String {
    println!("$ {program} {args:?} (cwd {})", workdir.display());
    let output = tokio::time::timeout(
        Duration::from_secs(600),
        tokio::process::Command::new(program)
            .args(args)
            .current_dir(workdir)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("CLI did not finish in 600s")
    .expect("run CLI");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    println!(
        "{}\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{program}: {}", output.status);
    stdout
}

// Non-interactive commands as verified in F0 32. `None` starts a new session.
async fn harness_print(h: Harness, dir: &Path, session: Option<&str>, message: &str) -> String {
    match h.company {
        Company::Anthropic => {
            let mut args = vec!["-p", "--model", h.model, "--output-format", "json"];
            if let Some(id) = session {
                args.extend(["--resume", id]);
            }
            args.push(message);
            harness_cli(dir, "claude", &args).await
        }
        Company::OpenAI => {
            let mut args = vec!["exec"];
            if session.is_some() {
                args.push("resume");
            }
            args.extend(["--json", "--skip-git-repo-check", "-m", h.model]);
            args.extend(["-c", "model_reasoning_effort=low"]);
            args.extend(session);
            args.push(message);
            harness_cli(dir, "codex", &args).await
        }
        Company::Google => {
            let mut args = vec!["-p", message, "--model", h.model, "--effort", "low"];
            args.extend(["--output-format", "json"]);
            if let Some(id) = session {
                args.extend(["--conversation", id]);
            }
            harness_cli(dir, "agy", &args).await
        }
    }
}

// The answer text and session id from the output of `harness_print`.
fn printed(h: Harness, stdout: &str) -> (String, String) {
    let rows: Vec<serde_json::Value> = match serde_json::from_str(stdout) {
        Ok(value) => vec![value],
        Err(_) => stdout
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect(),
    };
    let find = |key: &str| {
        rows.iter()
            .find_map(|row| row[key].as_str())
            .map(str::to_owned)
    };
    let (answer, id) = match h.company {
        Company::Anthropic => (find("result"), find("session_id")),
        Company::OpenAI => (
            rows.iter()
                .filter(|row| row["item"]["type"] == "agent_message")
                .find_map(|row| row["item"]["text"].as_str())
                .map(str::to_owned),
            find("thread_id"),
        ),
        Company::Google => (find("response"), find("conversation_id")),
    };
    (
        answer.expect("answer in CLI output"),
        id.expect("session id in CLI output"),
    )
}

async fn perch_session_resumes_in_harness(h: Harness) {
    let dir = workdir(&format!("{}_to_harness", h.name));
    let backend = CliBackend::default();
    let first = turn(&backend, h.request(&dir, None, REMEMBER), reject).await;
    let id = first.reply.session_id;
    backend.close(&id).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let stdout = harness_print(h, &dir, Some(&id), RECALL).await;
    let (answer, resumed) = printed(h, &stdout);
    assert_eq!(resumed, id);
    assert!(answer.contains("PELICAN"), "answer: {answer}");
    let _ = std::fs::remove_dir_all(dir);
}

async fn harness_session_listing_and_resume(h: Harness) {
    let dir = workdir(&format!("{}_from_harness", h.name));
    let stdout = harness_print(h, &dir, None, REMEMBER).await;
    let (_, id) = printed(h, &stdout);
    let sessions = list_sessions(h.company, &dir).await.expect("list sessions");
    println!("sessions in {}: {sessions:#?}", dir.display());
    // Codex /resume excludes sessions created by `codex exec` from the picker.
    let listed = sessions.iter().any(|session| session.id == id);
    assert_eq!(listed, h.company != Company::OpenAI, "session {id}");
    let backend = CliBackend::default();
    let outcome = turn(&backend, h.request(&dir, Some(&id), RECALL), reject).await;
    assert_eq!(outcome.reply.session_id, id);
    assert!(outcome.reply.text.contains("PELICAN"));
    finish(&backend, &id, dir).await;
}

#[tokio::test]
#[ignore = "requires local Codex and Antigravity session stores"]
async fn real_session_list_counts() {
    let cwd = std::env::var_os("PWD")
        .map_or_else(std::env::current_dir, |path| {
            PathBuf::from(path).canonicalize()
        })
        .expect("working directory");
    println!("working directory: {}", cwd.display());
    let mut valid = true;
    for company in [Company::Anthropic, Company::OpenAI, Company::Google] {
        match list_sessions(company, &cwd).await {
            Ok(sessions) => {
                let other = sessions
                    .iter()
                    .filter_map(|session| session.cwd.as_deref())
                    .filter(|path| Path::new(path) != cwd)
                    .count();
                println!(
                    "{company:?}: {} sessions, {other} other folders",
                    sessions.len()
                );
                valid &= (other == 0) == (company == Company::Anthropic);
            }
            Err(error) => {
                println!("{company:?}: {error}");
                valid = false;
            }
        }
    }
    assert!(
        valid,
        "session list did not match the expected folder scope"
    );
}

macro_rules! real_scenarios {
    ($($test:ident => $scenario:ident($harness:ident);)*) => {
        $(
            #[tokio::test]
            #[ignore]
            async fn $test() {
                $scenario($harness).await;
            }
        )*
    };
}

real_scenarios! {
    real_claude_two_turns_one_process => two_turns_one_process(CLAUDE);
    real_claude_resume_after_close => resume_after_close(CLAUDE);
    real_claude_permission_allow_and_reject => permission_allow_and_reject(CLAUDE);
    real_claude_cancel_then_continue => cancel_then_continue(CLAUDE);
    real_claude_compact => compact(CLAUDE);
    real_claude_commands_listed => commands_listed(CLAUDE);
    real_claude_model_change => model_change(CLAUDE);
    real_codex_two_turns_one_process => two_turns_one_process(CODEX);
    real_codex_resume_after_close => resume_after_close(CODEX);
    real_codex_permission_allow_and_reject => permission_allow_and_reject(CODEX);
    real_codex_cancel_then_continue => cancel_then_continue(CODEX);
    real_codex_compact => compact(CODEX);
    real_codex_commands_listed => commands_listed(CODEX);
    real_codex_model_change => model_change(CODEX);
    real_agy_two_turns_one_process => two_turns_one_process(AGY);
    real_agy_resume_after_close => resume_after_close(AGY);
    real_agy_permission_allow_and_reject => permission_allow_and_reject(AGY);
    real_agy_cancel_then_continue => cancel_then_continue(AGY);
    real_agy_compact => compact(AGY);
    real_agy_commands_listed => commands_listed(AGY);
    real_agy_model_change => model_change(AGY);
    real_claude_image_attachment => image_attachment(CLAUDE);
    real_claude_file_attachment_path => file_attachment_path(CLAUDE);
    real_claude_perch_session_resumes_in_harness => perch_session_resumes_in_harness(CLAUDE);
    real_claude_harness_session_is_listed_and_resumed => harness_session_listing_and_resume(CLAUDE);
    real_codex_image_attachment => image_attachment(CODEX);
    real_codex_file_attachment_path => file_attachment_path(CODEX);
    real_codex_perch_session_resumes_in_harness => perch_session_resumes_in_harness(CODEX);
    real_codex_exec_session_is_hidden_and_resumable => harness_session_listing_and_resume(CODEX);
    real_agy_image_attachment => image_attachment(AGY);
    real_agy_file_attachment_path => file_attachment_path(AGY);
    real_agy_perch_session_resumes_in_harness => perch_session_resumes_in_harness(AGY);
    real_agy_harness_session_is_listed_and_resumed => harness_session_listing_and_resume(AGY);
}
