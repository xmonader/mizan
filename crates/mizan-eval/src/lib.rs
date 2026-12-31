//! Mizan reference interpreter.
//!
//! Execution is deterministic and sequential: tasks spawned in a scope run to completion when
//! spawned, and actor messages are processed in order, each handler running to completion.
//! That is one legal schedule of the concurrency model, not real parallelism.
// Map keys are plain data at run time; the RefCell inside actor/scope values never takes
// part in key ordering, so `Key` is safe to use in a BTreeMap.
#![allow(clippy::mutable_key_type)]

pub mod code;
pub mod coverage;
mod callback;
mod cmem;
mod ffi;
pub mod interp;
mod iowait;
mod signals;
pub mod net;
mod pow;
mod proc;
pub mod profile;
pub mod sched;
mod text;
pub mod value;

pub use interp::{Interp, LawOutcome, LawReport, Panic, TestReport};

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

/// A `Write` sink that can be read back, for tests and embedding.
#[derive(Clone, Default)]
pub struct SharedBuf(pub Rc<RefCell<Vec<u8>>>);

impl Write for SharedBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl SharedBuf {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
    }
}

/// Check and run a program's `main`, capturing output. Returns (stdout, error text if any).
pub fn run_source(src: &str, args: &[&str]) -> (String, Option<String>) {
    let mut sm = mizan_syntax::SourceMap::default();
    let (mods, info, diags) = mizan_check::analyze(&mut sm, "test.mz", src);
    if !diags.is_empty() {
        let r: Vec<String> = diags.iter().map(|d| d.render(&sm)).collect();
        return (String::new(), Some(r.join("")));
    }
    let mods = mizan_check::erase_ghost(&mods);
    let buf = SharedBuf::default();
    let mut it = Interp::new(&mods, &info, &sm, Box::new(buf.clone()), args.iter().map(|s| s.to_string()).collect());
    let r = it.run_main();
    let e = match r {
        Ok(None) => None,
        Ok(Some(e)) => Some(format!("main returned Err({e})")),
        Err(p) => Some(p.render(&sm)),
    };
    (buf.text(), e)
}

#[cfg(test)]
mod tests {
    use super::run_source;

    fn out(src: &str) -> String {
        let (o, e) = run_source(src, &[]);
        assert!(e.is_none(), "{}", e.unwrap());
        o
    }

    fn panics(src: &str) -> String {
        let (_, e) = run_source(src, &[]);
        e.expect("expected a panic")
    }

    #[test]
    fn value_semantics() {
        let o = out(r#"
record P { x: Int }
fn main(sys: System) -> Unit {
  var a = [1, 2]
  var b = a
  b.push(3)
  var p = P(x: 1)
  var q = p
  q.x = 9
  sys.out.print_line("${a} ${b} ${p.x} ${q.x}")
}
"#);
        assert_eq!(o, "[1, 2] [1, 2, 3] 1 9\n");
    }

    #[test]
    fn contracts_blame_and_show_values() {
        let e = panics(r#"
fn clamp(x: Int, lo: Int, hi: Int) -> Int
  requires lo <= hi
{ x }
fn main() -> Unit { let _ = clamp(1, lo: 5, hi: 3) }
"#);
        assert!(e.contains("precondition failed: `lo <= hi`"), "{e}");
        assert!(e.contains("where lo = 5, hi = 3"), "{e}");
        assert!(e.contains("test.mz:5:"), "{e}");
    }

    #[test]
    fn overflow_and_bounds() {
        assert!(panics("fn main() -> Unit { let x = 9223372036854775807\n let _ = x + 1 }\n").contains("integer overflow"));
        assert!(panics("fn main() -> Unit { let xs = [1]\n let _ = xs[3] }\n").contains("out of bounds"));
        assert_eq!(out("fn main(sys: System) -> Unit { sys.out.print_line(\"${9223372036854775807 +% 1}\") }\n"), "-9223372036854775808\n");
    }

    #[test]
    fn actors_and_scopes() {
        let o = out(r#"
actor Counter {
  var n: Int = 0
  invariant n >= 0
  on add(k: Int) { n += k }
  on get() -> Int { n }
}
fn main(sys: System) -> Unit {
  let total = scope(deadline: 5.seconds) { s =>
    let c = s.start(Counter())
    c.send(add(k: 2))
    c.send(add(k: 3))
    let t = s.spawn(fn() => 40)
    t.join() + c.ask(get()).or(0)
  }
  sys.out.print_line("${total}")
}
"#);
        assert_eq!(o, "45\n");
    }
}
