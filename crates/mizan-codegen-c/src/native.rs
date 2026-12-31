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
/// The runtime is cut into units too, so that the first build takes each core's share.
const RUNTIME_UNITS: usize = 4;
/// The functions of the runtime that programs spend their time in (memory, lists, maps, order,
/// records, calls), as beginnings of their names. Only these are optimized in a development build:
/// optimizing all of the runtime would make the first build take several seconds longer.
const HOT: [&str; 22] = [
    "mz_map_", "mz_cmp", "mz_msort", "mz_eq", "mz_drop", "mz_free", "mz_alloc", "mz_vec_", "mz_agg_", "mz_box", "mz_call",
    "mz_hash", "mz_concat", "mz_str_", "mz_append", "mz_b_map", "mz_b_filter", "mz_b_fold", "mz_b_get", "mz_b_push", "mz_set_index", "mz_index",
];
/// The files of the runtime that are compiled on Windows only.
const WINDOWS_ONLY: [&str; 1] = [include_str!("win.c")];
/// The most generated text a development build still optimizes: more would be noticed.
const OPTIMIZE_BELOW: usize = 384 << 10;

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

/// The runtime as units of their own, and as the header that they and the program include.
struct Runtime {
    units: Vec<String>,
    header: String,
}

fn runtime(preamble: &str) -> Runtime {
    let items = split::items(RUNTIME);
    // Names that lose `static` get a prefix, so they cannot meet the names of a foreign library.
    let mut start = String::from(preamble);
    // Frames are several times larger without optimization, and the limit of 10000 calls must
    // be reached in a task too before its stack ends. The pages are only used when touched.
    start.push_str("#define MZ_TASK_STACK ((size_t)256 << 20)\n");
    // The names are read from the text, whichever `#if` they are under. One that only the files
    // for Windows define is renamed there alone: elsewhere it is the system's, as
    // `pthread_create` is.
    let mut on_windows: Vec<String> = WINDOWS_ONLY.iter().flat_map(|file| split::items(file)).filter_map(|it| split::defined_name(&it)).collect();
    let (mut always, mut windows) = (String::new(), String::new());
    for name in items.iter().filter_map(split::defined_name) {
        if name.starts_with("mz") || name.starts_with("MZ") || name == "main" {
            continue;
        }
        // Each definition of a file for Windows accounts for one of the whole runtime; one more
        // is a definition that the other systems have too.
        let list = match on_windows.iter().position(|n| *n == name) {
            Some(at) => {
                on_windows.swap_remove(at);
                &mut windows
            }
            None => &mut always,
        };
        list.push_str(&format!("#define {name} mz_rt_{name}\n"));
    }
    start.push_str(&always);
    if !windows.is_empty() {
        start.push_str(&format!("#ifdef _WIN32\n{windows}#endif\n"));
    }
    let mut header = start;
    for it in &items {
        match it.kind {
            Kind::Function | Kind::Variable => header.push_str(&split::declaration(it)),
            Kind::Directive | Kind::Shared => {
                header.push_str(&split::external(it.text));
                header.push('\n');
            }
        }
    }
    // Every unit keeps the directives, so that code under `#ifdef` stays under it. The first one
    // is the runtime without its functions, which defines the variables: it does not include the
    // header, whose `extern` declaration of a variable of an unnamed type would not match. After
    // it come the units of the hot functions, then those of the others.
    let hot = |it: &split::Item| split::defined_name(it).is_some_and(|n| HOT.iter().any(|h| n.starts_with(h)));
    let size = |want: bool| items.iter().filter(|it| it.kind == Kind::Function && hot(it) == want).map(|it| it.text.len()).sum::<usize>() / RUNTIME_UNITS + 1;
    let sizes = [size(false), size(true)];
    let mut units = vec![String::new()];
    units.resize(2 * RUNTIME_UNITS + 1, "#include \"runtime.h\"\n".to_string());
    let mut used = [0, 0];
    for it in &items {
        match it.kind {
            Kind::Directive => {
                for u in &mut units {
                    u.push_str(&split::external(it.text));
                    u.push('\n');
                }
            }
            Kind::Variable => units[0].push_str(&split::external(it.text)),
            Kind::Shared => {
                units[0].push_str(&split::external(it.text));
                units[0].push('\n');
            }
            Kind::Function => {
                let h = usize::from(hot(it));
                let first = if h == 1 { 1 } else { RUNTIME_UNITS + 1 };
                let at = first + (used[h] / sizes[h]).min(RUNTIME_UNITS - 1);
                units[at].push_str(&split::external(it.text));
                units[at].push('\n');
                units[0].push_str(&split::declaration(it));
                used[h] += it.text.len();
            }
        }
    }
    Runtime { units, header }
}

