//! The cache of compiled objects (docs/native.md): one file per entry, named by the hash of
//! everything that went into it.
//!
//! An entry records the hash of its object and the size and time of every system header the
//! compiler read, so a damaged or out of date entry is not used. Entries are written whole under
//! another name and renamed into place, so builds that run at the same time never read half of
//! one. A directory that another user owns or can write to is not used at all.
use mizan_check::sha256;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MAGIC: &str = "mizan-object 1";
const DEFAULT_LIMIT_MB: u64 = 256;

pub struct Cache {
    dir: PathBuf,
}

fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// `MIZAN_CACHE`, else the user's cache folder. `MIZAN_CACHE=off` turns the cache off.
fn location() -> Option<PathBuf> {
    if let Some(d) = var("MIZAN_CACHE") {
        return (d != Path::new("off") && d != Path::new("0")).then_some(d);
    }
    let absolute = |name| var(name).filter(|p| p.is_absolute());
    if cfg!(windows) {
        return Some(absolute("LOCALAPPDATA")?.join("mizan").join("cache"));
    }
    if let Some(d) = absolute("XDG_CACHE_HOME") {
        return Some(d.join("mizan"));
    }
    let home = absolute("HOME")?;
    Some(home.join(if cfg!(target_os = "macos") { "Library/Caches" } else { ".cache" }).join("mizan"))
}

/// Create the directory `dir`, private to the user where the system has file modes.
pub fn create_private_dir(dir: &Path, parents: bool) -> std::io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(parents);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// A name no other build uses.
pub fn unique_name(stem: &str) -> String {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{stem}-{}-{nanos}-{n}", std::process::id())
}

/// Is `dir` ours, and writable by nobody else?
#[cfg(unix)]
fn trusted(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    // A file made now belongs to us: the standard library has no other way to ask who we are.
    let probe = dir.join(unique_name(".probe"));
    let Ok(mine) = fs::OpenOptions::new().write(true).create_new(true).open(&probe).and_then(|f| f.metadata()) else { return false };
    let _ = fs::remove_file(&probe);
    fs::metadata(dir).is_ok_and(|d| d.is_dir() && d.uid() == mine.uid() && d.mode() & 0o022 == 0)
}

#[cfg(not(unix))]
fn trusted(dir: &Path) -> bool {
    dir.is_dir()
}

