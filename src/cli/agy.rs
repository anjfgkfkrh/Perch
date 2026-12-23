use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

use super::{
    CliError, CliEvent, CliReply, CliRequest, HarnessCommand, HarnessRequest, RequestAnswer,
    RequestKind, RequestOption, Responder, ToolEvents, image_base64,
    label::{exit_code_summary, shell_label, tool_label},
    runner::{LineTransport, LiveProcess},
};
use crate::config::{
    AGY_PERMISSION_MODES, CLI_TIMEOUT_SECS, Company, antigravity_context, cli_command,
};

const TIMEOUT: Duration = Duration::from_secs(CLI_TIMEOUT_SECS);
const EFFORT_SUFFIXES: &[&str] = &["low", "medium", "high", "xhigh"];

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
        self.task.lock().expect("Antigravity task lock").take()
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
        if let Some(name) = super::commands::command_name(&req.message)
            && let Some(subargs) = super::commands::agy_subcommand(name)
        {
            return run_subcommand(subargs, &req.workdir, req.session_id).await;
        }
        self.send_with(req, events, |req| {
            LiveProcess::spawn(
                cli_command(Company::Google),
                &["acp".to_owned()],
                &absolute_workdir(&req.workdir)?,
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
            let mut registry = self.registry.lock().expect("Antigravity registry lock");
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
                *session.task.lock().expect("Antigravity task lock") = Some(task);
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
            .map_err(|_| CliError::Failed("Antigravity 세션이 종료되었습니다".to_owned()))?;
        result.await.unwrap_or_else(|_| {
            Err(CliError::Failed(
                "Antigravity 세션이 종료되었습니다".to_owned(),
            ))
        })
    }

    pub(super) async fn close(&self, session_id: &str) {
        let session = self
            .registry
            .lock()
            .expect("Antigravity registry lock")
            .remove(session_id);
        if let Some(task) = session.and_then(|session| session.task()) {
            task.abort();
            let _ = task.await;
        }
    }
}

fn absolute_workdir(path: &Path) -> Result<PathBuf, CliError> {
    std::path::absolute(if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    })
    .map_err(|error| CliError::Failed(error.to_string()))
}

struct Connection<T> {
    transport: T,
    next_id: u64,
    session_id: String,
    workdir: PathBuf,
    commands: Option<Vec<HarnessCommand>>,
    settings: Settings,
    supports_images: bool,
}

