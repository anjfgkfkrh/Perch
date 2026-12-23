use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use crate::{
    render::user_recipients,
    room::{MessageKind, Room, ToolKind},
};

pub(crate) fn markdown(room: &Room, include_tools: bool) -> Option<(String, usize)> {
    let mut mentioned = BTreeSet::new();
    let mut count = 0;
    for message in &room.messages {
        match &message.kind {
            MessageKind::User { targets, .. } => mentioned.extend(targets.iter().copied()),
            MessageKind::Ai {
                from, forward_to, ..
            } => {
                mentioned.insert(*from);
                mentioned.extend(forward_to.iter().copied());
            }
            MessageKind::System => continue,
        }
        count += 1;
    }
    if count == 0 {
        return None;
    }

    let mut participants = room
        .participants
        .iter()
        .map(|ai| (ai, ""))
        .chain(
            room.removed
                .iter()
                .filter(|ai| mentioned.contains(&ai.id))
                .map(|ai| (ai, " (나감)")),
        )
        .collect::<Vec<_>>();
    participants.sort_unstable_by_key(|(ai, _)| ai.id);
    let mut blocks = vec![format!("# {}", room.name), "참여자:".into()];
    if !participants.is_empty() {
        blocks.push(
            participants
                .into_iter()
                .map(|(ai, status)| {
                    format!("- {} · {:?} · {}{status}", ai.name, ai.company, ai.model)
                })
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }

    for message in &room.messages {
        match &message.kind {
            MessageKind::User {
                no,
                targets,
                tagged,
            } => {
                let recipients = user_recipients(room, targets, *tagged);
                blocks.push(format!("## #U{no} 사용자{recipients}"));
            }
            MessageKind::Ai { no, from, .. } => {
                let author = room.name_of(*from).unwrap_or("?");
                blocks.push(format!("## #{no} {author}"));
            }
            MessageKind::System => {}
        }
        for attachment in &message.attachments {
            blocks.push(format!("첨부: {}", attachment.display()));
        }
        if include_tools {
            for line in &message.tools {
                let text = match line.kind {
                    ToolKind::Tool => match &line.result {
                        Some(result) => format!("도구: {} — {result}", line.text),
                        None => format!("도구: {}", line.text),
                    },
                    ToolKind::Commentary => format!("중간 설명: {}", line.text),
                    ToolKind::Status | ToolKind::Thinking => continue,
                };
                blocks.push(quote(&text));
            }
        }
        if !message.body.is_empty() {
            blocks.push(match message.kind {
                MessageKind::System => quote(&message.body),
                _ => message.body.clone(),
            });
        }
    }
    let mut content = blocks.join("\n\n");
    content.push('\n');
    Some((content, count))
}

fn quote(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            if line.is_empty() {
                ">".into()
            } else {
                format!("> {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn write(
    workdir: &Path,
    room_name: &str,
    requested_path: Option<&str>,
    content: &str,
) -> Result<PathBuf, String> {
    let mut suffix = 1;
    loop {
        let name = match requested_path {
            Some(path) if path.ends_with(".md") => path.to_owned(),
            Some(path) => format!("{path}.md"),
            None if suffix == 1 => format!("{room_name}.md"),
            None => format!("{room_name}-{suffix}.md"),
        };
        let path = workdir.join(name);
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                if requested_path.is_none() {
                    suffix += 1;
                    continue;
                }
                return Err(format!("이미 있는 파일: {}", path.display()));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let parent = path.parent().unwrap_or(workdir);
                return Err(format!("폴더가 없습니다: {}", parent.display()));
            }
            Err(error) => return Err(format!("내보내기 실패: {}: {error}", path.display())),
        };
        if let Err(error) = file.write_all(content.as_bytes()) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(format!("내보내기 실패: {}: {error}", path.display()));
        }
        return Ok(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Company, room::ToolLine};

    fn sample() -> Room {
        let mut room = Room::new("설계 토론");
        let claude = room
            .add_participant(Company::Anthropic, "claude-opus-5-5", "")
            .id;
        let gpt = room.add_participant(Company::OpenAI, "gpt-6.2-sol", "").id;
        room.push_user("[image #1] 이 설계의 단점은?", vec![claude, gpt], false);
        room.messages[0].attachments.push("/home/me/a.png".into());
        let answer = room.push_ai(claude, "단점은 **세 가지**입니다.", vec![gpt]);
        room.attach_tools(
            answer,
            vec![
                ToolLine {
                    kind: ToolKind::Tool,
                    text: "$ cargo test".into(),
                    result: Some("12줄".into()),
                },
                ToolLine {
                    kind: ToolKind::Commentary,
                    text: "먼저 테스트를 봤습니다.\n이어서 설계를 봅니다.".into(),
                    result: None,
                },
            ],
        );
        room.push_system("claude → @gpt 전달함");
        room.push_system("줄 하나\n줄 둘");
        room.push_user("고마워", vec![claude], true);
        room.kick("gpt").unwrap();
        room
    }

    #[test]
    fn markdown_matches_sample() {
        let (content, count) = markdown(&sample(), true).unwrap();
        assert_eq!(count, 3);
        assert_eq!(
            content,
            "# 설계 토론\n\n참여자:\n\n\
- claude · Anthropic · claude-opus-5-5\n\
- gpt · OpenAI · gpt-6.2-sol (나감)\n\n\
## #U1 사용자 → 전원 (claude, gpt)\n\n첨부: /home/me/a.png\n\n[image #1] 이 설계의 단점은?\n\n\
## #1 claude\n\n> 도구: $ cargo test — 12줄\n\n\
> 중간 설명: 먼저 테스트를 봤습니다.\n> 이어서 설계를 봅니다.\n\n단점은 **세 가지**입니다.\n\n\
> claude → @gpt 전달함\n\n> 줄 하나\n> 줄 둘\n\n## #U2 사용자 → @claude\n\n고마워\n"
        );
    }

    #[test]
    fn tools_are_left_out_by_default() {
        let (content, _) = markdown(&sample(), false).unwrap();
        assert!(content.contains("## #1 claude\n\n단점은 **세 가지**입니다."));
        assert!(!content.contains("도구:"));
        assert!(!content.contains("중간 설명:"));
    }

    #[test]
    fn status_and_thinking_are_never_written() {
        let mut room = sample();
        room.messages[1].tools.extend([
            ToolLine {
                kind: ToolKind::Thinking,
                text: "생각 줄".into(),
                result: None,
            },
            ToolLine {
                kind: ToolKind::Status,
                text: "상태 줄".into(),
                result: None,
            },
            ToolLine {
                kind: ToolKind::Tool,
                text: "결과 없는 도구".into(),
                result: None,
            },
        ]);
        let (content, _) = markdown(&room, true).unwrap();
        assert!(!content.contains("생각 줄"));
        assert!(!content.contains("상태 줄"));
        assert!(content.contains("> 도구: 결과 없는 도구\n\n"));
    }

    #[test]
    fn removed_participant_is_listed_by_id() {
        let mut room = Room::new("방");
        let old = room.add_participant(Company::Anthropic, "old-model", "").id;
        room.push_ai(old, "이전 답", vec![]);
        room.kick("claude").unwrap();
        room.add_participant(Company::OpenAI, "unused", "");
        room.kick("gpt").unwrap();
        let new = room.add_participant(Company::Anthropic, "new-model", "").id;
        room.push_ai(new, "새 답", vec![]);
        let (content, _) = markdown(&room, false).unwrap();
        assert!(content.contains(
            "- claude · Anthropic · old-model (나감)\n- claude · Anthropic · new-model\n\n"
        ));
        assert!(!content.contains("unused"));
    }

    #[test]
    fn body_is_verbatim() {
        let mut room = Room::new("방");
        let body = "  앞  \n\n\x60\x60\x60rust\nlet x = 1;\n\x60\x60\x60\n# 제목\n뒤  \n";
        room.push_user(body, vec![], false);
        room.push_system("첫 줄\n\n끝 줄");
        room.push_user("", vec![], false);
        room.push_user("  ", vec![], false);
        let (content, _) = markdown(&room, false).unwrap();
        assert!(content.ends_with(&format!(
            "## #U1 사용자\n\n{body}\n\n> 첫 줄\n>\n> 끝 줄\n\n## #U2 사용자\n\n## #U3 사용자\n\n  \n"
        )));
    }
}
