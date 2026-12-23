use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use serde_json::{Map, Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};

use super::{
    CliError, CliEvent, CliReply, CliRequest, HarnessCommand, Question, QuestionAnswer,
    RequestAnswer, RequestOption, image_base64,
    label::{line_summary, shell_label, tool_label},
    prompt,
    runner::{LineTransport, LiveProcess},
};
use crate::config::{CLI_TIMEOUT_SECS, Company, cli_command};

const TIMEOUT: Duration = Duration::from_secs(CLI_TIMEOUT_SECS);

fn build_args(req: &CliRequest) -> Vec<String> {
    let mut args = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
        "--thinking-display",
        "summarized",
        "--model",
        &req.model,
        "--effort",
        &req.effort,
    ]
    .map(str::to_owned)
    .to_vec();

    if let Some(mode) = &req.permission_mode {
        // The startup flag spells the protocol's default mode "manual".
        let mode = if mode == "default" { "manual" } else { mode };
        args.extend(["--permission-mode".to_owned(), mode.to_owned()]);
    }
    if let Some(session_id) = &req.session_id {
        args.extend(["--resume".to_owned(), session_id.clone()]);
    } else if let Some(guidance) = &req.guidance {
        args.extend(["--append-system-prompt".to_owned(), guidance.clone()]);
    }
    args
}

type Registry = Mutex<HashMap<String, Arc<Session>>>;

#[derive(Default)]
pub(super) struct Sessions {
    registry: Arc<Registry>,
}

struct Session {
    turns: mpsc::UnboundedSender<Turn>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Session {
    fn task(&self) -> Option<JoinHandle<()>> {
        self.task.lock().expect("Claude task lock").take()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(task) = self.task() {
            task.abort();
        }
    }
}

struct Turn {
    request: CliRequest,
    events: mpsc::UnboundedSender<CliEvent>,
    reply: oneshot::Sender<Result<CliReply, CliError>>,
}

impl Sessions {
    pub(super) async fn send(
        &self,
        req: CliRequest,
        events: mpsc::UnboundedSender<CliEvent>,
    ) -> Result<CliReply, CliError> {
        self.send_with(req, events, |req| {
            LiveProcess::spawn(
                cli_command(Company::Anthropic),
                &build_args(req),
                &req.workdir,
            )
        })
        .await
    }

    async fn send_with<T: Transport + 'static>(
        &self,
        request: CliRequest,
        events: mpsc::UnboundedSender<CliEvent>,
        spawn: impl FnMut(&CliRequest) -> Result<T, CliError> + Send + 'static,
    ) -> Result<CliReply, CliError> {
        let session = {
            let mut registry = self.registry.lock().expect("Claude registry lock");
            if let Some(id) = &request.session_id
                && let Some(session) = registry
                    .get(id)
                    .filter(|session| !session.turns.is_closed())
            {
                session.clone()
            } else {
                let (turns, incoming) = mpsc::unbounded_channel();
                let session = Arc::new(Session {
                    turns,
                    task: Mutex::new(None),
                });
                let task = tokio::spawn(serve(
                    incoming,
                    Arc::downgrade(&self.registry),
                    Arc::downgrade(&session),
                    request.session_id.is_some(),
                    spawn,
                ));
                *session.task.lock().expect("Claude task lock") = Some(task);
                if let Some(id) = &request.session_id {
                    registry.insert(id.clone(), session.clone());
                }
                session
            }
        };

        let (reply, result) = oneshot::channel();
        session
            .turns
            .send(Turn {
                request,
                events,
                reply,
            })
            .map_err(|_| CliError::Failed("Claude 세션이 종료되었습니다".to_owned()))?;
        result
            .await
            .unwrap_or_else(|_| Err(CliError::Failed("Claude 세션이 종료되었습니다".to_owned())))
    }

    pub(super) async fn close(&self, session_id: &str) {
        let session = self
            .registry
            .lock()
            .expect("Claude registry lock")
            .remove(session_id);
        if let Some(task) = session.and_then(|session| session.task()) {
            task.abort();
            let _ = task.await;
        }
    }
}

trait Transport: LineTransport {
    fn stderr(&self) -> String;
}

impl Transport for LiveProcess {
    fn stderr(&self) -> String {
        self.stderr_text()
    }
}

struct LaunchSettings {
    workdir: PathBuf,
    model: String,
    effort: String,
    permission_mode: Option<String>,
}

impl LaunchSettings {
    fn new(req: &CliRequest) -> Self {
        Self {
            workdir: req.workdir.clone(),
            model: req.model.clone(),
            effort: req.effort.clone(),
            permission_mode: req.permission_mode.clone(),
        }
    }

    fn matches(&self, req: &CliRequest) -> bool {
        self.workdir == req.workdir
            && self.model == req.model
            && self.effort == req.effort
            && self.permission_mode == req.permission_mode
    }
}

// The session task serializes turns and owns the pipes through cancellation.
async fn serve<T: Transport>(
    mut incoming: mpsc::UnboundedReceiver<Turn>,
    registry: Weak<Registry>,
    session: Weak<Session>,
    mut registered: bool,
    mut spawn: impl FnMut(&CliRequest) -> Result<T, CliError>,
) {
    let mut process: Option<(T, LaunchSettings)> = None;
    let mut interrupt_id = 0;
    loop {
        let turn = if let Some((live, _)) = &mut process {
            tokio::select! {
                biased;
                line = live.next_line() => {
                    if line.is_none() {
                        process = None;
                    }
                    continue;
                }
                turn = incoming.recv() => turn,
            }
        } else {
            incoming.recv().await
        };
        let Some(mut turn) = turn else { return };
        if turn.reply.is_closed() {
            continue;
        }

        // Restart with --resume when flags change so unsetting a permission mode
        // restores the harness's own settings.
        if process
            .as_ref()
            .is_some_and(|(_, settings)| !settings.matches(&turn.request))
        {
            process = None;
        }
        if process.is_none() {
            match spawn(&turn.request) {
                Ok(live) => {
                    process = Some((live, LaunchSettings::new(&turn.request)));
                    interrupt_id = 0;
                }
                Err(error) => {
                    let _ = turn.reply.send(Err(error));
                    continue;
                }
            }
        }

        let (live, _) = process.as_mut().expect("Claude process started");
        let result = run_turn(live, &mut turn, &mut interrupt_id, |id| {
            if !registered
                && let (Some(registry), Some(session)) = (registry.upgrade(), session.upgrade())
            {
                registry
                    .lock()
                    .expect("Claude registry lock")
                    .insert(id.to_owned(), session);
                registered = true;
            }
        })
        .await;
        let reply = match result {
            Ok(reply) => reply,
            Err(error) => {
                process = None;
                Err(error)
            }
        };
        let _ = turn.reply.send(reply);
    }
}

