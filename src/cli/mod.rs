use std::{
    collections::HashMap,
    fmt,
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;
use tokio::sync::{OnceCell, mpsc, oneshot};

use crate::config::{CLAUDE_MODELS, CODEX_MODELS, Company};

mod agy;
mod claude;
mod codex;
pub mod commands;
mod label;
#[cfg(test)]
mod real_tests;
pub mod runner;
pub mod sessions;

pub(crate) fn image_mime(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliEvent {
    ToolStarted { id: String, label: String },
    ToolFinished { id: String, result: String },
    TextDelta(String),
    Commentary(String),
    Thinking(String),
    Status(String),
    Request(HarnessRequest),
    Commands(Vec<HarnessCommand>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    Permission,
    Question,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub title: String,
    pub header: Option<String>,
    pub options: Vec<RequestOption>,
    pub multi_select: bool,
    pub allow_text: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessRequest {
    pub kind: RequestKind,
    pub title: String,
    pub detail: Option<String>,
    pub options: Vec<RequestOption>,
    pub questions: Vec<Question>,
    pub deny_text: bool,
    pub reply: Responder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestAnswer {
    Option(String),
    Reject,
    RejectWith(String),
    Answers(Vec<QuestionAnswer>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionAnswer {
    Chosen(Vec<String>),
    Text(String),
}

async fn prompt(
    events: &mpsc::UnboundedSender<CliEvent>,
    title: String,
    detail: Option<String>,
    options: Vec<RequestOption>,
    questions: Vec<Question>,
    deny_text: bool,
) -> RequestAnswer {
    let (tx, rx) = oneshot::channel();
    let request = HarnessRequest {
        kind: if questions.is_empty() {
            RequestKind::Permission
        } else {
            RequestKind::Question
        },
        title,
        detail,
        options,
        questions,
        deny_text,
        reply: Responder::new(tx),
    };
    if events.send(CliEvent::Request(request)).is_err() {
        return RequestAnswer::Reject;
    }
    rx.await.unwrap_or(RequestAnswer::Reject)
}

#[derive(Clone)]
pub struct Responder(Arc<Mutex<Option<oneshot::Sender<RequestAnswer>>>>);

impl Responder {
    pub fn new(sender: oneshot::Sender<RequestAnswer>) -> Self {
        Self(Arc::new(Mutex::new(Some(sender))))
    }

    pub fn send(&self, answer: RequestAnswer) {
        if let Some(sender) = self.0.lock().expect("responder mutex poisoned").take() {
            let _ = sender.send(answer);
        }
    }
}

impl fmt::Debug for Responder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Responder")
    }
}

impl PartialEq for Responder {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Responder {}

pub use commands::{HarnessCommand, builtin_commands, command_name, is_tui_only, merge_commands};

#[derive(Default)]
struct ToolEvents {
    finished: HashMap<String, bool>,
}

impl ToolEvents {
    fn record(
        &mut self,
        id: String,
        label: impl FnOnce() -> String,
        result: Option<String>,
    ) -> Vec<CliEvent> {
        let mut events = Vec::new();
        let finished = self.finished.entry(id.clone()).or_insert_with(|| {
            events.push(CliEvent::ToolStarted {
                id: id.clone(),
                label: label(),
            });
            false
        });
        if !*finished && let Some(result) = result {
            events.push(CliEvent::ToolFinished { id, result });
            *finished = true;
        }
        events
    }
}

#[derive(Debug, Clone)]
pub struct CliRequest {
    pub company: Company,
    pub model: String,
    pub effort: String,
    pub message: String,
    pub session_id: Option<String>,
    pub guidance: Option<String>,
    pub workdir: PathBuf,
    pub permission_mode: Option<String>,
    pub attachments: Vec<PathBuf>,
}

impl CliRequest {
    fn attachment_inputs(
        &self,
        mut text: String,
        mut image: impl FnMut(&Path, &'static str) -> Option<Value>,
    ) -> (String, Vec<Value>) {
        let mut images = Vec::new();
        for path in &self.attachments {
            let path = self.workdir.join(path);
            let path = std::path::absolute(&path).unwrap_or(path);
            if let Some(block) = image_mime(&path).and_then(|mime| image(&path, mime)) {
                images.push(block);
            } else {
                text.push_str(&format!("\n[첨부: {}]", path.display()));
            }
        }
        (text, images)
    }
}

fn image_base64(path: &Path) -> Option<String> {
    std::fs::read(path).ok().map(|bytes| STANDARD.encode(bytes))
}

#[derive(Debug, PartialEq, Eq)]
pub struct CliReply {
    pub text: String,
    pub session_id: String,
    pub context_now: Option<u64>,
    pub context_max: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    Spawn,
    Timeout,
    AuthExpired,
    UsageLimit,
    BadModel,
    ResumeFailed,
    Failed(String),
    Parse(String),
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (message, detail) = match self {
            Self::Spawn => ("CLI를 실행할 수 없습니다", None),
            Self::Timeout => ("CLI 응답 시간이 초과되었습니다", None),
            Self::AuthExpired => ("CLI 로그인이 만료되었습니다", None),
            Self::UsageLimit => ("CLI 사용량 한도에 도달했습니다", None),
            Self::BadModel => ("선택한 모델을 사용할 수 없습니다", None),
            Self::ResumeFailed => ("이전 CLI 세션을 이어갈 수 없습니다", None),
            Self::Failed(detail) => ("CLI 실행에 실패했습니다", Some(detail)),
            Self::Parse(detail) => ("CLI 응답을 해석할 수 없습니다", Some(detail)),
        };
        f.write_str(message)?;
        if let Some(detail) = detail.and_then(|detail| detail.lines().next())
            && !detail.is_empty()
        {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for CliError {}

/// Interactive adapters keep a process alive per session ID and reuse it on
/// subsequent sends. If the process is gone, they start one that resumes the
/// session. Adapters apply the requested model, effort, and permission mode
/// through the protocol or by restarting the process.
///
/// Dropping a send future interrupts that turn and leaves the process alive.
/// A turn times out after 300 seconds without harness output, excluding time
/// spent waiting for a user response.
pub trait Backend: Send + Sync + 'static {
    fn send(
        &self,
        req: CliRequest,
        events: mpsc::UnboundedSender<CliEvent>,
    ) -> impl Future<Output = Result<CliReply, CliError>> + Send;

    /// Stop the live process for the session, if any.
    fn close(&self, session_id: &str) -> impl Future<Output = ()> + Send {
        let _ = session_id;
        std::future::ready(())
    }

    fn models(
        &self,
        company: Company,
    ) -> impl Future<Output = Result<Vec<String>, CliError>> + Send;

    /// Fetch the live command/skill list for a harness in `workdir` without sending a chat turn.
    fn commands(
        &self,
        company: Company,
        workdir: PathBuf,
        session_id: Option<String>,
    ) -> impl Future<Output = Result<Option<Vec<HarnessCommand>>, CliError>> + Send {
        let _ = (company, workdir, session_id);
        std::future::ready(Ok(None))
    }
}

#[derive(Default)]
pub struct CliBackend {
    claude_sessions: claude::Sessions,
    codex_sessions: codex::Sessions,
    agy_sessions: agy::Sessions,
    agy_models: OnceCell<Vec<String>>,
}

impl Backend for CliBackend {
    async fn send(
        &self,
        req: CliRequest,
        events: mpsc::UnboundedSender<CliEvent>,
    ) -> Result<CliReply, CliError> {
        match req.company {
            Company::Anthropic => self.claude_sessions.send(req, events).await,
            Company::OpenAI => self.codex_sessions.send(req, events).await,
            Company::Google => self.agy_sessions.send(req, events).await,
        }
    }

    async fn close(&self, session_id: &str) {
        self.claude_sessions.close(session_id).await;
        self.codex_sessions.close(session_id).await;
        self.agy_sessions.close(session_id).await;
    }

    async fn models(&self, company: Company) -> Result<Vec<String>, CliError> {
        Ok(match company {
            Company::Anthropic => CLAUDE_MODELS
                .iter()
                .map(|&model| model.to_owned())
                .collect(),
            Company::OpenAI => CODEX_MODELS
                .iter()
                .map(|&(model, _, _)| model.to_owned())
                .collect(),
            Company::Google => {
                return self.google_models(agy::list_models).await;
            }
        })
    }

    async fn commands(
        &self,
        company: Company,
        workdir: PathBuf,
        _session_id: Option<String>,
    ) -> Result<Option<Vec<HarnessCommand>>, CliError> {
        match company {
            Company::Anthropic => Ok(None),
            Company::OpenAI => codex::list_commands(workdir).await,
            Company::Google => agy::list_commands(workdir).await,
        }
    }
}

impl CliBackend {
    async fn google_models<F, Fut>(&self, load: F) -> Result<Vec<String>, CliError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Vec<String>, CliError>>,
    {
        self.agy_models.get_or_try_init(load).await.cloned()
    }
}

pub const fn supports_native_compact(company: Company) -> bool {
    match company {
        Company::Anthropic | Company::OpenAI | Company::Google => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn google_model_list_is_loaded_again_after_a_failure() {
        let backend = CliBackend::default();
        let failed = backend
            .google_models(|| async { Err(CliError::Timeout) })
            .await;
        assert_eq!(failed, Err(CliError::Timeout));
        let loaded = backend
            .google_models(|| async { Ok(vec!["gemini-4-neon".to_owned()]) })
            .await;
        assert_eq!(loaded, Ok(vec!["gemini-4-neon".to_owned()]));
    }
}
