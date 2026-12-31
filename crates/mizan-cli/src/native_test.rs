//! `mizan test --backend c|llvm|wasm`: the tests and laws compiled into one program
//! ([`mizan_check::harness`]), which is run once for each, so that a panic ends only its own.
use crate::build::{build_executable_for_tests, Backend};
use crate::{LAW_CASES, LAW_SEED};
use mizan_check::harness;
use mizan_check::CheckOutput;
use mizan_eval::{Interp, LawOutcome, LawReport, TestReport};
use mizan_syntax::ast::Module;
use mizan_syntax::SourceMap;
use std::path::Path;
use std::process::{Command, Stdio};

/// The program of `file`, loaded anew and not yet checked: the harness adds to it.
fn load(sm: &mut SourceMap, file: &str) -> Result<Vec<Module>, String> {
    let path = Path::new(file);
    let (mods, diags) = if path.is_dir() {
        let (p, d) = mizan_check::project::load(sm, path);
        (p.modules, d)
    } else {
        let src = std::fs::read_to_string(path).map_err(|e| format!("cannot read {file}: {e}"))?;
        mizan_check::parse_program(sm, file, &src)
    };
    if diags.is_empty() {
        Ok(mods)
    } else {
        Err(diags.iter().map(|d| d.render(sm)).collect())
    }
}

/// Run the tests and laws of the checked program `mods` on `backend`. `dir` holds the build.
pub fn run(mods: &[Module], info: &CheckOutput, sm: &SourceMap, file: &str, backend: Backend, dir: &Path) -> Result<(Vec<TestReport>, Vec<LawReport>), String> {
    // The values that the laws are checked on are the interpreter's.
    let mut it = Interp::new(mods, info, sm, Box::new(std::io::sink()), Vec::new());
    let (laws, short): (Vec<_>, Vec<_>) = it.law_cases(LAW_SEED, LAW_CASES).into_iter().unzip();

    let mut sm = SourceMap::default();
    let loaded = load(&mut sm, file)?;
    let tests = harness::test_names(&loaded);
    let mut reports = (Vec::new(), Vec::new());
    if tests.is_empty() && laws.iter().all(|l| l.cases.is_empty()) {
        for (l, short) in laws.iter().zip(short) {
            let outcome = short.map_or(LawOutcome::Passed(0), LawOutcome::Skipped);
            reports.1.push(LawReport { name: harness::law_title(l), outcome });
        }
        return Ok(reports);
    }
    let (mods, info) = harness::build(&mut sm, loaded, &laws).map_err(|d| d.iter().map(|d| d.render(&sm)).collect::<String>())?;
    let mods = mizan_check::erase_ghost(&mods);

    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let out = dir.join(format!("tests-{}-{}{}", backend.name(), std::process::id(), backend.suffix()));
    let program = build_executable_for_tests(&mods, &info, &sm, backend, &out)?;
    let start = |k: usize| {
        let mut c: Command = program.command();
        c.arg(k.to_string()).stderr(Stdio::piped()).stdout(Stdio::inherit());
        c.output().map_err(|e| format!("cannot run {}: {e}", c.get_program().to_string_lossy()))
    };
    let result = (|| {
        for (k, name) in tests.iter().enumerate() {
            let o = start(k)?;
            let err = String::from_utf8_lossy(&o.stderr);
            // What the test itself wrote there goes where it went.
            let at = if o.status.success() { err.len() } else { err.rfind("panic: ").unwrap_or(0) };
            eprint!("{}", &err[..at]);
            let result = match o.status.success() {
                true => Ok(()),
                false if at < err.len() => Err(err[at..].to_string()),
                false => Err(format!("{err}the test program failed: {}\n", o.status)),
            };
            reports.0.push(TestReport { name: name.clone(), result });
        }
        for (i, (l, short)) in laws.iter().zip(short).enumerate() {
            let name = harness::law_title(l);
            let passed = short.map_or(LawOutcome::Passed(LAW_CASES), LawOutcome::Skipped);
            if l.cases.is_empty() {
                reports.1.push(LawReport { name, outcome: passed });
                continue;
            }
            let o = start(tests.len() + i)?;
            let err = String::from_utf8_lossy(&o.stderr);
            let (mut case, mut false_at, mut panicked) = (0, None, None);
            for line in err.lines() {
                if let Some(k) = line.strip_prefix(harness::CASE_MARK).and_then(|k| k.parse::<usize>().ok()) {
                    case = k;
                } else if line == harness::FALSE_MARK {
                    false_at = Some(case);
                } else if let (false, Some(m)) = (o.status.success(), line.strip_prefix("panic: ")) {
                    panicked = Some(m.to_string());
                }
            }
            let shown = |k: usize| it.law_case_shown(i, &l.cases[k]);
            let outcome = match (false_at, o.status.success()) {
                (Some(k), _) => LawOutcome::Failed(format!("counterexample: {}", shown(k))),
                (None, true) => passed,
                (None, false) => LawOutcome::Failed(format!("counterexample: {} (panicked: {})", shown(case), panicked.unwrap_or_else(|| o.status.to_string()))),
            };
            reports.1.push(LawReport { name, outcome });
        }
        Ok(reports)
    })();
    let _ = std::fs::remove_file(&out);
    result
}
