//! `mizan test` and `mizan bench`: filtering, parallel runs, table rows, snapshots, JUnit XML,
//! coverage (docs/tooling.md).
use crate::coverage::{self, Coverage};
use mizan_check::CheckOutput;
use mizan_eval::{Interp, LawOutcome, SharedBuf, TestInfo};
use mizan_syntax::ast::{Module, TestKind};
use mizan_syntax::SourceMap;
use std::cell::RefCell;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const LAW_CASES: usize = 200;
pub const LAW_SEED: u64 = 0x4D49_5A41_4E00_0001;

/// Options of `mizan test`.
#[derive(Default)]
pub struct Opts {
    /// Substrings (or, with `exact`, whole names) a test's name must match; empty: every test.
    pub filters: Vec<String>,
    pub exact: bool,
    /// Worker threads; 0 means one per core.
    pub jobs: usize,
    pub junit: Option<PathBuf>,
    pub update_snapshots: bool,
    pub coverage: Option<coverage::Opts>,
    /// Doc tests: only these test names run, laws are skipped.
    pub only: Option<HashSet<String>>,
    /// Doc tests that must panic.
    pub panics: HashSet<String>,
    /// Doc tests that are only type-checked.
    pub check_only: HashSet<String>,
    /// Extra failures to report first (doc examples that do not compile): (name, message).
    pub pre_failed: Vec<(String, String)>,
    /// Doc examples marked `ignore`.
    pub ignored: Vec<String>,
    /// `--doc`: run doc tests instead.
    pub doc: bool,
}

/// Take `mizan test`'s own flags out of `args`. Returns an error message for a bad flag.
pub fn parse_flags(args: &mut Vec<String>) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut rest = Vec::new();
    let mut it = std::mem::take(args).into_iter();
    while let Some(a) = it.next() {
        let mut val = |name: &str| it.next().ok_or_else(|| format!("`{name}` needs a value"));
        match a.as_str() {
            "--filter" | "-k" => o.filters.push(val(&a)?),
            "--exact" => o.exact = true,
            "--jobs" | "-j" => {
                let v = val(&a)?;
                o.jobs = v.parse().map_err(|_| format!("`--jobs` needs a number, not `{v}`"))?;
            }
            "--junit" => o.junit = Some(PathBuf::from(val(&a)?)),
            "--update-snapshots" => o.update_snapshots = true,
            "--doc" => o.doc = true,
            "--coverage" => o.coverage.get_or_insert_with(coverage::Opts::default).on = true,
            "--coverage-dir" => o.coverage.get_or_insert_with(coverage::Opts::default).html = Some(PathBuf::from(val(&a)?)),
            "--lcov" => o.coverage.get_or_insert_with(coverage::Opts::default).lcov = Some(PathBuf::from(val(&a)?)),
            _ => rest.push(a),
        }
    }
    if let Some(c) = &mut o.coverage {
        c.on = true;
    }
    *args = rest;
    Ok(o)
}

fn selected(o: &Opts, name: &str) -> bool {
    if let Some(only) = &o.only {
        return only.contains(name);
    }
    o.filters.is_empty() || o.filters.iter().any(|f| if o.exact { name == f } else { name.contains(f.as_str()) })
}

struct Case {
    name: String,
    /// `None`: passed; `Some(msg)`: failed.
    failure: Option<String>,
    skipped: Option<String>,
    time: Duration,
    kind: &'static str,
}

fn threads(jobs: usize) -> usize {
    if jobs > 0 {
        jobs
    } else {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(16)
    }
}

/// A stable file name for a snapshot.
fn snap_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("{s}.snap")
}

/// `snapshots/<stem>/` next to a file, or `snapshots/` in a project.
pub fn snapshot_dir(target: &str) -> PathBuf {
    let p = Path::new(target);
    if p.is_dir() {
        p.join("snapshots")
    } else {
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        p.parent().unwrap_or(Path::new(".")).join("snapshots").join(stem)
    }
}

fn line_diff(want: &str, got: &str) -> String {
    let (w, g): (Vec<&str>, Vec<&str>) = (want.lines().collect(), got.lines().collect());
    let mut s = String::new();
    for i in 0..w.len().max(g.len()) {
        match (w.get(i), g.get(i)) {
            (Some(a), Some(b)) if a == b => s += &format!("  {a}\n"),
            (a, b) => {
                if let Some(a) = a {
                    s += &format!("- {a}\n");
                }
                if let Some(b) = b {
                    s += &format!("+ {b}\n");
                }
            }
        }
    }
    s
}

