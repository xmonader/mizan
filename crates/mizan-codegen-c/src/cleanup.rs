//! The files a build makes for itself. Each is removed when its guard is dropped, and also when
//! the build is interrupted: by Ctrl-C, by the terminal going away, or by `kill`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The paths that are to be removed.
static LIVE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn live() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A file or folder that lasts as long as this value.
pub struct Temp(PathBuf);

impl Temp {
    pub fn new(path: PathBuf) -> Temp {
        let mut l = live();
        if l.is_empty() {
            signals::watch();
        }
        l.push(path.clone());
        Temp(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        remove(&self.0);
        let mut l = live();
        if let Some(at) = l.iter().position(|p| *p == self.0) {
            l.swap_remove(at);
        }
        if l.is_empty() {
            signals::release();
        }
    }
}

fn remove(path: &Path) {
    // A compiler that is still running can add a file while the folder is being removed.
    for _ in 0..3 {
        let _ = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
        if !path.exists() {
            return;
        }
    }
}

/// The handlers are in place while there is something to remove, so that a signal otherwise
/// does what it always did, in a debugger started after a build for example.
#[cfg(unix)]
mod signals {
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Mutex, Once};

    const DEFAULT: usize = 0;
    const IGNORE: usize = 1;
    /// SIGHUP, SIGINT and SIGTERM: the same numbers on every Unix.
    const ENDING: [i32; 3] = [1, 2, 15];

    static PENDING: AtomicI32 = AtomicI32::new(0);
    static BEFORE: Mutex<[usize; 3]> = Mutex::new([DEFAULT; 3]);

    extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
        fn raise(signum: i32) -> i32;
    }

    extern "C" fn note(signum: i32) {
        PENDING.store(signum, Ordering::SeqCst);
    }

    pub fn watch() {
        let mut before = BEFORE.lock().unwrap_or_else(|e| e.into_inner());
        for (signum, old) in ENDING.into_iter().zip(before.iter_mut()) {
            *old = unsafe { signal(signum, note as extern "C" fn(i32) as usize) };
            // What `nohup` or a shell's background job ignores stays ignored.
            if *old == IGNORE {
                unsafe { signal(signum, IGNORE) };
            }
        }
        // Nothing may be removed inside a handler, so a thread does it, also while the others
        // wait for a compiler.
        static THREAD: Once = Once::new();
        THREAD.call_once(|| {
            std::thread::spawn(|| loop {
                std::thread::sleep(std::time::Duration::from_millis(20));
                let signum = PENDING.load(Ordering::SeqCst);
                if signum != 0 {
                    super::live().iter().for_each(|p| super::remove(p));
                    end(signum);
                }
            });
        });
    }

    /// Nothing is left to remove: put back what was there, and end now if a signal asked for it.
    pub fn release() {
        let before = BEFORE.lock().unwrap_or_else(|e| e.into_inner());
        for (signum, old) in ENDING.into_iter().zip(*before) {
            unsafe { signal(signum, old) };
        }
        let signum = PENDING.load(Ordering::SeqCst);
        if signum != 0 {
            end(signum);
        }
    }

    /// End the process by the signal, as if it had not been caught.
    fn end(signum: i32) {
        unsafe {
            signal(signum, DEFAULT);
            raise(signum);
        }
    }
}

#[cfg(windows)]
mod signals {
    use std::sync::Once;

    extern "system" {
        fn SetConsoleCtrlHandler(handler: unsafe extern "system" fn(u32) -> i32, add: i32) -> i32;
    }

    /// Runs on a thread of its own. Saying "not handled" lets the process end as usual.
    unsafe extern "system" fn ending(_event: u32) -> i32 {
        super::live().iter().for_each(|p| super::remove(p));
        0
    }

    pub fn watch() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| unsafe {
            SetConsoleCtrlHandler(ending, 1);
        });
    }

    pub fn release() {}
}

#[cfg(not(any(unix, windows)))]
mod signals {
    pub fn watch() {}
    pub fn release() {}
}