impl<T: LineTransport> Connection<T> {
    async fn initialize(transport: T, workdir: PathBuf) -> Result<Self, CliError> {
        let mut live = Self {
            transport,
            next_id: 0,
            session_id: String::new(),
            workdir,
            commands: None,
            settings: Settings::default(),
            supports_images: false,
        };
        let result = live
            .call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": {"readTextFile": false, "writeTextFile": false},
                        "terminal": false,
                    }
                }),
            )
            .await?;
        if result["protocolVersion"] != 1 {
            return Err(CliError::Parse("지원하지 않는 ACP 버전입니다".to_owned()));
        }
        live.supports_images = result["agentCapabilities"]["promptCapabilities"]["image"] == true;
        Ok(live)
    }

    async fn open(transport: T, request: &CliRequest) -> Result<Self, CliError> {
        let mut live = Self::initialize(transport, request.workdir.clone()).await?;
        live.open_session(request.session_id.as_deref()).await?;
        live.configure(request, true).await?;
        Ok(live)
    }

    async fn open_session(&mut self, session_id: Option<&str>) -> Result<Value, CliError> {
        let mut params = json!({"cwd": absolute_workdir(&self.workdir)?, "mcpServers": []});
        let method = if let Some(id) = session_id {
            params["sessionId"] = json!(id);
            "session/load"
        } else {
            "session/new"
        };
        let response = self.exchange(method, params).await?;
        if session_id.is_some() && method_missing(&response) {
            return Err(CliError::ResumeFailed);
        }
        let result = rpc_result(response)?;
        let returned = result["sessionId"]
            .as_str()
            .or(session_id)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| CliError::Parse("sessionId 문자열이 없습니다".to_owned()))?;
        if session_id.is_some_and(|id| id != returned) {
            return Err(CliError::ResumeFailed);
        }
        self.session_id = returned.to_owned();
        self.settings = Settings::from_session(&result);
        Ok(result)
    }

    async fn configure(&mut self, request: &CliRequest, first: bool) -> Result<(), CliError> {
        let mode = request.permission_mode.as_deref().unwrap_or("default");
        if !AGY_PERMISSION_MODES.contains(&mode) {
            return Err(CliError::Failed(format!(
                "지원하지 않는 Antigravity 권한 모드: {mode}"
            )));
        }
        if self.apply_settings(request, mode, first).await? {
            return Ok(());
        }

        // Older servers may only reflect settings when a saved session is opened.
        let id = self.session_id.clone();
        self.open_session(Some(&id)).await?;
        if self.apply_settings(request, mode, false).await? {
            return Ok(());
        }
        Err(CliError::Failed(
            "ACP 세션 설정을 적용할 수 없습니다".to_owned(),
        ))
    }

    async fn apply_settings(
        &mut self,
        request: &CliRequest,
        mode: &str,
        first: bool,
    ) -> Result<bool, CliError> {
        let effort = requested_effort(request);
        let effort_changed =
            effort.is_some_and(|level| self.settings.effort.as_deref() != Some(level));
        let model_changed = self.settings.model.as_deref() != Some(&request.model);
        if model_changed || (first && effort_changed) {
            let model_id = model_id(&request.model, effort);
            if !self
                .set_option(
                    "model",
                    &model_id,
                    "session/set_model",
                    json!({"modelId": model_id}),
                )
                .await?
            {
                return Ok(false);
            }
            self.settings.model = Some(request.model.clone());
            if let Some(effort) = effort {
                self.settings.effort = Some(effort.to_owned());
            }
        }
        if let Some(effort) = effort
            && self.settings.effort.as_deref() != Some(effort)
        {
            let model_id = model_id(&request.model, Some(effort));
            if !self
                .set_option(
                    "thought_level",
                    effort,
                    "session/set_model",
                    json!({"modelId": model_id}),
                )
                .await?
            {
                return Ok(false);
            }
            self.settings.effort = Some(effort.to_owned());
        }
        if self.settings.mode.as_deref() != Some(mode) {
            if !self
                .set_option("mode", mode, "session/set_mode", json!({"modeId": mode}))
                .await?
            {
                return Ok(false);
            }
            self.settings.mode = Some(mode.to_owned());
        }
        Ok(true)
    }

    async fn set_option(
        &mut self,
        config_id: &str,
        value: &str,
        alternate: &str,
        mut alternate_params: Value,
    ) -> Result<bool, CliError> {
        let mut reply = self
            .exchange(
                "session/set_config_option",
                json!({
                    "sessionId": self.session_id, "configId": config_id, "value": value,
                }),
            )
            .await?;
        if method_missing(&reply) {
            alternate_params["sessionId"] = json!(self.session_id);
            reply = self.exchange(alternate, alternate_params).await?;
        }
        if method_missing(&reply) {
            return Ok(false);
        }
        let result = rpc_result(reply)?;
        self.settings.read_options(&result["configOptions"]);
        Ok(true)
    }

    async fn write(&mut self, message: Value) -> Result<(), CliError> {
        timeout(TIMEOUT, self.transport.write_line(&message.to_string()))
            .await
            .map_err(|_| CliError::Timeout)?
            .map_err(|error| CliError::Failed(error.to_string()))
    }

    async fn read(&mut self) -> Result<Value, CliError> {
        let line = timeout(TIMEOUT, self.transport.next_line())
            .await
            .map_err(|_| CliError::Timeout)?
            .ok_or_else(|| CliError::Failed("Antigravity 세션이 종료되었습니다".to_owned()))?;
        serde_json::from_str(&line).map_err(|error| CliError::Parse(error.to_string()))
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<u64, CliError> {
        self.next_id += 1;
        let id = self.next_id;
        self.write(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        Ok(id)
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, CliError> {
        rpc_result(self.exchange(method, params).await?)
    }

    async fn exchange(&mut self, method: &str, params: Value) -> Result<Value, CliError> {
        let id = self.request(method, params).await?;
        loop {
            let message = self.read().await?;
            if message["id"] == id && message.get("method").is_none() {
                return Ok(message);
            }
            self.remember_commands(&message);
        }
    }

    fn remember_commands(&mut self, message: &Value) -> bool {
        let Some(update) = self.session_update(message) else {
            return false;
        };
        if update["sessionUpdate"] != "available_commands_update" {
            return false;
        }
        let Some(commands) = update["availableCommands"].as_array() else {
            return false;
        };
        let commands = commands
            .iter()
            .filter_map(|command| {
                Some(HarnessCommand {
                    name: command["name"].as_str()?.to_owned(),
                    description: command["description"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                })
            })
            .collect::<Vec<_>>();
        if self.commands.as_ref() == Some(&commands) {
            return false;
        }
        self.commands = Some(commands);
        true
    }

    fn session_update<'a>(&self, message: &'a Value) -> Option<&'a Value> {
        (message["method"] == "session/update" && message["params"]["sessionId"] == self.session_id)
            .then(|| &message["params"]["update"])
    }

    fn prompt_params(&self, request: &CliRequest) -> Value {
        let text = match (&request.session_id, &request.guidance) {
            (None, Some(guidance)) => format!("{guidance}\n\n{}", request.message),
            _ => request.message.clone(),
        };
        let (text, mut prompt) = request.attachment_inputs(text, |path, mime| {
            if !self.supports_images {
                return None;
            }
            let data = image_base64(path)?;
            Some(json!({"type": "image", "mimeType": mime, "data": data}))
        });
        prompt.push(json!({"type": "text", "text": text}));
        json!({"sessionId": self.session_id, "prompt": prompt})
    }

    async fn turn(&mut self, turn: &mut Turn) -> Result<CliReply, CliError> {
        let id = self
            .request("session/prompt", self.prompt_params(&turn.request))
            .await?;
        let request = &turn.request;
        let mut trace = Trace {
            context_max: Some(antigravity_context(&request.model)),
            ..Trace::default()
        };
        if let Some(commands) = &self.commands {
            let _ = turn.events.send(CliEvent::Commands(commands.clone()));
        }
        let mut cancelled = false;
        loop {
            let message = tokio::select! {
                biased;
                _ = turn.reply.closed(), if !cancelled => {
                    self.cancel().await?;
                    cancelled = true;
                    continue;
                }
                message = self.read() => message?,
            };
            if message["id"] == id && message.get("method").is_none() {
                trace.flush_thinking(&turn.events);
                rpc_result(message)?;
                return Ok(CliReply {
                    text: trace.text,
                    session_id: self.session_id.clone(),
                    context_now: trace.context_now,
                    context_max: trace.context_max,
                });
            }
            if message["method"] == "session/request_permission" && message.get("id").is_some() {
                trace.flush_thinking(&turn.events);
                self.permission(&message, turn, cancelled).await?;
                continue;
            }
            if message.get("method").is_some()
                && let Some(id) = message.get("id")
            {
                self.write(json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": {"code": -32601, "message": "Method not found"},
                }))
                .await?;
                continue;
            }
            if let Some(update) = self.session_update(&message) {
                trace.update(update, &turn.events);
            }
            self.remember_settings(&message);
            if self.remember_commands(&message)
                && let Some(commands) = &self.commands
            {
                let _ = turn.events.send(CliEvent::Commands(commands.clone()));
            }
        }
    }

    async fn cancel(&mut self) -> Result<(), CliError> {
        self.write(json!({
            "jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": self.session_id},
        }))
        .await
    }

    async fn permission(
        &mut self,
        message: &Value,
        turn: &mut Turn,
        cancelled: bool,
    ) -> Result<(), CliError> {
        let params = &message["params"];
        let outcome = if cancelled || params["sessionId"] != self.session_id {
            json!({"outcome": "cancelled"})
        } else {
            permission_outcome(params, turn).await
        };
        self.write(json!({
            "jsonrpc": "2.0", "id": message["id"], "result": {"outcome": outcome},
        }))
        .await
    }

    fn remember_settings(&mut self, message: &Value) {
        let params = &message["params"];
        if message["method"] != "session/update" || params["sessionId"] != self.session_id {
            return;
        }
        let update = &params["update"];
        match update["sessionUpdate"].as_str() {
            Some("config_option_update") => self.settings.read_options(&update["configOptions"]),
            Some("current_mode_update") if let Some(mode) = update["currentModeId"].as_str() => {
                self.settings.mode = Some(mode.to_owned());
            }
            _ => {}
        }
    }
}

