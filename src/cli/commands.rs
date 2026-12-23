use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::config::Company;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessCommand {
    pub name: String,
    pub description: String,
}

/// Extract the command name (without leading `/`) from a slash command line.
pub fn command_name(text: &str) -> Option<&str> {
    let token = text.trim_start().split_whitespace().next()?;
    let name = token.strip_prefix('/')?;
    (!name.is_empty()).then_some(name)
}

/// Adapter-provided native commands (RPCs or read-only CLI subcommands) that the
/// harness protocol itself does not advertise in its command/skill list.
pub fn builtin_commands(company: Company) -> Vec<HarnessCommand> {
    let entries: &[(&str, &str)] = match company {
        Company::Anthropic => &[],
        Company::OpenAI => &[
            ("compact", "대화 맥락 압축 (RPC)"),
            ("review", "코드 리뷰 실행 (RPC)"),
            ("mcp", "MCP 서버 상태 조회 (RPC)"),
            ("usage", "사용량·한도 조회 (RPC)"),
        ],
        Company::Google => &[
            ("agents", "에이전트 목록 조회 (CLI)"),
            ("mcp", "MCP 서버 목록 조회 (CLI)"),
            ("plugins", "플러그인 목록 조회 (CLI)"),
            ("models", "모델 목록 조회 (CLI)"),
            ("changelog", "변경 이력 조회 (CLI)"),
        ],
    };
    entries
        .iter()
        .map(|&(name, description)| HarnessCommand {
            name: name.to_owned(),
            description: description.to_owned(),
        })
        .collect()
}

/// Merge protocol-reported commands with adapter-provided built-in commands.
pub fn merge_commands(company: Company, protocol: &[HarnessCommand]) -> Vec<HarnessCommand> {
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for command in builtin_commands(company) {
        let key = command.name.trim_start_matches('/').to_owned();
        if seen.insert(key.clone()) {
            merged.push(HarnessCommand {
                name: key,
                description: command.description,
            });
        }
    }
    for command in protocol {
        let key = command.name.trim_start_matches('/').to_owned();
        if key.is_empty() {
            continue;
        }
        if seen.insert(key.clone()) {
            merged.push(HarnessCommand {
                name: key,
                description: command.description.clone(),
            });
        } else if !command.description.is_empty()
            && let Some(existing) = merged.iter_mut().find(|item| item.name == key)
        {
            existing.description = command.description.clone();
        }
    }
    merged
}

pub fn agy_subcommand(name: &str) -> Option<&'static [&'static str]> {
    match name.trim_start_matches('/') {
        "agents" => Some(&["agents"]),
        "mcp" => Some(&["mcp", "list"]),
        "plugins" => Some(&["plugin", "list"]),
        "models" => Some(&["models"]),
        "changelog" => Some(&["changelog"]),
        _ => None,
    }
}

/// Known interactive TUI-only commands that cannot run over headless protocols.
pub fn is_tui_only(company: Company, name: &str) -> bool {
    let name = name.trim_start_matches('/');
    let list: &[&str] = match company {
        Company::Anthropic => &[
            "plugin",
            "plugins",
            "login",
            "logout",
            "terminal-setup",
            "vim",
            "theme",
            "statusline",
            "hooks",
            "permissions",
            "resume",
            "exit",
            "quit",
            "help",
            "status",
            "bug",
            "feedback",
            "memory",
            "add-dir",
            "ide",
            "chrome",
        ],
        Company::OpenAI => &[
            "status",
            "diff",
            "model",
            "approvals",
            "permissions",
            "init",
            "mention",
            "new",
            "resume",
            "quit",
            "exit",
            "logout",
            "feedback",
            "ps",
            "fork",
            "undo",
            "rewind",
            "personality",
            "experimental",
        ],
        Company::Google => &[
            "rewind",
            "hooks",
            "resume",
            "new",
            "clear",
            "exit",
            "quit",
            "login",
            "logout",
            "settings",
            "theme",
            "help",
            "status",
            "permissions",
            "artifact",
            "model",
            "effort",
        ],
    };
    list.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_command_name_without_slash() {
        assert_eq!(command_name("/skill foo bar"), Some("skill"));
        assert_eq!(command_name("  /compact"), Some("compact"));
        assert_eq!(command_name("/"), None);
        assert_eq!(command_name("hello"), None);
    }

    #[test]
    fn merges_builtins_and_protocol_commands_without_duplicates() {
        let protocol = vec![
            HarnessCommand {
                name: "/compact".into(),
                description: "원본 압축".into(),
            },
            HarnessCommand {
                name: "my-skill".into(),
                description: "내 스킬".into(),
            },
        ];
        let merged = merge_commands(Company::OpenAI, &protocol);
        assert!(merged.iter().any(|c| c.name == "review"));
        assert!(merged.iter().any(|c| c.name == "mcp"));
        assert!(merged.iter().any(|c| c.name == "usage"));
        assert!(merged.iter().any(|c| c.name == "my-skill"));
        let compact = merged.iter().find(|c| c.name == "compact").unwrap();
        assert_eq!(compact.description, "원본 압축");
        assert_eq!(merged.iter().filter(|c| c.name == "compact").count(), 1);
    }
}
