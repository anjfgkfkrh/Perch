use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(crate) fn ellipsize(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    format!("{}…", fitting_prefix(text, width - 1))
}

pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    for paragraph in text.split('\n') {
        let paragraph = paragraph.strip_suffix('\r').unwrap_or(paragraph);
        let paragraph = paragraph.replace('\t', "    ");
        if width == 0 || paragraph.is_empty() {
            rows.push(String::new());
            continue;
        }

        let mut rest = paragraph.as_str();
        while !rest.is_empty() {
            let prefix = fitting_prefix(rest, width);
            if prefix.len() == rest.len() {
                rows.push(prefix.to_owned());
                break;
            }
            if prefix.is_empty() {
                // A single wide character cannot be drawn in one column.
                rows.push("…".to_owned());
                rest = &rest[rest.chars().next().unwrap().len_utf8()..];
                continue;
            }

            let next = &rest[prefix.len()..];
            let trimmed = prefix.trim_end();
            if next.starts_with(char::is_whitespace)
                || (!trimmed.is_empty() && trimmed.len() < prefix.len())
            {
                let line = if trimmed.is_empty() { prefix } else { trimmed };
                rows.push(line.to_owned());
                rest = next.trim_start_matches(char::is_whitespace);
            } else if let Some(space) = trimmed.rfind(char::is_whitespace)
                && !prefix[..space].trim().is_empty()
            {
                rows.push(prefix[..space].trim_end().to_owned());
                rest = rest[space..].trim_start_matches(char::is_whitespace);
            } else {
                rows.push(prefix.to_owned());
                rest = next;
            }
        }
    }
    rows
}

pub(crate) fn fitting_prefix(text: &str, width: usize) -> &str {
    let mut columns = 0;
    let mut end = text.len();
    for (index, ch) in text.char_indices() {
        columns += ch.width().unwrap_or(0);
        if columns > width {
            columns = text[..index + ch.len_utf8()].width();
            if columns > width {
                end = index;
                break;
            }
        }
    }

    while text[..end].width() > width {
        end = text[..end].char_indices().next_back().unwrap().0;
    }
    &text[..end]
}

#[cfg(test)]
mod wrap_tests {
    use super::wrap;

    #[test]
    fn wrap_counts_wide_characters_and_breaks_at_spaces() {
        assert_eq!(wrap("안녕 친구야", 6), ["안녕", "친구야"]);
        assert_eq!(wrap("well spaced words", 11), ["well spaced", "words"]);
    }

    #[test]
    fn wrap_splits_long_words_at_character_boundaries() {
        assert_eq!(wrap("가나다라마바사", 4), ["가나", "다라", "마바", "사"]);
        assert_eq!(wrap("abcd abcdef", 4), ["abcd", "abcd", "ef"]);
        assert_eq!(wrap("가a", 1), ["…", "a"]);
    }

    #[test]
    fn wrap_preserves_explicit_newlines_and_indentation() {
        assert_eq!(
            wrap("  첫 줄\r\n\n둘째 줄\n", 10),
            ["  첫 줄", "", "둘째 줄", ""]
        );
    }
}
