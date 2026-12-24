# Tutorial: a command-line tool

This tutorial builds `seek`, a small `grep`: it prints the lines of some files that match a regular
expression, or with `--count` how many matched. On the way it shows how a Mizan program is split into
pure code and code that is handed capabilities, how errors flow with `Result` and `?`, how to test file
and output code with fakes, and how to build a native executable. It takes about twenty minutes.

You need a `mizan` binary on `PATH` ([Get started](../../README.md#build)). Every Mizan block on this page is
checked by `mizan test --doc docs/guide/`.

## 1. A project

```sh
mizan new seek
cd seek
mizan run .
```

`mizan new` writes `mizan.toml` (name, version, dependencies) and `src/main.mz`, whose `main` prints a
greeting. For this tutorial one file is enough; put everything below in `src/main.mz`, or in a file
`seek.mz` and run it with `mizan run seek.mz`.

## 2. Arguments and errors

`sys.args.all()` gives the program's arguments as a `List[String]`. We parse them into an `Options`
record ourselves, which keeps the parser a pure function that is easy to test. Everything that can go
wrong is a variant of one error enum:

```mizan,test
record Options {
  pattern: String
  count_only: Bool
  invert: Bool
  files: List[String]
}

enum SeekError {
  Usage(message: String)
  BadPattern(message: String)
  Read(path: String, cause: IoError)
  Write(cause: IoError)
  NoMatch
}

fn parse_args(args: List[String]) -> Result[Options, SeekError] {
  var count_only = false
  var invert = false
  var rest: List[String] = []
  for a in args {
    if a == "--count" {
      count_only = true
    } else if a == "--invert" or a == "-v" {
      invert = true
    } else if a.starts_with("-") {
      return Err(Usage(message: "unknown flag ${a}"))
    } else {
      rest.push(a)
    }
  }
  if rest.len() < 2 { return Err(Usage(message: "give a pattern and at least one file")) }
  Ok(Options(pattern: rest[0], count_only: count_only, invert: invert, files: rest.skip(1)))
}

test "flags and files" {
  let o = parse_args(["--count", "fn", "a.mz", "b.mz"])
  assert o.map(fn(o) => o.files) == Ok(["a.mz", "b.mz"])
}

test "unknown flag" {
  assert parse_args(["--colour", "x", "f"]).is_err()
}
```

Run the tests with `mizan test seek.mz`. `parse_args` gets no capability, so the checker knows it cannot
read files or print: it is pure. `Ok(...)` and `Err(...)` are the two variants of `Result`; a test
compares them with `==`.

`sys.args` also has `flag(name)` (the value after `--name`) and `positional()`; they suit
`--top 3`-style options, but a flag without a value, like `--count`, needs the loop above.

## 3. Searching

The search itself takes a compiled regular expression and a text, and returns the matching lines with
their numbers. It is pure too:

```mizan,test
import std.regex.{Regex}

record Hit {
  line: Int
  text: String
}

fn search(re: Regex, text: String, invert: Bool) -> List[Hit] {
  var hits: List[Hit] = []
  for (i, l) in text.lines().enumerate() {
    if re.is_match(l) != invert { hits.push(Hit(line: i + 1, text: l)) }
  }
  hits
}

test "search" {
  let lines = match Regex.compile("o+") {
    Ok(re) => search(re, text: "foo\nbar\nboo", invert: false).map(fn(h) => h.line)
    Err(_) => []
  }
  assert lines == [1, 3]
}
```

`std.regex` matches in time linear in the text (no backtracking), so a hostile pattern cannot hang the
tool. There is no `unwrap()` in Mizan: a test that needs the `Ok` side says what happens otherwise, as the
`match` does here.

## 4. Files and output, with fakes

`run` does the work: it reads each file and prints hits. It is not pure, but instead of reaching for a
global it takes exactly the capabilities it needs: `FsRead` (read-only files) and `Out` (standard output).
That makes it testable with in-memory fakes of the same types, and shows in its signature that it never
writes files or opens sockets. Here is the whole program:

```mizan,test
import std.fs.{FsRead, Path}
import std.regex.{Regex}

record Options {
  pattern: String
  count_only: Bool
  invert: Bool
  files: List[String]
}

enum SeekError {
  Usage(message: String)
  BadPattern(message: String)
  Read(path: String, cause: IoError)
  Write(cause: IoError)
  NoMatch
}

fn parse_args(args: List[String]) -> Result[Options, SeekError] {
  var count_only = false
  var invert = false
  var rest: List[String] = []
  for a in args {
    if a == "--count" {
      count_only = true
    } else if a == "--invert" or a == "-v" {
      invert = true
    } else if a.starts_with("-") {
      return Err(Usage(message: "unknown flag ${a}"))
    } else {
      rest.push(a)
    }
  }
  if rest.len() < 2 { return Err(Usage(message: "give a pattern and at least one file")) }
  Ok(Options(pattern: rest[0], count_only: count_only, invert: invert, files: rest.skip(1)))
}

record Hit {
  line: Int
  text: String
}

fn search(re: Regex, text: String, invert: Bool) -> List[Hit] {
  var hits: List[Hit] = []
  for (i, l) in text.lines().enumerate() {
    if re.is_match(l) != invert { hits.push(Hit(line: i + 1, text: l)) }
  }
  hits
}

fn run(fs: FsRead, out: Out, args: List[String]) -> Result[Int, SeekError] {
  let opts = parse_args(args)?
  let re = Regex.compile(opts.pattern).map_err(fn(e) => BadPattern(message: e.message))?
  var total = 0
  for f in opts.files {
    let text = fs.read_text(Path.from(f)).map_err(fn(e) => Read(path: f, cause: e))?
    let hits = search(re, text: text, invert: opts.invert)
    total += hits.len()
    if opts.count_only {
      out.print_line("${f}: ${hits.len()}").map_err(fn(e) => Write(cause: e))?
    } else {
      for h in hits {
        out.print_line("${f}:${h.line}: ${h.text}").map_err(fn(e) => Write(cause: e))?
      }
    }
  }
  Ok(total)
}

fn main(sys: System) -> Result[Unit, SeekError] {
  let found = run(sys.fs.read_only(), out: sys.out, args: sys.args.all())?
  if found == 0 { return Err(NoMatch) }
  Ok(())
}

test "prints matching lines" {
  var fs = Fs.fake()
  let _ = fs.write_text(Path.from("notes.txt"), "buy milk\ncall Ada\nmilk again\n")
  let out = Out.fake()
  let n = run(fs.read_only(), out: out, args: ["milk", "notes.txt"])
  assert n == Ok(2)
  let got = out.captured()
  assert got == "notes.txt:1: buy milk\nnotes.txt:3: milk again\n"
}

test "counts per file" {
  var fs = Fs.fake()
  let _ = fs.write_text(Path.from("a"), "x\ny\nx\n")
  let out = Out.fake()
  let n = run(fs.read_only(), out: out, args: ["--count", "--invert", "x", "a"])
  assert n == Ok(1)
  let got = out.captured()
  assert got == "a: 1\n"
}

test "a missing file is an error" {
  let out = Out.fake()
  let r = run(Fs.fake().read_only(), out: out, args: ["x", "nope.txt"])
  assert r.is_err()
}
```

An `assert` is a contract, and contracts may not use capabilities, so the captured text goes into a
`let` before it is compared. Each `?` returns the error to the caller when there is one. `map_err` turns a library's error (`IoError`,
`RegexError`) into our own enum on the way, so `run` has one error type and `main` sees every failure.

## 5. Running it

```sh
$ mizan run seek.mz fn seek.mz
seek.mz:19: fn parse_args(args: List[String]) -> Result[Options, SeekError] {
...
$ mizan run seek.mz --count Hit seek.mz
seek.mz: 4
$ mizan run seek.mz zzz seek.mz; echo $?
error: main returned Err(NoMatch)
1
```

When `main` returns `Err`, the program prints the error value on stderr and exits with status 1, as with
any diagnostic or panic.

## 6. Checking, building, shipping

```sh
mizan fmt seek.mz                    # canonical formatting
mizan test seek.mz --coverage        # tests, with line and branch coverage
mizan build seek.mz -o seek          # a native executable through C (or --backend llvm)
./seek --count fn seek.mz
mizan build seek.mz --target wasm32-wasi -o seek.wasm
wasmtime --dir=. seek.wasm fn seek.mz
```

The native executable has no dependencies beyond the C library. `--profile` on `mizan build` or
`mizan run` shows where time goes ([tooling](../tooling.md#profiling)), and `mizan debug seek.mz fn seek.mz`
steps through it.

## What is missing for tools like this

Mizan is young, and a few things a CLI author expects are not there yet:

- **Standard error.** Programs have only `sys.out`; there is no `sys.err` yet, so diagnostics either go to
  stdout or come from returning `Err` from `main` (printed in its debug form).
- **Exit codes.** `sys.process.exit(code)` works in `mizan run` only; native builds exit with 0, or 1 when
  `main` returns `Err` or panics.
- **An argument parser.** `sys.args` has `flag`, `positional` and `all`; flags without values, short
  options and generated `--help` are up to you, as in step 2.
- **Reading standard input** and streaming large files line by line: `read_text` loads a whole file.
