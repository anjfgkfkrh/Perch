use crate::config::COMMANDS;
use crate::room::{MessageKind, MessageRef, Room};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Command {
        name: String,
        args: Vec<String>,
        rest: String,
    },
    UnknownCommand(String),
    Passthrough {
        tags: Vec<String>,
        text: String,
        raw: bool,
    },
    Message {
        tags: Vec<String>,
        text: String,
    },
    Empty,
}

pub fn parse_input(line: &str) -> Input {
    let start = line.trim_start();
    if let Some(command) = start.strip_prefix("//") {
        return harness_input(Vec::new(), command);
    }
    if start.starts_with('/') {
        let name_end = start.find(char::is_whitespace).unwrap_or(start.len());
        let (name, rest) = start.split_at(name_end);
        if !COMMANDS.iter().any(|&(command, _, _)| command == name) {
            return Input::UnknownCommand(name.to_owned());
        }

        let rest = rest.trim_start();
        return Input::Command {
            name: name.to_owned(),
            args: rest.split_whitespace().map(str::to_owned).collect(),
            rest: rest.to_owned(),
        };
    }

    let mut tags = Vec::new();
    let mut remaining = start;
    while let Some(token) = remaining.split_whitespace().next() {
        let Some(name) = tag_name(token) else {
            break;
        };
        tags.push(name.to_owned());
        remaining = remaining[token.len()..].trim_start();
    }

    if remaining.is_empty() {
        return Input::Empty;
    }
    if !tags.is_empty() {
        if let Some(command) = remaining.strip_prefix("//") {
            return harness_input(tags, command);
        }
        if remaining.starts_with('/') {
            return Input::Passthrough {
                tags,
                text: remaining.to_owned(),
                raw: false,
            };
        }
    }
    let text = if tags.is_empty() { line } else { remaining };
    Input::Message {
        tags,
        text: text.to_owned(),
    }
}

fn harness_input(tags: Vec<String>, command: &str) -> Input {
    if command.is_empty() || command.starts_with(char::is_whitespace) {
        Input::Empty
    } else {
        Input::Passthrough {
            tags,
            text: format!("/{command}"),
            raw: true,
        }
    }
}

fn tag_name(token: &str) -> Option<&str> {
    token.strip_prefix('@').filter(|name| !name.is_empty())
}

pub(crate) fn message_range(token: &str) -> Result<(MessageRef, MessageRef), String> {
    let (first, last) = token.split_once('~').unwrap_or((token, token));
    let parse = |part: &str| {
        let user = part.strip_prefix(['U', 'u']);
        let digits = user.unwrap_or(part);
        let number = digits
            .parse::<u32>()
            .ok()
            .filter(|_| digits.bytes().all(|byte| byte.is_ascii_digit()))
            .ok_or_else(|| format!("잘못된 메시지 번호: {token}"))?;
        Ok::<_, String>(if user.is_some() {
            MessageRef::User(number)
        } else {
            MessageRef::Ai(number)
        })
    };
    let first = parse(first)?;
    let last = parse(last)?;
    if first.with_number(last.number()) != last {
        return Err(format!("서로 다른 메시지 번호 종류: {token}"));
    }
    if first > last {
        return Err(format!("거꾸로 된 메시지 번호 범위: {token}"));
    }
    Ok((first, last))
}

pub fn parse_numbers(tokens: &[impl AsRef<str>]) -> Result<Vec<MessageRef>, String> {
    let mut ranges = tokens
        .iter()
        .map(|token| message_range(token.as_ref()))
        .collect::<Result<Vec<_>, _>>()?;
    ranges.sort_unstable();

    let mut numbers = Vec::<MessageRef>::new();
    for (first, last) in ranges {
        let start = match numbers.last().copied() {
            Some(previous) if previous.with_number(last.number()) == last && previous >= last => {
                continue;
            }
            Some(previous) if previous >= first => previous.number() + 1,
            _ => first.number(),
        };
        numbers.extend((start..=last.number()).map(|no| first.with_number(no)));
    }
    Ok(numbers)
}

pub type SendArgs = (Vec<MessageRef>, Vec<String>, String);

pub fn split_send_args(args: &[impl AsRef<str>]) -> Result<SendArgs, String> {
    let number_count = args
        .iter()
        .take_while(|token| is_number_token(token.as_ref()))
        .count();
    let (number_tokens, rest) = args.split_at(number_count);
    let mut remaining = rest.iter().map(AsRef::as_ref).peekable();
    let mut tags = Vec::new();
    while let Some(name) = remaining.peek().and_then(|token| tag_name(token)) {
        tags.push(name.to_owned());
        remaining.next();
    }
    let comment: Vec<_> = remaining.collect();
    Ok((parse_numbers(number_tokens)?, tags, comment.join(" ")))
}

