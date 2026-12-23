use ratatui::style::{Color, Modifier, Style as TextStyle};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::config::{AI_BLOCK_WIDTH_RATIO, BLOCK_WIDTH_RATIO, short_model};
use crate::markdown::{self, LinkMark};
use crate::room::{Message, MessageKind, Room, ToolKind, ToolLine};
use crate::theme::{Palette, Theme};
use std::sync::Arc;

use crate::settings::{Style, Tools};
use crate::text::{ellipsize, wrap};

const PLAIN_BAR: &str = "▌ ";
const PLAIN_BAR_NARROW: &str = "▌";
const PLAIN_RIGHT_BAR: &str = " ▐";
const PLAIN_RIGHT_BAR_NARROW: &str = "▐";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UserAnchor {
    pub line: usize,
    pub label: String,
    pub summary: String,
}

pub(crate) fn user_anchor(room: &Room, msg: &Message) -> Option<UserAnchor> {
    let MessageKind::User {
        no,
        targets,
        tagged,
    } = &msg.kind
    else {
        return None;
    };
    let recipients = user_recipients(room, targets, *tagged);
    let label = format!("#U{no} 나{recipients}");
    let summary = msg
        .body
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Some(UserAnchor {
        line: 0,
        label,
        summary,
    })
}

pub(crate) fn render_sticky_prompt(
    anchor: &UserAnchor,
    width: u16,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let width = usize::from(width);
    if width == 0 {
        return Vec::new();
    }
    let label_style = TextStyle::default()
        .fg(theme.user.header)
        .add_modifier(Modifier::BOLD);
    let mut spans = Vec::new();
    if anchor.summary.is_empty() || width < 10 {
        spans.push(Span::styled(ellipsize(&anchor.label, width), label_style));
    } else {
        let max_label = (width / 2).max(8).min(width);
        let label = ellipsize(&anchor.label, max_label);
        let used = label.width();
        spans.push(Span::styled(label, label_style));
        let sep = " · ";
        if used + sep.width() < width {
            spans.push(Span::styled(sep, Theme::dim(theme.status)));
            let remaining = width - used - sep.width();
            spans.push(Span::raw(ellipsize(&anchor.summary, remaining)));
        }
    }
    let rule = Line::styled(
        "─".repeat(width),
        TextStyle::default()
            .fg(theme.border)
            .add_modifier(Modifier::DIM),
    );
    vec![Line::from(spans), rule]
}

pub(crate) fn is_plain_gutter(span: &Span<'_>) -> bool {
    matches!(span.content.as_ref(), PLAIN_BAR | PLAIN_BAR_NARROW) && span.style.fg.is_some()
}

pub(crate) fn is_plain_right_gutter(span: &Span<'_>) -> bool {
    matches!(
        span.content.as_ref(),
        PLAIN_RIGHT_BAR | PLAIN_RIGHT_BAR_NARROW
    ) && span.style.fg.is_some()
}

pub fn render_message(
    room: &Room,
    msg: &Message,
    style: Style,
    term_width: u16,
    tools: Tools,
    theme: &Arc<Theme>,
) -> Vec<Line<'static>> {
    render_message_links(room, msg, style, term_width, tools, theme).0
}

pub fn render_message_links(
    room: &Room,
    msg: &Message,
    style: Style,
    term_width: u16,
    tools: Tools,
    theme: &Arc<Theme>,
) -> (Vec<Line<'static>>, Vec<LinkMark>) {
    let width = usize::from(term_width);
    match &msg.kind {
        MessageKind::User {
            no,
            targets,
            tagged,
        } => {
            let recipients: Vec<_> = targets
                .iter()
                .map(|id| (*id, room.name_of(*id).unwrap_or("?")))
                .collect();
            (
                render_user(*no, &recipients, *tagged, &msg.body, style, term_width, theme),
                Vec::new(),
            )
        }
        MessageKind::Ai {
            no,
            from,
            model,
            forward_to,
        } => {
            let name = format!("#{no} {}", room.name_of(*from).unwrap_or("?"));
            let targets: Vec<_> = forward_to
                .iter()
                .map(|id| (*id, room.name_of(*id).unwrap_or("?")))
                .collect();
            render_ai(
                AiBlock {
                    from: *from,
                    name: &name,
                    forward_to: &targets,
                    model,
                    body: &msg.body,
                    traces: msg
                        .tools
                        .iter()
                        .filter(|line| tools.shows(&line.kind))
                        .map(|line| (line, false)),
                    live: false,
                },
                style,
                term_width,
                theme,
            )
        }
        MessageKind::System => {
            let summary = msg.body.replace(['\r', '\n', '\t'], " ");
            let line =
                Line::styled(ellipsize(&summary, width), Theme::dim(theme.status)).centered();
            (vec![line, Line::default()], Vec::new())
        }
    }
}

