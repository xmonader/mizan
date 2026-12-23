//! `s.par_map` (docs/parallel.md): the same results on every run, for every thread count, in
//! both backends; and a measurable speed-up on a CPU-bound workload (ignored by default, run with
//! `cargo test -p mizan-cli --release --test parallel -- --ignored --nocapture`).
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

fn main(sys: System) -> Result[Unit, IoError] {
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

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mizan-parallel-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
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
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("build").arg(src).arg("--release").arg("-o").arg(out).output().unwrap();
    assert!(o.status.success(), "build failed: {}", String::from_utf8_lossy(&o.stderr));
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
        let exe = tmp("bench").join("par_map");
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
