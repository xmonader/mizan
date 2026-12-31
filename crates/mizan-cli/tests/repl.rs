//! `mizan repl` driven through a pipe: definitions, contracts, type errors and panics that
//! leave the session usable, `let` bindings carried across inputs, and `:type`.
use std::io::Write;
use std::process::{Command, Stdio};

const SCRIPT: &str = r#"fn pos(x: Int) -> Int
  requires x > 0
= x * 2
pos(21)
pos("a")
let y = pos(5)
y + 1
pos(0)
y
:type [1, 2]
fn twice(n: Int) -> Int {
  n + n
}
twice(4)
:reset
twice(4)
:quit
"#;

#[test]
fn scripted_session() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mizan"))
        .arg("repl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(SCRIPT.as_bytes()).unwrap();
    let o = child.wait_with_output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(o.status.success(), "{out}");
    let lines: Vec<&str> = out.lines().collect();
    let after = |from: usize, what: &str, ok: &dyn Fn(&str) -> bool| -> usize {
        from + lines[from..].iter().position(|l| ok(l)).unwrap_or_else(|| panic!("{what} missing after line {from} in:\n{out}"))
    };
    let has = |n: &'static str| move |l: &str| l.contains(n);
    let a = after(0, "pos(21)", &has("= 42 : Int"));
    let b = after(a, "type error", &has("M0300"));
    let c = after(b, "y + 1", &has("= 11 : Int"));
    let d = after(c, "contract panic", &|l: &str| {
        let l = l.to_lowercase();
        l.contains("panic") || l.contains("requires") || l.contains("precondition") || l.contains("x > 0")
    });
    let e = after(d, "y", &has("= 10 : Int"));
    let f = after(e, ":type", &has("[1, 2] : "));
    let g = after(f, "twice(4)", &has("= 8 : Int"));
    let h = after(g, ":reset", &has("session reset"));
    assert!(!lines[h..].iter().any(|l| l.contains("= 8 : Int")), "twice survived :reset:\n{out}");
    assert!(lines[h..].iter().any(|l| l.contains("error")), "no error after :reset:\n{out}");
}

/// A closure made in one input runs in later ones, with the variables it had when it was made.
#[test]
fn closures_outlive_their_input() {
    let script = "let x = 5\nlet add = fn(a: Int) => { let b = a * 10\n  b + x }\nlet x = 1000\nadd(1)\nlet more = [1, 2, 3].map(add)\n1 / 0\nmore\nlet twice = fn(a: Int) => add(add(a))\nadd(2)\ntwice(1)\n:quit\n";
    let mut child = Command::new(env!("CARGO_BIN_EXE_mizan"))
        .arg("repl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
    let o = child.wait_with_output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{out}\n{}", String::from_utf8_lossy(&o.stderr));
    let values: Vec<&str> = out.lines().filter(|l| l.trim_start().starts_with("= ")).map(str::trim).collect();
    assert_eq!(values, ["= 15 : Int", "= [15, 25, 35] : List[Int]", "= 25 : Int", "= 155 : Int"], "{out}");
}
