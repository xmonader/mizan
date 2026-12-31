//! `mizan run | check | test <file.mz>`.
mod pkg;
mod profile;

use mizan_eval::{Interp, LawOutcome};
use mizan_syntax::SourceMap;
use std::io::{BufWriter, IsTerminal, Write};
use std::process::ExitCode;

mod audit;
mod build;
mod coverage;
mod doc;
mod repl;

const USAGE: &str = "usage:
  mizan run <file.mz|project> [--trust-proofs] [--elide-proved-checks] [program args...]
                                          check, then run `main`
  mizan profile [-o dir] <file.mz|project> [program args...]
                                          like run, then report the time spent in each function
                                          (docs/profile.md)
  mizan check <file.mz|project> [--format json]   type-check only
  mizan expand <file.mz|project>                  print the program after macro expansion
  mizan core <file.mz> [entry]                    print the Mizan Core term of `entry` (no parameters)
                                                  for the Lean reference checker (proof/RefMain.lean)
  mizan test <file.mz|project> [--format json] [--trust-proofs] [--elide-proved-checks]
             [--coverage] [--coverage-out dir]
                                          run `test` blocks and property-check trait laws; --coverage
                                          reports the lines and branches that ran (docs/coverage.md)
  mizan repl                              interactive session (reads stdin; :help for commands)
  mizan lsp                               run the language server (LSP over stdin/stdout)
  mizan prove <file.mz|project> [--rlimit N] [--no-cache] [--format json]
                                          prove @total/@proved code with an SMT solver (Z3 or cvc5)
  mizan fmt <file.mz|dir> [--check]       format in the canonical style; --check lists unformatted files
  mizan doc [project|file.mz ...] [--std] [-o dir] [--json | --check | --missing | --show name]
                                          documentation from doc comments and signatures, as HTML in
                                          .mizan-cache/doc; --check compiles and runs their samples,
                                          --show prints one declaration (docs/doc.md)
  mizan audit [project]                   list trusted packages and modules, foreign functions with their
                                          assumed contracts, and capabilities per dependency
  mizan new <name>                        create a project: <name>/mizan.toml and <name>/src/main.mz
  mizan build <file.mz|project> [-o out] [--release] [-g] [--trust-proofs] [--elide-proved-checks]
              [--backend c|llvm] [--target native|wasm32-wasi] [-O0|-O1|-O2|-O3]
              [--emit-c] [--emit-llvm] [--lib] [--cc compiler] [--schedule parallel|deterministic]
                                          compile to an executable (C backend by default, docs/native.md;
                                          LLVM, docs/llvm.md) or a wasm module (docs/wasm.md);
                                          --lib builds a C library (docs/ffi.md); tasks run in parallel
                                          unless --schedule deterministic or MIZAN_SCHEDULE says otherwise
                                          (docs/parallel.md)
  mizan pkg lock [dir] [--accept-new-key] resolve dependencies and write mizan.lock (keeps locked versions)
  mizan pkg update [dir] [--accept-new-key]
                                          re-resolve registry dependencies to the newest versions that fit
  mizan pkg add <name> (--path P | --git URL --rev R [--dir D] | --registry URL --version REQ) [--allow K,..] [dir]
                                          add a dependency to mizan.toml and relock
  mizan pkg tree [dir]                    print the dependency tree
  mizan pkg vendor [dir]                  copy dependencies into vendor/ (builds then use them)
  mizan pkg diff-api <old-dir> <new-dir>  classify public API changes as breaking or compatible
  mizan pkg check-version <old-dir> <new-dir>
                                          fail unless the version bump matches the API change
  mizan pkg keygen [--key-dir D]          make an Ed25519 signing key (default ~/.mizan/keys)
  mizan pkg publish [dir] [--registry URL] [--key-dir D]
                                          check, test, semver-gate, sign and publish the package
  mizan pkg yank <name> <version> [--registry URL] [--key-dir D]
  mizan pkg transfer <name> (--to ed25519:HEX | --new-key-dir D) [--registry URL] [--key-dir D]
  mizan registry serve --root DIR [--addr 127.0.0.1:PORT]
                                          serve a package registry with a transparency log (docs/registry.md)

A project is a directory with `mizan.toml` and `src/`; its entry point is `src/main.mz` (`module main`).