fn hex(data: &[u8]) -> String {
    sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// The key of an entry made from `parts`.
pub fn key(parts: &[&str]) -> String {
    let mut all = Vec::new();
    for p in parts {
        all.extend_from_slice(&(p.len() as u64).to_le_bytes());
        all.extend_from_slice(p.as_bytes());
    }
    hex(&all)
}

/// Size and modification time of `path`, as an entry records them.
fn stamp(path: &Path) -> Option<String> {
    let m = fs::metadata(path).ok()?;
    let t = m.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    Some(format!("{} {}", m.len(), t.as_nanos()))
}

impl Cache {
    pub fn open() -> Option<Cache> {
        let dir = location()?;
        // The entries are made from a directory below, so a relative path keeps its meaning.
        let dir = std::env::current_dir().ok()?.join(dir);
        create_private_dir(&dir, true).ok()?;
        trusted(&dir).then_some(Cache { dir })
    }

    /// The object stored under `key`, if it is whole and its headers are unchanged.
    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.dir.join(format!("{key}.o"));
        let data = fs::read(&path).ok()?;
        let mut at = 0;
        let mut line = || {
            let end = at + data[at..].iter().position(|&b| b == b'\n')?;
            let l = std::str::from_utf8(&data[at..end]).ok()?;
            at = end + 1;
            Some(l)
        };
        if line()? != MAGIC {
            return None;
        }
        let sum = line()?;
        loop {
            let l = line()?;
            if l.is_empty() {
                break;
            }
            let mut f = l.splitn(3, ' ');
            let (len, time, dep) = (f.next()?, f.next()?, f.next()?);
            if stamp(Path::new(dep))? != format!("{len} {time}") {
                return None;
            }
        }
        let object = &data[at..];
        if hex(object) != sum {
            return None;
        }
        // The time of an entry says when it was last used.
        if let Ok(f) = fs::OpenOptions::new().write(true).open(&path) {
            let _ = f.set_modified(SystemTime::now());
        }
        Some(object.to_vec())
    }

    /// Store `object`, made from the headers `deps`. A failure only means there is no entry.
    pub fn put(&self, key: &str, object: &[u8], deps: &[PathBuf]) {
        let mut data = format!("{MAGIC}\n{}\n", hex(object));
        for d in deps {
            let (Some(s), Some(p)) = (stamp(d), d.to_str()) else { return };
            data.push_str(&format!("{s} {p}\n"));
        }
        data.push('\n');
        let tmp = self.dir.join(unique_name(".tmp"));
        let written = fs::OpenOptions::new().write(true).create_new(true).open(&tmp).and_then(|mut f| {
            f.write_all(data.as_bytes())?;
            f.write_all(object)
        });
        if written.is_err() || fs::rename(&tmp, self.dir.join(format!("{key}.o"))).is_err() {
            let _ = fs::remove_file(&tmp);
        }
        self.prune();
    }

    /// Keep the directory below `MIZAN_CACHE_MAX_MB`, removing the entries used longest ago.
    fn prune(&self) {
        let limit = std::env::var("MIZAN_CACHE_MAX_MB").ok().and_then(|s| s.parse().ok()).unwrap_or(DEFAULT_LIMIT_MB).saturating_mul(1 << 20);
        let Ok(dir) = fs::read_dir(&self.dir) else { return };
        let mut entries = Vec::new();
        let mut total = 0;
        for e in dir.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            let Ok(m) = e.metadata() else { continue };
            let time = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if name.starts_with(".tmp") || name.starts_with(".probe") {
                // Left behind by a build that was killed.
                if time.elapsed().is_ok_and(|a| a > Duration::from_secs(3600)) {
                    let _ = fs::remove_file(e.path());
                }
            } else if name.len() == 66 && name.ends_with(".o") {
                total += m.len();
                entries.push((time, m.len(), e.path()));
            }
        }
        if total <= limit {
            return;
        }
        entries.sort();
        for (_, len, path) in entries {
            if total <= limit / 5 * 4 {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total -= len;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> Cache {
        let dir = std::env::temp_dir().join(unique_name("mizan-cache-test"));
        create_private_dir(&dir, false).unwrap();
        Cache { dir }
    }

    #[test]
    fn a_damaged_or_outdated_entry_is_absent() {
        let c = fresh();
        let header = c.dir.join("h.h");
        fs::write(&header, "int x;").unwrap();
        let k = key(&["a", "b"]);
        assert_ne!(k, key(&["ab", ""]));
        c.put(&k, b"object\nbytes", std::slice::from_ref(&header));
        assert_eq!(c.get(&k).as_deref(), Some(&b"object\nbytes"[..]));
        let path = c.dir.join(format!("{k}.o"));
        let whole = fs::read(&path).unwrap();
        for cut in 0..whole.len() {
            fs::write(&path, &whole[..cut]).unwrap();
            assert_eq!(c.get(&k), None, "cut at {cut}");
        }
        let mut wrong = whole.clone();
        *wrong.last_mut().unwrap() ^= 1;
        fs::write(&path, &wrong).unwrap();
        assert_eq!(c.get(&k), None);
        fs::write(&path, &whole).unwrap();
        fs::write(&header, "int longer;").unwrap();
        assert_eq!(c.get(&k), None, "the header changed");
        let _ = fs::remove_dir_all(&c.dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_others_can_write_is_not_used() {
        use std::os::unix::fs::PermissionsExt;
        let c = fresh();
        assert!(trusted(&c.dir));
        fs::set_permissions(&c.dir, fs::Permissions::from_mode(0o770)).unwrap();
        assert!(!trusted(&c.dir));
        let _ = fs::remove_dir_all(&c.dir);
    }
}
