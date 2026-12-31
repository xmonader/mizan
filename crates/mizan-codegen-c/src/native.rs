//! Development builds (docs/native.md): the runtime and the program, cut into several units, are
//! compiled without optimization at the same time and linked. The objects are cached.
//!
//! The names of the files the compiler sees are fixed and it runs inside the build folder, so
//! the same input gives the same bytes, with or without the cache.
use crate::cache::{self, Cache};
use crate::split::{self, Kind};
use crate::{link_arg, tls_link_args, uses_tls, RUNTIME};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// The most units a program is cut into, and the least text worth a unit of its own. Both are
/// fixed, not taken from the machine, so that the output does not depend on it.
const MAX_UNITS: usize = 16;
const MIN_UNIT_BYTES: usize = 128 << 10;

const COMMON: [&str; 2] = ["-std=c11", "-ffp-contract=off"];
/// The environment variables that change what a C compiler makes of the same source.
const COMPILER_ENV: [&str; 6] = ["CPATH", "C_INCLUDE_PATH", "SDKROOT", "MACOSX_DEPLOYMENT_TARGET", "GCC_EXEC_PREFIX", "COMPILER_PATH"];

/// A private folder for the files of one build, removed when dropped.
pub struct BuildDir(PathBuf);

impl BuildDir {
    pub fn new() -> Result<BuildDir, String> {
        let dir = std::env::temp_dir().join(cache::unique_name("mizan-build"));
        // Fails if the name exists, so nobody else can have prepared it.
        cache::create_private_dir(&dir, false).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        Ok(BuildDir(dir))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, name: &str, text: &[u8]) -> Result<(), String> {
        let p = self.0.join(name);
        std::fs::write(&p, text).map_err(|e| format!("cannot write {}: {e}", p.display()))
    }
}

impl Drop for BuildDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The runtime as a unit of its own, and as the header that other units include.
struct Runtime {
    unit: String,
    header: String,
}

fn runtime(preamble: &str) -> Runtime {
    let items = split::items(RUNTIME);
    // Names that lose `static` get a prefix, so they cannot meet the names of a foreign library.
    let mut start = String::from(preamble);
    // Frames are several times larger without optimization, and the limit of 10000 calls must
    // be reached in a task too before its stack ends. The pages are only used when touched.
    start.push_str("#define MZ_TASK_STACK ((size_t)256 << 20)\n");
    for name in items.iter().filter_map(split::defined_name) {
        if !name.starts_with("mz") && !name.starts_with("MZ") && name != "main" {
            start.push_str(&format!("#define {name} mz_rt_{name}\n"));
        }
    }
    let (mut unit, mut header) = (start.clone(), start);
    for it in &items {
        match it.kind {
            Kind::Function | Kind::Variable => {
                unit.push_str(&split::external(it.text));
                header.push_str(&split::declaration(it));
            }
            Kind::Directive | Kind::Shared => {
                let text = split::external(it.text);
                unit.push_str(&text);
                header.push_str(&text);
                header.push('\n');
            }
        }
    }
    Runtime { unit, header }
}

/// Cut the code of a program (what follows the runtime) into a header and units.
fn program(tail: &str) -> (String, Vec<String>) {
    let mut header = String::new();
    let (mut vars, mut fns) = (String::new(), Vec::new());
    for it in split::items(tail) {
        match it.kind {
            Kind::Function => {
                header.push_str(&split::declaration(&it));
                fns.push(split::external(it.text));
            }
            Kind::Variable => {
                header.push_str(&split::declaration(&it));
                vars.push_str(&split::external(it.text));
            }
            Kind::Directive | Kind::Shared => {
                header.push_str(&split::external(it.text));
                header.push('\n');
            }
        }
    }
    let size = (fns.iter().map(String::len).sum::<usize>() / MAX_UNITS + 1).max(MIN_UNIT_BYTES);
    let mut units = vec![vars];
    let mut used = 0;
    for f in fns {
        if used >= size && units.len() < MAX_UNITS {
            units.push(String::new());
            used = 0;
        }
        used += f.len();
        let unit = units.last_mut().expect("there is a unit");
        unit.push_str(&f);
        unit.push('\n');
    }
    (header, units)
}