pub(crate) fn is_number_token(token: &str) -> bool {
    let first = token.split('~').next().unwrap_or_default();
    let digits = first.strip_prefix(['U', 'u']).unwrap_or(first);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn find_tags(body: &str, room: &Room, self_id: u32) -> Vec<u32> {
    let mut targets = Vec::new();
    for (offset, _) in body.match_indices('@') {
        let tail = &body[offset + 1..];
        let participant = room
            .participants
            .iter()
            .filter(|participant| {
                tail.strip_prefix(&participant.name).is_some_and(|rest| {
                    !rest
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
                })
            })
            .max_by_key(|participant| participant.name.len());
        if let Some(participant) = participant
            && participant.id != self_id
            && !targets.contains(&participant.id)
        {
            targets.push(participant.id);
        }
    }
    targets
}

pub fn send_bundle(room: &Room, numbers: &[MessageRef], comment: &str) -> String {
    let references: std::collections::HashSet<_> = numbers.iter().copied().collect();
    let mut blocks = Vec::new();
    for message in &room.messages {
        let Some(no) = message.reference().filter(|no| references.contains(no)) else {
            continue;
        };
        let author = match message.kind {
            MessageKind::User { .. } => "사용자",
            MessageKind::Ai { from, .. } => room.name_of(from).unwrap_or("?"),
            MessageKind::System => continue,
        };
        blocks.push(format!("[#{no} {author}]\n{}", message.body));
    }

    if !comment.trim().is_empty() {
        blocks.push(format!("[사용자 코멘트]\n{comment}"));
    }
    blocks.join("\n\n")
}

pub fn copy_text(room: &Room, numbers: &[MessageRef]) -> String {
    match numbers {
        [no] => room
            .message_by_no(*no)
            .map(|message| message.body.clone())
            .unwrap_or_default(),
        _ => send_bundle(room, numbers, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::Company,
        room::MessageRef::{Ai, User},
    };

    #[test]
    fn parses_leading_tags_and_preserves_message_text() {
        assert_eq!(
            parse_input("  @claude\t@gpt 질문  @gemini\n다음 줄  "),
            Input::Message {
                tags: vec!["claude".to_owned(), "gpt".to_owned()],
                text: "질문  @gemini\n다음 줄  ".to_owned(),
            }
        );
        assert_eq!(parse_input("@claude  "), Input::Empty);
        assert_eq!(
            parse_input("  질문 @gpt  "),
            Input::Message {
                tags: vec![],
                text: "  질문 @gpt  ".to_owned(),
            }
        );
    }

    #[test]
    fn parses_known_commands_and_keeps_raw_arguments() {
        assert_eq!(
            parse_input("/compact --summary  @claude "),
            Input::Command {
                name: "/compact".to_owned(),
                args: vec!["--summary".to_owned(), "@claude".to_owned()],
                rest: "--summary  @claude ".to_owned(),
            }
        );
        assert_eq!(
            parse_input("/unknown arg"),
            Input::UnknownCommand("/unknown".to_owned())
        );
    }

    #[test]
    fn parses_sorted_unique_numbers_and_rejects_invalid_ranges() {
        assert_eq!(
            parse_numbers(&["1", "5~7", "6", "4~5"]).unwrap(),
            [Ai(1), Ai(4), Ai(5), Ai(6), Ai(7)]
        );
        for invalid in ["5~3", "4~", "1~2~3", "4294967296", "word"] {
            assert!(parse_numbers(&[invalid]).is_err());
        }
    }

    #[test]
    fn splits_numbers_tags_and_comment_in_order() {
        assert_eq!(
            split_send_args(&["1", "5~7", "@claude", "@gemini", "검증", "부탁해"]).unwrap(),
            (
                vec![Ai(1), Ai(5), Ai(6), Ai(7)],
                vec!["claude".to_owned(), "gemini".to_owned()],
                "검증 부탁해".to_owned(),
            )
        );
    }

    #[test]
    fn comment_keeps_numbers_tildes_and_mentions_as_text() {
        assert_eq!(
            split_send_args(&["3", "@gpt", "2", "가지만", "~10", "@claude와", "비교"]).unwrap(),
            (
                vec![Ai(3)],
                vec!["gpt".to_owned()],
                "2 가지만 ~10 @claude와 비교".to_owned(),
            )
        );
        // 대상보다 코멘트가 앞이면 대상이 비어 호출자가 거절한다.
        assert_eq!(
            split_send_args(&["1", "코멘트", "@claude"]).unwrap(),
            (vec![Ai(1)], Vec::new(), "코멘트 @claude".to_owned())
        );
    }

    #[test]
    fn finds_registered_tags_in_order_excluding_self() {
        let mut room = Room::new("방");
        let claude = room.add_participant(Company::Anthropic, "opus", "high").id;
        let second = room.add_participant(Company::Anthropic, "opus", "high").id;
        let gpt = room.add_participant(Company::OpenAI, "gpt-6", "medium").id;
        assert_eq!(
            find_tags(
                "중간(@claude-2), @claude; @gpt. @claude-2 @claude_3 @missing",
                &room,
                claude,
            ),
            [second, gpt]
        );
        assert!(find_tags("@claude-2more @claude_", &room, gpt).is_empty());
    }

    #[test]
    fn bundles_current_names_and_copies_single_raw_body() {
        let mut room = Room::new("방");
        let gpt = room.add_participant(Company::OpenAI, "gpt-6", "medium").id;
        room.push_user("이 설계의 단점은?", vec![gpt], false);
        room.push_system("알림");
        room.push_ai(gpt, "단점은 세 가지입니다 ...", vec![]);

        assert_eq!(
            send_bundle(&room, &[Ai(1), Ai(99), User(1)], "검증해줘"),
            "[#U1 사용자]\n이 설계의 단점은?\n\n[#1 gpt]\n단점은 세 가지입니다 ...\n\n[사용자 코멘트]\n검증해줘"
        );
        room.rename("gpt", "검토자").unwrap();
        assert_eq!(copy_text(&room, &[Ai(1)]), "단점은 세 가지입니다 ...");
        assert_eq!(
            copy_text(&room, &[User(1), Ai(1)]),
            "[#U1 사용자]\n이 설계의 단점은?\n\n[#1 검토자]\n단점은 세 가지입니다 ..."
        );
        assert_eq!(
            send_bundle(&room, &[Ai(1)], ""),
            "[#1 검토자]\n단점은 세 가지입니다 ..."
        );
    }
}
