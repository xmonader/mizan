//! Hover, definition, references, symbols, completion, formatting and rename.
#[path = "../../mizan-cli/tests/support/tmp.rs"]
mod tmp;

mod common;
use common::*;

const CLAMP: &str = "module h

fn clamp(x: Int, lo: Int, hi: Int) -> Int
  requires lo <= hi
  ensures lo <= result and result <= hi
{
  if x < lo { lo } else if x > hi { hi } else { x }
}

type Percent = Int range 0..=100

pub fn main(sys: System) -> Unit {
  let v = clamp(5, lo: 0, hi: 3)
  let p: Percent = 50
  sys.out.print_line(\"${v} ${p}\")
}
";

#[test]
fn hover_shows_contracts_types_and_refinements() {
    let uri = "file:///nonexistent/mizan-lsp/h.mz";
    let input = init() + &open(uri, CLAMP) + &at(1, "textDocument/hover", uri, 12, 11) + &at(2, "textDocument/hover", uri, 12, 6) + &at(3, "textDocument/hover", uri, 14, 29) + &end();
    let (_, msgs) = session(&input);
    assert!(diagnostics(&msgs, uri)[0].is_empty());
    let h = result(&msgs, 1).at(&["contents", "value"]).unwrap().as_str().unwrap();
    assert!(h.contains("fn clamp(x: Int, lo: Int, hi: Int) -> Int"), "{h}");
    assert!(h.contains("requires lo <= hi") && h.contains("ensures lo <= result and result <= hi"), "{h}");
    let h = result(&msgs, 2).at(&["contents", "value"]).unwrap().as_str().unwrap();
    assert!(h.contains("let v: Int"), "{h}");
    let h = result(&msgs, 3).at(&["contents", "value"]).unwrap().as_str().unwrap();
    assert!(h.contains("let p: Percent") && h.contains("type Percent = Int range 0..=100"), "{h}");
}

const POINT: &str = "module c

record Point {
  x: Int
  y: Int
}

impl Point {
  fn norm(self) -> Int = self.x + self.y
}

enum Shape {
  Circle(r: Int)
  Square(side: Int)
}

pub fn main(sys: System) -> Unit {
  let p = Point(x: 1, y: 2)
  let q = p.
  sys.out.print_line(\"${q}\")
}
";

#[test]
fn completion_and_symbols() {
    let uri = "file:///nonexistent/mizan-lsp/c.mz";
    let fixed = POINT.replace("p.\n", "p.norm()\n");
    let input = init()
        + &open(uri, POINT)
        + &at(1, "textDocument/completion", uri, 18, 12)
        + &change(uri, &fixed)
        + &at(2, "textDocument/completion", uri, 18, 10)
        + &req(3, "textDocument/documentSymbol", Json::obj([("textDocument", doc(uri))]))
        + &end();
    let (_, msgs) = session(&input);
    let labels = |id| -> Vec<String> { result(&msgs, id).get("items").unwrap().as_arr().unwrap().iter().map(|i| i.get("label").unwrap().as_str().unwrap().to_string()).collect() };
    let dot = labels(1);
    assert_eq!(dot, vec!["x", "y", "norm"], "{dot:?}");
    let all = labels(2);
    for want in ["p", "sys", "Point", "Shape", "Circle", "main", "AskError", "while"] {
        assert!(all.iter().any(|l| l == want), "{want} missing from {all:?}");
    }
    assert!(!all.iter().any(|l| l == "q"), "q is not in scope yet");
    let syms = result(&msgs, 3).as_arr().unwrap();
    let names: Vec<&str> = syms.iter().map(|s| s.get("name").unwrap().as_str().unwrap()).collect();
    assert_eq!(names, vec!["Point", "impl Point", "Shape", "main"]);
    let point = &syms[0];
    assert_eq!(num(point, &["kind"]), 23);
    let kids: Vec<&str> = point.get("children").unwrap().as_arr().unwrap().iter().map(|s| s.get("name").unwrap().as_str().unwrap()).collect();
    assert_eq!(kids, vec!["x", "y"]);
    let shape = &syms[2];
    let circle = &shape.get("children").unwrap().as_arr().unwrap()[0];
    assert_eq!((circle.get("name").unwrap().as_str(), num(circle, &["kind"])), (Some("Circle"), 22));
    assert_eq!(num(&syms[1].get("children").unwrap().as_arr().unwrap()[0], &["kind"]), 6);
}

#[test]
fn formatting_matches_mizan_fmt() {
    let uri = "file:///nonexistent/mizan-lsp/f.mz";
    let src = "module f\nfn  add( a:Int,b : Int )->Int=a+b\n\n\n\npub fn main(sys: System) -> Unit { sys.out.print_line(\"${add(1, b: 2)}\") }\n";
    let broken = "module f\nfn add( {\n";
    let input = init() + &open(uri, src) + &req(1, "textDocument/formatting", Json::obj([("textDocument", doc(uri)), ("options", Json::obj([("tabSize", 2i64.into()), ("insertSpaces", true.into())]))])) + &change(uri, broken) + &req(2, "textDocument/formatting", Json::obj([("textDocument", doc(uri))])) + &end();
    let (_, msgs) = session(&input);
    let edits = result(&msgs, 1).as_arr().unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].get("newText").unwrap().as_str().unwrap(), mizan_syntax::fmt::format(src).unwrap());
    assert_eq!(num(&edits[0], &["range", "end", "line"]), 6);
    assert!(result(&msgs, 2).as_arr().unwrap().is_empty());
}

