use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};

use super::{
    CliError, CliEvent, CliReply, CliRequest, HarnessCommand, Question, QuestionAnswer,
    RequestAnswer, RequestOption, ToolEvents,
    label::{exit_code_summary, line_summary, shell_label, tool_label},
    prompt,
    runner::{LineTransport, LiveProcess},
};
use crate::config::{CLI_TIMEOUT_SECS, CODEX_MODELS, CODEX_PERMISSION_MODES, Company, cli_command};

const TIMEOUT: Duration = Duration::from_secs(CLI_TIMEOUT_SECS);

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
        self.task.lock().expect("Codex task lock").take()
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
                cli_command(Company::OpenAI),
                &["app-server".to_owned()],
                &req.workdir,
            )
        })
        .await
    }

    async fn send_with<T: LineTransport + 'static>(
        &self,
        request: CliRequest,
        events: mpsc::UnboundedSender<CliEvent>,
        spawn: impl FnMut(&CliRequest) -> Result<T, CliError> + Send + 'static,
    ) -> Result<CliReply, CliError> {
        let session = {
            let mut registry = self.registry.lock().expect("Codex registry lock");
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
                *session.task.lock().expect("Codex task lock") = Some(task);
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
            .map_err(|_| CliError::Failed("Codex 세션이 종료되었습니다".to_owned()))?;
        result
            .await
            .unwrap_or_else(|_| Err(CliError::Failed("Codex 세션이 종료되었습니다".to_owned())))
    }

    pub(super) async fn close(&self, session_id: &str) {
        let session = self
            .registry
            .lock()
            .expect("Codex registry lock")
            .remove(session_id);
        if let Some(task) = session.and_then(|session| session.task()) {
            task.abort();
            let _ = task.await;
        }
    }
}

struct Connection<T> {
    transport: T,
    next_id: u64,
    thread_id: String,
    workdir: PathBuf,
    model: Option<String>,
    permission_mode: Option<String>,
    commands: Option<Vec<HarnessCommand>>,
    refresh_skills: bool,
}

impl<T: LineTransport> Connection<T> {
    async fn open(transport: T, req: &CliRequest) -> Result<Self, CliError> {
        let mut live = Self {
            transport,
            next_id: 0,
            thread_id: String::new(),
            workdir: req.workdir.clone(),
            model: None,
            permission_mode: req.permission_mode.clone(),
            commands: None,
            refresh_skills: false,
        };
        let mut initialize = json!({
            "clientInfo": {"name": "perch", "version": env!("CARGO_PKG_VERSION")},
        });
        if req.permission_mode.as_deref() == Some("plan") {
            initialize["capabilities"] = json!({"experimentalApi": true});
        }
        live.call("initialize", initialize).await?;
        live.write(json!({"method": "initialized"})).await?;
        live.commands = live.list_skills().await?;
        let (method, mut params) = if let Some(id) = &req.session_id {
            ("thread/resume", json!({"threadId": id, "cwd": req.workdir}))
        } else {
            (
                "thread/start",
                json!({"cwd": req.workdir, "model": req.model}),
            )
        };
        apply_permission_mode(&mut params, req.permission_mode.as_deref())?;
        let result = live.call(method, params).await?;
        live.thread_id = result["thread"]["id"]
            .as_str()
            .ok_or_else(|| CliError::Parse("thread.id 문자열이 없습니다".to_owned()))?
            .to_owned();
        live.model = result["model"].as_str().map(str::to_owned);
        Ok(live)
    }

    async fn write(&mut self, message: Value) -> Result<(), CliError> {
        timeout(TIMEOUT, self.transport.write_line(&message.to_string()))
            .await
            .map_err(|_| CliError::Timeout)?
            .map_err(|error| CliError::Failed(error.to_string()))
    }

