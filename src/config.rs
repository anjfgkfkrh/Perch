pub const DEFAULT_FORWARD_LIMIT: u32 = 3;
pub const DEFAULT_FORWARD_MODE: &str = "auto";
pub const DEFAULT_BLOCK_STYLE: &str = "b";
pub const CLI_TIMEOUT_SECS: u64 = 300;
pub const BLOCK_WIDTH_RATIO: f64 = 0.8;
pub const AI_BLOCK_WIDTH_RATIO: f64 = 0.95;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Company {
    Anthropic,
    OpenAI,
    Google,
}

pub const fn default_participant_name(company: Company) -> &'static str {
    match company {
        Company::Anthropic => "claude",
        Company::OpenAI => "gpt",
        Company::Google => "gemini",
    }
}

pub const fn cli_command(company: Company) -> &'static str {
    match company {
        Company::Anthropic => "claude",
        Company::OpenAI => "codex",
        Company::Google => "agy",
    }
}

pub const fn resume_arg(company: Company) -> &'static str {
    match company {
        Company::Anthropic => "--resume",
        Company::OpenAI => "resume",
        Company::Google => "--conversation",
    }
}

pub fn default_model(company: Company) -> &'static str {
    match company {
        Company::Anthropic => CLAUDE_MODELS[0],
        Company::OpenAI => CODEX_MODELS[0].0,
        Company::Google => ANTIGRAVITY_MODELS[0].0,
    }
}

pub const CLAUDE_MODELS: &[&str] = &["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"];
pub const CLAUDE_PERMISSION_MODES: &[&str] = &[
    "acceptEdits",
    "auto",
    "bypassPermissions",
    "default",
    "dontAsk",
    "plan",
];
pub const CODEX_PERMISSION_MODES: &[&str] = &[
    "untrusted",
    "on-request",
    "never",
    "read-only",
    "workspace-write",
    "danger-full-access",
    "plan",
];
pub const AGY_PERMISSION_MODES: &[&str] = &["default", "accept-edits", "auto", "plan"];
pub const fn permission_modes(company: Company) -> &'static [&'static str] {
    match company {
        Company::Anthropic => CLAUDE_PERMISSION_MODES,
        Company::OpenAI => CODEX_PERMISSION_MODES,
        Company::Google => AGY_PERMISSION_MODES,
    }
}

pub const CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
pub const ANTIGRAVITY_DEFAULT_CONTEXT: u32 = 1_000_000;

const ANTIGRAVITY_EFFORTS: &[&str] = &["low", "medium", "high"];
const ANTIGRAVITY_EXTENDED_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];

// Supported efforts from the model list, with a fallback context limit.
const ANTIGRAVITY_MODELS: &[(&str, u32, &[&str])] = &[
    (
        "gemini-4-neon",
        ANTIGRAVITY_DEFAULT_CONTEXT,
        ANTIGRAVITY_EXTENDED_EFFORTS,
    ),
    (
        "gemini-4-carbon",
        ANTIGRAVITY_DEFAULT_CONTEXT,
        ANTIGRAVITY_EFFORTS,
    ),
    (
        "gemini-4-hydrogen",
        ANTIGRAVITY_DEFAULT_CONTEXT,
        ANTIGRAVITY_EXTENDED_EFFORTS,
    ),
    (
        "gemini-pro-orchestrator-neon",
        ANTIGRAVITY_DEFAULT_CONTEXT,
        &[],
    ),
    ("gemini-pro-orchestrator", ANTIGRAVITY_DEFAULT_CONTEXT, &[]),
    (
        "gemini-pro-orchestrator-argon",
        ANTIGRAVITY_DEFAULT_CONTEXT,
        &[],
    ),
    (
        "claude-opus-5-5",
        ANTIGRAVITY_DEFAULT_CONTEXT,
        ANTIGRAVITY_EFFORTS,
    ),
    (
        "claude-sonnet-5-5",
        ANTIGRAVITY_DEFAULT_CONTEXT,
        ANTIGRAVITY_EFFORTS,
    ),
];

pub(crate) fn antigravity_context(model: &str) -> u64 {
    u64::from(
        ANTIGRAVITY_MODELS
            .iter()
            .find(|(name, _, _)| *name == model)
            .map_or(ANTIGRAVITY_DEFAULT_CONTEXT, |&(_, context, _)| context),
    )
}