#[test]
fn project_definition_references_rename() {
    let (dir, mu, uu, main, _) = project("refs");
    let input = init()
        + &open(&mu, &main)
        + &at(1, "textDocument/definition", &mu, 6, 11)
        + &req(2, "textDocument/references", Json::obj([("textDocument", doc(&mu)), ("position", Json::obj([("line", 6i64.into()), ("character", 11i64.into())])), ("context", Json::obj([("includeDeclaration", true.into())]))]))
        + &req(3, "textDocument/references", Json::obj([("textDocument", doc(&mu)), ("position", Json::obj([("line", 5i64.into()), ("character", 11i64.into())])), ("context", Json::obj([("includeDeclaration", false.into())]))]))
        + &at(4, "textDocument/prepareRename", &mu, 6, 11)
        + &req(5, "textDocument/rename", Json::obj([("textDocument", doc(&mu)), ("position", Json::obj([("line", 6i64.into()), ("character", 11i64.into())])), ("newName", "plus".into())]))
        + &req(6, "textDocument/rename", Json::obj([("textDocument", doc(&mu)), ("position", Json::obj([("line", 7i64.into()), ("character", 10i64.into())])), ("newName", "say".into())]))
        + &req(7, "textDocument/rename", Json::obj([("textDocument", doc(&mu)), ("position", Json::obj([("line", 5i64.into()), ("character", 6i64.into())])), ("newName", "fn".into())]))
        + &req(8, "textDocument/rename", Json::obj([("textDocument", doc(&mu)), ("position", Json::obj([("line", 5i64.into()), ("character", 6i64.into())])), ("newName", "pt".into())]))
        + &at(9, "textDocument/definition", &mu, 6, 16)
        + &end();
    let (_, msgs) = session(&input);
    assert!(diagnostics(&msgs, &mu)[0].is_empty(), "{msgs:?}");
    assert!(diagnostics(&msgs, &uu)[0].is_empty());
    let def = result(&msgs, 1);
    assert_eq!(def.get("uri").unwrap().as_str(), Some(uu.as_str()));
    assert_eq!((num(def, &["range", "start", "line"]), num(def, &["range", "start", "character"])), (7, 7));
    // `add`: definition, import, two calls.
    assert_eq!(result(&msgs, 2).as_arr().unwrap().len(), 4);
    // `Point` without its declaration: the import and the construction.
    assert_eq!(result(&msgs, 3).as_arr().unwrap().len(), 2);
    assert_eq!(result(&msgs, 4).get("placeholder").unwrap().as_str(), Some("add"));
    let changes = result(&msgs, 5).get("changes").unwrap();
    let main_edits = changes.get(&mu).unwrap().as_arr().unwrap();
    let util_edits = changes.get(&uu).unwrap().as_arr().unwrap();
    assert_eq!((main_edits.len(), util_edits.len()), (3, 1));
    assert!(main_edits.iter().chain(util_edits).all(|e| e.get("newText").unwrap().as_str() == Some("plus")));
    assert_eq!(num(&util_edits[0], &["range", "start", "line"]), 7);
    assert_eq!(num(response(&msgs, 6), &["error", "code"]), -32803, "renaming a std method is refused");
    assert_eq!(num(response(&msgs, 7), &["error", "code"]), -32803, "a keyword is not a valid name");
    let local = result(&msgs, 8).get("changes").unwrap().get(&mu).unwrap().as_arr().unwrap();
    assert_eq!(local.len(), 3, "the binding and two uses of `p`");
    // The field `x` in `p.x` goes to the record field in the other module.
    let fdef = result(&msgs, 9);
    assert_eq!(fdef.get("uri").unwrap().as_str(), Some(uu.as_str()));
    assert_eq!(num(fdef, &["range", "start", "line"]), 3);
    let _ = std::fs::remove_dir_all(dir);
}

