import MizanCore

/-!
# `mizan-core-ref`: the reference checker and evaluator as a program

Reads Mizan Core programs, one S-expression per line on standard input, and prints one
line per program:

* `reject`: `checkProgram` found no type;
* `ok <type> value <v>`, `ok <type> trap`, `ok <type> fuel`: the checker's type and how
  `eval` ended (`fuel`: the step budget ran out); `stuck` cannot occur for an accepted
  program (`checked_eval_not_stuck`);
* `error <message>`: the line is not a well-formed term.

The checker and evaluator are the definitions proved correct in `MizanCore/Check.lean` and
`MizanCore/Exec.lean`. The S-expression reader and printer in this file are not verified.
Usage: `mizan-core-ref [fuel]` (default 20000000 steps).

Syntax (`T` a type, `e` a term, `n` an integer, `i` a natural number):

```
T ::= int | bool | unit | (range n n) | (arrow T T) | (record T*) | (variant T*)
e ::= (var i) | (lit n) | true | false | unit | trap
    | (arith op n n e e)        op ::= add | sub | mul | div | rem
    | (cmp op e e)              op ::= lt | le | gt | ge | eq | ne
    | (ite e e e) | (let e e) | (seq e e) | (fn T T e e e) | (app e e)
    | (record e*) | (proj i e) | (upd i e e) | (inj i e T*) | (case e e*)
    | (narrow n n e) | (trynarrow n n e) | (ens e e)
    | (mvar i) | (massign i e) | (declvar e e) | (while e e)
```
-/

namespace MizanCore.Ref

inductive Sexp where
  | atom (s : String)
  | list (xs : List Sexp)
  deriving Inhabited