/// Run one test-like block `i` in `it`.
fn run_one(it: &mut Interp, info: &TestInfo, i: usize, o: &Opts, snaps: &Path) -> Vec<Case> {
    let start = Instant::now();
    match info.kind {
        TestKind::Bench => Vec::new(),
        TestKind::Snapshot => {
            let file = snaps.join(snap_name(&info.name));
            let failure = match it.run_snapshot(i) {
                Err(p) => Some(p),
                Ok(v) => {
                    let want = std::fs::read_to_string(&file).ok();
                    match want {
                        Some(w) if w == v => None,
                        _ if o.update_snapshots => {
                            let _ = std::fs::create_dir_all(snaps);
                            match std::fs::write(&file, &v) {
                                Ok(()) => None,
                                Err(e) => Some(format!("cannot write {}: {e}", file.display())),
                            }
                        }
                        Some(w) => Some(format!("snapshot {} differs (- stored, + now); run `mizan test --update-snapshots` to accept\n{}", file.display(), line_diff(&w, &v))),
                        None => Some(format!("no snapshot {} yet; run `mizan test --update-snapshots` to record it\nvalue:\n{v}", file.display())),
                    }
                }
            };
            vec![Case { name: info.name.clone(), failure, skipped: None, time: start.elapsed(), kind: "snapshot" }]
        }
        TestKind::Test => {
            if o.check_only.contains(&info.name) {
                return vec![Case { name: info.name.clone(), failure: None, skipped: None, time: Duration::ZERO, kind: "test" }];
            }
            let must_panic = o.panics.contains(&info.name);
            let reports = it.run_test(i);
            let n = reports.len().max(1) as u32;
            reports
                .into_iter()
                .map(|r| {
                    let failure = match (r.result, must_panic) {
                        (Ok(()), false) => None,
                        (Err(e), false) => Some(e),
                        (Ok(()), true) => Some("the example was expected to panic, and it did not".into()),
                        (Err(_), true) => None,
                    };
                    Case { name: r.name, failure, skipped: None, time: start.elapsed() / n, kind: "test" }
                })
                .collect()
        }
    }
}

