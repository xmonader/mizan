use mizan_check::analyze;
use mizan_syntax::SourceMap;

fn codes(src: &str) -> Vec<&'static str> {
    let mut sm = SourceMap::default();
    let (_, _, d) = analyze(&mut sm, "t.mz", src);
    d.iter().map(|d| d.code).collect()
}

fn ok(src: &str) {
    let mut sm = SourceMap::default();
    let (_, _, d) = analyze(&mut sm, "t.mz", src);
    let r: Vec<String> = d.iter().map(|d| d.render(&sm)).collect();
    assert!(d.is_empty(), "{}", r.join("\n"));
}

#[test]
fn well_typed_program() {
    ok(r#"
record Point { x: Float64, y: Float64 }
enum Shape {
  Circle(center: Point, radius: Float64)
  Rect(corner: Point, w: Float64, h: Float64)
}
type Percent = Int range 0..=100
trait Show { fn show(self) -> String }
impl Show for Point { fn show(self) -> String = "(${self.x}, ${self.y})" }
fn area(s: Shape) -> Float64 {
  match s {
    Circle(radius: r, ..) => Float64.pi * r * r
    Rect(w: w, h: h, ..) => w * h
  }
}
fn first_show[T: Show](xs: List[T]) -> String = xs.map(fn(x) => x.show()).join(", ")
fn main(sys: System) -> Result[Unit, IoError] {
  let p: Percent = 42
  let q = Percent.check(7 * 3)
  let xs = [3, 1, 2] |> sort() |> map(fn(x) => x * 2)
  var m: Map[String, Int] = Map.empty()
  m["a"] = m.get("a").or(0) + 1
  sys.out.print_line("${p} ${q.is_ok()} ${xs} ${first_show([Point(x: 1.0, y: 2.0)])}")
}
"#);
}

#[test]
fn diagnostics_have_stable_codes() {
    assert_eq!(codes("type P = Int range 0..=100\nfn f() -> P = 101\n"), vec!["M0301"]);
    assert_eq!(codes("type P = Int range 0..=100\nfn f(x: Int) -> P = x\n"), vec!["M0302"]);
    assert_eq!(codes("type M = distinct Float64\nfn f(x: Float64) -> M = x\n"), vec!["M0303"]);
    assert_eq!(codes("fn f(x: Int, y: Float64) -> Float64 = x + y\n"), vec!["M0304"]);
    assert_eq!(codes("fn c(x: Int, lo: Int) -> Int = x\nfn f() -> Int = c(1, 2)\n"), vec!["M0201"]);
    assert_eq!(codes("fn f() -> Int {\n let x = 1\n x = 2\n x\n}\n"), vec!["M0205"]);
    assert_eq!(codes("fn f() -> Int {\n var x: Int\n x + 1\n}\n"), vec!["M0204"]);
    assert_eq!(codes("enum E { A\n B }\nfn f(e: E) -> Int = match e { A => 1 }\n"), vec!["M0401"]);
    assert_eq!(codes("fn f(b: Bool) -> Int = match b { _ => 1\n true => 2 }\n"), vec!["M0402"]);
    assert_eq!(codes("fn g(o: Out) -> Bool = true\nfn f(o: Out, x: Int) -> Int\n  requires g(o)\n{ x }\n"), vec!["M0501"]);
    assert_eq!(codes("pub fn f() { }\n"), vec!["M0106"]);
    assert_eq!(codes("fn f() -> Int = scope() { s => 1 }\n"), vec!["M0602"]);
    assert_eq!(codes("fn f() -> Int = undefined_name\n"), vec!["M0101"]);
    assert_eq!(codes("fn f(x: Int) -> Option[Int] { let y = Int.parse(\"1\")?\n Some(y) }\n"), vec!["M0209"]);
}

#[test]
fn actors_cannot_ask_from_handlers() {
    let src = r#"
actor A { var n: Int = 0
  on get() -> Int { n } }
actor B { var n: Int = 0
  on poke(a: A) -> Int { a.ask(get()).or(0) } }
"#;
    assert_eq!(codes(src), vec!["M0601"]);
}

#[test]
fn closures_capture_by_value() {
    assert_eq!(codes("fn f() -> Int {\n var n = 0\n let g = fn() { n += 1 }\n n\n}\n"), vec!["M0207"]);
}

#[test]
fn generics_bounds_checked() {
    let src = "trait Show { fn show(self) -> String }\nfn s[T: Show](x: T) -> String = x.show()\nfn f() -> String = s(1)\n";
    assert_eq!(codes(src), vec!["M0701"]);
}
