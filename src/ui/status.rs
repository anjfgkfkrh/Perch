use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::{
    config::short_model,
    render::participant_color,
    room::{Mode, Room},
    text::{ellipsize, fitting_prefix},
    theme::Theme,
};

pub fn status_line(
    room: &Room,
    width: u16,
    busy: &[u32],
    waiting: &[u32],
    theme: &Theme,
) -> Line<'static> {
    let width = usize::from(width);
    let mode = match room.mode {
        Mode::Auto => "자동",
        Mode::Confirm => "확인",
    };
    let limit = room
        .limit
        .map_or_else(|| "무제한".to_owned(), |limit| format!("제한 {limit}"));
    let enabled = room.participants.iter().filter(|ai| ai.concise).count();
    let concise = if room.participants.is_empty() {
        if room.concise { "간결 · " } else { "" }
    } else if enabled == room.participants.len() {
        "간결 · "
    } else if enabled > 0 {
        "간결 일부 · "
    } else {
        ""
    };
    let settings = format!("[{mode} · {concise}{limit}]");
    let Some(remaining) = width.checked_sub(settings.width()) else {
        return Line::styled(ellipsize(&settings, width), Theme::dim(theme.status));
    };
    let mut spans = Vec::new();
    for (index, participant) in room.participants.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(" · "));
        }
        let dot = if waiting.contains(&participant.id) {
            "!"
        } else if busy.contains(&participant.id) {
            "◐"
        } else {
            "●"
        };
        let effort = if participant.effort.is_empty() {
            "-"
        } else {
            &participant.effort
        };
        spans.push(Span::styled(dot, participant_color(participant.id, theme)));
        spans.push(Span::raw(format!(
            " {}·{} {}/{}",
            short_model(&participant.model),
            effort,
            tokens(participant.context_now),
            tokens(participant.context_max),
        )));
    }
    let mut participants = Line::from(spans).style(ratatui::style::Style {
        fg: theme.status,
        ..Default::default()
    });
    truncate_line(&mut participants, remaining.saturating_sub(1));
    participants.push_span(" ".repeat(remaining - participants.width()));
    participants.push_span(settings);
    participants
}

pub(super) fn truncate_line(line: &mut Line<'_>, width: usize) {
    if line.width() <= width {
        return;
    }
    if width == 0 {
        line.spans.clear();
        return;
    }
    let mut available = width - 1;
    let mut end = 0;
    for span in &mut line.spans {
        let prefix = fitting_prefix(&span.content, available);
        available -= prefix.width();
        end += 1;
        if prefix.len() < span.content.len() {
            span.content = prefix.to_owned().into();
            break;
        }
    }
    line.spans.truncate(end);
    line.push_span("…");
}

fn tokens(count: Option<u64>) -> String {
    match count {
        None => "?".to_owned(),
        Some(count @ 0..=999) => count.to_string(),
        Some(count @ 1_000..=999_999) => format!("{}k", count / 1_000),
        Some(count) => {
            let whole = count / 1_000_000;
            let decimal = count / 100_000 % 10;
            if decimal == 0 {
                format!("{whole}M")
            } else {
                format!("{whole}.{decimal}M")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Company;

    fn status(room: &Room, width: u16) -> String {
        status_line(room, width, &[], &[], &Theme::default()).to_string()
    }

    #[test]
    fn status_dots_follow_state() {
        let theme = Theme::default();
        let mut room = Room::new("방");
        let idle = room.add_participant(Company::Anthropic, "opus", "").id;
        let busy = room.add_participant(Company::OpenAI, "gpt", "").id;
        let waiting = room.add_participant(Company::Google, "gemini", "").id;
        let line = status_line(&room, 100, &[busy, waiting], &[waiting], &theme);
        for (index, (id, dot)) in [(idle, "●"), (busy, "◐"), (waiting, "!")]
            .into_iter()
            .enumerate()
        {
            let span = &line.spans[index * 3];
            assert_eq!(span.content, dot);
            assert_eq!(span.style.fg, Some(participant_color(id, &theme)));
        }
        assert!(line.to_string().ends_with("[자동 · 간결 · 제한 3]"));
    }

    #[test]
    fn missing_effort_displays_dash() {
        let mut room = Room::new("방");
        room.add_participant(Company::Google, "gemini", "");
        assert!(status(&room, 60).starts_with("● gemini·- ?/?"));
    }

    #[test]
    fn token_counts_use_compact_units() {
        for (value, expected) in [
            (None, "?"),
            (Some(0), "0"),
            (Some(999), "999"),
            (Some(1_000), "1k"),
            (Some(12_999), "12k"),
            (Some(999_999), "999k"),
            (Some(1_000_000), "1M"),
            (Some(1_599_999), "1.5M"),
        ] {
            assert_eq!(tokens(value), expected);
        }
    }

    #[test]
    fn mode_and_limit_align_to_the_right() {
        let mut room = Room::new("room");
        let auto = status(&room, 30);
        assert_eq!(auto.trim_start(), "[자동 · 간결 · 제한 3]");
        assert_eq!(auto.width(), 30);
        room.mode = Mode::Confirm;
        room.limit = None;
        let confirm = status(&room, 30);
        assert_eq!(confirm.trim_start(), "[확인 · 간결 · 무제한]");
        assert_eq!(confirm.width(), 30);
    }

    #[test]
    fn settings_show_concise_and_unlimited() {
        let mut room = Room::new("room");
        assert_eq!(status(&room, 40).trim(), "[자동 · 간결 · 제한 3]");
        room.concise = false;
        room.mode = Mode::Confirm;
        room.limit = None;
        assert_eq!(status(&room, 40).trim(), "[확인 · 무제한]");
        room.add_participant(Company::Anthropic, "opus", "");
        room.add_participant(Company::OpenAI, "gpt", "");
        room.participants[0].concise = true;
        assert!(status(&room, 60).ends_with("[확인 · 간결 일부 · 무제한]"));
    }

    #[test]
    fn truncates_participants_before_settings() {
        let mut room = Room::new("room");
        room.add_participant(Company::Anthropic, "claude-opus-5-5", "high");
        room.participants[0].context_max = Some(1_000_000);
        room.add_participant(Company::OpenAI, "gpt-6", "low");
        assert!(status(&room, 80).starts_with("● opus-5.5·high ?/1M · ● gpt-6·low ?/?"));
        assert_eq!(status(&room, 29), "● opu… [자동 · 간결 · 제한 3]");
        assert!(status(&room, 5).width() <= 5);
    }
}