const SIG: &str = "fn clamp(x: Int, lo: Int, hi: Int) -> Int = if x < lo { lo } else if x > hi { hi } else { x }

record Point {
  x: Int
  y: Int
}

pub fn main(sys: System) -> Unit {
  let p = Point(x: 1, y: 2)
  let c = clamp(p.x, lo: 0, hi: 9)
  sys.out.print_line(\"${c}\")
}
";

#[test]
fn signature_help_workspace_symbols_semantic_tokens() {
    let uri = "file:///tmp/mz_sig.mz";
    // Line 9 is `  let c = clamp(p.x, lo: 0, hi: 9)`; column 23 is just after `lo: `.
    let input = init()
        + &open(uri, SIG)
        + &at(2, "textDocument/signatureHelp", uri, 9, 23)
        + &at(3, "textDocument/signatureHelp", uri, 9, 17)
        + &req(4, "workspace/symbol", Json::obj([("query", "CLA".into())]))
        + &req(5, "textDocument/semanticTokens/full", Json::obj([("textDocument", doc(uri))]))
        + &end();
    let (_, msgs) = session(&input);
    let s = result(&msgs, 2);
    let label = s.at(&["signatures"]).and_then(Json::as_arr).unwrap()[0].get("label").and_then(Json::as_str).unwrap().to_string();
    assert!(label.contains("clamp(x: Int, lo: Int, hi: Int)"), "{label}");
    assert_eq!(num(s, &["activeParameter"]), 1);
    let ps = s.at(&["signatures"]).and_then(Json::as_arr).unwrap()[0].get("parameters").and_then(Json::as_arr).unwrap().len();
    assert_eq!(ps, 3);
    assert_eq!(num(result(&msgs, 3), &["activeParameter"]), 0);
    let ws = result(&msgs, 4).as_arr().unwrap();
    assert!(ws.iter().any(|j| j.get("name").and_then(Json::as_str) == Some("clamp") && j.at(&["location", "uri"]).and_then(Json::as_str) == Some(uri)), "{ws:?}");
    assert!(!ws.iter().any(|j| j.get("name").and_then(Json::as_str) == Some("main")));
    let data = result(&msgs, 5).get("data").and_then(Json::as_arr).unwrap();
    assert!(!data.is_empty() && data.len().is_multiple_of(5));
    // The first token is the declaration of `clamp` on line 0, column 3, length 5, a function.
    let first: Vec<i64> = data[..5].iter().map(|j| j.as_i64().unwrap()).collect();
    assert_eq!(first, vec![0, 3, 5, 0, 1]);
}

const CA: &str = "enum Color {\n  Red\n  Green\n  Blue\n}\n\nfn pick(c: Color) -> Int =\n  match c {\n    Red => 1,\n  }\n\nfn load(fail: Bool, s: String) -> Int = 0\n\nfn main(sys: System) -> Unit {\n  let e: JsonError = JsonError(message: \"x\", offset: 0)\n  sys.out.print_line(\"${pick(Red)} ${load(true, \"x\")}\")\n}\n";

fn range(l0: i64, c0: i64, l1: i64, c1: i64) -> Json {
    Json::obj([
        ("start", Json::obj([("line", l0.into()), ("character", c0.into())])),
        ("end", Json::obj([("line", l1.into()), ("character", c1.into())])),
    ])
}

fn code_actions(uri: &str, src: &str, r: Json) -> Vec<(String, Json)> {
    let params = Json::obj([("textDocument", doc(uri)), ("range", r), ("context", Json::obj([("diagnostics", Json::Arr(Vec::new()))]))]);
    let input = init() + &open(uri, src) + &req(2, "textDocument/codeAction", params) + &end();
    let (_, msgs) = session(&input);
    result(&msgs, 2)
        .as_arr()
        .unwrap()
        .iter()
        .map(|a| {
            let title = a.get("title").and_then(Json::as_str).unwrap().to_string();
            let edit = a.at(&["edit", "changes", uri]).and_then(Json::as_arr).unwrap()[0].clone();
            (title, edit)
        })
        .collect()
}

#[test]
fn code_actions_import_match_arms_named_arguments() {
    let uri = "file:///tmp/mz_ca.mz";
    let all = code_actions(uri, CA, range(0, 0, 17, 0));
    let find = |t: &str| all.iter().find(|(title, _)| title == t).unwrap_or_else(|| panic!("no action {t:?} in {all:?}")).1.clone();
    let imp = find("Import `JsonError` from `std.json`");
    assert_eq!(imp.get("newText").and_then(Json::as_str), Some("import std.json.{JsonError}\n"));
    assert_eq!(num(&imp, &["range", "start", "line"]), 0);
    let arms = find("Add the 2 missing arms");
    assert_eq!(arms.get("newText").and_then(Json::as_str), Some("    Green => panic(\"unhandled: Green\"),\n    Blue => panic(\"unhandled: Blue\"),\n"));
    assert_eq!(num(&arms, &["range", "start", "line"]), 9);
    let named = find("Name the argument `s`");
    assert_eq!(named.get("newText").and_then(Json::as_str), Some("s: "));
    assert_eq!(num(&named, &["range", "start", "line"]), 15);
    // A range on the match line alone offers only the match fix.
    let only = code_actions(uri, CA, range(7, 2, 7, 4));
    assert_eq!(only.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), vec!["Add the 2 missing arms"]);
    // Applying the three fixes (and dropping the unused binding) leaves a program that checks.
    let fixed = CA
        .replace("    Red => 1,\n  }", "    Red => 1,\n    Green => panic(\"unhandled: Green\"),\n    Blue => panic(\"unhandled: Blue\"),\n  }")
        .replace("load(true, \\\"x\\\")", "load(true, s: \\\"x\\\")")
        .replace("load(true, \"x\")", "load(true, s: \"x\")")
        .replace("  let e: JsonError = JsonError(message: \"x\", offset: 0)\n", "");
    assert!(code_actions(uri, &fixed, range(0, 0, 17, 0)).is_empty());
}