async fn permission_outcome(params: &Value, turn: &mut Turn) -> Value {
    let options = params["options"].as_array().map_or(&[][..], Vec::as_slice);
    let tool = &params["toolCall"];
    let title = tool["title"].as_str();
    let summary = tool["rawInput"]["toolSummary"].as_str();
    let detail = match (title, summary) {
        (Some(title), Some(summary)) if title != summary => Some(format!("{title}\n{summary}")),
        (Some(title), _) => Some(title.to_owned()),
        (None, summary) => summary.map(str::to_owned),
    };
    let (tx, rx) = oneshot::channel();
    let request = HarnessRequest {
        kind: RequestKind::Permission,
        title: call_label(&params["toolCall"]),
        detail,
        options: options
            .iter()
            .filter_map(|option| {
                Some(RequestOption {
                    id: option["optionId"].as_str()?.to_owned(),
                    label: option["name"].as_str()?.to_owned(),
                    description: None,
                })
            })
            .collect(),
        questions: Vec::new(),
        deny_text: false,
        reply: Responder::new(tx),
    };
    let answer = if turn.events.send(CliEvent::Request(request)).is_ok() {
        tokio::select! {
            biased;
            _ = turn.reply.closed() => None,
            answer = rx => answer.ok(),
        }
    } else {
        None
    };
    let selected = match answer {
        Some(RequestAnswer::Option(id)) => options.iter().find(|opt| opt["optionId"] == id),
        Some(RequestAnswer::Reject | RequestAnswer::RejectWith(_)) => options
            .iter()
            .find(|opt| matches!(opt["kind"].as_str(), Some("reject_once" | "reject_always"))),
        _ => None,
    };
    match selected.and_then(|option| option["optionId"].as_str()) {
        Some(id) => json!({"outcome": "selected", "optionId": id}),
        None => json!({"outcome": "cancelled"}),
    }
}

#[derive(Default)]
struct Settings {
    model: Option<String>,
    effort: Option<String>,
    mode: Option<String>,
}

impl Settings {
    fn from_session(result: &Value) -> Self {
        let mut settings = Self {
            mode: Some(
                result["modes"]["currentModeId"]
                    .as_str()
                    .unwrap_or("default")
                    .to_owned(),
            ),
            ..Self::default()
        };
        if let Some(id) = result["models"]["currentModelId"].as_str() {
            let (model, effort) = split_model(id);
            settings.model = Some(model.to_owned());
            settings.effort = effort.map(str::to_owned);
        }
        settings.read_options(&result["configOptions"]);
        settings
    }

    fn read_options(&mut self, options: &Value) {
        for option in options.as_array().into_iter().flatten() {
            let Some(value) = option["currentValue"].as_str() else {
                continue;
            };
            match option["id"].as_str() {
                Some("model") => self.model = Some(value.to_owned()),
                Some("thought_level") => self.effort = Some(value.to_owned()),
                Some("mode") => self.mode = Some(value.to_owned()),
                _ => {}
            }
        }
    }
}

fn model_id(model: &str, effort: Option<&str>) -> String {
    match effort {
        Some(effort) => format!("{model}-{effort}"),
        None => model.to_owned(),
    }
}

fn method_missing(response: &Value) -> bool {
    response["error"]["code"] == -32601
}

#[derive(Default)]
struct Trace {
    text: String,
    message_id: Value,
    thinking: String,
    context_now: Option<u64>,
    context_max: Option<u64>,
    tools: ToolEvents,
}

impl Trace {
    fn update(&mut self, update: &Value, events: &mpsc::UnboundedSender<CliEvent>) {
        let kind = update["sessionUpdate"].as_str();
        if kind != Some("agent_thought_chunk") {
            self.flush_thinking(events);
        }
        match kind {
            Some("agent_message_chunk") if let Some(chunk) = chunk_text(update) => {
                // ACP uses the same update for commentary and final text.
                if self.message_id != update["messageId"] {
                    self.flush_commentary(events);
                    self.message_id = update["messageId"].clone();
                }
                self.text.push_str(chunk);
                let _ = events.send(CliEvent::TextDelta(chunk.to_owned()));
            }
            Some("agent_thought_chunk") if let Some(chunk) = chunk_text(update) => {
                self.thinking.push_str(chunk);
            }
            Some("usage_update") => {
                self.context_now = update["used"].as_u64();
                self.context_max = update["size"].as_u64().or(self.context_max);
            }
            Some("tool_call" | "tool_call_update") => {
                if kind == Some("tool_call") {
                    self.flush_commentary(events);
                }
                if update["name"] == "update_steps" {
                    if kind == Some("tool_call") {
                        emit_plan(&update["rawInput"]["steps"], events);
                    }
                } else if let Some(id) = update["toolCallId"].as_str() {
                    for event in
                        self.tools
                            .record(id.to_owned(), || call_label(update), call_result(update))
                    {
                        let _ = events.send(event);
                    }
                }
            }
            Some("plan") => emit_plan(&update["entries"], events),
            Some("session_info_update") if let Some(title) = update["title"].as_str() => {
                let _ = events.send(CliEvent::Status(title.to_owned()));
            }
            _ => {}
        }
    }

