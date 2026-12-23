use std::ops::Range;

use crate::{
    config::{self, COMMANDS, Company},
    parse::message_range,
    room::Participant,
};

pub(super) struct Candidate {
    pub insert: String,
    pub label: String,
    pub help: String,
}

pub(super) struct Context<'a> {
    pub participants: &'a [Participant],
    pub models: &'a dyn Fn(Company) -> &'a [String],
    pub themes: &'a dyn Fn() -> Vec<String>,
}

enum Position<'a> {
    Commands,
    Names { tagged: bool },
    Models(Company),
    Efforts(&'a Participant),
    Choices(&'static [&'static str]),
    Themes,
    None,
}

pub(super) fn token_range(input: &str, cursor: usize) -> Range<usize> {
    let start = input[..cursor]
        .rfind(char::is_whitespace)
        .map_or(0, |index| {
            index
                + input[index..]
                    .chars()
                    .next()
                    .expect("whitespace")
                    .len_utf8()
        });
    let end = input[cursor..]
        .find(char::is_whitespace)
        .map_or(input.len(), |offset| cursor + offset);
    start..end
}

pub(super) fn candidates(input: &str, cursor: usize, ctx: &Context<'_>) -> Vec<Candidate> {
    let start = token_range(input, cursor).start;
    let prefix = &input[start..cursor];
    let mut choices = match position(input, start, prefix, ctx.participants) {
        Position::Commands => COMMANDS
            .iter()
            .map(|&(command, syntax, help)| {
                let label = if syntax.is_empty() {
                    command.to_owned()
                } else {
                    format!("{command} {syntax}")
                };
                let insert = if syntax.starts_with("--summary") {
                    format!("{command} --summary")
                } else {
                    command.to_owned()
                };
                Candidate {
                    insert,
                    label,
                    help: help.to_owned(),
                }
            })
            .collect(),
        Position::Names { tagged } => ctx
            .participants
            .iter()
            .map(|ai| {
                let name = if tagged {
                    format!("@{}", ai.name)
                } else {
                    ai.name.clone()
                };
                choice(name)
            })
            .collect(),
        Position::Models(company) => (ctx.models)(company).iter().map(choice).collect(),
        Position::Efforts(ai) => config::efforts(ai.company, &ai.model)
            .into_iter()
            .map(choice)
            .collect(),
        Position::Choices(options) => options.iter().copied().map(choice).collect(),
        Position::Themes => (ctx.themes)().into_iter().map(choice).collect(),
        Position::None => Vec::new(),
    };
    choices.retain(|candidate| candidate.insert.starts_with(prefix));
    choices
}

pub(super) fn model_company(
    input: &str,
    cursor: usize,
    participants: &[Participant],
) -> Option<Company> {
    let start = token_range(input, cursor).start;
    match position(input, start, &input[start..cursor], participants) {
        Position::Models(company) => Some(company),
        _ => None,
    }
}

fn choice(value: impl Into<String>) -> Candidate {
    let insert = value.into();
    Candidate {
        label: insert.clone(),
        insert,
        help: String::new(),
    }
}

fn position<'a>(
    input: &str,
    start: usize,
    prefix: &str,
    participants: &'a [Participant],
) -> Position<'a> {
    let before = &input[..start];
    let names = Position::Names { tagged: true };
    if !input.starts_with('/') {
        return if input.starts_with('@')
            && prefix.starts_with('@')
            && before.split_whitespace().all(is_tag)
        {
            names
        } else {
            Position::None
        };
    }
    if start == 0 {
        return if prefix.starts_with('/')
            && !matches!(input.trim(), "/resume" | "/concise" | "/export")
        {
            Position::Commands
        } else {
            Position::None
        };
    }

    let words = before.split_whitespace().collect::<Vec<_>>();
    match words.as_slice() {
        ["/style"] => Position::Choices(&["box", "plain"]),
        ["/theme"] if !prefix.is_empty() => Position::Themes,
        ["/tools"] => Position::Choices(&["off", "on", "all"]),
        ["/mode"] => Position::Choices(&["auto", "confirm"]),
        ["/limit"] => Position::Choices(&["off"]),
        ["/concise"] if prefix.starts_with('@') => names,
        ["/concise"] if !prefix.is_empty() => Position::Choices(&["on", "off"]),
        ["/concise", target] if is_tag(target) => Position::Choices(&["on", "off"]),
        ["/kick" | "/rename"] => Position::Names { tagged: false },
        ["/model" | "/effort" | "/perm" | "/attach"] => names,
        ["/resume"] if prefix.starts_with('@') => names,
        ["/resume"] if !prefix.is_empty() => Position::Choices(&["claude", "codex", "agy"]),
        [command @ ("/model" | "/effort" | "/perm"), target] => {
            let Some(name) = target.strip_prefix('@') else {
                return Position::None;
            };
            match participants.iter().find(|ai| ai.name == name) {
                Some(ai) if *command == "/model" => Position::Models(ai.company),
                Some(ai) if *command == "/perm" && !prefix.is_empty() => {
                    Position::Choices(config::permission_modes(ai.company))
                }
                Some(_) if *command == "/perm" => Position::None,
                Some(ai) => Position::Efforts(ai),
                None => Position::None,
            }
        }
        ["/compact", "--summary", tags @ ..] | ["/compact" | "/clear", tags @ ..]
            if tags.iter().copied().all(is_tag) =>
        {
            optional_names(prefix)
        }
        ["/send", first, rest @ ..] if is_message_number(first) => {
            let mut tags = rest
                .iter()
                .copied()
                .skip_while(|word| is_message_number(word))
                .peekable();
            if tags.peek().is_none() {
                names
            } else if tags.all(is_tag) {
                optional_names(prefix)
            } else {
                Position::None
            }
        }
        _ => Position::None,
    }
}