pub(crate) fn user_recipients(room: &Room, targets: &[u32], tagged: bool) -> String {
    if targets.is_empty() {
        return String::new();
    }
    let recipients = targets
        .iter()
        .map(|id| {
            let name = room.name_of(*id).unwrap_or("?");
            if tagged {
                format!("@{name}")
            } else {
                name.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    if tagged {
        format!(" → {recipients}")
    } else {
        format!(" → 전원 ({recipients})")
    }
}

fn render_user(
    no: u32,
    targets: &[(u32, &str)],
    tagged: bool,
    body: &str,
    style: Style,
    term_width: u16,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let width = usize::from(term_width);
    let max_width = ((f64::from(term_width) * BLOCK_WIDTH_RATIO) as usize)
        .max(30)
        .min(width);
    let boxed = style == Style::Box && max_width >= 3;
    let padding = if boxed {
        if max_width >= 6 { 4 } else { 2 }
    } else {
        2.min(max_width.saturating_sub(1))
    };
    let (body_width, header_width) = if boxed {
        (max_width - padding, max_width.saturating_sub(6))
    } else {
        (max_width - padding, max_width - padding)
    };
    let mut rows: Vec<_> = wrap(body, body_width).into_iter().map(Line::raw).collect();
    let longest = rows.iter().map(Line::width).max().unwrap_or(0);
    let border = TextStyle::default().fg(theme.user.header);
    let surface = TextStyle::default().bg(theme.user_surface);
    if boxed {
        let header_spans = user_header_spans(no, targets, tagged, border, false, header_width, theme);
        let header_len: usize = header_spans.iter().map(Span::width).sum();
        let block_width = (longest + padding).max(header_len + 6).min(max_width);
        for row in &mut rows {
            row.style = surface.patch(row.style);
        }
        bordered(&header_spans, &mut rows, block_width, padding, border, true);
        indent_rows(&mut rows, width - block_width);
    } else {
        let bar_style = border.patch(surface);
        let header_style = border.add_modifier(Modifier::BOLD).patch(surface);
        let header_spans: Vec<_> =
            user_header_spans(no, targets, tagged, header_style, true, header_width, theme)
                .into_iter()
                .map(|span| Span::styled(span.content, surface.patch(span.style)))
                .collect();
        let header_len: usize = header_spans.iter().map(Span::width).sum();
        let content_width = longest.max(header_len.min(body_width));
        let right_pad = usize::from(padding + content_width < width);
        let prefix = match padding {
            0 => "",
            1 => PLAIN_BAR_NARROW,
            _ => PLAIN_BAR,
        };
        let block_width = (padding + content_width + right_pad).min(width);
        let inner_width = block_width.saturating_sub(padding);
        for row in &mut rows {
            row.style = surface.patch(row.style);
            let body_style = std::mem::take(&mut row.style);
            for span in &mut row.spans {
                span.style = body_style.patch(span.style);
            }
            let remaining = inner_width.saturating_sub(row.width());
            if remaining > 0 {
                row.spans.push(Span::styled(" ".repeat(remaining), body_style));
            }
            if !prefix.is_empty() {
                row.spans.insert(0, Span::styled(prefix, bar_style));
            }
        }
        let header_fill = inner_width.saturating_sub(header_len);
        let mut header_line = Vec::new();
        if !prefix.is_empty() {
            header_line.push(Span::styled(prefix, bar_style));
        }
        header_line.extend(header_spans);
        if header_fill > 0 {
            header_line.push(Span::styled(" ".repeat(header_fill), surface));
        }
        rows.insert(0, Line::from(header_line));
        let mut pad_spans = Vec::new();
        if !prefix.is_empty() {
            pad_spans.push(Span::styled(prefix, bar_style));
        }
        if inner_width > 0 {
            pad_spans.push(Span::styled(" ".repeat(inner_width), surface));
        }
        let pad_line = Line::from(pad_spans);
        rows.insert(0, pad_line.clone());
        rows.push(pad_line);
        indent_rows(&mut rows, width - block_width);
    }
    rows.push(Line::default());
    rows.push(Line::default());
    rows
}

pub(crate) struct AiBlock<'a, T> {
    pub from: u32,
    pub name: &'a str,
    pub forward_to: &'a [(u32, &'a str)],
    pub model: &'a str,
    pub body: &'a str,
    pub traces: T,
    pub live: bool,
}

