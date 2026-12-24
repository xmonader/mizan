//! The fast path of `mizan run` (docs/performance.md): a checked program that the C backend
//! supports is compiled to a native executable, kept in a content-addressed cache, and executed
//! in place of the reference interpreter. Its output, panic messages and exit status are the
//! interpreter's (the differential tests in `tests/native.rs` hold the two to that), because it
//! runs with the interpreter's deterministic task schedule.
//!
//! The cache key is the SHA-256 of the generated C (which embeds the whole C runtime and every
//! rendered source snippet), the identity of the `mizan` executable and of the C compiler, and
//! the compiler flags. A program the backend rejects, or a missing or failing C compiler, falls
//! back to the interpreter without a word, unless `--engine native` asked for native code.
//!
//! A second, smaller index (`front/`) maps a single source file's exact text (with its path, the
//! `mizan` executable and the C compiler) to the executable built from it and to the warnings
//! its check printed. A run of an unchanged file finds the executable there, prints the same
//! warnings and starts it without parsing, checking or generating C.
use mizan_syntax::ast::Module;
use mizan_syntax::SourceMap;
use std::path::{Path, PathBuf};

/// How `mizan run` executes a program.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    /// Native code when the C backend and a C compiler can run the program, else the interpreter.
    Auto,
    /// Always native code; an unsupported program or a missing C compiler is an error.
    Native,
    /// Always the reference interpreter (crates/mizan-eval).
    Interp,
}

impl Engine {
    pub fn parse(s: &str) -> Option<Engine> {
        match s {
            "auto" => Some(Engine::Auto),
            "native" => Some(Engine::Native),
            "interp" | "interpreter" | "reference" => Some(Engine::Interp),
            _ => None,
        }
    }

    /// The engine `MIZAN_ENGINE` names, else `Auto`.
    pub fn from_env() -> Result<Engine, String> {
        match std::env::var("MIZAN_ENGINE") {
            Ok(s) if !s.is_empty() => Engine::parse(&s).ok_or_else(|| format!("error: unknown engine `{s}` in MIZAN_ENGINE (expected auto, native or interp)")),
            _ => Ok(Engine::Auto),
        }
    }
}

/// The optimization level of cached executables: `-O1` compiles the C runtime about 25% faster
/// than `-O2` and runs the benchmarks within a few percent of it (docs/performance.md).
const OPT: &str = "-O1";
/// Executables kept in the cache before the least recently used are removed.
const MAX_ENTRIES: usize = 256;
/// Bumped when the layout or the meaning of a cache entry changes.
const CACHE_FORMAT: &str = "mizan-run-cache-2";

/// Whether the fast-path log (`MIZAN_RUN_LOG=1`) is on.
fn logging() -> bool {
    std::env::var("MIZAN_RUN_LOG").map(|v| !v.is_empty() && v != "0").unwrap_or(false)
}

fn log(msg: &str) {
    if logging() {
        eprintln!("note: mizan run: {msg}");
    }
}

/// The cache directory: `MIZAN_CACHE_DIR`, else `$XDG_CACHE_HOME/mizan`, else `~/.cache/mizan`.
pub fn cache_dir() -> PathBuf {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(d) = env("MIZAN_CACHE_DIR") {
        return d;
    }
    if let Some(d) = env("XDG_CACHE_HOME") {
        return d.join("mizan");
    }
    if let Some(h) = env("HOME").or_else(|| env("USERPROFILE")) {
        return h.join(".cache").join("mizan");
    }
    std::env::temp_dir().join("mizan-cache")
}

/// Find `cc` (a path or a name looked up in `PATH`).
fn resolve(cc: &str) -> Option<PathBuf> {
    let p = Path::new(cc);
    if p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    let exts: &[&str] = if cfg!(windows) { &["", ".exe"] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|d| exts.iter().map(|e| d.join(format!("{cc}{e}"))).find(|c| c.is_file()))
}

/// Size and modification time of a file, as a cheap identity.
fn stamp(p: &Path) -> String {
    match std::fs::metadata(p) {
        Ok(m) => {
            let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
            format!("{}:{t}", m.len())
        }
        Err(_) => "-".into(),
    }
}

