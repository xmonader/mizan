# How the interpreter runs a program

`mizan run`, `mizan test`, `mizan repl` and macros use the interpreter, `crates/mizan-eval`. It is
the reference for what a program means: the compiled backends are tested against it.

## The form it runs

A function is lowered from its syntax tree to a smaller tree the first time it is called, once for
each set of type arguments (`lower.rs`; the form is in `code.rs`). The walk over that tree in
`interp.rs` is the only implementation; nothing runs the syntax tree itself.

Lowering settles what does not change while the program runs:

- A variable is a slot in the frame of its call. All frames are on one stack of values, and the
  arguments of a call are evaluated right into the frame of the callee.
- A call holds the function it calls. Methods are found, and type parameters replaced, when the
  caller is lowered; only a method of a `dyn` value is looked up at run time.
- A lambda holds the slots it takes from around it. Its value keeps those and nothing else.
- What the checker noted about a node (a refinement to check, a coercion to `dyn`, a resource that
  drops, an operand that is an `Int`) is in the node, and so are the coverage points. A node
  without such a note costs nothing.

## Shortcuts

- Expressions that only read variables and compute, such as `i < xs.len() and xs[i] != 0`, are
  marked when they are lowered and computed on borrowed values (`quick.rs`). That code cannot
  change anything, so for whatever is rare or would panic it gives up, and the expression is
  evaluated from the start in the general way.
- Assignments to a variable, a field or a list element, `push` and `pop`, and calls that lend whole
  variables do not build a place first, unless a record's invariant or a refinement has to be
  checked afterwards.
- A variant with one field and a tuple are one allocation, and the text of a literal and a variant
  without fields are made once.

## Why this design

The interpreter used to walk the syntax tree with the variables in a list of names. In a profile
(`perf`) of `bench/interp/calls.mz`, which only calls small functions, about 10% of the time was
hashing, to look up the checker's notes on each node, and about 13% was `malloc` and `free`, for
names and frames. Most of the rest was in the walk itself (`eval_kind`, `eval`, `call_decl`), which
asked for those notes, built the frames and searched variables by name. No single part was large
enough that removing it alone would have made calls five times faster.

Only the lowered tree was built and measured. The speeds of the others are estimates.

| | Speed against the old walk | Cost to keep |
| --- | --- | --- |
| Tables beside the syntax tree: notes and slots by node number | estimate: 3 times | smallest change, but a generic function has one node for all its types, so types and methods are still found at each call |
| **A lowered tree** | measured, before the shortcuts: 5 times fewer instructions for calls, 1.8 to 4.8 times for the other running programs in `bench/interp` | one more pass; a new construct needs a case in `lower.rs` and one in `interp.rs` |
| Closures, one for each node | estimate: as the lowered tree | the same pass; harder to read, and no way to look inside a node for shortcuts |
| Bytecode with registers | estimate: up to twice the lowered tree | a compiler with jumps, and drops, panics and `inout` places written out as instructions |

The lowered tree makes calls as fast as Python's, which was the goal, and it still follows the
structure of the source, so drops, panics and `inout` places need no code of their own.

## Rules for changes

- Slots are counted, not looked up: whatever pushes on the stack while an expression runs must take
  the same slots in `lower.rs`. A build with debug assertions checks each call's frame.
- A `Ref` points into the program it belongs to. A value that holds one, such as a function value,
  also holds the program (`Func::program`), and code that belongs to no function (a line of the
  REPL, a test, a law) is given to the program with `Program::hold` before it runs.
- Shortcuts in `interp.rs` must give what the general case gives, panics and their places included.
- Measure with `python3 bench/interp/run.py OLD NEW`, which also compares the output.
