//! Observers of the interpreter, for coverage, profiling and debugging (docs/tooling.md).
//!
//! An [`Interp`](crate::Interp) without a hook pays one `Option` test per statement and call.
//! With one, it reports every statement (and expression body) before it runs, every call and
//! return, and which way every `if`, `match`, `while` and `for` went. Tasks share their parent's
//! hook (they run one at a time); `par_map` workers run on other threads and report nothing.
use crate::value::Env;
use mizan_syntax::ast::NodeId;
use mizan_syntax::Span;
use std::cell::RefCell;
use std::rc::Rc;

/// What an observer is told. Every method has an empty default.
pub trait Hook<'a> {
    /// A statement or expression body at `span` is about to run in task `task` at call depth
    /// `depth`; `env` holds the bindings in scope, innermost last.
    fn line(&mut self, _span: Span, _env: &Env<'a>, _task: usize, _depth: usize) {}
    /// A call starts. `name` is the function (`Type.method` for methods, `<lambda>` for a
    /// closure), `def` where it is defined, `call` where it is called from.
    fn enter(&mut self, _name: &str, _def: Span, _call: Span, _task: usize) {}
    /// The innermost call of `task` returns (normally, or by a panic unwinding through it).
    fn exit(&mut self, _task: usize) {}
    /// The branch point `id` (an `if`, `match`, `while` or `for` expression) took arm `arm`:
    /// for `if`, 0 is then and 1 else; for `match`, the arm's index; for `while`, 0 is another
    /// iteration and 1 the exit; for `for`, 0 is at least one iteration and 1 none.
    fn branch(&mut self, _id: NodeId, _arm: usize) {}
}

/// A hook shared by an interpreter and its tasks.
pub type SharedHook<'a> = Rc<RefCell<dyn Hook<'a> + 'a>>;
