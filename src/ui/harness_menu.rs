use std::collections::{BTreeMap, HashSet};

use crate::{cli::HarnessCommand, room::Participant};

use super::palette::{Candidate, token_range};

pub(super) fn candidates(
    input: &str,
    cursor: usize,
    participants: &[Participant],
    lists: &BTreeMap<u32, Vec<HarnessCommand>>,
) -> Option<(Vec<Candidate>, bool)> {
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
    for participant in participants {
        if !tags.is_empty() && !tags.contains(&participant.name.as_str()) {
            continue;
        }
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
    Some((choices, available))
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
        let (options, available) =
            candidates(input, input.len(), &room.participants, &lists).unwrap();
        assert!(available);
        assert_eq!(
            options
                .iter()
                .map(|choice| choice.insert.as_str())
                .collect::<Vec<_>>(),
            ["/compact", "/claude-only"]
        );
        assert_eq!(options[0].help, "compact 설명");
    }

    #[test]
    fn double_slash_candidates() {
        let (room, lists) = setup();
        let (options, available) = candidates("//", 2, &room.participants, &lists).unwrap();
        assert!(available);
        assert_eq!(
            options
                .iter()
                .map(|choice| choice.insert.as_str())
                .collect::<Vec<_>>(),
            ["//compact", "//claude-only", "//gpt-only"]
        );
    }
}
