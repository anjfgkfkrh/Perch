use crate::theme::Base;

pub(super) fn detect() -> Base {
    query_background()
        .or_else(|| {
            std::env::var("COLORFGBG")
                .ok()
                .as_deref()
                .and_then(colorfgbg)
        })
        .unwrap_or(Base::Dark)
}

fn colorfgbg(value: &str) -> Option<Base> {
    match value.rsplit(';').next()?.trim().parse::<u8>().ok()? {
        0..=6 | 8 => Some(Base::Dark),
        7 | 9..=15 => Some(Base::Light),
        _ => None,
    }
}

#[cfg(any(unix, test))]
fn osc11_reply(response: &[u8]) -> Option<Base> {
    let text = std::str::from_utf8(response).ok()?;
    let (_, color) = text.rsplit_once("\x1b]11;rgb:")?;
    let color = color
        .strip_suffix('\x07')
        .or_else(|| color.strip_suffix("\x1b\\"))?;
    let [red, green, blue] = color.split('/').collect::<Vec<_>>().try_into().ok()?;
    let linear = |component: &str| {
        if component.is_empty()
            || component.len() > 4
            || !component.bytes().all(|ch| ch.is_ascii_hexdigit())
        {
            return None;
        }
        let value = f64::from(u16::from_str_radix(component, 16).ok()?)
            / f64::from((1_u32 << (4 * component.len())) - 1);
        Some(if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        })
    };
    let luminance = 0.2126 * linear(red)? + 0.7152 * linear(green)? + 0.0722 * linear(blue)?;
    Some(if luminance < 0.5 {
        Base::Dark
    } else {
        Base::Light
    })
}

#[cfg(unix)]
fn query_background() -> Option<Base> {
    use std::time::{Duration, Instant};

    let mut tty = super::tty::Tty::open().ok()?;
    tty.send(b"\x1b]11;?\x07").ok()?;
    let deadline = Instant::now() + Duration::from_millis(200);
    let mut response = Vec::with_capacity(64);
    let mut byte = [0];
    while tty.read(deadline, &mut byte).ok()? != 0 {
        if response.len() >= 64 {
            response.remove(0);
        }
        response.push(byte[0]);
        if (byte[0] == b'\x07' || response.ends_with(b"\x1b\\"))
            && let Some(base) = osc11_reply(&response)
        {
            return Some(base);
        }
    }
    None
}

#[cfg(not(unix))]
fn query_background() -> Option<Base> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc11_reply_luminance() {
        assert_eq!(
            osc11_reply(b"\x1b]11;rgb:1111/2222/3333\x07"),
            Some(Base::Dark)
        );
        assert_eq!(
            osc11_reply(b"\x1b]11;rgb:eeee/dddd/ffff\x1b\\"),
            Some(Base::Light)
        );
        assert_eq!(osc11_reply(b"\x1b]11;rgb:ffff/nope/ffff\x07"), None);
    }

    #[test]
    fn colorfgbg_fallback() {
        for index in 0..=15 {
            let expected = if index <= 6 || index == 8 {
                Base::Dark
            } else {
                Base::Light
            };
            assert_eq!(colorfgbg(&format!("15;0;{index}")), Some(expected));
        }
        assert_eq!(colorfgbg("15;255"), None);
    }
}