const CODEX_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max", "ultra"];
const CODEX_ASTRA_6_3_EFFORTS: &[&str] = &[
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "ultra",
    "persistent",
];

/// Codex models with their maximum context in tokens and supported efforts.
pub const CODEX_MODELS: &[(&str, u32, &[&str])] = &[
    ("gpt-6.3-astra", 258_400, CODEX_ASTRA_6_3_EFFORTS),
    ("gpt-6.2-sol", 475_000, CODEX_EFFORTS),
    ("gpt-6.2-astra", 272_000, CODEX_EFFORTS),
    ("gpt-6-sol", 258_400, CODEX_EFFORTS),
];

pub fn efforts(company: Company, model: &str) -> Vec<&'static str> {
    let choices = match company {
        Company::Anthropic => CLAUDE_EFFORTS,
        Company::OpenAI => CODEX_MODELS
            .iter()
            .find(|(name, _, _)| *name == model)
            .map_or(&[][..], |&(_, _, choices)| choices),
        Company::Google => ANTIGRAVITY_MODELS
            .iter()
            .find(|(name, _, _)| *name == model)
            .map_or(&[][..], |&(_, _, choices)| choices),
    };

    choices.to_vec()
}

/// Command name, argument syntax, and description.
pub const COMMANDS: &[(&str, &str, &str)] = &[
    ("/compact", "[@이름...]", "대화 압축. 대상을 안 쓰면 전원"),
    ("/compact", "--summary [@이름...]", "앱 방식으로 강제 압축"),
    ("/attach", "@이름", "하네스의 대화형 세션 열기"),
    (
        "/resume",
        "[claude|codex|agy|@이름]",
        "방 목록 또는 기존 세션 열기",
    ),
    (
        "/clear",
        "[@이름...]",
        "세션을 새로 시작하고 화면을 비운다. 채팅 기록은 남긴다",
    ),
    ("/model", "@이름 <모델>", "모델 변경"),
    ("/perm", "@이름 [모드]", "하네스 권한 모드"),
    ("/effort", "@이름 <단계>", "effort 변경"),
    ("/mode", "auto|confirm", "AI끼리 전달 모드"),
    ("/limit", "<n>|off", "전달 횟수 제한"),
    ("/concise", "[@이름] on|off", "답변 간결화 지시 켜고 끄기"),
    ("/send", "<번호들> @이름... [코멘트]", "메시지 넘기기"),
    ("/add", "", "참여자 추가"),
    ("/kick", "<이름>", "참여자 제거"),
    ("/who", "", "참여자 목록 보기"),
    ("/rename", "<이름> <새이름>", "참여자 이름 변경"),
    ("/name", "<새 방 이름>", "채팅방 이름 변경"),
    ("/copy", "<번호들>", "메시지 원문을 클립보드로 복사"),
    (
        "/export",
        "[--tools] [파일 경로]",
        "대화를 마크다운 파일로 저장",
    ),
    ("/style", "box|plain", "메시지 블록 모양 변경"),
    ("/tools", "off|on|all", "도구와 하네스 출력 표시 수준"),
    ("/theme", "[list|auto|<이름>]", "화면 테마 선택"),
];

const ROOM_DESCRIPTION: &str = "여기는 사용자와 여러 AI가 있는 채팅방입니다.";
const PARTICIPANT_HEADING: &str = "현재 참여자 목록";
const NO_PARTICIPANTS: &str = "참여자 없음";
const PARTICIPANT_CHANGES: &str = "참여자가 바뀌면 다음 메시지에 알립니다.";
const TAG_GUIDANCE: &str = "다른 AI에게 말할 때만 @이름을 쓰세요.";
const RESPONSE_GUIDANCE: &str =
    "중요한 것만 압축해서 짧게 답하세요. 사용자가 메시지에 \"자세히\"라고 하면 길게 답해도 됩니다.";

pub const SUMMARY_REQUEST: &str = concat!(
    "이 대화를 새 세션에서 이어갈 수 있도록 결정사항, 수치, 번복된 내용(이전 값 포함), ",
    "보류 사항, 이유를 핵심만 요약하라. 사용자가 정한 것과 AI가 제안한 것을 구분해 적어라.",
);