pub(crate) fn render_ai<'a>(
    block: AiBlock<'a, impl IntoIterator<Item = (&'a ToolLine, bool)>>,
    style: Style,
    term_width: u16,
    theme: &Arc<Theme>,
) -> (Vec<Line<'static>>, Vec<LinkMark>) {
    let width = usize::from(term_width);
    let block_width = ((f64::from(term_width) * AI_BLOCK_WIDTH_RATIO) as usize)
        .min(width.saturating_sub(2))
        .max(30)
        .min(width);
    let boxed = style == Style::Box && block_width >= 3;
    let padding = if boxed {
        if block_width >= 6 { 4 } else { 2 }
    } else {
        2.min(block_width.saturating_sub(1))
    };
    let inner = block_width - padding;
    let color = participant_color(block.from, theme);
    let title = TextStyle::default().fg(color);
    let model = format!(" · {}", short_model(block.model));
    let mut rows: Vec<_> = block
        .traces
        .into_iter()
        .flat_map(|(line, running)| render_trace(line, running, inner, theme))
        .collect();
    let mut marks = Vec::new();
    if !block.body.is_empty() {
        let (body, mut body_marks) = markdown::render_links(
            block.body,
            inner,
            &markdown::Theme {
                base: TextStyle::default(),
                accent: color,
                colors: theme.clone(),
            },
        );
        let inset = if boxed { padding / 2 } else { padding };
        for mark in &mut body_marks {
            mark.line += rows.len() + 1;
            mark.column += inset;
        }
        rows.extend(body);
        marks = body_marks;
    }
    if block.live {
        rows.push(Line::styled(
            ellipsize("답하는 중… (ESC 취소)", inner),
            Theme::dim(theme.trace),
        ));
    }
    if boxed {
        let header = ai_header_spans(
            block.name,
            block.forward_to,
            &model,
            title,
            title,
            false,
            block_width.saturating_sub(6),
            theme,
        );
        bordered(&header, &mut rows, block_width, padding, title, false);
    } else {
        let header = ai_header_spans(
            block.name,
            block.forward_to,
            &model,
            title.add_modifier(Modifier::BOLD),
            Theme::dim(theme.status),
            true,
            inner,
            theme,
        );
        rows.insert(0, Line::from(header));
        bar_rows(&mut rows, padding, title);
    }
    rows.push(Line::default());
    rows.push(Line::default());
    (rows, marks)
}

fn render_trace(line: &ToolLine, running: bool, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut style = Theme::dim(theme.trace);
    let (prefix, text) = match line.kind {
        ToolKind::Tool => {
            let mut text = line.text.clone();
            if running {
                text.push_str("  ⋯");
            } else if let Some(result) = &line.result {
                text.push_str("  ⎿ ");
                text.push_str(result);
            }
            ("▸ ", text)
        }
        ToolKind::Thinking => {
            style = style.add_modifier(Modifier::ITALIC);
            ("생각: ", line.text.clone())
        }
        ToolKind::Commentary => ("", line.text.clone()),
        ToolKind::Status => {
            let text = format!("상태: {}", line.text.replace(['\r', '\n', '\t'], " "));
            return vec![Line::styled(ellipsize(&text, width), style)];
        }
    };
    let indent = prefix.width();
    if !prefix.is_empty() && width < indent + 2 {
        let mut rows = vec![Line::styled(ellipsize(prefix.trim_end(), width), style)];
        rows.extend(
            wrap(&text, width)
                .into_iter()
                .map(|row| Line::styled(row, style)),
        );
        return rows;
    }
    wrap(&text, width - indent)
        .into_iter()
        .enumerate()
        .map(|(index, row)| {
            let prefix = if index == 0 {
                prefix.to_owned()
            } else {
                " ".repeat(indent)
            };
            Line::styled(format!("{prefix}{row}"), style)
        })
        .collect()
}