/// Where the program `name` is, as a shell would find it.
fn find_program(name: &str) -> Option<PathBuf> {
    if name.contains(std::path::is_separator) {
        return std::env::current_dir().ok().map(|d| d.join(name));
    }
    let exts: &[&str] = if cfg!(windows) { &["", ".exe"] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH")?).flat_map(|d| exts.iter().map(move |e| d.join(format!("{name}{e}")))).find(|p| p.is_file())
}

/// A C compiler, and what tells it apart from another or an older one.
pub struct Compiler {
    name: String,
    path: PathBuf,
    identity: String,
}

impl Compiler {
    pub fn find(name: &str) -> Result<Compiler, String> {
        let path = find_program(name).ok_or_else(|| format!("cannot run the C compiler `{name}`: it was not found"))?;
        let o = Command::new(&path).arg("--version").output().map_err(|e| format!("cannot run the C compiler `{name}`: {e}"))?;
        let meta = std::fs::metadata(&path).ok();
        let time = meta.as_ref().and_then(|m| m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        let identity = format!("{}\n{} {time}\n{}", path.display(), meta.map_or(0, |m| m.len()), String::from_utf8_lossy(&o.stdout));
        Ok(Compiler { name: name.to_string(), path, identity })
    }

    fn run(&self, dir: &Path, args: &[String]) -> Result<(), String> {
        let o = Command::new(&self.path).args(args).current_dir(dir).output().map_err(|e| format!("cannot run the C compiler `{}`: {e}", self.name))?;
        if !o.status.success() {
            return Err(format!("the C compiler `{}` failed:\n{}", self.name, String::from_utf8_lossy(&o.stderr)));
        }
        Ok(())
    }
}

/// The compiler of a development build when none is named: clang, which compiles without
/// optimization several times faster than GCC, else `cc`.
pub fn dev_compiler() -> &'static str {
    let clang_runs = Command::new("clang").arg("--version").output().is_ok_and(|o| o.status.success());
    if clang_runs { "clang" } else { "cc" }
}

/// The files that a Makefile rule written by `-MD` lists, without the files of the build.
fn dependencies(rule: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut chars = rule.split_once(": ").map_or("", |r| r.1).chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek().is_some_and(|&n| n == ' ' || n == '#') => word.extend(chars.next()),
            '\\' if chars.peek().is_some_and(|&n| n == '\n' || n == '\r') => {}
            c if c.is_whitespace() => {
                if !word.is_empty() {
                    out.push(PathBuf::from(std::mem::take(&mut word)));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        out.push(PathBuf::from(word));
    }
    out.retain(|p| p.is_absolute());
    out
}

/// Compiles the files of one build, taking from the cache the objects made before.
struct Objects<'a> {
    cc: &'a Compiler,
    dir: &'a BuildDir,
    cache: Option<Cache>,
    env: String,
}

impl Objects<'_> {
    /// Compile `source` to `object` in the build folder. `made_of` is all the text the compiler
    /// reads there; `local` are arguments that name the folder and do not change the object.
    fn compile(&self, source: &str, object: &str, made_of: &[&str], flags: &[String], local: &[String]) -> Result<(), String> {
        let (flag_text, compiler) = (flags.join(" "), &self.cc.identity);
        // The name of the source is part of the object, in its debug information.
        let mut parts = vec![env!("CARGO_PKG_VERSION"), compiler, &flag_text, &self.env, source];
        parts.extend(made_of);
        let key = cache::key(&parts);
        if let Some(found) = self.cache.as_ref().and_then(|c| c.get(&key)) {
            return self.dir.write(object, &found);
        }
        let rule = format!("{object}.d");
        let mut args: Vec<String> = flags.iter().chain(local).cloned().collect();
        args.extend(["-c", source, "-o", object].map(String::from));
        // LLVM IR includes nothing.
        if !source.ends_with(".ll") {
            args.extend(["-MD", "-MF", &rule].map(String::from));
        }
        self.cc.run(self.dir.path(), &args)?;
        if let Some(cache) = &self.cache {
            let Ok(made) = std::fs::read(self.dir.path().join(object)) else { return Ok(()) };
            let headers = if source.ends_with(".ll") {
                Vec::new()
            } else {
                let Ok(rule) = std::fs::read_to_string(self.dir.path().join(&rule)) else { return Ok(()) };
                dependencies(&rule)
            };
            cache.put(&key, &made, &headers);
        }
        Ok(())
    }
}

/// Run `work(0)` .. `work(n - 1)` on the cores there are; the first failure in order is returned.
fn in_parallel(n: usize, work: impl Fn(usize) -> Result<(), String> + Sync) -> Result<(), String> {
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get).min(8).min(n);
    let next = AtomicUsize::new(0);
    let failed: Mutex<Option<(usize, String)>> = Mutex::new(None);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= n {
                    break;
                }
                if let Err(e) = work(i) {
                    let mut f = failed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if f.as_ref().is_none_or(|(j, _)| i < *j) {
                        *f = Some((i, e));
                    }
                }
            });
        }
    });
    match failed.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
        Some((_, e)) => Err(e),
        None => Ok(()),
    }
}