/// Try to run the program natively. `None`: run it in the interpreter instead (nothing has been
/// printed). `Some(code)`: the program ran (or, with `Engine::Native`, could not), with this exit
/// status. On Unix a successful start replaces this process and never returns.
/// `front`: the file name, its source and the warnings its check printed, for a single-file
/// program whose run may later skip the front end (`run_cached_source`).
pub fn run(mods: &[Module], info: &mizan_check::CheckOutput, sm: &SourceMap, args: &[String], engine: Engine, front: Option<(&str, &str, &str)>) -> Option<u8> {
    let forced = engine == Engine::Native;
    let fail = |msg: String| -> Option<u8> {
        if forced {
            eprintln!("error: --engine native: {msg}");
            Some(1)
        } else {
            log(&format!("{msg}; using the interpreter"));
            None
        }
    };
    let cc_name = cc_name();
    let Some(cc) = resolve(&cc_name) else {
        return fail(format!("no C compiler `{cc_name}` found"));
    };
    let c = match mizan_codegen_c::compile(mods, info, sm) {
        Ok(c) => format!("#define MZ_SCHED_DEFAULT 0\n{c}"),
        Err(d) => {
            if forced {
                for x in &d {
                    eprint!("{}", x.render(sm));
                }
                eprintln!("{} error(s)", d.len());
                return Some(1);
            }
            let codes: Vec<&str> = d.iter().map(|x| x.code).collect();
            log(&format!("the C backend does not support this program ({}); using the interpreter", codes.join(", ")));
            return None;
        }
    };
    let libs = mizan_codegen_c::foreign_libs(mods);
    let key_text = format!("{}{}\0", toolchain(&cc), libs.join(","));
    let mut buf = key_text.into_bytes();
    buf.extend_from_slice(c.as_bytes());
    let key = mizan_check::sha256::hex(&mizan_check::sha256::digest(&buf));
    let dir = cache_dir().join("run").join(&key[..2]);
    let bin = dir.join(if cfg!(windows) { format!("{key}.exe") } else { key.clone() });
    if bin.is_file() {
        log(&format!("cache hit {}", bin.display()));
        // Mark it recently used, for the eviction in `prune`.
        if let Ok(f) = std::fs::File::options().append(true).open(&bin) {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
    } else {
        let t0 = std::time::Instant::now();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return fail(format!("cannot create the cache directory {}: {e}", dir.display()));
        }
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let tmp = dir.join(format!("tmp-{}-{nanos}{}", std::process::id(), if cfg!(windows) { ".exe" } else { "" }));
        if let Err(e) = mizan_codegen_c::build_executable_opt(&c, &tmp, &cc.display().to_string(), OPT, &libs) {
            let _ = std::fs::remove_file(&tmp);
            return fail(e);
        }
        if let Err(e) = std::fs::rename(&tmp, &bin) {
            let _ = std::fs::remove_file(&tmp);
            return fail(format!("cannot write {}: {e}", bin.display()));
        }
        log(&format!("compiled {} in {} ms", bin.display(), t0.elapsed().as_millis()));
        prune(&cache_dir().join("run"));
    }
    if let Some((file, src, warnings)) = front {
        write_front(&front_key(file, src, &cc), &key, warnings);
    }
    exec(&bin, args, forced)
}

fn cc_name() -> String {
    std::env::var("CC").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "cc".into())
}

/// What every cache key shares: the cache format, this `mizan` and the C compiler and flags.
fn toolchain(cc: &Path) -> String {
    let exe = std::env::current_exe().map(|p| stamp(&p)).unwrap_or_default();
    format!("{CACHE_FORMAT}\0{}\0{exe}\0{}\0{}\0{OPT}\0", env!("CARGO_PKG_VERSION"), cc.display(), stamp(cc))
}

fn front_key(file: &str, src: &str, cc: &Path) -> String {
    let mut buf = format!("{}front\0{file}\0", toolchain(cc)).into_bytes();
    buf.extend_from_slice(src.as_bytes());
    mizan_check::sha256::hex(&mizan_check::sha256::digest(&buf))
}

fn front_path(key: &str) -> PathBuf {
    cache_dir().join("front").join(&key[..2]).join(key)
}