--trust-proofs drops the run-time `ensures` checks of functions that an earlier `mizan prove` proved
(read from the proof cache; see docs/verify.md). --elide-proved-checks omits every run-time check
that the proof cache shows proved for this exact source: overflow, bounds, refinements, asserts,
loop invariants and measures, `requires`/`ensures` and record invariants (docs/verify.md).

Diagnostics go to stderr; with `--format json` they are printed to stdout as JSON lines.";

const LAW_CASES: usize = 200;
const LAW_SEED: u64 = 0x4D49_5A41_4E00_0001;

fn main() -> ExitCode {
    let child = std::thread::Builder::new().stack_size(1 << 30).spawn(real_main).expect("spawn interpreter thread");
    match child.join() {
        Ok(code) => ExitCode::from(code),
        Err(_) => ExitCode::from(1),
    }
}

fn real_main() -> u8 {
    mizan_macro::install();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 2 && args[0] == "expand" {
        return expand(&args[1]);
    }
    if (args.len() == 2 || args.len() == 3) && args[0] == "core" {
        return core(&args[1], args.get(2).map(String::as_str).unwrap_or("main"));
    }
    if args.first().map(|a| a == "fmt").unwrap_or(false) {
        return fmt(&args[1..]);
    }
    if args.first().map(|a| a == "audit").unwrap_or(false) {
        return audit::main(&args[1..]);
    }
    if args.first().map(|a| a == "doc").unwrap_or(false) {
        return doc::main(&args[1..]);
    }
    if args.first().map(|a| a == "build").unwrap_or(false) {
        return build::build(&args[1..]);
    }
    if args.len() == 1 && args[0] == "repl" {
        return repl::run();
    }
    if args.len() == 1 && args[0] == "lsp" {
        return u8::from(mizan_lsp::run_stdio() != 0);
    }
    if args.first().map(|a| a == "registry").unwrap_or(false) {
        return pkg::registry_main(&args[1..]);
    }
    if args.first().map(|a| a == "pkg").unwrap_or(false) {
        return pkg::main(&args[1..]);
    }
    if args.len() == 2 && args[0] == "new" {
        return new_project(&args[1]);
    }
    // `mizan profile` is `mizan run` with a clock; its own option comes before the file.
    let mut profile_out = None;
    if args.first().map(|a| a == "profile").unwrap_or(false) {
        args[0] = "run".into();
        let mut dir = None;
        if args.get(1).is_some_and(|a| a == "-o") {
            if args.len() < 3 {
                eprintln!("error: `-o` needs a directory");
                return 1;
            }
            dir = Some(std::path::PathBuf::from(args.remove(2)));
            args.remove(1);
        }
        profile_out = Some(dir.unwrap_or_else(|| {
            let base = args.get(1).map(std::path::Path::new).filter(|p| p.is_dir()).unwrap_or(std::path::Path::new("."));
            base.join(".mizan-cache").join("profile")
        }));
    }
    let trust = match args.iter().position(|a| a == "--trust-proofs") {
        Some(i) if matches!(args.first().map(String::as_str), Some("run" | "test")) => {
            args.remove(i);
            true
        }
        _ => false,
    };
    let elide = match args.iter().position(|a| a == ELIDE_FLAG) {
        Some(i) if matches!(args.first().map(String::as_str), Some("run" | "test")) => {
            args.remove(i);
            true
        }
        _ => false,
    };
    if args.len() < 2 || !matches!(args[0].as_str(), "run" | "check" | "test" | "prove") {
        if args.first().map(|a| a == "--help" || a == "-h").unwrap_or(false) {
            println!("{USAGE}");
            return 0;
        }
        eprintln!("{USAGE}");
        return 1;
    }
    let cmd = args.remove(0);
    let file = args.remove(0);
    let mut coverage_out = None;
    if cmd == "test" {
        if let Some(i) = args.iter().position(|a| a == "--coverage-out") {
            if i + 1 >= args.len() {
                eprintln!("error: `--coverage-out` needs a directory");
                return 1;
            }
            coverage_out = Some(std::path::PathBuf::from(args.remove(i + 1)));
            args.remove(i);
        }
        if let Some(i) = args.iter().position(|a| a == "--coverage") {
            args.remove(i);
            let base = if std::path::Path::new(&file).is_dir() { std::path::Path::new(&file) } else { std::path::Path::new(".") };
            coverage_out.get_or_insert_with(|| base.join(".mizan-cache").join("coverage"));
        }
    }
    let mut json = false;
    if cmd != "run" {
        if let Some(i) = args.iter().position(|a| a == "--format") {
            json = args.get(i + 1).map(|f| f == "json").unwrap_or(false);
            args.drain(i..(i + 2).min(args.len()));
        }
    }
    let mut rlimit = mizan_verify::DEFAULT_RLIMIT;
    let mut cache = true;
    if cmd == "prove" {
        if let Some(i) = args.iter().position(|a| a == "--no-cache") {
            cache = false;
            args.remove(i);
        }
        if let Some(i) = args.iter().position(|a| a == "--rlimit") {
            match args.get(i + 1).and_then(|n| n.replace('_', "").parse::<u64>().ok()) {
                Some(n) if n > 0 => rlimit = n,
                _ => {
                    eprintln!("error: `--rlimit` needs a positive number of solver steps");
                    return 1;
                }
            }
            args.drain(i..i + 2);
        }
        if let Some(a) = args.first() {
            eprintln!("error: unexpected argument `{a}`\n{USAGE}");
            return 1;
        }
    }
    let mut sm = SourceMap::default();
    let is_project = std::path::Path::new(&file).is_dir();
    let (mods, info, diags) = if is_project {
        let (p, o, d) = mizan_check::project::analyze(&mut sm, std::path::Path::new(&file));
        (p.modules, o, d)
    } else {
        let src = match std::fs::read_to_string(&file) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: cannot read {file}: {e}");
                return 1;
            }
        };
        mizan_check::analyze(&mut sm, &file, &src)
    };
    if !diags.is_empty() {
        for d in &diags {
            if json {
                println!("{}", d.to_json(&sm));
            } else {
                eprint!("{}", d.render(&sm));
            }
        }
        if !json {
            eprintln!("{} error(s)", diags.len());
        }
        return 1;
    }
    for w in &info.warnings {
        if json {
            println!("{}", w.to_json(&sm));
        } else {
            eprint!("{}", w.render(&sm));
        }
    }
    if cmd == "prove" {
        return prove(&mods, &info, &sm, &file, rlimit, cache, json);
    }
    let mut info = info;
    let mut erased = mizan_check::erase_ghost(&mods);
    if trust {
        let n = trust_proofs(&mods, &info, &sm, &mut erased);
        eprintln!("note: --trust-proofs: run-time `ensures` checks dropped for {n} proved function(s)");
    }
    if elide {
        elide_proved(&mods, &mut info, &sm, &mut erased, cmd == "test");
    }
    let mods = erased;
    // A terminal shows each line at once; elsewhere output is flushed before a wait and at the end.
    let out: Box<dyn Write> = if std::io::stdout().is_terminal() { Box::new(std::io::stdout()) } else { Box::new(BufWriter::new(std::io::stdout())) };
    match cmd.as_str() {
        "check" => {
            println!("{file}: ok");
            0
        }
        "run" => {
            let has_main = |m: &mizan_syntax::ast::Module| m.items.iter().any(|i| matches!(&i.kind, mizan_syntax::ast::ItemKind::Fn(f) if f.name == "main"));
            let entry_ok = if is_project {
                mods.iter().any(|m| m.name.as_deref() == Some(&["main".to_string()][..]) && has_main(m))
            } else {
                mods.iter().any(has_main)
            };
            if !entry_ok {
                let what = match is_project {
                    true if !std::path::Path::new(&file).join("src/main.mz").is_file() => format!("`{file}` is a library (no `src/main.mz`): it"),
                    true => format!("`{file}/src/main.mz`"),
                    false => format!("`{file}`"),
                };
                eprintln!("error[M0801]: {what} has no `main` function");
                return 1;
            }
            let mut it = Interp::new(&mods, &info, &sm, out, args);
            let profiled = profile_out.map(|dir| profile::Run { profile: Default::default(), dir, started: std::time::Instant::now() });
            if let Some(p) = &profiled {
                it.set_profile(&p.profile, &mods);
            }
            let status = match it.run_main() {
                Ok(None) => match it.end_output() {
                    None => 0,
                    Some(e) => {
                        eprintln!("error: cannot write to standard output: {e}");
                        1
                    }
                },
                Ok(Some(e)) => {
                    eprintln!("error: main returned Err({e})");
                    1
                }
                Err(p) => {
                    eprint!("{}", p.render(&sm));
                    1
                }
            };
            if let Some(p) = &profiled {
                // The program's output first, then the tasks' times, complete once it is dropped.
                let _ = it.end_output();
                drop(it);
                profile::report(p);
            }
            status
        }
        _ => {
            let mut it = Interp::new(&mods, &info, &sm, out, args);
            let measured = coverage_out.map(|dir| (std::sync::Arc::new(coverage::measure(&mods, &sm, std::path::Path::new(&file))), dir));
            if let Some((c, _)) = &measured {
                it.set_coverage(c.clone());
            }
            let (mut passed, mut failed, mut skipped) = (0, 0, 0);
            let tests = it.run_tests();
            let laws = it.run_laws(LAW_SEED, LAW_CASES);
            let stdout = std::io::stdout();
            let mut o = stdout.lock();
            for t in tests {
                match t.result {
                    Ok(()) => {
                        passed += 1;
                        let _ = writeln!(o, "test {} ... ok", t.name);
                    }
                    Err(e) => {
                        failed += 1;
                        let _ = writeln!(o, "test {} ... FAILED", t.name);
                        for l in e.lines() {
                            let _ = writeln!(o, "    {l}");
                        }
                    }
                }
            }
            for l in laws {
                match l.outcome {
                    LawOutcome::Passed(n) => {
                        passed += 1;
                        let _ = writeln!(o, "law {} ... ok ({n} cases)", l.name);
                    }
                    LawOutcome::Failed(m) => {
                        failed += 1;
                        let _ = writeln!(o, "law {} ... FAILED: {m}", l.name);
                    }
                    LawOutcome::Skipped(m) => {
                        skipped += 1;
                        let _ = writeln!(o, "law {} ... skipped: {m}", l.name);
                    }
                }
            }
            let _ = writeln!(o, "{passed} passed, {failed} failed, {skipped} skipped");
            let _ = o.flush();
            if let Some((c, dir)) = &measured {
                match coverage::report(c, &sm, dir) {
                    Ok(index) => println!("report: {} (and lcov.info beside it)", index.display()),
                    Err(e) => {
                        eprintln!("error: {e}");
                        return 1;
                    }
                }
            }
            u8::from(failed > 0)
        }
    }
}