    async fn read(&mut self) -> Result<Value, CliError> {
        let line = self
            .transport
            .next_line()
            .await
            .ok_or_else(|| CliError::Failed("Codex 세션이 종료되었습니다".to_owned()))?;
        serde_json::from_str(&line).map_err(|error| CliError::Parse(error.to_string()))
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<u64, CliError> {
        self.next_id += 1;
        let id = self.next_id;
        self.write(json!({"id": id, "method": method, "params": params}))
            .await?;
        Ok(id)
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, CliError> {
        self.call_optional(method, params)
            .await?
            .ok_or_else(|| CliError::Failed(format!("Codex에 {method} 메서드가 없습니다")))
    }

    async fn call_optional(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Option<Value>, CliError> {
        let id = self.request(method, params).await?;
        loop {
            let message = timeout(TIMEOUT, self.read())
                .await
                .map_err(|_| CliError::Timeout)??;
            if message["method"] == "skills/changed" && method != "skills/list" {
                self.refresh_skills = true;
            }
            if message["id"] != id || message.get("method").is_some() {
                continue;
            }
            if let Some(error) = message.get("error") {
                if error["code"] == -32601 {
                    return Ok(None);
                }
                return Err(protocol_error(error, method == "thread/resume"));
            }
            return Ok(Some(message["result"].clone()));
        }
    }

    async fn turn(&mut self, turn: &mut Turn) -> Result<Result<CliReply, CliError>, CliError> {
        let req = &turn.request;
        if self.refresh_skills {
            self.refresh_skills = false;
            self.commands = self.list_skills().await?;
        }
        if let Some(commands) = &self.commands {
            let _ = turn.events.send(CliEvent::Commands(commands.clone()));
        }

        let (cmd_name, cmd_args) = parse_slash_command(&req.message);
        if cmd_name == Some("mcp") {
            let result = self.call("mcpServerStatus/list", json!({})).await?;
            return Ok(Ok(CliReply {
                text: format_mcp_status(&result),
                session_id: self.thread_id.clone(),
                context_now: None,
                context_max: None,
            }));
        }
        if cmd_name == Some("usage") {
            let result = self.call("account/rateLimits/read", json!({})).await?;
            return Ok(Ok(CliReply {
                text: format_rate_limits(&result),
                session_id: self.thread_id.clone(),
                context_now: None,
                context_max: None,
            }));
        }

        let compact = req.message == "/compact";
        let review = cmd_name == Some("review");
        let (method, params) = if compact {
            ("thread/compact/start", json!({"threadId": self.thread_id}))
        } else if review {
            let target = if cmd_args.is_empty() {
                json!({"type": "uncommittedChanges"})
            } else {
                json!({"type": "custom", "instructions": cmd_args})
            };
            (
                "review/start",
                json!({"threadId": self.thread_id, "target": target}),
            )
        } else {
            ("turn/start", self.turn_params(req))
        };
        let start = self.call(method, params).await?;
        let mut id = start["turn"]["id"].as_str().map(str::to_owned);
        if !compact && !review && id.is_none() {
            return Err(CliError::Parse("turn.id 문자열이 없습니다".to_owned()));
        }

        let mut text = Vec::new();
        let mut trace = Trace::default();
        let mut context_now = None;
        let mut context_max = None;
        let mut prompts = JoinSet::new();
        let mut controls = HashSet::new();
        let mut interrupted = false;
        loop {
            let message = tokio::select! {
                biased;
                _ = turn.reply.closed(), if id.is_some() && !interrupted => {
                    prompts.abort_all();
                    interrupted = true;
                    controls.insert(self.request("turn/interrupt", json!({
                        "threadId": self.thread_id, "turnId": id,
                    })).await?);
                    continue;
                }
                Some(answer) = prompts.join_next(), if !prompts.is_empty() => {
                    if let Ok(answer) = answer
                        && let Some(control) = self.answer(answer, id.as_deref()).await?
                    {
                        controls.insert(control);
                    }
                    continue;
                }
                message = self.read() => message?,
                _ = sleep(TIMEOUT), if prompts.is_empty() || interrupted => return Err(CliError::Timeout),
            };
            if message.get("method").is_none()
                && let Some(response_id) = message["id"].as_u64()
                && controls.remove(&response_id)
                && let Some(error) = message.get("error")
            {
                return Err(protocol_error(error, false));
            }
            let params = &message["params"];
            let method = message["method"].as_str().unwrap_or_default();
            if method == "skills/changed" {
                self.refresh_skills = true;
            }
            if method == "warning" {
                trace.status(params["message"].as_str(), &turn.events);
            }
            if params["threadId"] != self.thread_id {
                continue;
            }
            if method == "turn/started" && (compact || review) && id.is_none() {
                id = params["turn"]["id"].as_str().map(str::to_owned);
            }
            let Some(active) = id.as_deref() else {
                continue;
            };
            if params["turnId"] == active {
                trace.observe(method, params, &turn.events);
                if let Some(rpc_id) = message.get("id").cloned() {
                    if interrupted {
                        self.cancel_request(method, rpc_id).await?;
                    } else if let Some(prompt) = trace.approval(method, params) {
                        prompts.spawn(prompt.resolve(turn.events.clone(), rpc_id));
                    } else {
                        self.unsupported_request(rpc_id).await?;
                    }
                    continue;
                }
            }
            match method {
                "item/completed" if params["turnId"] == active => {
                    let item = &params["item"];
                    if item["type"] != "agentMessage" || item["phase"] != "final_answer" {
                        continue;
                    }
                    if let Some(questions) =
                        item["questions"].as_array().filter(|list| !list.is_empty())
                    {
                        if !interrupted {
                            prompts.spawn(answer_questions(turn.events.clone(), questions.clone()));
                        }
                    } else {
                        let answer = item["text"].as_str().ok_or_else(|| {
                            CliError::Parse("agentMessage.text 문자열이 없습니다".to_owned())
                        })?;
                        text.push(answer.to_owned());
                    }
                }
                "thread/tokenUsage/updated" if params["turnId"] == active => {
                    let usage = &params["tokenUsage"];
                    context_now = usage["last"]["inputTokens"].as_u64();
                    context_max = usage["modelContextWindow"].as_u64().or(context_max);
                }
                "turn/completed" if params["turn"]["id"] == active => {
                    let result = &params["turn"];
                    if result["status"] != "completed" {
                        return Ok(Err(protocol_error(&result["error"], false)));
                    }
                    if !compact {
                        self.model = Some(req.model.clone());
                    }
                    return Ok(Ok(CliReply {
                        text: text.join("\n\n"),
                        session_id: self.thread_id.clone(),
                        context_now,
                        context_max: context_max.or_else(|| {
                            CODEX_MODELS
                                .iter()
                                .find(|&&(name, _, _)| name == req.model)
                                .map(|&(_, window, _)| u64::from(window))
                        }),
                    }));
                }
                _ => {}
            }
        }
    }

    fn turn_params(&self, req: &CliRequest) -> Value {
        let prompt = match (&req.session_id, &req.guidance) {
            (None, Some(guidance)) => format!("{guidance}\n\n{}", req.message),
            _ => req.message.clone(),
        };
        let (prompt, mut input) = req.attachment_inputs(prompt, |path, _| {
            Some(json!({"type": "localImage", "path": path}))
        });
        input.push(json!({"type": "text", "text": prompt}));
        let mut params = json!({"threadId": self.thread_id, "input": input, "effort": req.effort});
        if self.model.as_deref() != Some(&req.model) {
            params["model"] = json!(req.model);
        }
        if req.permission_mode.as_deref() == Some("plan") {
            params["collaborationMode"] = json!({
                "mode": "plan",
                "settings": {"model": req.model, "reasoning_effort": req.effort, "developer_instructions": null},
            });
        }
        params
    }

    async fn list_skills(&mut self) -> Result<Option<Vec<HarnessCommand>>, CliError> {
        let params = json!({"cwds": [self.workdir]});
        let Some(result) = self.call_optional("skills/list", params).await? else {
            return Ok(None);
        };
        let mut seen = HashSet::new();
        let commands = result["data"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|entry| entry["skills"].as_array().into_iter().flatten())
            .filter_map(|skill| {
                let name = skill["name"].as_str()?;
                (skill["enabled"] == true && seen.insert(name)).then(|| HarnessCommand {
                    name: name.to_owned(),
                    description: skill["description"].as_str().unwrap_or_default().to_owned(),
                })
            })
            .collect();
        Ok(Some(commands))
    }

    async fn answer(
        &mut self,
        answer: PromptAnswer,
        turn_id: Option<&str>,
    ) -> Result<Option<u64>, CliError> {
        match answer {
            PromptAnswer::Approval { id, result } => {
                self.write(json!({"id": id, "result": result})).await?;
                Ok(None)
            }
            PromptAnswer::Steer(text) => self
                .request(
                    "turn/steer",
                    json!({
                        "threadId": self.thread_id,
                        "expectedTurnId": turn_id,
                        "input": [{"type": "text", "text": text}],
                    }),
                )
                .await
                .map(Some),
        }
    }

    async fn cancel_request(&mut self, method: &str, id: Value) -> Result<(), CliError> {
        match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                self.write(json!({"id": id, "result": {"decision": "cancel"}}))
                    .await
            }
            "item/permissions/requestApproval" => {
                self.write(json!({"id": id, "result": {"permissions": {}, "scope": "turn"}}))
                    .await
            }
            _ => self.unsupported_request(id).await,
        }
    }

    async fn unsupported_request(&mut self, id: Value) -> Result<(), CliError> {
        self.write(
            json!({"id": id, "error": {"code": -32601, "message": "Unsupported server request"}}),
        )
        .await
    }
}

fn apply_permission_mode(params: &mut Value, mode: Option<&str>) -> Result<(), CliError> {
    let Some(mode) = mode else { return Ok(()) };
    if !CODEX_PERMISSION_MODES.contains(&mode) {
        return Err(CliError::Failed(format!(
            "알 수 없는 Codex 권한 모드: {mode}"
        )));
    }
    match mode {
        "read-only" => {
            params["sandbox"] = json!(mode);
            params["approvalPolicy"] = json!("untrusted");
            params["approvalsReviewer"] = json!("user");
        }
        "untrusted" | "on-request" => {
            params["approvalPolicy"] = json!(mode);
            params["approvalsReviewer"] = json!("user");
        }
        "never" => params["approvalPolicy"] = json!(mode),
        "plan" => {}
        _ => params["sandbox"] = json!(mode),
    }
    Ok(())
}

enum PromptAnswer {
    Approval { id: Value, result: Value },
    Steer(String),
}

struct Approval {
    title: String,
    detail: Option<String>,
    permissions: Option<Value>,
}

impl Approval {
    async fn resolve(self, events: mpsc::UnboundedSender<CliEvent>, id: Value) -> PromptAnswer {
        let options = [
            ("accept", "허용"),
            ("acceptForSession", "이번 세션 허용"),
            ("decline", "거절"),
        ]
        .into_iter()
        .map(|(id, label)| RequestOption {
            id: id.to_owned(),
            label: label.to_owned(),
            description: None,
        })
        .collect();
        let answer = prompt(&events, self.title, self.detail, options, Vec::new(), false).await;
        let decision = match answer {
            RequestAnswer::Option(choice) if choice == "accept" => "accept",
            RequestAnswer::Option(choice) if choice == "acceptForSession" => "acceptForSession",
            _ => "decline",
        };
        let result = if let Some(permissions) = self.permissions {
            match decision {
                "accept" => json!({"permissions": permissions, "scope": "turn"}),
                "acceptForSession" => json!({"permissions": permissions, "scope": "session"}),
                _ => json!({"permissions": {}, "scope": "turn"}),
            }
        } else {
            json!({"decision": decision})
        };
        PromptAnswer::Approval { id, result }
    }
}

async fn answer_questions(
    events: mpsc::UnboundedSender<CliEvent>,
    items: Vec<Value>,
) -> PromptAnswer {
    let questions: Vec<_> = items
        .iter()
        .map(|item| Question {
            title: item["title"].as_str().unwrap_or("Codex 질문").to_owned(),
            header: None,
            options: item["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|option| RequestOption {
                    id: option.to_owned(),
                    label: option.to_owned(),
                    description: None,
                })
                .collect(),
            multi_select: false,
            allow_text: true,
        })
        .collect();
    let answers = match prompt(
        &events,
        "질문".into(),
        None,
        Vec::new(),
        questions.clone(),
        false,
    )
    .await
    {
        RequestAnswer::Answers(answers) if answers.len() == questions.len() => answers,
        _ => vec![QuestionAnswer::Text("응답 건너뜀".into()); questions.len()],
    };
    let lines: Vec<_> = questions
        .iter()
        .zip(answers)
        .map(|(question, answer)| {
            let text = match answer {
                QuestionAnswer::Text(text) => text,
                QuestionAnswer::Chosen(ids) => ids.join(", "),
            };
            if questions.len() == 1 {
                text
            } else {
                format!("{}: {text}", question.title)
            }
        })
        .collect();
    PromptAnswer::Steer(lines.join("\n"))
}