fn user_message(request: &CliRequest) -> Value {
    let (text, mut images) = request.attachment_inputs(request.message.clone(), |path, mime| {
        let data = image_base64(path)?;
        Some(json!({
            "type": "image",
            "source": {"type": "base64", "media_type": mime, "data": data},
        }))
    });
    let content = if images.is_empty() {
        json!(text)
    } else {
        images.push(json!({"type": "text", "text": text}));
        json!(images)
    };
    json!({"type": "user", "message": {"role": "user", "content": content}})
}

async fn run_turn(
    live: &mut impl Transport,
    turn: &mut Turn,
    interrupt_id: &mut u64,
    mut register: impl FnMut(&str),
) -> Result<Result<CliReply, CliError>, CliError> {
    write_message(live, &user_message(&turn.request)).await?;

    let mut parser = StreamParser::new(&turn.request.workdir);
    let mut prompts = JoinSet::new();
    let mut interrupted = false;
    loop {
        let line = tokio::select! {
            biased;
            _ = turn.reply.closed(), if !interrupted => {
                prompts.abort_all();
                interrupted = true;
                *interrupt_id += 1;
                let interrupt = json!({
                    "type": "control_request",
                    "request_id": format!("int-{interrupt_id}"),
                    "request": { "subtype": "interrupt" },
                });
                write_message(live, &interrupt).await?;
                continue;
            }
            answer = prompts.join_next(), if !interrupted && !prompts.is_empty() => {
                let answer = answer.expect("pending Claude request")
                    .map_err(|error| CliError::Failed(error.to_string()))?;
                write_message(live, &answer).await?;
                continue;
            }
            line = live.next_line() => line.ok_or_else(|| command_error(None, &live.stderr()))?,
            _ = sleep(TIMEOUT), if interrupted || prompts.is_empty() => return Err(CliError::Timeout),
        };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if !interrupted {
            for event in parser.parse_message(&message) {
                let _ = turn.events.send(event);
            }
        }
        match message["type"].as_str() {
            Some("system") => {
                if message["subtype"] == "init"
                    && let Some(id) = message["session_id"].as_str()
                {
                    register(id);
                }
                if !interrupted && let Some(event) = system_event(&message) {
                    let _ = turn.events.send(event);
                }
            }
            Some("control_request")
                if !interrupted
                    && message["request"]["subtype"] == "can_use_tool"
                    && message["request_id"].is_string() =>
            {
                prompts.spawn(answer_request(message, turn.events.clone()));
            }
            Some("result") => {
                if let Some(id) = message["session_id"].as_str() {
                    register(id);
                }
                return Ok(ResponseParser {
                    model: &turn.request.model,
                }
                .parse_result(&message, &live.stderr()));
            }
            _ => {}
        }
    }
}

fn system_event(message: &Value) -> Option<CliEvent> {
    let commands = match message["subtype"].as_str()? {
        "init" => message["slash_commands"].as_array()?,
        "commands_changed" => message["commands"].as_array()?,
        "status" => return Some(CliEvent::Status(message["status"].as_str()?.to_owned())),
        _ => return None,
    };
    let commands = commands
        .iter()
        .filter_map(|command| {
            let name = command.as_str().or_else(|| command["name"].as_str())?;
            let description = command["description"].as_str().unwrap_or_default();
            Some(HarnessCommand {
                name: name.to_owned(),
                description: description.to_owned(),
            })
        })
        .collect();
    Some(CliEvent::Commands(commands))
}

async fn write_message(live: &mut impl Transport, message: &Value) -> Result<(), CliError> {
    timeout(TIMEOUT, live.write_line(&message.to_string()))
        .await
        .map_err(|_| CliError::Timeout)?
        .map_err(|_| command_error(None, &live.stderr()))
}

async fn answer_request(message: Value, events: mpsc::UnboundedSender<CliEvent>) -> Value {
    let request = &message["request"];
    let response = if request["tool_name"] == "AskUserQuestion" {
        answer_questions(&events, &request["input"]).await
    } else {
        answer_permission(&events, request).await
    };
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": message["request_id"],
            "response": response,
        },
    })
}

async fn answer_permission(events: &mpsc::UnboundedSender<CliEvent>, request: &Value) -> Value {
    let suggestions = request["permission_suggestions"]
        .as_array()
        .filter(|suggestions| !suggestions.is_empty());
    let mut options = vec![option("allow", "허용")];
    if suggestions.is_some() {
        options.push(option("session", "이번 세션 허용"));
    }
    options.push(option("deny", "거절"));
    let title = request["display_name"]
        .as_str()
        .or_else(|| request["tool_name"].as_str())
        .unwrap_or("도구 권한");
    let answer = prompt(
        events,
        title.to_owned(),
        permission_detail(request),
        options,
        Vec::new(),
        true,
    )
    .await;
    match answer {
        RequestAnswer::Option(id) if id == "allow" => allow(request["input"].clone()),
        RequestAnswer::Option(id) if id == "session" && suggestions.is_some() => {
            let mut response = allow(request["input"].clone());
            response["updatedPermissions"] = request["permission_suggestions"].clone();
            response
        }
        RequestAnswer::RejectWith(message) => json!({"behavior": "deny", "message": message}),
        _ => deny(),
    }
}

fn permission_detail(request: &Value) -> Option<String> {
    let description = request["description"].as_str();
    let input = &request["input"];
    let target = match request["tool_name"].as_str() {
        Some("Bash") => input["command"]
            .as_str()
            .map(|command| format!("$ {command}")),
        Some("Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit") => {
            input["file_path"].as_str().map(str::to_owned)
        }
        _ if input.as_object().is_some_and(|fields| !fields.is_empty()) => Some(input.to_string()),
        _ => None,
    };
    match (description, target) {
        (Some(description), Some(target)) if description != target => {
            Some(format!("{description}\n{target}"))
        }
        (Some(description), _) => Some(description.to_owned()),
        (None, target) => target,
    }
}

