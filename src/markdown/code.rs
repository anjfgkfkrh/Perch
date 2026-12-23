use std::sync::OnceLock;

use crate::theme::Theme as AppTheme;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme};
use syntect::parsing::SyntaxSet;

use super::StyledText;
use crate::text::fitting_prefix;

static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();

pub(super) fn render(
    raw: &str,
    language: &str,
    width: usize,
    base: Style,
    colors: &AppTheme,
) -> Vec<Line<'static>> {
    let mut background = base.bg(colors.code_background);
    if background.fg.is_none() {
        let color = colors
            .syntax_theme()
            .settings
            .foreground
            .unwrap_or(syntect::highlighting::Color::WHITE);
        background = background.fg(Color::Rgb(color.r, color.g, color.b));
    }
    let inset = usize::from(width >= 4);
    let inner = width - 2 * inset;
    let mut lines = Vec::new();
    if !language.is_empty() {
        lines.push(Line::from(Span::styled(
            fitting_prefix(language, inner).to_owned(),
            background.add_modifier(Modifier::DIM),
        )));
    }
    for row in styled_rows(raw, language, background, colors.syntax_theme()) {
        lines.extend(row.wrap(inner, false));
    }
    for line in &mut lines {
        let trailing = width - inset - line.width();
        if inset > 0 {
            line.spans.insert(0, Span::styled(" ", background));
        }
        if trailing > 0 {
            line.spans
                .push(Span::styled(" ".repeat(trailing), background));
        }
    }
    lines
}

