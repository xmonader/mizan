//! Child processes behind `Command` (docs/process.md). Native programs have the same in C
//! (`proc.c`); change both together.
use crate::iowait::{self, Signal};
use std::io;

/// This program's end of a pipe to a program it started.
#[cfg(unix)]
pub type End = std::fs::File;
#[cfg(not(unix))]
pub use sys::End;

/// A notifier of `Fs` as such an end.
#[cfg(unix)]
pub fn end(file: std::fs::File) -> End {
    file
}
#[cfg(not(unix))]
pub fn end(file: std::fs::File) -> End {
    file.into()
}

/// The file behind `end`, which a notifier of `Fs` is.
#[cfg(unix)]
pub fn file(end: &mut End) -> Option<&mut std::fs::File> {
    Some(end)
}
#[cfg(not(unix))]
pub use sys::file;

/// What `Command` asks for: its `ProcessSpec`.
#[derive(Default)]
#[cfg_attr(not(unix), allow(dead_code))]
pub struct Spec {
    pub program: String,
    pub args: Vec<String>,
    /// The working directory; empty for this program's.
    pub dir: String,
    pub clear: bool,
    pub set: Vec<(String, String)>,
    pub unset: Vec<String>,
    /// 0 empty, 1 inherit, 2 a pipe, 4 the bytes of `data`.
    pub stdin: i64,
    pub data: Vec<u8>,
    /// 0 discard, 1 inherit, 2 a pipe; 3 (errors only) where the output goes.
    pub stdout: i64,
    pub stderr: i64,
    /// A process group of its own.
    pub group: bool,
}

/// What a `Process.fake` does when a program is started.
#[derive(Clone)]
#[cfg_attr(not(unix), allow(dead_code))]
pub struct FakeProgram {
    pub name: String,
    pub status: i64,
    pub stdout: String,
    pub stderr: String,
    pub echo: bool,
}

/// A started program. Dropping it kills the program, unless it was waited for, and waits.
#[cfg_attr(not(unix), allow(dead_code))]
pub struct Proc {
    child: Option<std::process::Child>,
    /// What ends a grouped program together with what it has started.
    #[cfg(not(unix))]
    job: Option<sys::Job>,
    /// The signal this program was ended with here: Windows has none to report.
    #[cfg(not(unix))]
    killed: Option<i64>,
    pid: i64,
    group: bool,
    /// The exit status, or minus the signal, once it has been waited for.
    status: Option<i64>,
    /// Raised when the program has ended.
    ended: Option<Signal>,
    /// This program's ends of the pipes to its input, output and error output.
    pub pipes: [Option<End>; 3],
}

/// Why `program` is not started on Windows although it might be there: a batch file is run by
/// `cmd.exe`, which reads its arguments as commands of its own.
pub fn batch_refused(program: &str) -> Option<&'static str> {
    let name = program.trim_end_matches([' ', '.']).to_ascii_lowercase();
    (cfg!(windows) && (name.ends_with(".bat") || name.ends_with(".cmd"))).then_some("batch files run through cmd.exe, which this program does not use")
}

/// The words of Unix on every system for a program that is not there.
pub fn spawn_error(e: io::Error) -> io::Error {
    match e.kind() {
        io::ErrorKind::NotFound if cfg!(windows) => io::Error::other("No such file or directory (os error 2)"),
        _ => e,
    }
}

