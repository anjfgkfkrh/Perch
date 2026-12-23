use super::*;
use crate::{
    cli::supports_native_compact,
    commands::{self, Command},
    export,
    parse::{copy_text, send_bundle},
    room::{MessageKind, Participant},
};

const CONCISE_ON: &str = "[설정] 지금부터 중요한 것만 압축해서 짧게 답하세요. 사용자가 메시지에 \"자세히\"라고 하면 길게 답해도 됩니다.";
const CONCISE_OFF: &str = "[설정] 짧게 답하라는 앞의 지시를 거둡니다. 질문에 맞는 길이로 답하세요.";

fn set_concise(ai: &mut Participant, concise: bool) {
    if ai.concise == concise {
        return;
    }
    ai.concise = concise;
    drop_concise_notices(ai);
    if ai.session_id.is_some() && !ai.guidance_pending {
        queue_concise_notice(ai);
    }
}

fn drop_concise_notices(ai: &mut Participant) {
    ai.pending_notices
        .retain(|notice| !matches!(notice.as_str(), CONCISE_ON | CONCISE_OFF));
}

pub(super) fn queue_concise_notice(ai: &mut Participant) {
    ai.pending_notices
        .push(if ai.concise { CONCISE_ON } else { CONCISE_OFF }.into());
}

fn concise_label(concise: bool) -> &'static str {
    if concise { "켬" } else { "끔" }
}

