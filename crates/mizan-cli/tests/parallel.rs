//! Parallelism (docs/parallel.md). `s.par_map`: the same results on every run, for every thread
//! count, in both backends. The parallel schedule of native programs: conformance programs
//! 260-269 meet their `expect-*` lines on every run and thread count, in the C and LLVM backends;
//! every other concurrent conformance program ends as it does deterministically; a stress program
//! gives the interpreter's output on every run; ThreadSanitizer finds no race. Speed-ups on
//! CPU-bound workloads are ignored by default, run with
//! `cargo test -p mizan-cli --release --test parallel -- --ignored --nocapture`.
#[path = "support/tmp.rs"]
mod tmp;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const PROG: &str = r#"
fn mix(x: Int) -> Int {
  var h = x
  var i = 0
  while i < 20 {
    h = (h * 31 + 7) % 1000003
    i += 1
  }
  h
}

fn main(sys: System) -> Unit {
  let xs = (0..=9999).to_list()
  let ys = scope(deadline: none) { s =>
    s.par_map(xs, fn(x) => (x, mix(x), "v${x % 7}"))
  }
  var sum = 0
  for (i, h, _) in ys {
    sum = (sum + i * h) % 1000000007
  }
  sys.out.print_line("${ys.len()} ${sum} ${ys[0]} ${ys[9999]}")
}
"#;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn tmp(name: &str) -> tmp::TempDir {
    tmp::dir(&format!("parallel-{name}"))
}

fn has_cc() -> bool {
    // Native builds (and so par_map's threads) are supported on Linux and macOS only.
    !cfg!(windows) && Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into())).arg("--version").output().is_ok_and(|o| o.status.success())
}

