//! `mizan build`: compile a program to a native executable (C or LLVM backend) or a wasm32-wasi module.
use mizan_syntax::ast::{ItemKind, Module};
use mizan_syntax::SourceMap;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: mizan build <file.mz|project> [-o out] [--emit-c] [--release] [-g] [--lib] [--cc compiler] [--backend c|llvm] [-O0|-O1|-O2|-O3] [--emit-llvm] [--target native|wasm32-wasi] [--trust-proofs] [--elide-proved-checks] [--schedule parallel|deterministic]";

const DEVELOPMENT: &str = "development build: quick to make, slow to run; `--release` makes a fast program";

/// Prepended to the C runtime by `--schedule deterministic` (see `MZ_SCHED_DEFAULT` in conc.c).
const DETERMINISTIC: &str = "#define MZ_SCHED_DEFAULT 0\n";

pub fn build(args: &[String]) -> u8 {
    run(args, std::io::IsTerminal::is_terminal(&std::io::stderr()))
}

/// `build` for another command, which says itself what it built.
pub fn build_quietly(args: &[String]) -> u8 {
    run(args, false)
}

/// `tell`: say on stderr that a development build was made.
fn run(args: &[String], tell: bool) -> u8 {
    let trust = args.iter().any(|a| a == "--trust-proofs");
    let elide = args.iter().any(|a| a == crate::ELIDE_FLAG);
    let kept: Vec<String> = args.iter().filter(|a| *a != "--trust-proofs" && *a != crate::ELIDE_FLAG).cloned().collect();
    let args = &kept[..];
    let (mut input, mut out, mut emit_c, mut release, mut lib, mut wasm) = (None, None, false, false, false, false);
    let env_cc = std::env::var("CC").ok().filter(|s| !s.is_empty());
    let mut cc: Option<String> = None;
    let (mut backend, mut opt, mut emit_llvm) = ("c".to_string(), None::<u8>, false);
    // `--schedule deterministic` makes the deterministic schedule the default of the program
    // (docs/parallel.md); `MIZAN_SCHEDULE` still overrides it when the program runs.
    let mut deterministic = false;
    let mut debug = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--cc" | "--backend" | "--target" | "--schedule" if i + 1 >= args.len() => {
                eprintln!("error: `{}` needs a value\n{USAGE}", args[i]);
                return 1;
            }
            "-o" => {
                out = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--cc" => {
                cc = Some(args[i + 1].clone());
                i += 1;
            }
            "--backend" => {
                backend = args[i + 1].clone();
                if backend != "c" && backend != "llvm" {
                    eprintln!("error: unknown backend `{backend}` (expected `c` or `llvm`)\n{USAGE}");
                    return 1;
                }
                i += 1;
            }
            "--schedule" => {
                deterministic = match args[i + 1].as_str() {
                    "deterministic" => true,
                    "parallel" => false,
                    s => {
                        eprintln!("error: unknown schedule `{s}` (expected `parallel` or `deterministic`)\n{USAGE}");
                        return 1;
                    }
                };
                i += 1;
            }
            "-O0" | "-O1" | "-O2" | "-O3" => opt = args[i][2..].parse().ok(),
            "--emit-llvm" => {
                emit_llvm = true;
                backend = "llvm".into();
            }
            "--target" => {
                match args[i + 1].as_str() {
                    "wasm32-wasi" | "wasm32-wasip1" => wasm = true,
                    "native" => wasm = false,
                    t => {
                        eprintln!("error: unknown target `{t}` (supported: native, wasm32-wasi)");
                        return 1;
                    }
                }
                i += 1;
            }
            "--emit-c" => emit_c = true,
            "--release" => release = true,
            "-g" => debug = true,
            "--lib" => lib = true,
            a if a.starts_with('-') || input.is_some() => {
                eprintln!("error: unexpected argument `{a}`\n{USAGE}");
                return 1;
            }
            a => input = Some(a.to_string()),
        }
        i += 1;
    }
    // `CC` names the native compiler; the wasm target needs clang unless `--cc` says otherwise.
    let cc = if wasm { cc } else { cc.or(env_cc) };
    let Some(file) = input else {
        eprintln!("{USAGE}");
        return 1;
    };
    let mut sm = SourceMap::default();
    let path = Path::new(&file);
    let is_project = path.is_dir();
    let (mods, info, diags) = if is_project {
        let (p, o, d) = mizan_check::project::analyze(&mut sm, path);
        (p.modules, o, d)
    } else {
        match std::fs::read_to_string(path) {
            Ok(src) => mizan_check::analyze(&mut sm, &file, &src),
            Err(e) => {
                eprintln!("error: cannot read {file}: {e}");
                return 1;
            }
        }
    };
    if report(&diags, &sm) {
        return 1;
    }
    if wasm && backend == "llvm" {
        eprintln!("error: `--target wasm32-wasi` builds through the C backend; it cannot be combined with `--backend llvm`");
        return 1;
    }
    if lib && wasm {
        eprintln!("error: `--lib` builds a C static library; it cannot be combined with `--target wasm32-wasi`");
        return 1;
    }
    if lib && elide {
        eprintln!("error: `{}` is not supported with `--lib` (exported functions are called from C, which proves nothing)", crate::ELIDE_FLAG);
        return 1;
    }
    // `-g` or `-O0` asks for every variable in a debugger; without them a small program is
    // optimized a little even in a development build.
    let debuggable = debug || opt == Some(0);
    // Without `--release` or `-O1` to `-O3`, an executable is a development build.
    let level = opt.unwrap_or(if release { 2 } else { 0 });
    if lib {
        // A library is for other programs to link, so it is optimized unless `-O0` asks not to be.
        let level = opt.unwrap_or(if release { 2 } else { 1 });
        return build_lib(&mods, &info, &sm, path, is_project, out, cc.as_deref().unwrap_or("cc"), level, backend == "llvm");
    }
    if debug && (lib || wasm) {
        eprintln!("error: `-g` is for native executables; it cannot be combined with `--lib` or `--target wasm32-wasi`");
        return 1;
    }
    let has_main = |m: &Module| m.items.iter().any(|i| matches!(&i.kind, ItemKind::Fn(f) if f.name == "main"));
    let entry_ok = if is_project { mods.iter().any(|m| m.name.as_deref() == Some(&["main".to_string()][..]) && has_main(m)) } else { mods.iter().any(has_main) };
    if !entry_ok {
        let what = match is_project {
            true if !std::path::Path::new(&file).join("src/main.mz").is_file() => format!("`{file}` is a library (no `src/main.mz`): it"),
            true => format!("`{file}/src/main.mz`"),
            false => format!("`{file}`"),
        };
        eprintln!("error[M0801]: {what} has no `main` function");
        return 1;
    }
    let mut info = info;
    let mut erased = mizan_check::erase_ghost(&mods);
    if trust {
        let n = crate::trust_proofs(&mods, &info, &sm, &mut erased);
        eprintln!("note: --trust-proofs: run-time `ensures` checks dropped for {n} proved function(s)");
    }
    if elide {
        crate::elide_proved(&mods, &mut info, &sm, &mut erased, false);
    }
    let mods = erased;
    if backend == "llvm" {
        let code = build_llvm(&mods, &info, &sm, path, is_project, out, level, emit_llvm, deterministic, debug || (level == 0 && !emit_llvm), debuggable);
        if code == 0 && tell && level == 0 && !emit_llvm {
            eprintln!("{DEVELOPMENT}");
        }
        return code;
    }
    // A development build can always be debugged; an optimized one with `-g`.
    let debug = debug || (level == 0 && !emit_c && !wasm);
    let compiled = if wasm {
        mizan_codegen_c::compile_wasm(&mods, &info, &sm)
    } else if debug {
        mizan_codegen_c::compile_debug(&mods, &info, &sm)
    } else {
        mizan_codegen_c::compile(&mods, &info, &sm)
    };
    let c = match compiled {
        Ok(c) if deterministic => format!("{DETERMINISTIC}{c}"),
        Ok(c) => c,
        Err(d) => {
            report(&d, &sm);
            return 1;
        }
    };
    let stem = if is_project { path.canonicalize().ok().and_then(|p| p.file_name().map(|s| s.to_owned())) } else { path.file_stem().map(|s| s.to_owned()) };
    let out = out.unwrap_or_else(|| {
        let p = PathBuf::from(stem.unwrap_or_else(|| "a.out".into()));
        if wasm { p.with_extension("wasm") } else { p }
    });
    if emit_c {
        let c_out = if out.extension().is_some() { out } else { out.with_extension("c") };
        return match std::fs::write(&c_out, c) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("error: cannot write {}: {e}", c_out.display());
                1
            }
        };
    }
    if wasm {
        return match mizan_codegen_c::build_wasm(&c, &out, cc.as_deref().unwrap_or("clang"), release) {
            Ok(()) => {
                if mizan_codegen_c::uses_wasm_tasks(&c) {
                    eprintln!("note: {} uses tasks through WebAssembly stack switching: run it with `wasmtime run -W stack-switching=y` (docs/wasm.md)", out.display());
                }
                0
            }
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        };
    }
    if !check_constants(&mods, cc.as_deref().unwrap_or("cc")) {
        return 1;
    }
    let libs = mizan_codegen_c::foreign_libs(&mods);
    let built = if level == 0 {
        mizan_codegen_c::build_dev(&c, None, &out, cc.as_deref().unwrap_or_else(|| mizan_codegen_c::dev_compiler()), &libs, debuggable)
    } else {
        mizan_codegen_c::build_optimized(&c, &out, cc.as_deref().unwrap_or("cc"), level, debug, &libs)
    };
    match built {
        Ok(()) => {
            if tell && level == 0 {
                eprintln!("{DEVELOPMENT}");
            }
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// `mizan build --backend llvm`: LLVM IR from `mizan-codegen-llvm`, linked with the C runtime.
#[allow(clippy::too_many_arguments)]
fn build_llvm(mods: &[Module], info: &mizan_check::CheckOutput, sm: &SourceMap, path: &Path, is_project: bool, out: Option<PathBuf>, opt: u8, emit_llvm: bool, deterministic: bool, debug: bool, debuggable: bool) -> u8 {
    let compiled = if debug { mizan_codegen_llvm::compile_debug(mods, info, sm) } else { mizan_codegen_llvm::compile(mods, info, sm) };
    let mut p = match compiled {
        Ok(p) => p,
        Err(d) => {
            report(&d, sm);
            return 1;
        }
    };
    if deterministic {
        p.c = format!("{DETERMINISTIC}{}", p.c);
    }
    let stem = if is_project { path.canonicalize().ok().and_then(|p| p.file_name().map(|s| s.to_owned())) } else { path.file_stem().map(|s| s.to_owned()) };
    let out = out.unwrap_or_else(|| PathBuf::from(stem.unwrap_or_else(|| "a.out".into())));
    if emit_llvm {
        let ll = if out.extension().is_some() { out.clone() } else { out.with_extension("ll") };
        let rt = ll.with_extension("rt.c");
        for (f, text) in [(&ll, &p.ll), (&rt, &p.c)] {
            if let Err(e) = std::fs::write(f, text) {
                eprintln!("error: cannot write {}: {e}", f.display());
                return 1;
            }
        }
        return 0;
    }
    if !check_constants(mods, "cc") {
        return 1;
    }
    match mizan_codegen_llvm::build_executable(&p, &out, opt, &mizan_codegen_c::foreign_libs(mods), debuggable) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// `mizan build --lib`: a static library `lib<name>.a` plus the header `<name>.h` declaring every
/// `@export("C")` function. `-o dir/name` picks the directory and base name.
#[allow(clippy::too_many_arguments)]
fn build_lib(mods: &[Module], info: &mizan_check::CheckOutput, sm: &SourceMap, path: &Path, is_project: bool, out: Option<PathBuf>, cc: &str, level: u8, llvm: bool) -> u8 {
    let mods = mizan_check::erase_ghost(mods);
    let stem = if is_project { path.canonicalize().ok().and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned())) } else { path.file_stem().map(|s| s.to_string_lossy().into_owned()) };
    let base = out.unwrap_or_else(|| PathBuf::from(stem.unwrap_or_else(|| "mizan".into())));
    let name = base.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "mizan".into());
    let name = name.strip_prefix("lib").unwrap_or(&name).trim_end_matches(".a").to_string();
    let dir = base.parent().map(Path::to_path_buf).unwrap_or_default();
    let a = dir.join(format!("lib{name}.a"));
    let h = dir.join(format!("{name}.h"));
    let (built, tls) = if llvm {
        if !mizan_codegen_llvm::tools_available() {
            eprintln!("error: the LLVM backend needs `clang`, `opt` and `llvm-link` (LLVM 18); set MIZAN_CLANG, MIZAN_OPT, MIZAN_LLVM_LINK to override");
            return 1;
        }
        let (p, header) = match mizan_codegen_llvm::compile_lib(&mods, info, sm) {
            Ok(x) => x,
            Err(d) => {
                report(&d, sm);
                return 1;
            }
        };
        let exports: Vec<String> = mods.iter().flat_map(|m| &m.items).filter_map(|it| match &it.kind {
            ItemKind::Fn(f) if f.export.is_some() => Some(f.c_symbol().to_string()),
            _ => None,
        }).collect();
        if let Err(e) = std::fs::write(&h, header) {
            eprintln!("error: cannot write {}: {e}", h.display());
            return 1;
        }
        (mizan_codegen_llvm::build_static_lib(&p, &a, level, &exports), mizan_codegen_c::uses_tls(&p.c))
    } else {
        let (c, header) = match mizan_codegen_c::compile_lib(&mods, info, sm) {
            Ok(x) => x,
            Err(d) => {
                report(&d, sm);
                return 1;
            }
        };
        if let Err(e) = std::fs::write(&h, header) {
            eprintln!("error: cannot write {}: {e}", h.display());
            return 1;
        }
        (mizan_codegen_c::build_static_lib(&c, &a, cc, level), mizan_codegen_c::uses_tls(&c))
    };
    match built.and_then(|()| link_hint(&a, &dir, cc, &mizan_codegen_c::foreign_libs(&mods), tls)) {
        Ok(hint) => {
            println!("wrote {} and {} (link with: {hint})", a.display(), h.display());
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// What a C program that uses the library `a` is linked with, in order. The TLS library, when
/// one is needed, is written beside it.
fn link_hint(a: &Path, dir: &Path, cc: &str, libs: &[String], tls: bool) -> Result<String, String> {
    let mut args = vec![a.display().to_string()];
    if tls {
        args.extend(mizan_codegen_c::tls_link_args(dir)?);
    }
    args.extend(libs.iter().map(|l| mizan_codegen_c::link_arg(cc, l)));
    // As for an executable: Windows has no libm, and only Unix builds use pthreads.
    for (lib, wanted) in [("-lm", !cfg!(windows)), ("-lpthread", cfg!(unix))] {
        if wanted && !args.iter().any(|x| x == lib) {
            args.push(lib.into());
        }
    }
    Ok(args.join(" "))
}

/// The constants that `foreign` blocks take from C headers, checked with the C compiler.
fn check_constants(mods: &[Module], cc: &str) -> bool {
    match mizan_codegen_c::check_constants(mods, cc) {
        Ok(notes) => {
            notes.iter().for_each(|n| eprintln!("{n}"));
            true
        }
        Err(e) => {
            eprintln!("error: {e}");
            false
        }
    }
}

fn report(diags: &[mizan_syntax::Diagnostic], sm: &SourceMap) -> bool {
    for d in diags {
        eprint!("{}", d.render(sm));
    }
    if !diags.is_empty() {
        eprintln!("{} error(s)", diags.len());
    }
    !diags.is_empty()
}

/// What `mizan test --backend` compiles its tests with.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    C,
    Llvm,
    Wasm,
}

impl Backend {
    pub const ALL: [Backend; 3] = [Backend::C, Backend::Llvm, Backend::Wasm];

    pub fn name(self) -> &'static str {
        match self {
            Backend::C => "c",
            Backend::Llvm => "llvm",
            Backend::Wasm => "wasm",
        }
    }

    pub fn suffix(self) -> &'static str {
        if self == Backend::Wasm {
            ".wasm"
        } else {
            std::env::consts::EXE_SUFFIX
        }
    }
}

