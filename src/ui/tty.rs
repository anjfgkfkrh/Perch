use std::{
    ffi::{c_int, c_short},
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::fd::AsRawFd,
    time::Instant,
};

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

#[cfg(target_os = "linux")]
type Count = std::ffi::c_ulong;
#[cfg(not(target_os = "linux"))]
type Count = std::ffi::c_uint;

unsafe extern "C" {
    fn poll(fds: *mut PollFd, count: Count, timeout: c_int) -> c_int;
}

const POLLIN: c_short = 1;

pub(super) struct Tty(File);

impl Tty {
    pub(super) fn open() -> io::Result<Self> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .map(Self)
    }

    pub(super) fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.write_all(bytes)
    }

    pub(super) fn read(&mut self, deadline: Instant, buffer: &mut [u8]) -> io::Result<usize> {
        let mut readiness = PollFd {
            fd: self.0.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        };
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            // The descriptor is open and readiness points to one initialized pollfd.
            let ready = unsafe { poll(&mut readiness, 1, remaining.as_millis() as c_int) };
            if ready < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if ready == 0 || readiness.revents & POLLIN == 0 {
                break;
            }
            return self.0.read(buffer);
        }
        Ok(0)
    }
}
