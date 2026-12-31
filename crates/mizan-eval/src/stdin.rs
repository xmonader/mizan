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
    /// Nothing is taken: only that a read would not wait.
    Ready,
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
            if want == Want::Ready && self.buf.len() > self.at {
                return Ok(Some(Vec::new()));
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

impl<'a> Interp<'a> {
    /// `In.ready(within)`: whether a read would not wait.
    pub(super) fn stdin_ready(&mut self, within: i64, span: Span) -> R<Value<'a>> {
        if self.std.borrow().no_stdin {
            return Ok(Value::Bool(true));
        }
        let deadline = std::time::Instant::now().checked_add(Duration::from_millis(within.max(0) as u64));
        let mut wait = Poll { deadline, hard: None };
        loop {
            let (r, fd) = {
                let mut input = INPUT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let r = input.poll(Want::Ready);
                (r, input.signal.as_ref().map_or(0, |(_, s)| s.fd()))
            };
            // An error is there to be read.
            if !matches!(r, Ok(None)) {
                return Ok(Value::Bool(true));
            }
            let _ = self.out.flush();
            if !self.io_pause("standard input", fd, false, &mut wait, span)? {
                return Ok(Value::Bool(false));
            }
        }
    }
}

/// The modes of the terminal: raw mode of the input, and the screen that `Out.set_screen` set
/// up. Both are undone when the process ends, by a signal too, and while it is stopped.
#[cfg(unix)]
pub(super) mod raw {
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicI64, AtomicPtr, Ordering::SeqCst};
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
        fn signal(signum: i32, handler: usize) -> usize;
        fn raise(signum: i32) -> i32;
        fn write(fd: i32, buf: *const std::ffi::c_void, n: usize) -> isize;
    }

    const LINUX: bool = cfg!(any(target_os = "linux", target_os = "android"));
    const SIGHUP: i32 = 1;
    const SIGINT: i32 = 2;
    const SIGQUIT: i32 = 3;
    const SIGTERM: i32 = 15;
    const SIGSTOP: i32 = if LINUX { 19 } else { 17 };
    const SIGTSTP: i32 = if LINUX { 20 } else { 18 };
    const SIGCONT: i32 = if LINUX { 18 } else { 19 };
    const DEFAULT: usize = 0;

    /// The mode to go back to and the raw one, while raw. Read by signal handlers, so it is a
    /// pointer; what it points to is never freed.
    static MODES: AtomicPtr<(Termios, Termios)> = AtomicPtr::new(null_mut());
    /// What to write to set the screen up and to leave it, likewise.
    static SCREEN: AtomicPtr<(Vec<u8>, Vec<u8>)> = AtomicPtr::new(null_mut());
    static RESUMES: AtomicI64 = AtomicI64::new(0);
    static CHANGING: Mutex<()> = Mutex::new(());

    /// Only calls that a signal handler may make.
    fn put(mut bytes: &[u8]) {
        while !bytes.is_empty() {
            // SAFETY: the buffer and its length are those of the slice.
            let k = unsafe { write(1, bytes.as_ptr().cast(), bytes.len()) };
            if k <= 0 {
                return;
            }
            bytes = &bytes[k as usize..];
        }
    }

    fn give_back() {
        // SAFETY: the pointers are null or point to values that stay.
        unsafe {
            if let Some((_, leave)) = SCREEN.load(SeqCst).as_ref() {
                put(leave);
            }
            if let Some((cooked, _)) = MODES.load(SeqCst).as_ref() {
                tcsetattr(0, 0, cooked);
            }
        }
    }

    extern "C" fn at_end() {
        give_back();
        SCREEN.store(null_mut(), SeqCst);
        MODES.store(null_mut(), SeqCst);
    }

    extern "C" fn on_end(signum: i32) {
        at_end();
        // SAFETY: the default action ends the process by this signal.
        unsafe {
            signal(signum, DEFAULT);
            raise(signum);
        }
    }

    extern "C" fn on_stop(_: i32) {
        give_back();
        // SAFETY: stops the process until it is continued.
        unsafe {
            raise(SIGSTOP);
        }
    }

    extern "C" fn on_continue(_: i32) {
        // SAFETY: as in `give_back`.
        unsafe {
            if let Some((_, raw)) = MODES.load(SeqCst).as_ref() {
                tcsetattr(0, 0, raw);
            }
            if let Some((enter, _)) = SCREEN.load(SeqCst).as_ref() {
                put(enter);
                RESUMES.fetch_add(1, SeqCst);
            }
        }
    }

    /// Restore at exit and take the signals that nothing else has a use for.
    fn hook() {
        static HOOK: std::sync::Once = std::sync::Once::new();
        HOOK.call_once(|| {
            let end = on_end as extern "C" fn(i32) as usize;
            let handlers = [
                (SIGHUP, end),
                (SIGINT, end),
                (SIGQUIT, end),
                (SIGTERM, end),
                (SIGTSTP, on_stop as extern "C" fn(i32) as usize),
                (SIGCONT, on_continue as extern "C" fn(i32) as usize),
            ];
            // SAFETY: the handlers make only calls that are safe in a handler.
            unsafe {
                atexit(at_end);
                for (signum, handler) in handlers {
                    let before = signal(signum, handler);
                    if before != DEFAULT {
                        signal(signum, before);
                    }
                }
            }
        });
    }

    /// Turn raw mode on or off; on: whether it is on, off: whether it was.
    pub fn set(on: bool) -> bool {
        let _changing = CHANGING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: null or a value that stays.
        let modes = unsafe { MODES.load(SeqCst).as_ref() };
        if !on {
            // SAFETY: the attributes were read by `tcgetattr`; action 0 is TCSANOW.
            let was = modes.map(|(cooked, _)| unsafe { tcsetattr(0, 0, cooked) }).is_some();
            MODES.store(null_mut(), SeqCst);
            return was;
        }
        if modes.is_some() {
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
            let flag = if LINUX { 4 } else { 8 };
            raw.0[flag..2 * flag].copy_from_slice(&now.0[flag..2 * flag]);
            tcsetattr(0, 0, &raw) == 0
        };
        if done {
            hook();
            MODES.store(Box::into_raw(Box::new((now, raw))), SeqCst);
        }
        done
    }

    /// Leave the screen that is set, if any, and set up the new one.
    pub fn screen(enter: &str, leave: &str) {
        let _changing = CHANGING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        leave_screen();
        if enter.is_empty() && leave.is_empty() {
            return;
        }
        hook();
        SCREEN.store(Box::into_raw(Box::new((enter.as_bytes().to_vec(), leave.as_bytes().to_vec()))), SeqCst);
        put(enter.as_bytes());
    }

    pub fn leave_screen() {
        // SAFETY: null or a value that stays.
        if let Some((_, leave)) = unsafe { SCREEN.swap(null_mut(), SeqCst).as_ref() } {
            put(leave);
        }
    }

    pub fn resumes() -> i64 {
        RESUMES.load(SeqCst)
    }

    pub fn suspend() {
        if !SCREEN.load(SeqCst).is_null() {
            // SAFETY: the handler above takes it.
            unsafe {
                raise(SIGTSTP);
            }
        }
    }

    #[repr(C)]
    struct Window {
        rows: u16,
        columns: u16,
        x: u16,
        y: u16,
    }

    /// The rows and columns of the terminal behind descriptor `fd`.
    pub fn size(fd: i32) -> Option<(u16, u16)> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const TIOCGWINSZ: std::ffi::c_ulong = 0x5413;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        const TIOCGWINSZ: std::ffi::c_ulong = 0x4008_7468;
        extern "C" {
            fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
        }
        let mut w = Window { rows: 0, columns: 0, x: 0, y: 0 };
        // SAFETY: `TIOCGWINSZ` writes one `struct winsize`.
        (unsafe { ioctl(fd, TIOCGWINSZ, &mut w) } == 0).then_some((w.rows, w.columns))
    }
}

#[cfg(not(unix))]
pub(super) mod raw {
    pub fn set(_: bool) -> bool {
        false
    }

    pub fn size(_: i32) -> Option<(u16, u16)> {
        None
    }

    pub fn screen(_: &str, _: &str) {}

    pub fn leave_screen() {}

    pub fn resumes() -> i64 {
        0
    }

    pub fn suspend() {}
}