#[derive(Default)]
struct Trace {
    tools: ToolEvents,
    last_text_item: Option<String>,
    reasoning: HashMap<String, String>,
    file_changes: HashMap<String, Value>,
}

impl Trace {
    fn observe(&mut self, method: &str, params: &Value, events: &mpsc::UnboundedSender<CliEvent>) {
        let item = &params["item"];
        match method {
            "item/started" | "item/completed" => {
                self.item(item, method == "item/completed", events)
            }
            "item/agentMessage/delta" => {
                if let (Some(id), Some(delta)) =
                    (params["itemId"].as_str(), params["delta"].as_str())
                {
                    if let Some(previous) = &self.last_text_item
                        && previous != id
                    {
                        let _ = events.send(CliEvent::TextDelta("\n\n".into()));
                    }
                    if self.last_text_item.as_deref() != Some(id) {
                        self.last_text_item = Some(id.to_owned());
                    }
                    let _ = events.send(CliEvent::TextDelta(delta.to_owned()));
                }
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                if let (Some(id), Some(delta)) =
                    (params["itemId"].as_str(), params["delta"].as_str())
                {
                    self.reasoning
                        .entry(id.to_owned())
                        .or_default()
                        .push_str(delta);
                }
            }
            "error" => self.status(params["error"]["message"].as_str(), events),
            _ => {}
        }
    }

    fn approval(&self, method: &str, params: &Value) -> Option<Approval> {
        let mut detail: Vec<_> = params["reason"]
            .as_str()
            .map(str::to_owned)
            .into_iter()
            .collect();
        let mut permissions = None;
        let title = match method {
            "item/commandExecution/requestApproval" => {
                if let Some(command) = params["command"].as_str() {
                    detail.push(inner_command(command).to_owned());
                }
                item_label("commandExecution", params)
            }
            "item/fileChange/requestApproval" => {
                let changes = params["itemId"]
                    .as_str()
                    .and_then(|id| self.file_changes.get(id));
                for change in changes.and_then(Value::as_array).into_iter().flatten() {
                    detail.extend(change["path"].as_str().map(str::to_owned));
                    detail.extend(change["diff"].as_str().map(str::to_owned));
                }
                tool_label(
                    "Edit",
                    changes.and_then(|changes| changes[0]["path"].as_str()),
                )
            }
            "item/permissions/requestApproval" => {
                let requested = params.get("permissions")?.clone();
                detail.push(requested.to_string());
                permissions = Some(requested);
                "Codex 권한 요청".to_owned()
            }
            _ => return None,
        };
        Some(Approval {
            title,
            detail: (!detail.is_empty()).then(|| detail.join("\n")),
            permissions,
        })
    }

