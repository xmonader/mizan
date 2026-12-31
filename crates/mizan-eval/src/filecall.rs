//! Open files (`std.file`). The native runtime's port is `file.c`. A `FileHandle` is an index
//! into the std state; `File` (std/file.mz) is a resource around it, so one task at a time uses it.
use super::{fs_err, io_fs, Target};
use crate::interp::{Interp, R};
use crate::sched::Wait;
use crate::value::{ok, Cap, Value};
use mizan_syntax::Span;
use std::cell::RefCell;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// A file of `Fs.fake()`: its contents, what of them `sync` has made durable, and its locks.
/// Entries and open files share it.
#[derive(Default)]
pub(super) struct InodeData {
    pub(super) data: Vec<u8>,
    synced: Vec<u8>,
    pub(super) mtime: i64,
    /// Permissions, once `set_permissions` changed them.
    pub(super) mode: Option<i64>,
    shared: usize,
    exclusive: bool,
}
pub(super) type Inode = Rc<RefCell<InodeData>>;

/// A fake file holds at most this much.
const FAKE_MAX: i64 = 1 << 30;

enum Backing {
    Real(File),
    Fake { store: usize, inode: Inode, epoch: u64 },
}

pub(super) struct OpenFile {
    path: String,
    write: bool,
    /// The lock held: exclusive or shared.
    held: Option<bool>,
    backing: Backing,
}

impl OpenFile {
    fn other<'a>(&self, message: &str) -> Value<'a> {
        other(&self.path, message)
    }

    /// Give up the lock of a fake file; a real file's goes with its descriptor.
    fn release(&mut self) {
        if let (Some(excl), Backing::Fake { inode, .. }) = (self.held.take(), &self.backing) {
            let mut i = inode.borrow_mut();
            if excl {
                i.exclusive = false;
            } else {
                i.shared = i.shared.saturating_sub(1);
            }
        }
    }

    /// `Some(true)` when the lock is now held, `Some(false)` when another open file holds it.
    fn lock<'a>(&mut self, excl: bool) -> Result<bool, Value<'a>> {
        if excl && !self.write {
            return Err(fs_err("FsDenied", &self.path, None));
        }
        if let Some(held) = self.held {
            return if held == excl { Ok(true) } else { Err(self.other("already locked the other way: unlock first")) };
        }
        let got = match &self.backing {
            Backing::Real(f) => {
                let r = if excl { f.try_lock() } else { f.try_lock_shared() };
                match r {
                    Ok(()) => true,
                    Err(std::fs::TryLockError::WouldBlock) => false,
                    Err(std::fs::TryLockError::Error(e)) => return Err(io_fs(&self.path, &e)),
                }
            }
            Backing::Fake { inode, .. } => {
                let mut i = inode.borrow_mut();
                let free = !i.exclusive && (!excl || i.shared == 0);
                if free && excl {
                    i.exclusive = true;
                } else if free {
                    i.shared += 1;
                }
                free
            }
        };
        if got {
            self.held = Some(excl);
        }
        Ok(got)
    }
}

fn other<'a>(path: &str, message: &str) -> Value<'a> {
    fs_err("FsOther", path, Some(message.into()))
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Int(n) | Value::Duration(n) => *n,
        _ => 0,
    }
}

fn bytes<'v>(v: &'v Value) -> &'v [u8] {
    match v {
        Value::Bytes(b) => b,
        _ => &[],
    }
}

fn read_real(f: &mut File, at: u64, count: u64) -> std::io::Result<Vec<u8>> {
    f.seek(SeekFrom::Start(at))?;
    let mut out = Vec::new();
    f.take(count).read_to_end(&mut out)?;
    Ok(out)
}

fn write_real(f: &mut File, at: u64, data: &[u8]) -> std::io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    f.seek(SeekFrom::Start(at))?;
    f.write_all(data)
}

