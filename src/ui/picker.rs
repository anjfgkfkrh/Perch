use ratatui::{
    style::Modifier,
    text::{Line, Span},
};
use tokio::task::JoinHandle;

use crate::{
    cli::{
        CliError,
        sessions::{HarnessSession, list_sessions},
    },
    config::{self, Company},
    room::Room,
    theme::Theme,
};

pub(super) struct SessionPicker {
    pub company: Company,
    pub target: Option<u32>,
    pub task: Option<JoinHandle<Result<Vec<HarnessSession>, CliError>>>,
    pub result: Result<Vec<HarnessSession>, String>,
}

impl SessionPicker {
    pub fn load(company: Company, target: Option<u32>) -> Self {
        Self {
            company,
            target,
            task: Some(tokio::spawn(async move {
                let cwd =
                    std::env::current_dir().map_err(|error| CliError::Failed(error.to_string()))?;
                list_sessions(company, &cwd).await
            })),
            result: Ok(Vec::new()),
        }
    }

    pub fn notice(&self) -> &str {
        if self.task.is_some() {
            "불러오는 중…"
        } else {
            self.result
                .as_ref()
                .err()
                .map_or("불러올 세션이 없습니다", String::as_str)
        }
    }

    pub fn available(&self, room: &Room) -> Vec<&HarnessSession> {
        self.result
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|session| {
                !room.participants.iter().any(|ai| {
                    ai.company == self.company && ai.session_id.as_deref() == Some(&session.id)
                })
            })
            .collect()
    }
}

impl Drop for SessionPicker {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

const COMPANIES: [(Company, &str); 3] = [
    (Company::Anthropic, "Anthropic"),
    (Company::OpenAI, "OpenAI"),
    (Company::Google, "Google"),
];

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) enum Picker {
    #[default]
    Company,
    Source(Company),
    Model(Company),
    Effort {
        company: Company,
        model: String,
    },
}

impl Picker {
    pub fn path(&self) -> String {
        match self {
            Self::Company => "회사 선택".into(),
            Self::Source(company) => format!("{} › 세션 시작 방법", company_name(*company)),
            Self::Model(company) => format!("{} › 모델 선택", company_name(*company)),
            Self::Effort { company, model } => {
                format!("{} › {model} › effort", company_name(*company))
            }
        }
    }

    pub fn description(&self, label: &str) -> &'static str {
        match self {
            Self::Company => match label {
                "Anthropic" => "Claude Code 하네스",
                "OpenAI" => "Codex 하네스",
                _ => "Antigravity(agy) 하네스",
            },
            Self::Source(_) if label == "새 세션 시작" => "현재 작업 디렉터리에서 새 대화",
            Self::Source(_) => "최근 하네스 세션 이어서 참여",
            Self::Model(_) if label.to_ascii_lowercase().contains("opus") => {
                "최고 성능 · 복잡한 설계/디버깅"
            }
            Self::Model(_) if label.to_ascii_lowercase().contains("sonnet") => {
                "빠른 응답 · 일반 코딩/리팩터링"
            }
            Self::Model(_) if label.to_ascii_lowercase().contains("haiku") => {
                "초경량 · 단순 요약/검색"
            }
            Self::Effort { .. } => match label {
                "low" => "빠르고 짧은 추론",
                "medium" => "균형 잡힌 기본값",
                "high" => "깊은 추론 · 설계/디버깅",
                "xhigh" => "더 깊은 추론",
                "max" => "최대 추론",
                _ => "",
            },
            Self::Model(_) => "",
        }
    }

    pub fn options<'a>(&self, models: &'a [String]) -> Vec<&'a str> {
        match self {
            Self::Company => COMPANIES.iter().map(|&(_, label)| label).collect(),
            Self::Source(_) => vec!["새 세션 시작", "기존 세션 불러오기"],
            Self::Model(_) => models.iter().map(String::as_str).collect(),
            Self::Effort { company, model } => config::efforts(*company, model),
        }
    }

    pub fn select(&mut self, index: usize, models: &[String]) -> Option<String> {
        match self {
            Self::Company => {
                let &(company, _) = COMPANIES.get(index)?;
                *self = Self::Source(company);
            }
            Self::Source(company) if index == 0 => *self = Self::Model(*company),
            Self::Source(_) => {}
            Self::Model(company) => {
                let model = models.get(index)?;
                if *company == Company::Google && config::efforts(*company, model).is_empty() {
                    return Some(command(*company, model, "-"));
                }
                *self = Self::Effort {
                    company: *company,
                    model: model.clone(),
                };
            }
            Self::Effort { company, model } => {
                let effort = *config::efforts(*company, model).get(index)?;
                return Some(command(*company, model, effort));
            }
        }
        None
    }

    /// Returns whether a previous step exists.
    pub fn back(&mut self) -> bool {
        *self = match self {
            Self::Company => return false,
            Self::Source(_) => Self::Company,
            Self::Model(company) => Self::Source(*company),
            Self::Effort { company, .. } => Self::Model(*company),
        };
        true
    }
}

fn company_name(company: Company) -> &'static str {
    COMPANIES
        .iter()
        .find(|(entry, _)| *entry == company)
        .map(|(_, name)| *name)
        .expect("picker supports every company")
}