/// Run the selected tests of an analyzed program on `jobs` threads; laws run afterwards on this
/// thread. Prints `test NAME ... ok` lines in source order and the summary; returns the exit code.
pub fn run(mods: &[Module], info: &CheckOutput, sm: &SourceMap, target: &str, o: &Opts) -> u8 {
    let started = Instant::now();
    let probe = Interp::new(mods, info, sm, Box::new(std::io::sink()), Vec::new());
    let infos: Vec<TestInfo> = probe.test_infos();
    drop(probe);
    let picked: Vec<usize> = (0..infos.len()).filter(|&i| infos[i].kind != TestKind::Bench && selected(o, &infos[i].name)).collect();
    let snaps = snapshot_dir(target);
    let cov_plan = o.coverage.as_ref().map(|_| coverage::plan(mods, sm));
    let results: Mutex<Vec<(usize, Vec<Case>)>> = Mutex::new(Vec::new());
    let covs: Mutex<Vec<Coverage>> = Mutex::new(Vec::new());
    let next = AtomicUsize::new(0);
    let workers = threads(o.jobs).min(picked.len()).max(1);
    let work = || {
        let buf = SharedBuf::default();
        let mut it = Interp::new(mods, info, sm, Box::new(buf), Vec::new());
        let cov = cov_plan.as_ref().map(|_| Rc::new(RefCell::new(Coverage::default())));
        if let Some(c) = &cov {
            it.set_hook(c.clone());
        }
        loop {
            let k = next.fetch_add(1, Ordering::SeqCst);
            let Some(&i) = picked.get(k) else { break };
            let cases = run_one(&mut it, &infos[i], i, o, &snaps);
            results.lock().unwrap().push((k, cases));
        }
        if let Some(c) = cov {
            drop(it);
            let c = Rc::try_unwrap(c).ok().map(RefCell::into_inner).unwrap_or_default();
            covs.lock().unwrap().push(c);
        }
    };
    if workers <= 1 {
        work();
    } else {
        std::thread::scope(|s| {
            for _ in 0..workers {
                std::thread::Builder::new().stack_size(1 << 30).spawn_scoped(s, work).expect("spawn test worker");
            }
        });
    }
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|r| r.0);
    let mut cases: Vec<Case> = o.pre_failed.iter().map(|(n, m)| Case { name: n.clone(), failure: Some(m.clone()), skipped: None, time: Duration::ZERO, kind: "test" }).collect();
    cases.extend(o.ignored.iter().map(|n| Case { name: n.clone(), failure: None, skipped: Some("ignored".into()), time: Duration::ZERO, kind: "test" }));
    cases.extend(results.into_iter().flat_map(|r| r.1));
    // Trait laws (not for doc tests).
    let mut law_cov = None;
    if o.only.is_none() {
        let mut it = Interp::new(mods, info, sm, Box::new(std::io::sink()), Vec::new());
        let cov = cov_plan.as_ref().map(|_| Rc::new(RefCell::new(Coverage::default())));
        if let Some(c) = &cov {
            it.set_hook(c.clone());
        }
        let t = Instant::now();
        for l in it.run_laws(LAW_SEED, LAW_CASES) {
            let name = format!("law {}", l.name);
            if !selected(o, &l.name) && !selected(o, &name) {
                continue;
            }
            let (failure, skipped) = match l.outcome {
                LawOutcome::Passed(n) => (None, Some(format!("ok:{n}"))),
                LawOutcome::Failed(m) => (Some(m), None),
                LawOutcome::Skipped(m) => (None, Some(m)),
            };
            cases.push(Case { name: l.name, failure, skipped, time: t.elapsed(), kind: "law" });
        }
        drop(it);
        law_cov = cov.and_then(|c| Rc::try_unwrap(c).ok()).map(RefCell::into_inner);
    }
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let (mut passed, mut failed, mut skipped) = (0, 0, 0);
    for c in &cases {
        let what = if c.kind == "law" { "law" } else { "test" };
        match (&c.failure, &c.skipped) {
            (Some(m), _) if c.kind == "law" => {
                failed += 1;
                let _ = writeln!(out, "law {} ... FAILED: {m}", c.name);
            }
            (Some(m), _) => {
                failed += 1;
                let _ = writeln!(out, "{what} {} ... FAILED", c.name);
                for l in m.lines() {
                    let _ = writeln!(out, "    {l}");
                }
            }
            (None, Some(s)) if s.starts_with("ok:") => {
                passed += 1;
                let _ = writeln!(out, "law {} ... ok ({} cases)", c.name, &s[3..]);
            }
            (None, Some(s)) => {
                skipped += 1;
                let _ = writeln!(out, "{what} {} ... skipped: {s}", c.name);
            }
            (None, None) => {
                passed += 1;
                let note = if o.check_only.contains(&c.name) { " (checked, not run)" } else { "" };
                let _ = writeln!(out, "{what} {} ... ok{note}", c.name);
            }
        }
    }
    let filtered = infos.iter().filter(|t| t.kind != TestKind::Bench).count() - picked.len();
    let filtered = if o.only.is_some() { 0 } else { filtered };
    let tail = if filtered > 0 { format!(", {filtered} filtered out") } else { String::new() };
    let _ = writeln!(out, "{passed} passed, {failed} failed, {skipped} skipped{tail}");
    drop(out);
    if let Some(path) = &o.junit {
        let xml = junit(target, &cases, started.elapsed());
        if let Err(e) = std::fs::write(path, xml) {
            eprintln!("error: cannot write {}: {e}", path.display());
            return 1;
        }
    }
    if let (Some(copts), Some(plan)) = (&o.coverage, &cov_plan) {
        let mut all = covs.into_inner().unwrap();
        all.extend(law_cov);
        let merged = Coverage::merge(all);
        if coverage::report(plan, &merged, sm, copts) != 0 {
            return 1;
        }
    }
    u8::from(failed > 0)
}

fn xml(s: &str) -> String {
    s.chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .map(|c| match c {
            '&' => "&amp;".into(),
            '<' => "&lt;".into(),
            '>' => "&gt;".into(),
            '"' => "&quot;".into(),
            c => c.to_string(),
        })
        .collect()
}

