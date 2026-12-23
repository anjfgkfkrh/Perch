mod chat;
mod clipboard;
mod harness_menu;
mod history;
mod input;
mod keys;
mod logo;
mod logo_data;
mod palette;
mod paste;
mod picker;
mod requests;
mod rooms;
mod screen;
mod scroll;
mod status;
mod terminal_theme;
#[cfg(unix)]
mod tty;

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use ratatui::crossterm::event::{Event as TerminalEvent, KeyCode, KeyEventKind, KeyModifiers};
use tokio::{
    process::Command,
    sync::mpsc,
    time::{Instant, sleep_until},
};

use crate::{
    cli::CliBackend,
    config::{Company, cli_command, resume_arg},
    engine::{Cmd, Engine, Event},
    room::Room,
    store::{RoomFiles, Store},
};

use self::{
    chat::Chat,
    keys::{Keys, exits, read_keys},
    screen::Screen,
};

#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    New,
    List,
    Named(String),
}

pub async fn run(start: Start) -> Result<()> {
    // Each CLI works in the folder the app was launched from, and its rooms live there too.
    let workdir = std::env::current_dir().context("현재 폴더를 알 수 없습니다")?;
    let store = Store::from_env(&workdir)?;
    let mut screen = Screen::new()?;
    let detected = terminal_theme::detect();
    screen.enable_keyboard_enhancement()?;
    let mut keys = read_keys()?;
    keys.resume();
    let result = run_room(start, store, workdir, &mut screen, &mut keys, detected).await;
    keys.pause();
    result
}

async fn run_room(
    start: Start,
    store: Store,
    workdir: PathBuf,
    screen: &mut Screen,
    keys: &mut Keys,
    detected: crate::theme::DetectedTerminal,
) -> Result<()> {
    let settings = store.load_settings();
    let theme_name = crate::theme::selected_name(&settings.theme, detected.base);
    screen.theme = crate::theme::load(&store.themes_dir(), theme_name)
        .ok()
        .flatten()
        .unwrap_or_else(|| {
            crate::theme::Theme::builtin(match theme_name {
                "dark" => crate::theme::Base::Dark,
                "light" => crate::theme::Base::Light,
                _ => detected.base,
            })
        })
        .with_terminal_background(detected)
        .into();
    let mut start = start;
    // The room `/resume` left, so ESC on the room list goes back to it.
    let mut previous = None;
    loop {
        let (room, saved) = match std::mem::replace(&mut start, Start::List) {
            Start::New => (Room::new(new_room_name(&store, &workdir)), false),
            Start::Named(name) => open_room(&store, &name)?,
            Start::List => {
                let choice = rooms::choose(&store, &workdir, screen, keys).await?;
                match after_list(choice, previous.take()) {
                    Some(room) => room,
                    None => return Ok(()),
                }
            }
        };
        previous = run_chat(
            (room, saved),
            store.clone(),
            &workdir,
            screen,
            keys,
            detected,
        )
        .await?;
        if previous.is_none() {
            return Ok(());
        }
        screen.clear_history();
    }
}

/// The room to open after the room list: the chosen one, or on ESC the room it was opened from.
fn after_list(choice: rooms::Choice, previous: Option<(Room, bool)>) -> Option<(Room, bool)> {
    match choice {
        rooms::Choice::Open(room) => Some(room),
        rooms::Choice::Back => previous,
        rooms::Choice::Quit => None,
    }
}

