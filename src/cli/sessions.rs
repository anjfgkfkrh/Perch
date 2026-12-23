use std::{
    env,
    fs::{self, File},
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    time::Duration,
};

use serde_json::{Value, json};
use unicode_width::UnicodeWidthChar;

use super::{
    CliError,
    runner::{LineTransport, LiveProcess},
};
use crate::config::{CLI_TIMEOUT_SECS, Company, cli_command};

const SESSION_LIMIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessSession {
    pub id: String,
    pub cwd: Option<String>,
    pub updated: u64,
    pub title: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

pub async fn list_sessions(
    company: Company,
    workdir: &Path,
) -> Result<Vec<HarnessSession>, CliError> {
    let workdir = workdir.canonicalize().map_err(io_error)?;
    let timeout = Duration::from_secs(CLI_TIMEOUT_SECS);
    let mut sessions = match company {
        Company::OpenAI => tokio::time::timeout(timeout, codex_sessions(&workdir))
            .await
            .map_err(|_| CliError::Timeout)??,
        Company::Google => tokio::time::timeout(timeout, agy_sessions(&workdir))
            .await
            .map_err(|_| CliError::Timeout)??,
        Company::Anthropic => tokio::task::spawn_blocking(move || {
            let home = env::home_dir()
                .ok_or_else(|| CliError::Failed("HOME을 찾을 수 없습니다".into()))?;
            claude_sessions(&home, &workdir)
        })
        .await
        .map_err(|error| CliError::Failed(error.to_string()))??,
    };
    sessions.sort_unstable_by(|a, b| b.updated.cmp(&a.updated).then(a.id.cmp(&b.id)));
    sessions.truncate(SESSION_LIMIT);
    Ok(sessions)
}

fn io_error(error: io::Error) -> CliError {
    CliError::Failed(error.to_string())
}

fn entries(path: &Path) -> Result<Vec<fs::DirEntry>, CliError> {
    match fs::read_dir(path) {
        Ok(entries) => entries.collect::<Result<_, _>>().map_err(io_error),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(io_error(error)),
    }
}

fn records(path: &Path) -> Result<impl Iterator<Item = Value>, CliError> {
    let file = File::open(path).map_err(io_error)?;
    Ok(BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str(&line).ok()))
}

fn same_workdir(value: &Value, workdir: &Path) -> bool {
    value.as_str().is_some_and(|cwd| {
        let cwd = Path::new(cwd);
        cwd == workdir || cwd.canonicalize().is_ok_and(|path| path == workdir)
    })
}

fn claude_key(workdir: &Path) -> String {
    workdir
        .to_string_lossy()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect()
}

fn claude_sessions(home: &Path, workdir: &Path) -> Result<Vec<HarnessSession>, CliError> {
    let path = home.join(".claude/projects").join(claude_key(workdir));
    let mut sessions = Vec::new();
    for entry in entries(&path)? {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "jsonl") {
            continue;
        }
        if let Some(session) = claude_session(records(&path)?, workdir) {
            sessions.push(session);
        }
    }
    Ok(sessions)
}

fn claude_session(records: impl Iterator<Item = Value>, workdir: &Path) -> Option<HarnessSession> {
    // Claude /resume shows the user's title, then the AI title, then the first prompt.
    let mut session = None::<HarnessSession>;
    let (mut custom, mut ai, mut prompt, mut command) = (None, None, None, None);
    for row in records {
        let kind = row["type"].as_str();
        match kind {
            Some("custom-title") => update_string(&mut custom, &row["customTitle"]),
            Some("ai-title") => update_string(&mut ai, &row["aiTitle"]),
            _ => {}
        }
        let user = kind == Some("user")
            && row["isCompactSummary"].as_bool() != Some(true)
            && row["isMeta"].as_bool() != Some(true);
        if session.is_none() && user {
            if !same_workdir(&row["cwd"], workdir) {
                return None;
            }
            session = Some(HarnessSession {
                id: row["sessionId"].as_str()?.to_owned(),
                cwd: row["cwd"].as_str().map(str::to_owned),
                title: String::new(),
                updated: 0,
                model: None,
                effort: None,
            });
        }
        if user && prompt.is_none() {
            let text = message_text(&row["message"]["content"]).unwrap_or_default();
            match command_name(&text) {
                Some(name) => {
                    command.get_or_insert(name);
                }
                None if text.trim_start().starts_with("<local-command-") => {}
                None => prompt = Some(text),
            }
        }
        if let Some(session) = &mut session {
            update_time(session, &row["timestamp"]);
            if kind == Some("assistant") {
                update_string(&mut session.model, &row["message"]["model"]);
            }
            update_string(&mut session.effort, &row["effort"]);
        }
    }
    let mut session = session?;
    session.title = title(&custom.or(ai).or(prompt).or(command).unwrap_or_default());
    Some(session)
}

