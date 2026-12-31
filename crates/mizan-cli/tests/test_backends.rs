//! `mizan test --backend`: the compiled tests and laws report what the interpreter reports. The
//! LLVM and wasm runs are skipped (with a note) when their tools are missing.
use std::process::{Command, Output};

const MAIN: &str = r#"module main

import shapes.{Bounded, Score, first}

test "passes" {
  assert Score(points: 1, name: "x").value() == 1
}

test "asserts" {
  assert Score(points: 1, name: "x").value() == 2
}

test "panics in a function" {
  let xs: List[Int] = []
  assert first(xs) == 0
}

test "runs tasks" {
  scope(deadline: none) { s =>
    let a = s.spawn(fn() => 2)
    let r = a.join()
    assert r == 2
  }
}

fn main(sys: System) -> Unit {
  assert false
}
"#;

const SHAPES: &str = r#"module shapes

pub trait Bounded {
  fn value(self) -> Int
  law small(a: Self) { a.value() < 90 }
  law sum(a: Self, b: Self) { a.value() + b.value() == b.value() + a.value() }
}

pub record Score {
  pub points: Int
  pub name: String
  invariant points >= 0
}

impl Bounded for Score {
  fn value(self) -> Int = self.points
}

trait Shift[T] {
  fn shift(self) -> Self
  law same(a: Self) { a.shift() == a }
  law boom(a: Self) { [true][if a.shift() == a { 5 } else { 0 }] }
}

impl Shift[Int] for Int8 {
  fn shift(self) -> Int8 = self
}

impl Shift[Int] for Score {
  fn shift(self) -> Score = self
}

pub fn first(xs: List[Int]) -> Int = xs[0]

test "in another module" {
  assert first([3]) == 3
}
"#;

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").output().is_ok_and(|o| o.status.success())
}

#[test]
fn backends_report_what_the_interpreter_reports() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("test-backends");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("mizan.toml"), "[package]\nname = \"t\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::write(dir.join("src/main.mz"), MAIN).unwrap();
    std::fs::write(dir.join("src/shapes.mz"), SHAPES).unwrap();
    let test = |args: &[&str]| -> Output { Command::new(env!("CARGO_BIN_EXE_mizan")).arg("test").args(args).arg(&dir).output().unwrap() };
    let interpreted = test(&[]);
    let report = String::from_utf8_lossy(&interpreted.stdout).into_owned();
    assert_eq!(interpreted.status.code(), Some(1), "{report}{}", String::from_utf8_lossy(&interpreted.stderr));
    assert!(report.contains("test panics in a function ... FAILED") && report.contains("6 passed, 5 failed, 0 skipped"), "{report}");

    let mut backends = vec!["c"];
    if have("clang") && have("opt") && have("llvm-link") {
        backends.push("llvm");
    } else {
        eprintln!("note: clang, opt or llvm-link is missing: not testing `--backend llvm`");
    }
    if have("clang") && have("wasmtime") {
        backends.push("wasm");
    } else {
        eprintln!("note: clang or wasmtime is missing: not testing `--backend wasm`");
    }
    for b in backends {
        let native = test(&["--backend", b]);
        let out = String::from_utf8_lossy(&native.stdout);
        assert_eq!(out, report, "{b}: {}", String::from_utf8_lossy(&native.stderr));
        assert_eq!(native.status.code(), Some(1), "{b}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