/// Record that the source behind `fkey` builds to the executable `key` and checks with these
/// warnings (rendered as the check printed them).
fn write_front(fkey: &str, key: &str, warnings: &str) {
    let p = front_path(fkey);
    let Some(dir) = p.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let tmp = dir.join(format!("tmp-{}-{nanos}", std::process::id()));
    if std::fs::write(&tmp, format!("{key}\n{warnings}")).is_ok() && std::fs::rename(&tmp, &p).is_ok() {
        return;
    }
    let _ = std::fs::remove_file(&tmp);
}

/// The warm path of `mizan run file.mz`: when this exact source (at this path, with this `mizan`
/// and C compiler) was built before and its executable is still cached, print the warnings its
/// check printed and start it. `None`: nothing was found or printed; take the ordinary path.
pub fn run_cached_source(file: &str, src: &str, args: &[String], engine: Engine) -> Option<u8> {
    if engine == Engine::Interp {
        return None;
    }
    let cc = resolve(&cc_name())?;
    let fkey = front_key(file, src, &cc);
    let entry = std::fs::read_to_string(front_path(&fkey)).ok()?;
    let (key, warnings) = entry.split_once('\n')?;
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let bin = cache_dir().join("run").join(&key[..2]).join(if cfg!(windows) { format!("{key}.exe") } else { key.to_string() });
    if !bin.is_file() {
        return None;
    }
    log(&format!("cache hit {} (unchanged source, not checked again)", bin.display()));
    if let Ok(f) = std::fs::File::options().append(true).open(&bin) {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
    eprint!("{warnings}");
    exec(&bin, args, engine == Engine::Native)
}

/// Start the executable with the interpreter's schedule, inheriting stdio.
fn exec(bin: &Path, args: &[String], forced: bool) -> Option<u8> {
    let mut cmd = std::process::Command::new(bin);
    cmd.args(args).env("MIZAN_SCHEDULE", "deterministic");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let e = cmd.exec();
        if forced {
            eprintln!("error: --engine native: cannot run {}: {e}", bin.display());
            return Some(1);
        }
        log(&format!("cannot run {}: {e}; using the interpreter", bin.display()));
        None
    }
    #[cfg(not(unix))]
    {
        match cmd.status() {
            Ok(s) => Some(s.code().map(|c| c as u8).unwrap_or(1)),
            Err(e) if forced => {
                eprintln!("error: --engine native: cannot run {}: {e}", bin.display());
                Some(1)
            }
            Err(e) => {
                log(&format!("cannot run {}: {e}; using the interpreter", bin.display()));
                None
            }
        }
    }
}

/// Keep at most `MAX_ENTRIES` executables, removing the least recently used, and leftovers of
/// interrupted builds older than an hour.
fn prune(root: &Path) {
    let mut entries = Vec::new();
    let now = std::time::SystemTime::now();
    for d in std::fs::read_dir(root).into_iter().flatten().flatten() {
        for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
            let Ok(m) = f.metadata() else { continue };
            let t = m.modified().unwrap_or(std::time::UNIX_EPOCH);
            if f.file_name().to_string_lossy().starts_with("tmp-") {
                if now.duration_since(t).map(|d| d.as_secs() > 3600).unwrap_or(false) {
                    let _ = std::fs::remove_file(f.path());
                }
                continue;
            }
            entries.push((t, f.path()));
        }
    }
    if entries.len() > MAX_ENTRIES {
        entries.sort();
        for (_, p) in &entries[..entries.len() - MAX_ENTRIES] {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// `mizan cache dir | clean`.
pub fn cache_main(args: &[String]) -> u8 {
    match args.first().map(String::as_str) {
        Some("dir") if args.len() == 1 => {
            println!("{}", cache_dir().display());
            0
        }
        Some("clean") if args.len() == 1 => {
            let mut code = 0;
            for d in [cache_dir().join("run"), cache_dir().join("front")] {
                match std::fs::remove_dir_all(&d) {
                    Ok(()) => println!("removed {}", d.display()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        eprintln!("error: cannot remove {}: {e}", d.display());
                        code = 1;
                    }
                }
            }
            code
        }
        _ => {
            eprintln!("usage: mizan cache dir | clean");
            1
        }
    }
}