#[test]
fn code_action_adds_missing_named_arguments() {
    let uri = "file:///tmp/mz_ca2.mz";
    let src = "fn clamp(x: Int, lo: Int, hi: Int) -> Int = x\n\nfn main(sys: System) -> Unit {\n  sys.out.print_line(\"${clamp(5)}\")\n}\n";
    let all = code_actions(uri, src, range(3, 0, 3, 40));
    let (title, edit) = all.iter().find(|(t, _)| t.starts_with("Add the missing argument")).expect("missing-argument action").clone();
    assert_eq!(title, "Add the missing arguments `lo`, `hi`");
    assert_eq!(edit.get("newText").and_then(Json::as_str), Some(", lo: panic(\"todo: lo\"), hi: panic(\"todo: hi\")"));
    assert_eq!(num(&edit, &["range", "start", "character"]), 31);
    let fixed = src.replace("clamp(5)", "clamp(5, lo: panic(\"todo: lo\"), hi: panic(\"todo: hi\"))");
    assert!(code_actions(uri, &fixed, range(0, 0, 5, 0)).is_empty());
}

const DYN: &str = "module d

trait Shape {
  fn area(self) -> Float64
}

record Sq {
  side: Float64
}

impl Shape for Sq {
  fn area(self) -> Float64 = self.side * self.side
}

