//! `In.take`, the primitive behind the methods of `sys.stdin`, which are written in Mizan (the C
//! runtime's is in `mizan-codegen-c/src/os.c`).

use super::*;
use super::netcall::Poll;
use crate::iowait::{self, Raise, Signal};
use std::io::Read;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};

/// What a read of standard input is after.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Want {
    Line,
    All,
    /// Whatever there is, at least one byte.
    Some,
}

/// What has been read from standard input and not taken yet: `buf[at..]`. One for the process.
struct Input {
    buf: Vec<u8>,
    at: usize,
    /// How far a newline has been looked for.
    seen: usize,
    /// A read that a thread of its own is doing, so that other tasks run while it waits.
    pending: Option<Receiver<std::io::Result<Vec<u8>>>>,
    /// Raised by that thread for each read it has done; made at the first one.
    signal: Option<(Arc<Raise>, Signal)>,
}

static INPUT: Mutex<Input> = Mutex::new(Input { buf: Vec::new(), at: 0, seen: 0, pending: None, signal: None });

impl Input {
    fn take(&mut self, end: usize) -> Vec<u8> {
        let out = self.buf[self.at..end].to_vec();
        (self.at, self.seen) = (end, end);
        if end == self.buf.len() {
            self.buf.clear();
            (self.at, self.seen) = (0, 0);
        }
        out
    }

