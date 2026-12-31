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
    #[cfg(unix)]
    child: Option<std::process::Child>,
    pid: i64,
    group: bool,
    /// The exit status, or minus the signal, once it has been waited for.
    status: Option<i64>,
    /// Raised when the program has ended.
    ended: Option<Signal>,
    /// This program's ends of the pipes to its input, output and error output.
    pub pipes: [Option<End>; 3],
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

/// Elsewhere only the programs of a `Process.fake` run, and they need nothing of the system: a
/// pipe is a buffer in memory, and a program says its part when its pipes are read.
#[cfg(any(not(unix), test))]
#[cfg_attr(unix, allow(dead_code))]
mod memory {
    use std::collections::VecDeque;
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::sync::{Arc, Mutex, PoisonError};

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
                End::ToInput(_) => Err(io::ErrorKind::Unsupported.into()),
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
    use super::*;
    pub use super::memory::{file, End};

    fn unsupported() -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, "`Command` needs a Unix system")
    }

    pub fn start(_: &Spec, _: Option<End>) -> io::Result<Proc> {
        Err(unsupported())
    }

    pub fn fake(program: &FakeProgram, spec: &Spec, from: Option<End>) -> io::Result<Proc> {
        let says = [program.stdout.clone().into_bytes(), program.stderr.clone().into_bytes()];
        let data = Some(spec.data.clone());
        let pipes = super::memory::pipes(says, program.echo, data, from, spec.stdin, spec.stdout, spec.stderr);
        Ok(Proc { pid: 0, group: false, status: Some(program.status), ended: None, pipes })
    }

    impl Proc {
        pub fn signal(&self, _: i64) {}
        pub fn try_wait(&mut self) -> Option<i64> {
            self.status
        }
        pub fn watch(&mut self) -> io::Result<iowait::Fd> {
            Err(unsupported())
        }
        pub fn finish(&mut self) {}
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
