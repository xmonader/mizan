//! `mizan run --watch` and `mizan test --watch`: run the command, and again each time a source
//! file of the project changes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, SystemTime};

/// How often the sources are looked at.
const STEP: Duration = Duration::from_millis(200);

type Stamps = BTreeMap<PathBuf, (Option<SystemTime>, u64)>;

/// The files that the sources under `dir` embed.
fn embedded(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for source in stamps(dir, &[]).into_keys().filter(|p| p.extension().is_some_and(|e| e == "mz")) {
        let Ok(text) = std::fs::read_to_string(&source) else { continue };
        let project = source.ancestors().skip(1).find(|d| d.join("mizan.toml").is_file()).or(source.parent());
        found.extend(mizan_check::embed::named(&text).iter().filter_map(|p| Some(project?.join(p))));
    }
    found
}

/// The Mizan files and manifests under `dir`, without hidden directories and `target`, and the
/// files of `more`.
fn stamps(dir: &Path, more: &[PathBuf]) -> Stamps {
    let mut found = Stamps::new();
    let mut open = vec![dir.to_path_buf()];
    while let Some(dir) = open.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                if !name.starts_with('.') && name != "target" {
                    open.push(path);
                }
            } else if name.ends_with(".mz") || name == "mizan.toml" {
                if let Ok(data) = std::fs::metadata(&path) {
                    found.insert(path, (data.modified().ok(), data.len()));
                }
            }
        }
    }
    for path in more {
        let data = std::fs::metadata(path).ok();
        found.insert(path.clone(), (data.as_ref().and_then(|d| d.modified().ok()), data.map_or(0, |d| d.len())));
    }
    found
}

/// The directory whose sources `target`, a file or a project, stands for: the project that
/// holds it, else the file's own directory.
fn root(target: &Path) -> PathBuf {
    if target.is_dir() {
        return target.to_path_buf();
    }
    let dir = target.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    dir.ancestors().find(|d| d.join("mizan.toml").is_file()).unwrap_or(dir).to_path_buf()
}

/// Run mizan with `args` (the command line without `--watch`) until it is interrupted.
pub fn main(args: &[String], target: &str) -> u8 {
    let Ok(exe) = std::env::current_exe() else {
        eprintln!("error: cannot find the `mizan` executable");
        return 1;
    };
    let root = root(Path::new(target));
    loop {
        let more = embedded(&root);
        let seen = stamps(&root, &more);
        let mut child: Option<Child> = match Command::new(&exe).args(args).spawn() {
            Ok(c) => Some(c),
            Err(e) => {
                eprintln!("error: cannot start `mizan`: {e}");
                return 1;
            }
        };
        while stamps(&root, &more) == seen {
            if let Some(status) = child.as_mut().and_then(|c| c.try_wait().ok().flatten()) {
                let how = status.code().map_or_else(|| "was stopped".to_string(), |n| format!("ended with status {n}"));
                eprintln!("[watch] the command {how}; waiting for a change");
                child = None;
            }
            std::thread::sleep(STEP);
        }
        if let Some(mut c) = child {
            let _ = c.kill();
            let _ = c.wait();
        }
        // Let an editor finish writing.
        std::thread::sleep(STEP);
        eprintln!("[watch] the sources changed");
    }
}
