use crate::{
    config::{self, Company},
    parse::{SendArgs, is_number_token, message_range, parse_numbers, split_send_args},
    room::{MessageRef, Mode, Room},
};

pub(crate) enum Command<'a> {
    Add(Company, &'a str, &'a str),
    Kick(&'a str),
    Rename(&'a str, &'a str),
    RenameRoom(&'a str),
    Who,
    Mode(Mode),
    Limit(Option<u32>),
    ConciseStatus,
    Concise(&'a str, bool),
    ConciseRoom(bool),
    Clear(Vec<u32>),
    Attach(u32),
    RoomList,
    Resume {
        company: Company,
        target: Option<u32>,
    },
    Compact {
        targets: Vec<u32>,
        summary: bool,
    },
    Setting {
        target: u32,
        setting: Setting,
    },
    Permission {
        target: u32,
        mode: Option<String>,
    },
    Send {
        targets: Vec<u32>,
        numbers: Vec<MessageRef>,
        comment: String,
    },
    Copy(Vec<MessageRef>),
    Export {
        include_tools: bool,
        path: Option<String>,
    },
    Ignore,
}

#[derive(Clone)]
pub(crate) enum Setting {
    Model(String),
    Effort(String),
}

pub(crate) fn parse<'a>(
    name: &str,
    args: &'a [String],
    room: &Room,
) -> Result<Command<'a>, String> {
    let invalid = || usage(name);
    Ok(match (name, args) {
        ("/add", []) | ("/style" | "/tools" | "/theme", _) => Command::Ignore,
        ("/add", [company, model, effort]) => {
            let company = match company.as_str() {
                "claude" | "anthropic" => Company::Anthropic,
                "codex" | "openai" => Company::OpenAI,
                "agy" | "google" => Company::Google,
                _ => return Err(invalid()),
            };
            let effort = normalize_effort(company, model, effort).ok_or_else(invalid)?;
            Command::Add(company, model, effort)
        }
        ("/kick", [name]) if room.find_by_name(name).is_some() => Command::Kick(name),
        ("/rename", [old, new])
            if room.find_by_name(old).is_some()
                && room.find_by_name(new).is_none()
                && !new.contains('@') =>
        {
            Command::Rename(old, new)
        }
        ("/name", [name]) => Command::RenameRoom(name),
        ("/who", []) => Command::Who,
        ("/mode", [mode]) => Command::Mode(match mode.as_str() {
            "auto" => Mode::Auto,
            "confirm" => Mode::Confirm,
            _ => return Err(invalid()),
        }),
        ("/limit", [limit]) => Command::Limit(match limit.as_str() {
            "off" => None,
            digits if digits.bytes().all(|byte| byte.is_ascii_digit()) => Some(
                digits
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(invalid)?,
            ),
            _ => return Err(invalid()),
        }),
        ("/concise", []) => Command::ConciseStatus,
        ("/concise", [value]) => Command::ConciseRoom(on_off(value).ok_or_else(invalid)?),
        ("/concise", [tag, value]) => {
            let name = tag
                .strip_prefix('@')
                .filter(|name| room.find_by_name(name).is_some())
                .ok_or_else(invalid)?;
            Command::Concise(name, on_off(value).ok_or_else(invalid)?)
        }
        ("/clear", _) => Command::Clear(tagged_targets(room, args).ok_or_else(invalid)?),
        ("/resume", []) => Command::RoomList,
        ("/resume", [input]) => {
            if let Some(tag) = input.strip_prefix('@') {
                let ai = room.find_by_name(tag).ok_or_else(invalid)?;
                Command::Resume {
                    company: ai.company,
                    target: Some(ai.id),
                }
            } else {
                let company = match input.as_str() {
                    "claude" => Company::Anthropic,
                    "codex" => Company::OpenAI,
                    "agy" => Company::Google,
                    _ => return Err(invalid()),
                };
                Command::Resume {
                    company,
                    target: None,
                }
            }
        }
        ("/attach", [tag]) => Command::Attach(
            tag.strip_prefix('@')
                .and_then(|name| room.find_by_name(name))
                .ok_or_else(invalid)?
                .id,
        ),
        ("/compact", _) => {
            let summary = args.first().is_some_and(|arg| arg == "--summary");
            let targets =
                tagged_targets(room, &args[usize::from(summary)..]).ok_or_else(invalid)?;
            Command::Compact { targets, summary }
        }
        ("/model" | "/effort", [tag, value]) => {
            let target = tag
                .strip_prefix('@')
                .and_then(|name| room.find_by_name(name))
                .ok_or_else(invalid)?
                .id;
            let setting = if name == "/model" {
                Setting::Model(value.clone())
            } else {
                Setting::Effort(value.clone())
            };
            Command::Setting { target, setting }
        }
        ("/perm", [tag] | [tag, _]) => {
            let ai = tag
                .strip_prefix('@')
                .and_then(|name| room.find_by_name(name))
                .ok_or_else(invalid)?;
            let modes = config::permission_modes(ai.company);
            let mode = args.get(1).cloned();
            if mode.as_deref().is_some_and(|mode| !modes.contains(&mode)) {
                return Err(format!("{} · 가능한 모드: {}", invalid(), modes.join(", ")));
            }
            Command::Permission {
                target: ai.id,
                mode,
            }
        }
        ("/send", _) => {
            let (numbers, tags, comment) = send_args(args, room).ok_or_else(invalid)?;
            let targets =
                resolve_targets(room, tags.iter().map(String::as_str)).ok_or_else(invalid)?;
            Command::Send {
                targets,
                numbers,
                comment,
            }
        }
        ("/copy", _) => {
            bounded_ranges(args.iter().map(String::as_str), room).ok_or_else(invalid)?;
            let numbers = parse_numbers(args).map_err(|_| invalid())?;
            if !numbers.iter().any(|&no| room.message_by_no(no).is_some()) {
                return Err(invalid());
            }
            Command::Copy(numbers)
        }
        ("/export", _) => {
            let include_tools = args.first().is_some_and(|arg| arg == "--tools");
            let rest = &args[usize::from(include_tools)..];
            let path = rest.join(" ");
            if rest.iter().any(|arg| arg.starts_with("--")) || path.ends_with('/') {
                return Err(invalid());
            }
            Command::Export {
                include_tools,
                path: (!rest.is_empty()).then_some(path),
            }
        }
        _ => return Err(invalid()),
    })
}