fn concise_status(room: &Room) -> String {
    let (on, off): (Vec<_>, Vec<_>) = room.participants.iter().partition(|ai| ai.concise);
    let names = |participants: Vec<&Participant>| {
        participants
            .into_iter()
            .map(|ai| ai.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let status = match (on.is_empty(), off.is_empty()) {
        (true, true) => concise_label(room.concise).into(),
        (true, false) => "끔".into(),
        (false, true) => "켬".into(),
        (false, false) => format!("켬({}) · 끔({})", names(on), names(off)),
    };
    format!("간결 답변: {status}")
}

impl<B: Backend> Engine<B> {
    pub(super) async fn command(&mut self, name: &str, args: &[String], events: &mut Vec<Event>) {
        let command = commands::parse(name, args, &self.room.lock().expect("room mutex poisoned"));
        match command {
            Ok(Command::Add(Company::Google, model, effort)) => {
                self.google_adds
                    .push_back((model.to_owned(), effort.to_owned()));
                if self.google_adds.len() == 1 {
                    self.check_google_models(TaskMsg::GoogleAddChecked);
                }
            }
            Ok(Command::Add(company, model, effort)) => {
                let result = self.backend.models(company).await;
                if self.model_available(result, company, model, name, events) {
                    self.add_participant(company, model, effort, events);
                }
            }
            Ok(Command::Kick(name)) => self.kick(name, events),
            Ok(Command::Rename(old, new)) => {
                let mut room = self.room.lock().expect("room mutex poisoned");
                if room.rename(old, new).is_ok() {
                    events.push(Event::Redraw);
                    self.save(&room, events);
                } else {
                    Self::record_notice(&mut room, events, commands::usage("/rename"));
                }
            }
            Ok(Command::RenameRoom(new)) => {
                let mut room = self.room.lock().expect("room mutex poisoned");
                let renamed = if self
                    .files
                    .lock()
                    .expect("room files mutex poisoned")
                    .saved()
                {
                    self.store.rename(&room.name, new)
                } else {
                    self.store.room_dir(new).map(|_| ())
                };
                match renamed {
                    Ok(()) => {
                        room.name = new.to_owned();
                        Self::record_notice(&mut room, events, format!("방 이름: {new}"));
                        self.save(&room, events);
                    }
                    Err(error) => Self::record_notice(&mut room, events, error.to_string()),
                }
            }
            Ok(Command::Who) => {
                let mut room = self.room.lock().expect("room mutex poisoned");
                let notices: Vec<_> = room
                    .participants
                    .iter()
                    .map(|ai| {
                        let effort = if ai.effort.is_empty() {
                            "-"
                        } else {
                            &ai.effort
                        };
                        let session = ai.session_id.as_deref().map_or_else(
                            || "세션 없음".to_owned(),
                            |id| {
                                format!(
                                    "세션 ID: {id} · {} {} {id}",
                                    config::cli_command(ai.company),
                                    config::resume_arg(ai.company)
                                )
                            },
                        );
                        format!(
                            "{} · {:?} · {} · {effort} · {session}",
                            ai.name, ai.company, ai.model
                        )
                    })
                    .collect();
                for text in notices {
                    Self::record_notice(&mut room, events, text);
                }
            }
            Ok(Command::Mode(mode)) => {
                let mut room = self.room.lock().expect("room mutex poisoned");
                room.mode = mode;
                Self::record_notice(&mut room, events, format!("전달 모드: {}", args[0]));
                self.save(&room, events);
            }
            Ok(Command::Limit(limit)) => {
                let mut room = self.room.lock().expect("room mutex poisoned");
                room.limit = limit;
                Self::record_notice(&mut room, events, format!("전달 제한: {}", args[0]));
                self.save(&room, events);
            }
            Ok(Command::ConciseStatus) => {
                let mut room = self.room.lock().expect("room mutex poisoned");
                let status = concise_status(&room);
                Self::record_notice(&mut room, events, status);
                self.save(&room, events);
            }
            Ok(Command::ConciseRoom(concise)) => {
                let mut room = self.room.lock().expect("room mutex poisoned");
                room.concise = concise;
                for ai in &mut room.participants {
                    set_concise(ai, concise);
                }
                Self::record_notice(
                    &mut room,
                    events,
                    format!("간결 답변: {}", concise_label(concise)),
                );
                self.save(&room, events);
            }
            Ok(Command::Concise(name, concise)) => {
                let mut room = self.room.lock().expect("room mutex poisoned");
                let ai = room
                    .participants
                    .iter_mut()
                    .find(|ai| ai.name == name)
                    .expect("command validated participant");
                set_concise(ai, concise);
                Self::record_notice(
                    &mut room,
                    events,
                    format!("{name} 간결 답변: {}", concise_label(concise)),
                );
                self.save(&room, events);
            }
            Ok(Command::Clear(targets)) => {
                events.push(Event::ClearScreen);
                self.send_to_all(targets, String::new(), Purpose::Clear, Vec::new(), events);
            }
            Ok(Command::Attach(from)) => self.attach(from, events).await,
            Ok(Command::RoomList) => events.push(Event::RoomList),
            Ok(Command::Resume { company, target }) => {
                events.push(Event::ChooseSession { company, target });
            }
            Ok(Command::Compact { targets, summary }) => self.compact(targets, summary, events),
            Ok(Command::Setting { target, setting }) => {
                let purpose = match setting {
                    Setting::Model(model) => {
                        let company = self
                            .room
                            .lock()
                            .expect("room mutex poisoned")
                            .participants
                            .iter()
                            .find(|ai| ai.id == target)
                            .expect("known participant")
                            .company;
                        if company == Company::Google {
                            Purpose::CheckGoogleModel(model)
                        } else {
                            let result = self.backend.models(company).await;
                            if !self.model_available(result, company, &model, name, events) {
                                return;
                            }
                            Purpose::ChangeSetting(Setting::Model(model))
                        }
                    }
                    Setting::Effort(_) => Purpose::ChangeSetting(setting),
                };
                self.send_to_all(vec![target], String::new(), purpose, Vec::new(), events);
            }
            Ok(Command::Permission {
                target,
                mode: Some(mode),
            }) => {
                self.send_to_all(
                    vec![target],
                    String::new(),
                    Purpose::ChangePermission(mode),
                    Vec::new(),
                    events,
                );
            }
            Ok(Command::Permission { target, mode: None }) => {
                let mut room = self.room.lock().expect("room mutex poisoned");
                if let Some(ai) = room.participants.iter().find(|ai| ai.id == target) {
                    let current = ai.permission_mode.as_deref().unwrap_or("하네스 설정");
                    let choices = config::permission_modes(ai.company).join(", ");
                    let text = format!("{} 권한 모드: {current} · 가능한 모드: {choices}", ai.name);
                    Self::record_notice(&mut room, events, text);
                }
            }
            Ok(Command::Send {
                targets,
                numbers,
                comment,
            }) => {
                let text = {
                    let mut room = self.room.lock().expect("room mutex poisoned");
                    let names = targets
                        .iter()
                        .filter_map(|&id| room.name_of(id))
                        .collect::<Vec<_>>();
                    let notice = format!(
                        "{} → {} 넘김",
                        commands::number_label(&numbers),
                        names.join(", ")
                    );
                    let text = send_bundle(&room, &numbers, &comment);
                    Self::record_notice(&mut room, events, notice);
                    text
                };
                self.send_to_all(targets, text, Purpose::Chat, Vec::new(), events);
            }
            Ok(Command::Copy(numbers)) => {
                let room = self.room.lock().expect("room mutex poisoned");
                events.push(Event::Copy(copy_text(&room, &numbers)));
            }
            Ok(Command::Export {
                include_tools,
                path,
            }) => self.export(include_tools, path.as_deref(), events),
            Ok(Command::Ignore) => {}
            Err(usage) => self.notice(events, usage),
        }
    }

    fn export(&self, include_tools: bool, path: Option<&str>, events: &mut Vec<Event>) {
        let (room_name, transcript) = {
            let room = self.room.lock().expect("room mutex poisoned");
            (room.name.clone(), export::markdown(&room, include_tools))
        };
        let Some((content, count)) = transcript else {
            self.notice(events, "내보낼 메시지가 없습니다".into());
            return;
        };
        let notice = match export::write(&self.workdir, &room_name, path, &content) {
            Ok(path) => format!("대화 저장함: {} (메시지 {count}개)", path.display()),
            Err(error) => error,
        };
        self.notice(events, notice);
    }

    async fn attach(&mut self, from: u32, events: &mut Vec<Event>) {
        let (company, session_id, workdir) = {
            let mut room = self.room.lock().expect("room mutex poisoned");
            let ai = room
                .participants
                .iter()
                .find(|ai| ai.id == from)
                .expect("known participant");
            let name = &ai.name;
            if self.running.contains_key(&from) {
                let text = format!("{name}가 답하는 중입니다");
                Self::record_notice(&mut room, events, text);
                return;
            }
            if self.attached.contains(&from) {
                let text = format!("{name} 세션에 이미 연결되어 있습니다");
                Self::record_notice(&mut room, events, text);
                return;
            }
            let Some(session_id) = ai.session_id.clone() else {
                let text = format!("{name}는 아직 세션이 없습니다");
                Self::record_notice(&mut room, events, text);
                return;
            };
            let workdir = match &ai.session_dir {
                Some(dir) if !dir.is_dir() => {
                    let text = missing_session_dir(dir).to_string();
                    Self::record_notice(&mut room, events, text);
                    return;
                }
                Some(dir) => dir.clone(),
                None => self.workdir.clone(),
            };
            (ai.company, session_id, workdir)
        };

        self.backend.close(&session_id).await;
        self.attached.insert(from);
        events.push(Event::Attach {
            from,
            company,
            session_id,
            workdir,
        });
    }

    fn model_available(
        &self,
        result: Result<Vec<String>, CliError>,
        company: Company,
        model: &str,
        command: &str,
        events: &mut Vec<Event>,
    ) -> bool {
        match result {
            Ok(models) if models.iter().any(|listed| listed == model) => true,
            Ok(_) => {
                self.notice(events, commands::usage(command));
                false
            }
            Err(error) => {
                self.notice(events, format!("{company:?}: {error}"));
                false
            }
        }
    }

    fn add_participant(
        &mut self,
        company: Company,
        model: &str,
        effort: &str,
        events: &mut Vec<Event>,
    ) {
        let id = {
            let mut room = self.room.lock().expect("room mutex poisoned");
            let ai = room.add_participant(company, model, effort);
            let id = ai.id;
            let text = format!("{} 참여", ai.name);
            Self::record_notice(&mut room, events, text);
            self.save(&room, events);
            id
        };
        let workdir = self.workdir.clone();
        self.load_cached_commands(id, company, &workdir, events);
        self.warm_participant_commands(id, company, workdir, None);
    }

    /// A loaded session keeps working in the folder it was made in.
    fn foreign_dir(&self, cwd: Option<String>) -> Option<PathBuf> {
        let dir = PathBuf::from(cwd.filter(|cwd| !cwd.is_empty())?);
        let resolve = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
        (resolve(&dir) != resolve(&self.workdir)).then_some(dir)
    }

    pub(super) fn import_session(
        &mut self,
        company: Company,
        session: HarnessSession,
        events: &mut Vec<Event>,
    ) {
        let foreign = self.foreign_dir(session.cwd);
        let (id, session_id, workdir) = {
            let mut room = self.room.lock().expect("room mutex poisoned");
            if room
                .participants
                .iter()
                .any(|ai| ai.company == company && ai.session_id.as_deref() == Some(&session.id))
            {
                Self::record_notice(&mut room, events, "이미 연결된 세션입니다".into());
                return;
            }
            let model = session
                .model
                .unwrap_or_else(|| config::default_model(company).into());
            let effort = session.effort.unwrap_or_else(|| {
                config::efforts(company, &model)
                    .first()
                    .copied()
                    .unwrap_or("-")
                    .into()
            });
            let text = format!("{} 참여", room.add_participant(company, model, effort).name);
            let ai = room
                .participants
                .last_mut()
                .expect("participant just added");
            let id = ai.id;
            let sid = session.id.clone();
            ai.session_id = Some(session.id);
            ai.session_dir = foreign.clone();
            ai.guidance_pending = true;
            Self::record_notice(&mut room, events, text);
            self.save(&room, events);
            (id, sid, foreign.unwrap_or_else(|| self.workdir.clone()))
        };
        self.load_cached_commands(id, company, &workdir, events);
        self.warm_participant_commands(id, company, workdir, Some(session_id));
    }

    pub(super) fn replace_session(
        &mut self,
        id: u32,
        company: Company,
        session: HarnessSession,
        events: &mut Vec<Event>,
    ) {
        let session_dir = self.foreign_dir(session.cwd);
        let workdir = session_dir
            .clone()
            .unwrap_or_else(|| self.workdir.clone());
        let new_session_id = session.id.clone();
        {
            let shared_room = self.room.clone();
            let mut room = shared_room.lock().expect("room mutex poisoned");
            if room
                .participants
                .iter()
                .any(|ai| ai.company == company && ai.session_id.as_deref() == Some(&session.id))
            {
                Self::record_notice(&mut room, events, "이미 연결된 세션입니다".into());
                return;
            }
            let Some(ai) = room
                .participants
                .iter_mut()
                .find(|ai| ai.id == id && ai.company == company)
            else {
                Self::record_notice(&mut room, events, "세션을 불러올 참여자가 없습니다".into());
                return;
            };
            let short: String = session.id.chars().take(8).collect();
            let text = format!("{} 세션 불러옴: {short}", ai.name);
            if let Some(old) = ai.session_id.replace(session.id) {
                self.close_previous(id, old);
            }
            ai.session_dir = session_dir;
            ai.guidance_pending = true;
            ai.context_now = None;
            ai.context_max = None;
            self.previous_settings.remove(&id);
            Self::record_notice(&mut room, events, text);
            self.save(&room, events);
        }
        self.load_cached_commands(id, company, &workdir, events);
        self.warm_participant_commands(id, company, workdir, Some(new_session_id));
    }

    fn close_previous(&mut self, id: u32, old_session: String) {
        let backend = self.backend.clone();
        let previous = self.closing.remove(&id);
        let (finished, wait) = watch::channel(());
        tokio::spawn(async move {
            if let Some(mut previous) = previous {
                let _ = previous.changed().await;
            }
            backend.close(&old_session).await;
            drop(finished);
        });
        self.closing.insert(id, wait);
    }

    pub(super) fn check_google_models(
        &self,
        message: impl FnOnce(Result<Vec<String>, CliError>) -> TaskMsg + Send + 'static,
    ) -> JoinHandle<()> {
        let backend = self.backend.clone();
        let tasks = self.tasks.clone();
        tokio::spawn(async move {
            tokio::select! {
                result = backend.models(Company::Google) => {
                    let _ = tasks.send(message(result));
                }
                _ = tasks.closed() => {}
            }
        })
    }

    pub(super) fn finish_google_add(
        &mut self,
        result: Result<Vec<String>, CliError>,
        events: &mut Vec<Event>,
    ) {
        let (model, effort) = self.google_adds.pop_front().expect("pending Google add");
        if self.model_available(result, Company::Google, &model, "/add", events) {
            self.add_participant(Company::Google, &model, &effort, events);
        }
        if !self.google_adds.is_empty() {
            self.check_google_models(TaskMsg::GoogleAddChecked);
        }
    }

    pub(super) fn finish_google_model(
        &mut self,
        to: u32,
        model: String,
        result: Result<Vec<String>, CliError>,
        events: &mut Vec<Event>,
    ) {
        if self.model_available(result, Company::Google, &model, "/model", events) {
            self.change_setting(to, &Setting::Model(model), events);
        }
    }

    fn kick(&mut self, name: &str, events: &mut Vec<Event>) {
        let room = self.room.clone();
        let mut room = room.lock().expect("room mutex poisoned");
        let Some(ai) = room.find_by_name(name) else {
            Self::record_notice(&mut room, events, commands::usage("/kick"));
            return;
        };
        let id = ai.id;
        let session_id = ai.session_id.clone();
        self.remove_requests(
            |pending| pending.from == id
                || matches!(&pending.body, PendingBody::Forward(forward) if forward.job.to == id),
            events,
        );
        let active = self.running.remove(&id).map(|mut active| {
            active.task.abort();
            active.close_tools(id, Some("취소됨"), events);
            active.end_turn(id, events);
            active.task
        });
        if !self.attached.remove(&id)
            && let Some(session_id) = session_id
        {
            self.close_session(session_id, active);
        }
        self.closing.remove(&id);
        self.harness_commands.remove(&id);
        self.commands_warming.remove(&id);
        self.queues.remove(&id);
        self.previous_settings.remove(&id);
        room.kick(name).expect("participant was found");
        Self::record_notice(&mut room, events, format!("{name} 나감"));
        self.save(&room, events);
    }

    pub(super) fn clear(&mut self, id: u32, events: &mut Vec<Event>) {
        self.previous_settings.remove(&id);
        let room = self.room.clone();
        let mut room = room.lock().expect("room mutex poisoned");
        if let Some(ai) = room.participants.iter_mut().find(|ai| ai.id == id) {
            if let Some(session_id) = ai.session_id.take() {
                self.close_previous(id, session_id);
            }
            ai.session_dir = None;
            ai.context_now = None;
            ai.guidance_pending = false;
            ai.pending_notices.clear();
            let text = format!("{} 세션 새로 시작", ai.name);
            Self::record_notice(&mut room, events, text);
            self.save(&room, events);
        }
    }

    pub(super) fn change_setting(&mut self, id: u32, setting: &Setting, events: &mut Vec<Event>) {
        let mut room = self.room.lock().expect("room mutex poisoned");
        let Some(ai) = room.participants.iter_mut().find(|ai| ai.id == id) else {
            return;
        };
        let (model, effort, command) = match setting {
            Setting::Model(model) => {
                let effort = if ai.effort.is_empty() {
                    "-"
                } else {
                    &ai.effort
                };
                (model.as_str(), effort, "/model")
            }
            Setting::Effort(effort) => (ai.model.as_str(), effort.as_str(), "/effort"),
        };
        let Some(effort) = commands::normalize_effort(ai.company, model, effort) else {
            let choices = config::efforts(ai.company, model);
            let choices = if choices.is_empty() && ai.company == Company::Google {
                "-".to_owned()
            } else {
                choices.join(", ")
            };
            Self::record_notice(
                &mut room,
                events,
                format!("{} · 가능한 단계: {choices}", commands::usage(command)),
            );
            return;
        };
        let new_settings = SessionSettings {
            model: model.to_owned(),
            effort: effort.to_owned(),
        };
        if ai.session_id.is_some() && (ai.model != model || ai.effort != effort) {
            let previous = self
                .previous_settings
                .entry(id)
                .or_insert_with(|| SessionSettings {
                    model: ai.model.clone(),
                    effort: ai.effort.clone(),
                });
            if previous.model == model && previous.effort == effort {
                self.previous_settings.remove(&id);
            }
        }
        let status = match setting {
            Setting::Model(_) => format!("{} 모델: {model}", ai.name),
            Setting::Effort(requested) => format!("{} effort: {requested}", ai.name),
        };
        ai.model = new_settings.model;
        ai.effort = new_settings.effort;
        Self::record_notice(&mut room, events, status);
        self.save(&room, events);
    }

    pub(super) fn change_permission(&self, id: u32, mode: String, events: &mut Vec<Event>) {
        let mut room = self.room.lock().expect("room mutex poisoned");
        if let Some(ai) = room.participants.iter_mut().find(|ai| ai.id == id) {
            let text = format!("{} 권한 모드: {mode}", ai.name);
            ai.permission_mode = Some(mode);
            Self::record_notice(&mut room, events, text);
            self.save(&room, events);
        }
    }

    fn compact(&mut self, targets: Vec<u32>, summary: bool, events: &mut Vec<Event>) {
        let origin = self.take_origin();
        let jobs: Vec<_> = {
            let room = self.room.lock().expect("room mutex poisoned");
            targets
                .into_iter()
                .filter_map(|to| {
                    let ai = room.participants.iter().find(|ai| ai.id == to)?;
                    let (text, purpose) = if !summary && supports_native_compact(ai.company) {
                        ("/compact", Purpose::NativeCompact)
                    } else {
                        (config::SUMMARY_REQUEST, Purpose::AppSummary)
                    };
                    Some(Job {
                        to,
                        origin,
                        text: text.to_owned(),
                        purpose,
                        attachments: Vec::new(),
                    })
                })
                .collect()
        };
        for job in jobs {
            self.enqueue(job, None, events);
        }
    }

    pub(super) fn finish_native_compact(&self, id: u32, reply: CliReply, events: &mut Vec<Event>) {
        let mut room = self.room.lock().expect("room mutex poisoned");
        let ai = room
            .participants
            .iter_mut()
            .find(|ai| ai.id == id)
            .expect("known participant");
        if ai.session_id.is_none() && ai.company != Company::Anthropic {
            // The raw `/compact` started the session without guidance.
            ai.guidance_pending = true;
        }
        ai.session_id = Some(reply.session_id);
        ai.context_now = None;
        ai.context_max = reply.context_max.or(ai.context_max);
        let text = format!("{} 압축함", ai.name);
        Self::record_notice(&mut room, events, text);
        self.save(&room, events);
    }

    pub(super) fn finish_app_summary(
        &self,
        id: u32,
        reply: CliReply,
        previous: Option<SessionSettings>,
        events: &mut Vec<Event>,
    ) {
        let mut room = self.room.lock().expect("room mutex poisoned");
        let ai = room
            .participants
            .iter_mut()
            .find(|ai| ai.id == id)
            .expect("known participant");
        ai.session_id = None;
        ai.guidance_pending = false;
        ai.context_now = None;
        ai.pending_notices
            .insert(0, format!("[이전 대화 요약]\n{}", reply.text));
        let status = if previous.is_some() {
            format!("{} 세션을 새로 시작했습니다", ai.name)
        } else {
            format!("{} 압축함", ai.name)
        };
        room.push_ai(id, reply.text, Vec::new());
        if let Some(previous) = previous
            && let Some(crate::room::Message {
                kind: MessageKind::Ai { model, .. },
                ..
            }) = room.messages.last_mut()
        {
            *model = previous.model;
        }
        events.push(Event::Message(room.messages.len()));
        Self::record_notice(&mut room, events, status);
        self.save(&room, events);
    }
}
