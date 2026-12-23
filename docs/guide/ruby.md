# Mizan for Ruby programmers

Ruby code is built from small objects and blocks; Mizan code is built from small values and lambdas.
Much of the feel carries over: `map`, `select` (here `filter`), `inject` (here `fold`) and friends on
collections, string interpolation, no semicolons, a REPL. What changes is that Mizan is statically typed,
values are immutable unless declared `var`, classes cannot be reopened at run time, and a method can only
do I/O if it is handed the capability to do it.

Every Mizan program on this page is checked and run by `mizan test --doc docs/guide/`.

## Hello, world

```ruby
puts "hello, world"
```

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  sys.out.print_line("hello, world")
}
```

```output
hello, world
```

There is no global `puts`, `File` or `ENV`. `main` gets `sys`, and passes on only what each function needs
(`sys.out`, `sys.fs.read_only()`, `sys.env`, `sys.net.only("api.example.com")`). A function that does not
receive one cannot do that effect, which the checker uses to keep contracts and `par_map` pure.

## Blocks and Enumerable

```ruby
nums = (1..10).to_a
evens = nums.select(&:even?).map { |n| n * n }
total = nums.inject(0) { |acc, n| acc + n }
words = %w[apple avocado banana]
groups = words.group_by { |w| w[0] }
```

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  let nums = (1..=10).to_list()
  let evens = nums.filter(fn(n) => n % 2 == 0).map(fn(n) => n * n)
  let total = nums.fold(0, fn(acc, n) => acc + n)
  var groups: Map[String, List[String]] = Map.empty()
  for w in ["apple", "avocado", "banana"] {
    let k = w.slice(0, 1)
    groups[k] = groups.get(k).or([]).concat([w])
  }
  sys.out.print_line("${evens} ${total} ${groups}")?
  sys.out.print_line("${nums.chunks(4)} ${nums.any(fn(n) => n > 9)} ${nums.take(3).reverse()}")
}
```

```output
[4, 16, 36, 64, 100] 55 {"a": ["apple", "avocado"], "b": ["banana"]}
[[1, 2, 3, 4], [5, 6, 7, 8], [9, 10]] true [3, 2, 1]
```

A block is a lambda: `fn(n) => expr`, or `fn(n) { statements }` for several lines. A method that yields
takes a function parameter instead:

```ruby
def with_retry(tries)
  tries.times { |i| r = yield(i + 1); return r if r }
  nil
end
```

```mizan
fn with_retry(tries: Int, f: fn(Int) -> Result[String, String]) -> Result[String, String] {
  var last = Err("never tried")
  for i in 1..=tries {
    last = f(i)
    if last.is_ok() {
      return last
    }
  }
  last
}

fn main(sys: System) -> Result[Unit, IoError] {
  let r = with_retry(3, f: fn(i) => if i < 3 { Err("attempt ${i} failed") } else { Ok("worked on ${i}") })
  sys.out.print_line("${r}")
}
```

```output
Ok("worked on 3")
```

Arguments after the first are named at the call (`f:`), a little like Ruby keyword arguments, but there are
no defaults and no trailing-block syntax for your own functions.

## Classes, modules and mixins

```ruby
module Describable
  def describe = "I am #{name}"
end

class Robot
  include Describable
  attr_reader :id
  def initialize(id) = @id = id
  def name = "robot #{id}"
end
```

```mizan
trait Describable {
  fn name(self) -> String
  fn describe(self) -> String = "I am " + self.name()
}

record Robot {
  id: Int
}

impl Describable for Robot {
  fn name(self) -> String = "robot ${self.id}"
}

impl Robot {
  fn upgraded(self) -> Robot = self with { id: self.id + 100 }
}

trait Shout {
  fn shout(self) -> String
}

impl Shout for String {
  fn shout(self) -> String = self.to_upper() + "!"
}

fn main(sys: System) -> Result[Unit, IoError] {
  let r = Robot(id: 7)
  sys.out.print_line("${r.describe()} ${r.upgraded()} ${"hi".shout()}")
}
```

```output
I am robot 7 Robot(id: 107) HI!
```

- A `record` replaces a class with `attr_reader`s; construction is `Robot(id: 7)`, and there is no
  `initialize` (write a function such as `Robot.new_default()` in an `impl` when you need one).