fn run(cmd: &mut Command, threads: &str) -> String {
    let o = cmd.env("MIZAN_THREADS", threads).output().unwrap();
    assert!(o.status.success(), "failed: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

fn build(src: &Path, out: &Path) {
    build_with(src, out, &[]);
}

fn build_with(src: &Path, out: &Path, extra: &[&str]) {
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(src).arg("--release").args(extra).arg("-o").arg(out).output().unwrap();
    assert!(o.status.success(), "build failed: {}", String::from_utf8_lossy(&o.stderr));
}

fn has_llvm() -> bool {
    ["clang", "opt", "llvm-link"].iter().all(|t| Command::new(t).arg("--version").output().is_ok_and(|o| o.status.success()))
}

/// Exit code, stdout and stderr of one run in the given schedule and thread count.
fn run_sched(exe: &Path, sched: &str, threads: &str) -> (i32, String, String) {
    run_sched_env(exe, sched, threads, &[])
}

fn run_sched_env(exe: &Path, sched: &str, threads: &str, env: &[(&str, &str)]) -> (i32, String, String) {
    let o = Command::new(exe).env("MIZAN_SCHEDULE", sched).env("MIZAN_THREADS", threads).envs(env.iter().copied()).output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

/// The `expect-*` lines of a conformance program (tests/conformance.rs has the full syntax).
struct Expect {
    out: Vec<String>,
    panics: Vec<String>,
    stderr: Vec<String>,
    exit: i32,
}

fn expectations(src: &str) -> Expect {
    let (mut out, mut panics, mut stderr, mut exit) = (Vec::new(), Vec::new(), Vec::new(), None);
    for line in src.lines() {
        let Some(d) = line.strip_prefix("// ") else { continue };
        if let Some(v) = d.strip_prefix("expect-output:") {
            out.push(v.strip_prefix(' ').unwrap_or(v).to_string());
        } else if let Some(v) = d.strip_prefix("expect-panic:") {
            panics.push(v.trim().to_string());
        } else if let Some(v) = d.strip_prefix("expect-stderr:") {
            stderr.push(v.trim().to_string());
        } else if let Some(v) = d.strip_prefix("expect-exit:") {
            exit = v.trim().parse().ok();
        }
    }
    let exit = exit.unwrap_or(if panics.is_empty() { 0 } else { 1 });
    Expect { out, panics, stderr, exit }
}

const THREADS: [&str; 6] = ["1", "2", "3", "4", "8", "16"];

#[test]
fn parallel_conformance_programs() {
    if !has_cc() {
        eprintln!("no C compiler: skipped");
        return;
    }
    let d = tmp("conf");
    let dir = root().join("tests/conformance");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| {
            let n = p.file_name().unwrap().to_str().unwrap();
            n.starts_with("26") && n.as_bytes().get(2).is_some_and(u8::is_ascii_digit)
        })
        .collect();
    files.sort();
    assert_eq!(files.len(), 10, "{files:?}");
    let backends: &[&str] = if has_llvm() { &["c", "llvm"] } else { &["c"] };
    let mut failures = Vec::new();
    for f in &files {
        let want = expectations(&std::fs::read_to_string(f).unwrap());
        for be in backends {
            // built from the conformance directory, so locations read `26x_name.mz:line:col`
            let exe = d.join(format!("{}-{be}", f.file_stem().unwrap().to_str().unwrap()));
            let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(f.file_name().unwrap()).args(["--release", "--backend", be, "-o"]).arg(&exe).current_dir(&dir).output().unwrap();
            assert!(o.status.success(), "build failed: {}", String::from_utf8_lossy(&o.stderr));
            for i in 0..12 {
                let t = THREADS[i % THREADS.len()];
                let (code, so, se) = run_sched(&exe, "parallel", t);
                let lines: Vec<&str> = so.lines().collect();
                let ok = code == want.exit
                    && (want.out.is_empty() || lines == want.out.iter().map(String::as_str).collect::<Vec<_>>())
                    && want.panics.iter().all(|p| se.contains(&format!("panic: {p}")))
                    && want.stderr.iter().all(|p| se.contains(p.as_str()));
                if !ok {
                    failures.push(format!("{} ({be}, {t} threads, run {i}): exit {code}\n{so}{se}", f.display()));
                    break;
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Every other conformance program that uses tasks, channels or actors ends in the parallel
/// schedule as in the deterministic one: same exit code and same panic message (output order
/// between tasks may differ, so stdout is not compared).
#[test]
fn concurrent_programs_end_alike() {
    if !has_cc() {
        eprintln!("no C compiler: skipped");
        return;
    }
    let d = tmp("ends");
    let dir = root().join("tests/conformance");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let s = std::fs::read_to_string(p).unwrap_or_default();
            p.extension().is_some_and(|e| e == "mz") && !s.contains("expect-error:") && (s.contains(".spawn(") || s.contains("channel[") || s.contains("s.start("))
        })
        .collect();
    files.sort();
    assert!(files.len() >= 25, "{files:?}");
    let panic_line = |se: &str| se.lines().find(|l| l.starts_with("panic: ") || l.starts_with("error")).map(String::from);
    let mut failures = Vec::new();
    for f in &files {
        let exe = d.join(f.file_stem().unwrap());
        let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(f).arg("-o").arg(&exe).output().unwrap();
        if !o.status.success() {
            continue; // rejected by the backend (M10xx), covered by tests/native.rs
        }
        let (dc, _, de) = run_sched(&exe, "deterministic", "4");
        for i in 0..4 {
            let t = THREADS[i % THREADS.len()];
            let (pc, _, pe) = run_sched(&exe, "parallel", t);
            if pc != dc || panic_line(&pe) != panic_line(&de) {
                failures.push(format!("{} ({t} threads): deterministic exit {dc} {:?}, parallel exit {pc} {:?}", f.display(), panic_line(&de), panic_line(&pe)));
                break;
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The resource programs 250-259 in the parallel schedule (docs/resources.md): the same exit code
/// and panic as `mizan run`, every `drop` line at most once, `drop main` last, and (except for
/// 259, where how much a cancelled task holds depends on timing) the deterministic output in
/// some order.
#[test]
fn resource_drops_in_parallel_schedule() {
    if !has_cc() {
        eprintln!("no C compiler: skipped");
        return;
    }
    let d = tmp("res");
    let dir = root().join("tests/conformance");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_str().unwrap();
            n.starts_with("25") && n.contains("_resource_") && !std::fs::read_to_string(p).unwrap().contains("expect-error:")
        })
        .collect();
    files.sort();
    assert!(files.len() >= 8, "{files:?}");
    let backends: &[&str] = if has_llvm() { &["c", "llvm"] } else { &["c"] };
    let mut failures = Vec::new();
    for f in &files {
        let name = f.file_name().unwrap().to_str().unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("run").arg(name).current_dir(&dir).output().unwrap();
        let (want_code, want_err) = (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stderr).into_owned());
        let mut want_out: Vec<String> = String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect();
        want_out.sort();
        for be in backends {
            let exe = d.join(format!("{}-{be}", f.file_stem().unwrap().to_str().unwrap()));
            let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(name).args(["--backend", be, "-o"]).arg(&exe).current_dir(&dir).output().unwrap();
            assert!(o.status.success(), "build failed: {}", String::from_utf8_lossy(&o.stderr));
            // 254: a task that a worker has taken runs, whenever its sibling fails
            let runs = if name.starts_with("254") { 200 } else { 8 };
            for i in 0..runs {
                let t = THREADS[i % THREADS.len()];
                let (code, so, se) = run_sched(&exe, "parallel", t);
                let lines: Vec<&str> = so.lines().collect();
                let drops: Vec<&&str> = lines.iter().filter(|l| l.starts_with("drop ")).collect();
                let mut uniq = drops.clone();
                uniq.sort();
                uniq.dedup();
                let mut sorted: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
                sorted.sort();
                let ok = code == want_code
                    && se == want_err
                    && uniq.len() == drops.len()
                    && (!so.contains("drop main") || drops.last().is_some_and(|l| **l == "drop main"))
                    && (name.starts_with("259") || sorted == want_out);
                if !ok {
                    failures.push(format!("{name} ({be}, {t} threads, run {i}): exit {code}\n{so}{se}"));
                    break;
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn parallel_stress() {
    if !has_cc() {
        eprintln!("no C compiler: skipped");
        return;
    }
    let src = root().join("crates/mizan-cli/tests/parallel/stress.mz");
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("run").arg(&src).output().unwrap();
    let want = (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned());
    assert_eq!(want.0, 1, "the stress program ends with a panic");
    let want_panic = String::from_utf8_lossy(&o.stderr).lines().next().unwrap().to_string();
    let d = tmp("stress");
    let backends: &[&str] = if has_llvm() { &["c", "llvm"] } else { &["c"] };
    for be in backends {
        let exe = d.join(format!("stress-{be}"));
        build_with(&src, &exe, &["--backend", be]);
        for i in 0..30 {
            let t = THREADS[i % THREADS.len()];
            let (code, so, se) = run_sched(&exe, "parallel", t);
            assert_eq!((code, so.clone()), want, "{be}, {t} threads, run {i}\n{se}");
            assert_eq!(se.lines().next().unwrap_or(""), want_panic, "{be}, {t} threads, run {i}");
        }
    }
}

/// Programs 330-337 (contained panics and `s.cancel()`) meet their `expect-*` lines in both
/// schedules, with the lines of stdout in any order in the parallel one. The C build runs under
/// AddressSanitizer where the compiler has it, with the runtime's own check that no task drops a
/// shared value more often than it held it.
#[test]
fn isolated_tasks_on_both_schedules() {
    if !has_cc() {
        eprintln!("no C compiler: skipped");
        return;
    }
    let d = tmp("isolated");
    let dir = root().join("tests/conformance");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.file_name().unwrap().to_str().unwrap().starts_with("33")).collect();
    files.retain(|p| p.file_name().unwrap().to_str().is_some_and(|n| n.contains("_isolated_") || n.contains("_scope_cancel")));
    files.sort();
    files.push(root().join("crates/mizan-cli/tests/parallel/isolated.mz"));
    assert_eq!(files.len(), 9, "{files:?}");
    meet_on_both_schedules(&d, &files);
}

/// The deadline of a scope and the failure of a task end every wait (docs/parallel.md): what
/// waits for a minute in these programs is over within seconds, in both schedules.
#[test]
fn waits_end_with_their_scope() {
    if !has_cc() {
        eprintln!("no C compiler: skipped");
        return;
    }
    let d = tmp("waits");
    let files = ["conformance/400_deadline_wakes_waits", "conformance/401_failure_wakes_waits", "conformance/402_deadline_order", "stdlib/570_deadline_wakes_std"];
    meet_on_both_schedules(&d, &files.map(|f| root().join(format!("tests/{f}.mz"))));
    // only the parallel schedule has an actor that is busy while another task runs
    let backends: &[&str] = if has_llvm() { &["c", "llvm"] } else { &["c"] };
    let src = root().join("crates/mizan-cli/tests/parallel/busy_actor.mz");
    let want = expectations(&std::fs::read_to_string(&src).unwrap());
    for be in backends {
        let exe = d.join(format!("busy-{be}"));
        build_with(&src, &exe, &["--backend", be]);
        for t in ["2", "4"] {
            let (code, so, se) = run_sched(&exe, "parallel", t);
            assert!(code == 0 && so.lines().eq(want.out.iter()), "{be}, {t} threads: exit {code}\n{so}{se}");
        }
    }
}

/// A call that blocks in the kernel stops its own task (docs/parallel.md, "Calls that block"): pipes
/// that nobody opens or reads for a while, with as many tasks in them as there are threads and more.
#[cfg(unix)]
#[test]
fn blocking_calls_stop_one_task() {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::Duration;
    if !has_cc() {
        eprintln!("no C compiler: skipped");
        return;
    }
    let d = tmp("blocking");
    let limit = Duration::from_secs(60);
    let programs = root().join("crates/mizan-cli/tests/parallel");
    let (src, full) = (programs.join("blocking.mz"), programs.join("full_pipe.mz"));
    let want = expectations(&std::fs::read_to_string(&src).unwrap());
    for be in ["c", "llvm"] {
        if be == "llvm" && !has_llvm() {
            continue;
        }
        let (exe, full_exe) = (d.join(format!("blocking-{be}")), d.join(format!("full-{be}")));
        build_with(&src, &exe, &["--backend", be]);
        build_with(&full, &full_exe, &["--backend", be]);
        for t in ["1", "2", "8"] {
            let start = |exe: &Path, dir: &Path| {
                let mut c = Command::new(exe);
                c.current_dir(dir).env("MIZAN_SCHEDULE", "parallel").env("MIZAN_THREADS", t).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
            };
            let dir = d.join(format!("{be}-{t}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in ["fifo", "fifo2"] {
                assert!(Command::new("mkfifo").arg(dir.join(f)).status().unwrap().success());
            }
            let mut p = start(&exe, &dir);
            let begun = Instant::now();
            while p.try_wait().unwrap().is_none() {
                if begun.elapsed() > limit {
                    p.kill().unwrap();
                    let o = p.wait_with_output().unwrap();
                    panic!("{be}, {t} threads: still running after\n{}", String::from_utf8_lossy(&o.stdout));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let o = p.wait_with_output().unwrap();
            let so = String::from_utf8_lossy(&o.stdout);
            assert!(o.status.success() && so.lines().eq(want.out.iter()), "{be}, {t} threads: {}\n{so}{}", o.status, String::from_utf8_lossy(&o.stderr));

            // The timers go on while nobody reads what the other tasks print.
            let mut p = start(&full_exe, &dir);
            let begun = Instant::now();
            while !dir.join("ticked").exists() {
                if begun.elapsed() > limit {
                    p.kill().unwrap();
                    panic!("{be}, {t} threads: a full pipe stopped the timers");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let mut text = String::new();
            p.stdout.take().unwrap().read_to_string(&mut text).unwrap();
            assert!(p.wait().unwrap().success());
            assert_eq!(text.lines().count(), 60_000, "{be}, {t} threads");
            assert!(text.lines().all(|l| l.starts_with("task ") && l.ends_with("fills the pipe")), "{be}, {t} threads: a line was split");
        }
    }
}

fn meet_on_both_schedules(d: &Path, files: &[PathBuf]) {
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let probe = d.join("probe.c");
    std::fs::write(&probe, "int main(void) { return 0; }\n").unwrap();
    let asan = Command::new(&cc).arg("-fsanitize=address").arg("-o").arg(d.join("probe")).arg(&probe).output().is_ok_and(|o| o.status.success())
        && Command::new(d.join("probe")).output().is_ok_and(|o| o.status.success());
    if !asan {
        eprintln!("`{cc} -fsanitize=address` is not available: the C build runs without it");
    }
    for f in files {
        let want = expectations(&std::fs::read_to_string(f).unwrap());
        let stem = f.file_stem().unwrap().to_str().unwrap();
        for be in ["c", "llvm"] {
            if be == "llvm" && !has_llvm() {
                continue;
            }
            let exe = d.join(format!("{stem}-{be}"));
            if be == "c" {
                let c = d.join(format!("{stem}.c"));
                build_with(f, &c, &["--emit-c"]);
                let mut cmd = Command::new(&cc);
                // small task stacks: AddressSanitizer marks all of one when it is made and freed
                cmd.args(["-std=c11", "-O1", "-g", "-DMZ_REGION_CHECK", "-DMZ_TASK_STACK=1048576"]);
                if asan {
                    cmd.arg("-fsanitize=address");
                }
                let o = cmd.arg("-o").arg(&exe).arg(&c).args(["-lm", "-lpthread"]).output().unwrap();
                assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            } else {
                build_with(f, &exe, &["--release", "--backend", be]);
            }
            // memory live when a panic ends the program is not freed (docs/resources.md): only leaks go unchecked there
            let env: &[(&str, &str)] = if want.panics.is_empty() { &[] } else { &[("ASAN_OPTIONS", "detect_leaks=0")] };
            for (sched, t) in [("deterministic", "4"), ("parallel", "2"), ("parallel", "3"), ("parallel", "8")] {
                let start = Instant::now();
                let (code, so, se) = run_sched_env(&exe, sched, t, env);
                assert!(start.elapsed().as_secs() < 40, "{stem} ({be}, {sched}, {t} threads) took {:?}", start.elapsed());
                let mut lines: Vec<&str> = so.lines().collect();
                let mut out: Vec<&str> = want.out.iter().map(String::as_str).collect();
                if sched == "parallel" {
                    lines.sort();
                    out.sort();
                }
                let ok = code == want.exit
                    && lines == out
                    && want.panics.iter().all(|p| se.contains(&format!("panic: {p}")))
                    && want.stderr.iter().all(|p| se.contains(p.as_str()))
                    && !se.contains("ERROR: ")
                    && !se.contains("region: ");
                assert!(ok, "{stem} ({be}, {sched}, {t} threads): exit {code}\n{so}{se}");
            }
        }
    }
}

/// `n` contained panics in tasks holding real data: the most memory the program ever held.
fn contained_peak(exe: &Path, sched: &str, n: usize) -> i64 {
    let o = Command::new(exe).arg(n.to_string()).env("MIZAN_SCHEDULE", sched).env("MIZAN_THREADS", "4").stderr(std::process::Stdio::null()).output().unwrap();
    let so = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(so.starts_with(&format!("{n} contained, ")), "{sched}: {so}");
    so.lines().nth(1).unwrap().parse().unwrap()
}

fn contained_memory(counts: [usize; 2]) {
    if !has_cc() || !cfg!(target_os = "linux") {
        eprintln!("no C compiler, or not Linux: skipped");
        return;
    }
    let d = tmp(&format!("contained-{}", counts[1]));
    let src = root().join("crates/mizan-cli/tests/parallel/contained.mz");
    for be in ["c", "llvm"] {
        if be == "llvm" && !has_llvm() {
            continue;
        }
        let exe = d.join(format!("contained-{be}"));
        build_with(&src, &exe, &["--release", "--backend", be]);
        for sched in ["deterministic", "parallel"] {
            let [a, b] = counts.map(|n| contained_peak(&exe, sched, n));
            eprintln!("{be}, {sched}: {a} KiB after {} contained panics, {b} KiB after {}", counts[0], counts[1]);
            assert!(b - a < 4096, "{be}, {sched}: {a} KiB, then {b} KiB");
        }
    }
}

/// A contained panic leaks nothing: 200 bytes for each would show here.
#[test]
fn contained_panics_leak_nothing() {
    contained_memory([1_000, 20_000]);
}

/// The same with a million (about ten minutes).
#[test]
#[ignore]
fn a_million_contained_panics_leak_nothing() {
    contained_memory([1_000, 1_000_000]);
}

/// Runs a ThreadSanitizer program. Its shadow memory clashes with the wide address space
/// randomization of recent Linux kernels ("unexpected memory mapping" on some runs), so
/// `setarch -R` turns that off for the program where it can.
fn tsan_command(exe: &Path) -> Command {
    let mut c = Command::new("setarch");
    c.arg("-R");
    if c.arg("true").output().is_ok_and(|o| o.status.success()) {
        let mut c = Command::new("setarch");
        c.arg("-R").arg(exe);
        return c;
    }
    Command::new(exe)
}

/// The parallel schedule under ThreadSanitizer: the runtime annotates its coroutine switches
/// (`__tsan_switch_to_fiber`), so a race on a reference count or on scheduler state is reported.
#[test]
fn thread_sanitizer_finds_no_race() {
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let d = tmp("tsan");
    let probe = d.join("probe.c");
    std::fs::write(&probe, "int main(void) { return 0; }\n").unwrap();
    let ok = Command::new(&cc).arg("-fsanitize=thread").arg("-o").arg(d.join("probe")).arg(&probe).output().is_ok_and(|o| o.status.success())
        && tsan_command(&d.join("probe")).output().is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("`{cc} -fsanitize=thread` is not available: skipped");
        return;
    }
    let progs = [
        root().join("crates/mizan-cli/tests/parallel/stress.mz"),
        root().join("tests/conformance/261_parallel_channel_sum.mz"),
        root().join("tests/conformance/262_parallel_actor_counter.mz"),
        root().join("tests/conformance/264_parallel_cancel_on_panic.mz"),
        root().join("tests/conformance/266_parallel_nested_scopes.mz"),
        root().join("tests/conformance/267_parallel_shared_data.mz"),
        root().join("tests/conformance/269_parallel_ask_many.mz"),
        root().join("crates/mizan-codegen-c/tests/programs/shared_again.mz"),
        root().join("crates/mizan-codegen-c/tests/programs/isolated_fast_paths.mz"),
        root().join("tests/conformance/297_parallel_const.mz"),
        root().join("tests/conformance/299_const_not_changed.mz"),
        root().join("crates/mizan-cli/tests/parallel/isolated.mz"),
        root().join("crates/mizan-cli/tests/parallel/sockets.mz"),
        root().join("crates/mizan-cli/tests/parallel/busy_actor.mz"),
        root().join("crates/mizan-cli/tests/parallel/blocking.mz"),
        root().join("crates/mizan-cli/tests/parallel/full_pipe.mz"),
        root().join("tests/conformance/401_failure_wakes_waits.mz"),
        root().join("tests/conformance/331_isolated_resources.mz"),
        root().join("tests/conformance/332_scope_cancel.mz"),
        root().join("tests/conformance/335_isolated_siblings.mz"),
        root().join("tests/conformance/336_isolated_inside.mz"),
        root().join("tests/stdlib/113_os_tasks.mz"),
        root().join("tests/stdlib/135_bytes_tasks.mz"),
    ];
    for p in &progs {
        let stem = p.file_stem().unwrap().to_str().unwrap();
        let c = d.join(format!("{stem}.c"));
        let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(p).arg("--emit-c").arg("-o").arg(&c).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let exe = d.join(stem);
        let o = Command::new(&cc).args(["-std=c11", "-O1", "-g", "-fsanitize=thread", "-o"]).arg(&exe).arg(&c).args(["-lm", "-lpthread"]).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        for t in ["2", "4", "8"] {
            // the pipes of blocking.mz, empty again
            for f in ["fifo", "fifo2"] {
                let _ = std::fs::remove_file(d.join(f));
                let _ = Command::new("mkfifo").arg(d.join(f)).status();
            }
            let o = tsan_command(&exe).current_dir(&d).env("MIZAN_SCHEDULE", "parallel").env("MIZAN_THREADS", t).output().unwrap();
            let se = String::from_utf8_lossy(&o.stderr);
            assert!(!se.contains("ThreadSanitizer"), "{stem}, {t} threads:\n{se}");
        }
    }
}

/// `mizan build --schedule deterministic` bakes in the interpreter's order; `MIZAN_SCHEDULE`
/// overrides the built-in default and rejects anything but the two names.
#[test]
fn schedule_flag_and_variable() {
    if !has_cc() {
        eprintln!("no C compiler: skipped");
        return;
    }
    let src = root().join("tests/conformance/83_select_fan_in.mz");
    let want = run(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("run").arg(&src), "4");
    let d = tmp("flag");
    let exe = d.join("fan_in");
    build_with(&src, &exe, &["--schedule", "deterministic"]);
    for t in THREADS {
        assert_eq!(run(&mut Command::new(&exe), t), want, "{t} threads");
    }
    let o = Command::new(&exe).env("MIZAN_SCHEDULE", "fast").output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("MIZAN_SCHEDULE must be `parallel` or `deterministic`"));
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(&src).args(["--schedule", "fast"]).output().unwrap();
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn par_map_is_deterministic() {
    let d = tmp("det");
    let src = d.join("par.mz");
    std::fs::write(&src, PROG).unwrap();
    let interp = |t: &str| run(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("run").arg(&src), t);
    let want = interp("1");
    assert!(want.starts_with("10000 "), "{want}");
    for i in 0..20 {
        let t = ["2", "3", "4", "8", "16"][i % 5];
        assert_eq!(interp(t), want, "interpreter, {t} threads, run {i}");
    }
    if !has_cc() {
        eprintln!("no C compiler: native half skipped");
        return;
    }
    let exe = d.join("par");
    build(&src, &exe);
    for i in 0..20 {
        let t = ["1", "2", "3", "4", "8"][i % 5];
        assert_eq!(run(&mut Command::new(&exe), t), want, "native, {t} threads, run {i}");
    }
}

#[test]
#[ignore]
fn par_map_speedup() {
    let src = root().join("bench/par_map.mz");
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let time = |cmd: &mut Command, t: &str| {
        let s = Instant::now();
        let out = run(cmd, t);
        (s.elapsed().as_secs_f64(), out)
    };
    let mut lines = Vec::new();
    if has_cc() {
        let exe = tmp("bench").file("par_map");
        build(&src, &exe);
        let (t1, o1) = time(&mut Command::new(&exe), "1");
        let (tn, on) = time(&mut Command::new(&exe), &cores.to_string());
        assert_eq!(o1, on);
        lines.push(format!("native: 1 thread {t1:.3} s, {cores} threads {tn:.3} s, speed-up {:.2}x", t1 / tn));
        if cores >= 2 {
            assert!(t1 / tn > 1.3, "no speed-up: {}", lines.last().unwrap());
        }
    }
    let (t1, o1) = time(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("run").arg(&src), "1");
    let (tn, on) = time(Command::new(env!("CARGO_BIN_EXE_mizan")).arg("run").arg(&src), &cores.to_string());
    assert_eq!(o1, on);
    lines.push(format!("interpreter: 1 thread {t1:.3} s, {cores} threads {tn:.3} s, speed-up {:.2}x", t1 / tn));
    eprintln!("{}", lines.join("\n"));
}

#[test]
#[ignore]
fn spawned_tasks_speedup() {
    if !has_cc() {
        return;
    }
    let src = root().join("bench/tasks.mz");
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let mut lines = Vec::new();
    let backends: &[&str] = if has_llvm() { &["c", "llvm"] } else { &["c"] };
    for be in backends {
        let exe = tmp("bench").file(&format!("tasks-{be}"));
        build_with(&src, &exe, &["--backend", be]);
        let time = |sched: &str, t: &str| {
            let s = Instant::now();
            let (code, out, err) = run_sched(&exe, sched, t);
            assert_eq!(code, 0, "{err}");
            (s.elapsed().as_secs_f64(), out)
        };
        let (td, od) = time("deterministic", "1");
        let (t1, o1) = time("parallel", "1");
        let (tn, on) = time("parallel", &cores.to_string());
        assert!(od == o1 && o1 == on);
        lines.push(format!("{be}: deterministic {td:.3} s, parallel 1 thread {t1:.3} s, {cores} threads {tn:.3} s, speed-up {:.2}x", t1 / tn));
    }
    eprintln!("{}", lines.join("\n"));
}
