use std::{
    ffi::c_int,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::fd::AsRawFd,
    time::Instant,
};

#[cfg(target_os = "linux")]
mod wait {
    use std::{
        ffi::{c_int, c_short, c_ulong},
        io,
        time::Duration,
    };

    #[repr(C)]
    struct PollFd {
        fd: c_int,
        events: c_short,
        revents: c_short,
    }

    unsafe extern "C" {
        fn poll(fds: *mut PollFd, count: c_ulong, timeout: c_int) -> c_int;
    }

    const POLLIN: c_short = 1;

    pub(super) fn readable(fd: c_int, timeout: Duration) -> io::Result<bool> {
        let mut readiness = PollFd {
            fd,
            events: POLLIN,
            revents: 0,
        };
        let ms = timeout.as_millis().min(c_int::MAX as u128) as c_int;
        let ready = unsafe { poll(&mut readiness, 1, ms) };
        if ready < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(ready > 0 && readiness.revents & POLLIN != 0)
    }
}

// macOS poll() on /dev/tty returns POLLNVAL; use select() on non-Linux Unix.
#[cfg(not(target_os = "linux"))]
mod wait {
    use std::{
        ffi::{c_int, c_long},
        io,
        ptr::null_mut,
        time::Duration,
    };

    #[repr(C)]
    struct FdSet {
        fds_bits: [i32; 32],
    }

    #[repr(C)]
    struct TimeVal {
        tv_sec: c_long,
        tv_usec: i32,
    }

    unsafe extern "C" {
        fn select(
            nfds: c_int,
            readfds: *mut FdSet,
            writefds: *mut FdSet,
            exceptfds: *mut FdSet,
            timeout: *mut TimeVal,
        ) -> c_int;
    }

    pub(super) fn readable(fd: c_int, timeout: Duration) -> io::Result<bool> {
        if !(0..1024).contains(&fd) {
            return Ok(false);
        }
        let mut set = FdSet { fds_bits: [0; 32] };
        let index = (fd as usize) / 32;
        let bit = (fd as usize) % 32;
        set.fds_bits[index] |= 1_i32 << bit;
        let mut tv = TimeVal {
            tv_sec: timeout.as_secs() as c_long,
            tv_usec: timeout.subsec_micros() as i32,
        };
        let ready = unsafe { select(fd + 1, &mut set, null_mut(), null_mut(), &mut tv) };
        if ready < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(ready > 0 && (set.fds_bits[index] & (1_i32 << bit)) != 0)
    }
}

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
        let fd = self.0.as_raw_fd() as c_int;
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            match wait::readable(fd, remaining) {
                Ok(true) => return self.0.read(buffer),
                Ok(false) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(0)
    }
}