pub(super) fn picker_title(
    step: &Picker,
    sessions: Option<&SessionPicker>,
    theme: &Theme,
) -> Line<'static> {
    let flow = if sessions.is_some() && matches!(step, Picker::Company) {
        "세션 불러오기"
    } else {
        "AI 추가"
    };
    let path = sessions.map_or_else(
        || step.path(),
        |sessions| format!("{} › 기존 세션", company_name(sessions.company)),
    );
    Line::from(vec![
        Span::styled(flow, Modifier::BOLD),
        Span::styled(format!(" · {path}"), Theme::dim(theme.trace)),
    ])
}

pub(super) fn picker_hint(has_previous: bool) -> String {
    let back = if has_previous {
        " · ←/Backspace 이전단계"
    } else {
        ""
    };
    format!("↑↓ 이동 · Enter/→ 선택{back} · Esc 닫기")
}

fn command(company: Company, model: &str, effort: &str) -> String {
    format!("/add {} {model} {effort}", config::cli_command(company))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_breadcrumb_and_descriptions() {
        let theme = Theme::default();
        let model = Picker::Model(Company::Anthropic);
        assert_eq!(
            picker_title(&model, None, &theme).to_string(),
            "AI 추가 · Anthropic › 모델 선택"
        );
        assert_eq!(
            model.description("claude-opus-5-5"),
            "최고 성능 · 복잡한 설계/디버깅"
        );
        assert_eq!(Picker::Company.description("OpenAI"), "Codex 하네스");
        assert_eq!(
            Picker::Source(Company::OpenAI).description("새 세션 시작"),
            "현재 작업 디렉터리에서 새 대화"
        );
        let effort = Picker::Effort {
            company: Company::OpenAI,
            model: "gpt".into(),
        };
        assert_eq!(effort.description("medium"), "균형 잡힌 기본값");
    }

    #[test]
    fn picker_back_navigation() {
        let sessions = SessionPicker {
            company: Company::OpenAI,
            target: None,
            task: None,
            result: Ok(Vec::new()),
        };
        let theme = Theme::default();
        assert_eq!(
            picker_title(&Picker::Company, Some(&sessions), &theme).to_string(),
            "세션 불러오기 · OpenAI › 기존 세션"
        );
        assert_eq!(
            picker_title(&Picker::Source(Company::OpenAI), Some(&sessions), &theme).to_string(),
            "AI 추가 · OpenAI › 기존 세션"
        );
        let mut picker = Picker::Model(Company::OpenAI);
        assert!(picker.back());
        assert!(picker_hint(true).contains("←/Backspace 이전단계"));
        assert_eq!(picker, Picker::Source(Company::OpenAI));
        assert!(picker.back());
        assert!(picker_hint(false).ends_with("Esc 닫기"));
        assert!(!picker.back());
    }

    #[test]
    fn selects_company_model_and_effort_then_builds_the_command() {
        let mut picker = Picker::default();
        let models = ["gpt-6.2-sol".into(), "gpt-6.3-astra".into()];
        assert_eq!(picker.options(&[]), ["Anthropic", "OpenAI", "Google"]);
        assert_eq!(picker.select(1, &[]), None);
        assert_eq!(picker, Picker::Source(Company::OpenAI));
        assert_eq!(picker.select(0, &[]), None);
        assert_eq!(picker, Picker::Model(Company::OpenAI));
        assert_eq!(picker.options(&models), ["gpt-6.2-sol", "gpt-6.3-astra"]);
        assert_eq!(picker.select(1, &models), None);
        assert_eq!(
            picker.options(&[]),
            [
                "low",
                "medium",
                "high",
                "xhigh",
                "max",
                "ultra",
                "persistent"
            ]
        );
        assert_eq!(
            picker.select(6, &[]).as_deref(),
            Some("/add codex gpt-6.3-astra persistent")
        );
    }

    #[test]
    fn backs_up_a_step_and_closes_from_the_company_step() {
        let mut picker = Picker::default();
        picker.select(0, &[]);
        picker.select(0, &[]);
        picker.select(0, &["claude-opus-5-5".into()]);
        assert!(picker.back());
        assert_eq!(picker, Picker::Model(Company::Anthropic));
        assert!(picker.back());
        assert_eq!(picker, Picker::Source(Company::Anthropic));
        assert!(picker.back());
        assert_eq!(picker, Picker::Company);
        assert!(!picker.back());
    }

    #[test]
    fn skips_effort_for_google_models_with_no_supported_efforts() {
        let mut picker = Picker::default();
        picker.select(2, &[]);
        assert_eq!(picker.select(0, &[]), None);
        assert_eq!(picker, Picker::Model(Company::Google));
        assert_eq!(
            picker
                .select(0, &["gemini-pro-orchestrator".into()])
                .as_deref(),
            Some("/add agy gemini-pro-orchestrator -")
        );
        assert_eq!(picker.select(0, &["gemini-4-neon".into()]), None);
        assert_eq!(picker.options(&[]), ["low", "medium", "high", "xhigh"]);
        assert_eq!(
            picker.select(2, &[]).as_deref(),
            Some("/add agy gemini-4-neon high")
        );
    }
}
