//! The system's notice that directories changed, for `fs.notifier` (std.watch): inotify on
//! Linux. Elsewhere there is none, and the watcher looks at intervals.

use std::fs::File;
use std::io::Read;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
pub(super) fn open(dirs: &[PathBuf]) -> Option<File> {
    use std::ffi::{c_char, c_int, CString};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn inotify_init1(flags: c_int) -> c_int;
        fn inotify_add_watch(fd: c_int, path: *const c_char, mask: u32) -> c_int;
    }
    // IN_NONBLOCK | IN_CLOEXEC, the values of O_NONBLOCK and O_CLOEXEC.
    const FLAGS: c_int = 0o4000 | 0o2000000;
    // IN_MODIFY, ATTRIB, CLOSE_WRITE, MOVED_FROM, MOVED_TO, CREATE, DELETE, DELETE_SELF, MOVE_SELF.
    const MASK: u32 = 0x2 | 0x4 | 0x8 | 0x40 | 0x80 | 0x100 | 0x200 | 0x400 | 0x800;
    if dirs.is_empty() {
        return None;
    }
    // SAFETY: the call takes a flag word.
    let fd = unsafe { inotify_init1(FLAGS) };
    if fd < 0 {
        return None;
    }
    // SAFETY: `fd` was just opened and nothing else owns it.
    let file = unsafe { File::from_raw_fd(fd) };
    for dir in dirs {
        let path = CString::new(dir.as_os_str().as_bytes()).ok()?;
        // SAFETY: `path` is a NUL-terminated string that lives through the call.
        if unsafe { inotify_add_watch(file.as_raw_fd(), path.as_ptr(), MASK) } < 0 {
            // Out of watches, or gone: looking at intervals misses nothing.
            return None;
        }
    }
    Some(file)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn open(_: &[PathBuf]) -> Option<File> {
    None
}

/// Read what has been said, which only matters in that it was said.
pub(super) fn drain(file: Option<&mut File>) -> bool {
    let Some(file) = file else { return false };
    let mut buf = [0u8; 4096];
    let mut any = false;
    while matches!(file.read(&mut buf), Ok(n) if n > 0) {
        any = true;
    }
    any
}
