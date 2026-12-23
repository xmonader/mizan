# Diagnostic codes

Every diagnostic has a stable code, a `file:line:col` location, a message and a source snippet. This page
lists every code, what it means, and the section of the reference that states the rule. `mizan check
--format json` prints the same diagnostics as JSON lines, with the code in the `code` field.

## Lexical structure

### M0001

A character that cannot start a token (`!` is written `not`). Rule: [Lexical structure: tokens](lexical.md#tokens).

### M0002

An unterminated string or `${` interpolation, or an unknown escape (`\q`). Rule: [Lexical structure: strings](lexical.md#strings).

### M0003

An integer literal that does not fit in 64 bits. Rule: [Lexical structure: numbers](lexical.md#numbers).

### M0010

A syntax error (the message says what was expected). Rule: [Lexical structure: tokens](lexical.md#tokens).

### M0011

Chained comparison (`a < b < c`); use `and`. Rule: [Expressions: operators](expressions.md#operators).

## Names and items

### M0101

Unknown name. Rule: [Expressions: names](expressions.md#names).

### M0102

Unknown type or trait. Rule: [Types: named types](types.md#named-types).

### M0103

Unknown module or import. Rule: [Modules and packages: imports](modules.md#imports).

### M0104

Duplicate definition (top-level names are unique across a project). Rule: [Items: top level items](items.md#top-level-items).

### M0105

Unknown field or method. Rule: [Expressions: field access and methods](expressions.md#field-access-and-methods).

### M0106

Public function without a return type. Rule: [Items: functions](items.md#functions).

### M0107

A type that cannot be inferred (annotate the binding). Rule: [Types: inference](types.md#inference).

### M0108

Wrong number of type arguments. Rule: [Types: generics](types.md#generics).

### M0110

Importing or calling an item that is private to another module. Rule: [Modules and packages: visibility](modules.md#visibility).

### M0111

Import cycle (the cycle is printed). Rule: [Modules and packages: imports](modules.md#imports).

### M0112

The `module` line does not match the file's path under `src/`. Rule: [Modules and packages: projects](modules.md#projects).

### M0113

Another module's item used without importing it. Rule: [Modules and packages: imports](modules.md#imports).

### M0114

Bad project: `mizan.toml` missing or invalid, no `src/main.mz`. Rule: [Modules and packages: projects](modules.md#projects).

### M0115

Dependency not found, wrong name, or not a direct dependency. Rule: [Modules and packages: packages](modules.md#packages).

### M0116

Git clone or checkout failed. Rule: [Modules and packages: packages](modules.md#packages).

### M0117

Dependency cycle. Rule: [Modules and packages: packages](modules.md#packages).

### M0118

One package name from two sources. Rule: [Modules and packages: packages](modules.md#packages).

### M0119

`mizan.lock` missing, malformed or out of date. Rule: [Modules and packages: packages](modules.md#packages).

### M0120

Package content does not match its locked hash. Rule: [Modules and packages: packages](modules.md#packages).

### M0121

Capability accepted by a public API but not declared in `uses`. Rule: [Modules and packages: capability manifests](modules.md#capability-manifests).

### M0122

A dependency uses a capability the depending package does not allow for it. Rule: [Modules and packages: capability manifests](modules.md#capability-manifests).

### M0123

Module or imported name clashes with a package, or a vendored copy is missing. Rule: [Modules and packages: packages](modules.md#packages).

### M0124

The version bump does not match the public API change. Rule: [Modules and packages: packages](modules.md#packages).

### M0125

`@trusted` module in a package that is not `trusted = true`. Rule: [Items: foreign functions](items.md#foreign-functions).

### M0126

`foreign` block or raw C type outside a trusted module. Rule: [Items: foreign functions](items.md#foreign-functions).

### M0127

Raw C type in the signature of a `pub` function. Rule: [Items: foreign functions](items.md#foreign-functions).

### M0128

Calling a foreign function without a `Foreign` parameter. Rule: [Items: foreign functions](items.md#foreign-functions).

### M0129

A foreign signature the C bridge cannot call. Rule: [Items: foreign functions](items.md#foreign-functions).

### M0130

A constant that refers to itself. Rule: [Items: constants](items.md#constants).

### M0131

A constant initializer that loops, spawns or returns. Rule: [Items: constants](items.md#constants).

### M0150

A registry cannot be reached or answered with an error. Rule: [Modules and packages: packages](modules.md#packages).

### M0151

No published version satisfies the requirements. Rule: [Modules and packages: packages](modules.md#packages).

### M0152

A downloaded archive does not match its signed checksum. Rule: [Modules and packages: packages](modules.md#packages).

### M0153

A registry index entry's signature does not verify. Rule: [Modules and packages: packages](modules.md#packages).

### M0154

A package's owner key differs from the key pinned in `mizan.lock`. Rule: [Modules and packages: packages](modules.md#packages).

### M0155

A publish record is not in the registry's transparency log. Rule: [Modules and packages: packages](modules.md#packages).

### M0156

The registry's log is not an extension of the locked root. Rule: [Modules and packages: packages](modules.md#packages).

### M0157

A downloaded archive is malformed or disagrees with its signed record. Rule: [Modules and packages: packages](modules.md#packages).

### M0158

`mizan pkg publish`, `yank` or `transfer` refused. Rule: [Modules and packages: packages](modules.md#packages).

## Calls, bindings and control flow

### M0201

Positional argument after the first. Rule: [Expressions: calls and named arguments](expressions.md#calls-and-named-arguments).

### M0202

Missing, unknown or duplicate argument or field. Rule: [Expressions: calls and named arguments](expressions.md#calls-and-named-arguments).

### M0203

Calling something that is not a function. Rule: [Expressions: calls and named arguments](expressions.md#calls-and-named-arguments).

### M0204

Use before initialization. Rule: [Statements: let and var](statements.md#let-and-var).

### M0205

Assignment to, or mutation of, an immutable binding. Rule: [Statements: let and var](statements.md#let-and-var).

### M0207

Assignment to a variable captured by a closure. Rule: [Expressions: lambdas](expressions.md#lambdas).

### M0208

`inout` misuse or aliasing. Rule: [Memory model: inout parameters](memory.md#inout-parameters).

### M0209

`?` misuse, or an error type that does not match. Rule: [Expressions: the question mark operator](expressions.md#the-question-mark-operator).

### M0210

`break`, `continue` or `return` out of place. Rule: [Statements: loops](statements.md#loops).

## Types

### M0300

Type mismatch. Rule: [Types: built in types](types.md#built-in-types).

### M0301

An integer literal outside a `range` type. Rule: [Types: refinement types](types.md#refinement-types).

### M0302

Implicit narrowing to a refinement (use `T.check(x)`). Rule: [Types: refinement types](types.md#refinement-types).

### M0303

A `distinct` type mixed with another type. Rule: [Types: distinct types](types.md#distinct-types).

### M0304

Implicit numeric conversion (`Int` and `Float64`, or between integer types). Rule: [Types: numbers](types.md#numbers).

### M0305

An operator, index or iteration not defined for the type. Rule: [Expressions: operators](expressions.md#operators).

### M0401

Non-exhaustive `match`, or a refutable `let` pattern. Rule: [Expressions: match](expressions.md#match).

### M0402

Unreachable `match` arm. Rule: [Expressions: match](expressions.md#match).

### M0470

`par_map` function that is not plain data. Rule: [Concurrency: parallel map](concurrency.md#parallel-map).

### M0480

Use of a resource after it was moved. Rule: [Memory model: resources](memory.md#resources).

### M0481

Moving out of a borrow (a parameter without `sink`, an `inout`, a `for` variable). Rule: [Memory model: resources](memory.md#resources).

### M0482

Moving a resource field out of its record, or indexing a list of resources. Rule: [Memory model: resources](memory.md#resources).

### M0483

A closure other than a spawned task captures a resource. Rule: [Memory model: resources](memory.md#resources).

### M0484

Borrowing a temporary resource that has no owner. Rule: [Memory model: resources](memory.md#resources).

### M0485

A `_` or `..` pattern that would discard a resource. Rule: [Memory model: resources](memory.md#resources).

### M0486

A type that may not hold a resource. Rule: [Memory model: resources](memory.md#resources).

### M0487

An operation that would copy a resource. Rule: [Memory model: resources](memory.md#resources).

### M0488

A `drop` block on a plain record. Rule: [Memory model: resources](memory.md#resources).

## Contracts

### M0501

An impure call (a capability) in a contract, invariant, predicate, `assert` or law. Rule: [Contracts: purity](contracts.md#purity).

## Concurrency

### M0601

`ask` inside an actor handler. Rule: [Concurrency: actors](concurrency.md#actors).

### M0602

`scope` without a deadline. Rule: [Concurrency: scopes](concurrency.md#scopes).

### M0603

A scope handle, task or actor escaping its scope. Rule: [Concurrency: scopes](concurrency.md#scopes).

### M0604

A `select` that could wait forever, or more than one `after` or `closed` arm. Rule: [Concurrency: select](concurrency.md#select).

### M0605

Channel capacity below 1. Rule: [Concurrency: channels](concurrency.md#channels).

## Traits

### M0701

Trait not implemented, or an impl that does not match its trait. Rule: [Items: traits and impls](items.md#traits-and-impls).

### M0702

Duplicate impl. Rule: [Items: traits and impls](items.md#traits-and-impls).

### M0704

Methods for a type that cannot have impls. Rule: [Items: traits and impls](items.md#traits-and-impls).

### M0706

Overlapping impls. Rule: [Items: traits and impls](items.md#traits-and-impls).

### M0707

Orphan impl (a std trait for a std type). Rule: [Items: traits and impls](items.md#traits-and-impls).

### M0708

Associated type missing in an impl. Rule: [Items: traits and impls](items.md#traits-and-impls).

### M0709

Unknown associated type. Rule: [Items: traits and impls](items.md#traits-and-impls).

### M0710

Associated type mismatch. Rule: [Items: traits and impls](items.md#traits-and-impls).

### M0711

Malformed `From` impl. Rule: [Expressions: the question mark operator](expressions.md#the-question-mark-operator).

### M0720

Trait not usable as `dyn`: a generic method. Rule: [Types: dyn trait](types.md#dyn-trait).

### M0721

Trait not usable as `dyn`: `Self` outside the receiver. Rule: [Types: dyn trait](types.md#dyn-trait).

### M0722

Trait not usable as `dyn`: a method without `self`. Rule: [Types: dyn trait](types.md#dyn-trait).

### M0723

Trait not usable as `dyn`: associated types. Rule: [Types: dyn trait](types.md#dyn-trait).

### M0724

A `dyn` value that would hold a capability. Rule: [Types: dyn trait](types.md#dyn-trait).

### M0801

Bad or missing `main`. Rule: [Items: the main function](items.md#the-main-function).

## Verification

### M0900

No SMT solver found. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0901

Possible overflow. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0902

Possible division by zero. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0903

Possible index out of bounds. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0904

A refinement may not hold. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0905

A callee's precondition may not hold. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0906

A postcondition may not hold. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0907

A record invariant may not hold. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0908

A loop invariant may not hold on entry or be preserved. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0909

A measure is not bounded or does not decrease. Rule: [Contracts: termination](contracts.md#termination).

### M0910

A construct that verified code may not use. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0911

An `assert` may fail. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0912

Undecided: the solver reached its resource limit. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0913

Solver error. Rule: [Contracts: static verification](contracts.md#static-verification).

### M0914

A trait law may not hold for an `@proved(laws)` impl. Rule: [Contracts: laws](contracts.md#laws).

### M0920

Ghost function or lemma used outside proofs. Rule: [Contracts: ghost code and lemmas](contracts.md#ghost-code-and-lemmas).

### M0921

Ghost function in a contract of unverified code. Rule: [Contracts: ghost code and lemmas](contracts.md#ghost-code-and-lemmas).

### M0930

Recursion without `decreases` in verified code. Rule: [Contracts: termination](contracts.md#termination).

### M0931

Verified `while` loop without `decreases`. Rule: [Contracts: termination](contracts.md#termination).

### M0932

A contract that depends on its own recursion group. Rule: [Contracts: termination](contracts.md#termination).

## Backends

### M1003

A construct the C backend does not compile (this actor or message). Rule: [docs/native.md](../native.md).

### M1004

A built-in the C runtime does not have (some `std` modules). Rule: [docs/native.md](../native.md).

### M1009

Something the checker left unresolved for the C backend (an internal error). Rule: [docs/native.md](../native.md).

### M1010

`@export("C")` on a function the C ABI cannot carry. Rule: [docs/ffi.md](../ffi.md).

### M1203

`CStr` or `Ptr` across a wasm import. Rule: [docs/wasm.md](../wasm.md).

### M1205

Networking in wasm32-wasi (WASI preview 1 has none). Rule: [docs/wasm.md](../wasm.md).

### M1300

Something the LLVM backend cannot compile yet. Rule: [docs/llvm.md](../llvm.md).

### M1303

A foreign function the LLVM bridge cannot build. Rule: [docs/llvm.md](../llvm.md).

### M1304

A built-in the runtime lacks, in the LLVM backend. Rule: [docs/llvm.md](../llvm.md).

### M1306

An exported function whose types are boxed in the LLVM backend. Rule: [docs/llvm.md](../llvm.md).

## Macros

### M1101

Unknown macro. Rule: [Macros: using macros](macros.md#using-macros).

### M1102

Bad macro declaration. Rule: [Macros: declaring macros](macros.md#declaring-macros).

### M1103

Impure macro: it uses a capability. Rule: [Macros: declaring macros](macros.md#declaring-macros).

### M1104

A macro use that does not fit its declaration. Rule: [Macros: using macros](macros.md#using-macros).

### M1105

The macro reported `fail(...)` or panicked. Rule: [Macros: declaring macros](macros.md#declaring-macros).

### M1106

The expansion does not parse as what the use needs. Rule: [Macros: using macros](macros.md#using-macros).

### M1107

Expansion nested more than 128 levels. Rule: [Macros: using macros](macros.md#using-macros).

### M1108

Macro syntax reached the checker unexpanded. Rule: [Macros: using macros](macros.md#using-macros).

### M1109

Internal error in the macro library. Rule: [Macros: using macros](macros.md#using-macros).

### M1110

A repetition walks lists of different lengths. Rule: [Macros: quote and repetition](macros.md#quote-and-repetition).

### M1111

A repetition has nothing to repeat. Rule: [Macros: quote and repetition](macros.md#quote-and-repetition).

### M1112

A `$( ... )+` repetition over empty lists (`+` needs at least one element). Rule: [Macros: quote and repetition](macros.md#quote-and-repetition).

## Warnings

### W0101

A `Result` dropped in statement position. Rule: [Statements: expression statements](statements.md#expression-statements).
