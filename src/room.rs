use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::{Company, DEFAULT_FORWARD_LIMIT, default_participant_name};

fn concise_default() -> bool {
    true
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Company")]
enum CompanyDef {
    Anthropic,
    OpenAI,
    Google,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
    pub id: u32,
    pub name: String,
    #[serde(with = "CompanyDef")]
    pub company: Company,
    pub model: String,
    pub effort: String,
    pub session_id: Option<String>,
    /// Folder the session works in when it is not the one perch runs in.
    #[serde(default)]
    pub session_dir: Option<PathBuf>,
    #[serde(default)]
    pub guidance_pending: bool,
    #[serde(default = "concise_default")]
    pub concise: bool,
    #[serde(default)]
    pub permission_mode: Option<String>,
    pub context_now: Option<u64>,
    pub context_max: Option<u64>,
    pub pending_notices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolLine {
    pub kind: ToolKind,
    pub text: String,
    pub result: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolKind {
    Tool,
    Commentary,
    Thinking,
    Status,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub kind: MessageKind,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolLine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageKind {
    User {
        no: u32,
        targets: Vec<u32>,
        #[serde(default)]
        tagged: bool,
    },
    Ai {
        no: u32,
        from: u32,
        model: String,
        forward_to: Vec<u32>,
    },
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MessageRef {
    User(u32),
    Ai(u32),
}

impl MessageRef {
    pub fn number(self) -> u32 {
        match self {
            Self::User(no) | Self::Ai(no) => no,
        }
    }

    pub fn with_number(self, no: u32) -> Self {
        match self {
            Self::User(_) => Self::User(no),
            Self::Ai(_) => Self::Ai(no),
        }
    }
}

impl std::fmt::Display for MessageRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::User(no) => write!(f, "U{no}"),
            Self::Ai(no) => write!(f, "{no}"),
        }
    }
}

impl Message {
    pub fn reference(&self) -> Option<MessageRef> {
        match self.kind {
            MessageKind::User { no, .. } => Some(MessageRef::User(no)),
            MessageKind::Ai { no, .. } => Some(MessageRef::Ai(no)),
            MessageKind::System => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Auto,
    Confirm,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub name: String,
    pub participants: Vec<Participant>,
    pub removed: Vec<Participant>,
    pub messages: Vec<Message>,
    pub next_no: u32,
    pub next_id: u32,
    #[serde(default)]
    pub(crate) last_input_token: u64,
    pub mode: Mode,
    pub limit: Option<u32>,
    #[serde(default = "concise_default")]
    pub concise: bool,
}

impl Room {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            participants: Vec::new(),
            removed: Vec::new(),
            messages: Vec::new(),
            next_no: 1,
            next_id: 1,
            last_input_token: 0,
            mode: Mode::Auto,
            limit: Some(DEFAULT_FORWARD_LIMIT),
            concise: concise_default(),
        }
    }

    pub fn add_participant(
        &mut self,
        company: Company,
        model: impl Into<String>,
        effort: impl Into<String>,
    ) -> &Participant {
        let base = default_participant_name(company);
        let name = if self.find_by_name(base).is_none() {
            base.to_owned()
        } else {
            (2..)
                .map(|suffix| format!("{base}-{suffix}"))
                .find(|name| self.find_by_name(name).is_none())
                .expect("participant name suffix exhausted")
        };
        let id = self.next_id;
        self.next_id = id.checked_add(1).expect("participant IDs exhausted");
        let change = format!("{name}가 들어왔습니다.");
        self.participants.push(Participant {
            id,
            name,
            company,
            model: model.into(),
            effort: effort.into(),
            session_id: None,
            session_dir: None,
            guidance_pending: false,
            concise: self.concise,
            permission_mode: None,
            context_now: None,
            context_max: None,
            pending_notices: Vec::new(),
        });
        self.notify_change(&change, id);
        self.participants.last().expect("participant just added")
    }

    pub fn kick(&mut self, name: &str) -> Result<(), String> {
        let index = self
            .participants
            .iter()
            .position(|participant| participant.name == name)
            .ok_or_else(|| format!("없는 참여자: {name}"))?;
        let participant = self.participants.remove(index);
        let id = participant.id;
        self.removed.push(participant);
        self.notify_change(&format!("{name}가 나갔습니다."), id);
        Ok(())
    }

    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), String> {
        if new.is_empty() || new.contains(|ch: char| ch.is_whitespace() || ch == '@') {
            return Err(format!("잘못된 참여자 이름: {new}"));
        }
        if self.find_by_name(new).is_some() {
            return Err(format!("이미 있는 참여자: {new}"));
        }
        let participant = self
            .participants
            .iter_mut()
            .find(|participant| participant.name == old)
            .ok_or_else(|| format!("없는 참여자: {old}"))?;
        participant.name = new.to_owned();
        let id = participant.id;
        self.notify_change(&format!("{old}의 이름이 {new}(으)로 바뀌었습니다."), id);
        Ok(())
    }

    pub fn find_by_name(&self, name: &str) -> Option<&Participant> {
        self.participants
            .iter()
            .find(|participant| participant.name == name)
    }

    pub fn name_of(&self, id: u32) -> Option<&str> {
        self.participant_by_id(id)
            .map(|participant| participant.name.as_str())
    }

    pub fn push_user(&mut self, text: impl Into<String>, targets: Vec<u32>, tagged: bool) -> u32 {
        let no = self
            .last_number(MessageRef::User(0))
            .checked_add(1)
            .expect("user message numbers exhausted");
        self.messages.push(Message {
            kind: MessageKind::User {
                no,
                targets,
                tagged,
            },
            body: text.into(),
            tools: Vec::new(),
            attachments: Vec::new(),
        });
        no
    }

    pub fn push_ai(&mut self, from: u32, body: impl Into<String>, forward_to: Vec<u32>) -> u32 {
        let model = self
            .participant_by_id(from)
            .expect("AI message author must have participated in the room")
            .model
            .clone();
        let no = self.take_number();
        self.messages.push(Message {
            kind: MessageKind::Ai {
                no,
                from,
                model,
                forward_to,
            },
            body: body.into(),
            tools: Vec::new(),
            attachments: Vec::new(),
        });
        no
    }

    pub fn push_system(&mut self, text: impl Into<String>) {
        self.messages.push(Message {
            kind: MessageKind::System,
            body: text.into(),
            tools: Vec::new(),
            attachments: Vec::new(),
        });
    }

    pub fn attach_tools(&mut self, number: u32, tools: Vec<ToolLine>) {
        if let Some(message) = self
            .messages
            .iter_mut()
            .rev()
            .find(|message| matches!(message.kind, MessageKind::Ai { no, .. } if no == number))
        {
            message.tools = tools;
        }
    }

    pub fn message_by_no(&self, reference: MessageRef) -> Option<&Message> {
        self.messages
            .iter()
            .find(|message| message.reference() == Some(reference))
    }

    pub fn last_number(&self, reference: MessageRef) -> u32 {
        match reference {
            MessageRef::Ai(_) => self.next_no.saturating_sub(1),
            MessageRef::User(_) => self
                .messages
                .iter()
                .rev()
                .find_map(|message| match message.kind {
                    MessageKind::User { no, .. } => Some(no),
                    _ => None,
                })
                .unwrap_or(0),
        }
    }

    fn participant_by_id(&self, id: u32) -> Option<&Participant> {
        self.participants
            .iter()
            .chain(&self.removed)
            .find(|participant| participant.id == id)
    }

    fn take_number(&mut self) -> u32 {
        let no = self.next_no;
        self.next_no = no.checked_add(1).expect("message numbers exhausted");
        no
    }

    fn notify_change(&mut self, change: &str, changed_id: u32) {
        let names = std::iter::once("나")
            .chain(
                self.participants
                    .iter()
                    .map(|participant| participant.name.as_str()),
            )
            .collect::<Vec<_>>()
            .join(", ");
        let notice = format!("참여자 변경: {change} 지금 참여자: {names}");
        for participant in &mut self.participants {
            if participant.id != changed_id {
                participant.pending_notices.push(notice.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_room_json_reads_concise_on() {
        let mut room = Room::new("room");
        room.add_participant(Company::Anthropic, "opus", "");
        let mut json = serde_json::to_value(&room).unwrap();
        json.as_object_mut().unwrap().remove("concise");
        json["participants"][0]
            .as_object_mut()
            .unwrap()
            .remove("concise");
        assert_eq!(serde_json::from_value::<Room>(json).unwrap(), room);
    }

    #[test]
    fn user_and_ai_numbers_are_separate() {
        let mut room = Room::new("방");
        let ai = room.add_participant(Company::OpenAI, "gpt-6", "medium").id;
        assert_eq!(room.push_user("첫 질문", vec![ai], false), 1);
        assert_eq!(room.push_ai(ai, "첫 답", vec![]), 1);
        room.push_system("알림");
        let mut room: Room = serde_json::from_str(&serde_json::to_string(&room).unwrap()).unwrap();
        assert_eq!(room.push_user("둘째 질문", vec![ai], false), 2);
        assert_eq!(room.push_ai(ai, "둘째 답", vec![]), 2);
        assert_eq!(
            room.message_by_no(MessageRef::User(2)).unwrap().body,
            "둘째 질문"
        );
        assert_eq!(
            room.message_by_no(MessageRef::Ai(2)).unwrap().body,
            "둘째 답"
        );
    }

    #[test]
    fn reuses_names_but_keeps_ids_and_numbers() {
        let mut room = Room::new("방");
        let first = room.add_participant(Company::Anthropic, "opus", "high");
        assert_eq!(first.name, "claude");
        let second = room.add_participant(Company::Anthropic, "opus", "high");
        assert_eq!(second.name, "claude-2");
        let old_id = second.id;

        assert_eq!(room.push_user("질문", vec![old_id], false), 1);
        room.push_system("알림");
        assert_eq!(room.push_ai(old_id, "답변", vec![]), 1);
        room.kick("claude-2").unwrap();

        let replacement = room.add_participant(Company::Anthropic, "opus", "high");
        assert_eq!(replacement.name, "claude-2");
        assert!(replacement.id > old_id);
        assert_eq!(room.name_of(old_id), Some("claude-2"));
        assert_eq!(room.push_user("새 질문", vec![], false), 2);
        assert_eq!(room.message_by_no(MessageRef::Ai(1)).unwrap().body, "답변");
    }

    #[test]
    fn rename_updates_history_and_rejects_invalid_names() {
        let mut room = Room::new("방");
        let id = room.add_participant(Company::Anthropic, "opus", "high").id;
        room.add_participant(Company::OpenAI, "gpt-6", "medium");
        let number = room.push_ai(id, "답변", vec![]);

        for invalid in ["gpt", "ta g", "tag@", ""] {
            assert!(room.rename("claude", invalid).is_err());
        }
        room.rename("claude", "GPT").unwrap();
        assert!(room.find_by_name("claude").is_none());
        let MessageKind::Ai { from, .. } = room.message_by_no(MessageRef::Ai(number)).unwrap().kind
        else {
            panic!("expected AI message");
        };
        assert_eq!(room.name_of(from), Some("GPT"));
    }

    #[test]
    fn notices_go_to_other_current_participants() {
        let mut room = Room::new("방");
        room.add_participant(Company::Anthropic, "opus", "high");
        room.add_participant(Company::OpenAI, "gpt-6", "medium");
        let new = room.add_participant(Company::Google, "gemini-4", "low");
        assert!(new.pending_notices.is_empty());
        assert_eq!(
            room.find_by_name("claude").unwrap().pending_notices[0],
            "참여자 변경: gpt가 들어왔습니다. 지금 참여자: 나, claude, gpt"
        );
        assert_eq!(room.find_by_name("gpt").unwrap().pending_notices.len(), 1);

        room.rename("gemini", "third").unwrap();
        assert!(
            room.find_by_name("third")
                .unwrap()
                .pending_notices
                .is_empty()
        );
        assert_eq!(
            room.find_by_name("claude").unwrap().pending_notices.len(),
            3
        );
        assert_eq!(room.find_by_name("gpt").unwrap().pending_notices.len(), 2);

        room.kick("gpt").unwrap();
        let notice = "참여자 변경: gpt가 나갔습니다. 지금 참여자: 나, claude, third";
        assert_eq!(
            room.find_by_name("claude").unwrap().pending_notices[3],
            notice
        );
        assert_eq!(
            room.find_by_name("third").unwrap().pending_notices[0],
            notice
        );
    }

    #[test]
    fn room_round_trips_without_losing_history_or_settings() {
        let mut room = Room::new("방");
        let id = room.add_participant(Company::OpenAI, "gpt-6", "medium").id;
        room.push_ai(id, "답변", vec![]);
        room.kick("gpt").unwrap();
        room.mode = Mode::Confirm;
        room.limit = None;

        let json = serde_json::to_string(&room).unwrap();
        assert_eq!(serde_json::from_str::<Room>(&json).unwrap(), room);
    }
}