/// JUnit XML, the format CI systems read.
fn junit(target: &str, cases: &[Case], total: Duration) -> String {
    let failures = cases.iter().filter(|c| c.failure.is_some()).count();
    let skipped = cases.iter().filter(|c| c.failure.is_none() && c.skipped.as_ref().is_some_and(|s| !s.starts_with("ok:"))).count();
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s += &format!("<testsuites tests=\"{}\" failures=\"{failures}\" skipped=\"{skipped}\" time=\"{:.3}\">\n", cases.len(), total.as_secs_f64());
    s += &format!("  <testsuite name=\"{}\" tests=\"{}\" failures=\"{failures}\" skipped=\"{skipped}\" time=\"{:.3}\">\n", xml(target), cases.len(), total.as_secs_f64());
    for c in cases {
        let class = format!("{}.{}", xml(target), if c.kind == "law" { "laws" } else { "tests" });
        s += &format!("    <testcase classname=\"{class}\" name=\"{}\" time=\"{:.6}\"", xml(&c.name), c.time.as_secs_f64());
        match (&c.failure, &c.skipped) {
            (Some(m), _) => {
                let first = m.lines().next().unwrap_or("failed");
                s += &format!(">\n      <failure message=\"{}\">{}</failure>\n    </testcase>\n", xml(first), xml(m));
            }
            (None, Some(sk)) if !sk.starts_with("ok:") => s += &format!(">\n      <skipped message=\"{}\"/>\n    </testcase>\n", xml(sk)),
            _ => s += "/>\n",
        }
    }
    s += "  </testsuite>\n</testsuites>\n";
    s
}

/// `mizan bench FILE [--filter P] [--time MS]`: run each `bench` block repeatedly and report the
/// time per iteration. Runs in the interpreter.
pub fn bench(mods: &[Module], info: &CheckOutput, sm: &SourceMap, args: &[String]) -> u8 {
    let mut filters = Vec::new();
    let mut budget = Duration::from_millis(1000);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--filter" | "-k" if i + 1 < args.len() => {
                filters.push(args[i + 1].clone());
                i += 2;
            }
            "--time" if i + 1 < args.len() => match args[i + 1].parse::<u64>() {
                Ok(ms) if ms > 0 => {
                    budget = Duration::from_millis(ms);
                    i += 2;
                }
                _ => {
                    eprintln!("error: `--time` needs a positive number of milliseconds");
                    return 1;
                }
            },
            a => {
                eprintln!("error: unexpected argument `{a}` (mizan bench <file|project> [--filter P] [--time MS])");
                return 1;
            }
        }
    }
    let mut it = Interp::new(mods, info, sm, Box::new(std::io::sink()), Vec::new());
    let infos = it.test_infos();
    let picked: Vec<usize> = (0..infos.len()).filter(|&k| infos[k].kind == TestKind::Bench && (filters.is_empty() || filters.iter().any(|f| infos[k].name.contains(f.as_str())))).collect();
    if picked.is_empty() {
        println!("no benchmarks");
        return 0;
    }
    let mut failed = false;
    for k in picked {
        let name = &infos[k].name;
        // One warm-up run, then batches until the time budget is spent.
        let t0 = Instant::now();
        if let Err(p) = it.run_bench(k) {
            println!("bench {name} ... FAILED");
            for l in p.lines() {
                println!("    {l}");
            }
            failed = true;
            continue;
        }
        let once = t0.elapsed().max(Duration::from_nanos(1));
        let batch = ((budget.as_nanos() / 20) / once.as_nanos()).clamp(1, 1_000_000) as u64;
        let mut samples: Vec<f64> = Vec::new();
        let start = Instant::now();
        let mut iters = 0u64;
        while start.elapsed() < budget && samples.len() < 1000 {
            let t = Instant::now();
            for _ in 0..batch {
                let _ = it.run_bench(k);
            }
            samples.push(t.elapsed().as_nanos() as f64 / batch as f64);
            iters += batch;
        }
        let n = samples.len() as f64;
        let mean = samples.iter().sum::<f64>() / n;
        let sd = (samples.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / n.max(1.0)).sqrt();
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = samples[samples.len() / 2];
        println!("bench {name} ... {} /iter (median {}, +/- {}, {iters} iterations)", fmt_ns(mean), fmt_ns(median), fmt_ns(sd));
    }
    u8::from(failed)
}

fn fmt_ns(ns: f64) -> String {
    if ns >= 1e9 {
        format!("{:.2} s", ns / 1e9)
    } else if ns >= 1e6 {
        format!("{:.2} ms", ns / 1e6)
    } else if ns >= 1e3 {
        format!("{:.2} us", ns / 1e3)
    } else {
        format!("{ns:.0} ns")
    }
}