/// The option that omits the run-time checks of fully proved functions (docs/verify.md).
pub(crate) const ELIDE_FLAG: &str = "--elide-proved-checks";

/// `--elide-proved-checks`: omit the run-time checks of every function whose obligations (and
/// everything they rely on) are proved in the proof cache for exactly this source.
/// `testing`: record invariants stay, because law tests generate records through them.
pub(crate) fn elide_proved(mods: &[mizan_syntax::ast::Module], info: &mut mizan_check::CheckOutput, sm: &SourceMap, erased: &mut [mizan_syntax::ast::Module], testing: bool) {
    let cache_dir = std::path::PathBuf::from(".mizan-cache").join("proofs");
    let mut plan = mizan_verify::elide::plan(mods, info, sm, cache_dir);
    if testing {
        plan.records.clear();
    }
    mizan_verify::elide::apply(&plan, erased, info);
    eprintln!("note: {ELIDE_FLAG}: {}", plan.summary());
}

/// `--trust-proofs`: drop the run-time `ensures` checks of every function whose obligations are
/// all in the proof cache (proved by an earlier `mizan prove` in this directory with the default
/// resource limit). `requires`, overflow, bounds and invariant checks stay. Returns how many
/// functions lost checks.
pub(crate) fn trust_proofs(mods: &[mizan_syntax::ast::Module], info: &mizan_check::CheckOutput, sm: &SourceMap, erased: &mut [mizan_syntax::ast::Module]) -> usize {
    use mizan_syntax::ast::{FnDecl, ItemKind};
    use std::collections::HashSet;
    fn relax(f: &mut FnDecl, proved: &HashSet<mizan_syntax::Span>) -> usize {
        if proved.contains(&f.name_span) && !f.ensures.is_empty() {
            f.ensures.clear();
            1
        } else {
            0
        }
    }
    let cache_dir = Some(std::path::PathBuf::from(".mizan-cache").join("proofs"));
    let o = mizan_verify::prove(mods, info, sm, &mizan_verify::Options { cache_only: true, ..mizan_verify::Options::new(mizan_verify::DEFAULT_RLIMIT, cache_dir) });
    let proved: HashSet<mizan_syntax::Span> = o.proved_fns.into_iter().collect();
    let mut n = 0;
    for m in erased.iter_mut() {
        for it in m.items.iter_mut() {
            match &mut it.kind {
                ItemKind::Fn(f) => n += relax(f, &proved),
                ItemKind::Impl(im) => {
                    for f in im.methods.iter_mut() {
                        n += relax(f, &proved);
                    }
                }
                _ => {}
            }
        }
    }
    n
}