/// A built program, and how to start it.
pub struct Built {
    path: PathBuf,
    /// For wasm: whether it needs stack switching.
    wasm: Option<bool>,
}

impl Built {
    pub fn command(&self) -> std::process::Command {
        let Some(tasks) = self.wasm else { return std::process::Command::new(&self.path) };
        let mut c = std::process::Command::new(std::env::var_os("WASMTIME").unwrap_or_else(|| "wasmtime".into()));
        c.args(["run", "--dir=.", "-S", "inherit-env=y"]);
        if tasks {
            c.args(["-W", "stack-switching=y"]);
        }
        c.arg(&self.path);
        c
    }
}

/// A development build of a checked program with `main`, as `mizan build` makes one.
pub fn build_executable_for_tests(mods: &[Module], info: &mizan_check::CheckOutput, sm: &SourceMap, backend: Backend, out: &Path) -> Result<Built, String> {
    let shown = |d: Vec<mizan_syntax::Diagnostic>| d.iter().map(|d| d.render(sm)).collect::<String>();
    let libs = mizan_codegen_c::foreign_libs(mods);
    let env_cc = std::env::var("CC").ok().filter(|s| !s.is_empty());
    let mut wasm = None;
    match backend {
        Backend::Wasm => {
            let c = mizan_codegen_c::compile_wasm(mods, info, sm).map_err(shown)?;
            mizan_codegen_c::build_wasm(&c, out, "clang", false)?;
            wasm = Some(mizan_codegen_c::uses_wasm_tasks(&c));
        }
        Backend::C => {
            let cc = env_cc.as_deref();
            if !check_constants(mods, cc.unwrap_or("cc")) {
                return Err("a foreign constant does not have its declared value\n".into());
            }
            let c = mizan_codegen_c::compile_debug(mods, info, sm).map_err(shown)?;
            mizan_codegen_c::build_dev(&c, None, out, cc.unwrap_or_else(|| mizan_codegen_c::dev_compiler()), &libs, false)?;
        }
        Backend::Llvm => {
            let p = mizan_codegen_llvm::compile_debug(mods, info, sm).map_err(shown)?;
            mizan_codegen_llvm::build_executable(&p, out, 0, &libs, false)?;
        }
    }
    // A path without a directory would be looked for in `PATH`.
    let path = if out.is_relative() { Path::new(".").join(out) } else { out.to_path_buf() };
    Ok(Built { path, wasm })
}
