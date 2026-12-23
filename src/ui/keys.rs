use std::{
    io,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

use anyhow::{Context, Result};
use ratatui::crossterm::event::{self, Event as TerminalEvent, KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc;

#[derive(Default)]
struct ReaderState {
    paused: bool,
    idle: bool,
    closed: bool,
}

type ReaderControl = Arc<(Mutex<ReaderState>, Condvar)>;

pub(super) struct Keys {
    receiver: mpsc::Receiver<io::Result<TerminalEvent>>,
    control: ReaderControl,
    reader: Option<JoinHandle<()>>,
}

pub(super) fn read_keys() -> Result<Keys> {
    Keys::start(|| match event::poll(Duration::from_millis(50)) {
        Ok(true) => Some(event::read()),
        Ok(false) => None,
        Err(error) => Some(Err(error)),
    })
}

impl Keys {
    fn start(
        mut poll: impl FnMut() -> Option<io::Result<TerminalEvent>> + Send + 'static,
    ) -> Result<Self> {
        let (sender, receiver) = mpsc::channel(32);
        let control = Arc::new((
            Mutex::new(ReaderState {
                paused: true,
                ..ReaderState::default()
            }),
            Condvar::new(),
        ));
        let reader_control = control.clone();
        let reader = thread::Builder::new()
            .name("terminal events".into())
            .spawn(move || {
                let (state, changed) = &*reader_control;
                let mut pending = None;
                loop {
                    let mut state = state.lock().expect("key reader lock");
                    while state.paused && !state.closed {
                        state.idle = true;
                        changed.notify_all();
                        state = changed.wait(state).expect("key reader lock");
                    }
                    if state.closed {
                        break;
                    }
                    state.idle = false;
                    drop(state);

                    if let Some(event) = pending.take().or_else(&mut poll) {
                        let failed = event.is_err();
                        match sender.try_send(event) {
                            Ok(()) if failed => break,
                            Ok(()) => {}
                            Err(mpsc::error::TrySendError::Closed(_)) => break,
                            Err(mpsc::error::TrySendError::Full(event)) => {
                                pending = Some(event);
                                thread::sleep(Duration::from_millis(5));
                            }
                        }
                    }
                }
                state.lock().expect("key reader lock").closed = true;
                changed.notify_all();
            })
            .context("키 입력 스레드를 시작할 수 없습니다")?;
        Ok(Self {
            receiver,
            control,
            reader: Some(reader),
        })
    }

    pub(super) async fn recv(&mut self) -> Option<io::Result<TerminalEvent>> {
        self.receiver.recv().await
    }

    pub(super) fn pause(&self) {
        let (state, changed) = &*self.control;
        let mut state = state.lock().expect("key reader lock");
        state.paused = true;
        while !state.idle && !state.closed {
            state = changed.wait(state).expect("key reader lock");
        }
    }

    pub(super) fn resume(&self) {
        let (state, changed) = &*self.control;
        state.lock().expect("key reader lock").paused = false;
        changed.notify_all();
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        let (state, changed) = &*self.control;
        state.lock().expect("key reader lock").closed = true;
        changed.notify_all();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

pub(super) fn exits(key: KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('c' | 'd' | 'C' | 'D'))
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn paused_reader_does_not_read() {
        let (polled, observations) = mpsc::channel();
        let keys = Keys::start(move || {
            let _ = polled.send(());
            thread::sleep(Duration::from_millis(2));
            None
        })
        .unwrap();
        keys.resume();
        observations.recv_timeout(Duration::from_secs(1)).unwrap();
        keys.pause();
        while observations.try_recv().is_ok() {}
        assert!(
            observations
                .recv_timeout(Duration::from_millis(30))
                .is_err()
        );
        keys.resume();
        observations.recv_timeout(Duration::from_secs(1)).unwrap();
    }
}