async fn answer_questions(events: &mpsc::UnboundedSender<CliEvent>, input: &Value) -> Value {
    let Some(items) = input["questions"]
        .as_array()
        .filter(|items| !items.is_empty())
    else {
        return deny();
    };
    let questions: Option<Vec<_>> = items
        .iter()
        .map(|item| {
            Some(Question {
                title: item["question"].as_str()?.to_owned(),
                header: item["header"].as_str().map(str::to_owned),
                options: item["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|choice| {
                        let label = choice["label"].as_str()?;
                        Some(RequestOption {
                            description: choice["description"].as_str().map(str::to_owned),
                            ..option(label, label)
                        })
                    })
                    .collect(),
                multi_select: item["multiSelect"] == true,
                allow_text: true,
            })
        })
        .collect();
    let Some(questions) = questions else {
        return deny();
    };
    let title = questions[0].header.as_deref().unwrap_or("질문");
    let RequestAnswer::Answers(responses) = prompt(
        events,
        title.to_owned(),
        None,
        Vec::new(),
        questions.clone(),
        false,
    )
    .await
    else {
        return deny();
    };
    if responses.len() != questions.len() {
        return deny();
    }

    let mut answers = Map::new();
    for (question, response) in questions.into_iter().zip(responses) {
        let text = match response {
            QuestionAnswer::Text(text) => text,
            QuestionAnswer::Chosen(ids)
                if !ids.is_empty() && (question.multi_select || ids.len() == 1) =>
            {
                let labels: Option<Vec<_>> = ids
                    .iter()
                    .map(|id| {
                        question
                            .options
                            .iter()
                            .find(|choice| choice.id == *id)
                            .map(|choice| choice.label.as_str())
                    })
                    .collect();
                let Some(labels) = labels else {
                    return deny();
                };
                labels.join(", ")
            }
            QuestionAnswer::Chosen(_) => return deny(),
        };
        answers.insert(question.title, Value::String(text));
    }
    let mut updated = input.clone();
    updated["answers"] = Value::Object(answers);
    allow(updated)
}

fn option(id: &str, label: &str) -> RequestOption {
    RequestOption {
        id: id.to_owned(),
        label: label.to_owned(),
        description: None,
    }
}

fn allow(input: Value) -> Value {
    json!({ "behavior": "allow", "updatedInput": input })
}

fn deny() -> Value {
    json!({ "behavior": "deny", "message": "User denied this action." })
}

struct StreamParser<'a> {
    workdir: &'a Path,
    reads: HashSet<String>,
    pending_text: Vec<String>,
}

impl<'a> StreamParser<'a> {
    fn new(workdir: &'a Path) -> Self {
        Self {
            workdir,
            reads: HashSet::new(),
            pending_text: Vec::new(),
        }
    }

    fn parse_message(&mut self, message: &Value) -> Vec<CliEvent> {
        let kind = message["type"].as_str();
        if kind == Some("stream_event") {
            let event = &message["event"];
            if event["type"] == "content_block_delta"
                && event["delta"]["type"] == "text_delta"
                && let Some(text) = event["delta"]["text"].as_str()
            {
                return vec![CliEvent::TextDelta(text.to_owned())];
            }
            return Vec::new();
        }
        if kind == Some("result") {
            self.pending_text.clear();
        }
        let Some(blocks) = message["message"]["content"].as_array() else {
            return Vec::new();
        };
        let mut events = Vec::new();
        for block in blocks {
            if let Some(event) = self.parse_block(kind, block) {
                if matches!(event, CliEvent::ToolStarted { .. }) {
                    let commentary = std::mem::take(&mut self.pending_text).join("\n\n");
                    if !commentary.trim().is_empty() {
                        events.push(CliEvent::Commentary(commentary));
                    }
                }
                events.push(event);
            }
        }
        events
    }

    fn parse_block(&mut self, kind: Option<&str>, block: &Value) -> Option<CliEvent> {
        match (kind, block["type"].as_str()) {
            (Some("assistant"), Some("text")) => {
                let text = block["text"].as_str()?;
                if !text.trim().is_empty() {
                    self.pending_text.push(text.to_owned());
                }
                None
            }
            (Some("assistant"), Some("tool_use")) => {
                let id = block["id"].as_str()?.to_owned();
                let name = block["name"].as_str()?;
                if name == "Read" {
                    self.reads.insert(id.clone());
                }
                Some(CliEvent::ToolStarted {
                    id,
                    label: self.label(name, &block["input"]),
                })
            }
            (Some("assistant"), Some("thinking")) => {
                let text = block["thinking"].as_str()?;
                (!text.trim().is_empty()).then(|| CliEvent::Thinking(text.to_owned()))
            }
            (Some("user"), Some("tool_result")) => {
                let id = block["tool_use_id"].as_str()?.to_owned();
                let read = self.reads.remove(&id);
                Some(CliEvent::ToolFinished {
                    id,
                    result: tool_result_summary(block, read),
                })
            }
            _ => None,
        }
    }

    fn label(&self, name: &str, input: &Value) -> String {
        let arg = match name {
            "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
                input["file_path"].as_str().map(|path| {
                    Path::new(path)
                        .strip_prefix(self.workdir)
                        .ok()
                        .and_then(Path::to_str)
                        .unwrap_or(path)
                })
            }
            "Bash" => {
                return input["command"]
                    .as_str()
                    .map_or_else(|| tool_label(name, None), shell_label);
            }
            "Grep" | "Glob" => input["pattern"].as_str(),
            "WebFetch" => input["url"].as_str(),
            "WebSearch" => input["query"].as_str(),
            "Task" | "Agent" => input["description"].as_str(),
            _ => input
                .as_object()
                .and_then(|input| input.values().find_map(Value::as_str)),
        };
        let name = name
            .strip_prefix("mcp__")
            .and_then(|name| name.split_once("__"))
            .map_or(name, |(_, tool)| tool);
        tool_label(name, arg)
    }
}

fn tool_result_summary(block: &Value, read: bool) -> String {
    if block["is_error"].as_bool() == Some(true) {
        return "오류".to_owned();
    }
    let content = &block["content"];
    if let Some(text) = content.as_str() {
        // Read numbers the empty line after the file's last newline.
        if read {
            let (body, last) = text.rsplit_once('\n').unwrap_or(("", text));
            if let Some(number) = last.strip_suffix('\t')
                && !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit())
            {
                return line_summary(body);
            }
        }
        return line_summary(text);
    }
    let text = content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    line_summary(&text)
}

struct ResponseParser<'a> {
    model: &'a str,
}