    fn status(&self, text: Option<&str>, events: &mpsc::UnboundedSender<CliEvent>) {
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            let _ = events.send(CliEvent::Status(text.to_owned()));
        }
    }

    fn item(&mut self, item: &Value, completed: bool, events: &mpsc::UnboundedSender<CliEvent>) {
        let Some(id) = item["id"].as_str() else {
            return;
        };
        match item["type"].as_str().unwrap_or_default() {
            "agentMessage" if completed && item["phase"] != "final_answer" => {
                if let Some(text) = item["text"].as_str().filter(|text| !text.is_empty()) {
                    let _ = events.send(CliEvent::Commentary(text.to_owned()));
                    self.last_text_item = None;
                }
            }
            "reasoning" if completed => {
                let delta = self.reasoning.remove(id).unwrap_or_default();
                let recorded = ["summary", "content"].into_iter().find_map(|field| {
                    let text = item[field]
                        .as_array()?
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n");
                    (!text.is_empty()).then_some(text)
                });
                let text = recorded.unwrap_or(delta);
                if !text.is_empty() {
                    let _ = events.send(CliEvent::Thinking(text));
                }
            }
            kind @ ("commandExecution" | "fileChange" | "webSearch" | "mcpToolCall") => {
                if kind == "fileChange" {
                    if completed {
                        self.file_changes.remove(id);
                    } else {
                        self.file_changes
                            .insert(id.to_owned(), item["changes"].clone());
                    }
                }
                for event in self.tools.record(
                    id.to_owned(),
                    || item_label(kind, item),
                    completed.then(|| item_result(kind, item)),
                ) {
                    let _ = events.send(event);
                }
            }
            _ => {}
        }
    }
}

fn item_label(kind: &str, item: &Value) -> String {
    match kind {
        "commandExecution" => item["command"].as_str().map_or_else(
            || "Command".to_owned(),
            |command| shell_label(inner_command(command)),
        ),
        "fileChange" => tool_label("Edit", item["changes"][0]["path"].as_str()),
        "webSearch" => tool_label("WebSearch", item["query"].as_str()),
        _ => tool_label(item["tool"].as_str().unwrap_or("MCP"), None),
    }
}

fn inner_command(command: &str) -> &str {
    let Some((shell, arguments)) = command.split_once(' ') else {
        return command;
    };
    let shell = shell.rsplit('/').next().unwrap_or(shell);
    let Some((flag, inner)) = arguments.trim_start().split_once(' ') else {
        return command;
    };
    if !matches!(shell, "bash" | "sh" | "zsh") || !matches!(flag, "-lc" | "-c") {
        return command;
    }
    let inner = inner.trim_start();
    for quote in ['\'', '"'] {
        if let Some(unquoted) = inner
            .strip_prefix(quote)
            .and_then(|inner| inner.strip_suffix(quote))
        {
            return unquoted;
        }
    }
    inner
}

fn item_result(kind: &str, item: &Value) -> String {
    if kind == "commandExecution"
        && let Some(code) = item["exitCode"].as_i64()
    {
        return exit_code_summary(code).unwrap_or_else(|| {
            line_summary(item["aggregatedOutput"].as_str().unwrap_or_default())
        });
    }
    match item["status"].as_str() {
        Some("failed") => "오류",
        Some("declined") => "거절",
        _ => "완료",
    }
    .to_owned()
}

fn protocol_error(error: &Value, resuming: bool) -> CliError {
    let message = error["message"].as_str().unwrap_or_default();
    if resuming && (message.contains("no rollout found") || message.contains("thread not found")) {
        CliError::ResumeFailed
    } else if error["codexErrorInfo"] == "modelNotFound"
        || (message.starts_with("The '")
            && message.contains("' model is not supported when using Codex"))
    {
        CliError::BadModel
    } else {
        CliError::Failed(message.to_owned())
    }
}

async fn serve<T: LineTransport>(
    mut incoming: mpsc::UnboundedReceiver<Turn>,
    registry: Weak<Registry>,
    session: Weak<Session>,
    mut registered: bool,
    mut spawn: impl FnMut(&CliRequest) -> Result<T, CliError>,
) {
    let mut process: Option<Connection<T>> = None;
    loop {
        let next = if let Some(live) = &mut process {
            tokio::select! {
                biased;
                line = live.transport.next_line() => {
                    if let Some(line) = line {
                        if serde_json::from_str::<Value>(&line).is_ok_and(|message| message["method"] == "skills/changed") {
                            live.refresh_skills = true;
                        }
                    } else {
                        process = None;
                    }
                    continue;
                }
                turn = incoming.recv() => turn,
            }
        } else {
            incoming.recv().await
        };
        let Some(mut turn) = next else { return };
        if turn.reply.is_closed() {
            continue;
        }
        if process.as_ref().is_some_and(|live| {
            live.workdir != turn.request.workdir
                || live.permission_mode != turn.request.permission_mode
        }) {
            process = None;
        }
        if process.is_none() {
            let opened = match spawn(&turn.request) {
                Ok(transport) => Connection::open(transport, &turn.request).await,
                Err(error) => Err(error),
            };
            match opened {
                Ok(live) => {
                    if !registered
                        && let (Some(registry), Some(session)) =
                            (registry.upgrade(), session.upgrade())
                    {
                        registry
                            .lock()
                            .expect("Codex registry lock")
                            .insert(live.thread_id.clone(), session);
                        registered = true;
                    }
                    process = Some(live);
                }
                Err(error) => {
                    let _ = turn.reply.send(Err(error));
                    continue;
                }
            }
        }
        if turn.reply.is_closed() {
            continue;
        }
        let live = process.as_mut().expect("Codex process started");
        let result = match live.turn(&mut turn).await {
            Ok(result) => result,
            Err(error) => {
                process = None;
                Err(error)
            }
        };
        let _ = turn.reply.send(result);
    }
}

pub(super) async fn list_commands(workdir: PathBuf) -> Result<Option<Vec<HarnessCommand>>, CliError> {
    let transport = LiveProcess::spawn(
        cli_command(Company::OpenAI),
        &["app-server".to_owned()],
        &workdir,
    )?;
    commands_from_transport(transport, workdir).await
}

async fn commands_from_transport(
    transport: impl LineTransport,
    workdir: PathBuf,
) -> Result<Option<Vec<HarnessCommand>>, CliError> {
    let mut live = Connection {
        transport,
        next_id: 0,
        thread_id: String::new(),
        workdir,
        model: None,
        permission_mode: None,
        commands: None,
        refresh_skills: false,
    };
    live.call(
        "initialize",
        json!({
            "clientInfo": {"name": "perch", "version": env!("CARGO_PKG_VERSION")},
        }),
    )
    .await?;
    live.write(json!({"method": "initialized"})).await?;
    live.list_skills().await
}

fn parse_slash_command(message: &str) -> (Option<&str>, &str) {
    let trimmed = message.trim();
    let Some(rest) = trimmed.strip_prefix('/') else {
        return (None, "");
    };
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let name = &rest[..end];
    if name.is_empty() {
        return (None, "");
    }
    (Some(name), rest[end..].trim())
}

