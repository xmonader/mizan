//! Package manager scenarios: each directory of tests/packages is copied to a fresh temporary
//! directory and its `script.txt` is run there, one directive per line:
//!   $ <args>                    run `mizan <args>` in the copy (expects exit 0 unless `exit` follows)
//!   exit <n>                    exit code of the last run
//!   out ~ <text> / err ~ <text> stdout / stderr of the last run contains text
//!   out !~ <text>               stdout of the last run does not contain text
//!   file <path> ~ <text>        the file contains text
//!   write <path> <text>         replace a file (`\n` is a newline)
//!   append <path> <text>        append to a file (`\n` is a newline)
//!   remove <path>               delete a file or directory
//!   link <path> <target>        make <path> a symbolic link to <target>
//!   git <dir>                   make <dir> a git repository with one commit; `$REV` is its id
//!   serve <dir>                 start `mizan registry serve --root <dir>` on a free 127.0.0.1 port
//!                               (on the same port when restarted); `$REG` is its URL
//!   stop                        stop the registry
//!   droplast <path>             remove the last line of a file
//!   tamper <dir>                append a byte to every file in a directory
//! `$T` is the copy's absolute path, with `/`. Lines starting with `#` are comments; what follows
//! the line `# only: unix below` runs on Unix only.
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// The registry server of a scenario, stopped when dropped.
struct Server(Option<Child>);