fn ai_palette(from: u32, theme: &Theme) -> &Palette {
    &theme.ai[from.saturating_sub(1) as usize % theme.ai.len()]
}

pub(crate) fn participant_color(from: u32, theme: &Theme) -> Color {
    ai_palette(from, theme).header
}

fn user_header_spans(
    no: u32,
    targets: &[(u32, &str)],
    tagged: bool,
    header_style: TextStyle,
    bold_targets: bool,
    max_width: usize,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled(format!("#U{no} 나"), header_style)];
    if !targets.is_empty() {
        spans.push(Span::styled(
            if tagged { " → " } else { " → 전원 (" },
            header_style,
        ));
        for (index, &(id, name)) in targets.iter().enumerate() {
            if index > 0 {
                spans.push(Span::styled(", ", header_style));
            }
            let mut target_style = TextStyle::default().fg(participant_color(id, theme));
            if bold_targets {
                target_style = target_style.add_modifier(Modifier::BOLD);
            }
            let label = if tagged {
                format!("@{name}")
            } else {
                name.to_owned()
            };
            spans.push(Span::styled(label, target_style));
        }
        if !tagged {
            spans.push(Span::styled(")", header_style));
        }
    }
    truncate_spans(spans, max_width)
}

#[allow(clippy::too_many_arguments)]
fn ai_header_spans(
    name: &str,
    forward_to: &[(u32, &str)],
    model: &str,
    name_style: TextStyle,
    meta_style: TextStyle,
    bold_targets: bool,
    max_width: usize,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled(name.to_owned(), name_style)];
    if !forward_to.is_empty() {
        spans.push(Span::styled(" → ", meta_style));
        for (index, &(id, target)) in forward_to.iter().enumerate() {
            if index > 0 {
                spans.push(Span::styled(", ", meta_style));
            }
            let mut target_style = TextStyle::default().fg(participant_color(id, theme));
            if bold_targets {
                target_style = target_style.add_modifier(Modifier::BOLD);
            }
            spans.push(Span::styled(format!("@{target}"), target_style));
        }
    }
    spans.push(Span::styled(model.to_owned(), meta_style));
    truncate_spans(spans, max_width)
}

