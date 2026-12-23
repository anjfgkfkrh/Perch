use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};

use crate::{cli::sessions::display_time, room::Room, store::Store};

pub(super) fn paths(text: &str) -> Option<Vec<PathBuf>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(open) if open == ch => quote = None,
            Some('\'') => word.push(ch),
            _ if ch == '\\'
                && chars.peek().is_some_and(|next| {
                    next.is_whitespace() || matches!(next, '\\' | '\'' | '"')
                }) =>
            {
                word.push(chars.next()?)
            }
            Some(_) => word.push(ch),
            None if matches!(ch, '\'' | '"') => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            None => word.push(ch),
        }
    }
    if quote.is_some() {
        return None;
    }
    if !word.is_empty() {
        words.push(word);
    }
    if words.is_empty() {
        return None;
    }
    words
        .into_iter()
        .map(|word| {
            let path = if let Some(uri) = word.strip_prefix("file://") {
                file_uri(uri)?
            } else {
                PathBuf::from(word)
            };
            path.is_file()
                .then(|| std::path::absolute(path).ok())
                .flatten()
        })
        .collect()
}

fn file_uri(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("localhost").unwrap_or(uri);
    if !path.starts_with('/') || path.contains(['?', '#']) {
        return None;
    }
    let mut bytes = path.as_bytes().iter().copied();
    let mut decoded = Vec::with_capacity(path.len());
    while let Some(byte) = bytes.next() {
        let byte = if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            (high * 16 + low) as u8
        } else {
            byte
        };
        decoded.push(byte);
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(PathBuf::from(std::ffi::OsString::from_vec(decoded)))
    }
    #[cfg(not(unix))]
    {
        Some(PathBuf::from(String::from_utf8(decoded).ok()?))
    }
}

pub(super) fn reserve(store: &Store, room: &mut Room, count: usize, saved: bool) -> Result<u64> {
    let previous = room.last_input_token;
    room.last_input_token = previous
        .checked_add(count as u64)
        .context("입력 토큰 번호가 소진되었습니다")?;
    if saved && let Err(error) = store.save(room) {
        room.last_input_token = previous;
        return Err(error);
    }
    Ok(previous + 1)
}

pub(super) fn image_destination(directory: &Path, number: u64, extension: &str) -> Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let stamp = display_time(seconds)
        .trim_end_matches('Z')
        .replace(['-', ':'], "")
        .replace(' ', "-");
    Ok(std::path::absolute(directory.join(format!(
        "{stamp}{:02}-{number}.{extension}",
        seconds % 60
    )))?)
}