fn prove(mods: &[mizan_syntax::ast::Module], info: &mizan_check::CheckOutput, sm: &SourceMap, file: &str, rlimit: u64, cache: bool, json: bool) -> u8 {
    let cache_dir = cache.then(|| std::path::PathBuf::from(".mizan-cache").join("proofs"));
    let o = mizan_verify::prove(mods, info, sm, &mizan_verify::Options::new(rlimit, cache_dir));
    if json {
        for r in &o.results {
            let cex = r.counterexample.as_ref().map(|c| format!("\"{}\"", mizan_syntax::diag::json_escape(c))).unwrap_or_else(|| "null".into());
            println!(
                "{{\"function\":\"{}\",\"obligation\":\"{}\",\"location\":\"{}\",\"status\":\"{}\",\"counterexample\":{cex}}}",
                mizan_syntax::diag::json_escape(&r.function),
                r.kind,
                mizan_syntax::diag::json_escape(&sm.location(r.span)),
                r.verdict.name()
            );
        }
        for d in &o.diags {
            println!("{}", d.to_json(sm));
        }
        println!(
            "{{\"summary\":{{\"obligations\":{},\"proved\":{},\"cached\":{},\"failed\":{},\"unknown\":{}}}}}",
            o.results.len(),
            o.count(mizan_verify::Verdict::Proved),
            o.count(mizan_verify::Verdict::Cached),
            o.count(mizan_verify::Verdict::Failed),
            o.count(mizan_verify::Verdict::Unknown) + o.count(mizan_verify::Verdict::Error)
        );
    } else {
        for d in &o.diags {
            eprint!("{}", d.render(sm));
        }
        for m in &o.trait_methods {
            println!("note: trait method `{m}` is not verified; its contracts are checked at run time and its laws by `mizan test`");
        }
        for f in &o.skipped {
            println!("note: `{f}` takes a capability, so it is not proved; its contracts are checked at run time");
        }
        if o.functions == 0 {
            println!("{file}: nothing to prove (no @total or @proved code)");
        } else {
            let via = o.solver.as_ref().map(|s| format!(" ({s})")).unwrap_or_default();
            println!("{file}: {}{via}", o.summary());
        }
    }
    u8::from(!o.ok())
}

