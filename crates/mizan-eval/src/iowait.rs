//! Waiting for descriptors: the `poll` under the interpreter's scheduler (`sched.rs`), and a
//! signal that helper threads raise when their work is done.

use std::time::Duration;

#[cfg(unix)]
mod imp {
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    pub type Fd = std::os::fd::RawFd;

    pub fn fd<T: AsRawFd>(x: &T) -> Fd {
        x.as_raw_fd()
    }

    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    type NFds = std::ffi::c_ulong;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    type NFds = std::ffi::c_uint;

    const POLLIN: i16 = 1;
    const POLLOUT: i16 = 4;

    extern "C" {
        fn poll(fds: *mut PollFd, n: NFds, timeout: i32) -> i32;
    }

    /// Wait until one of `fds` (a descriptor, and whether it is to be written) is ready, or
    /// `timeout` passes (`None`: for ever). Says which are ready; an error or a hang-up is ready.
    pub fn ready(fds: &[(Fd, bool)], timeout: Option<Duration>) -> Vec<bool> {
        let mut v: Vec<PollFd> = fds.iter().map(|&(fd, write)| PollFd { fd, events: if write { POLLOUT } else { POLLIN }, revents: 0 }).collect();
        // Rounded up, so that a wait does not end just before its deadline.
        let ms = timeout.map_or(-1, |d| d.as_nanos().div_ceil(1_000_000).min(1_000_000_000) as i32);
        // SAFETY: `v` is a live array of `v.len()` `struct pollfd`.
        let n = unsafe { poll(v.as_mut_ptr(), v.len() as NFds, ms) };
        v.iter().map(|p| n > 0 && p.revents != 0).collect()
    }

    /// Readable from the moment its [`Raise`] is raised until it is cleared.
    pub struct Signal(UnixStream);
    pub struct Raise(UnixStream);

    pub fn signal() -> std::io::Result<(Raise, Signal)> {
        let (a, b) = UnixStream::pair()?;
        Ok((Raise(a), Signal(b)))
    }

    impl Raise {
        pub fn raise(&self) {
            let _ = (&self.0).write_all(&[0]);
        }
    }

    impl Signal {
        pub fn fd(&self) -> Fd {
            fd(&self.0)
        }

        /// Take back one `raise`, which has happened.
        pub fn clear(&self) {
            let _ = (&self.0).read_exact(&mut [0]);
        }
    }
}

/// Without `poll` every waiter tries again after a millisecond.
#[cfg(not(unix))]
mod imp {
    use std::time::Duration;

    pub type Fd = i32;

    pub fn fd<T>(_: &T) -> Fd {
        0
    }

    pub fn ready(fds: &[(Fd, bool)], timeout: Option<Duration>) -> Vec<bool> {
        let step = Duration::from_millis(1);
        std::thread::sleep(timeout.map_or(step, |d| d.min(step)));
        vec![true; fds.len()]
    }

    pub struct Signal;
    pub struct Raise;

    pub fn signal() -> std::io::Result<(Raise, Signal)> {
        Ok((Raise, Signal))
    }

    impl Raise {
        pub fn raise(&self) {}
    }

    impl Signal {
        pub fn fd(&self) -> Fd {
            0
        }

        pub fn clear(&self) {}
    }
}

pub use imp::{fd, ready, signal, Fd, Raise, Signal};

/// How long at least between two looks at `n` descriptors while tasks are ready to run, so that
/// looking stays a small part of the time.
pub fn pause(n: usize) -> Duration {
    Duration::from_micros(20 + n as u64)
}