async fn run_chat(
    (room, saved): (Room, bool),
    store: Store,
    workdir: &Path,
    screen: &mut Screen,
    keys: &mut Keys,
    detected: crate::theme::DetectedTerminal,
) -> Result<Option<(Room, bool)>> {
    let settings = store.load_settings();
    let displayed_through = room.messages.len();
    screen.history_width = screen.terminal.size()?.width;
    screen.history = scroll::History::default();
    screen.history(&room, settings.style, settings.tools, 0, displayed_through);
    let backend = Arc::new(CliBackend::default());
    let files = RoomFiles::shared(saved);
    let room_files = files.clone();
    let (commands, mut events, room) = Engine::spawn_with_files(
        backend.clone(),
        room,
        files.clone(),
        store.clone(),
        workdir.to_owned(),
    );
    let (model_updates, mut model_results) = mpsc::channel(3);
    let mut chat = Chat::new(
        (room.clone(), files),
        backend,
        model_updates,
        store,
        settings,
        detected,
        screen.theme.clone(),
    );
    // Keep receiving engine events when its command channel fills up.
    let mut pending = VecDeque::new();
    let mut deferred = VecDeque::new();
    let mut resize_at: Option<Instant> = None;
    loop {
        if resize_at.is_none() {
            chat.draw(screen)?;
        }
        let copy_deadline = chat.copy_deadline();
        tokio::select! {
            _ = sleep_until(resize_at.unwrap_or_else(Instant::now)), if resize_at.is_some() => {
                resize_at = None;
                screen.history_width = screen.terminal.size()?.width;
                chat.redraw(screen)?;
            }
            _ = sleep_until(copy_deadline.unwrap_or_else(Instant::now)), if copy_deadline.is_some() => {
                chat.expire_copy_notice();
            }
            terminal_event = keys.recv() => {
                let Some(terminal_event) = terminal_event else { break };
                match terminal_event? {
                    TerminalEvent::Key(key)
                        if key.kind == KeyEventKind::Press
                            && matches!(key.code, KeyCode::Char('v' | 'V'))
                            && key.modifiers == KeyModifiers::CONTROL =>
                    {
                        if chat.accepts_clipboard_image() {
                            keys.pause();
                            let image = clipboard::terminal_image();
                            keys.resume();
                            let image = clipboard::read_image(|| image, clipboard::local_image);
                            chat.clipboard_image(screen, image)?;
                        }
                    }
                    TerminalEvent::Key(key) if key.kind != KeyEventKind::Release => {
                        if exits(key) {
                            break;
                        }
                        if !chat.scroll_card(key)
                            && !screen.scroll_key(key)
                            && let Some(command) = chat.key(screen, key)?
                        {
                            pending.push_back(command);
                        }
                    }
                    TerminalEvent::Paste(text) => chat.paste(screen, text)?,
                    TerminalEvent::Resize(_, _) => {
                        resize_at = Some(Instant::now() + Duration::from_millis(100));
                    }
                    TerminalEvent::Mouse(mouse) => {
                        if let Some(text) = chat.mouse(screen, mouse) {
                            chat.copy_selection(screen, &text)?;
                        }
                    }
                    _ => {}
                }
            }
            event = async {
                match deferred.pop_front() {
                    Some(event) => Some(event),
                    None => events.recv().await,
                }
            } => {
                let Some(event) = event else { break };
                deferred.push_front(event);
                // Process one event plus up to 256 already queued without redrawing.
                const BATCH: usize = 257;
                while deferred.len() < BATCH {
                    let Ok(event) = events.try_recv() else { break };
                    deferred.push_back(event);
                }
                for _ in 0..BATCH {
                    let Some(event) = deferred.pop_front() else { break };
                    if event == Event::RoomList {
                        let room = room.lock().expect("room mutex poisoned").clone();
                        let saved = room_files.lock().expect("room files mutex poisoned").saved();
                        return Ok(Some((room, saved)));
                    }
                    if let Event::Attach { from, company, session_id, workdir } = event {
                        let name = room
                            .lock()
                            .expect("room mutex poisoned")
                            .name_of(from)
                            .map_or_else(|| from.to_string(), str::to_owned);
                        keys.pause();
                        screen.suspend()?;
                        let command = attach_command(company, &session_id, &workdir);
                        let result = run_attached(command, &mut events, &mut deferred).await;
                        screen.resume()?;
                        keys.resume();
                        resize_at = None;
                        chat.redraw(screen)?;
                        let notice = match result {
                            Ok(()) => format!("{name} 세션으로 돌아왔습니다"),
                            Err(error) => format!("/attach 실패: {}", format!("{error:#}").lines().collect::<Vec<_>>().join(" ")),
                        };
                        chat.system(screen, notice)?;
                        pending.push_front(Cmd::Detached(from));
                        break;
                    }
                    chat.event(screen, event)?;
                }
            }
            result = chat.session_result() => chat.update_sessions(result),
            Some((company, list)) = model_results.recv() => {
                chat.update_models(company, list);
            }
            permit = commands.reserve(), if !pending.is_empty() => {
                let Ok(permit) = permit else { break };
                permit.send(pending.pop_front().expect("pending command"));
            }
        }
    }
    Ok(None)
}

fn attach_command(company: Company, session_id: &str, workdir: &Path) -> Command {
    let mut command = Command::new(cli_command(company));
    command
        .args([resume_arg(company), session_id])
        .current_dir(workdir)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    command
}

async fn run_attached(
    mut command: Command,
    events: &mut mpsc::Receiver<Event>,
    deferred: &mut VecDeque<Event>,
) -> Result<()> {
    let program = command
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned();
    let mut child = command.spawn().with_context(|| format!("{program} 실행"))?;
    let status = loop {
        tokio::select! {
            status = child.wait() => break status?,
            // Keep draining the bounded channel so other participants can finish.
            Some(event) = events.recv() => deferred.push_back(event),
        }
    };
    ensure!(status.success(), "{program}: {status}");
    Ok(())
}

fn new_room_name(store: &Store, workdir: &Path) -> String {
    let folder = workdir.file_name().unwrap_or_default().to_string_lossy();
    store.new_room_name(&folder)
}

fn open_room(store: &Store, name: &str) -> Result<(Room, bool)> {
    Ok(match store.load(name)? {
        Some(room) => (room, true),
        None => (Room::new(name), false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esc_on_room_list_returns_to_the_room_it_came_from() {
        let room = (Room::new("방"), false);
        assert_eq!(
            after_list(rooms::Choice::Back, Some(room.clone())),
            Some(room.clone())
        );
        assert_eq!(after_list(rooms::Choice::Back, None), None);
        assert_eq!(after_list(rooms::Choice::Quit, Some(room.clone())), None);
        let other = (Room::new("다른 방"), true);
        assert_eq!(
            after_list(rooms::Choice::Open(other.clone()), Some(room)),
            Some(other)
        );
    }

    #[test]
    fn attach_command_per_company() {
        let workdir = Path::new("/tmp/perch");
        for (company, program, resume) in [
            (Company::Anthropic, "claude", "--resume"),
            (Company::OpenAI, "codex", "resume"),
            (Company::Google, "agy", "--conversation"),
        ] {
            let command = attach_command(company, "session-id", workdir);
            let command = command.as_std();
            assert_eq!(command.get_program(), program);
            assert!(command.get_args().eq([resume, "session-id"]));
            assert_eq!(command.get_current_dir(), Some(workdir));
        }
    }
}
