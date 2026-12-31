//! Folders for tests. Each is removed when its guard is dropped, so also when the test panics.
//! A run that was killed cannot do that, so the first folder a process asks for also removes
//! those that are over an hour old and belong to no running process.
//!
//! Included by path in the tests of several crates.
#![allow(dead_code)]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// What every folder's name begins with; the process that made it follows.
const PREFIX: &str = "mizan-test-";
const OLD: Duration = Duration::from_secs(3600);

pub struct TempDir {
    folder: PathBuf,
    /// What the guard stands for: the folder, or a file in it.
    path: PathBuf,
}

/// A new empty folder in the system's temporary folder; `tag` says which test it is for.
pub fn dir(tag: &str) -> TempDir {
    dir_in(&std::env::temp_dir(), tag)
}

/// The same inside `parent`, such as `CARGO_TARGET_TMPDIR`.
pub fn dir_in(parent: &Path, tag: &str) -> TempDir {
    static SWEPT: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static NEXT: AtomicU32 = AtomicU32::new(0);
    {
        let mut swept = SWEPT.lock().unwrap_or_else(|e| e.into_inner());
        if !swept.iter().any(|p| p == parent) {
            sweep(parent);
            swept.push(parent.to_path_buf());
        }
    }
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = parent.join(format!("{PREFIX}{}-{n}-{tag}", std::process::id()));
    // A process of long ago may have had the same number.
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap_or_else(|e| panic!("cannot create {}: {e}", path.display()));
    TempDir { folder: path.clone(), path }
}

fn sweep(parent: &Path) {
    let Ok(entries) = std::fs::read_dir(parent) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.strip_prefix(PREFIX)).and_then(|n| n.split('-').next()).and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let age = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok());
        if age.is_some_and(|a| a > OLD) && !running(pid) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Whether the process `pid` exists. Where that cannot be asked, age alone decides.
fn running(pid: u32) -> bool {
    if cfg!(target_os = "linux") {
        Path::new(&format!("/proc/{pid}")).exists()
    } else if cfg!(unix) {
        std::process::Command::new("kill").args(["-0", &pid.to_string()]).output().is_ok_and(|o| o.status.success())
    } else {
        false
    }
}

impl TempDir {
    /// The same guard, standing for the file `name` in the folder.
    pub fn file(mut self, name: &str) -> TempDir {
        self.path = self.folder.join(name);
        self
    }
}

impl std::ops::Deref for TempDir {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.path
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<OsStr> for TempDir {
    fn as_ref(&self) -> &OsStr {
        self.path.as_os_str()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}