pub fn guidance(participants: &[&str]) -> String {
    guidance_for(participants, true)
}

pub fn guidance_for(participants: &[&str], concise: bool) -> String {
    let participant_list = if participants.is_empty() {
        NO_PARTICIPANTS.to_owned()
    } else {
        participants.join(", ")
    };

    [
        ROOM_DESCRIPTION,
        PARTICIPANT_HEADING,
        &participant_list,
        PARTICIPANT_CHANGES,
        TAG_GUIDANCE,
        "메시지 앞의 [수신: …]은 같은 사용자 메시지를 함께 받은 AI 목록입니다.",
    ]
    .into_iter()
    .chain(concise.then_some(RESPONSE_GUIDANCE))
    .collect::<Vec<_>>()
    .join("\n")
}

pub fn short_model(model: &str) -> String {
    let model = model.strip_prefix("claude-").unwrap_or(model);

    if let Some((prefix, minor)) = model.rsplit_once('-')
        && let Some((name, major)) = prefix.rsplit_once('-')
        && !major.is_empty()
        && !minor.is_empty()
        && major.bytes().all(|digit| digit.is_ascii_digit())
        && minor.bytes().all(|digit| digit.is_ascii_digit())
    {
        return format!("{name}-{major}.{minor}");
    }

    model.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_model_formats_version_suffixes() {
        assert_eq!(short_model("claude-opus-5-5"), "opus-5.5");
        assert_eq!(short_model("gpt-6.2-sol"), "gpt-6.2-sol");
        assert_eq!(short_model("gemini-4-neon-high"), "gemini-4-neon-high");
    }

    #[test]
    fn commands_include_every_documented_form() {
        let expected = [
            ("/compact", "[@이름...]"),
            ("/compact", "--summary [@이름...]"),
            ("/attach", "@이름"),
            ("/resume", "[claude|codex|agy|@이름]"),
            ("/clear", "[@이름...]"),
            ("/model", "@이름 <모델>"),
            ("/perm", "@이름 [모드]"),
            ("/effort", "@이름 <단계>"),
            ("/mode", "auto|confirm"),
            ("/limit", "<n>|off"),
            ("/concise", "[@이름] on|off"),
            ("/send", "<번호들> @이름... [코멘트]"),
            ("/add", ""),
            ("/kick", "<이름>"),
            ("/who", ""),
            ("/rename", "<이름> <새이름>"),
            ("/name", "<새 방 이름>"),
            ("/copy", "<번호들>"),
            ("/export", "[--tools] [파일 경로]"),
            ("/style", "box|plain"),
            ("/tools", "off|on|all"),
            ("/theme", "[list|auto|<이름>]"),
        ];

        let actual: Vec<_> = COMMANDS
            .iter()
            .map(|&(name, args, _)| (name, args))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn guidance_explains_recipients_prefix() {
        assert!(
            guidance(&["claude", "gpt"]).lines().any(|line| line
                == "메시지 앞의 [수신: …]은 같은 사용자 메시지를 함께 받은 AI 목록입니다.")
        );
    }

    #[test]
    fn guidance_drops_repeat_question_sentence() {
        let prompt = guidance(&["claude", "gpt"]);
        assert!(
            !prompt
                .contains("그 AI들도 같은 질문에 답하므로 그 AI에게 같은 질문을 다시 묻지 마세요.")
        );
        assert!(
            prompt.lines().any(|line| line
                == "메시지 앞의 [수신: …]은 같은 사용자 메시지를 함께 받은 AI 목록입니다.")
        );
    }

    #[test]
    fn guidance_for_omits_response_guidance_when_off() {
        let names = ["claude", "gpt"];
        let off = guidance_for(&names, false);
        assert!(!off.contains(RESPONSE_GUIDANCE));
        assert_eq!(guidance(&names), format!("{off}\n{RESPONSE_GUIDANCE}"));
    }

    #[test]
    fn guidance_lists_participant_names() {
        let prompt = guidance(&["claude", "gpt-2"]);
        assert!(prompt.contains("claude, gpt-2"));
    }
}
