# Traits

A trait names what a type can do; an `impl` says how one type does it. Generic code asks for
traits in bounds (`T: Show`), and every use is compiled for the types it is used with. `dyn Trait`
([dyn.md](dyn.md)) is the form for types that are known only at run time.

## Type parameters

A trait can have type parameters. The type then implements the trait once for each argument:

```mizan
trait Convert[T] {
  fn convert(self) -> T
}

record Celsius {
  degrees: Float64
}

record Kelvin {
  degrees: Float64
}

record Fahrenheit {
  degrees: Float64
}

impl Convert[Celsius] for Fahrenheit {
  fn convert(self) -> Celsius = Celsius(degrees: (self.degrees - 32.0) / 1.8)
}

impl Convert[Kelvin] for Fahrenheit {
  fn convert(self) -> Kelvin = Kelvin(degrees: (self.degrees - 32.0) / 1.8 + 273.15)
}

fn all[T: Convert[U], U](xs: List[T]) -> List[U] = xs.map(fn(x) => x.convert())

fn main(sys: System) -> Unit {
  let f = Fahrenheit(degrees: 212.0)
  let c: Celsius = f.convert()
  let ks: List[Kelvin] = all([f])
  sys.out.print_line("${c} ${ks}")
}
```

**Parameter or associated type?** A type parameter is chosen by whoever uses the trait, so one type
can have many impls. An associated type (`type Item`) is chosen by the impl, so a type has one. If
"the `Item` of this type" makes sense, it is an associated type.

**Which impl is meant** follows from the types: of the arguments, of the expected result, or of a
bound. When only one impl fits, it is that one, and it fixes what is not known yet. When several
are left, the use is an error (`M0109`) that lists them; a type annotation decides.

Parameters can have bounds (`trait Scale[T: Zero]`), which each impl must meet. They can be used in
default methods, contracts and laws. Methods can have type parameters of their own. A trait's
parameters may be anything but a resource type (`M0486`): generic code copies such values.

## Coherence

A use never depends on which modules happen to be loaded, or on the order of the impls:

- **No overlap.** For one outer type (`Box` in `Box[Int]`), no two impls of a trait may fit the same
  arguments (`M0706`). `impl[T] Convert[T] for Box[T]` and `impl Convert[Int] for Box[String]`
  overlap. There is no specialization.
- **No orphans.** An impl stands in the program that declares the trait, the type, or one of the
  types given as arguments (`M0707`): `impl Convert[Celsius] for Int` is fine next to `Celsius`.
- **No loose parameters.** Each parameter of the impl occurs in the trait's arguments or in the type
  (`M0711`); otherwise no use could say what it is.

The parameters of a method have the names that the trait gives them (`M0701`), because calls may
name arguments and do not know which impl they reach. A method with one argument is free.

## Associated types

A trait declares `type Item`, each impl says `type Item = Int`. Signatures use `Self.Item`, generic
code uses `T.Item`, and a bound can fix it: `T: Source[Item = Int]`. A bound can also name it, for
use in the rest of the declaration: `impl[I: Source[Item = A], A: Show] Show for Page[I]`. After
`dyn`, every associated type is written out: `dyn Source[Item = Int]`. What a trait takes and what
it fixes can be mixed, arguments first: `T: Store[Key, Value = Int]`.

## Functions of a type

A trait function without `self` is called on the type. The arguments of a generic type are written
after its name, or inferred where the result says them:

```mizan
trait Decode {
  fn decode(text: String) -> Result[Self, String]
}

impl Decode for Int {
  fn decode(text: String) -> Result[Self, String] = Int.parse(text)
}

impl[T: Decode] Decode for List[T] {
  fn decode(text: String) -> Result[Self, String] {
    var out: List[T] = []
    for part in text.split(",") {
      out.push(T.decode(part)?)
    }
    Ok(out)
  }
}

fn main(sys: System) -> Result[Unit, String] {
  let a = List[Int].decode("1,2")?
  let b: List[Int] = List.decode("3,4")?
  sys.out.print_line("${a} ${b}")
  Ok(())
}
```

`List.decode("3,4")` where nothing says which list is M0109. The same holds for inherent functions
and variants (`Tree[Int].Empty`). In `NAME[I].f`, the bracket holds a type argument if `NAME` is a
type, and an index if it is a constant.

## `From` and `?`

`From` is an ordinary trait of the prelude: `trait From[T] { fn from(value: T) -> Self }`. When `?`
finds an error of another type than the function returns, it uses `impl From[Theirs] for Ours`.
Bounds and generic impls work too: `fn load[E: From[IoError]]() -> Result[Int, E]`.

## Refused

The type of the variable does not decide, so nothing says which of the two impls is meant:

```mizan fragment
let x = f.convert()   // M0109: it has `Convert[Celsius]` and `Convert[Kelvin]`
```

Both impls could give the `Int` of a `Box[Int]`:

```mizan fragment
impl[T] Convert[T] for Box[T] { ... }
impl[T] Convert[Int] for Box[T] { ... }   // M0706
```

Neither the trait nor any of the types is the program's own:

```mizan fragment
impl From[Int] for String { ... }   // M0707
```

## Compared with other languages

- **Rust** has the same split of parameters and associated types, and the same idea of coherence.
  Mizan picks impls by the outer type and the arguments only, which gives a shorter rule at the
  price of a few impls that Rust accepts (`impl Show for List[Int]` next to `List[String]`). There
  are no blanket impls (`impl[T: Show] Convert[String] for T`), lifetimes or `where` clauses.
- **Haskell** calls this multi-parameter type classes, and needs extensions for it. Associated
  types take the place of functional dependencies. There are no orphan or overlapping instances to
  switch on, and laws are part of the trait and are tested or proved.
- **Go** has generic interfaces, `Converter[T]`, but a type has one method of a name, so it cannot
  convert to two types. Interfaces are satisfied by accident of names; an `impl` is written down.

## Backends and the prover

Every use is compiled for its types in the interpreter, C, LLVM and wasm; a call on `dyn` goes
through a table per type and arguments. The prover treats `Convert[Celsius]` and `Convert[Kelvin]` as
two traits: contracts are proved for each impl, `@proved(laws)` proves the laws with the argument in
place of the parameter. Impls that are generic themselves are not supported there (`M0910`).