fn tagged_targets(room: &Room, tags: &[String]) -> Option<Vec<u32>> {
    if tags.is_empty() {
        return Some(room.participants.iter().map(|ai| ai.id).collect());
    }
    resolve_targets(
        room,
        tags.iter()
            .map(|tag| tag.strip_prefix('@'))
            .collect::<Option<Vec<_>>>()?,
    )
}

fn resolve_targets<'a>(room: &Room, names: impl IntoIterator<Item = &'a str>) -> Option<Vec<u32>> {
    let mut ids = Vec::new();
    for name in names {
        let ai = room.find_by_name(name)?;
        if !ids.contains(&ai.id) {
            ids.push(ai.id);
        }
    }
    Some(ids)
}

fn send_args(args: &[String], room: &Room) -> Option<SendArgs> {
    let leading_numbers = args
        .iter()
        .map(String::as_str)
        .take_while(|token| is_number_token(token));
    bounded_ranges(leading_numbers, room)?;
    let (mut numbers, tags, comment) = split_send_args(args).ok()?;
    numbers.retain(|&no| room.message_by_no(no).is_some());
    (!numbers.is_empty() && !tags.is_empty()).then_some((numbers, tags, comment))
}

fn bounded_ranges<'a>(tokens: impl IntoIterator<Item = &'a str>, room: &Room) -> Option<()> {
    for token in tokens {
        let (_, last) = message_range(token).ok()?;
        if token.contains('~') && last.number() > room.last_number(last) {
            return None;
        }
    }
    Some(())
}