    fn flush_thinking(&mut self, events: &mpsc::UnboundedSender<CliEvent>) {
        if !self.thinking.is_empty() {
            let text = std::mem::take(&mut self.thinking);
            let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if !line.is_empty() {
                let _ = events.send(CliEvent::Thinking(line));
            }
        }
    }

    fn flush_commentary(&mut self, events: &mpsc::UnboundedSender<CliEvent>) {
        if !self.text.is_empty() {
            let _ = events.send(CliEvent::Commentary(std::mem::take(&mut self.text)));
        }
    }
}

fn chunk_text(update: &Value) -> Option<&str> {
    update["content"]["text"].as_str()
}

fn emit_plan(entries: &Value, events: &mpsc::UnboundedSender<CliEvent>) {
    let Some(entries) = entries.as_array() else {
        return;
    };
    let steps = entries
        .iter()
        .filter_map(|entry| {
            let title = entry["title"]
                .as_str()
                .or_else(|| entry["content"].as_str())?;
            let status = match entry["status"].as_str() {
                Some("in_progress") => "진행 중",
                Some("done" | "completed") => "완료",
                _ => "대기",
            };
            let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
            Some(format!("{title} ({status})"))
        })
        .collect::<Vec<_>>();
    if !steps.is_empty() {
        let _ = events.send(CliEvent::Status(steps.join(" · ")));
    }
}

fn call_label(call: &Value) -> String {
    let name = call["name"].as_str().unwrap_or("tool");
    let input = call["rawInput"]
        .as_object()
        .or_else(|| call["args"].as_object());
    let field = |key| {
        input
            .and_then(|input| input.get(key))
            .and_then(Value::as_str)
    };
    if let Some(path) = field("Path") {
        return tool_label(name, Some(path));
    }
    if let Some(command) = field("CommandLine").or_else(|| {
        (call["kind"] == "execute")
            .then(|| call["title"].as_str())
            .flatten()
    }) {
        return shell_label(command);
    }
    let arg = call["locations"][0]["path"]
        .as_str()
        .or_else(|| input.and_then(|input| input.values().find_map(Value::as_str)));
    if name == "tool"
        && arg.is_none()
        && let Some(title) = call["title"].as_str()
    {
        return tool_label(title, None);
    }
    tool_label(name, arg)
}

fn call_result(call: &Value) -> Option<String> {
    let output = &call["rawOutput"];
    let exit_code = output["exit_code"].as_i64().or_else(|| {
        output
            .as_str()?
            .strip_prefix("Command exited with code ")?
            .split_once('.')?
            .0
            .parse()
            .ok()
    });
    let summary = exit_code.and_then(exit_code_summary);
    match call["status"].as_str() {
        Some("completed") => Some(summary.unwrap_or_else(|| "완료".to_owned())),
        Some("failed") => Some(summary.unwrap_or_else(|| "오류".to_owned())),
        _ => None,
    }
}

fn requested_effort(request: &CliRequest) -> Option<&str> {
    (!matches!(request.effort.as_str(), "" | "-")).then_some(request.effort.as_str())
}

fn rpc_result(mut message: Value) -> Result<Value, CliError> {
    if let Some(result) = message.get_mut("result") {
        return Ok(result.take());
    }
    let error = &message["error"];
    let detail = error["message"].as_str().unwrap_or_default();
    Err(match error["code"].as_i64() {
        Some(-32002) if detail.starts_with("Session not found") => CliError::ResumeFailed,
        _ if detail.starts_with("Unknown model ID:") => CliError::BadModel,
        _ if !detail.is_empty() => CliError::Failed(detail.to_owned()),
        _ => CliError::Parse("ACP 응답에 result 또는 error가 없습니다".to_owned()),
    })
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
                    match line {
                        Some(line) => {
                            if let Ok(message) = serde_json::from_str(&line) {
                                live.remember_commands(&message);
                                live.remember_settings(&message);
                            }
                        }
                        None => process = None,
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
        if process
            .as_ref()
            .is_some_and(|live| live.workdir != turn.request.workdir)
        {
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
                            .expect("Antigravity registry lock")
                            .insert(live.session_id.clone(), session);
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
        let live = process.as_mut().expect("Antigravity process started");
        let result = match live.configure(&turn.request, false).await {
            Ok(()) if !turn.reply.is_closed() => live.turn(&mut turn).await,
            Ok(()) => continue,
            Err(error) => Err(error),
        };
        if result.is_err() {
            process = None;
        }
        let _ = turn.reply.send(result);
    }
}

pub(super) async fn list_models() -> Result<Vec<String>, CliError> {
    let workdir = PathBuf::from(".");
    let transport =
        LiveProcess::spawn(cli_command(Company::Google), &["acp".to_owned()], &workdir)?;
    models_from_transport(transport, workdir).await
}

pub(super) async fn list_commands(workdir: PathBuf) -> Result<Option<Vec<HarnessCommand>>, CliError> {
    let dir = absolute_workdir(&workdir)?;
    let transport = LiveProcess::spawn(cli_command(Company::Google), &["acp".to_owned()], &dir)?;
    commands_from_transport(transport, dir).await
}

async fn commands_from_transport(
    transport: impl LineTransport,
    workdir: PathBuf,
) -> Result<Option<Vec<HarnessCommand>>, CliError> {
    let mut live = Connection::initialize(transport, workdir).await?;
    live.open_session(None).await?;
    if live.commands.is_none() {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while live.commands.is_none() {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match timeout(remaining, live.read()).await {
                Ok(Ok(message)) => {
                    live.remember_commands(&message);
                }
                Ok(Err(_)) | Err(_) => break,
            }
        }
    }
    Ok(live.commands)
}

async fn run_subcommand(
    args: &[&str],
    workdir: &Path,
    session_id: Option<String>,
) -> Result<CliReply, CliError> {
    let dir = absolute_workdir(workdir)?;
    let output = timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(cli_command(Company::Google))
            .args(args)
            .current_dir(&dir)
            .output(),
    )
    .await
    .map_err(|_| CliError::Timeout)?
    .map_err(|_| CliError::Spawn)?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if !output.status.success() {
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(CliError::Failed(detail));
    }
    let text = if !stdout.is_empty() { stdout } else { stderr };
    Ok(CliReply {
        text,
        session_id: session_id.unwrap_or_default(),
        context_now: None,
        context_max: None,
    })
}