/// `/clear` from `<command-name>/clear</command-name>…`, the record Claude keeps for a slash command.
fn command_name(text: &str) -> Option<String> {
    let text = text.trim_start();
    if !text.starts_with("<command-") {
        return None;
    }
    let name = text
        .split_once("<command-name>")
        .and_then(|(_, rest)| rest.split_once("</command-name>"))
        .map_or("", |(name, _)| name.trim());
    Some(name.to_owned())
}

async fn codex_sessions(workdir: &Path) -> Result<Vec<HarnessSession>, CliError> {
    let mut process = LiveProcess::spawn(
        cli_command(Company::OpenAI),
        &["app-server".to_owned()],
        workdir,
    )?;
    codex_sessions_from_transport(&mut process).await
}

async fn codex_sessions_from_transport(
    transport: &mut impl LineTransport,
) -> Result<Vec<HarnessSession>, CliError> {
    let initialize = json!({
        "id": 1,
        "method": "initialize",
        "params": {"clientInfo": {"name": "perch", "version": env!("CARGO_PKG_VERSION")}}
    });
    transport
        .write_line(&initialize.to_string())
        .await
        .map_err(io_error)?;
    read_result(transport, 1, "initialize").await?;
    transport
        .write_line(r#"{"method":"initialized"}"#)
        .await
        .map_err(io_error)?;

    let mut sessions = Vec::new();
    let mut cursor = None::<String>;
    for id in 2.. {
        let mut params = json!({"limit": SESSION_LIMIT - sessions.len(), "sortKey": "updated_at"});
        if let Some(cursor) = &cursor {
            params["cursor"] = json!(cursor);
        }
        let request = json!({"id": id, "method": "thread/list", "params": params});
        transport
            .write_line(&request.to_string())
            .await
            .map_err(io_error)?;
        let page = read_result(transport, id, "thread/list").await?;
        let threads = page["data"]
            .as_array()
            .ok_or_else(|| CliError::Parse("thread/list: data 필드가 없습니다".into()))?;
        sessions.extend(threads.iter().filter_map(|thread| {
            let name = thread["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .or_else(|| thread["preview"].as_str())
                .unwrap_or_default();
            Some(HarnessSession {
                id: thread["id"].as_str()?.to_owned(),
                cwd: thread["cwd"].as_str().map(str::to_owned),
                updated: thread["updatedAt"].as_u64().unwrap_or_default(),
                title: title(name),
                model: thread["model"].as_str().map(str::to_owned),
                effort: thread["reasoningEffort"].as_str().map(str::to_owned),
            })
        }));
        cursor = page["nextCursor"].as_str().map(str::to_owned);
        if cursor.is_none() || sessions.len() >= SESSION_LIMIT {
            break;
        }
    }
    Ok(sessions)
}

async fn agy_sessions(workdir: &Path) -> Result<Vec<HarnessSession>, CliError> {
    // ACP substitutes the process cwd for older sessions whose workspace is missing.
    let process_dir = if workdir == Path::new("/") {
        env::temp_dir()
    } else {
        PathBuf::from("/")
    };
    let mut process = LiveProcess::spawn("agy", &["acp".into()], &process_dir)?;
    agy_sessions_from_transport(&mut process).await
}

async fn agy_sessions_from_transport(
    transport: &mut impl LineTransport,
) -> Result<Vec<HarnessSession>, CliError> {
    agy_call(transport, 1, "initialize", json!({"protocolVersion": 1})).await?;
    let result = agy_call(transport, 2, "session/list", json!({})).await?;
    let sessions = result["sessions"]
        .as_array()
        .ok_or_else(|| CliError::Parse("session/list: sessions 필드가 없습니다".into()))?;
    Ok(sessions
        .iter()
        .filter_map(|row| {
            let mut session = HarnessSession {
                id: row["sessionId"].as_str()?.to_owned(),
                cwd: row["cwd"].as_str().map(str::to_owned),
                updated: 0,
                title: title(&agy_title(row["title"].as_str().unwrap_or_default())),
                model: None,
                effort: None,
            };
            update_time(&mut session, &row["updatedAt"]);
            Some(session)
        })
        .collect())
}

async fn agy_call(
    transport: &mut impl LineTransport,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, CliError> {
    transport
        .write_line(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string(),
        )
        .await
        .map_err(io_error)?;
    read_result(transport, id, method).await
}

async fn read_result(
    transport: &mut impl LineTransport,
    id: u64,
    method: &str,
) -> Result<Value, CliError> {
    while let Some(line) = transport.next_line().await {
        let Ok(mut response) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if response["id"].as_u64() == Some(id) {
            if let Some(result) = response
                .as_object_mut()
                .and_then(|response| response.remove("result"))
            {
                return Ok(result);
            }
            return Err(CliError::Failed(
                response["error"]["message"]
                    .as_str()
                    .unwrap_or(method)
                    .to_owned(),
            ));
        }
    }
    Err(CliError::Failed(format!("{method}: 연결이 종료되었습니다")))
}

/// agy cuts long titles by bytes and appends `...`, leaving replacement characters before it.
fn agy_title(text: &str) -> String {
    match text.strip_suffix("...") {
        Some(cut) if cut.ends_with('\u{FFFD}') => {
            format!("{}…", cut.trim_end_matches('\u{FFFD}'))
        }
        _ => text.to_owned(),
    }
}

fn update_string(target: &mut Option<String>, value: &Value) {
    if let Some(value) = value.as_str().filter(|value| !value.is_empty()) {
        *target = Some(value.to_owned());
    }
}

fn message_text(content: &Value) -> Option<String> {
    if let Some(text) = content.as_str() {
        return Some(text.to_owned());
    }
    Some(
        content
            .as_array()?
            .iter()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn title(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return "(제목 없음)".into();
    }
    let width = |ch: char| ch.width().unwrap_or(0);
    if line.chars().map(width).sum::<usize>() <= 60 {
        return line.to_owned();
    }
    let mut used = 0;
    let mut truncated: String = line
        .chars()
        .take_while(|&ch| {
            used += width(ch);
            used < 60
        })
        .collect();
    truncated.push('…');
    truncated
}

fn update_time(session: &mut HarnessSession, value: &Value) {
    if let Some(seconds) = value.as_str().and_then(utc_seconds) {
        session.updated = session.updated.max(seconds);
    }
}

fn leap_year(year: u64) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn month_lengths(year: u64) -> [u64; 12] {
    [
        31,
        28 + u64::from(leap_year(year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ]
}

fn utc_seconds(timestamp: &str) -> Option<u64> {
    let clock = timestamp.strip_suffix('Z')?;
    let number = |start, end| clock.get(start..end)?.parse::<u64>().ok();
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    let months = month_lengths(year);
    if year < 1970
        || !(1..=12).contains(&month)
        || !(1..=months[month as usize - 1]).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let leap_days = |year: u64| year / 4 - year / 100 + year / 400;
    let days = (year - 1970) * 365 + leap_days(year - 1) - leap_days(1969)
        + months[..month as usize - 1].iter().sum::<u64>()
        + day
        - 1;
    Some(((days * 24 + hour) * 60 + minute) * 60 + second)
}

pub fn display_time(seconds: u64) -> String {
    if seconds == 0 {
        return "-".into();
    }
    let mut days = seconds / 86_400;
    let mut year = 1970;
    loop {
        let length = 365 + u64::from(leap_year(year));
        if days < length {
            break;
        }
        days -= length;
        year += 1;
    }
    let mut month = 1;
    for length in month_lengths(year) {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    let day = days + 1;
    let hour = seconds / 3600 % 24;
    let minute = seconds / 60 % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::runner::MemoryTransport;

    #[test]
    fn claude_sessions_from_store() {
        let fixture = include_str!("../../tests/fixtures/claude/store_session.jsonl");
        let cwd = Path::new("/tmp/f0-395iioab");
        let session = claude_session(
            fixture
                .lines()
                .map(|line| serde_json::from_str(line).unwrap()),
            cwd,
        )
        .unwrap();
        assert_eq!(claude_key(Path::new("/tmp/a.b_ 한글")), "-tmp-a-b----");
        assert_eq!(session.id, "a29ed494-53dd-40fd-81f2-00aa4eb21b33");
        assert_eq!(
            session.title,
            "Use the Read tool to read hello.txt and tell me its two lin…"
        );
        assert_eq!(session.model.as_deref(), Some("claude-haiku-5-5"));
    }

    #[test]
    fn claude_session_titles_follow_claude_resume() {
        let cwd = Path::new("/tmp/w");
        let user = |text: &str| {
            json!({"type": "user", "cwd": "/tmp/w", "sessionId": "s1",
                   "message": {"content": text}})
        };
        let clear = user(
            "<command-name>/clear</command-name>\n            <command-message>clear</command-message>",
        );
        let stdout = user("<local-command-stdout></local-command-stdout>");
        let prompt = user("perch 피드백\n둘째 줄");
        let ai = json!({"type": "ai-title", "aiTitle": "Perch 피드백 정리", "sessionId": "s1"});
        let custom = json!({"type": "custom-title", "customTitle": "내 이름", "sessionId": "s1"});
        let title = |rows: Vec<Value>| claude_session(rows.into_iter(), cwd).unwrap().title;
        assert_eq!(
            title(vec![clear.clone(), stdout.clone(), prompt.clone()]),
            "perch 피드백"
        );
        assert_eq!(
            title(vec![clear.clone(), prompt.clone(), ai.clone()]),
            "Perch 피드백 정리"
        );
        assert_eq!(title(vec![clear.clone(), custom, prompt, ai]), "내 이름");
        assert_eq!(title(vec![clear, stdout]), "/clear");
    }

    #[tokio::test]
    async fn agy_titles_drop_broken_truncation() {
        let mut transport = MemoryTransport::new([
            json!({"id": 1, "result": {"protocolVersion": 1}}).to_string(),
            json!({"id": 2, "result": {"sessions": [
                {"sessionId": "a", "cwd": "/tmp/w", "title": "읽기만 하고 고\u{FFFD}..."},
                {"sessionId": "b", "cwd": "/tmp/w", "title": "고치지 않\u{FFFD}\u{FFFD}..."},
                {"sessionId": "c", "cwd": "/tmp/w", "title": "Agentflow F0 Review Task"}
            ]}})
            .to_string(),
        ]);
        let sessions = agy_sessions_from_transport(&mut transport).await.unwrap();
        let titles: Vec<_> = sessions
            .iter()
            .map(|session| session.title.as_str())
            .collect();
        assert_eq!(
            titles,
            ["읽기만 하고 고…", "고치지 않…", "Agentflow F0 Review Task"]
        );
    }

    #[tokio::test]
    async fn codex_sessions_from_thread_list() {
        let mut transport = MemoryTransport::new([
            json!({"id": 1, "result": {}}).to_string(),
            json!({"id": 2, "result": {"data": [
                {"id": "named", "cwd": "/tmp/w", "name": "내 스레드", "preview": "첫 메시지",
                 "updatedAt": 1_797_406_631, "model": "gpt-6-sol", "reasoningEffort": "low"}
            ], "nextCursor": "page-2"}}).to_string(),
            json!({"id": 3, "result": {"data": [
                {"id": "other", "cwd": "/tmp/other", "name": null, "preview": "다른 폴더의 첫 메시지",
                 "updatedAt": 1_797_406_630}
            ], "nextCursor": null}}).to_string(),
        ]);

        let sessions = codex_sessions_from_transport(&mut transport).await.unwrap();

        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].title, "내 스레드");
        assert_eq!(sessions[0].updated, 1_797_406_631);
        assert_eq!(sessions[0].model.as_deref(), Some("gpt-6-sol"));
        assert_eq!(sessions[0].effort.as_deref(), Some("low"));
        assert_eq!(sessions[1].cwd.as_deref(), Some("/tmp/other"));
        assert_eq!(sessions[1].title, "다른 폴더의 첫 메시지");

        let requests: Vec<Value> = transport
            .written
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(requests[0]["method"], "initialize");
        assert_eq!(requests[1], json!({"method": "initialized"}));
        assert_eq!(
            requests[2],
            json!({"id": 2, "method": "thread/list",
            "params": {"limit": 200, "sortKey": "updated_at"}})
        );
        assert_eq!(
            requests[3],
            json!({"id": 3, "method": "thread/list",
            "params": {"limit": 199, "sortKey": "updated_at", "cursor": "page-2"}})
        );
    }

    #[tokio::test]
    async fn agy_sessions_from_list() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/agy/store_conversation_summaries.jsonl"
        ))
        .unwrap();
        let mut transport = MemoryTransport::new([
            json!({"id": 1, "result": {"protocolVersion": 1}}).to_string(),
            json!({"id": 2, "result": {"sessions": [
                {"sessionId": "other", "cwd": "/other"},
                {"sessionId": fixture["conversation_id"], "cwd": "/tmp/f0-i3tonw_j",
                 "title": fixture["title"], "updatedAt": "2026-12-16T07:37:11Z"}
            ]}})
            .to_string(),
        ]);
        let sessions = agy_sessions_from_transport(&mut transport).await.unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].id, "other");
        assert_eq!(sessions[0].cwd.as_deref(), Some("/other"));
        let session = &sessions[1];
        assert_eq!(session.id, fixture["conversation_id"].as_str().unwrap());
        assert_eq!(session.title, fixture["title"].as_str().unwrap());
        assert_eq!(session.updated, 1_797_406_631);
        assert_eq!(display_time(session.updated), "2026-12-16 07:37Z");
        let request: Value = serde_json::from_str(&transport.written[1]).unwrap();
        assert_eq!(
            request,
            json!({"jsonrpc": "2.0", "id": 2, "method": "session/list", "params": {}})
        );
    }
}