fn new_project(name: &str) -> u8 {
    let ok = name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !ok {
        eprintln!("error: project name `{name}` must be lowercase letters, digits or `_`, starting with a letter");
        return 1;
    }
    let dir = std::path::Path::new(name);
    if dir.exists() {
        eprintln!("error: `{name}` already exists");
        return 1;
    }
    let git = |k: &str| {
        std::process::Command::new("git")
            .args(["config", "--get", k])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().replace(['"', '\\'], ""))
            .filter(|s| !s.is_empty())
    };
    // The author is the git identity, or else `$USER`; with neither, `authors` is left out
    // rather than written empty or with a placeholder.
    let user = std::env::var("USER").ok().map(|u| u.trim().replace(['"', '\\'], "")).filter(|u| !u.is_empty());
    let author = match (git("user.name"), git("user.email")) {
        (Some(n), Some(e)) => Some(format!("{n} <{e}>")),
        (Some(n), None) => Some(n),
        _ => user,
    };
    let authors = author.map(|a| format!("authors = [\"{a}\"]\n")).unwrap_or_default();
    let manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{authors}license = \"Apache-2.0\"\n");
    let main = "module main\n\npub fn main(sys: System) -> Unit {\n  sys.out.print_line(\"hello from NAME\")\n}\n".replace("NAME", name);
    let r = std::fs::create_dir_all(dir.join("src"))
        .and_then(|_| std::fs::write(dir.join("mizan.toml"), manifest))
        .and_then(|_| std::fs::write(dir.join("src").join("main.mz"), main))
        .and_then(|_| std::fs::write(dir.join(".gitignore"), ".mizan-cache/\n"));
    match r {
        Ok(()) => {
            println!("created project `{name}`: {name}/mizan.toml, {name}/src/main.mz (run it with `mizan run {name}`)");
            0
        }
        Err(e) => {
            eprintln!("error: cannot create `{name}`: {e}");
            1
        }
    }
}