#[cfg(unix)]
mod sys {
    use super::*;
    use std::fs::File;
    use std::io::{PipeReader, PipeWriter, Read, Write};
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
        fn waitid(idtype: i32, id: u32, info: *mut u64, options: i32) -> i32;
    }
    const P_PID: i32 = 1;
    const WEXITED: i32 = 4;
    const WNOWAIT: i32 = if cfg!(any(target_os = "linux", target_os = "android")) {
        0x0100_0000
    } else if cfg!(target_vendor = "apple") {
        0x20
    } else {
        8
    };

    /// Set or clear non-blocking mode. A pipe takes the call that a socket does.
    fn nonblocking(fd: OwnedFd, on: bool) -> io::Result<OwnedFd> {
        let s = UnixStream::from(fd);
        s.set_nonblocking(on)?;
        Ok(OwnedFd::from(s))
    }

    /// A pipe to the program (`(its end, ours)`), ours not blocking.
    fn input_pipe() -> io::Result<(PipeReader, File)> {
        let (r, w) = io::pipe()?;
        Ok((r, File::from(nonblocking(w.into(), true)?)))
    }

    fn output_pipe() -> io::Result<(PipeWriter, File)> {
        let (r, w) = io::pipe()?;
        Ok((w, File::from(nonblocking(r.into(), true)?)))
    }

    /// Where `program` is, looked for in the `PATH` that it will have.
    fn find(spec: &Spec) -> io::Result<PathBuf> {
        if spec.program.contains('/') {
            return Ok(PathBuf::from(&spec.program));
        }
        let set = spec.set.iter().rev().find(|(n, _)| n == "PATH").map(|(_, v)| v.into());
        let inherited = !spec.clear && !spec.unset.iter().any(|n| n == "PATH");
        let path = set.or_else(|| inherited.then(|| std::env::var_os("PATH")).flatten()).unwrap_or_else(|| "/usr/bin:/bin".into());
        std::env::split_paths(&path)
            .filter(|d| d.is_absolute())
            .map(|d| d.join(&spec.program))
            .find(|f| is_program(f))
            .ok_or_else(|| io::Error::from_raw_os_error(2))
    }

    fn is_program(f: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(f).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }

    /// Start `spec`, with `from` (the output of the program before it in a pipeline) as its
    /// input when given.
    pub fn start(spec: &Spec, from: Option<File>) -> io::Result<Proc> {
        if spec.program.is_empty() {
            return Err(io::Error::from_raw_os_error(2));
        }
        let mut c = Command::new(find(spec)?);
        c.arg0(&spec.program).args(&spec.args);
        if !spec.dir.is_empty() {
            c.current_dir(&spec.dir);
        }
        if spec.clear {
            c.env_clear();
        }
        for name in &spec.unset {
            c.env_remove(name);
        }
        for (name, value) in &spec.set {
            if name.is_empty() || name.contains('=') {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "an environment variable's name is empty or holds `=`"));
            }
            c.env(name, value);
        }
        if spec.group {
            c.process_group(0);
        }
        let mut pipes: [Option<File>; 3] = [None, None, None];
        let mut feed = None;
        match (from, spec.stdin) {
            (Some(f), _) => {
                c.stdin(nonblocking(f.into(), false)?);
            }
            (None, 1) => {
                c.stdin(Stdio::inherit());
            }
            (None, 2) => {
                let (r, w) = input_pipe()?;
                c.stdin(r);
                pipes[0] = Some(w);
            }
            (None, 4) => {
                let (r, w) = io::pipe()?;
                c.stdin(r);
                feed = Some(w);
            }
            _ => {
                c.stdin(Stdio::null());
            }
        }
        let mut merged = None;
        match spec.stdout {
            1 => {
                c.stdout(Stdio::inherit());
                if spec.stderr == 3 {
                    merged = Some(Stdio::from(io::stdout().as_fd_owned()?));
                }
            }
            2 => {
                let (w, r) = output_pipe()?;
                if spec.stderr == 3 {
                    merged = Some(Stdio::from(w.try_clone()?));
                }
                c.stdout(w);
                pipes[1] = Some(r);
            }
            _ => {
                c.stdout(Stdio::null());
                if spec.stderr == 3 {
                    merged = Some(Stdio::null());
                }
            }
        }
        match spec.stderr {
            1 => {
                c.stderr(Stdio::inherit());
            }
            2 => {
                let (w, r) = output_pipe()?;
                c.stderr(w);
                pipes[2] = Some(r);
            }
            3 => {
                c.stderr(merged.unwrap_or_else(Stdio::null));
            }
            _ => {
                c.stderr(Stdio::null());
            }
        }
        let child = c.spawn()?;
        // The command still holds the program's ends of the pipes: without them our reads end
        // when the program's do.
        drop(c);
        if let Some(mut w) = feed {
            let data = spec.data.clone();
            std::thread::spawn(move || {
                let _ = w.write_all(&data);
            });
        }
        Ok(Proc { pid: i64::from(child.id()), child: Some(child), group: spec.group, status: None, ended: None, pipes })
    }

    trait AsFdOwned {
        fn as_fd_owned(&self) -> io::Result<OwnedFd>;
    }

    impl<T: std::os::fd::AsFd> AsFdOwned for T {
        fn as_fd_owned(&self) -> io::Result<OwnedFd> {
            self.as_fd().try_clone_to_owned()
        }
    }

    /// A program of a `Process.fake`: threads that write what it says to the pipes.
    pub fn fake(program: &FakeProgram, spec: &Spec, from: Option<File>) -> io::Result<Proc> {
        let mut pipes: [Option<File>; 3] = [None, None, None];
        let mut input: Option<Box<dyn Read + Send>> = None;
        match (from, spec.stdin) {
            (Some(f), _) => input = Some(Box::new(File::from(nonblocking(f.into(), false)?))),
            (None, 2) => {
                let (r, w) = input_pipe()?;
                pipes[0] = Some(w);
                input = Some(Box::new(r));
            }
            (None, 4) => input = Some(Box::new(io::Cursor::new(spec.data.clone()))),
            _ => {}
        }
        let mut out: Option<PipeWriter> = None;
        let mut errors: Option<PipeWriter> = None;
        if spec.stdout == 2 {
            let (w, r) = output_pipe()?;
            out = Some(w);
            pipes[1] = Some(r);
        }
        if spec.stderr == 2 {
            let (w, r) = output_pipe()?;
            errors = Some(w);
            pipes[2] = Some(r);
        } else if spec.stderr == 3 {
            errors = out.as_ref().map(PipeWriter::try_clone).transpose()?;
        }
        let (stdout, stderr, echo) = (program.stdout.clone(), program.stderr.clone(), program.echo);
        std::thread::spawn(move || {
            if let Some(mut input) = input {
                match &mut out {
                    Some(w) if echo => drop(io::copy(&mut input, w)),
                    _ => drop(io::copy(&mut input, &mut io::sink())),
                }
            }
            // Side by side, so that a reader of either is not kept waiting by the other.
            let errors = std::thread::spawn(move || {
                if let Some(mut w) = errors {
                    let _ = w.write_all(stderr.as_bytes());
                }
            });
            if let Some(mut w) = out {
                let _ = w.write_all(stdout.as_bytes());
            }
            let _ = errors.join();
        });
        Ok(Proc { pid: 0, child: None, group: false, status: Some(program.status), ended: None, pipes })
    }

    impl Proc {
        pub fn signal(&self, n: i64) {
            let Ok(pid) = i32::try_from(self.pid) else { return };
            if self.child.is_some() && self.status.is_none() && (1..128).contains(&n) {
                // SAFETY: the program has not been waited for, so the number is still its own.
                unsafe { kill(if self.group { -pid } else { pid }, n as i32) };
            }
        }

        /// The status, if the program has ended.
        pub fn try_wait(&mut self) -> Option<i64> {
            if self.status.is_none() {
                if let Some(Ok(Some(s))) = self.child.as_mut().map(std::process::Child::try_wait) {
                    self.status = Some(s.code().map(i64::from).unwrap_or_else(|| -i64::from(s.signal().unwrap_or(0))));
                }
            }
            self.status
        }

        /// A descriptor that is ready once the program has ended: a thread waits for that,
        /// leaving the program to be waited for here.
        pub fn watch(&mut self) -> io::Result<iowait::Fd> {
            if self.ended.is_none() {
                let (raise, signal) = iowait::signal()?;
                let pid = self.pid as u32;
                std::thread::spawn(move || {
                    let mut info = [0u64; 64];
                    // SAFETY: `info` is larger than a `siginfo_t`.
                    while unsafe { waitid(P_PID, pid, info.as_mut_ptr(), WEXITED | WNOWAIT) } != 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {}
                    raise.raise();
                });
                self.ended = Some(signal);
            }
            Ok(self.ended.as_ref().map(Signal::fd).unwrap_or_default())
        }

        /// Kill the program, unless it has ended and was waited for, and wait.
        pub fn finish(&mut self) {
            self.signal(9);
            if let (None, Some(child)) = (self.status, self.child.as_mut()) {
                let s = child.wait();
                self.status = Some(s.map_or(-9, |s| s.code().map(i64::from).unwrap_or_else(|| -i64::from(s.signal().unwrap_or(0)))));
            }
        }
    }
}

