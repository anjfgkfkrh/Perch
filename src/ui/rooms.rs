use std::path::Path;

use anyhow::Result;
use ratatui::{
    Frame,
    crossterm::event::{Event, KeyCode, KeyEventKind},
    layout::Rect,
    style::Modifier,
    text::Line,
    widgets::Paragraph,
};

use crate::{room::Room, store::Store, theme::Theme};

use super::{Keys, Screen, exits, logo, new_room_name, open_room, screen, status::truncate_line};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Open((Room, bool)),
    /// ESC: go back to the room the list was opened from, if any.
    Back,
    Quit,
}

/// Lets the user open a saved room or start a new one named after the launch folder.
pub(super) async fn choose(
    store: &Store,
    workdir: &Path,
    screen: &mut Screen,
    keys: &mut Keys,
) -> Result<Choice> {
    let rooms = store.list_rooms();
    let new_room = new_room_name(store, workdir);
    let items = std::iter::once(("새 방 만들기".into(), new_room.clone()))
        .chain(rooms.iter().map(|room| (room.clone(), String::new())))
        .collect::<Vec<_>>();
    let mut selected = 0;
    let mut error = String::new();
    loop {
        let theme = screen.theme.clone();
        screen
            .terminal
            .draw(|frame| draw_room_list(frame, &items, selected, &error, &theme))?;
        let Some(event) = keys.recv().await else {
            return Ok(Choice::Quit);
        };
        let Event::Key(key) = event? else { continue };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        if exits(key) {
            return Ok(Choice::Quit);
        }
        match key.code {
            KeyCode::Up => selected = selected.saturating_sub(1),
            KeyCode::Down => selected = (selected + 1).min(rooms.len()),
            KeyCode::Enter => {
                if selected == 0 {
                    return Ok(Choice::Open((Room::new(new_room), false)));
                }
                match open_room(store, &rooms[selected - 1]) {
                    Ok(room) => return Ok(Choice::Open(room)),
                    Err(failure) => error = failure.to_string(),
                }
            }
            KeyCode::Esc => return Ok(Choice::Back),
            _ => {}
        }
    }
}

fn draw_room_list(
    frame: &mut Frame<'_>,
    items: &[(String, String)],
    selected: usize,
    error: &str,
    theme: &Theme,
) {
    let area = frame.area();
    let show_error = !error.is_empty();
    let panel = screen::bottom_panel(area, items.len() + usize::from(show_error));
    logo::draw(
        frame,
        Rect {
            height: area.height.saturating_sub(panel.height + 1),
            ..area
        },
        0,
    );
    let inner = screen::draw_focus_box(
        frame,
        panel,
        theme.info,
        Line::styled("방 고르기", Modifier::BOLD),
    );
    let mut rows = screen::focus_choices(
        items,
        selected,
        inner.width,
        inner.height.saturating_sub(u16::from(show_error)),
        theme,
    );
    if show_error {
        let mut line = Line::styled(error.replace(['\r', '\n', '\t'], " "), theme.warning);
        truncate_line(&mut line, usize::from(inner.width));
        rows.push(line);
    }
    frame.render_widget(Paragraph::new(rows), inner);
    screen::draw_footer(
        frame,
        area,
        Line::styled(
            "↑↓ 이동 · Enter 열기 · Esc 돌아가기",
            Theme::dim(theme.status),
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn room_list_uses_bottom_box() {
        let mut terminal = Terminal::new(TestBackend::new(80, 25)).unwrap();
        let theme = Theme::default();
        let items = [
            ("새 방 만들기".into(), "project".into()),
            ("saved".into(), String::new()),
        ];
        terminal
            .draw(|frame| draw_room_list(frame, &items, 0, "열기 실패", &theme))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let row = |y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>();
        assert!(row(19).starts_with("╭─ 방 "));
        assert!(row(19).replace(' ', "").contains("방고르기"));
        assert!(row(20).contains("project"));
        assert_eq!(buffer[(2, 20)].symbol(), "▸");
        assert!(row(21).contains("saved"));
        assert_eq!(buffer[(2, 22)].fg, theme.warning);
        assert!(row(23).starts_with("╰─"));
        assert!(row(24).contains("Enter"));
        assert!(row(24).contains("Esc"));
    }
}