fn mz_files(p: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    if p.is_file() {
        out.push(p.to_path_buf());
        return;
    }
    let Ok(rd) = std::fs::read_dir(p) else { return };
    let mut entries: Vec<std::path::PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for e in entries {
        let name = e.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if e.is_dir() {
            if !name.starts_with('.') && name != "target" {
                mz_files(&e, out);
            }
        } else if name.ends_with(".mz") {
            out.push(e);
        }
    }
}

fn fmt(args: &[String]) -> u8 {
    let check = args.iter().any(|a| a == "--check");
    let paths: Vec<&String> = args.iter().filter(|a| *a != "--check").collect();
    if paths.is_empty() || paths.iter().any(|p| p.starts_with("--")) {
        eprintln!("{USAGE}");
        return 1;
    }
    let mut files = Vec::new();
    for p in &paths {
        let path = std::path::Path::new(p.as_str());
        if !path.exists() {
            eprintln!("error: `{p}` does not exist");
            return 1;
        }
        mz_files(path, &mut files);
    }
    let (mut bad, mut changed, mut failed) = (Vec::new(), 0, false);
    for f in &files {
        let name = f.display().to_string();
        let src = match std::fs::read_to_string(f) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: cannot read {name}: {e}");
                failed = true;
                continue;
            }
        };
        match mizan_syntax::fmt::format(&src) {
            Ok(out) if out == src => {}
            Ok(out) => {
                if check {
                    bad.push(name);
                } else if let Err(e) = std::fs::write(f, out) {
                    eprintln!("error: cannot write {name}: {e}");
                    failed = true;
                } else {
                    changed += 1;
                }
            }
            Err(diags) => {
                let mut sm = SourceMap::default();
                sm.add(&name, &src);
                for d in diags {
                    eprint!("{}", d.render(&sm));
                }
                eprintln!("error: {name} does not parse; not formatted");
                failed = true;
            }
        }
    }
    if check {
        for b in &bad {
            println!("{b}");
        }
        if !bad.is_empty() {
            eprintln!("{} of {} file(s) are not formatted", bad.len(), files.len());
        }
        return u8::from(failed || !bad.is_empty());
    }
    println!("{changed} of {} file(s) reformatted", files.len());
    u8::from(failed)
}

/// `mizan expand <file|dir>`: print the program after macro expansion, formatted.
/// `mizan core FILE [ENTRY]`: print the Mizan Core term of the function ENTRY (default `main`,
/// no parameters) as the S-expression `proof/RefMain.lean` reads, or why it is outside the
/// Core subset. The file need not type-check (the Lean checker then should reject the term).
fn core(path: &str, entry: &str) -> u8 {
    let src = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: cannot read {path}: {e}");
            return 1;
        }
    };
    let mut sm = SourceMap::default();
    let (mods, info, diags) = mizan_check::analyze(&mut sm, path, &src);
    match mizan_check::core_ir::translate(&mods, &info, entry) {
        Ok(cp) => {
            println!("{}", cp.term);
            if !diags.is_empty() {
                eprintln!("note: the Rust checker reports {} error(s) in this file", diags.len());
            }
            0
        }
        Err(why) => {
            eprintln!("error: `{entry}` is outside the Mizan Core subset: {why}");
            1
        }
    }
}

fn expand(path: &str) -> u8 {
    let mut sm = SourceMap::default();
    let p = std::path::Path::new(path);
    let (mods, diags) = if p.is_dir() {
        let (_, d) = mizan_check::project::load(&mut sm, p);
        (if d.is_empty() { mizan_check::project::expanded(&mut SourceMap::default(), p).0.modules } else { Vec::new() }, d)
    } else {
        let src = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: cannot read {path}: {e}");
                return 1;
            }
        };
        let (_, d) = mizan_check::parse_program(&mut sm, path, &src);
        (mizan_check::expanded(&mut SourceMap::default(), path, &src, &mut 0).0, d)
    };
    if !diags.is_empty() {
        for d in &diags {
            eprint!("{}", d.render(&sm));
        }
        eprintln!("{} error(s)", diags.len());
        return 1;
    }
    // The prelude is not part of the program.
    let shown = &mods[1..];
    let many = shown.len() > 1;
    for m in shown {
        if many {
            println!("// ---- {}", m.name.as_ref().map(|n| n.join(".")).unwrap_or_default());
        }
        print!("{}", mizan_syntax::fmt::format_module(m));
    }
    0
}