impl Server {
    fn stop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn start(&mut self, t: &Path, dir: &str, port: &str) -> Result<String, String> {
        self.stop();
        let addr = format!("127.0.0.1:{}", if port.is_empty() { "0" } else { port });
        let mut c = Command::new(env!("CARGO_BIN_EXE_mizan")).args(["registry", "serve", "--root", dir, "--addr", &addr]).current_dir(t).stdout(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        let mut line = String::new();
        std::io::BufReader::new(c.stdout.take().unwrap()).read_line(&mut line).map_err(|e| e.to_string())?;
        self.0 = Some(c);
        line.trim().strip_prefix("mizan registry listening on ").map(str::to_string).ok_or(format!("registry did not start: `{line}`"))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_dir(&src, &dst);
        } else if e.file_name() != "script.txt" {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

struct Run {
    code: i32,
    out: String,
    err: String,
    checked_exit: bool,
    line: String,
}

fn finish(last: &mut Option<Run>) -> Result<(), String> {
    if let Some(r) = last.take() {
        if !r.checked_exit && r.code != 0 {
            return Err(format!("`{}` exited {}\nstdout:\n{}\nstderr:\n{}", r.line, r.code, r.out, r.err));
        }
    }
    Ok(())
}

fn run_script(name: &str, src: &Path) -> Result<(), String> {
    let t: PathBuf = std::env::temp_dir().join(format!("mizan-pkg-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&t);
    copy_dir(src, &t);
    let script = std::fs::read_to_string(src.join("script.txt")).map_err(|e| format!("no script.txt: {e}"))?;

    let mut rev = String::new();
    let (mut server, mut reg) = (Server(None), String::new());
    let mut last: Option<Run> = None;
    for raw in script.lines() {
        let line = raw.trim();
        if !cfg!(unix) && line == "# only: unix below" {
            eprintln!("note: {name}: the rest of the scenario is `only: unix`");
            break;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // `/` on Windows too: the scripts put `$T` into TOML strings.
        let line = line.replace("$T", &t.to_str().unwrap().replace('\\', "/")).replace("$REV", &rev).replace("$REG", &reg);
        let ctx = |r: &Run| format!("after `{}`\nstdout:\n{}\nstderr:\n{}", r.line, r.out, r.err);
        if let Some(args) = line.strip_prefix("$ ") {
            finish(&mut last)?;
            let args: Vec<&str> = args.split_whitespace().collect();
            let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(&args).current_dir(&t).output().expect("run mizan");
            last = Some(Run {
                code: o.status.code().unwrap_or(-1),
                out: String::from_utf8_lossy(&o.stdout).into_owned(),
                err: String::from_utf8_lossy(&o.stderr).into_owned(),
                checked_exit: false,
                line: line.clone(),
            });
        } else if let Some(n) = line.strip_prefix("exit ") {
            let r = last.as_mut().ok_or("`exit` before a run")?;
            r.checked_exit = true;
            if r.code != n.parse::<i32>().unwrap() {
                return Err(format!("exit {} (expected {n}) {}", r.code, ctx(r)));
            }
        } else if let Some(s) = line.strip_prefix("out !~ ") {
            let r = last.as_ref().ok_or("`out` before a run")?;
            if r.out.contains(s) {
                return Err(format!("stdout contains `{s}` {}", ctx(r)));
            }
        } else if let Some(s) = line.strip_prefix("out ~ ") {
            let r = last.as_ref().ok_or("`out` before a run")?;
            if !r.out.contains(s) {
                return Err(format!("stdout lacks `{s}` {}", ctx(r)));
            }
        } else if let Some(s) = line.strip_prefix("err ~ ") {
            let r = last.as_ref().ok_or("`err` before a run")?;
            if !r.err.contains(s) {
                return Err(format!("stderr lacks `{s}` {}", ctx(r)));
            }
        } else if let Some(rest) = line.strip_prefix("file ") {
            let (p, s) = rest.split_once(" ~ ").ok_or("file <path> ~ <text>")?;
            let text = std::fs::read_to_string(t.join(p)).map_err(|e| format!("cannot read {p}: {e}"))?;
            if !text.contains(s) {
                return Err(format!("{p} lacks `{s}`:\n{text}"));
            }
        } else if let Some(rest) = line.strip_prefix("write ").or_else(|| line.strip_prefix("append ")) {
            let (p, s) = rest.split_once(' ').ok_or("write <path> <text>")?;
            let s = s.replace("\\n", "\n");
            let path = t.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let text = if line.starts_with("append ") { std::fs::read_to_string(&path).unwrap_or_default() + &s } else { s };
            std::fs::write(&path, text).unwrap();
        } else if let Some(rest) = line.strip_prefix("link ") {
            let (p, target) = rest.split_once(' ').ok_or("link <path> <target>")?;
            let path = t.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &path).unwrap();
            #[cfg(not(unix))]
            return Err(format!("`link {target}` must follow `# only: unix below`"));
        } else if let Some(p) = line.strip_prefix("remove ") {
            let path = t.join(p);
            if path.is_dir() {
                std::fs::remove_dir_all(&path).unwrap();
            } else {
                std::fs::remove_file(&path).unwrap();
            }
        } else if let Some(d) = line.strip_prefix("serve ") {
            finish(&mut last)?;
            let port = reg.rsplit(':').next().filter(|_| !reg.is_empty()).unwrap_or("").to_string();
            reg = server.start(&t, d, &port)?;
        } else if line == "stop" {
            finish(&mut last)?;
            server.stop();
        } else if let Some(p) = line.strip_prefix("droplast ") {
            let text = std::fs::read_to_string(t.join(p)).map_err(|e| format!("cannot read {p}: {e}"))?;
            let mut lines: Vec<&str> = text.lines().collect();
            lines.pop();
            std::fs::write(t.join(p), lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        } else if let Some(d) = line.strip_prefix("tamper ") {
            for e in std::fs::read_dir(t.join(d)).map_err(|e| format!("cannot read {d}: {e}"))? {
                let p = e.unwrap().path();
                let mut data = std::fs::read(&p).unwrap();
                data.push(b'!');
                std::fs::write(&p, data).unwrap();
            }
        } else if let Some(d) = line.strip_prefix("git ") {
            let dir = t.join(d);
            git(&dir, &["init", "-q"]);
            git(&dir, &["add", "-A"]);
            git(&dir, &["commit", "-q", "-m", "init"]);
            rev = git(&dir, &["rev-parse", "HEAD"]);
        } else {
            return Err(format!("unknown directive `{line}`"));
        }
    }
    finish(&mut last)?;
    let _ = std::fs::remove_dir_all(&t);
    Ok(())
}

#[test]
fn packages() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/packages");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&base).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    assert!(dirs.len() >= 12, "expected at least 12 package scenarios");
    let mut failed = Vec::new();
    for d in &dirs {
        let name = d.file_name().unwrap().to_string_lossy().into_owned();
        if let Err(e) = run_script(&name, d) {
            failed.push(format!("--- {name}: {e}"));
        }
    }
    assert!(failed.is_empty(), "{} of {} scenarios failed:\n{}", failed.len(), dirs.len(), failed.join("\n"));
}