impl ResponseParser<'_> {
    #[cfg(test)]
    fn parse(
        &self,
        stdout: &[u8],
        stderr: &str,
        exit_code: Option<i32>,
    ) -> Result<CliReply, CliError> {
        let response = stdout
            .rsplit(|&byte| byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
            .find(|line| line["type"].as_str() == Some("result"));
        if exit_code != Some(0) {
            return Err(command_error(response.as_ref(), stderr));
        }
        let response =
            response.ok_or_else(|| CliError::Parse("result 줄이 없습니다".to_owned()))?;
        self.parse_result(&response, stderr)
    }

    fn parse_result(&self, response: &Value, stderr: &str) -> Result<CliReply, CliError> {
        if response["is_error"].as_bool() == Some(true) {
            return Err(command_error(Some(response), stderr));
        }

        let text = response["result"]
            .as_str()
            .ok_or_else(|| CliError::Parse("result 문자열이 없습니다".to_owned()))?;
        let session_id = response["session_id"]
            .as_str()
            .ok_or_else(|| CliError::Parse("session_id 문자열이 없습니다".to_owned()))?;

        // A turn that uses tools makes several API calls and `usage` sums them all; the
        // last call's input is what the context holds now.
        let usage = match response["usage"]["iterations"].as_array() {
            Some(calls) if !calls.is_empty() => &calls[calls.len() - 1],
            _ => &response["usage"],
        };
        let context_now = (|| {
            usage["input_tokens"]
                .as_u64()?
                .checked_add(usage["cache_creation_input_tokens"].as_u64()?)?
                .checked_add(usage["cache_read_input_tokens"].as_u64()?)
        })();

        let context_max = response["modelUsage"].as_object().and_then(|models| {
            let usage = if models.len() == 1 {
                models.values().next()?
            } else {
                models.get(self.model)?
            };
            usage["contextWindow"].as_u64()
        });

        Ok(CliReply {
            text: text.to_owned(),
            session_id: session_id.to_owned(),
            context_now,
            context_max,
        })
    }
}