- A `trait` with default methods is a mixin. Adding methods to `String` is done with a trait of your own
  and an `impl`, not by reopening the class. A standard trait cannot be implemented for a standard type
  (an orphan, [M0707](../reference/errors.md#m0707)), so two libraries cannot both redefine the same method.
- Records are values: `r.upgraded()` returns a new robot and `r` is unchanged. There is no `@id = ...` on
  a shared object.
- No inheritance, `method_missing`, `respond_to?`, `send` or `define_method`. Macros generate code at
  compile time when you need repetition ([macros](../reference/macros.md)).

## Symbols, nil and case

```ruby
status = :active
label = case status
        when :active then "ok"
        when :banned then "blocked"
        end
user = users.find { |u| u.name == "lin" }
puts user&.age || 0
```

```mizan
enum Status {
  Active
  Banned
  Suspended(days: Int)
}

record User {
  name: String
  age: Int
}

fn label(s: Status) -> String = match s {
  Active => "ok"
  Banned => "blocked"
  Suspended(days: d) if d > 30 => "long break"
  Suspended(days: d) => "back in ${d} days"
}

fn main(sys: System) -> Result[Unit, IoError] {
  let users = [User(name: "ada", age: 36)]
  let age = users.find(fn(u) => u.name == "lin").map(fn(u) => u.age).or(0)
  sys.out.print_line("${label(Active)} ${label(Suspended(days: 3))} ${age}")
}
```

```output
ok back in 3 days 0
```

Symbols used as tags become an `enum`, and `match` must handle every variant (error
[M0401](../reference/errors.md#m0401) names the missing ones), so adding a variant shows you every `case`
to update. There is no `nil`: a value that may be missing is an `Option`, and `&.` / `||` become `map` and
`or`.

## Exceptions

```ruby
def parse_age(s)
  n = Integer(s)
  raise ArgumentError, "negative" if n < 0
  n
rescue ArgumentError => e
  warn e.message
  nil
end
```

```mizan
fn parse_age(s: String) -> Result[Int, String] {
  let n = Int.parse(s)?
  if n < 0 {
    return Err("negative: ${n}")
  }
  Ok(n)
}

fn main(sys: System) -> Result[Unit, IoError] {
  sys.out.print_line("${parse_age("42")} ${parse_age("-1")} ${parse_age("old")}")
}
```

```output
Ok(42) Err("negative: -1") Err("invalid integer: \"old\"")
```

Errors a caller should handle are `Result` values; `?` passes an `Err` up, which is the visible version of
letting an exception propagate. Bugs panic, and panics are not rescued. `ensure` blocks become resource
types whose `drop` runs when the owner's scope ends ([memory model](../reference/memory.md#resources)).

## Hashes and strings

```ruby
prices = { "tea" => 3, "milk" => 2 }
prices["bread"] = 4
prices.sort_by { |_, v| -v }.first(2).each { |k, v| puts "#{k}: #{v}" }
"  Hello World ".strip.downcase.split
```

```mizan
fn main(sys: System) -> Result[Unit, IoError] {
  var prices = Map.from([("tea", 3), ("milk", 2)])
  prices["bread"] = 4
  for (k, v) in prices.entries().sort_by(fn(e) => -e.1).take(2) {
    sys.out.print_line("${k}: ${v}")?
  }
  sys.out.print_line("${"  Hello World ".trim().to_lower().split(" ")}")
}
```

```output
bread: 4
tea: 3
["hello", "world"]
```

Strings are immutable values; methods return new strings. A `Map` is ordered by key, not by insertion as a
Ruby `Hash` is.

## Tests

```ruby
RSpec.describe "slug" do
  it "joins words" do
    expect(slug("Hello World")).to eq("hello-world")
  end
end
```

```mizan,test
fn slug(s: String) -> String = s.trim().to_lower().split(" ").filter(fn(w) => not w.is_empty()).join("-")

test "slug joins words" {
  assert slug("Hello World") == "hello-world"
}

test "slug rows" for (input, want) in [("a", "a"), ("  A  b ", "a-b"), ("", "")] {
  assert slug(input) == want
}
```

`mizan test` runs `test` blocks; a failing `assert` prints the values involved. Table tests,
snapshot tests (`snapshot "name" { value }`, like approval tests), filters, JUnit output and coverage
(SimpleCov's job) are built in ([tooling](../tooling.md)). Instead of mocks, pass a fake capability:
`Out.fake()`, `Fs.fake()`, `Clock.fake(ms)`, `Env.fake(pairs)`.

## Tools

| Ruby | Mizan |
| --- | --- |
| `ruby app.rb` | `mizan run app.mz`; `mizan build app.mz` for a native executable |
| `irb`, `pry` | `mizan repl`; `mizan debug` for breakpoints |
| RuboCop (format) | `mizan fmt` |
| Sorbet, RBS | built in: `mizan check` |
| RSpec, Minitest, SimpleCov | `mizan test`, `--coverage` |
| Bundler, `Gemfile.lock` | `mizan pkg`, `mizan.toml`, `mizan.lock` ([packages](../packages.md)) |
| YARD, RDoc | `mizan doc` |
| ruby-prof, stackprof | `mizan run --profile` (flat table, folded stacks for flame graphs) |

## What Mizan does not have (yet)

- **Rails and the gem ecosystem.** There is no ORM, template engine, asset pipeline or background job
  library. The standard library has a small HTTP/1.1 server and client (`std.http`), JSON, regex, time and
  files ([stdlib](../stdlib.md)); a web framework is being written.
- **Metaprogramming at run time.** No reopening classes, `method_missing`, `instance_variable_get`,
  `eval` or `define_method`. Traits and compile-time macros cover the common uses, explicitly.
- **Duck typing.** A function states the trait it needs; passing something without an `impl` is a compile
  error.
- **Mutable shared objects.** Two variables never point at the same changing object. Shared state across
  tasks lives in an actor.
- **Default and splat arguments**, `Comparable` via `<=>` (traits with laws instead), and blocks passed to
  your own methods without naming the parameter.
- **Big integers by default.** `Int` is 64-bit and overflow panics; `std.bigint` is explicit.