/// The code of a program (what follows the runtime) as a header and units: one with the
/// variables, then the functions. The unit of a function follows from its name alone, so that a
/// change to one function leaves the other units, and their cached objects, as they were.
fn program(tail: &str) -> (String, Vec<String>) {
    let items = split::items(tail);
    let size: usize = items.iter().filter(|it| it.kind == Kind::Function).map(|it| it.text.len()).sum();
    // A power of two: a program that grows a little keeps its number of units.
    let count = (size / MIN_UNIT_BYTES + 1).next_power_of_two().min(MAX_UNITS);
    let mut header = String::new();
    let mut units = vec![String::new(); count + 1];
    for it in &items {
        match it.kind {
            Kind::Function => {
                header.push_str(&split::declaration(it));
                let name = split::defined_name(it).unwrap_or_default();
                // FNV-1a, the same in every build.
                let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
                let unit = &mut units[1 + (hash % count as u64) as usize];
                unit.push_str(&split::external(it.text));
                unit.push('\n');
            }
            Kind::Variable => {
                header.push_str(&split::declaration(it));
                units[0].push_str(&split::external(it.text));
            }
            Kind::Directive | Kind::Shared => {
                header.push_str(&split::external(it.text));
                header.push('\n');
            }
        }
    }
    units.retain(|u| !u.is_empty());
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
    // The clang of Windows uses the headers of Visual Studio, which lack what the runtime calls.
    let clang_runs = !cfg!(windows) && Command::new("clang").arg("--version").output().is_ok_and(|o| o.status.success());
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

/// A development build of the executable `out`. With `debuggable`, the program is compiled
/// without optimization, so that a debugger shows every variable; without it, a small program is
/// optimized a little (it then runs many times faster), with lines and backtraces kept. `c` is a unit as the backends write it, which
/// holds the runtime; `ll` is the program as LLVM IR when the LLVM backend made it (`cc` is then
/// clang).
pub fn build_dev(c: &str, ll: Option<&str>, out: &Path, cc: &str, libs: &[String], debuggable: bool) -> Result<(), String> {
    let at = c.find(RUNTIME).ok_or("internal error: the unit has no runtime")?;
    let (preamble, tail) = (&c[..at], &c[at + RUNTIME.len()..]);
    let cc = Compiler::find(cc)?;
    let dir = BuildDir::new()?;
    let rt = runtime(preamble);
    let (header, units) = program(tail);
    let runtime_header = format!("#ifndef MZ_RUNTIME\n#define MZ_RUNTIME\n{}#endif\n", rt.header);
    let header = format!("#ifndef MZ_HEADER\n#define MZ_HEADER\n#include \"runtime.h\"\n{header}#endif\n");
    dir.write("runtime.h", runtime_header.as_bytes())?;
    dir.write("mizan.h", header.as_bytes())?;
    let unit = |stem: &str, include: &str, i: usize, text: &str| (format!("{stem}{i}.c"), format!("#include \"{include}\"\n{text}"), format!("{stem}{i}.o"));
    let runtime_units: Vec<_> = rt.units.into_iter().enumerate().map(|(i, u)| (format!("rt{i}.c"), u, format!("rt{i}.o"))).collect();
    let program_units: Vec<_> = units.iter().enumerate().map(|(i, u)| unit("u", "mizan.h", i, u)).collect();
    for (name, text, _) in runtime_units.iter().chain(&program_units) {
        dir.write(name, text.as_bytes())?;
    }
    if let Some(ll) = ll {
        dir.write("prog.ll", ll.as_bytes())?;
    }
    let env = COMPILER_ENV.iter().map(|v| format!("{v}={}", std::env::var(v).unwrap_or_default())).collect::<Vec<_>>().join("\n");
    let objects = Objects { cc: &cc, dir: &dir, cache: Cache::open(), env };
    let small = units.iter().map(String::len).sum::<usize>() + ll.map_or(0, str::len) <= OPTIMIZE_BELOW;
    // Every call stays a frame of its own, for backtraces.
    let level: &[&str] = if debuggable || !small { &["-O0"] } else { &["-O1", "-fno-optimize-sibling-calls", "-fno-omit-frame-pointer"] };
    let flags = |args: &[&str]| -> Vec<String> { level.iter().chain(args).copied().map(String::from).collect() };
    // Line numbers and every type, for a debugger and its printer of Mizan values. The runtime
    // has none, so stepping does not go into it.
    let c_flags = flags(&[COMMON[0], COMMON[1], "-g", "-fno-eliminate-unused-debug-types"]);
    let ll_flags = flags(&["-g", "-w"]);
    // The units repeat directives of the header, which a compiler may remark on.
    let rt_flags = |level: &str| -> Vec<String> { [COMMON[0], COMMON[1], level, "-w"].map(String::from).to_vec() };
    // As the compiler sees it: the temporary folder may be behind a link (macOS).
    let real_dir = dir.path().canonicalize().unwrap_or_else(|_| dir.path().to_path_buf());
    let prefix = [format!("-fdebug-prefix-map={}=.", real_dir.display())];
    let (n_rt, n_c) = (runtime_units.len(), program_units.len());
    in_parallel(n_rt + n_c + usize::from(ll.is_some()), |i| {
        if i < n_rt {
            let (name, text, object) = &runtime_units[i];
            let level = if (1..=RUNTIME_UNITS).contains(&i) { "-O1" } else { "-O0" };
            objects.compile(name, object, &[&runtime_header, text], &rt_flags(level), &[])
        } else if i < n_rt + n_c {
            let (name, text, object) = &program_units[i - n_rt];
            objects.compile(name, object, &[&runtime_header, &header, text], &c_flags, &prefix)
        } else {
            objects.compile("prog.ll", "prog.o", &[ll.unwrap_or_default()], &ll_flags, &prefix)
        }
    })?;
    let mut link: Vec<String> = Vec::new();
    let out = std::env::current_dir().map_err(|e| format!("cannot find the current folder: {e}"))?.join(out);
    link.push("-o".into());
    link.push(out.to_string_lossy().into_owned());
    link.extend(program_units.into_iter().chain(runtime_units).map(|u| u.2));
    if ll.is_some() {
        link.push("prog.o".into());
    }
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
    link.extend(crate::windows_link_args().iter().map(|a| a.to_string()));
    cc.run(dir.path(), &link)?;
    // ld64 leaves the debug information in the objects, which go away with the folder.
    if cfg!(target_os = "macos") {
        // A missing `dsymutil` only means a debugger shows no lines.
        let _ = Command::new("dsymutil").arg(&out).current_dir(dir.path()).output();
    }
    Ok(())
}