fn format_mcp_status(result: &Value) -> String {
    let servers = result["data"]
        .as_array()
        .or_else(|| result["servers"].as_array())
        .or_else(|| result.as_array());
    if let Some(servers) = servers {
        if servers.is_empty() {
            return "연결된 MCP 서버가 없습니다.".to_owned();
        }
        let lines: Vec<String> = servers
            .iter()
            .map(|server| {
                let name = server["name"]
                    .as_str()
                    .or_else(|| server["serverName"].as_str())
                    .unwrap_or("(이름 없음)");
                let status = server["authStatus"]
                    .as_str()
                    .or_else(|| server["status"].as_str())
                    .unwrap_or("unknown");
                let tools = server["tools"]
                    .as_array()
                    .map(|list| format!(" · 도구 {}개", list.len()))
                    .unwrap_or_default();
                format!("- {name}: {status}{tools}")
            })
            .collect();
        return lines.join("\n");
    }
    serde_json::to_string_pretty(result).unwrap_or_else(|_| result.to_string())
}

fn format_rate_limits(result: &Value) -> String {
    let mut lines = Vec::new();
    let buckets = result["rateLimitsByLimitId"]
        .as_object()
        .map(|map| map.iter().collect::<Vec<_>>());
    if let Some(buckets) = buckets
        && !buckets.is_empty()
    {
        for (id, bucket) in buckets {
            if let Some(summary) = format_limit_bucket(Some(id), bucket) {
                lines.push(summary);
            }
        }
    } else if let Some(primary) = result.get("rateLimits").or_else(|| result.as_object().map(|_| result))
        && let Some(summary) = format_limit_bucket(None, primary)
    {
        lines.push(summary);
    }
    if lines.is_empty() {
        serde_json::to_string_pretty(result).unwrap_or_else(|_| result.to_string())
    } else {
        lines.join("\n")
    }
}

