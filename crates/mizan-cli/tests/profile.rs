//! `mizan profile`: the hot function comes first, calls are counted, recursion and tasks are not
//! counted twice, waiting is not counted, and a panic still gives a report.
use std::path::{Path, PathBuf};
use std::process::Command;

fn folder(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("profile-{test}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const PROGRAM: &str = r#"fn hot(n: Int) -> Int {
  var s = 0
  for i in 0..<n {
    s += i % 7
  }
  s
}

fn cold(n: Int) -> Int {
  var s = 0
  for i in 0..<n {
    s += i % 7
  }
  s
}

fn fib(n: Int) -> Int = if n < 2 { n } else { fib(n - 1) + fib(n - 2) }

fn tag(s: String) -> String = s + "!"

pub fn main(sys: System) -> Unit {
  let total = scope(deadline: 100.seconds) { s =>
    let a = s.spawn(fn() => hot(200000) + cold(10000))
    let b = s.spawn(fn() => fib(12))
    let parts = s.par_map(["a", "b", "c"], tag)
    let x = a.join()
    x + b.join() + parts.len()
  }
  sys.clock.sleep(400.millis)
  sys.out.print_line("${total}")
}
"#;

/// The row of the table for `name`: self ms, total ms, calls.
fn row(table: &str, name: &str) -> (f64, f64, u64) {
    let line = table.lines().find(|l| l.contains(&format!("  {name} ("))).unwrap_or_else(|| panic!("no {name} in:\n{table}"));
    let f: Vec<&str> = line.split_whitespace().collect();
    (f[0].parse().unwrap(), f[2].parse().unwrap(), f[4].parse().unwrap())
}

#[test]
fn finds_the_hot_function() {
    let dir = folder("hot");
    std::fs::write(dir.join("p.mz"), PROGRAM).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(["profile", "-o", "out", "p.mz"]).current_dir(&dir).output().expect("run mizan");
    let (stdout, table) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{table}");
    assert_eq!(stdout.lines().count(), 1, "the report is not on stdout: {stdout}");
    let first = table.lines().skip_while(|l| !l.ends_with("function")).nth(1).unwrap();
    assert!(first.contains("  hot (p.mz:1)"), "{table}");
    let (hot, cold, fib) = (row(&table, "hot"), row(&table, "cold"), row(&table, "fib"));
    // Twenty times the iterations; a loaded machine blurs the factor, not the order.
    assert!(hot.0 > cold.0 * 4.0, "{table}");
    assert_eq!((hot.2, cold.2, fib.2, row(&table, "tag").2), (1, 1, 465, 3), "{table}");
    // Recursion does not count its own time again and again.
    assert!(fib.1 <= fib.0 * 1.5 + 0.2, "{table}");
    let main = row(&table, "main");
    assert!(main.1 >= hot.1 && main.0 < 200.0, "the sleep is nobody's time:\n{table}");
    let folded = std::fs::read_to_string(dir.join("out/profile.folded")).unwrap();
    assert!(folded.lines().any(|l| l.starts_with("main (p.mz:21);closure (p.mz:23);hot (p.mz:1) ")), "{folded}");
    assert!(folded.lines().all(|l| l.rsplit_once(' ').is_some_and(|(_, n)| n.parse::<u64>().is_ok())), "{folded}");
}

#[test]
fn reports_after_a_panic() {
    let dir = folder("panic");
    std::fs::write(dir.join("p.mz"), "fn boom(n: Int) -> Int = 1 / n\n\npub fn main(sys: System) -> Unit {\n  sys.out.print_line(\"${boom(0)}\")\n}\n").unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(["profile", "p.mz"]).current_dir(&dir).output().expect("run mizan");
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && err.contains("division by zero") && err.contains("boom (p.mz:1)"), "{err}");
    assert!(dir.join(".mizan-cache/profile/profile.folded").is_file());
}