fn styled_rows(raw: &str, language: &str, base: Style, theme: &Theme) -> Vec<StyledText> {
    let syntaxes = SYNTAXES.get_or_init(two_face::syntax::extra_newlines);
    let rows = || raw.lines().chain(raw.is_empty().then_some(""));
    if let Some(syntax) = syntaxes.find_syntax_by_token(language) {
        let mut highlighter = HighlightLines::new(syntax, theme);
        let highlighted = rows()
            .map(|row| {
                let line = format!("{}\n", row.replace('\t', "    "));
                let mut styled = StyledText::default();
                for (style, text) in highlighter.highlight_line(&line, syntaxes)? {
                    let color = style.foreground;
                    let mut style_for_span = base.fg(Color::Rgb(color.r, color.g, color.b));
                    for (font, modifier) in [
                        (FontStyle::BOLD, Modifier::BOLD),
                        (FontStyle::ITALIC, Modifier::ITALIC),
                    ] {
                        if style.font_style.contains(font) {
                            style_for_span = style_for_span.add_modifier(modifier);
                        }
                    }
                    styled.push(text.strip_suffix('\n').unwrap_or(text), style_for_span);
                }
                Ok(styled)
            })
            .collect::<Result<Vec<_>, syntect::Error>>();
        if let Ok(highlighted) = highlighted {
            return highlighted;
        }
    }
    rows()
        .map(|row| {
            let mut styled = StyledText::default();
            styled.push(&row.replace('\t', "    "), base);
            styled
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Company;
    use crate::markdown::{Theme, render};
    use crate::room::Room;
    use crate::{render::render_message, settings::Style as MessageStyle};

    fn theme() -> Theme {
        Theme {
            base: Style::new().fg(Color::White).bg(Color::Rgb(28, 38, 66)),
            accent: Color::Cyan,
            colors: Default::default(),
        }
    }

    #[test]
    fn light_code_block_uses_light_background() {
        let mut theme = theme();
        theme.base = Style::new();
        theme.colors = crate::theme::Theme::builtin(crate::theme::Base::Light).into();
        let lines = render("```rust\nfn work() {}\n```\n\n```\nplain\n```", 40, &theme);
        let keyword = lines
            .iter()
            .flat_map(|line| &line.spans)
            .find(|span| span.content == "fn")
            .unwrap();
        let plain = lines
            .iter()
            .flat_map(|line| &line.spans)
            .find(|span| span.content == "plain")
            .unwrap();
        let foreground = theme.colors.syntax_theme().settings.foreground.unwrap();
        assert_eq!(
            plain.style.fg,
            Some(Color::Rgb(foreground.r, foreground.g, foreground.b))
        );
        assert_eq!(plain.style.bg, Some(Color::Rgb(246, 246, 246)));
        assert_eq!(keyword.style.bg, plain.style.bg);
        assert_ne!(keyword.style.fg, plain.style.fg);
    }

    #[test]
    fn recognizes_syntax_names_and_extensions() {
        let syntaxes = SYNTAXES.get_or_init(two_face::syntax::extra_newlines);
        for token in ["rust", "RuSt", "rs", "py", "toml", "typescript"] {
            assert!(syntaxes.find_syntax_by_token(token).is_some(), "{token}");
        }
        assert!(syntaxes.find_syntax_by_token("unknown-language").is_none());
    }

    #[test]
    fn highlights_rust_keyword_using_only_themes_foreground_and_font() {
        let theme = theme();
        let lines = render("```RuSt extra\nfn work() {}\n```", 40, &theme);
        let keyword = lines
            .iter()
            .flat_map(|line| &line.spans)
            .find(|span| span.content == "fn")
            .unwrap();
        assert_ne!(keyword.style.fg, theme.base.fg);
        assert_eq!(keyword.style.bg, Some(AppTheme::default().code_background));
    }

    #[test]
    fn keeps_unknown_and_unlabeled_code_in_base_foreground() {
        let theme = theme();
        for language in ["unknown-language", ""] {
            let lines = render(&format!("```{language}\nfn work() {{}}\n```"), 40, &theme);
            assert!(
                lines
                    .iter()
                    .flat_map(|line| &line.spans)
                    .all(|span| span.style.fg == theme.base.fg)
            );
        }
    }

    #[test]
    fn fills_code_rows_and_keeps_all_characters_when_folding() {
        let body = "```RuSt extra\n    let 한글 = \"안녕\";x\n```";
        let lines = render(body, 8, &theme());
        let label = &lines[0].spans[1];
        assert_eq!(label.content, "RuSt");
        assert!(label.style.add_modifier.contains(Modifier::DIM));
        let mut code = String::new();
        for line in &lines[1..] {
            // The input ends with a non-space and all non-final rows fill the inner width.
            let row = line.to_string();
            code.push_str(row.strip_prefix(' ').unwrap().strip_suffix(' ').unwrap());
        }
        assert_eq!(code.trim_end(), "    let 한글 = \"안녕\";x");
        assert!(lines.iter().all(|line| line.width() == 8));
        assert!(
            lines
                .iter()
                .flat_map(|line| &line.spans)
                .all(|span| span.style.bg == Some(AppTheme::default().code_background))
        );
    }

    #[test]
    fn code_area_keeps_container_prefixes() {
        let mut room = Room::new("방");
        let id = room.add_participant(Company::Anthropic, "opus", "high").id;
        let no = room.push_ai(id, "before\n\n> - ```\n>   ab\n>   ```", vec![]);
        let lines = render_message(
            &room,
            room.message_by_no(crate::room::MessageRef::Ai(no)).unwrap(),
            MessageStyle::Box,
            50,
            crate::settings::Tools::Off,
            &Default::default(),
        );
        let code = lines
            .iter()
            .find(|line| line.to_string().contains("ab"))
            .unwrap();
        let prefix = &code.spans[1];
        assert_eq!(prefix.content, "│ • ");
        assert_eq!(prefix.style.bg, lines[1].spans[1].style.bg);
        assert_ne!(prefix.style.bg, Some(AppTheme::default().code_background));
        assert!(
            code.spans[2..code.spans.len() - 2]
                .iter()
                .all(
                    |span| span.style.bg == Some(AppTheme::default().code_background)
                        && span.style.add_modifier.contains(Modifier::DIM)
                )
        );
    }

    #[test]
    fn code_area_sets_its_own_foreground_in_styles_without_one() {
        let mut room = Room::new("방");
        let id = room.add_participant(Company::Anthropic, "opus", "high").id;
        let no = room.push_ai(id, "```rust\nfn work() {}\n```\n\n```\nplain\n```", vec![]);
        for style in [MessageStyle::Box, MessageStyle::Plain] {
            let lines = render_message(
                &room,
                room.message_by_no(crate::room::MessageRef::Ai(no)).unwrap(),
                style,
                40,
                crate::settings::Tools::Off,
                &Default::default(),
            );
            let code: Vec<_> = lines
                .iter()
                .flat_map(|line| &line.spans)
                .filter(|span| {
                    span.style.bg == Some(AppTheme::default().code_background)
                        && !span.content.trim().is_empty()
                })
                .collect();
            assert!(code.iter().any(|span| span.content == "rust"));
            assert!(code.iter().any(|span| span.content == "plain"));
            // A light-theme terminal's default foreground is dark, so the code area picks its own.
            assert!(code.iter().all(|span| span.style.fg.is_some()), "{style:?}");
        }
    }

    #[test]
    fn measures_first_code_block_render() {
        let theme = theme();
        let start = std::time::Instant::now();
        let lines = render(
            "```rust\nfn main() { println!(\"안녕\"); }\n```",
            80,
            &theme,
        );
        let elapsed = start.elapsed();
        assert_eq!(lines.len(), 2);
        println!("first code block render: {} µs", elapsed.as_micros());
    }
}
