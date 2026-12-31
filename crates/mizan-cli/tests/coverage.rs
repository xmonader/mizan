//! `mizan test --coverage`: lines and branches, tasks, the reports, and that only the program's
//! own sources are measured.
use std::path::{Path, PathBuf};
use std::process::Command;

fn folder(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("coverage-{test}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn mizan(dir: &Path, args: &[&str]) -> (bool, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(args).current_dir(dir).output().expect("run mizan");
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

const PROGRAM: &str = r#"enum Size {
  Small
  Big
  Huge
}

fn size(n: Int) -> Size {
  if n < 10 {
    Small
  } else if n < 100 {
    Big
  } else {
    Huge
  }
}

fn name(s: Size) -> String = match s {
  Small => "small"
  Big => "big"
  Huge => "huge"
}

fn bump(inout n: Int) {
  if n > 5 { n += 1 }
}

fn unused() -> Int {
  let a = 1
  a + 1
}

fn work(i: Int) -> Int {
  var total = 0
  for j in 0..<3 {
    total += i + j
  }
  total
}

fn mix(c: String) -> String {
  c + "."
}

test "tasks" {
  scope(deadline: 5.seconds) { s =>
    let a = s.spawn(fn() => work(1))
    let b = s.spawn(fn() => work(2))
    let x = a.join()
    let y = b.join()
    assert x + y == 15
    let parts = s.par_map(["a", "b", "c", "d"], mix)
    assert parts.len() == 4
  }
}

test "sizes <b>" {
  assert name(size(1)) == "small"
  assert name(size(50)) == "big"
  var n = 1
  bump(inout n)
}
"#;

#[test]
fn counts_lines_and_branches_of_tasks_and_workers() {
    let dir = folder("file");
    std::fs::write(dir.join("p.mz"), PROGRAM).unwrap();
    let (ok, out) = mizan(&dir, &["test", "p.mz", "--coverage", "--coverage-out", "cov"]);
    assert!(ok, "{out}");
    let lcov = std::fs::read_to_string(dir.join("cov/lcov.info")).unwrap();
    let has = |l: &str| assert!(lcov.lines().any(|x| x == l), "no `{l}` in:\n{lcov}");
    has("SF:p.mz");
    // Two tasks run the loop body three times each; four `par_map` items call `mix`.
    has("DA:35,6");
    has("DA:41,4");
    // `unused` never runs, nor does the `Huge` arm or the `then` branch of `bump`.
    has("DA:28,0");
    has("DA:29,0");
    has("DA:20,0");
    has("BRDA:20,2,2,0");
    has("BRDA:24,3,0,0");
    has("BRDA:24,3,1,1");
    assert!(!lcov.contains("DA:44,"), "tests are not measured:\n{lcov}");
    assert!(out.contains("p.mz") && out.contains("28-29") && out.contains("24 (branch)") && out.contains("total"), "{out}");
    let page = std::fs::read_to_string(dir.join("cov/file0.html")).unwrap();
    assert!(page.contains("class=\"miss\"") && page.contains("class=\"part\"") && page.contains("-&gt; Size"), "{page}");
    assert!(dir.join("cov/index.html").is_file());
}

#[test]
fn a_project_measures_its_own_sources_only() {
    let dir = folder("project");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("mizan.toml"), "[package]\nname = \"c\"\nversion = \"0.1.0\"\nauthors = [\"a\"]\nlicense = \"MIT\"\n").unwrap();
    let source = "module main\n\nimport std.path.{Path}\n\nfn ext(p: String) -> Option[String] = Path.from(p).extension()\n\npub fn main(sys: System) -> Unit {\n  sys.out.print_line(\"hi\")\n}\n\ntest \"ext\" {\n  assert ext(\"a.b\") == Some(\"b\")\n}\n";
    std::fs::write(dir.join("src/main.mz"), source).unwrap();
    let (ok, out) = mizan(&dir, &["test", ".", "--coverage"]);
    assert!(ok, "{out}");
    let lcov = std::fs::read_to_string(dir.join(".mizan-cache/coverage/lcov.info")).unwrap().replace('\\', "/");
    assert_eq!(lcov.matches("SF:").count(), 1, "{lcov}");
    assert!(lcov.contains("SF:./src/main.mz") || lcov.contains("SF:src/main.mz"), "{lcov}");
    assert!(lcov.contains("DA:5,1") && lcov.contains("DA:8,0"), "{lcov}");
}

#[test]
fn counts_the_ways_of_loops_and_or_and_the_question_mark() {
    let dir = folder("ways");
    let source = r#"fn both(a: Bool, b: Bool) -> Bool = a and b

fn either(a: Bool, b: Bool) -> Bool = a or b

fn read(s: String) -> Result[Int, String] {
  let n = Int.parse(s)?
  Ok(n)
}

fn down(start: Int) -> Int {
  var n = start
  while n > 0 {
    n -= 1
  }
  assert n == 0 or n < 0
  n
}

test "ways" {
  assert not both(false, b: true)
  assert either(false, b: true)
  assert either(true, b: false)
  assert read("1").is_ok()
  assert down(2) == 0
}
"#;
    std::fs::write(dir.join("w.mz"), source).unwrap();
    let (ok, out) = mizan(&dir, &["test", "w.mz", "--coverage", "--coverage-out", "cov"]);
    assert!(ok, "{out}");
    let lcov = std::fs::read_to_string(dir.join("cov/lcov.info")).unwrap();
    let ways = |line: u32| {
        let hits: Vec<&str> = lcov.lines().filter(|l| l.starts_with(&format!("BRDA:{line},"))).map(|l| l.rsplit(',').next().unwrap()).collect();
        hits.join(" ")
    };
    // The right side looked at, or not.
    assert_eq!(ways(1), "0 1", "{lcov}");
    assert_eq!(ways(3), "1 1", "{lcov}");
    // `?`: a value, or an early return.
    assert_eq!(ways(6), "1 0", "{lcov}");
    // The loop: its condition true twice and false once.
    assert_eq!(ways(12), "2 1", "{lcov}");
    // An `assert` is a contract.
    assert_eq!(ways(15), "", "{lcov}");
}

/// A chain of iterators runs as a loop (docs/iteration.md), of which the report shows nothing: the lines
/// and branches are those of the functions in it.
#[test]
fn a_chain_of_iterators_counts_as_written() {
    let dir = folder("chain");
    let source = r#"import std.iter.{Iter}

fn pick(xs: List[Int]) -> List[Int] = xs.iter()
  .filter(fn(x) => x > 1)
  .map(fn(x) => if x > 50 {
    7
  } else {
    x
  })
  .to_list()

fn never(xs: List[Int]) -> Int = xs.iter()
  .filter(fn(x) => x > 100)
  .map(fn(x) =>
    x * 2)
  .fold(0, f: fn(a, b) => a + b)

test "chains" {
  assert pick([1, 2, 3]) == [2, 3]
  assert never([1]) == 0
}
"#;
    std::fs::write(dir.join("c.mz"), source).unwrap();
    let (ok, out) = mizan(&dir, &["test", "c.mz", "--coverage", "--coverage-out", "cov"]);
    assert!(ok, "{out}");
    let lcov = std::fs::read_to_string(dir.join("cov/lcov.info")).unwrap();
    let of = |kind: &str| lcov.lines().filter_map(|l| l.strip_prefix(kind)).collect::<Vec<_>>().join(" ");
    assert_eq!(of("DA:"), "3,1 4,3 5,2 6,0 8,2 12,1 13,1 15,0 16,0", "{lcov}");
    assert_eq!(of("BRDA:").split(' ').count(), 2, "{lcov}");
}