fn truncate_spans(spans: Vec<Span<'static>>, max_width: usize) -> Vec<Span<'static>> {
    let total: usize = spans.iter().map(Span::width).sum();
    if total <= max_width {
        return spans;
    }
    if max_width == 0 {
        return Vec::new();
    }
    let limit = max_width - 1;
    let mut used = 0;
    let mut out = Vec::new();
    let mut last_style = TextStyle::default();
    for span in spans {
        last_style = span.style;
        let mut text = String::new();
        for ch in span.content.chars() {
            let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + w > limit {
                if !text.is_empty() {
                    out.push(Span::styled(text, span.style));
                }
                out.push(Span::styled("…", span.style));
                return out;
            }
            used += w;
            text.push(ch);
        }
        if !text.is_empty() {
            out.push(Span::styled(text, span.style));
        }
    }
    out.push(Span::styled("…", last_style));
    out
}

fn bordered(
    header: &[Span<'static>],
    rows: &mut Vec<Line<'static>>,
    width: usize,
    padding: usize,
    border: TextStyle,
    right_align: bool,
) {
    let header_width: usize = header.iter().map(Span::width).sum();
    let top = if width >= 7 && header_width > 0 {
        let bars = "─".repeat(width - header_width - 5);
        let mut spans = Vec::with_capacity(header.len() + 2);
        if right_align {
            spans.push(Span::styled(format!("┌{bars} "), border));
            spans.extend(header.iter().cloned());
            spans.push(Span::styled(" ─┐", border));
        } else {
            spans.push(Span::styled("┌─ ", border));
            spans.extend(header.iter().cloned());
            spans.push(Span::styled(format!(" {bars}┐"), border));
        }
        Line::from(spans)
    } else {
        Line::styled(format!("┌{}┐", "─".repeat(width - 2)), border)
    };
    let (left, right) = if padding == 4 {
        ("│ ", " │")
    } else {
        ("│", "│")
    };
    let inner = width - padding;
    for row in rows.iter_mut() {
        let body_style = std::mem::take(&mut row.style);
        for span in &mut row.spans {
            span.style = body_style.patch(span.style);
        }
        let remaining = inner - row.width();
        if remaining > 0 {
            row.spans.push(Span::styled(" ".repeat(remaining), body_style));
        }
        row.spans.insert(0, Span::styled(left, border));
        row.spans.push(Span::styled(right, border));
    }
    rows.insert(0, top);
    rows.push(Line::styled(format!("└{}┘", "─".repeat(width - 2)), border));
}

fn bar_rows(rows: &mut [Line<'static>], padding: usize, bar_style: TextStyle) {
    let prefix = match padding {
        0 => return,
        1 => PLAIN_BAR_NARROW,
        _ => PLAIN_BAR,
    };
    let bar = Span::styled(prefix, bar_style);
    for row in rows {
        let body_style = std::mem::take(&mut row.style);
        for span in &mut row.spans {
            span.style = body_style.patch(span.style);
        }
        row.spans.insert(0, bar.clone());
    }
}

fn indent_rows(rows: &mut [Line<'static>], indent: usize) {
    if indent > 0 {
        let margin = Span::raw(" ".repeat(indent));
        for row in rows {
            row.spans.insert(0, margin.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Company;
    use ratatui::layout::Alignment;

    #[test]
    fn tool_rows_show_label_and_optional_result() {
        let theme = Theme::default();
        let mut tool = ToolLine {
            kind: ToolKind::Tool,
            text: "Read(a.txt)".into(),
            result: Some("2줄".into()),
        };
        let rows = render_trace(&tool, false, 40, &theme);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_string(), "▸ Read(a.txt)  ⎿ 2줄");
        assert_eq!(rows[0].style, Theme::dim(theme.trace));
        tool.result = None;
        assert_eq!(
            render_trace(&tool, false, 40, &theme)[0].to_string(),
            "▸ Read(a.txt)"
        );
        assert_eq!(
            render_trace(&tool, true, 40, &theme)[0].to_string(),
            "▸ Read(a.txt)  ⋯"
        );
    }

    #[test]
    fn commentary_wraps_words_and_indents_continuation_rows() {
        let commentary = ToolLine {
            kind: ToolKind::Commentary,
            text: "look at this file\nnext line".into(),
            result: None,
        };
        let rows = render_trace(&commentary, false, 10, &Theme::default());
        assert_eq!(
            rows.iter().map(Line::to_string).collect::<Vec<_>>(),
            ["look at", "this file", "next line"]
        );
        assert!(
            rows.iter()
                .all(|row| row.style.add_modifier.contains(Modifier::DIM))
        );
        let tool = ToolLine {
            kind: ToolKind::Tool,
            ..commentary
        };
        let rows = render_trace(&tool, false, 12, &Theme::default());
        assert_eq!(
            rows.iter().map(Line::to_string).collect::<Vec<_>>(),
            ["▸ look at", "  this file", "  next line"]
        );
    }

    #[test]
    fn tool_and_commentary_rows_fit_widths_zero_through_forty() {
        for kind in [ToolKind::Tool, ToolKind::Commentary] {
            let line = ToolLine {
                kind,
                text: "한글 👩‍🚀\nread a really long filename".into(),
                result: Some("두 줄".into()),
            };
            for width in 0..=40 {
                let rows = render_trace(&line, false, width, &Theme::default());
                assert!(rows.iter().all(|row| row.width() <= width));
            }
        }
    }

    #[test]
    fn thinking_and_status_line_shapes() {
        let theme = Theme::default();
        let mut line = ToolLine {
            kind: ToolKind::Thinking,
            text: "검토 중\n다음 줄".into(),
            result: None,
        };
        let thinking = render_trace(&line, false, 30, &theme);
        assert_eq!(thinking[0].to_string(), "생각: 검토 중");
        assert_eq!(thinking[1].to_string(), "      다음 줄");
        assert!(thinking.iter().all(|row| {
            row.style
                .add_modifier
                .contains(Modifier::DIM | Modifier::ITALIC)
        }));
        line.kind = ToolKind::Status;
        let status = render_trace(&line, false, 15, &theme);
        assert_eq!(status.len(), 1);
        assert!(status[0].to_string().starts_with("상태: "));
        assert!(status[0].to_string().ends_with('…'));
        assert!(status[0].style.add_modifier.contains(Modifier::DIM));
    }

    #[test]
    fn tool_lines_render_inside_box() {
        let room = room_with_tool();
        let message = &room.messages[0];
        let hidden = render_message(&room, message, Style::Box, 40, Tools::Off, &Arc::default());
        let shown = render_message(&room, message, Style::Box, 40, Tools::On, &Arc::default());
        assert_eq!(shown[0], hidden[0]);
        assert!(shown[1].to_string().starts_with("│ ▸ Read(a.txt)"));
        assert!(shown[1].to_string().ends_with(" │"));
        assert_eq!(&shown[2..], &hidden[1..]);
    }

    fn room_with_tool() -> Room {
        let mut room = Room::new("방");
        let from = room.add_participant(Company::Anthropic, "opus", "high").id;
        room.push_ai(from, "**답변**", vec![]);
        room.messages[0].tools.push(ToolLine {
            kind: ToolKind::Tool,
            text: "Read(a.txt)".into(),
            result: None,
        });
        room
    }

    #[test]
    fn plain_ai_block_matches_preview() {
        let room = room_with_tool();
        let theme = Arc::new(Theme::default());
        let rows = render_message(
            &room,
            &room.messages[0],
            Style::Plain,
            40,
            Tools::On,
            &theme,
        );
        assert_eq!(
            rows.iter().map(Line::to_string).collect::<Vec<_>>(),
            ["▌ #1 claude · opus", "▌ ▸ Read(a.txt)", "▌ 답변", "", ""]
        );
        assert_eq!(
            rows[0].spans[0].style,
            TextStyle::default().fg(theme.ai[0].header)
        );
        assert_eq!(
            rows[0].spans[1].style,
            TextStyle::default()
                .fg(theme.ai[0].header)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(rows[0].spans[2].style, Theme::dim(theme.status));
        assert_eq!(
            rows[1].spans[0].style,
            TextStyle::default().fg(theme.ai[0].header)
        );
        assert_eq!(rows[1].spans[1].style, Theme::dim(theme.trace));
    }

    #[test]
    fn parses_each_block_style() {
        assert_eq!("box".parse::<Style>().unwrap(), Style::Box);
        assert_eq!("plain".parse::<Style>().unwrap(), Style::Plain);
        for invalid in ["a", "b", "c", "d"] {
            assert!(invalid.parse::<Style>().is_err());
        }
    }

    #[test]
    fn user_header_shows_recipients() {
        let mut room = Room::new("방");
        let claude = room.add_participant(Company::Anthropic, "opus", "high").id;
        let gpt = room.add_participant(Company::OpenAI, "gpt-6", "high").id;
        for (targets, tagged, header) in [
            (vec![claude, gpt], false, "#U1 나 → 전원 (claude, gpt)"),
            (vec![gpt, claude], true, "#U2 나 → @gpt, @claude"),
            (vec![], false, "#U3 나"),
        ] {
            room.push_user("질문", targets.clone(), tagged);
            for style in [Style::Box, Style::Plain] {
                let theme = Arc::default();
                let lines = render_message(
                    &room,
                    room.messages.last().unwrap(),
                    style,
                    80,
                    Tools::On,
                    &theme,
                );
                let header_row = if style == Style::Plain { 1 } else { 0 };
                assert!(
                    lines[header_row].to_string().contains(header),
                    "{:?}",
                    lines[header_row]
                );
                for &id in &targets {
                    let name = room.name_of(id).unwrap();
                    let label = if tagged {
                        format!("@{name}")
                    } else {
                        name.to_owned()
                    };
                    let span = lines[header_row]
                        .spans
                        .iter()
                        .find(|span| span.content == label)
                        .unwrap();
                    assert_eq!(span.style.fg, Some(participant_color(id, &theme)));
                }
            }
        }
    }

    #[test]
    fn user_block_shrinks_to_longest_line() {
        let mut room = Room::new("방");
        room.push_user("가나다라마바사\n짧음", vec![], false);
        for style in [Style::Box, Style::Plain] {
            let rows = render_message(
                &room,
                &room.messages[0],
                style,
                50,
                Tools::Off,
                &Arc::default(),
            );
            assert_eq!(rows[0].width(), 50);
            let body_offset = if style == Style::Plain { 2 } else { 1 };
            let long = rows[body_offset].to_string();
            let short = rows[body_offset + 1].to_string();
            let start = long.find("가나다라마바사").unwrap();
            assert_eq!(short.find("짧음"), Some(start));
            let right_border = if style == Style::Box { " │" } else { " " };
            assert_eq!(
                long[..start].width() + "가나다라마바사".width() + right_border.width(),
                50
            );
            assert!(long.ends_with(&format!("가나다라마바사{right_border}")));
            if style == Style::Plain {
                assert!(long[..start].ends_with("▌ "));
            }
            assert_eq!(rows.last().unwrap().width(), 0);
        }
    }

    #[test]
    fn ai_block_is_wider_than_user_block() {
        let mut room = Room::new("방");
        let id = room.add_participant(Company::Anthropic, "opus", "").id;
        room.push_user("x".repeat(100), vec![id], false);
        room.push_ai(id, "답변", vec![]);
        for (width, ai_width, user_width) in [(100, 95, 80), (40, 38, 32), (20, 20, 20)] {
            let user = render_message(
                &room,
                &room.messages[0],
                Style::Box,
                width,
                Tools::Off,
                &Arc::default(),
            );
            let ai = render_message(
                &room,
                &room.messages[1],
                Style::Box,
                width,
                Tools::Off,
                &Arc::default(),
            );
            assert_eq!(ai[1].width(), ai_width);
            assert_eq!(user[1].width(), usize::from(width));
            assert_eq!(
                user[1].to_string().find('│'),
                Some(usize::from(width) - user_width)
            );
        }
    }

    #[test]
    fn headers_use_current_names_short_models_and_forwarding_direction() {
        let mut room = Room::new("방");
        let from = room
            .add_participant(Company::Anthropic, "claude-opus-5-5", "high")
            .id;
        let to = room.add_participant(Company::OpenAI, "gpt-6", "medium").id;
        let no = room.push_ai(from, "답변", vec![to]);
        let msg = room.message_by_no(crate::room::MessageRef::Ai(no)).unwrap();
        let initial = render_message(&room, msg, Style::Box, 80, Tools::Off, &Arc::default());
        assert!(
            initial[0]
                .to_string()
                .contains("┌─ #1 claude → @gpt · opus-5.5 ")
        );

        room.rename("claude", "발신").unwrap();
        room.rename("gpt", "수신").unwrap();
        room.kick("수신").unwrap();
        let msg = room.message_by_no(crate::room::MessageRef::Ai(no)).unwrap();
        let theme = Arc::new(Theme::default());
        for style in [Style::Box, Style::Plain] {
            let lines = render_message(&room, msg, style, 80, Tools::Off, &theme);
            assert!(lines[0].to_string().contains("#1 발신 → @수신 · opus-5.5"));
            let sender = lines[0]
                .spans
                .iter()
                .find(|span| span.content == "#1 발신")
                .unwrap();
            let target = lines[0]
                .spans
                .iter()
                .find(|span| span.content == "@수신")
                .unwrap();
            assert_eq!(sender.style.fg, Some(participant_color(from, &theme)));
            assert_eq!(target.style.fg, Some(participant_color(to, &theme)));
            assert_ne!(sender.style.fg, target.style.fg);
        }
    }

    #[test]
    fn plain_wraps_users_and_system_lines_are_centered_and_dim() {
        let mut room = Room::new("방");
        let no = room.push_user("한글 abcdef", vec![], false);
        room.push_system("아주 긴 시스템 알림");
        let plain = render_message(
            &room,
            room.message_by_no(crate::room::MessageRef::User(no))
                .unwrap(),
            Style::Plain,
            8,
            Tools::Off,
            &Arc::default(),
        );
        assert_eq!(plain[0].width(), 8);
        assert_eq!(plain[0].to_string(), "▌       ");
        assert_eq!(plain[2].to_string(), "▌ 한글  ");
        assert_eq!(plain[3].to_string(), "▌ abcdef");
        assert_eq!(plain[4].to_string(), "▌       ");
        assert_eq!(plain[5].width(), 0);
        assert_eq!(plain[6].width(), 0);

        // Plain user header has no top horizontal rule, left bar, vertical padding rows, and dynamic surface background only to the right of the bar.
        let wide_plain = render_message(
            &room,
            room.message_by_no(crate::room::MessageRef::User(no))
                .unwrap(),
            Style::Plain,
            30,
            Tools::Off,
            &Arc::default(),
        );
        assert_eq!(wide_plain[0].width(), 30);
        assert_eq!(wide_plain[1].width(), 30);
        assert!(!wide_plain[1].to_string().contains('─'));
        assert!(wide_plain[1].to_string().trim_start().starts_with("▌ #U1 나"));
        let dark = Theme::builtin(crate::theme::Base::Dark);
        assert_eq!(wide_plain[2].spans[0].style.bg, None);
        assert!(
            wide_plain[2].spans[1..]
                .iter()
                .all(|span| span.style.bg == Some(dark.user_surface))
        );

        for style in [Style::Box, Style::Plain] {
            let lines = render_message(
                &room,
                &room.messages[1],
                style,
                7,
                Tools::Off,
                &Arc::default(),
            );
            assert_eq!(lines.len(), 2);
            assert_eq!(lines[0].alignment, Some(Alignment::Center));
            assert!(lines[0].style.add_modifier.contains(Modifier::DIM));
            assert_eq!(lines[0].to_string(), "아주 …");
        }
    }

    #[test]
    fn narrow_terminals_keep_all_rows_within_width() {
        let mut room = Room::new("방");
        let id = room
            .add_participant(Company::Anthropic, "claude-opus-5-5", "high")
            .id;
        let no = room.push_ai(id, "안녕 👩‍🚀\n반갑습니다", vec![]);
        let message = room.message_by_no(crate::room::MessageRef::Ai(no)).unwrap();
        for width in 0..=10 {
            for style in [Style::Box, Style::Plain] {
                let lines =
                    render_message(&room, message, style, width, Tools::Off, &Arc::default());
                assert!(lines.iter().all(|line| line.width() <= usize::from(width)));
            }
        }
    }

    #[test]
    fn styles_only_ai_bodies_in_every_shape() {
        let mut room = Room::new("방");
        let id = room.add_participant(Company::Anthropic, "opus", "high").id;
        let body = "# 제목\n\n**답변**과 `code`";
        let ai = room.push_ai(id, body, vec![]);
        let user = room.push_user(body, vec![], false);
        room.push_system(body);
        let message = room.message_by_no(crate::room::MessageRef::Ai(ai)).unwrap();
        for shape in [Style::Box, Style::Plain] {
            let ai_rows = render_message(&room, message, shape, 50, Tools::Off, &Arc::default());
            let heading = ai_rows[1]
                .spans
                .iter()
                .find(|span| span.content == "제목")
                .unwrap();
            assert_eq!(heading.style.fg, Some(Theme::default().ai[0].header));
            assert!(
                heading
                    .style
                    .add_modifier
                    .contains(Modifier::BOLD | Modifier::UNDERLINED)
            );
            assert!(
                ai_rows
                    .iter()
                    .any(|line| line.to_string().contains("답변과 code"))
            );
            let user_rows = render_message(
                &room,
                room.message_by_no(crate::room::MessageRef::User(user))
                    .unwrap(),
                shape,
                50,
                Tools::Off,
                &Arc::default(),
            );
            assert!(
                user_rows
                    .iter()
                    .any(|line| line.to_string().contains("**답변**과 `code`"))
            );
            let system_rows = render_message(
                &room,
                room.messages.last().unwrap(),
                shape,
                50,
                Tools::Off,
                &Arc::default(),
            );
            assert_eq!(system_rows[0].to_string(), "# 제목  **답변**과 `code`");
        }
        assert_eq!(message.body, body);
    }

    #[test]
    fn mixed_markdown_fits_every_shape_at_widths_zero_through_forty() {
        let mut room = Room::new("방");
        let id = room.add_participant(Company::Anthropic, "opus", "high").id;
        let body = "# 한글 👩‍🚀\n\n83. **긴 항목**\n    - 하위\n\n> > 인용 *이모지* 🛠️\n\n---\n\n```\n    한글\t👩‍🚀\n```";
        let no = room.push_ai(id, body, vec![]);
        let message = room.message_by_no(crate::room::MessageRef::Ai(no)).unwrap();
        for width in 0..=40 {
            for shape in [Style::Box, Style::Plain] {
                let lines =
                    render_message(&room, message, shape, width, Tools::Off, &Arc::default());
                assert!(
                    lines.iter().all(|line| line.width() <= usize::from(width)),
                    "{shape:?} at {width}"
                );
            }
        }
    }
}
