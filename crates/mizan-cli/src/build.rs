//! `mizan build`: compile a program to a native executable through the C backend.
use mizan_syntax::ast::{ItemKind, Module};
use mizan_syntax::SourceMap;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: mizan build <file.mz|project> [-o out] [--emit-c] [--release] [--cc compiler]";

pub fn build(args: &[String]) -> u8 {
    let trust = args.iter().any(|a| a == "--trust-proofs");
    let kept: Vec<String> = args.iter().filter(|a| *a != "--trust-proofs").cloned().collect();
    let args = &kept[..];
    let (mut input, mut out, mut emit_c, mut release) = (None, None, false, false);
    let mut cc = std::env::var("CC").ok().filter(|s| !s.is_empty());
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--cc" if i + 1 >= args.len() => {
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
            "--emit-c" => emit_c = true,
            "--release" => release = true,
            a if a.starts_with('-') || input.is_some() => {
                eprintln!("error: unexpected argument `{a}`\n{USAGE}");
                return 1;
            }
            a => input = Some(a.to_string()),
        }
        i += 1;
    }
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
    let has_main = |m: &Module| m.items.iter().any(|i| matches!(&i.kind, ItemKind::Fn(f) if f.name == "main"));
    let entry_ok = if is_project { mods.iter().any(|m| m.name.as_deref() == Some(&["main".to_string()][..]) && has_main(m)) } else { mods.iter().any(has_main) };
    if !entry_ok {
        let what = if is_project { format!("`{file}/src/main.mz`") } else { format!("`{file}`") };
        eprintln!("error[M0801]: {what} has no `main` function");
        return 1;
    }
    let mut erased = mizan_check::erase_ghost(&mods);
    if trust {
        let n = crate::trust_proofs(&mods, &info, &sm, &mut erased);
        eprintln!("note: --trust-proofs: run-time `ensures` checks dropped for {n} proved function(s)");
    }
    let mods = erased;
    let c = match mizan_codegen_c::compile(&mods, &info, &sm) {
        Ok(c) => c,
        Err(d) => {
            report(&d, &sm);
            return 1;
        }
    };
    let stem = if is_project { path.canonicalize().ok().and_then(|p| p.file_name().map(|s| s.to_owned())) } else { path.file_stem().map(|s| s.to_owned()) };
    let out = out.unwrap_or_else(|| PathBuf::from(stem.unwrap_or_else(|| "a.out".into())));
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
    match mizan_codegen_c::build_executable(&c, &out, cc.as_deref().unwrap_or("cc"), release) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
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
