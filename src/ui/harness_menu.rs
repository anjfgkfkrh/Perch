use std::collections::{BTreeMap, HashSet};

use crate::{
    cli::{self, HarnessCommand},
    room::Participant,
};

use super::palette::{Candidate, token_range};

pub(super) struct HarnessMenu {
    pub(super) choices: Vec<Candidate>,
    pub(super) notice: Option<String>,
}

pub(super) fn candidates(
    input: &str,
    cursor: usize,
    participants: &[Participant],
    lists: &BTreeMap<u32, Vec<HarnessCommand>>,
) -> Option<HarnessMenu> {
    let start = token_range(input, cursor).start;
    let prefix = &input[start..cursor];
    let tags: Vec<_> = input[..start]
        .split_whitespace()
        .map(|word| word.strip_prefix('@').filter(|name| !name.is_empty()))
        .collect::<Option<_>>()?;
    let marker = if prefix.starts_with("//") {
        "//"
    } else if !tags.is_empty() && prefix.starts_with('/') {
        "/"
    } else {
        return None;
    };
    let mut seen = HashSet::new();
    let mut available = false;
    let mut choices = Vec::new();
    let mut matched_participants = Vec::new();
    for participant in participants {
        if !tags.is_empty() && !tags.contains(&participant.name.as_str()) {
            continue;
        }
        matched_participants.push(participant);
        if let Some(commands) = lists.get(&participant.id) {
            for command in commands {
                available = true;
                let name = command.name.trim_start_matches('/');
                let insert = format!("{marker}{name}");
                if insert.starts_with(prefix) && seen.insert(name) {
                    choices.push(Candidate {
                        label: insert.clone(),
                        insert,
                        help: command.description.clone(),
                    });
                }
            }
        }
    }
    let typed = prefix.trim_start_matches('/');
    let notice = if choices.is_empty() {
        if marker == "/" && !typed.is_empty() {
            if matched_participants
                .iter()
                .any(|p| cli::is_tui_only(p.company, typed))
            {
                Some("TUI 전용 명령 · /attach로 원본 화면에서 사용하세요".into())
            } else if available {
                Some("지원하지 않는 명령 · 원문 전송: //".into())
            } else {
                Some("명령 목록 불러오는 중… (원문 전송: //)".into())
            }
        } else if !available {
            Some("명령 목록은 첫 답 뒤에 보입니다".into())
        } else {
            None
        }
    } else {
        None
    };
    Some(HarnessMenu { choices, notice })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Company, room::Room};

    fn setup() -> (Room, BTreeMap<u32, Vec<HarnessCommand>>) {
        let mut room = Room::new("방");
        let claude = room.add_participant(Company::Anthropic, "opus", "high").id;
        let gpt = room.add_participant(Company::OpenAI, "gpt-6", "medium").id;
        let command = |name: &str| HarnessCommand {
            name: name.into(),
            description: format!("{name} 설명"),
        };
        let lists = [
            (claude, vec![command("compact"), command("claude-only")]),
            (gpt, vec![command("/compact"), command("gpt-only")]),
        ]
        .into();
        (room, lists)
    }

    #[test]
    fn harness_command_candidates_for_tag() {
        let (room, lists) = setup();
        let input = "@claude /";
        let menu = candidates(input, input.len(), &room.participants, &lists).unwrap();
        assert_eq!(menu.notice, None);
        assert_eq!(
            menu.choices
                .iter()
                .map(|choice| choice.insert.as_str())
                .collect::<Vec<_>>(),
            ["/compact", "/claude-only"]
        );
        assert_eq!(menu.choices[0].help, "compact 설명");
    }

    #[test]
    fn double_slash_candidates() {
        let (room, lists) = setup();
        let menu = candidates("//", 2, &room.participants, &lists).unwrap();
        assert_eq!(menu.notice, None);
        assert_eq!(
            menu.choices
                .iter()
                .map(|choice| choice.insert.as_str())
                .collect::<Vec<_>>(),
            ["//compact", "//claude-only", "//gpt-only"]
        );
    }

    #[test]
    fn unsupported_and_tui_only_commands_show_live_hints() {
        let (room, lists) = setup();
        let input = "@claude /unknown";
        let menu = candidates(input, input.len(), &room.participants, &lists).unwrap();
        assert!(menu.choices.is_empty());
        assert_eq!(
            menu.notice.as_deref(),
            Some("지원하지 않는 명령 · 원문 전송: //")
        );

        let tui = "@gpt /status";
        let menu = candidates(tui, tui.len(), &room.participants, &lists).unwrap();
        assert!(menu.choices.is_empty());
        assert_eq!(
            menu.notice.as_deref(),
            Some("TUI 전용 명령 · /attach로 원본 화면에서 사용하세요")
        );
    }
}