    /// The next line, or all that is left, once it is here: `None` while a read is under way.
    fn poll(&mut self, want: Want) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            if want == Want::Some && self.buf.len() > self.at {
                return Ok(Some(self.take(self.buf.len())));
            }
            if want == Want::Line {
                if let Some(i) = self.buf[self.seen..].iter().position(|b| *b == b'\n') {
                    return Ok(Some(self.take(self.seen + i + 1)));
                }
                self.seen = self.buf.len();
            }
            if self.signal.is_none() {
                let (raise, signal) = iowait::signal()?;
                self.signal = Some((Arc::new(raise), signal));
            }
            let Some((raise, signal)) = &self.signal else { continue };
            let rx = self.pending.get_or_insert_with(|| {
                let (tx, rx) = std::sync::mpsc::channel();
                let raise = raise.clone();
                std::thread::spawn(move || {
                    let mut chunk = vec![0; 1 << 16];
                    let r = std::io::stdin().lock().read(&mut chunk).map(|n| {
                        chunk.truncate(n);
                        chunk
                    });
                    // Raised first, so that whoever receives `r` finds the signal to clear.
                    raise.raise();
                    let _ = tx.send(r);
                });
                rx
            });
            // Data that is there arrives at once; only then is it worth parking.
            let r = match rx.recv_timeout(Duration::from_millis(1)) {
                Ok(r) => {
                    signal.clear();
                    r
                }
                Err(RecvTimeoutError::Timeout) => return Ok(None),
                Err(RecvTimeoutError::Disconnected) => Err(std::io::Error::other("the reading thread failed")),
            };
            self.pending = None;
            match r {
                Ok(chunk) if chunk.is_empty() => return Ok(Some(self.take(self.buf.len()))),
                Ok(chunk) => {
                    // Drop what has been taken before the buffer grows.
                    self.buf.drain(..self.at);
                    self.seen -= self.at;
                    self.at = 0;
                    self.buf.extend_from_slice(&chunk);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl<'a> Interp<'a> {
    /// Give programs an empty standard input: for a host that reads the real one itself.
    pub fn without_stdin(&mut self) {
        self.std.borrow_mut().no_stdin = true;
    }

    pub(super) fn stdin_take(&mut self, want: Want, span: Span) -> R<Value<'a>> {
        let bytes = |b: Vec<u8>| ok(Value::Bytes(Rc::new(b)));
        if self.std.borrow().no_stdin {
            return Ok(bytes(Vec::new()));
        }
        let mut wait = Poll { deadline: None, hard: None };
        loop {
            let (r, fd) = {
                let mut input = INPUT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let r = input.poll(want);
                (r, input.signal.as_ref().map_or(0, |(_, s)| s.fd()))
            };
            match r {
                Ok(Some(b)) => {
                    // Another task that waits for input has to start the next read itself.
                    self.sched.wake_fd(fd);
                    return Ok(bytes(b));
                }
                Ok(None) => {
                    // A prompt that is still buffered has to be seen before the wait.
                    let _ = self.out.flush();
                    self.io_pause("standard input", fd, false, &mut wait, span)?;
                }
                Err(e) => return Ok(err(io_error(format!("standard input: {e}")))),
            }
        }
    }
}

/// Raw mode of the terminal that is the input, turned off when the process ends.
#[cfg(unix)]
pub(super) mod raw {
    use std::sync::Mutex;

    // Room for `struct termios` of every Unix (60 bytes on Linux, 72 on macOS).
    #[repr(C, align(8))]
    #[derive(Clone, Copy)]
    struct Termios([u8; 256]);

    extern "C" {
        fn tcgetattr(fd: i32, t: *mut Termios) -> i32;
        fn tcsetattr(fd: i32, action: i32, t: *const Termios) -> i32;
        fn cfmakeraw(t: *mut Termios);
        fn atexit(f: extern "C" fn()) -> i32;
    }

    /// The mode to go back to, while raw.
    static COOKED: Mutex<Option<Termios>> = Mutex::new(None);

    extern "C" fn restore() {
        set(false);
    }

    /// Turn raw mode on or off; on: whether it is on, off: whether it was.
    pub fn set(on: bool) -> bool {
        static HOOK: std::sync::Once = std::sync::Once::new();
        let mut cooked = COOKED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !on {
            // SAFETY: the attributes were read by `tcgetattr`; action 0 is TCSANOW.
            return cooked.take().map(|t| unsafe { tcsetattr(0, 0, &t) }).is_some();
        }
        if cooked.is_some() {
            return true;
        }
        let mut now = Termios([0; 256]);
        // SAFETY: the buffer is larger than `struct termios` and aligned for it.
        if unsafe { tcgetattr(0, &mut now) } != 0 {
            return false;
        }
        let mut raw = now;
        // SAFETY: `raw` holds attributes that `tcgetattr` filled in.
        let done = unsafe {
            cfmakeraw(&mut raw);
            // Newlines are still translated on the way out: put back `c_oflag`, the second
            // field, a `tcflag_t`.
            let flag = if cfg!(any(target_os = "linux", target_os = "android")) { 4 } else { 8 };
            raw.0[flag..2 * flag].copy_from_slice(&now.0[flag..2 * flag]);
            tcsetattr(0, 0, &raw) == 0
        };
        if done {
            *cooked = Some(now);
            // SAFETY: `restore` may run at any exit.
            HOOK.call_once(|| unsafe {
                atexit(restore);
            });
        }
        done
    }

    #[repr(C)]
    struct Window {
        rows: u16,
        columns: u16,
        x: u16,
        y: u16,
    }

    /// The columns of the terminal behind descriptor `fd`.
    pub fn width(fd: i32) -> Option<u16> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const TIOCGWINSZ: std::ffi::c_ulong = 0x5413;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        const TIOCGWINSZ: std::ffi::c_ulong = 0x4008_7468;
        extern "C" {
            fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
        }
        let mut w = Window { rows: 0, columns: 0, x: 0, y: 0 };
        // SAFETY: `TIOCGWINSZ` writes one `struct winsize`.
        (unsafe { ioctl(fd, TIOCGWINSZ, &mut w) } == 0 && w.columns > 0).then_some(w.columns)
    }
}

#[cfg(not(unix))]
pub(super) mod raw {
    pub fn set(_: bool) -> bool {
        false
    }

    pub fn width(_: i32) -> Option<u16> {
        None
    }
}