fn command_error(response: Option<&Value>, stderr: &str) -> CliError {
    if stderr
        .lines()
        .any(|line| line.starts_with("No conversation found with session ID:"))
    {
        return CliError::ResumeFailed;
    }
    if stderr
        .lines()
        .any(|line| line.starts_with("[claude-code:unrecognized_model]"))
        || response.is_some_and(|response| {
            response["api_error_status"].as_u64() == Some(404)
                && response["result"].as_str().is_some_and(|result| {
                    result.starts_with("There's an issue with the selected model")
                })
        })
    {
        return CliError::BadModel;
    }
    let text = response
        .and_then(|response| response["result"].as_str())
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| stderr.lines().next().unwrap_or_default());
    CliError::Failed(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Backend, CliBackend};
    use crate::cli::{HarnessRequest, RequestKind};
    use std::{fs, time::SystemTime};

    const FIRST: &[u8] = include_bytes!("../../tests/fixtures/claude/first.json");
    const RESUME_REPLY: &[u8] = include_bytes!("../../tests/fixtures/claude/resume.json");
    const RESUME_CHANGED: &[u8] =
        include_bytes!("../../tests/fixtures/claude/resume_model_changed.json");
    const TOOL_TURNS: &[u8] = include_bytes!("../../tests/fixtures/claude/tool_turns.json");
    const BAD_MODEL: &[u8] = include_bytes!("../../tests/fixtures/claude/error_bad_model.json");
    const BAD_MODEL_LOG: &str = include_str!("../../tests/fixtures/claude/error_bad_model.txt");
    const BAD_SESSION_LOG: &str = include_str!("../../tests/fixtures/claude/resume_bad_id.txt");
    const STREAM_PLAIN: &str = include_str!("../../tests/fixtures/claude/stream_plain.jsonl");
    const STREAM_TOOL: &str = include_str!("../../tests/fixtures/claude/stream_tool.jsonl");
    const STREAM_RESUME: &str = include_str!("../../tests/fixtures/claude/stream_resume.jsonl");
    const STREAM_BAD_MODEL: &str =
        include_str!("../../tests/fixtures/claude/stream_error_bad_model.jsonl");
    const STREAM_BAD_MODEL_LOG: &str =
        include_str!("../../tests/fixtures/claude/stream_error_bad_model.stderr.txt");
    const STREAM_BAD_SESSION: &str =
        include_str!("../../tests/fixtures/claude/stream_resume_bad_id.jsonl");
    const STREAM_BAD_SESSION_LOG: &str =
        include_str!("../../tests/fixtures/claude/stream_resume_bad_id.stderr.txt");
    const SESSION_ID: &str = "d67a1342-e1df-49ff-8900-4338feb8715c";
    const HAIKU: &str = "claude-haiku-5-5";
    const SONNET: &str = "claude-sonnet-5-5";

    fn request() -> CliRequest {
        CliRequest {
            company: Company::Anthropic,
            model: HAIKU.to_owned(),
            effort: "low".to_owned(),
            message: "OK라고만 답해".to_owned(),
            session_id: None,
            guidance: Some(crate::config::guidance(&["claude"])),
            workdir: PathBuf::new(),
            permission_mode: None,
            attachments: Vec::new(),
        }
    }

    #[test]
    fn claude_image_block() {
        let test = crate::store::tests::TestStore::new();
        let mut req = request();
        req.workdir = test.store().room_dir("images").unwrap();
        std::fs::create_dir_all(&req.workdir).unwrap();
        let png = b"\x89PNG\r\n\x1a\n";
        std::fs::write(req.workdir.join("drop.PNG"), png).unwrap();
        req.attachments.push("drop.PNG".into());

        assert_eq!(
            user_message(&req)["message"]["content"],
            json!([
                {"type": "image", "source": {
                    "type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="
                }},
                {"type": "text", "text": req.message}
            ])
        );
    }

    #[test]
    fn claude_new_session_uses_append_system_prompt() {
        let mut req = request();
        req.guidance = Some("안내문".to_owned());
        let args = build_args(&req);
        assert!(args.iter().any(|arg| arg == "--include-partial-messages"));
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--append-system-prompt", "안내문"])
        );
        assert!(
            !args
                .iter()
                .any(|arg| arg == "--system-prompt" || arg == &req.message)
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--input-format", "stream-json"])
        );

        req.session_id = Some(SESSION_ID.to_owned());
        let args = build_args(&req);
        assert!(args.iter().any(|arg| arg == "--include-partial-messages"));
        assert!(args.windows(2).any(|pair| pair == ["--resume", SESSION_ID]));
        assert!(!args.iter().any(|arg| arg == "--append-system-prompt"));
    }

    // The fixture acts as a duplex peer: it only releases output after receiving
    // the matching input and remains open at the end of the transcript.
    struct Fixture {
        lines: std::collections::VecDeque<Value>,
        awaiting_interrupt: Option<oneshot::Sender<()>>,
        exit_at_end: bool,
    }

    impl Fixture {
        fn new(transcript: &str) -> Self {
            Self {
                awaiting_interrupt: None,
                exit_at_end: false,
                lines: transcript
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect(),
            }
        }

        fn user_request(&self, mut req: CliRequest) -> CliRequest {
            req.message = self
                .lines
                .iter()
                .find(|line| line["dir"] == "in" && line["msg"]["type"] == "user")
                .unwrap()["msg"]["message"]["content"]
                .as_str()
                .unwrap()
                .to_owned();
            req
        }
    }

    impl LineTransport for Fixture {
        async fn write_line(&mut self, line: &str) -> std::io::Result<()> {
            let actual: Value = serde_json::from_str(line).unwrap();
            let expected = self.lines.pop_front().expect("unexpected input");
            assert_eq!(expected["dir"], "in");
            assert_eq!(actual, expected["msg"]);
            Ok(())
        }

        async fn next_line(&mut self) -> Option<String> {
            if let Some(line) = self.lines.pop_front_if(|line| line["dir"] == "out") {
                return Some(line["msg"].to_string());
            }
            if self
                .lines
                .front()
                .is_some_and(|line| line["msg"]["request"]["subtype"] == "interrupt")
                && let Some(sender) = self.awaiting_interrupt.take()
            {
                let _ = sender.send(());
            }
            if self.exit_at_end && self.lines.is_empty() {
                return None;
            }
            std::future::pending().await
        }
    }

    impl Transport for Fixture {
        fn stderr(&self) -> String {
            String::new()
        }
    }

    #[tokio::test]
    async fn claude_proto_two_turns_reuse_one_process() {
        let mut fixture = Fixture::new(include_str!(
            "../../tests/fixtures/claude/proto_two_turns.jsonl"
        ));
        // This connection starts directly with the first user message.
        fixture.lines.drain(..6);
        let mut req = fixture.user_request(request());
        let sessions = Sessions::default();
        let (events, _rx) = mpsc::unbounded_channel();
        let first = sessions
            .send_with(req.clone(), events.clone(), {
                let mut fixture = Some(fixture);
                move |_| Ok(fixture.take().expect("only one process is needed"))
            })
            .await
            .unwrap();
        req.session_id = Some(first.session_id.clone());
        req.message = "What was the first line? Answer with one word.".to_owned();
        let second = sessions
            .send_with::<Fixture>(req, events, |_| panic!("spawned again"))
            .await
            .unwrap();
        assert_eq!(second.session_id, first.session_id);
        assert_eq!(second.text, "hello");
        sessions.close(&first.session_id).await;
    }

    async fn round_trip(fixture: Fixture, check: impl FnOnce(HarnessRequest)) {
        let sessions = Sessions::default();
        let req = fixture.user_request(request());
        let (events, mut rx) = mpsc::unbounded_channel();
        let reply = sessions.send_with(req, events, {
            let mut fixture = Some(fixture);
            move |_| Ok(fixture.take().unwrap())
        });
        let receive = async {
            while let Some(event) = rx.recv().await {
                if let CliEvent::Request(request) = event {
                    check(request);
                    return;
                }
            }
            panic!("no Claude request");
        };
        let (reply, ()) = timeout(Duration::from_secs(2), async {
            tokio::join!(reply, receive)
        })
        .await
        .unwrap();
        assert!(reply.is_ok(), "{reply:?}");
    }

    #[tokio::test]
    async fn claude_proto_permission_round_trip() {
        for (fixture, answer) in [
            (
                include_str!("../../tests/fixtures/claude/proto_permission_allow.jsonl"),
                RequestAnswer::Option("allow".to_owned()),
            ),
            (
                include_str!("../../tests/fixtures/claude/proto_permission_deny.jsonl"),
                RequestAnswer::Reject,
            ),
            (
                include_str!("../../tests/fixtures/claude/proto_permission_always.jsonl"),
                RequestAnswer::Option("session".to_owned()),
            ),
        ] {
            round_trip(Fixture::new(fixture), |request| {
                assert_eq!(request.kind, RequestKind::Permission);
                assert_eq!(request.title, "Write");
                assert_eq!(
                    request.options,
                    [
                        option("allow", "허용"),
                        option("session", "이번 세션 허용"),
                        option("deny", "거절")
                    ]
                );
                assert!(request.questions.is_empty());
                request.reply.send(answer);
            })
            .await;
        }
    }

    #[tokio::test]
    async fn claude_proto_question_round_trip() {
        let transcript = include_str!("../../tests/fixtures/claude/proto_question.jsonl");
        for answer in [
            QuestionAnswer::Chosen(vec!["Red".into()]),
            QuestionAnswer::Text("Green".into()),
        ] {
            let mut fixture = Fixture::new(transcript);
            if let QuestionAnswer::Text(text) = &answer {
                let response = fixture
                    .lines
                    .iter_mut()
                    .find(|line| line["msg"]["type"] == "control_response")
                    .unwrap();
                response["msg"]["response"]["response"]["updatedInput"]["answers"]["Which color do you prefer?"] =
                    Value::String(text.clone());
            }
            round_trip(fixture, |request| {
                assert_eq!(request.kind, RequestKind::Question);
                let [question] = request.questions.as_slice() else {
                    panic!("expected one question");
                };
                assert_eq!(question.title, "Which color do you prefer?");
                assert_eq!(
                    question
                        .options
                        .iter()
                        .map(|choice| choice.id.as_str())
                        .collect::<Vec<_>>(),
                    ["Red", "Blue"]
                );
                assert!(question.allow_text);
                request.reply.send(RequestAnswer::Answers(vec![answer]));
            })
            .await;
        }
    }

    const MULTI_QUESTION: &str =
        include_str!("../../tests/fixtures/claude/proto_question_multi.jsonl");

    #[tokio::test]
    async fn bundled_questions_make_one_request() {
        let fixture = Fixture::new(MULTI_QUESTION);
        let message = &fixture
            .lines
            .iter()
            .find(|line| line["msg"]["type"] == "control_request")
            .unwrap()["msg"];
        let (events, mut received) = mpsc::unbounded_channel();
        let respond = async {
            let Some(CliEvent::Request(request)) = received.recv().await else {
                panic!("expected question bundle");
            };
            assert_eq!(request.title, "Color");
            assert!(request.options.is_empty());
            let [color, fruits] = request.questions.as_slice() else {
                panic!("expected two questions");
            };
            assert!(!color.multi_select);
            assert!(fruits.multi_select);
            assert!(fruits.allow_text);
            assert_eq!(
                fruits.options[0].description.as_deref(),
                Some("Apple is one of the fruits you like")
            );
            request.reply.send(RequestAnswer::Reject);
        };
        timeout(Duration::from_secs(2), async {
            tokio::join!(answer_request(message.clone(), events), respond)
        })
        .await
        .unwrap();
        assert!(received.try_recv().is_err());
    }

    #[tokio::test]
    async fn multi_select_answer_format() {
        round_trip(Fixture::new(MULTI_QUESTION), |request| {
            request.reply.send(RequestAnswer::Answers(vec![
                QuestionAnswer::Chosen(vec!["Red".into()]),
                QuestionAnswer::Chosen(vec!["Apple".into(), "Banana".into()]),
            ]));
        })
        .await;
    }

    #[tokio::test]
    async fn deny_reason_is_sent_as_message() {
        let (events, mut received) = mpsc::unbounded_channel();
        let permission = json!({"tool_name": "Write"});
        let respond = async {
            let Some(CliEvent::Request(request)) = received.recv().await else {
                panic!("expected permission request");
            };
            assert!(request.deny_text);
            request.reply.send(RequestAnswer::RejectWith("이유".into()));
        };
        let (response, ()) = tokio::join!(answer_permission(&events, &permission), respond);
        assert_eq!(response, json!({"behavior": "deny", "message": "이유"}));
    }

    #[test]
    fn permission_detail_includes_command_and_path() {
        let command = json!({
            "tool_name": "Bash", "description": "Check formatting",
            "input": {"command": "cargo fmt --check\ngit status --porcelain"}
        });
        assert_eq!(
            permission_detail(&command).as_deref(),
            Some("Check formatting\n$ cargo fmt --check\ngit status --porcelain")
        );
        for tool in ["Read", "Write", "Edit", "MultiEdit", "NotebookEdit"] {
            let request = json!({
                "tool_name": tool, "description": "Change a file",
                "input": {"file_path": "/tmp/note.txt", "content": "new contents"}
            });
            assert_eq!(
                permission_detail(&request).as_deref(),
                Some("Change a file\n/tmp/note.txt")
            );
        }
    }

    async fn replay(fixture: Fixture) -> Vec<CliEvent> {
        let sessions = Sessions::default();
        let req = fixture.user_request(request());
        let (events, mut rx) = mpsc::unbounded_channel();
        let mut fixture = Some(fixture);
        sessions
            .send_with(req, events, move |_| Ok(fixture.take().unwrap()))
            .await
            .unwrap();
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[tokio::test]
    async fn claude_proto_init_lists_commands() {
        let mut fixture = Fixture::new(include_str!(
            "../../tests/fixtures/claude/proto_two_turns.jsonl"
        ));
        fixture.lines.drain(..6);
        let events = replay(fixture).await;
        let mut lists = events.iter().filter_map(|event| match event {
            CliEvent::Commands(commands) => Some(commands),
            _ => None,
        });
        assert!(lists.next().unwrap().contains(&HarnessCommand {
            name: "compact".to_owned(),
            description: String::new(),
        }));
        assert!(
            lists
                .next()
                .unwrap()
                .iter()
                .any(|command| !command.description.is_empty())
        );
    }

    #[tokio::test]
    async fn claude_proto_thinking_is_reported() {
        let events = replay(Fixture::new(include_str!(
            "../../tests/fixtures/claude/proto_thinking_flag_nopartial.jsonl"
        )))
        .await;
        assert!(events.iter().any(|event| matches!(event,
            CliEvent::Thinking(text) if text.starts_with("I'm working through the sheep riddle")
        )));
        let events = replay(Fixture::new(include_str!(
            "../../tests/fixtures/claude/proto_thinking.jsonl"
        )))
        .await;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, CliEvent::Thinking(_)))
        );
    }

    #[tokio::test]
    async fn claude_proto_drop_sends_interrupt() {
        let mut fixture = Fixture::new(include_str!(
            "../../tests/fixtures/claude/proto_interrupt.jsonl"
        ));
        let (waiting, ready) = oneshot::channel();
        fixture.awaiting_interrupt = Some(waiting);
        let mut req = fixture.user_request(request());
        let id = fixture
            .lines
            .iter()
            .find_map(|line| line["msg"]["session_id"].as_str())
            .unwrap()
            .to_owned();
        let sessions = Sessions::default();
        let (events, _rx) = mpsc::unbounded_channel();
        let mut fixture = Some(fixture);
        let mut first = Box::pin(sessions.send_with(req.clone(), events.clone(), move |_| {
            Ok(fixture.take().unwrap())
        }));
        timeout(Duration::from_secs(2), async {
            tokio::select! {
                reply = &mut first => panic!("turn completed before interrupt: {reply:?}"),
                ready = ready => ready.unwrap(),
            }
        })
        .await
        .unwrap();
        drop(first);

        req.session_id = Some(id.clone());
        req.message = "Reply with exactly: ok".to_owned();
        let reply = timeout(
            Duration::from_secs(2),
            sessions.send_with::<Fixture>(req, events, |_| panic!("spawned after interruption")),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(reply.session_id, id);
        assert_eq!(reply.text, "ok");
    }

    #[tokio::test]
    async fn claude_model_change_is_applied() {
        let first = Fixture::new(include_str!(
            "../../tests/fixtures/claude/proto_resume_first.jsonl"
        ));
        let second = Fixture::new(include_str!(
            "../../tests/fixtures/claude/proto_resume_second.jsonl"
        ));
        let mut req = first.user_request(request());
        let resumed = second.user_request(request()).message;
        let sessions = Sessions::default();
        let (events, _rx) = mpsc::unbounded_channel();
        let mut fixtures = [first, second].into_iter();
        let first = sessions
            .send_with(req.clone(), events.clone(), move |req| {
                if let Some(id) = &req.session_id {
                    let args = build_args(req);
                    assert!(args.windows(2).any(|pair| pair == ["--resume", id]));
                    assert!(args.windows(2).any(|pair| pair == ["--model", SONNET]));
                    assert!(args.windows(2).any(|pair| pair == ["--effort", "high"]));
                    assert!(
                        args.windows(2)
                            .any(|pair| pair == ["--permission-mode", "plan"])
                    );
                    assert!(!args.iter().any(|arg| arg == "--append-system-prompt"));
                }
                Ok(fixtures
                    .next()
                    .expect("only the initial launch and resume are needed"))
            })
            .await
            .unwrap();

        req.message = resumed;
        req.session_id = Some(first.session_id.clone());
        req.model = SONNET.to_owned();
        req.effort = "high".to_owned();
        req.permission_mode = Some("plan".to_owned());
        let second = sessions
            .send_with::<Fixture>(req, events, |_| panic!("replaced the session task"))
            .await
            .unwrap();
        assert_eq!(second.session_id, first.session_id);
        assert!(second.text.contains("4711"));
    }

    #[tokio::test]
    async fn claude_resumes_after_process_exit() {
        let mut first = Fixture::new(include_str!(
            "../../tests/fixtures/claude/proto_resume_first.jsonl"
        ));
        first.exit_at_end = true;
        let second = Fixture::new(include_str!(
            "../../tests/fixtures/claude/proto_resume_second.jsonl"
        ));
        let mut req = first.user_request(request());
        let resumed = second.user_request(request()).message;
        let sessions = Sessions::default();
        let (events, _rx) = mpsc::unbounded_channel();
        let mut fixtures = [first, second].into_iter();
        let first = sessions
            .send_with(req.clone(), events.clone(), move |req| {
                if let Some(id) = &req.session_id {
                    assert!(
                        build_args(req)
                            .windows(2)
                            .any(|pair| pair == ["--resume", id])
                    );
                }
                Ok(fixtures.next().unwrap())
            })
            .await
            .unwrap();
        req.message = resumed;
        req.session_id = Some(first.session_id.clone());
        let second = sessions
            .send_with::<Fixture>(req, events, |_| panic!("replaced session task"))
            .await
            .unwrap();
        assert_eq!(second.session_id, first.session_id);
        assert!(second.text.contains("4711"));
    }

    #[tokio::test]
    async fn claude_is_error_result_text_is_reported() {
        // F0 obtained a bad-model error but could not obtain an expired login.
        let transcript = r#"
{"dir":"in","msg":{"type":"user","message":{"role":"user","content":"hello"}}}
{"dir":"out","msg":{"type":"result","subtype":"success","is_error":true,"terminal_reason":"api_error","result":"Please sign in again."}}
"#;
        let sessions = Sessions::default();
        let fixture = Fixture::new(transcript.trim());
        let req = fixture.user_request(request());
        let mut fixture = Some(fixture);
        let result = sessions
            .send_with(req, mpsc::unbounded_channel().0, move |_| {
                Ok(fixture.take().unwrap())
            })
            .await;
        assert_eq!(
            result,
            Err(CliError::Failed("Please sign in again.".to_owned()))
        );
    }

    #[tokio::test]
    async fn claude_read_line_count_ignores_final_newline() {
        let mut fixture = Fixture::new(include_str!(
            "../../tests/fixtures/claude/proto_two_turns.jsonl"
        ));
        fixture.lines.drain(..6);
        let events = replay(fixture).await;
        assert!(events.contains(&CliEvent::ToolFinished {
            id: "toolu_01Bd7XQ7cdPVUHKbK9eb5bBn".to_owned(),
            result: "2줄".to_owned(),
        }));

        let text = json!({ "content": "1\thello\n2\tworld\n3\t" });
        assert_eq!(tool_result_summary(&text, false), "3줄");
        let text = json!({ "content": "1\thello\n2\t\n3\t" });
        assert_eq!(tool_result_summary(&text, true), "2줄");
    }

    #[test]
    fn parses_first_and_resumed_replies() {
        let resumed_text = "첫 메시지에서 \"OK라고만 답해\"라고 시키셨습니다.";
        for (stdout, model, text, context_now) in [
            (FIRST, HAIKU, "OK", 607),
            (RESUME_REPLY, HAIKU, resumed_text, 670),
            (RESUME_CHANGED, SONNET, resumed_text, 794),
        ] {
            let reply = ResponseParser { model }.parse(stdout, "", Some(0)).unwrap();
            assert_eq!(
                reply,
                CliReply {
                    text: text.to_owned(),
                    session_id: SESSION_ID.to_owned(),
                    context_now: Some(context_now),
                    context_max: Some(1_000_000),
                }
            );
        }
    }

    #[test]
    fn context_comes_from_the_last_call_of_a_tool_using_turn() {
        // `usage` sums all three API calls (52,553); the last call alone is the context.
        let reply = ResponseParser { model: HAIKU }
            .parse(TOOL_TURNS, "", Some(0))
            .unwrap();
        assert_eq!(reply.text, "hello world");
        assert_eq!(reply.context_now, Some(2 + 114 + 17_516));
    }

    #[test]
    fn selects_requested_models_context_window() {
        let mut response: Value = serde_json::from_slice(RESUME_CHANGED).unwrap();
        response["modelUsage"][HAIKU]["contextWindow"] = Value::from(200_000);
        let stdout = serde_json::to_vec(&response).unwrap();
        let parser = ResponseParser { model: SONNET };
        let reply = parser.parse(&stdout, "", Some(0)).unwrap();
        assert_eq!(reply.context_max, Some(1_000_000));

        let reply = parser.parse(FIRST, "", Some(0)).unwrap();
        assert_eq!(reply.context_max, Some(1_000_000));
    }

    #[test]
    fn distinguishes_observed_errors() {
        let stderr = |log: &'static str| log.split_once("--- stderr\n").unwrap().1;
        let parser = ResponseParser { model: HAIKU };
        assert_eq!(
            parser.parse(BAD_MODEL, stderr(BAD_MODEL_LOG), Some(1)),
            Err(CliError::BadModel)
        );
        assert_eq!(
            parser.parse(BAD_MODEL, "", Some(1)),
            Err(CliError::BadModel)
        );
        assert_eq!(
            parser.parse(b"", stderr(BAD_SESSION_LOG), Some(1)),
            Err(CliError::ResumeFailed)
        );
    }

    fn stream_events(stdout: &str) -> Vec<CliEvent> {
        let mut parser = StreamParser::new(Path::new("/tmp/tmp.YE2ycjErq7"));
        stdout
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .flat_map(|message| parser.parse_message(&message))
            .collect()
    }

    #[test]
    fn live_text_deltas_join_to_final_answer() {
        let fixture = include_str!("../../tests/fixtures/claude/proto_live_text.jsonl");
        let mut parser = StreamParser::new(Path::new("."));
        let mut deltas = String::new();
        let mut commentary = String::new();
        let mut turns = 0;
        for line in fixture.lines() {
            let frame: Value = serde_json::from_str(line).unwrap();
            if frame["dir"] != "out" {
                continue;
            }
            let message = &frame["msg"];
            for event in parser.parse_message(message) {
                match event {
                    CliEvent::TextDelta(text) => deltas.push_str(&text),
                    CliEvent::Commentary(text) => commentary.push_str(&text),
                    _ => {}
                }
            }
            if message["type"] == "result" {
                let final_text = message["result"].as_str().unwrap();
                assert_eq!(deltas, format!("{commentary}{final_text}"));
                assert_eq!(!commentary.is_empty(), turns == 0);
                deltas.clear();
                commentary.clear();
                turns += 1;
            }
        }
        assert_eq!(turns, 2);
    }

    #[test]
    fn text_before_tool_becomes_commentary() {
        let fixture = include_str!("../../tests/fixtures/claude/proto_live_text.jsonl");
        let mut parser = StreamParser::new(Path::new("."));
        let mut streamed = String::new();
        for line in fixture.lines() {
            let frame: Value = serde_json::from_str(line).unwrap();
            let events = parser.parse_message(&frame["msg"]);
            if let [
                CliEvent::Commentary(text),
                CliEvent::ToolStarted { label, .. },
            ] = &events[..]
            {
                assert!(!text.is_empty());
                assert_eq!(text, &streamed);
                assert!(label.starts_with("Read("));
                return;
            }
            for event in events {
                if let CliEvent::TextDelta(text) = event {
                    streamed.push_str(&text);
                }
            }
        }
        panic!("fixture did not emit commentary before Read");
    }

    #[test]
    fn reads_tool_events_and_final_reply_from_stream() {
        let read_id = "toolu_01VmjBPf8CpDdbwEvSxofiQs";
        let bash_id = "toolu_0195WoaYDqEH1A8Yt5C4aasY";
        assert_eq!(
            stream_events(STREAM_TOOL),
            [
                CliEvent::ToolStarted {
                    id: read_id.to_owned(),
                    label: "Read(a.txt)".to_owned(),
                },
                CliEvent::ToolFinished {
                    id: read_id.to_owned(),
                    result: "2줄".to_owned(),
                },
                CliEvent::ToolStarted {
                    id: bash_id.to_owned(),
                    label: "$ ls".to_owned(),
                },
                CliEvent::ToolFinished {
                    id: bash_id.to_owned(),
                    result: "1줄".to_owned(),
                },
            ]
        );

        let reply = ResponseParser { model: HAIKU }
            .parse(STREAM_TOOL.as_bytes(), "", Some(0))
            .unwrap();
        assert_eq!(
            reply,
            CliReply {
                text: "**hello world** (ls 결과: `a.txt`)".to_owned(),
                session_id: "46673a6b-206e-4cc0-a590-84fc2e20bb75".to_owned(),
                context_now: Some(2 + 2_170 + 32_805),
                context_max: Some(1_000_000),
            }
        );
    }

    #[test]
    fn reads_plain_and_resumed_streams_without_tool_events() {
        let parser = ResponseParser { model: HAIKU };
        for (stdout, text, session, context_now) in [
            (
                STREAM_PLAIN,
                "안녕",
                "8ce46c69-4a1c-4f4d-bcc2-c1235d333e36",
                34_061,
            ),
            (
                STREAM_RESUME,
                "a.txt",
                "46673a6b-206e-4cc0-a590-84fc2e20bb75",
                35_792,
            ),
        ] {
            assert!(stream_events(stdout).is_empty());
            assert_eq!(
                parser.parse(stdout.as_bytes(), "", Some(0)),
                Ok(CliReply {
                    text: text.to_owned(),
                    session_id: session.to_owned(),
                    context_now: Some(context_now),
                    context_max: Some(1_000_000),
                })
            );
        }
    }

    #[test]
    fn classifies_stream_errors_without_tool_events() {
        let parser = ResponseParser { model: HAIKU };
        for (stdout, stderr, error) in [
            (STREAM_BAD_MODEL, STREAM_BAD_MODEL_LOG, CliError::BadModel),
            (
                STREAM_BAD_SESSION,
                STREAM_BAD_SESSION_LOG,
                CliError::ResumeFailed,
            ),
        ] {
            assert!(stream_events(stdout).is_empty());
            assert_eq!(parser.parse(stdout.as_bytes(), stderr, Some(1)), Err(error));
        }
        assert_eq!(
            parser.parse(STREAM_BAD_MODEL.as_bytes(), "", Some(0)),
            Err(CliError::BadModel)
        );
    }

    #[test]
    fn summarizes_denied_tools_and_array_results() {
        let stdout = r#"
not JSON
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"denied","is_error":true,"content":"Permission denied"},{"type":"tool_result","tool_use_id":"ok","content":[{"type":"text","text":"first"},{"type":"image"},{"type":"text","text":"second\nthird"}]}]}}
"#;
        assert_eq!(
            stream_events(stdout),
            [
                CliEvent::ToolFinished {
                    id: "denied".to_owned(),
                    result: "오류".to_owned()
                },
                CliEvent::ToolFinished {
                    id: "ok".to_owned(),
                    result: "3줄".to_owned()
                },
            ]
        );
    }

    #[test]
    fn uses_last_result_and_handles_missing_result() {
        let parser = ResponseParser { model: HAIKU };
        let stdout = format!("{STREAM_PLAIN}\n{STREAM_RESUME}\nnot JSON");
        let reply = parser.parse(stdout.as_bytes(), "", Some(0)).unwrap();
        assert_eq!(reply.text, "a.txt");

        assert_eq!(
            parser.parse(b"not JSON", "", Some(0)),
            Err(CliError::Parse("result 줄이 없습니다".to_owned()))
        );
        assert_eq!(
            parser.parse(b"not JSON", "failed", Some(1)),
            Err(CliError::Failed("failed".to_owned()))
        );
    }

    #[tokio::test]
    #[ignore = "requires an authenticated Claude Code CLI"]
    async fn measures_app_base_context() {
        let timestamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let workdir =
            std::env::temp_dir().join(format!("perch-claude-{}-{timestamp}", std::process::id()));
        fs::create_dir(&workdir).unwrap();
        let mut req = request();
        req.workdir = workdir.clone();

        let reply = CliBackend::default()
            .send(req, tokio::sync::mpsc::unbounded_channel().0)
            .await;
        fs::remove_dir_all(workdir).unwrap();
        let reply = reply.expect("Claude Code 호출 실패");
        assert_eq!(reply.text.trim(), "OK");
        assert!(!reply.session_id.is_empty());
        let context_now = reply
            .context_now
            .expect("Claude 컨텍스트 사용량이 없습니다");
        println!("앱 기본 맥락(6.1) = {context_now}토큰");
    }
}