impl<'a> Interp<'a> {
    /// The built-ins behind `File`, `Fs.sync_dir` and `Fs.crash`; `None` for another one.
    pub(super) fn file_op(&mut self, m: &str, c: Cap, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> R<Option<Value<'a>>> {
        Ok(Some(match (m, c) {
            ("fs_handle_open", _) => {
                let path = super::str_of(a0).to_string();
                self.open_file(c, path, int(a1))
            }
            ("fs_sync_dir", _) => self.sync_dir(c, &super::str_of(a0)),
            ("fs_crash", _) => {
                if !self.crash(c) {
                    return self.panic(span, "`crash` needs a fake file system (`Fs.fake`)");
                }
                Value::Unit
            }
            ("file_lock_wait", Cap::File(id)) => self.lock_wait(id, matches!(a0, Value::Bool(true)), int(a1), span)?,
            ("file_close", Cap::File(id)) => {
                if let Some(mut f) = self.std.borrow_mut().open_files[id].take() {
                    f.release();
                }
                Value::Unit
            }
            (_, Cap::File(id)) => self.on_file(m, id, a0, a1),
            _ => return Ok(None),
        }))
    }

    fn open_file(&mut self, c: Cap, path: String, mode: i64) -> Value<'a> {
        let write = matches!(c, Cap::Fs | Cap::FsAt { write: true, .. });
        let target = match self.fs_target(c, &path) {
            Ok(t) => t,
            Err(e) => return e,
        };
        if mode != 0 && !write {
            return fs_err("FsDenied", &path, None);
        }
        let backing = match target {
            Target::Real(pb) => {
                let mut o = std::fs::OpenOptions::new();
                o.read(true).write(mode != 0).create(mode == 2).create_new(mode == 3);
                // Opening a pipe must not wait for its other end.
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, NONBLOCK_NOCTTY);
                match o.open(&pb) {
                    Ok(f) => match f.metadata() {
                        Ok(md) if md.is_dir() => return other(&path, "is a directory"),
                        Ok(md) if !md.is_file() => return other(&path, "not a regular file"),
                        Ok(_) => Backing::Real(f),
                        Err(e) => return io_fs(&path, &e),
                    },
                    Err(e) if e.kind() == std::io::ErrorKind::IsADirectory => return other(&path, "is a directory"),
                    Err(e) => return io_fs(&path, &e),
                }
            }
            Target::Fake(s, k) => {
                let std = &mut *self.std.borrow_mut();
                let st = &mut std.stores[s];
                if k.is_empty() || st.dirs.contains(&k) {
                    return other(&path, "is a directory");
                }
                let inode = match st.files.get(&k) {
                    Some(_) if mode == 3 => return fs_err("FsExists", &path, None),
                    Some(i) => i.clone(),
                    None if mode <= 1 || !k.rsplit_once('/').is_none_or(|(par, _)| st.dirs.contains(par)) => {
                        return fs_err("FsNotFound", &path, None)
                    }
                    None => st.files.entry(k).or_default().clone(),
                };
                Backing::Fake { store: s, inode, epoch: st.epoch }
            }
        };
        let files = &mut self.std.borrow_mut().open_files;
        files.push(Some(OpenFile { path, write: mode != 0, held: None, backing }));
        ok(Value::Cap(Cap::File(files.len() - 1)))
    }

    /// Run `f` on an open file: an error when it was closed (by `crash`).
    fn with_file<T>(&mut self, id: usize, f: impl FnOnce(&mut OpenFile) -> T) -> Result<T, Value<'a>> {
        let std = &mut *self.std.borrow_mut();
        match &mut std.open_files[id] {
            Some(o) => match &o.backing {
                Backing::Fake { store, epoch, .. } if std.stores[*store].epoch != *epoch => Err(o.other("the file is closed")),
                _ => Ok(f(o)),
            },
            None => Err(other("", "the file is closed")),
        }
    }

    fn on_file(&mut self, m: &str, id: usize, a0: &Value<'a>, a1: &Value<'a>) -> Value<'a> {
        let (x, y) = (a0, a1);
        // The checks of the arguments come before that of the handle, as in file.c.
        let early = {
            let std = self.std.borrow();
            std.open_files[id].as_ref().and_then(|o| match m {
                "file_read_at" if int(x) < 0 || int(y) < 0 => Some(o.other("negative offset or count")),
                "file_write_at" if int(x) < 0 => Some(o.other("negative offset")),
                "file_write_at" if int(x).checked_add(bytes(y).len() as i64).is_none() => Some(o.other("offset is too large")),
                "file_set_len" if int(x) < 0 => Some(o.other("negative length")),
                "file_write_at" | "file_set_len" if !o.write => Some(fs_err("FsDenied", &o.path, None)),
                "file_try_lock" if matches!(x, Value::Bool(true)) && !o.write => Some(fs_err("FsDenied", &o.path, None)),
                _ => None,
            })
        };
        if let Some(e) = early {
            return e;
        }
        let r = self.with_file(id, |o| {
            let path = o.path.clone();
            let unit = |r: std::io::Result<()>| match r {
                Ok(()) => ok(Value::Unit),
                Err(e) => io_fs(&path, &e),
            };
            match m {
                "file_read_at" => {
                    let (at, count) = (int(x) as u64, int(y) as u64);
                    match &mut o.backing {
                        Backing::Real(f) => match read_real(f, at, count.min(i64::MAX as u64 - at)) {
                            Ok(b) => ok(Value::Bytes(Rc::new(b))),
                            Err(e) => io_fs(&path, &e),
                        },
                        Backing::Fake { inode, .. } => {
                            let i = inode.borrow();
                            let from = (at as usize).min(i.data.len());
                            let n = (count as usize).min(i.data.len() - from);
                            ok(Value::Bytes(Rc::new(i.data[from..from + n].to_vec())))
                        }
                    }
                }
                "file_write_at" => {
                    let (at, data) = (int(x), bytes(y));
                    match &mut o.backing {
                        Backing::Real(f) => unit(write_real(f, at as u64, data)),
                        Backing::Fake { inode, .. } => {
                            let end = at + data.len() as i64;
                            if end > FAKE_MAX {
                                return o.other("file is too large");
                            }
                            if !data.is_empty() {
                                let mut i = inode.borrow_mut();
                                if end as usize > i.data.len() {
                                    i.data.resize(end as usize, 0);
                                }
                                i.data[at as usize..end as usize].copy_from_slice(data);
                            }
                            ok(Value::Unit)
                        }
                    }
                }
                "file_len" => match &o.backing {
                    Backing::Real(f) => match f.metadata() {
                        Ok(md) => ok(Value::Int(md.len() as i64)),
                        Err(e) => io_fs(&path, &e),
                    },
                    Backing::Fake { inode, .. } => ok(Value::Int(inode.borrow().data.len() as i64)),
                },
                "file_set_len" => match &o.backing {
                    Backing::Real(f) => unit(f.set_len(int(x) as u64)),
                    Backing::Fake { .. } if int(x) > FAKE_MAX => o.other("file is too large"),
                    Backing::Fake { inode, .. } => {
                        inode.borrow_mut().data.resize(int(x) as usize, 0);
                        ok(Value::Unit)
                    }
                },
                "file_sync" => match &o.backing {
                    Backing::Real(f) => unit(if matches!(x, Value::Bool(true)) { f.sync_data() } else { f.sync_all() }),
                    Backing::Fake { inode, .. } => {
                        let mut i = inode.borrow_mut();
                        i.synced = i.data.clone();
                        ok(Value::Unit)
                    }
                },
                "file_try_lock" => match o.lock(matches!(x, Value::Bool(true))) {
                    Ok(got) => ok(Value::Bool(got)),
                    Err(e) => e,
                },
                "file_unlock" => {
                    let real = match &o.backing {
                        Backing::Real(f) if o.held.is_some() => f.unlock(),
                        _ => Ok(()),
                    };
                    o.release();
                    unit(real)
                }
                _ => o.other("internal error: unknown file operation"),
            }
        });
        let r = r.unwrap_or_else(|e| e);
        if matches!(m, "file_write_at" | "file_set_len") {
            self.touch(id);
        }
        r
    }

    /// A fake file that was written gets the next modification time.
    fn touch(&mut self, id: usize) {
        let std = &mut *self.std.borrow_mut();
        if let Some(Backing::Fake { store, inode, .. }) = std.open_files[id].as_ref().map(|o| &o.backing) {
            std.stores[*store].ticks += 1;
            inode.borrow_mut().mtime = std.stores[*store].ticks;
        }
    }

    /// Nothing wakes a waiter for a lock, so it looks again, after 1 ms and then up to every
    /// 20 ms, parked meanwhile.
    fn lock_wait(&mut self, id: usize, excl: bool, timeout_ms: i64, span: Span) -> R<Value<'a>> {
        let until = Instant::now().checked_add(Duration::from_millis(timeout_ms.max(0) as u64));
        let mut step = 1;
        loop {
            match self.with_file(id, |o| o.lock(excl)).and_then(|r| r) {
                Ok(got) if got || until.is_some_and(|u| self.timed_out(u)) => return Ok(ok(Value::Bool(got))),
                Ok(_) => {}
                Err(e) => return Ok(e),
            }
            let next = Instant::now() + Duration::from_millis(step);
            let next = until.map_or(next, |u| u.min(next));
            self.block_for(Wait { what: "wait for a file lock (I/O)".into(), keys: Vec::new(), until: Some(next), io: None }, span)?;
            step = (step * 2).min(20);
        }
    }

    fn sync_dir(&mut self, c: Cap, path: &str) -> Value<'a> {
        match self.fs_target(c, path) {
            Err(e) => e,
            Ok(Target::Real(pb)) => {
                let pb = if pb.as_os_str().is_empty() { ".".into() } else { pb };
                // Windows cannot open a directory this way, and NTFS journals what one holds.
                let synced = if cfg!(windows) {
                    std::fs::metadata(&pb).and_then(|md| if md.is_dir() { Ok(()) } else { Err(not_a_directory()) })
                } else {
                    File::open(&pb).and_then(|f| {
                        if !f.metadata()?.is_dir() {
                            return Err(not_a_directory());
                        }
                        f.sync_all()
                    })
                };
                match synced {
                    Ok(()) => ok(Value::Unit),
                    Err(e) => io_fs(path, &e),
                }
            }
            Ok(Target::Fake(s, k)) => {
                let std = &mut *self.std.borrow_mut();
                let st = &mut std.stores[s];
                if st.files.contains_key(&k) {
                    return io_fs(path, &not_a_directory());
                }
                if !(k.is_empty() || st.dirs.contains(&k)) {
                    return fs_err("FsNotFound", path, None);
                }
                let child = |x: &str| x.rsplit_once('/').map_or("", |(par, _)| par) == k;
                st.durable_files.retain(|x, _| !child(x));
                st.durable_files.extend(st.files.iter().filter(|(x, _)| child(x)).map(|(x, i)| (x.clone(), i.clone())));
                st.durable_dirs.retain(|x| !child(x));
                st.durable_dirs.extend(st.dirs.iter().filter(|x| child(x)).cloned());
                ok(Value::Unit)
            }
        }
    }

    /// Lose what was not synced; false for a real file system.
    fn crash(&mut self, c: Cap) -> bool {
        let Cap::FsAt { id, .. } = c else { return false };
        let std = &mut *self.std.borrow_mut();
        let Some(s) = std.roots[id].0 else { return false };
        let st = &mut std.stores[s];
        st.epoch += 1;
        st.files = st.durable_files.clone();
        st.dirs = st.durable_dirs.clone();
        // What is under a directory that did not survive is gone too.
        let dirs = st.durable_dirs.clone();
        let kept = |x: &str| x.match_indices('/').all(|(i, _)| dirs.contains(&x[..i]));
        st.files.retain(|x, _| kept(x));
        st.dirs.retain(|x| kept(x));
        st.durable_files.retain(|x, _| kept(x));
        st.durable_dirs.retain(|x| kept(x));
        for i in st.files.values() {
            let mut i = i.borrow_mut();
            i.data = i.synced.clone();
            i.shared = 0;
            i.exclusive = false;
        }
        true
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) const NONBLOCK_NOCTTY: i32 = 0o4000 | 0o400;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
pub(super) const NONBLOCK_NOCTTY: i32 = 0x4 | 0x20000;

/// What the fake file system says where Unix says `ENOTDIR`, the same on every host (20 is
/// another error on Windows).
fn not_a_directory() -> std::io::Error {
    std::io::Error::other("Not a directory (os error 20)")
}
