# Language reference

This reference states the rules of Mizan as the v0.8 toolchain implements them. Each rule that the
checker enforces names the diagnostic code it reports, and [Diagnostic codes](errors.md) lists every
code with a link back to its rule. Where the implementation differs from the design, the
[design document](../DESIGN.md) and the README's "Deviations" section say so; this reference follows
the implementation.

Every `mizan` example on these pages is a whole program that `mizan test --doc docs/reference/` checks
and, when it has `main`, runs, comparing the output shown below it.

| Chapter | What it covers |
| --- | --- |
| [Lexical structure](lexical.md) | comments, significant newlines, tokens, numbers, strings, operators |
| [Types](types.md) | built-in types, numbers, records and enums, generics, inference, refinement and distinct types, `dyn`, resources |
| [Expressions](expressions.md) | names, operators, calls and named arguments, methods, indexing, `if`, `match`, lambdas, pipelines, `?`, `with`, quantifiers |
| [Statements](statements.md) | `let` and `var`, assignment, `assert`, expression statements, loops |
| [Items](items.md) | functions, constants, records, enums, aliases, traits and impls, actors, tests, benches and snapshots, macros, foreign functions, `main` |
| [Modules and packages](modules.md) | modules, imports, visibility, projects, packages, capability manifests |
| [Contracts](contracts.md) | `requires`, `ensures`, invariants, loop invariants and measures, purity, laws, static verification, ghost code |
| [Concurrency](concurrency.md) | scopes and tasks, `par_map`, channels, `select`, actors |
| [Macros](macros.md) | using, declaring, quoting and repetition |
| [Memory model](memory.md) | values and copy on write, `inout`, closures, capabilities, resources |
| [Diagnostic codes](errors.md) | every error and warning code |

The standard library has its own reference, generated from doc comments with `mizan doc --std`
(on the website under Std).