/// Optional tag positions list names only after `@`, so Enter can still send.
fn optional_names<'a>(prefix: &str) -> Position<'a> {
    if prefix.starts_with('@') {
        Position::Names { tagged: true }
    } else {
        Position::None
    }
}

fn is_tag(word: &str) -> bool {
    word.starts_with('@') && word.len() > 1
}

fn is_message_number(word: &str) -> bool {
    message_range(word).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn participant(name: &str, company: Company, model: &str) -> Participant {
        Participant {
            id: 1,
            name: name.into(),
            company,
            model: model.into(),
            effort: "medium".into(),
            session_id: None,
            session_dir: None,
            guidance_pending: false,
            concise: true,
            permission_mode: None,
            context_now: None,
            context_max: None,
            pending_notices: Vec::new(),
        }
    }

    fn complete(input: &str) -> Vec<Candidate> {
        let participants = [
            participant("claude", Company::Anthropic, "claude-opus-5-5"),
            participant("gpt", Company::OpenAI, "gpt-6.3-astra"),
        ];
        let codex = config::CODEX_MODELS
            .iter()
            .map(|&(name, _, _)| name.to_owned())
            .collect::<Vec<_>>();
        candidates(
            input,
            input.len(),
            &Context {
                participants: &participants,
                themes: &Vec::new,
                models: &|company| match company {
                    Company::OpenAI => &codex,
                    _ => &[],
                },
            },
        )
    }

    fn inserts(input: &str) -> Vec<String> {
        complete(input)
            .into_iter()
            .map(|item| item.insert)
            .collect()
    }

    #[test]
    fn filters_commands_and_displays_syntax_and_help() {
        assert_eq!(
            inserts("/co"),
            ["/compact", "/compact --summary", "/concise", "/copy"]
        );
        assert_eq!(inserts("/att"), ["/attach"]);
        let send = &complete("/se")[0];
        assert_eq!(send.label, "/send <번호들> @이름... [코멘트]");
        assert_eq!(send.help, "메시지 넘기기");
    }

    #[test]
    fn suggests_names_only_in_tag_and_name_positions() {
        assert_eq!(inserts("@"), ["@claude", "@gpt"]);
        assert_eq!(inserts("@claude @g"), ["@gpt"]);
        assert_eq!(inserts("/model "), ["@claude", "@gpt"]);
        assert_eq!(inserts("/resume c"), ["claude", "codex"]);
        assert_eq!(inserts("/resume @"), ["@claude", "@gpt"]);
        assert_eq!(inserts("/attach @"), ["@claude", "@gpt"]);
        assert!(inserts("/attach @claude @").is_empty());
        assert_eq!(inserts("/send 1 5~7 @g"), ["@gpt"]);
        assert_eq!(inserts("/compact --summary @"), ["@claude", "@gpt"]);
        assert_eq!(inserts("/clear @claude @g"), ["@gpt"]);
        assert_eq!(inserts("/send 1 @claude @"), ["@claude", "@gpt"]);
        assert_eq!(inserts("/send 1 "), ["@claude", "@gpt"]);
        assert_eq!(inserts("/kick g"), ["gpt"]);
        assert_eq!(inserts("/rename "), ["claude", "gpt"]);
        for input in [
            "안녕 @",
            "@claude 안녕 @",
            "/rename gpt ",
            "/send 1 @gpt 의견 @",
            "/clear ",
            "/resume ",
            "/compact @claude ",
            "/send 1 @gpt ",
        ] {
            assert!(inserts(input).is_empty(), "{input}");
        }
    }

    #[test]
    fn suggests_models_efforts_and_fixed_arguments() {
        assert_eq!(
            inserts("/model @gpt "),
            config::CODEX_MODELS
                .iter()
                .map(|&(name, _, _)| name)
                .collect::<Vec<_>>()
        );
        assert_eq!(inserts("/effort @claude "), config::CLAUDE_EFFORTS);
        assert_eq!(inserts("/style "), ["box", "plain"]);
        assert_eq!(inserts("/tools "), ["off", "on", "all"]);
        assert_eq!(inserts("/mode c"), ["confirm"]);
        assert_eq!(inserts("/limit "), ["off"]);
        assert!(inserts("/model @unknown ").is_empty());
    }

    #[test]
    fn uses_the_prefix_at_the_cursor() {
        let input = "/mode cxx";
        let cursor = "/mode c".len();
        let choices = candidates(
            input,
            cursor,
            &Context {
                participants: &[],
                themes: &Vec::new,
                models: &|_| &[],
            },
        );
        assert_eq!(choices[0].insert, "confirm");
        assert_eq!(token_range(input, cursor), 6..9);
    }
}
