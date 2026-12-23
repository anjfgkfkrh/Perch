use std::process::{Command, Stdio};

#[cfg(any(unix, test))]
use base64::{Engine as _, engine::general_purpose::STANDARD};

#[cfg(any(unix, test))]
const REPLY_PREFIX: &str = "\x1b]5522;";
#[cfg(any(unix, test))]
const TERMINATOR: &str = "\x1b\\";
#[cfg(any(unix, test))]
const PNG_MIME: &str = "aW1hZ2UvcG5n";
#[cfg(any(unix, test))]
const PROBE: &[u8] = b"\x1b[?5522$p";

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

pub(super) fn read_image(
    terminal: impl FnOnce() -> Option<Vec<u8>>,
    mut local: impl FnMut(LocalReader) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    terminal()
        .filter(|data| data.starts_with(PNG_SIGNATURE))
        .or_else(|| local(LocalReader::Wayland).filter(|data| data.starts_with(PNG_SIGNATURE)))
        .or_else(|| local(LocalReader::X11).filter(|data| data.starts_with(PNG_SIGNATURE)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LocalReader {
    Wayland,
    X11,
}

pub(super) fn local_image(reader: LocalReader) -> Option<Vec<u8>> {
    let (display, program, args): (_, _, &[_]) = match reader {
        LocalReader::Wayland => ("WAYLAND_DISPLAY", "wl-paste", &["--type", "image/png"]),
        LocalReader::X11 => (
            "DISPLAY",
            "xclip",
            &["-selection", "clipboard", "-t", "image/png", "-o"],
        ),
    };
    std::env::var_os(display).filter(|value| !value.is_empty())?;
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

#[cfg(any(unix, test))]
fn request() -> String {
    format!("{REPLY_PREFIX}type=read;{PNG_MIME}{TERMINATOR}")
}

#[cfg(any(unix, test))]
fn probe_reply(response: &str) -> Option<bool> {
    let (_, rest) = response.rsplit_once("\x1b[?5522;")?;
    let (mode, _) = rest.split_once("$y")?;
    match mode {
        "1" | "2" | "3" => Some(true),
        "0" | "4" => Some(false),
        _ => None,
    }
}

#[cfg(any(unix, test))]
#[derive(Default)]
struct Reply {
    pending: String,
    image: Option<Vec<u8>>,
}

#[cfg(any(unix, test))]
impl Reply {
    fn receive(&mut self, response: &[u8]) -> Result<Option<Vec<u8>>, ()> {
        self.pending.push_str(&String::from_utf8_lossy(response));
        while let Some(start) = self.pending.find(REPLY_PREFIX) {
            self.pending.drain(..start + REPLY_PREFIX.len());
            let Some(end) = self.pending.find(TERMINATOR) else {
                // One base64 DATA frame contains at most 4096 decoded bytes.
                if self.pending.len() > 6_000 {
                    return Err(());
                }
                self.pending.insert_str(0, REPLY_PREFIX);
                return Ok(None);
            };
            let frame = &self.pending[..end];
            let (metadata, data) = frame.split_once(';').unwrap_or((frame, ""));
            let fields = metadata.split(':');
            if !fields.clone().any(|field| field == "type=read") {
                return Err(());
            }
            let status = fields
                .clone()
                .find_map(|field| field.strip_prefix("status="));
            match status {
                Some("OK") if self.image.is_none() => self.image = Some(Vec::new()),
                Some("DATA")
                    if fields
                        .clone()
                        .any(|field| field.strip_prefix("mime=") == Some(PNG_MIME)) =>
                {
                    let chunk = STANDARD.decode(data).map_err(|_| ())?;
                    if chunk.len() > 4096 {
                        return Err(());
                    }
                    self.image.as_mut().ok_or(())?.extend(chunk);
                }
                Some("DONE") => return Ok(Some(self.image.take().ok_or(())?)),
                _ => return Err(()),
            }
            self.pending.drain(..end + TERMINATOR.len());
        }
        // Retain a partial start sequence at the end of a read.
        if let Some(start) = self.pending.rfind('\x1b')
            && REPLY_PREFIX.starts_with(&self.pending[start..])
        {
            self.pending.drain(..start);
        } else {
            self.pending.clear();
        }
        Ok(None)
    }
}

#[cfg(unix)]
pub(super) fn terminal_image() -> Option<Vec<u8>> {
    use std::time::{Duration, Instant};

    let mut tty = super::tty::Tty::open().ok()?;
    tty.send(PROBE).ok()?;
    let deadline = Instant::now() + Duration::from_millis(200);
    let mut probe = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let count = tty.read(deadline, &mut buffer).ok()?;
        if count == 0 {
            return None;
        }
        probe.extend_from_slice(&buffer[..count]);
        if let Some(supported) = probe_reply(&String::from_utf8_lossy(&probe)) {
            if !supported {
                return None;
            }
            break;
        }
    }

    tty.send(request().as_bytes()).ok()?;
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut reply = Reply::default();
    loop {
        let count = tty.read(deadline, &mut buffer).ok()?;
        if count == 0 {
            return None;
        }
        if let Some(image) = reply.receive(&buffer[..count]).ok()? {
            return Some(image);
        }
    }
}

#[cfg(not(unix))]
pub(super) fn terminal_image() -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc5522_request_and_reply_decode() {
        assert_eq!(PROBE, b"\x1b[?5522$p");
        assert_eq!(probe_reply("\x1b[?5522;2$y"), Some(true));
        assert_eq!(probe_reply("\x1b[?5522;4$y"), Some(false));
        assert_eq!(request(), "\x1b]5522;type=read;aW1hZ2UvcG5n\x1b\\");
        let frames = concat!(
            "\x1b]5522;type=read:status=OK\x1b\\",
            "\x1b]5522;type=read:status=DATA:mime=aW1hZ2UvcG5n;YQ==\x1b\\",
            "\x1b]5522;type=read:status=DATA:mime=aW1hZ2UvcG5n;YmM=\x1b\\",
            "\x1b]5522;type=read:status=DONE\x1b\\",
        );
        let mut reply = Reply::default();
        let results = frames
            .as_bytes()
            .chunks(7)
            .filter_map(|chunk| reply.receive(chunk).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(results, [b"abc"]);
        assert_eq!(
            Reply::default().receive(b"\x1b]5522;type=read:status=EPERM\x1b\\"),
            Err(())
        );
    }

    #[test]
    fn clipboard_falls_back_in_order() {
        use std::cell::RefCell;

        for success in [Some("terminal"), Some("wayland"), Some("x11"), None] {
            let calls = RefCell::new(Vec::new());
            let read = |name| {
                calls.borrow_mut().push(name);
                (success == Some(name)).then(|| PNG_SIGNATURE.to_vec())
            };
            let image = read_image(
                || read("terminal"),
                |reader| match reader {
                    LocalReader::Wayland => read("wayland"),
                    LocalReader::X11 => read("x11"),
                },
            );
            assert_eq!(image.as_deref(), success.map(|_| PNG_SIGNATURE));
            let order = ["terminal", "wayland", "x11"];
            let count = success
                .and_then(|name| order.iter().position(|&item| item == name))
                .map_or(order.len(), |index| index + 1);
            assert_eq!(*calls.borrow(), order[..count]);
        }
    }
}
