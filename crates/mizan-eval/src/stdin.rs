//! `In.take`, the primitive behind the methods of `sys.stdin`, which are written in Mizan (the C
//! runtime's is in `mizan-codegen-c/src/os.c`).

use super::*;
use super::netcall::Poll;
use crate::iowait::{self, Raise, Signal};
use std::io::Read;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};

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
    fn poll(&mut self, line: bool) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            if line {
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

    pub(super) fn stdin_take(&mut self, line: bool, span: Span) -> R<'a, Value<'a>> {
        let bytes = |b: Vec<u8>| ok(Value::Bytes(Rc::new(b)));
        if self.std.borrow().no_stdin {
            return Ok(bytes(Vec::new()));
        }
        let mut wait = Poll { deadline: None, hard: None };
        loop {
            let (r, fd) = {
                let mut input = INPUT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let r = input.poll(line);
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