fn total(shapes: List[dyn Shape]) -> Float64 = shapes.map(fn(s) => s.area()).fold(0.0, fn(a, b) => a + b)

pub fn main(sys: System) -> Unit {
  let one: dyn Shape = Sq(side: 2.0)
  let two = Sq(side: 1.0) as dyn Shape
  sys.out.print_line(\"${total([one, two])}\")
}
";

#[test]
fn hover_shows_dyn_types() {
    let uri = "file:///nonexistent/mizan-lsp/d.mz";
    let input = init() + &open(uri, DYN) + &at(1, "textDocument/hover", uri, 17, 7) + &at(2, "textDocument/hover", uri, 18, 7) + &at(3, "textDocument/hover", uri, 19, 25) + &end();
    let (_, msgs) = session(&input);
    assert!(diagnostics(&msgs, uri)[0].is_empty());
    let h = result(&msgs, 1).at(&["contents", "value"]).unwrap().as_str().unwrap();
    assert!(h.contains("let one: dyn Shape"), "{h}");
    let h = result(&msgs, 2).at(&["contents", "value"]).unwrap().as_str().unwrap();
    assert!(h.contains("let two: dyn Shape"), "{h}");
    let h = result(&msgs, 3).at(&["contents", "value"]).unwrap().as_str().unwrap();
    assert!(h.contains("fn total(shapes: List[dyn Shape]) -> Float64"), "{h}");
}

const STACK: &str = "module m

record Stack {
  items: List[Int]
}

impl Stack {
  fn put(inout self, x: Int) {
    self.items.push(x)
  }
}

fn main() {
  var s = Stack(items: [])
  s.put(1)
  let t = s
  t.put(2)
}
";

#[test]
fn inout_self_methods_hover_and_diagnostics() {
    let uri = "file:///nonexistent/mizan-lsp/m.mz";
    let fixed = STACK.replace("  t.put(2)\n", "");
    let input = init()
        + &open(uri, STACK)
        + &change(uri, &fixed)
        + &at(1, "textDocument/hover", uri, 14, 5)
        + &at(2, "textDocument/definition", uri, 14, 5)
        + &end();
    let (_, msgs) = session(&input);
    let ds = diagnostics(&msgs, uri);
    assert_eq!(ds[0].len(), 1);
    assert_eq!(ds[0][0].get("code").unwrap().as_str(), Some("M0205"));
    assert_eq!(num(&ds[0][0], &["range", "start", "line"]), 16);
    assert!(ds[1].is_empty());
    let h = result(&msgs, 1).at(&["contents", "value"]).unwrap().as_str().unwrap();
    assert!(h.contains("fn put(inout self, x: Int)"), "{h}");
    assert_eq!(num(result(&msgs, 2), &["range", "start", "line"]), 7);
}

#[test]
fn a_name_bound_by_an_or_pattern_is_one_name() {
    let src = "enum E {\n  A(n: Int)\n  B(k: Int)\n}\n\nfn f(e: E) -> Int = match e {\n  A(n: x) | B(k: x) => x + 1\n}\n";
    let uri = "file:///C:/orpat.mz";
    let input = init()
        + &open(uri, src)
        + &req(1, "textDocument/rename", Json::obj([("textDocument", doc(uri)), ("position", Json::obj([("line", 6i64.into()), ("character", 17i64.into())])), ("newName", "y".into())]))
        + &end();
    let (_, msgs) = session(&input);
    let edits = result(&msgs, 1).get("changes").unwrap().get(uri).unwrap().as_arr().unwrap();
    let at: Vec<i64> = edits.iter().map(|e| num(e, &["range", "start", "character"])).collect();
    assert_eq!(at, [7, 17, 23]);
}

#[test]
fn default_values_have_references_and_no_symbols() {
    let src = "const N: Int = 2\n\nfn f(a: Int, b: Int = N) -> Int = a + b\n\nfn g() -> Int = f(1)\n";
    let uri = "file:///C:/defaults.mz";
    let at = |line: i64, ch: i64| Json::obj([("textDocument", doc(uri)), ("position", Json::obj([("line", line.into()), ("character", ch.into())])), ("newName", "M".into())]);
    let input = init() + &open(uri, src) + &req(1, "textDocument/rename", at(0, 6)) + &req(2, "textDocument/documentSymbol", Json::obj([("textDocument", doc(uri))])) + &req(3, "textDocument/hover", at(4, 16)) + &end();
    let (_, msgs) = session(&input);
    let edits = result(&msgs, 1).get("changes").unwrap().get(uri).unwrap().as_arr().unwrap();
    let lines: Vec<i64> = edits.iter().map(|e| num(e, &["range", "start", "line"])).collect();
    assert_eq!(lines, [0, 2]);
    assert_eq!(result(&msgs, 2).as_arr().unwrap().len(), 3);
    assert!(result(&msgs, 3).to_string().contains("b: Int = N"), "{}", result(&msgs, 3).to_string());
}

#[test]
fn a_type_with_the_name_of_a_library_type_is_the_programs_own() {
    // `Path` is a type of the prelude too.
    let src = "record Path {\n  steps: Int\n}\n\nfn far(p: Path) -> Bool = p.steps > 3\n\nfn go() -> Bool = far(Path(steps: 4))\n";
    let uri = "file:///C:/own.mz";
    let at = |line: i64, ch: i64| Json::obj([("textDocument", doc(uri)), ("position", Json::obj([("line", line.into()), ("character", ch.into())])), ("newName", "Way".into())]);
    let input = init()
        + &open(uri, src)
        + &req(1, "textDocument/rename", at(4, 11))
        + &req(2, "textDocument/definition", at(6, 23))
        + &req(3, "textDocument/hover", at(4, 11))
        + &req(4, "textDocument/signatureHelp", at(6, 27))
        + &req(5, "textDocument/completion", at(6, 0))
        + &end();
    let (_, msgs) = session(&input);
    let edits = result(&msgs, 1).get("changes").unwrap().get(uri).unwrap().as_arr().unwrap();
    let mut found: Vec<(i64, i64)> = edits.iter().map(|e| (num(e, &["range", "start", "line"]), num(e, &["range", "start", "character"]))).collect();
    found.sort_unstable();
    assert_eq!(found, [(0, 7), (4, 10), (6, 22)]);
    let def = result(&msgs, 2);
    let def = def.as_arr().map_or(def, |x| &x[0]);
    assert_eq!((num(def, &["range", "start", "line"]), num(def, &["range", "start", "character"])), (0, 7));
    for id in 1..=5 {
        assert!(!result(&msgs, id).to_string().contains("::"), "{}", result(&msgs, id).to_string());
    }
    assert!(result(&msgs, 4).to_string().contains("record Path"), "{}", result(&msgs, 4).to_string());
    let items = result(&msgs, 5).get("items").unwrap().as_arr().unwrap();
    assert_eq!(items.iter().filter(|i| i.get("label").and_then(Json::as_str) == Some("Path")).count(), 1);
}

#[test]
fn an_imported_name_with_another_name() {
    let (dir, mu, uu, _, _) = project("alias");
    // A module with its own `Point`, and `util.Point` as `Dot`.
    let main = "module main\n\nimport util.{Point as Dot, add as plus}\n\nrecord Point {\n  z: Int\n}\n\nfn f(d: Dot, p: Point) -> Int = plus(d.x, b: p.z)\n";
    let at = |uri: &str, line: i64, ch: i64, new: &str| Json::obj([("textDocument", doc(uri)), ("position", Json::obj([("line", line.into()), ("character", ch.into())])), ("newName", new.into())]);
    let input = init()
        + &open(&mu, main)
        + &req(1, "textDocument/definition", at(&mu, 8, 8, ""))
        + &req(2, "textDocument/rename", at(&mu, 8, 8, "Spot"))
        + &req(3, "textDocument/rename", at(&uu, 7, 7, "sum"))
        + &req(4, "textDocument/rename", at(&mu, 8, 16, "Mine"))
        + &req(5, "textDocument/prepareRename", at(&mu, 8, 32, ""))
        + &req(6, "textDocument/completion", at(&mu, 7, 0, ""))
        + &req(7, "textDocument/signatureHelp", at(&mu, 8, 37, ""))
        + &end();
    let (_, msgs) = session(&input);
    assert!(diagnostics(&msgs, &mu)[0].is_empty(), "{msgs:?}");
    let def = result(&msgs, 1);
    assert_eq!((def.get("uri").unwrap().as_str(), num(def, &["range", "start", "line"])), (Some(uu.as_str()), 2));
    let edits = |id: i64, uri: &str| -> Vec<(i64, i64)> {
        let Some(es) = result(&msgs, id).get("changes").unwrap().get(uri) else { return Vec::new() };
        let mut v: Vec<_> = es.as_arr().unwrap().iter().map(|e| (num(e, &["range", "start", "line"]), num(e, &["range", "start", "character"]))).collect();
        v.sort_unstable();
        v
    };
    // The new name belongs to this module.
    assert_eq!((edits(2, &mu), edits(2, &uu)), (vec![(2, 22), (8, 8)], vec![]));
    // The declared name changes where it is declared and imported, not where the new one is used.
    assert_eq!((edits(3, &mu), edits(3, &uu)), (vec![(2, 27)], vec![(7, 7)]));
    assert_eq!((edits(4, &mu), edits(4, &uu)), (vec![(4, 7), (8, 16)], vec![]));
    assert_eq!(result(&msgs, 5).get("placeholder").unwrap().as_str(), Some("plus"));
    let items = result(&msgs, 6).get("items").unwrap().as_arr().unwrap();
    let count = |l: &str| items.iter().filter(|i| i.get("label").and_then(Json::as_str) == Some(l)).count();
    assert_eq!((count("Dot"), count("Point"), count("plus"), count("add")), (1, 1, 1, 0));
    assert!(result(&msgs, 7).to_string().contains("a: Int"), "{}", result(&msgs, 7).to_string());
    let _ = std::fs::remove_dir_all(dir);
}

const DOCS: &str = "module d

// A place on a grid.
record Point {
  x: Int // to the right
  y: Int
}

// The distance from the origin.
// Never negative.
fn norm(p: Point) -> Int = p.x + p.y

pub fn main(sys: System) -> Unit {
  let p = Point(x: 1, y: 2)
  sys.out.print_line(\"${norm(p)} ${p.x}\")
}
";

#[test]
fn hover_shows_doc_comments() {
    let uri = "file:///nonexistent/mizan-lsp/d.mz";
    let input = init() + &open(uri, DOCS) + &at(1, "textDocument/hover", uri, 14, 26) + &at(2, "textDocument/hover", uri, 14, 37) + &at(3, "textDocument/hover", uri, 13, 11) + &end();
    let (_, msgs) = session(&input);
    let h = |id| result(&msgs, id).at(&["contents", "value"]).unwrap().as_str().unwrap().to_string();
    assert!(h(1).contains("The distance from the origin.\nNever negative."), "{}", h(1));
    assert!(h(2).contains("to the right"), "{}", h(2));
    assert!(h(3).contains("A place on a grid."), "{}", h(3));
}