/// A development build of the executable `out`. `c` is a unit as the backends write it, which
/// holds the runtime; `ll` is the program as LLVM IR when the LLVM backend made it (`cc` is then
/// clang).
pub fn build_dev(c: &str, ll: Option<&str>, out: &Path, cc: &str, libs: &[String]) -> Result<(), String> {
    let at = c.find(RUNTIME).ok_or("internal error: the unit has no runtime")?;
    let (preamble, tail) = (&c[..at], &c[at + RUNTIME.len()..]);
    let cc = Compiler::find(cc)?;
    let dir = BuildDir::new()?;
    let rt = runtime(preamble);
    let (header, units) = program(tail);
    let header = format!("#ifndef MZ_HEADER\n#define MZ_HEADER\n{}{header}#endif\n", rt.header);
    dir.write("mizan.h", header.as_bytes())?;
    dir.write("rt.c", rt.unit.as_bytes())?;
    let units: Vec<(String, String)> = units.iter().enumerate().map(|(i, u)| (format!("u{i}.c"), format!("#include \"mizan.h\"\n{u}"))).collect();
    for (name, text) in &units {
        dir.write(name, text.as_bytes())?;
    }
    if let Some(ll) = ll {
        dir.write("prog.ll", ll.as_bytes())?;
    }
    let env = COMPILER_ENV.iter().map(|v| format!("{v}={}", std::env::var(v).unwrap_or_default())).collect::<Vec<_>>().join("\n");
    let objects = Objects { cc: &cc, dir: &dir, cache: Cache::open(), env };
    let flags = |args: &[&str]| -> Vec<String> { args.iter().copied().map(String::from).collect() };
    // Line numbers and every type, for a debugger and its printer of Mizan values. The runtime
    // has none, so stepping does not go into it.
    let c_flags = flags(&[COMMON[0], COMMON[1], "-O0", "-g", "-fno-eliminate-unused-debug-types"]);
    let ll_flags = flags(&["-O0", "-g", "-w"]);
    // As the compiler sees it: the temporary folder may be behind a link (macOS).
    let real_dir = dir.path().canonicalize().unwrap_or_else(|_| dir.path().to_path_buf());
    let prefix = [format!("-fdebug-prefix-map={}=.", real_dir.display())];
    let n_c = units.len();
    in_parallel(1 + n_c + usize::from(ll.is_some()), |i| {
        if i == 0 {
            // Not optimized either: optimizing it takes several seconds the first time, and
            // gains a program that is not optimized little.
            return objects.compile("rt.c", "rt.o", &[&rt.unit], &flags(&[COMMON[0], COMMON[1], "-O0"]), &[]);
        }
        if i <= n_c {
            let (name, text) = &units[i - 1];
            objects.compile(name, &format!("u{}.o", i - 1), &[&header, text], &c_flags, &prefix)
        } else {
            objects.compile("prog.ll", "prog.o", &[ll.unwrap_or_default()], &ll_flags, &prefix)
        }
    })?;
    let mut link: Vec<String> = Vec::new();
    let out = std::env::current_dir().map_err(|e| format!("cannot find the current folder: {e}"))?.join(out);
    link.push("-o".into());
    link.push(out.to_string_lossy().into_owned());
    link.extend((0..n_c).map(|i| format!("u{i}.o")));
    if ll.is_some() {
        link.push("prog.o".into());
    }
    link.push("rt.o".into());
    if uses_tls(c) {
        link.extend(tls_link_args(dir.path())?);
    }
    for l in libs {
        let a = link_arg(&cc.path.to_string_lossy(), l);
        // A relative path to a library means a path from where the user is.
        match std::env::current_dir().map(|d| d.join(&a)) {
            Ok(p) if !a.starts_with('-') && p.is_file() => link.push(p.to_string_lossy().into_owned()),
            _ => link.push(a),
        }
    }
    if !cfg!(windows) {
        link.push("-lm".into());
    }
    if cfg!(unix) {
        link.push("-lpthread".into());
    }
    cc.run(dir.path(), &link)?;
    // ld64 leaves the debug information in the objects, which go away with the folder.
    if cfg!(target_os = "macos") {
        // A missing `dsymutil` only means a debugger shows no lines.
        let _ = Command::new("dsymutil").arg(&out).current_dir(dir.path()).output();
    }
    Ok(())
}
