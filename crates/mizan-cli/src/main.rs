//! `mizan run | check | test <file.mz>`.
use mizan_eval::{Interp, LawOutcome};
use mizan_syntax::SourceMap;
use std::io::{BufWriter, Write};
use std::process::ExitCode;

const USAGE: &str = "usage:
  mizan run <file.mz> [program args...]   check, then run `main`
  mizan check <file.mz> [--format json]   type-check only
  mizan test <file.mz> [--format json]    run `test` blocks and property-check trait laws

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
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 || !matches!(args[0].as_str(), "run" | "check" | "test") {
        if args.first().map(|a| a == "--help" || a == "-h").unwrap_or(false) {
            println!("{USAGE}");
            return 0;
        }
        eprintln!("{USAGE}");
        return 1;
    }
    let cmd = args.remove(0);
    let file = args.remove(0);
    let mut json = false;
    if cmd != "run" {
        if let Some(i) = args.iter().position(|a| a == "--format") {
            json = args.get(i + 1).map(|f| f == "json").unwrap_or(false);
            args.drain(i..(i + 2).min(args.len()));
        }
    }
    let src = match std::fs::read_to_string(&file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: cannot read {file}: {e}");
            return 1;
        }
    };
    let mut sm = SourceMap::default();
    let (mods, info, diags) = mizan_check::analyze(&mut sm, &file, &src);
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
    let out: Box<dyn Write> = Box::new(BufWriter::new(std::io::stdout()));
    match cmd.as_str() {
        "check" => {
            println!("{file}: ok");
            0
        }
        "run" => {
            if !mods.iter().any(|m| m.items.iter().any(|i| matches!(&i.kind, mizan_syntax::ast::ItemKind::Fn(f) if f.name == "main"))) {
                eprintln!("error[M0801]: `{file}` has no `main` function");
                return 1;
            }
            let mut it = Interp::new(&mods, &info, &sm, out, args);
            match it.run_main() {
                Ok(None) => 0,
                Ok(Some(e)) => {
                    eprintln!("error: main returned Err({e})");
                    1
                }
                Err(p) => {
                    eprint!("{}", p.render(&sm));
                    1
                }
            }
        }
        _ => {
            let mut it = Interp::new(&mods, &info, &sm, out, args);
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
            u8::from(failed > 0)
        }
    }
}