/// Outside Unix a pipe is something this program can read and write without waiting: for a
/// program of a `Process.fake` a buffer in memory, where it says its part when its pipes are
/// read; for a real one a channel that a thread fills or empties, since a pipe of Windows cannot
/// be asked whether a call would wait.
#[cfg(any(not(unix), test))]
#[cfg_attr(unix, allow(dead_code))]
mod memory {
    use std::collections::VecDeque;
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, TrySendError};
    use std::sync::{Arc, Mutex, PoisonError};

    /// The blocks a channel holds before the writer waits.
    pub const BLOCKS: usize = 16;

    /// What was written to the input of a program and not yet read by it.
    #[derive(Default)]
    pub struct Input {
        bytes: VecDeque<u8>,
        closed: bool,
    }

    /// A running program of a fake. It reads its input to the end, repeating it if it echoes,
    /// and then writes what it has to say.
    pub struct Program {
        pub input: Option<Box<dyn Read + Send>>,
        pub echo: bool,
        /// What it says at the end: to its output, and to its error output.
        pub says: [Vec<u8>; 2],
        /// What can be read of the two.
        pub ready: [VecDeque<u8>; 2],
        /// The errors go where the output goes.
        pub merge: bool,
    }

    impl Program {
        /// Go as far as the input that there is allows.
        fn pump(&mut self) {
            let mut block = [0u8; 8192];
            while let Some(input) = &mut self.input {
                match input.read(&mut block) {
                    Ok(0) => self.input = None,
                    Ok(n) if self.echo => self.ready[0].extend(&block[..n]),
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => self.input = None,
                }
            }
            if self.input.is_none() {
                let [out, errors] = std::mem::take(&mut self.says);
                self.ready[usize::from(!self.merge)].extend(errors);
                self.ready[0].extend(out);
            }
        }
    }

    pub enum End {
        /// A real file: a notifier of `Fs`.
        File(File),
        /// The input of a program: this side writes it, and dropping it closes it.
        ToInput(Arc<Mutex<Input>>),
        /// The program's side of its input.
        FromInput(Arc<Mutex<Input>>),
        /// The output (0) or error output (1) of a program.
        Output(Arc<Mutex<Program>>, usize),
        /// The output of a real program, as its thread reads it, and what is left of a block.
        FromChild(Receiver<Vec<u8>>, VecDeque<u8>),
        /// The input of a real program; its thread writes it, and dropping this closes it.
        ToChild(SyncSender<Vec<u8>>),
    }

    pub fn file(end: &mut End) -> Option<&mut File> {
        match end {
            End::File(f) => Some(f),
            _ => None,
        }
    }

    impl From<File> for End {
        fn from(f: File) -> End {
            End::File(f)
        }
    }

    impl Drop for End {
        fn drop(&mut self) {
            if let End::ToInput(i) = self {
                i.lock().unwrap_or_else(PoisonError::into_inner).closed = true;
            }
        }
    }

    fn take(from: &mut VecDeque<u8>, to: &mut [u8], closed: bool) -> io::Result<usize> {
        match from.read(to) {
            Ok(0) if !closed => Err(io::ErrorKind::WouldBlock.into()),
            r => r,
        }
    }

    impl Read for End {
        fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
            match self {
                End::File(f) => f.read(to),
                End::ToInput(_) | End::ToChild(_) => Err(io::ErrorKind::Unsupported.into()),
                End::FromChild(blocks, left) => {
                    if left.is_empty() {
                        match blocks.try_recv() {
                            Ok(b) => left.extend(b),
                            Err(TryRecvError::Empty) => return Err(io::ErrorKind::WouldBlock.into()),
                            Err(TryRecvError::Disconnected) => {}
                        }
                    }
                    left.read(to)
                }
                End::FromInput(i) => {
                    let mut i = i.lock().unwrap_or_else(PoisonError::into_inner);
                    let closed = i.closed;
                    take(&mut i.bytes, to, closed)
                }
                End::Output(p, n) => {
                    let mut p = p.lock().unwrap_or_else(PoisonError::into_inner);
                    p.pump();
                    let done = p.input.is_none();
                    take(&mut p.ready[*n], to, done)
                }
            }
        }
    }

    impl Write for End {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            match self {
                End::File(f) => f.write(data),
                End::ToInput(i) => {
                    i.lock().unwrap_or_else(PoisonError::into_inner).bytes.extend(data);
                    Ok(data.len())
                }
                End::ToChild(blocks) => {
                    let n = data.len().min(1 << 16);
                    match blocks.try_send(data[..n].to_vec()) {
                        Ok(()) => Ok(n),
                        Err(TrySendError::Full(_)) => Err(io::ErrorKind::WouldBlock.into()),
                        Err(TrySendError::Disconnected(_)) => Err(io::ErrorKind::BrokenPipe.into()),
                    }
                }
                _ => Err(io::ErrorKind::Unsupported.into()),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The pipes of a program that starts with `input`, which asks for the pipes that `spec`
    /// does.
    pub fn pipes(says: [Vec<u8>; 2], echo: bool, data: Option<Vec<u8>>, from: Option<End>, stdin: i64, stdout: i64, stderr: i64) -> [Option<End>; 3] {
        let mut pipes: [Option<End>; 3] = [None, None, None];
        let input: Option<Box<dyn Read + Send>> = match (from, stdin) {
            (Some(f), _) => Some(Box::new(f)),
            (None, 2) => {
                let shared = Arc::new(Mutex::new(Input::default()));
                pipes[0] = Some(End::ToInput(shared.clone()));
                Some(Box::new(End::FromInput(shared)))
            }
            (None, 4) => data.map(|d| Box::new(io::Cursor::new(d)) as Box<dyn Read + Send>),
            _ => None,
        };
        let program = Arc::new(Mutex::new(Program { input, echo, says, ready: Default::default(), merge: stderr == 3 }));
        if stdout == 2 {
            pipes[1] = Some(End::Output(program.clone(), 0));
        }
        if stderr == 2 {
            pipes[2] = Some(End::Output(program, 1));
        }
        pipes
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn rest(end: &mut Option<End>) -> String {
            let mut s = String::new();
            end.as_mut().expect("a pipe").read_to_string(&mut s).expect("the end of the output");
            s
        }

        #[test]
        fn a_program_echoes_its_input_and_says_its_part_once_it_is_closed() {
            let mut p = pipes([b"done".to_vec(), b"oops".to_vec()], true, None, None, 2, 2, 2);
            let mut some = [0u8; 16];
            assert_eq!(p[1].as_mut().unwrap().read(&mut some).unwrap_err().kind(), io::ErrorKind::WouldBlock);
            p[0].as_mut().unwrap().write_all(b"hello ").unwrap();
            let n = p[1].as_mut().unwrap().read(&mut some).unwrap();
            assert_eq!(&some[..n], b"hello ");
            p[0] = None;
            assert_eq!(rest(&mut p[1]), "done");
            assert_eq!(rest(&mut p[2]), "oops");
        }

        #[test]
        fn a_pipeline_reads_the_program_before_it_and_errors_can_join_the_output() {
            let mut first = pipes([b"B\nA\n".to_vec(), Vec::new()], false, None, None, 0, 2, 0);
            let mut second = pipes([Vec::new(), b"!".to_vec()], true, None, first[1].take(), 0, 2, 3);
            assert_eq!(rest(&mut second[1]), "B\nA\n!");
        }
    }
}

#[cfg(not(unix))]
mod sys {
    use super::memory::BLOCKS;
    pub use super::memory::{file, End};
    use super::*;
    use std::collections::VecDeque;
    use std::io::{Read, Write};
    use std::os::windows::io::{AsHandle, AsRawHandle, RawHandle};
    use std::process::{Command, Stdio};
    use std::sync::mpsc::{sync_channel, SyncSender};

    /// A job object: the processes in it are ended together, and when its last handle closes.
    pub struct Job(RawHandle);

    #[repr(C)]
    #[derive(Default)]
    struct Limits {
        process_time: i64,
        job_time: i64,
        flags: u32,
        min_set: usize,
        max_set: usize,
        active: u32,
        affinity: usize,
        priority: u32,
        scheduling: u32,
        io: [u64; 6],
        memory: [usize; 4],
    }

    extern "system" {
        fn CreateJobObjectW(attributes: *const u8, name: *const u16) -> RawHandle;
        fn SetInformationJobObject(job: RawHandle, class: i32, data: *const Limits, len: u32) -> i32;
        fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
        fn TerminateJobObject(job: RawHandle, code: u32) -> i32;
        fn CloseHandle(handle: RawHandle) -> i32;
    }

    impl Job {
        fn of(child: &std::process::Child) -> io::Result<Job> {
            const EXTENDED: i32 = 9;
            const KILL_ON_CLOSE: u32 = 0x2000;
            // SAFETY: the handle of the job is ours until it is dropped, `limits` is the
            // structure of the class named, and the child's handle lives as long as `child`.
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = Job(h);
                let limits = Limits { flags: KILL_ON_CLOSE, ..Limits::default() };
                if SetInformationJobObject(h, EXTENDED, &limits, std::mem::size_of::<Limits>() as u32) == 0
                    || AssignProcessToJobObject(h, child.as_raw_handle()) == 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(job)
            }
        }
        fn end(&self) {
            // SAFETY: the handle is open until `drop`.
            unsafe { TerminateJobObject(self.0, 1) };
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Give what `from` says, to its end, to `to`.
    fn pump(mut from: impl Read + Send + 'static, to: SyncSender<Vec<u8>>) {
        std::thread::spawn(move || {
            let mut block = vec![0u8; 1 << 16];
            loop {
                match from.read(&mut block) {
                    Ok(0) => break,
                    Ok(n) if to.send(block[..n].to_vec()).is_ok() => {}
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    _ => break,
                }
            }
        });
    }

    fn reader(from: impl Read + Send + 'static) -> End {
        let (to, blocks) = sync_channel(BLOCKS);
        pump(from, to);
        End::FromChild(blocks, VecDeque::new())
    }

    /// Start the program. Rust's standard library finds it on the `PATH`, quotes its arguments,
    /// and refuses a batch file with arguments that `cmd.exe` would not read as written.
    pub fn start(spec: &Spec, from: Option<End>) -> io::Result<Proc> {
        if spec.program.is_empty() {
            return Err(io::Error::other("No such file or directory (os error 2)"));
        }
        if let Some(e) = batch_refused(&spec.program) {
            return Err(io::Error::other(e));
        }
        let mut c = Command::new(&spec.program);
        c.args(&spec.args);
        if !spec.dir.is_empty() {
            c.current_dir(&spec.dir);
        }
        if spec.clear {
            c.env_clear();
        }
        for name in &spec.unset {
            c.env_remove(name);
        }
        for (name, value) in &spec.set {
            if name.is_empty() || name.contains('=') {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "an environment variable's name is empty or holds `=`"));
            }
            c.env(name, value);
        }
        c.stdin(match (&from, spec.stdin) {
            (Some(_), _) | (None, 2 | 4) => Stdio::piped(),
            (None, 1) => Stdio::inherit(),
            _ => Stdio::null(),
        });
        // Where the errors are merged into the output, both go into one channel.
        let merged = spec.stderr == 3;
        let stdio = |how: i64| match how {
            1 => Stdio::inherit(),
            2 => Stdio::piped(),
            _ => Stdio::null(),
        };
        c.stdout(stdio(spec.stdout));
        c.stderr(match (merged, spec.stdout) {
            (true, 1) => Stdio::from(io::stdout().as_handle().try_clone_to_owned()?),
            (true, _) => stdio(spec.stdout),
            _ => stdio(spec.stderr),
        });
        let mut child = c.spawn().map_err(spawn_error)?;
        let job = match spec.group {
            true => match Job::of(&child) {
                Ok(job) => Some(job),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(e);
                }
            },
            false => None,
        };
        let mut pipes: [Option<End>; 3] = [None, None, None];
        if let Some(mut input) = child.stdin.take() {
            if let Some(mut f) = from {
                std::thread::spawn(move || {
                    let mut block = vec![0u8; 1 << 16];
                    loop {
                        match f.read(&mut block) {
                            Ok(0) => break,
                            Ok(n) if input.write_all(&block[..n]).is_ok() => {}
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(std::time::Duration::from_millis(1)),
                            _ => break,
                        }
                    }
                });
            } else if spec.stdin == 4 {
                let data = spec.data.clone();
                std::thread::spawn(move || {
                    let _ = input.write_all(&data);
                });
            } else {
                let (to, blocks) = sync_channel::<Vec<u8>>(BLOCKS);
                std::thread::spawn(move || {
                    for block in blocks {
                        if input.write_all(&block).is_err() {
                            break;
                        }
                    }
                });
                pipes[0] = Some(End::ToChild(to));
            }
        }
        if merged && spec.stdout == 2 {
            let (to, blocks) = sync_channel(BLOCKS);
            if let Some(out) = child.stdout.take() {
                pump(out, to.clone());
            }
            if let Some(errors) = child.stderr.take() {
                pump(errors, to);
            }
            pipes[1] = Some(End::FromChild(blocks, VecDeque::new()));
        } else {
            pipes[1] = child.stdout.take().map(reader);
            pipes[2] = child.stderr.take().map(reader);
        }
        let pid = i64::from(child.id());
        Ok(Proc { child: Some(child), job, killed: None, pid, group: spec.group, status: None, ended: None, pipes })
    }

    pub fn fake(program: &FakeProgram, spec: &Spec, from: Option<End>) -> io::Result<Proc> {
        let says = [program.stdout.clone().into_bytes(), program.stderr.clone().into_bytes()];
        let data = Some(spec.data.clone());
        let pipes = super::memory::pipes(says, program.echo, data, from, spec.stdin, spec.stdout, spec.stderr);
        Ok(Proc { child: None, job: None, killed: None, pid: 0, group: false, status: Some(program.status), ended: None, pipes })
    }

    impl Proc {
        /// Windows has no signals: an interrupt (2), a kill (9) and a request to end (15) end
        /// the program, and what it has started when it has a group; others do nothing.
        pub fn signal(&mut self, n: i64) {
            if !matches!(n, 2 | 9 | 15) || self.status.is_some() {
                return;
            }
            let Some(child) = &mut self.child else { return };
            // One that has already ended keeps its own status, and what it started is ended.
            let running = matches!(child.try_wait(), Ok(None));
            if running {
                self.killed = Some(n);
            }
            match &self.job {
                Some(job) => job.end(),
                None if running => {
                    let _ = child.kill();
                }
                None => {}
            }
        }
        fn ended_with(&mut self, status: std::process::ExitStatus) -> i64 {
            // not negative: a status below zero is a signal (`std.process`)
            let n = self.killed.map_or_else(|| i64::from(status.code().unwrap_or(-9) as u32), |signal| -signal);
            self.status = Some(n);
            n
        }
        pub fn try_wait(&mut self) -> Option<i64> {
            if self.status.is_none() {
                if let Some(Ok(Some(status))) = self.child.as_mut().map(std::process::Child::try_wait) {
                    self.ended_with(status);
                }
            }
            self.status
        }
        /// There is nothing to wait on: the caller asks again every millisecond (iowait.rs).
        pub fn watch(&mut self) -> io::Result<iowait::Fd> {
            Ok(0)
        }
        /// Kill the program, unless it has ended and was waited for, and wait.
        pub fn finish(&mut self) {
            if self.try_wait().is_none() {
                self.signal(9);
                if let Some(Ok(status)) = self.child.as_mut().map(std::process::Child::wait) {
                    self.ended_with(status);
                }
            }
        }
    }
}

pub use sys::{fake, start};

impl Proc {
    pub fn id(&self) -> i64 {
        self.pid
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.finish();
    }
}