pub(crate) fn number_label(numbers: &[MessageRef]) -> String {
    let mut parts = Vec::new();
    let mut rest = numbers;
    while let Some((&first, tail)) = rest.split_first() {
        let count = tail
            .iter()
            .enumerate()
            .take_while(|&(offset, &no)| {
                no.with_number(first.number()) == first
                    && u64::from(no.number()) == u64::from(first.number()) + offset as u64 + 1
            })
            .count();
        let last = tail[..count].last().copied().unwrap_or(first);
        parts.push(if first == last {
            format!("#{first}")
        } else {
            format!("#{first}~#{last}")
        });
        rest = &tail[count..];
    }
    parts.join(", ")
}

pub(crate) fn normalize_effort<'a>(
    company: Company,
    model: &str,
    effort: &'a str,
) -> Option<&'a str> {
    let choices = config::efforts(company, model);
    if company == Company::Google && choices.is_empty() && effort == "-" {
        Some("")
    } else {
        choices.contains(&effort).then_some(effort)
    }
}

fn on_off(value: &str) -> Option<bool> {
    match value {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

pub(crate) fn usage(name: &str) -> String {
    if name == "/add" {
        return "/add <회사> <모델> <effort>".into();
    }
    config::COMMANDS
        .iter()
        .filter(|&&(command, _, _)| command == name)
        .map(|&(command, syntax, _)| {
            if syntax.is_empty() {
                command.to_owned()
            } else {
                format!("{command} {syntax}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concise_parses_all_and_tagged_forms() {
        let mut room = Room::new("room");
        room.add_participant(Company::Anthropic, "opus", "");
        let parse_args =
            |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        assert!(matches!(
            parse("/concise", &[], &room),
            Ok(Command::ConciseStatus)
        ));
        assert!(matches!(
            parse("/concise", &parse_args(&["on"]), &room),
            Ok(Command::ConciseRoom(true))
        ));
        assert!(matches!(
            parse("/concise", &parse_args(&["off"]), &room),
            Ok(Command::ConciseRoom(false))
        ));
        assert!(matches!(
            parse("/concise", &parse_args(&["@claude", "on"]), &room),
            Ok(Command::Concise("claude", true))
        ));
        for args in [
            &["maybe"][..],
            &["@unknown", "off"],
            &["claude", "on"],
            &["@claude", "maybe"],
        ] {
            assert_eq!(
                parse("/concise", &parse_args(args), &room).err(),
                Some(usage("/concise"))
            );
        }
    }

    fn history() -> Room {
        let mut room = Room::new("방");
        let from = room.add_participant(Company::OpenAI, "gpt-6", "medium").id;
        room.push_user("첫 질문", vec![from], false);
        room.push_ai(from, "첫 답", vec![]);
        room.push_user("둘째 질문", vec![from], false);
        room.push_ai(from, "둘째 답", vec![]);
        room
    }

    fn args(words: &str) -> Vec<String> {
        words.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn send_accepts_user_and_ai_numbers() {
        let room = history();
        let Ok(Command::Send { numbers, .. }) =
            parse("/send", &args("2 u2~U2 U1 1 15 @gpt"), &room)
        else {
            panic!("/send did not accept mixed references");
        };
        assert_eq!(
            numbers,
            [
                MessageRef::User(1),
                MessageRef::User(2),
                MessageRef::Ai(1),
                MessageRef::Ai(2)
            ]
        );
        assert!(parse("/send", &args("U1~U3 @gpt"), &room).is_err());
    }

    #[test]
    fn copy_mixed_ranges_in_history_order() {
        let room = history();
        let Ok(Command::Copy(numbers)) = parse("/copy", &args("1~2 u1~U2 U99 2"), &room) else {
            panic!("/copy did not accept mixed ranges");
        };
        assert_eq!(
            crate::parse::copy_text(&room, &numbers),
            "[#U1 사용자]\n첫 질문\n\n[#1 gpt]\n첫 답\n\n[#U2 사용자]\n둘째 질문\n\n[#2 gpt]\n둘째 답",
        );
    }

    #[test]
    fn mixed_range_kinds_are_rejected() {
        let room = history();
        assert!(parse("/send", &args("U1~2 @gpt"), &room).is_err());
        assert!(parse("/copy", &args("1~U2"), &room).is_err());
    }
}
