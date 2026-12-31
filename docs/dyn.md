# `dyn Trait`: trait objects

`dyn Trait` is the type of a value of *some* type that implements `Trait`, chosen at run time. Calls
of the trait's methods on it are dispatched dynamically. Everything else about generics stays
static (monomorphized); `dyn` is the explicit opt-in to dynamic dispatch.

```mizan fragment
trait Shape {
  fn area(self) -> Float64
  fn name(self) -> String = "shape"
}

fn total(shapes: List[dyn Shape]) -> Float64 = shapes.map(fn(s) => s.area()).fold(0.0, fn(a, b) => a + b)

let shapes: List[dyn Shape] = [Circle(r: 1.0), Square(side: 2.0)]
let one = Circle(r: 0.5) as dyn Shape
```

## Coercion

A value of a concrete type `T` becomes `dyn Trait` only where `dyn Trait` is the expected type: a
function argument, a `let` with a type annotation, a list element (when the list's type is known), a
record field or variant field, a function result (also `return`), an assignment, and the branches of an
`if` or `match` whose type is known. `T` must implement `Trait` (M0701) and must not hold a capability
(M0724: a `dyn` type does not show what authority its value carries, and purity is decided from types).
In a generic function that depends on the call, which is then where the error is.

There is no other implicit conversion. In particular containers are not converted element by element:
a `List[Circle]` is not a `List[dyn Shape]` (M0300, with a note). The explicit form `e as dyn Trait`
coerces where no type is expected (`let xs = [c as dyn Shape, s]`, `xs.map(fn(x) => x as dyn Shape)`).
`as` is contextual and only accepted before `dyn`.

A `dyn Trait` value satisfies the bound `T: Trait`, so generic code can be instantiated with it
(`fn all[T: Shape](xs: List[T])` accepts a `List[dyn Shape]`); method calls in that instance dispatch
dynamically. `T.method` as a function value works too.

## Object safety

A trait can be used as `dyn` only if a value of an unknown type can call each of its methods. Checked
where `dyn Trait` is written:

| Code | Rule |
| --- | --- |
| M0720 | no method has type parameters (`fn pick[T](self, x: T) -> T`) |
| M0721 | `Self` appears only as the receiver: not in another parameter, not in the result, not nested (`List[Self]`) |
| M0722 | every method takes `self` (no static functions such as `fn empty() -> Self`) |
| M0723 | every associated type is given: `dyn Source[Item = Int]` |

The type arguments of a trait are written as in a bound: `dyn Convert[Celsius]`.

Default methods are fine: they run with `self` the value inside the `dyn`, and an impl's override is
the one dispatched to. The receiver may be `inout self`: the call changes the value inside the `dyn`
variable in place, after giving it a box of its own if a copy shares it. Other parameters may be
`inout`. An unknown trait is M0102. `dyn` values have neither `Eq` nor `Ord`: `==`, `<`, `sort` and
`Map` keys reject them, and everything that holds one, such as `List[dyn Shape]` (M0305).
`impl ... for dyn Trait` is not allowed (M0704).

## Semantics

A `dyn` value is an owned value like any other: copying it is a logical copy (the box is shared and
never written, since methods take `self` by value), it can be stored in lists, maps, records, enums and
`Option`, and it can hold another `dyn` value. Displaying it shows the value inside (`"${s}"` prints
`Circle(r: 1.0)`). There is no downcasting and no pattern matching on the type inside.

## Backends

- **Interpreter:** `Value::Dyn` holds the concrete type and the value; calls look up that type's impl.
- **C backend and wasm32-wasi:** a `T_DYN` heap object (reference count, vtable pointer, value). A
  vtable holds the type name and one function pointer per trait method, in declaration order; a call
  goes through a per-method thunk with the trait method's C signature that unboxes the receiver.
- **LLVM backend:** the same `T_DYN` object from the shared runtime; vtables are IR constants with the
  runtime's layout, whose entries are IR functions taking boxed arguments. Supported at `-O0` to `-O3`.
- **Verifier:** `dyn` values are not supported in `@total`/`@proved` code (M0910).

Tests: `tests/conformance/170`-`174` (run by the interpreter and compared on the C, wasm and LLVM
backends) and the negative tests `175_dyn_object_safety.mz`, `176_dyn_coercion_errors.mz`.
