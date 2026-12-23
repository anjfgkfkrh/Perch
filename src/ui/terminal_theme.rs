use crate::theme::{Base, DetectedTerminal};

pub(super) fn detect() -> DetectedTerminal {
    query_background()
        .or_else(|| {
            std::env::var("COLORFGBG")
                .ok()
                .as_deref()
                .and_then(colorfgbg)
                .map(DetectedTerminal::from_base)
        })
        .unwrap_or_else(|| DetectedTerminal::from_base(Base::Dark))
}

fn colorfgbg(value: &str) -> Option<Base> {
    match value.rsplit(';').next()?.trim().parse::<u8>().ok()? {
        0..=6 | 8 => Some(Base::Dark),
        7 | 9..=15 => Some(Base::Light),
        _ => None,
    }
}

#[cfg(any(unix, test))]
fn osc11_reply(response: &[u8]) -> Option<DetectedTerminal> {
    let text = std::str::from_utf8(response).ok()?;
    let (_, rest) = text.rsplit_once("\x1b]11;rgb:")?;
    let end = rest
        .find('\x07')
        .into_iter()
        .chain(rest.find("\x1b\\"))
        .min()?;
    let color = &rest[..end];
    let [red, green, blue] = color.split('/').collect::<Vec<_>>().try_into().ok()?;
    let normalized = |component: &str| {
        if component.is_empty()
            || component.len() > 4
            || !component.bytes().all(|ch| ch.is_ascii_hexdigit())
        {
            return None;
        }
        Some(
            f64::from(u16::from_str_radix(component, 16).ok()?)
                / f64::from((1_u32 << (4 * component.len())) - 1),
        )
    };
    let (rn, gn, bn) = (normalized(red)?, normalized(green)?, normalized(blue)?);
    let linear = |value: f64| {
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * linear(rn) + 0.7152 * linear(gn) + 0.0722 * linear(bn);
    let base = if luminance < 0.5 {
        Base::Dark
    } else {
        Base::Light
    };
    let to_u8 = |v: f64| (v * 255.0).round() as u8;
    Some(DetectedTerminal {
        base,
        background: Some((to_u8(rn), to_u8(gn), to_u8(bn))),
    })
}

#[cfg(any(unix, test))]
fn has_da1_reply(response: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(response) else {
        return false;
    };
    let Some((_, rest)) = text.rsplit_once("\x1b[?") else {
        return false;
    };
    rest.bytes().any(|byte| byte == b'c')
}

#[cfg(unix)]
fn query_background() -> Option<DetectedTerminal> {
    use std::time::{Duration, Instant};

    let mut tty = super::tty::Tty::open().ok()?;
    // Pair OSC 11 with DA1 so we drain the full reply cleanly without stalling unsupported terminals.
    tty.send(b"\x1b]11;?\x07\x1b[c").ok()?;
    let deadline = Instant::now() + Duration::from_millis(250);
    let mut response = Vec::with_capacity(256);
    let mut chunk = [0; 64];
    let mut detected = None;
    while response.len() < 512 {
        let read_deadline = if detected.is_some() {
            deadline.min(Instant::now() + Duration::from_millis(30))
        } else {
            deadline
        };
        let count = tty.read(read_deadline, &mut chunk).ok()?;
        if count == 0 {
            break;
        }
        response.extend_from_slice(&chunk[..count]);
        if detected.is_none() {
            detected = osc11_reply(&response);
        }
        if has_da1_reply(&response) {
            break;
        }
    }
    detected
}

#[cfg(not(unix))]
fn query_background() -> Option<DetectedTerminal> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc11_reply_luminance() {
        assert_eq!(
            osc11_reply(b"\x1b]11;rgb:1111/2222/3333\x07"),
            Some(DetectedTerminal {
                base: Base::Dark,
                background: Some((0x11, 0x22, 0x33)),
            })
        );
        assert_eq!(
            osc11_reply(b"\x1b]11;rgb:eeee/dddd/ffff\x1b\\"),
            Some(DetectedTerminal {
                base: Base::Light,
                background: Some((0xee, 0xdd, 0xff)),
            })
        );
        assert_eq!(
            osc11_reply(b"\x1b]11;rgb:d8d8/d1d1/b7b7\x1b\\\x1b[?62;c"),
            Some(DetectedTerminal {
                base: Base::Light,
                background: Some((0xd8, 0xd1, 0xb7)),
            })
        );
        assert!(has_da1_reply(b"\x1b]11;rgb:d8d8/d1d1/b7b7\x1b\\\x1b[?62;c"));
        assert!(!has_da1_reply(b"\x1b]11;rgb:d8d8/d1d1/b7b7\x1b\\"));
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