fn format_limit_bucket(label: Option<&str>, bucket: &Value) -> Option<String> {
    let mut parts = Vec::new();
    for (key, title) in [("primary", "기본"), ("secondary", "보조")] {
        let Some(window) = bucket.get(key).filter(|v| v.is_object()) else {
            continue;
        };
        if let Some(used) = window["usedPercent"].as_f64() {
            parts.push(format!("{title} {used:.0}% 사용"));
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(match label {
        Some(name) => format!("- {name}: {}", parts.join(" · ")),
        None => format!("- {}", parts.join(" · ")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::runner::MemoryTransport;
    use crate::cli::{HarnessRequest, RequestKind};
    use std::{collections::VecDeque, future::pending};

    const BASIC: &str = include_str!("../../tests/fixtures/codex/proto_basic.jsonl");
    const RESUME: &str = include_str!("../../tests/fixtures/codex/proto_resume_compact.jsonl");
    const TEST_TIMEOUT: Duration = Duration::from_secs(2);

    // Keep the pipe open between requests; expose recorded outputs only when
    // the preceding input has arrived.
    struct Fixture {
        steps: VecDeque<Value>,
        transport: MemoryTransport,
        awaiting_interrupt: Option<oneshot::Sender<()>>,
    }

    impl Fixture {
        fn new(transcript: &str) -> Self {
            let recorded: Vec<Value> = transcript
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let has_skills = recorded
                .iter()
                .any(|step| step["msg"]["method"] == "skills/list");
            let cwd = recorded
                .iter()
                .find_map(|step| {
                    let msg = &step["msg"];
                    (msg["method"] == "thread/start")
                        .then(|| msg["params"]["cwd"].as_str())
                        .flatten()
                })
                .or_else(|| {
                    recorded
                        .iter()
                        .find_map(|step| step["msg"]["result"]["thread"]["cwd"].as_str())
                })
                .unwrap_or("/tmp");
            let mut skipped = Vec::new();
            let mut inserted = 0;
            let mut refresh = false;
            let mut steps = VecDeque::new();
            for mut step in recorded.iter().cloned() {
                let inbound = step["dir"] == "in";
                let msg = &mut step["msg"];
                let method = msg["method"].as_str().unwrap_or_default();
                if inbound && matches!(method, "model/list" | "thread/list") {
                    skipped.push(msg["id"].as_u64().unwrap());
                    continue;
                }

                // Some probes didn't request skills. Supply an empty response
                // for those extra calls without changing the recorded turns.
                let startup = !has_skills && matches!(method, "thread/start" | "thread/resume");
                if inbound
                    && (startup
                        || refresh && matches!(method, "turn/start" | "thread/compact/start"))
                {
                    let id = msg["id"].as_u64().unwrap() + inserted - skipped.len() as u64;
                    steps.push_back(json!({"dir": "in", "msg": {"id": id, "method": "skills/list", "params": {"cwds": [cwd]}}}));
                    steps.push_back(
                        json!({"dir": "out", "msg": {"id": id, "result": {"data": []}}}),
                    );
                    inserted += 1;
                    refresh = false;
                }
                if method == "skills/changed" {
                    refresh = true;
                } else if method == "skills/list" {
                    refresh = false;
                }
                if let Some(id) = msg["id"].as_u64()
                    && (inbound && !method.is_empty() || !inbound && method.is_empty())
                {
                    if skipped.contains(&id) {
                        continue;
                    }
                    msg["id"] = json!(id + inserted - skipped.len() as u64);
                }
                if msg["method"] == "initialize" {
                    msg["params"]["clientInfo"] =
                        json!({"name": "perch", "version": env!("CARGO_PKG_VERSION")});
                }
                if msg["method"] == "thread/start" && msg["params"]["sandbox"] != "read-only" {
                    for key in ["approvalPolicy", "sandbox", "approvalsReviewer"] {
                        msg["params"].as_object_mut().unwrap().remove(key);
                    }
                }
                // perch names the folder on resume too; the probes left it out.
                if inbound && msg["method"] == "thread/resume" {
                    msg["params"]["cwd"] = json!(cwd);
                }
                if msg["method"] == "turn/start" {
                    let params = msg["params"].as_object_mut().unwrap();
                    params.remove("summary");
                    if params.get("model").and_then(Value::as_str) == Some("gpt-6-sol") {
                        params.remove("model");
                    }
                }
                steps.push_back(step);
            }
            let transport = MemoryTransport::new(
                steps
                    .iter()
                    .filter(|step| step["dir"] == "out")
                    .map(|step| step["msg"].to_string()),
            );
            Self {
                steps,
                transport,
                awaiting_interrupt: None,
            }
        }

        fn requests(&self) -> Vec<CliRequest> {
            let thread = self
                .steps
                .iter()
                .find(|step| {
                    matches!(
                        step["msg"]["method"].as_str(),
                        Some("thread/start" | "thread/resume")
                    )
                })
                .unwrap();
            let params = &thread["msg"]["params"];
            let workdir = self
                .steps
                .iter()
                .find_map(|step| {
                    (step["msg"]["method"] == "skills/list")
                        .then(|| step["msg"]["params"]["cwds"][0].as_str())
                        .flatten()
                })
                .unwrap();
            let model = params["model"].as_str().unwrap_or("gpt-6-sol");
            let session_id = params["threadId"].as_str().map(str::to_owned);
            self.steps
                .iter()
                .filter_map(|step| {
                    let msg = &step["msg"];
                    (msg["method"] == "turn/start").then(|| CliRequest {
                        company: Company::OpenAI,
                        model: msg["params"]["model"].as_str().unwrap_or(model).to_owned(),
                        effort: msg["params"]["effort"].as_str().unwrap().to_owned(),
                        message: msg["params"]["input"].as_array().unwrap().last().unwrap()["text"]
                            .as_str()
                            .unwrap()
                            .to_owned(),
                        guidance: None,
                        session_id: session_id.clone(),
                        workdir: workdir.into(),
                        permission_mode: if msg["params"]["collaborationMode"]["mode"] == "plan" {
                            Some("plan".to_owned())
                        } else {
                            params["sandbox"].as_str().map(str::to_owned)
                        },
                        attachments: msg["params"]["input"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter_map(|item| item["path"].as_str().map(PathBuf::from))
                            .collect(),
                    })
                })
                .collect()
        }
    }

    impl LineTransport for Fixture {
        async fn write_line(&mut self, line: &str) -> std::io::Result<()> {
            self.transport.write_line(line).await?;
            let actual: Value =
                serde_json::from_str(self.transport.written.last().unwrap()).unwrap();
            let index = self
                .steps
                .iter()
                .position(|step| step["dir"] == "in")
                .expect("unexpected request");
            let step = self.steps.remove(index).unwrap();
            assert_eq!(actual, step["msg"]);
            Ok(())
        }

        async fn next_line(&mut self) -> Option<String> {
            if self
                .steps
                .pop_front_if(|step| step["dir"] == "out")
                .is_some()
            {
                self.transport.next_line().await
            } else {
                if self
                    .steps
                    .front()
                    .is_some_and(|step| step["msg"]["method"] == "turn/interrupt")
                    && let Some(signal) = self.awaiting_interrupt.take()
                {
                    let _ = signal.send(());
                }
                pending().await
            }
        }
    }

    async fn first(
        sessions: &Sessions,
        req: CliRequest,
        events: mpsc::UnboundedSender<CliEvent>,
        fixture: Fixture,
    ) -> CliReply {
        let mut fixture = Some(fixture);
        timeout(
            TEST_TIMEOUT,
            sessions.send_with(req, events, move |_| {
                Ok(fixture.take().expect("only one process is needed"))
            }),
        )
        .await
        .unwrap()
        .unwrap()
    }

    async fn again(
        sessions: &Sessions,
        req: CliRequest,
        events: mpsc::UnboundedSender<CliEvent>,
    ) -> CliReply {
        timeout(
            TEST_TIMEOUT,
            sessions.send_with::<Fixture>(req, events, |_| panic!("spawned again")),
        )
        .await
        .unwrap()
        .unwrap()
    }

    #[tokio::test]
    async fn codex_local_image_input() {
        let fixture = Fixture::new(BASIC);
        let mut req = fixture.requests().remove(0);
        let live = Connection::open(fixture, &req).await.unwrap();
        req.attachments.push("drop.png".into());
        assert_eq!(
            live.turn_params(&req)["input"],
            json!([
                {"type": "localImage", "path": req.workdir.join("drop.png")},
                {"type": "text", "text": req.message}
            ])
        );
    }

    #[tokio::test]
    async fn non_image_file_is_sent_as_path() {
        let fixture = Fixture::new(BASIC);
        let mut req = fixture.requests().remove(0);
        let live = Connection::open(fixture, &req).await.unwrap();
        req.attachments = vec!["one.txt".into(), "two.pdf".into()];
        assert_eq!(
            live.turn_params(&req)["input"],
            json!([{"type": "text", "text": format!(
                "{}\n[첨부: {}]\n[첨부: {}]",
                req.message,
                req.workdir.join("one.txt").display(),
                req.workdir.join("two.pdf").display(),
            )}])
        );
    }

    #[test]
    fn live_text_deltas_join_to_final_answer() {
        let fixture = include_str!("../../tests/fixtures/codex/proto_live_text.jsonl");
        let mut trace = Trace::default();
        let (events, mut received) = mpsc::unbounded_channel();
        let mut answers = Vec::new();
        for line in fixture.lines() {
            let frame: Value = serde_json::from_str(line).unwrap();
            let message = &frame["msg"];
            let Some(method) = message["method"].as_str().filter(|_| frame["dir"] == "out") else {
                continue;
            };
            let params = &message["params"];
            trace.observe(method, params, &events);
            let item = &params["item"];
            if method == "item/completed"
                && item["type"] == "agentMessage"
                && item["phase"] == "final_answer"
            {
                answers.push(item["text"].as_str().unwrap().to_owned());
            }
        }
        let mut current = String::new();
        let mut commentary = 0;
        while let Ok(event) = received.try_recv() {
            match event {
                CliEvent::TextDelta(text) => current.push_str(&text),
                CliEvent::Commentary(text) => {
                    assert!(!current.is_empty());
                    assert_eq!(current, text);
                    current.clear();
                    commentary += 1;
                }
                _ => {}
            }
        }
        assert_eq!(commentary, 1);
        assert!(!current.is_empty());
        assert_eq!(current, answers.join("\n\n"));
    }

    #[test]
    fn separates_streamed_answer_items() {
        let mut trace = Trace::default();
        let (events, mut received) = mpsc::unbounded_channel();
        for (id, delta) in [("first", "a"), ("first", "b"), ("second", "c")] {
            trace.observe(
                "item/agentMessage/delta",
                &json!({"itemId": id, "delta": delta}),
                &events,
            );
        }
        let mut text = String::new();
        while let Ok(CliEvent::TextDelta(delta)) = received.try_recv() {
            text.push_str(&delta);
        }
        assert_eq!(text, "ab\n\nc");
    }

    #[tokio::test]
    async fn codex_proto_initialize_and_first_turn() {
        let fixture = Fixture::new(BASIC);
        let mut req = fixture.requests().remove(0);
        let (guidance, message) = req.message.split_once(". Then ").unwrap();
        req.guidance = Some(format!("{guidance}."));
        req.message = format!("Then {message}");
        let expected = BASIC.replace(". Then ", ".\\n\\nThen ");
        let (events, _) = mpsc::unbounded_channel();
        let reply = first(&Sessions::default(), req, events, Fixture::new(&expected)).await;
        assert_eq!(reply.session_id, "01a27dc0-159a-7cf1-966f-cf7edcf5d2d6");
        assert_eq!(reply.text, "hello\nworld\nagain");
        assert_eq!(
            (reply.context_now, reply.context_max),
            (Some(12752), Some(258400))
        );
    }

    #[tokio::test]
    async fn codex_proto_second_turn_reuses_thread() {
        let sessions = Sessions::default();
        let fixture = Fixture::new(BASIC);
        let mut requests = fixture.requests().into_iter();
        let (events, _) = mpsc::unbounded_channel();
        let reply = first(&sessions, requests.next().unwrap(), events.clone(), fixture).await;
        let mut req = requests.next().unwrap();
        req.session_id = Some(reply.session_id.clone());
        let next = again(&sessions, req, events).await;
        assert_eq!(next.session_id, reply.session_id);
        assert_eq!(next.text, "hello");
    }

    #[tokio::test]
    async fn codex_proto_resume_in_new_process() {
        let fixture = Fixture::new(RESUME);
        let req = fixture.requests().remove(0);
        let session_id = req.session_id.clone().unwrap();
        let (events, _) = mpsc::unbounded_channel();
        let reply = first(&Sessions::default(), req, events, fixture).await;
        assert_eq!(reply.session_id, session_id);
        assert_eq!(reply.text, "PELICAN");
    }

    #[tokio::test]
    async fn codex_proto_tool_events() {
        let fixture = Fixture::new(BASIC);
        let req = fixture.requests().remove(0);
        let (events, mut received) = mpsc::unbounded_channel();
        let reply = first(&Sessions::default(), req, events, fixture).await;
        let events: Vec<_> = std::iter::from_fn(|| received.try_recv().ok()).collect();
        let check_tool = |label: &str, result: &str| {
            let id = events
                .iter()
                .find_map(|event| match event {
                    CliEvent::ToolStarted { id, label: name } if name == label => Some(id),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}: {events:?}"));
            assert!(events.contains(&CliEvent::ToolFinished {
                id: id.clone(),
                result: result.into()
            }));
        };
        check_tool("$ cat hello.txt", "2줄");
        let edit = events
            .iter()
            .find_map(|event| match event {
                CliEvent::ToolStarted { label, .. }
                    if label.starts_with("Edit(") && label.ends_with("/hello.txt)") =>
                {
                    Some(label)
                }
                _ => None,
            })
            .expect("edit start with path");
        check_tool(edit, "완료");
        assert!(events.iter().any(
            |event| matches!(event, CliEvent::Commentary(text) if text.contains("I’ll read"))
        ));
        let reasoning = include_str!("../../tests/fixtures/codex/proto_reasoning.jsonl");
        // F0 observed the reasoning item with empty arrays. Fill its summary
        // to exercise the output path with the same envelope.
        let transcript = reasoning.replace(
            r#""summary": [], "content": []"#,
            r#""summary": ["Check the arithmetic."], "content": []"#,
        );
        let fixture = Fixture::new(&transcript);
        let req = fixture.requests().remove(0);
        let (events, mut received) = mpsc::unbounded_channel();
        first(&Sessions::default(), req, events, fixture).await;
        assert!(
            std::iter::from_fn(|| received.try_recv().ok())
                .any(|event| event == CliEvent::Thinking("Check the arithmetic.".to_owned()))
        );
        assert_eq!(reply.text, "hello\nworld\nagain");
    }

    async fn next_prompt(events: &mut mpsc::UnboundedReceiver<CliEvent>) -> HarnessRequest {
        loop {
            if let CliEvent::Request(request) = events.recv().await.expect("request stream ended") {
                return request;
            }
        }
    }

    #[tokio::test]
    async fn codex_proto_approval_round_trip() {
        let transcripts = [
            include_str!("../../tests/fixtures/codex/proto_approval_command.jsonl"),
            include_str!("../../tests/fixtures/codex/proto_approval_file.jsonl"),
        ];
        for (index, transcript) in transcripts.into_iter().enumerate() {
            let fixture = Fixture::new(transcript);
            let sessions = Sessions::default();
            let mut requests = fixture.requests().into_iter();
            let first_req = requests.next().unwrap();
            let (events, mut received) = mpsc::unbounded_channel();
            let driver = async {
                let reply = first(&sessions, first_req, events.clone(), fixture).await;
                for mut req in requests {
                    req.session_id = Some(reply.session_id.clone());
                    assert_eq!(
                        again(&sessions, req, events.clone()).await.session_id,
                        reply.session_id
                    );
                }
            };
            let respond = async {
                for decision in ["accept", "decline", "acceptForSession"] {
                    let request = next_prompt(&mut received).await;
                    assert_eq!(request.kind, RequestKind::Permission);
                    assert!(request.questions.is_empty());
                    assert!(request.options.iter().any(|option| option.id == decision));
                    if index == 1 && decision != "accept" {
                        assert!(request.title.starts_with("Edit("));
                        let detail = request.detail.unwrap();
                        assert!(detail.contains("hello.txt"));
                        assert!(detail.contains('+'));
                    } else {
                        assert!(request.title.starts_with("$ "));
                    }
                    request.reply.send(if decision == "decline" {
                        RequestAnswer::Reject
                    } else {
                        RequestAnswer::Option(decision.into())
                    });
                }
            };
            timeout(TEST_TIMEOUT, async { tokio::join!(driver, respond) })
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn codex_proto_drop_interrupts_turn() {
        let mut fixture = Fixture::new(include_str!(
            "../../tests/fixtures/codex/proto_interrupt.jsonl"
        ));
        let mut requests = fixture.requests().into_iter();
        let (signal, at_interrupt) = oneshot::channel();
        fixture.awaiting_interrupt = Some(signal);
        let sessions = Sessions::default();
        let (events, _received) = mpsc::unbounded_channel();
        {
            let mut fixture = Some(fixture);
            let send = sessions.send_with(requests.next().unwrap(), events.clone(), move |_| {
                Ok(fixture.take().unwrap())
            });
            tokio::pin!(send);
            tokio::select! {
                result = &mut send => panic!("turn completed: {result:?}"),
                ready = timeout(TEST_TIMEOUT, at_interrupt) => ready.unwrap().unwrap(),
            }
        }
        let mut next = requests.next().unwrap();
        next.session_id = Some("01a27dc1-0888-7512-a300-2e7a3ff12a03".into());
        assert_eq!(again(&sessions, next, events).await.text, "ok");
    }

    #[tokio::test]
    async fn codex_proto_native_compact() {
        let fixture = Fixture::new(RESUME);
        let req = fixture.requests().remove(0);
        let sessions = Sessions::default();
        let (events, _received) = mpsc::unbounded_channel();
        let reply = first(&sessions, req.clone(), events.clone(), fixture).await;
        let mut compact = req.clone();
        compact.message = "/compact".into();
        let compacted = again(&sessions, compact, events.clone()).await;
        assert_eq!(compacted.session_id, reply.session_id);
        assert!(compacted.text.is_empty());
        assert_eq!(again(&sessions, req, events).await.text, "PELICAN");
        assert!(crate::cli::supports_native_compact(Company::OpenAI));
    }

    #[tokio::test]
    async fn codex_proto_user_input_question() {
        let fixture = Fixture::new(include_str!(
            "../../tests/fixtures/codex/proto_question_steer.jsonl"
        ));
        let req = fixture.requests().remove(0);
        let sessions = Sessions::default();
        let (events, mut received) = mpsc::unbounded_channel();
        let send = first(&sessions, req, events, fixture);
        let respond = async {
            let request = next_prompt(&mut received).await;
            assert_eq!(request.kind, RequestKind::Question);
            let [question] = request.questions.as_slice() else {
                panic!("expected one question");
            };
            assert_eq!(question.title, "Which color do you prefer?");
            assert!(question.allow_text);
            assert_eq!(
                question
                    .options
                    .iter()
                    .map(|option| option.id.as_str())
                    .collect::<Vec<_>>(),
                ["Red", "Blue"]
            );
            request
                .reply
                .send(RequestAnswer::Answers(vec![QuestionAnswer::Chosen(vec![
                    "Blue".into(),
                ])]));
        };
        let (reply, ()) = timeout(TEST_TIMEOUT, async { tokio::join!(send, respond) })
            .await
            .unwrap();
        assert_eq!(reply.text, "You prefer Blue.");
    }

    #[tokio::test]
    async fn bundled_questions_make_one_request() {
        let line = json!({
            "method": "item/completed",
            "params": {"item": {"type": "agentMessage", "questions": [
                {"title": "Color?", "options": ["Red", "Blue"]},
                {"title": "Name?", "options": null}
            ]}}
        });
        let questions = line["params"]["item"]["questions"]
            .as_array()
            .unwrap()
            .clone();
        let (events, mut received) = mpsc::unbounded_channel();
        let respond = async {
            let request = next_prompt(&mut received).await;
            assert_eq!(request.title, "질문");
            assert!(request.options.is_empty());
            let [color, name] = request.questions.as_slice() else {
                panic!("expected two questions");
            };
            assert!(!color.multi_select);
            assert!(color.options[0].description.is_none());
            assert!(name.allow_text);
            request.reply.send(RequestAnswer::Answers(vec![
                QuestionAnswer::Chosen(vec!["Blue".into()]),
                QuestionAnswer::Text("Ada".into()),
            ]));
        };
        let (answer, ()) = timeout(TEST_TIMEOUT, async {
            tokio::join!(answer_questions(events, questions), respond)
        })
        .await
        .unwrap();
        let PromptAnswer::Steer(text) = answer else {
            panic!("expected Steer");
        };
        assert_eq!(text, "Color?: Blue\nName?: Ada");
        assert!(received.try_recv().is_err());
    }

    #[tokio::test]
    async fn codex_proto_commands() {
        let fixture = Fixture::new(BASIC);
        let req = fixture.requests().remove(0);
        let (events, mut received) = mpsc::unbounded_channel();
        first(&Sessions::default(), req, events, fixture).await;
        let CliEvent::Commands(commands) = received.try_recv().unwrap() else {
            panic!("missing skill list");
        };
        assert!(
            commands
                .iter()
                .any(|command| command.name == "google-drive:google-docs"
                    && !command.description.is_empty())
        );
    }

    #[tokio::test]
    async fn codex_proto_model_and_effort_switch() {
        let fixture = Fixture::new(include_str!(
            "../../tests/fixtures/codex/proto_model_switch.jsonl"
        ));
        let mut requests = fixture.requests().into_iter();
        let sessions = Sessions::default();
        let (events, _received) = mpsc::unbounded_channel();
        let reply = first(&sessions, requests.next().unwrap(), events.clone(), fixture).await;
        let mut next = requests.next().unwrap();
        next.session_id = Some(reply.session_id.clone());
        assert_eq!(again(&sessions, next, events.clone()).await.text, "ok");
        let mut invalid = requests.next().unwrap();
        invalid.session_id = Some(reply.session_id);
        let result = timeout(
            TEST_TIMEOUT,
            sessions.send_with::<Fixture>(invalid, events, |_| panic!("spawned again")),
        )
        .await
        .unwrap();
        assert_eq!(result, Err(CliError::BadModel));
    }

    #[tokio::test]
    async fn codex_proto_permission_change_resumes_with_new_overrides() {
        let basic = Fixture::new(BASIC);
        let req = basic.requests().remove(0);
        let resume = RESUME
            .replace(
                "01a27dc1-0888-7512-a300-2e7a3ff12a03",
                "01a27dc0-159a-7cf1-966f-cf7edcf5d2d6",
            )
            .replace("/tmp/f0-fl49jwqh", req.workdir.to_str().unwrap());
        let read_only = resume.replace(
            r#""method": "thread/resume", "params": {"threadId":"#,
            r#""method": "thread/resume", "params": {"sandbox": "read-only", "approvalPolicy": "untrusted", "approvalsReviewer": "user", "threadId":"#,
        );
        let mut fixtures = [basic, Fixture::new(&read_only), Fixture::new(&resume)].into_iter();
        let sessions = Sessions::default();
        let (events, _received) = mpsc::unbounded_channel();
        let reply = timeout(
            TEST_TIMEOUT,
            sessions.send_with(req.clone(), events.clone(), move |_| {
                Ok(fixtures.next().expect("unexpected extra process"))
            }),
        )
        .await
        .unwrap()
        .unwrap();

        let mut next = Fixture::new(&resume).requests().remove(0);
        next.workdir = req.workdir;
        next.session_id = Some(reply.session_id.clone());
        next.permission_mode = Some("read-only".into());
        assert_eq!(
            again(&sessions, next.clone(), events.clone())
                .await
                .session_id,
            reply.session_id
        );
        next.permission_mode = None;
        assert_eq!(
            again(&sessions, next, events).await.session_id,
            reply.session_id
        );
    }

    #[tokio::test]
    async fn codex_context_window_from_notification() {
        for (window, expected) in [("314159", 314_159), ("null", 258_400)] {
            let transcript = BASIC.replace(
                r#""modelContextWindow": 258400"#,
                &format!(r#""modelContextWindow": {window}"#),
            );
            let fixture = Fixture::new(&transcript);
            let req = fixture.requests().remove(0);
            let (events, _received) = mpsc::unbounded_channel();
            let reply = first(&Sessions::default(), req, events, fixture).await;
            assert_eq!(reply.context_now, Some(12752));
            assert_eq!(reply.context_max, Some(expected));
        }
    }
}