async fn models_from_transport(
    transport: impl LineTransport,
    workdir: PathBuf,
) -> Result<Vec<String>, CliError> {
    let mut live = Connection::initialize(transport, workdir).await?;
    let result = live.open_session(None).await?;
    let models = result["models"]["availableModels"]
        .as_array()
        .ok_or_else(|| CliError::Parse("availableModels 배열이 없습니다".to_owned()))?;
    let mut seen = HashSet::new();
    Ok(models
        .iter()
        .filter_map(|model| model["modelId"].as_str())
        .map(|id| split_model(id).0)
        .filter(|model| seen.insert(*model))
        .map(str::to_owned)
        .collect())
}

fn split_model(id: &str) -> (&str, Option<&str>) {
    match id.rsplit_once('-') {
        Some((base, suffix)) if EFFORT_SUFFIXES.contains(&suffix) => (base, Some(suffix)),
        _ => (id, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::runner::MemoryTransport;

    const BASIC: &str = include_str!("../../tests/fixtures/agy/proto_basic.jsonl");
    const LOAD: &str = include_str!("../../tests/fixtures/agy/proto_load_compact.jsonl");

    struct Fixture {
        requests: Vec<Value>,
        transport: MemoryTransport,
    }

    impl Fixture {
        fn new(recording: &str, normalize: impl Fn(Value) -> Option<Value>) -> Self {
            let mut requests = Vec::new();
            let mut responses = Vec::new();
            for line in recording.lines() {
                let mut row: Value = serde_json::from_str(line).unwrap();
                let Some(message) = normalize(row["msg"].take()) else {
                    continue;
                };
                if row["dir"] == "in" {
                    requests.push(message);
                } else {
                    responses.push(message.to_string());
                }
            }
            Self {
                requests,
                transport: MemoryTransport::new(responses),
            }
        }

        fn assert_requests(expected: &[Value], transport: &MemoryTransport) {
            let actual: Vec<Value> = transport
                .written
                .iter()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(actual, expected);
        }
    }

    fn request(requests: &[Value]) -> CliRequest {
        let session = &requests[1];
        let prompt = requests
            .iter()
            .find(|m| m["method"] == "session/prompt")
            .unwrap();
        let mut request = request_from_settings(requests, "gemini-4-neon", "low");
        request.message = prompt["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        request.session_id = session["params"]["sessionId"].as_str().map(str::to_owned);
        request
    }

    fn turn(
        request: CliRequest,
    ) -> (
        Turn,
        mpsc::UnboundedReceiver<CliEvent>,
        oneshot::Receiver<Result<CliReply, CliError>>,
    ) {
        let (events, incoming) = mpsc::unbounded_channel();
        let (reply, result) = oneshot::channel();
        (
            Turn {
                request,
                events,
                reply,
            },
            incoming,
            result,
        )
    }

    #[test]
    fn live_text_deltas_join_to_final_answer() {
        let fixture = include_str!("../../tests/fixtures/agy/proto_live_text.jsonl");
        let mut trace = Trace::default();
        let (events, mut received) = mpsc::unbounded_channel();
        for line in fixture.lines() {
            let frame: Value = serde_json::from_str(line).unwrap();
            let message = &frame["msg"];
            if frame["dir"] == "out" && message["method"] == "session/update" {
                trace.update(&message["params"]["update"], &events);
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
        assert!(!current.trim().is_empty());
        assert_eq!(current.trim(), trace.text.trim());
    }

    #[tokio::test]
    async fn agy_image_or_path() {
        let fixture = Fixture::new(BASIC, Some);
        let mut req = request(&fixture.requests);
        let test = crate::store::tests::TestStore::new();
        req.workdir = test.store().room_dir("images").unwrap();
        std::fs::create_dir_all(&req.workdir).unwrap();
        let image = req.workdir.join("drop.png");
        std::fs::write(&image, b"\x89PNG\r\n\x1a\n").unwrap();
        req.attachments.push(image.clone());

        for capabilities in [
            json!({"promptCapabilities": {"image": true}}),
            json!({"promptCapabilities": {"image": false}}),
            json!({}),
        ] {
            let expected = if capabilities["promptCapabilities"]["image"] == true {
                json!([
                    {"type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo="},
                    {"type": "text", "text": req.message}
                ])
            } else {
                json!([{"type": "text", "text": format!(
                    "{}\n[첨부: {}]", req.message, image.display()
                )}])
            };
            let transport = MemoryTransport::new([json!({
                "jsonrpc": "2.0", "id": 1,
                "result": {"protocolVersion": 1, "agentCapabilities": capabilities}
            })
            .to_string()]);
            let live = Connection::initialize(transport, req.workdir.clone())
                .await
                .unwrap();
            assert_eq!(live.prompt_params(&req)["prompt"], expected);
        }
    }

    #[tokio::test]
    async fn agy_proto_new_session_and_prompt() {
        let fixture = Fixture::new(BASIC, Some);
        let mut req = request(&fixture.requests);
        let (guidance, text) = req.message.split_once(". Then ").unwrap();
        req.guidance = Some(format!("{guidance}."));
        req.message = format!("Then {text}");
        let mut expected = fixture.requests;
        expected[3]["params"]["prompt"][0]["text"] = json!(format!(
            "{}\n\n{}",
            req.guidance.as_deref().unwrap(),
            req.message
        ));

        let mut live = Connection::open(fixture.transport, &req).await.unwrap();
        let (mut turn, _events, _result) = turn(req);
        let reply = live.turn(&mut turn).await.unwrap();
        Fixture::assert_requests(&expected[..4], &live.transport);
        assert_eq!(reply.session_id, expected[3]["params"]["sessionId"]);
        assert_eq!(
            reply.text,
            "\n\nThe two lines in [hello.txt](file:///tmp/f0-m2kaicai/hello.txt) are:\n\n```\nhello\nworld\n```"
        );
        assert_eq!(reply.context_now, Some(10_173));
        assert_eq!(reply.context_max, Some(1_048_576));
    }

    #[tokio::test]
    async fn agy_proto_second_prompt_reuses_session() {
        let fixture = Fixture::new(BASIC, Some);
        let mut req = request(&fixture.requests);
        let mut live = Connection::open(fixture.transport, &req).await.unwrap();
        let (mut first_turn, _events, _result) = turn(req.clone());
        let first = live.turn(&mut first_turn).await.unwrap();
        req.session_id = Some(first.session_id.clone());
        req.message = "What was the first line? One word.".to_owned();
        req.guidance = Some("first turn only".to_owned());
        let (mut second_turn, _events, _result) = turn(req);
        let second = live.turn(&mut second_turn).await.unwrap();
        Fixture::assert_requests(&fixture.requests, &live.transport);
        assert_eq!(second.session_id, first.session_id);
        assert_eq!(second.text, "hello");
        assert_eq!(second.context_now, Some(10_287));
    }

    #[tokio::test]
    async fn agy_proto_load_in_new_process() {
        // Remove the diagnostic session/list exchange and close the RPC ID gap.
        let fixture = Fixture::new(LOAD, |mut message| {
            match message["id"].as_u64() {
                Some(2) => return None,
                Some(id @ 3..) => message["id"] = json!(id - 1),
                _ => {}
            }
            Some(message)
        });
        let mut req = request(&fixture.requests);
        let mut live = Connection::open(fixture.transport, &req).await.unwrap();
        let (mut first_turn, mut events, _result) = turn(req.clone());
        let reply = live.turn(&mut first_turn).await.unwrap();
        assert_eq!(reply.text, "PELICAN");
        assert_eq!(reply.session_id, fixture.requests[1]["params"]["sessionId"]);
        assert!(
            !std::iter::from_fn(|| events.try_recv().ok())
                .any(|event| matches!(event, CliEvent::Commentary(_)))
        );
        req.message = "/compact".to_owned();
        let (mut compact, _events, _result) = turn(req.clone());
        assert!(live.turn(&mut compact).await.unwrap().text.is_empty());
        req.message = "What is the codeword? One word.".to_owned();
        let (mut follow_up, _events, _result) = turn(req);
        assert_eq!(live.turn(&mut follow_up).await.unwrap().text, "PELICAN");
        Fixture::assert_requests(&fixture.requests, &live.transport);
    }

    #[tokio::test]
    async fn agy_proto_tool_calls() {
        let fixture = Fixture::new(BASIC, Some);
        let req = request(&fixture.requests);
        let mut live = Connection::open(fixture.transport, &req).await.unwrap();
        let (mut turn, mut events, _result) = turn(req);
        live.turn(&mut turn).await.unwrap();
        let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
            .filter(|event| {
                matches!(
                    event,
                    CliEvent::ToolStarted { .. }
                        | CliEvent::ToolFinished { .. }
                        | CliEvent::Commentary(_)
                )
            })
            .collect();
        let [
            CliEvent::Commentary(comment),
            CliEvent::ToolStarted { id, label },
            CliEvent::ToolFinished { id: end, result },
        ] = events.as_slice()
        else {
            panic!("Unexpected events: {events:?}");
        };
        assert_eq!(id, end);
        assert_eq!(label, "read_file(/tmp/f0-m2kaicai/hello.txt)");
        assert_eq!(result, "완료");
        assert_eq!(
            comment,
            "I will read `hello.txt`, create a short todo list, and reply with its two lines."
        );

        for (id, output, result) in [
            ("1", json!({"exit_code": 3}), "종료 코드 3"),
            ("2", json!("permission check failed"), "오류"),
        ] {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let mut trace = Trace::default();
            let update = json!({
                "sessionUpdate": "tool_call_update",
                "status": "failed", "toolCallId": id,
                "name": "run_command", "args": {"CommandLine": "false"}, "rawOutput": output,
            });
            trace.update(&update, &tx);
            trace.update(&update, &tx);
            assert_eq!(
                rx.try_recv().unwrap(),
                CliEvent::ToolStarted {
                    id: id.to_owned(),
                    label: "$ false".to_owned()
                }
            );
            assert_eq!(
                rx.try_recv().unwrap(),
                CliEvent::ToolFinished {
                    id: id.to_owned(),
                    result: result.to_owned()
                }
            );
            assert!(rx.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn agy_proto_thought_and_plan() {
        let fixture = Fixture::new(BASIC, Some);
        let req = request(&fixture.requests);
        let mut live = Connection::open(fixture.transport, &req).await.unwrap();
        let (mut plan_turn, mut events, _result) = turn(req);
        live.turn(&mut plan_turn).await.unwrap();
        let plans: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                CliEvent::Status(text) if text.starts_with("Read hello.txt (") => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(
            plans,
            [
                "Read hello.txt (진행 중) · Extract the two lines (대기) · Reply with the two lines (대기)",
                "Read hello.txt (완료) · Extract the two lines (완료) · Reply with the two lines (완료)",
            ]
        );

        let recording = include_str!("../../tests/fixtures/agy/proto_thought.jsonl");
        let fixture = Fixture::new(recording, |mut message| {
            // The intermediate low-to-high configuration is redundant for this replay.
            match message["id"].as_u64() {
                Some(4) => return None,
                Some(5) => message["id"] = json!(4),
                _ => {}
            }
            Some(message)
        });
        let req = request(&fixture.requests);
        let mut live = Connection::open(fixture.transport, &req).await.unwrap();
        let (mut thought_turn, mut events, _result) = turn(req);
        let reply = live.turn(&mut thought_turn).await.unwrap();
        let thoughts: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                CliEvent::Thinking(text) => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(thoughts.len(), 1);
        assert!(thoughts[0].starts_with("Initial calculation assumes"));
        assert!(reply.text.starts_with("36\n"));
    }

    #[tokio::test]
    async fn agy_proto_available_commands() {
        let fixture = Fixture::new(BASIC, Some);
        let req = request(&fixture.requests);
        let mut live = Connection::open(fixture.transport, &req).await.unwrap();
        let (mut turn, mut events, _result) = turn(req);
        live.turn(&mut turn).await.unwrap();
        let commands: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                CliEvent::Commands(commands) => Some(commands),
                _ => None,
            })
            .collect();
        assert_eq!(commands.len(), 1);
        assert!(commands[0].iter().any(|command| command.name == "compact"
            && command.description.starts_with("Compact the conversation")));
    }

    #[tokio::test]
    async fn permission_detail_includes_tool_summary() {
        let recording = include_str!("../../tests/fixtures/agy/proto_permission_deny_reason.jsonl");
        let message = recording
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|line| line["msg"]["method"] == "session/request_permission")
            .unwrap();
        let fixture = Fixture::new(BASIC, Some);
        let (mut turn, mut events, _result) = turn(request(&fixture.requests));
        let respond = async {
            let Some(CliEvent::Request(request)) = events.recv().await else {
                panic!("expected permission request");
            };
            assert_eq!(
                request.detail.as_deref(),
                Some("touch f0_r.txt\nCreate empty file f0_r.txt")
            );
            assert!(!request.deny_text);
            request.reply.send(RequestAnswer::Reject);
        };
        let (outcome, ()) = tokio::join!(
            permission_outcome(&message["msg"]["params"], &mut turn),
            respond
        );
        assert_eq!(outcome, json!({"outcome": "selected", "optionId": "deny"}));
    }

    #[tokio::test]
    async fn agy_proto_permission_round_trip() {
        let recording = include_str!("../../tests/fixtures/agy/proto_permission_command.jsonl");
        let fixture = Fixture::new(recording, |mut message| {
            // Exercise cancellation when the server supplies no reject option.
            if message["method"] == "session/request_permission" && message["id"] == "3" {
                message["params"]["options"].as_array_mut().unwrap().pop();
            }
            Some(message)
        });
        let mut req = request(&fixture.requests);
        let mut live = Connection::open(fixture.transport, &req).await.unwrap();
        let prompts = fixture
            .requests
            .iter()
            .filter(|m| m["method"] == "session/prompt");
        for (prompt, answer) in prompts.zip([
            RequestAnswer::Option("allow".to_owned()),
            RequestAnswer::Reject,
            RequestAnswer::Reject,
            RequestAnswer::Option("allow".to_owned()),
        ]) {
            req.message = prompt["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned();
            let (mut turn, mut events, _result) = turn(req.clone());
            let answer_request = async {
                while let Some(event) = events.recv().await {
                    if let CliEvent::Request(request) = event {
                        assert_eq!(request.kind, RequestKind::Permission);
                        assert!(request.questions.is_empty());
                        assert_eq!(
                            request.options[0],
                            RequestOption {
                                id: "allow".to_owned(),
                                label: "Allow".to_owned(),
                                description: None,
                            }
                        );
                        if request.options.len() == 2 {
                            assert_eq!(
                                request.options[1],
                                RequestOption {
                                    id: "deny".to_owned(),
                                    label: "Deny".to_owned(),
                                    description: None,
                                }
                            );
                        }
                        request.reply.send(answer);
                        return;
                    }
                }
            };
            let send = async {
                let result = live.turn(&mut turn).await;
                drop(turn);
                result
            };
            let (reply, ()) = tokio::join!(send, answer_request);
            reply.unwrap();
            req.session_id = Some(live.session_id.clone());
        }
        Fixture::assert_requests(&fixture.requests, &live.transport);
    }

    struct CancelReplay {
        transport: MemoryTransport,
        first_chunk: Option<oneshot::Sender<()>>,
        waiting_for_cancel: bool,
        waiting_for_prompt: bool,
        written: Arc<Mutex<Vec<String>>>,
    }

    impl LineTransport for CancelReplay {
        async fn write_line(&mut self, line: &str) -> std::io::Result<()> {
            let message: Value = serde_json::from_str(line).unwrap();
            match message["method"].as_str() {
                Some("session/cancel") => self.waiting_for_cancel = false,
                Some("session/prompt") => self.waiting_for_prompt = false,
                _ => {}
            }
            self.written.lock().unwrap().push(line.to_owned());
            self.transport.write_line(line).await
        }

        async fn next_line(&mut self) -> Option<String> {
            if self.waiting_for_cancel || self.waiting_for_prompt {
                return std::future::pending().await;
            }
            let line = self.transport.next_line().await?;
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["result"]["stopReason"] == "cancelled" {
                self.waiting_for_prompt = true;
            }
            if message["params"]["update"]["sessionUpdate"] == "agent_message_chunk"
                && let Some(first_chunk) = self.first_chunk.take()
            {
                self.waiting_for_cancel = true;
                first_chunk.send(()).unwrap();
            }
            Some(line)
        }
    }

    #[tokio::test]
    async fn agy_proto_drop_cancels() {
        let recording = include_str!("../../tests/fixtures/agy/proto_cancel.jsonl");
        let fixture = Fixture::new(recording, Some);
        let mut req = request(&fixture.requests);
        let (first_chunk, seen) = oneshot::channel();
        let sessions = Sessions::default();
        let written = Arc::new(Mutex::new(Vec::new()));
        let mut transport = Some(CancelReplay {
            transport: fixture.transport,
            first_chunk: Some(first_chunk),
            waiting_for_cancel: false,
            waiting_for_prompt: false,
            written: written.clone(),
        });
        let (events, _incoming) = mpsc::unbounded_channel();
        let send = sessions.send_with(req.clone(), events.clone(), move |_| {
            Ok(transport.take().expect("same process for both turns"))
        });
        tokio::select! {
            result = send => panic!("turn completed before cancellation: {result:?}"),
            result = seen => result.unwrap(),
        }
        req.session_id = Some(
            fixture.requests[3]["params"]["sessionId"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
        req.message = "Reply with exactly: ok".to_owned();
        let reply = sessions
            .send_with::<CancelReplay>(req, events, |_| panic!("session should be reused"))
            .await
            .unwrap();
        assert_eq!(reply.text, "ok");
        let actual: Vec<Value> = written
            .lock()
            .unwrap()
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(actual, fixture.requests);
    }

    #[tokio::test]
    async fn agy_proto_mode_and_model_change() {
        let recording = include_str!("../../tests/fixtures/agy/proto_control.jsonl");
        let fixture = Fixture::new(recording, |mut message| {
            match message["id"].as_u64() {
                Some(4) if message.get("method").is_some() => {
                    message["method"] = json!("session/set_config_option");
                    message["params"].as_object_mut().unwrap().remove("modeId");
                    message["params"]["configId"] = json!("mode");
                    message["params"]["value"] = json!("plan");
                }
                Some(7) if message.get("method").is_some() => {
                    message["method"] = json!("session/set_config_option");
                    message["params"].as_object_mut().unwrap().remove("modelId");
                    message["params"]["configId"] = json!("model");
                    message["params"]["value"] = json!("gemini-4-carbon-low");
                }
                Some(8..) => return None,
                _ => {}
            }
            Some(message)
        });
        let mut req = request_from_settings(&fixture.requests, "gemini-4-neon", "low");
        let mut live = Connection::open(fixture.transport, &req).await.unwrap();
        req.session_id = Some(live.session_id.clone());
        req.permission_mode = Some("plan".to_owned());
        live.configure(&req, false).await.unwrap();
        req.permission_mode = Some("accept-edits".to_owned());
        live.configure(&req, false).await.unwrap();
        req.effort = "medium".to_owned();
        live.configure(&req, false).await.unwrap();
        req.model = "gemini-4-carbon".to_owned();
        req.effort = "low".to_owned();
        live.configure(&req, false).await.unwrap();
        live.configure(&req, false).await.unwrap();
        assert_eq!(live.settings.model.as_deref(), Some("gemini-4-carbon"));
        assert_eq!(live.settings.effort.as_deref(), Some("low"));
        assert_eq!(live.settings.mode.as_deref(), Some("accept-edits"));
        Fixture::assert_requests(&fixture.requests, &live.transport);
    }

    #[tokio::test]
    async fn agy_proto_missing_setters_reload_saved_settings() {
        let mut fixture = Fixture::new(LOAD, |message| (message["id"] == 1).then_some(message));
        let loaded = LOAD
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|row| row["dir"] == "out" && row["msg"]["id"] == 3)
            .unwrap()["msg"]
            .clone();
        let session_id = loaded["result"]["sessionId"].as_str().unwrap();
        let mut initial = loaded.clone();
        initial["id"] = json!(2);
        initial["result"]["models"]["currentModelId"] = json!("gemini-4-neon-low");
        initial["result"]["configOptions"][1]["currentValue"] = json!("low");
        let missing = |id| {
            json!({"jsonrpc": "2.0", "id": id, "error": {
                "code": -32601, "message": "Method not found",
            }})
        };
        let mut reopened = loaded.clone();
        reopened["id"] = json!(5);
        let mut responses = vec![fixture.transport.next_line().await.unwrap()];
        responses.extend(
            [initial, missing(3), missing(4), reopened].map(|response| response.to_string()),
        );
        let cwd = "/tmp/f0-i3tonw_j";
        let load = |id| {
            json!({
                "jsonrpc": "2.0", "id": id, "method": "session/load",
                "params": {"sessionId": session_id, "cwd": cwd, "mcpServers": []},
            })
        };
        fixture.requests.push(load(2));
        let mut req = request_from_settings(&fixture.requests, "gemini-4-neon", "low");
        req.session_id = Some(session_id.to_owned());
        let mut live = Connection::open(MemoryTransport::new(responses), &req)
            .await
            .unwrap();
        req.effort = "high".to_owned();
        live.configure(&req, false).await.unwrap();
        fixture.requests.extend([
            json!({"jsonrpc": "2.0", "id": 3, "method": "session/set_config_option",
                "params": {"sessionId": session_id, "configId": "thought_level", "value": "high"}}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "session/set_model",
                "params": {"sessionId": session_id, "modelId": "gemini-4-neon-high"}}),
            load(5),
        ]);
        assert_eq!(live.settings.effort.as_deref(), Some("high"));
        Fixture::assert_requests(&fixture.requests, &live.transport);
    }

    fn request_from_settings(requests: &[Value], model: &str, effort: &str) -> CliRequest {
        CliRequest {
            company: Company::Google,
            model: model.to_owned(),
            effort: effort.to_owned(),
            message: String::new(),
            session_id: None,
            workdir: requests[1]["params"]["cwd"].as_str().unwrap().into(),
            guidance: None,
            permission_mode: None,
            attachments: Vec::new(),
        }
    }

    #[tokio::test]
    async fn agy_proto_models() {
        let fixture = Fixture::new(BASIC, |message| {
            (message["id"] == 1 || message["id"] == 2).then_some(message)
        });
        let workdir = fixture.requests[1]["params"]["cwd"]
            .as_str()
            .unwrap()
            .into();
        let models = models_from_transport(fixture.transport, workdir)
            .await
            .unwrap();
        assert_eq!(
            models,
            [
                "gemini-4-neon",
                "gemini-4-carbon",
                "gemini-4-hydrogen",
                "gemini-pro-orchestrator-neon",
                "gemini-pro-orchestrator",
                "gemini-pro-orchestrator-argon",
                "claude-opus-5-5",
                "claude-sonnet-5-5",
            ]
        );
    }
}
