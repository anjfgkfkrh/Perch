use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const ARG_WIDTH: usize = 60;

pub(super) fn tool_label(name: &str, arg: Option<&str>) -> String {
    match arg {
        Some(arg) => format!("{name}({})", shorten(arg, "")),
        None => name.to_owned(),
    }
}

pub(super) fn shell_label(command: &str) -> String {
    let mut lines = command.lines();
    let first = lines.next().unwrap_or_default();
    let suffix = if lines.next().is_some() { " …" } else { "" };
    format!("$ {}", shorten(first, suffix))
}

pub(super) fn line_summary(text: &str) -> String {
    match text.lines().count() {
        0 => "완료".to_owned(),
        lines => format!("{lines}줄"),
    }
}

pub(super) fn exit_code_summary(code: i64) -> Option<String> {
    (code != 0).then(|| format!("종료 코드 {code}"))
}

fn shorten(arg: &str, suffix: &str) -> String {
    if arg.width() + suffix.width() <= ARG_WIDTH {
        return format!("{arg}{suffix}");
    }

    let suffix = if suffix.is_empty() { "…" } else { suffix };
    let limit = ARG_WIDTH - suffix.width();
    let mut width = 0;
    for (index, ch) in arg.char_indices() {
        width += ch.width().unwrap_or(0);
        if width > limit {
            return format!("{}{suffix}", &arg[..index]);
        }
    }
    format!("{arg}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_labels_truncate_by_display_width() {
        let wide = "한".repeat(29);
        assert_eq!(tool_label("Read", None), "Read");
        assert_eq!(
            tool_label("Read", Some(&format!("{wide}ab"))),
            format!("Read({wide}ab)")
        );
        assert_eq!(
            tool_label("Read", Some(&format!("{wide}abc"))),
            format!("Read({wide}a…)")
        );
    }

    #[test]
    fn shell_labels_show_the_first_line() {
        assert_eq!(shell_label("ls\n"), "$ ls");
        assert_eq!(shell_label("ls\r\npwd"), "$ ls …");
        let first = "a".repeat(61);
        assert_eq!(
            shell_label(&format!("{first}\npwd")),
            format!("$ {} …", &first[..58])
        );
    }

    #[test]
    fn summaries_count_lines() {
        assert_eq!(line_summary(""), "완료");
        assert_eq!(line_summary("one\n"), "1줄");
        assert_eq!(line_summary("one\n\n"), "2줄");
    }
}