partial def parseSexps (cs : List Char) (acc : List Sexp) : Except String (List Sexp × List Char) :=
  match cs with
  | [] => .ok (acc.reverse, [])
  | c :: rest =>
    if c == ' ' || c == '\t' || c == '\n' || c == '\r' then parseSexps rest acc
    else if c == ')' then .ok (acc.reverse, rest)
    else if c == '(' then do
      let (xs, rest') ← parseSexps rest []
      parseSexps rest' (.list xs :: acc)
    else
      let tok := cs.takeWhile fun d => !(d == ' ' || d == '\t' || d == '\n' || d == '\r' || d == '(' || d == ')')
      parseSexps (cs.drop tok.length) (.atom (String.ofList tok) :: acc)

def parseLine (s : String) : Except String Sexp := do
  let (xs, rest) ← parseSexps s.toList []
  if !rest.isEmpty then throw "unbalanced `)`"
  match xs with
  | [x] => pure x
  | _ => throw "expected exactly one term"

def int (s : Sexp) : Except String Int :=
  match s with
  | .atom a => match a.toInt? with
    | some n => pure n
    | none => throw s!"expected an integer, found `{a}`"
  | _ => throw "expected an integer"

def nat (s : Sexp) : Except String Nat :=
  match s with
  | .atom a => match a.toNat? with
    | some n => pure n
    | none => throw s!"expected a natural number, found `{a}`"
  | _ => throw "expected a natural number"

partial def ty (s : Sexp) : Except String Ty :=
  match s with
  | .atom "int" => pure .int
  | .atom "bool" => pure .bool
  | .atom "unit" => pure .unit
  | .list [.atom "range", lo, hi] => return .range (← int lo) (← int hi)
  | .list [.atom "arrow", a, b] => return .arrow (← ty a) (← ty b)
  | .list (.atom "record" :: ts) => return .record (← ts.mapM ty)
  | .list (.atom "variant" :: ts) => return .variant (← ts.mapM ty)
  | _ => throw "malformed type"

def arithOp : String → Except String ArithOp
  | "add" => pure .add | "sub" => pure .sub | "mul" => pure .mul
  | "div" => pure .div | "rem" => pure .rem
  | o => throw s!"unknown arithmetic operator `{o}`"

def cmpOp : String → Except String CmpOp
  | "lt" => pure .lt | "le" => pure .le | "gt" => pure .gt
  | "ge" => pure .ge | "eq" => pure .eq | "ne" => pure .ne
  | o => throw s!"unknown comparison `{o}`"

partial def tm (s : Sexp) : Except String Tm :=
  match s with
  | .atom "true" => pure (.bool true)
  | .atom "false" => pure (.bool false)
  | .atom "unit" => pure .unit
  | .atom "trap" => pure .trap
  | .list [.atom "var", i] => return .var (← nat i)
  | .list [.atom "lit", n] => return .lit (← int n)
  | .list [.atom "arith", .atom o, lo, hi, a, b] =>
      return .arith (← arithOp o) (← int lo) (← int hi) (← tm a) (← tm b)
  | .list [.atom "cmp", .atom o, a, b] => return .cmp (← cmpOp o) (← tm a) (← tm b)
  | .list [.atom "ite", c, a, b] => return .ite (← tm c) (← tm a) (← tm b)
  | .list [.atom "let", a, b] => return .letIn (← tm a) (← tm b)
  | .list [.atom "seq", a, b] => return .seq (← tm a) (← tm b)
  | .list [.atom "fn", d, c, p, q, b] => return .fn (← ty d) (← ty c) (← tm p) (← tm q) (← tm b)
  | .list [.atom "app", f, a] => return .app (← tm f) (← tm a)
  | .list (.atom "record" :: es) => return .record (← es.mapM tm)
  | .list [.atom "proj", i, e] => return .proj (← nat i) (← tm e)
  | .list [.atom "upd", i, a, b] => return .upd (← nat i) (← tm a) (← tm b)
  | .list (.atom "inj" :: i :: e :: ts) => return .inj (← ts.mapM ty) (← nat i) (← tm e)
  | .list (.atom "case" :: e :: arms) => return .case (← tm e) (← arms.mapM tm)
  | .list [.atom "narrow", lo, hi, e] => return .narrow (← int lo) (← int hi) (← tm e)
  | .list [.atom "trynarrow", lo, hi, e] => return .tryNarrow (← int lo) (← int hi) (← tm e)
  | .list [.atom "ens", p, e] => return .ens (← tm p) (← tm e)
  | .list [.atom "mvar", k] => return .mvar (← nat k)
  | .list [.atom "massign", k, e] => return .massign (← nat k) (← tm e)
  | .list [.atom "declvar", a, b] => return .declVar (← tm a) (← tm b)
  | .list [.atom "while", c, b] => return .while_ (← tm c) (← tm b)
  | .list (.atom h :: _) => throw s!"malformed term `({h} ...)`"
  | _ => throw "malformed term"

partial def showTy : Ty → String
  | .range lo hi => if lo = i64Min ∧ hi = i64Max then "int" else s!"(range {lo} {hi})"
  | .bool => "bool"
  | .unit => "unit"
  | .arrow a b => s!"(arrow {showTy a} {showTy b})"
  | .record ts => "(record" ++ String.join (ts.map fun t => " " ++ showTy t) ++ ")"
  | .variant ts => "(variant" ++ String.join (ts.map fun t => " " ++ showTy t) ++ ")"

/-- Values in the observable form the differential test compares. -/
partial def showVal : Tm → String
  | .lit n => toString n
  | .bool b => if b then "true" else "false"
  | .unit => "unit"
  | .fn .. => "fn"
  | .record es => "(record" ++ String.join (es.map fun e => " " ++ showVal e) ++ ")"
  | .inj _ i v => s!"(inj {i} {showVal v})"
  | _ => "?"

def runLine (fuel : Nat) (line : String) : String :=
  match parseLine line >>= tm with
  | .error e => s!"error {e}"
  | .ok e =>
    match checkProgram e with
    | none => "reject"
    | some T =>
      let r := match eval fuel [] e with
        | .value _ v => s!"value {showVal v}"
        | .trap _ => "trap"
        | .stuck _ _ => "stuck"
        | .outOfFuel => "fuel"
      s!"ok {showTy T} {r}"

end MizanCore.Ref

open MizanCore.Ref in
partial def loop (fuel : Nat) (stdin stdout : IO.FS.Stream) : IO Unit := do
  let line ← stdin.getLine
  if line.isEmpty then return
  let l := line.trimRight
  if !l.isEmpty then
    stdout.putStrLn (runLine fuel l)
    stdout.flush
  loop fuel stdin stdout

def main (args : List String) : IO UInt32 := do
  let fuel := (args.head? >>= String.toNat?).getD 20000000
  loop fuel (← IO.getStdin) (← IO.getStdout)
  return 0
