//! `mizan doc`: the pages, their links and escaping, the samples, JSON and the terminal view.
use mizan_lsp::Json;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A project under cargo's own scratch folder, made anew.
fn project(test: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("doc-{test}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("mizan.toml"), "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nauthors = [\"a\"]\nlicense = \"MIT\"\n").unwrap();
    for (name, text) in files {
        std::fs::write(dir.join("src").join(name), text).unwrap();
    }
    dir
}

fn mizan(dir: &Path, args: &[&str]) -> (bool, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(args).current_dir(dir).output().expect("run mizan");
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

const STOCK: &str = r#"// The stock of a shop. <script>alert(1)</script>
//
// ```
// import stock.{Item, total}
// assert total([Item(name: "a", count: 2)]) == 2
// ```
module stock

import std.path.{Path}

// One kind of thing. See `total`.
pub record Item {
  pub name: String // what it is called
  pub count: Int
}

// Where the stock is kept.
pub record Store {
  pub sys: Out
  pub at: Path
}

// How many things there are.
//
// ```mizan fragment
// total(...)
// ```
pub fn total(items: List[Item], start: Int = 0) -> Int
  requires start >= 0
  ensures result >= start
{
  var n = start
  for i in items {
    if i.count > 0 { n += i.count }
  }
  n
}

pub fn announce(store: Store) -> Unit {
  store.sys.print_line("open")
}

fn helper() -> Int = 1
"#;

#[test]
fn pages_link_escape_and_are_reproducible() {
    let dir = project("pages", &[("stock.mz", STOCK)]);
    let (ok, out) = mizan(&dir, &["doc", ".", "-o", "one"]);
    assert!(ok, "{out}");
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
    let page = read("one/shop.stock.html");
    assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt;") && !page.contains("<script>alert"), "{page}");
    assert!(page.contains("<a href=\"shop.stock.html#Item\">Item</a>"), "a parameter type links to its record");
    assert!(page.contains("<a href=\"shop.stock.html#total\"><code>total</code></a>"), "a backquoted name links");
    assert!(page.contains("<a href=\"std.path.html#Path\">Path</a>"), "a type of the standard library links");
    assert!(page.contains("requires</span> start &gt;= 0") && page.contains("ensures</span> result &gt;= start"));
    assert!(page.contains("start: <a href=\"builtin.Int.html#Int\">Int</a> = 0"), "defaults are shown, built-in types linked");
    assert!(page.contains("Capabilities needed: <code>Out</code> (held by <code>Store</code>)"), "{page}");
    assert!(page.contains("what it is called") && !page.contains("helper"));
    let index = read("one/assets/search-index.js");
    assert!(index.contains("\"total\",\"shop.stock\",\"fn\"") && !index.contains('<'), "{index}");
    assert!(dir.join("one/std.path.html").is_file());
    let (ok, out) = mizan(&dir, &["doc", ".", "-o", "two"]);
    assert!(ok, "{out}");
    for f in ["index.html", "shop.stock.html", "assets/search-index.js", "std.path.html"] {
        assert_eq!(read(&format!("one/{f}")), read(&format!("two/{f}")), "{f}");
    }
    // Nothing is loaded from elsewhere.
    for f in ["index.html", "shop.stock.html", "assets/style.css", "assets/search.js"] {
        let text = read(&format!("one/{f}"));
        assert!(!text.contains("src=\"http") && !text.contains("url(http") && !text.contains("@import"), "{f}");
    }
}

#[test]
fn samples_are_compiled_and_run() {
    let dir = project("samples", &[("stock.mz", STOCK)]);
    let (ok, out) = mizan(&dir, &["doc", ".", "--check"]);
    assert!(ok && out.contains("1 sample(s) checked, 1 fragment(s) skipped, 0 failed"), "{out}");
    std::fs::write(dir.join("src/stock.mz"), STOCK.replace("== 2", "== 3")).unwrap();
    let (ok, out) = mizan(&dir, &["doc", ".", "--check"]);
    assert!(!ok && out.contains("FAIL shop.stock: sample 1") && out.contains("assert"), "{out}");
    std::fs::write(dir.join("src/stock.mz"), STOCK.replace("== 2", "== \"two\"")).unwrap();
    let (ok, out) = mizan(&dir, &["doc", ".", "--check"]);
    assert!(!ok && out.contains("error"), "{out}");
}

#[test]
fn json_terminal_view_and_missing_texts() {
    let dir = project("json", &[("stock.mz", STOCK)]);
    let (ok, out) = mizan(&dir, &["doc", ".", "--json"]);
    assert!(ok, "{out}");
    let j = Json::parse(out.trim()).unwrap();
    let modules = j.get("modules").unwrap().as_arr().unwrap();
    let stock = modules.iter().find(|m| m.get("name").unwrap().as_str() == Some("shop.stock")).unwrap();
    let decls = stock.get("declarations").unwrap().as_arr().unwrap();
    let total = decls.iter().find(|d| d.get("name").unwrap().as_str() == Some("total")).unwrap();
    assert_eq!(total.get("requires").unwrap().as_arr().unwrap()[0].get("text").unwrap().as_str(), Some("start >= 0"));

    let (ok, out) = mizan(&dir, &["doc", ".", "--show", "shop.stock.total"]);
    assert!(ok && out.contains("pub fn total(items: List[Item], start: Int = 0) -> Int") && out.contains("How many things there are."), "{out}");
    let (ok, out) = mizan(&dir, &["doc", "std.path.Path.join"]);
    assert!(ok && out.contains("fn join(self, other: String) -> Path"), "{out}");
    let (ok, out) = mizan(&dir, &["doc", ".", "--show", "nothing"]);
    assert!(!ok && out.contains("nothing is documented as `nothing`"), "{out}");

    let (ok, out) = mizan(&dir, &["doc", ".", "--missing"]);
    assert!(ok && out.contains("shop.stock.announce") && out.contains("shop: 1 of 2 public"), "{out}");
}

#[test]
fn a_sample_with_expected_output_has_its_main_run() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("doc-output");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = |printed: &str| {
        format!(
            "// Says hello.\n//\n// ```\n// fn main(sys: System) {{\n//   sys.out.print_line(\"hello\")\n// }}\n// ```\n//\n// ```output\n// {printed}\n// ```\nfn hello() {{}}\n"
        )
    };
    std::fs::write(dir.join("d.mz"), file("hello")).unwrap();
    let (ok, out) = mizan(&dir, &["doc", "d.mz", "--check"]);
    assert!(ok && out.contains("1 sample(s) checked"), "{out}");
    std::fs::write(dir.join("d.mz"), file("goodbye")).unwrap();
    let (ok, out) = mizan(&dir, &["doc", "d.mz", "--check"]);
    assert!(!ok && out.contains("output differs"), "{out}");
}

#[test]
fn a_program_that_does_not_check_is_not_documented() {
    let dir = project("broken", &[("stock.mz", "module stock\n\npub fn f() -> Int = \"x\"\n")]);
    let (ok, out) = mizan(&dir, &["doc", "."]);
    assert!(!ok && out.contains("error[M"), "{out}");
}

#[test]
fn a_single_file_has_all_its_samples_checked() {
    let dir = project("file", &[]);
    std::fs::write(dir.join("d.mz"), "// Twice `n`.\n//\n// ```\n// assert twice(3) == 7\n// ```\nfn twice(n: Int) -> Int = n * 2\n").unwrap();
    let (ok, out) = mizan(&dir, &["doc", "d.mz", "--check"]);
    assert!(!ok && out.contains("FAIL d.main.twice: sample 1"), "{out}");
}

#[test]
fn the_built_in_types_have_pages_and_checked_samples() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("doc-builtins");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (ok, out) = mizan(&dir, &["doc", "--std", "--check"]);
    assert!(ok, "{out}");
    let (ok, out) = mizan(&dir, &["doc", "--std", "-o", "site"]);
    assert!(ok, "{out}");
    let page = std::fs::read_to_string(dir.join("site/builtin.String.html")).unwrap();
    assert!(page.contains("id=\"String.split\"") && page.contains("The pieces between"), "{page}");
    assert!(!page.contains("import</span> builtin"));
    // The signatures of the library link to the types.
    let time = std::fs::read_to_string(dir.join("site/std.time.html")).unwrap();
    assert!(time.contains("href=\"builtin.Int.html#Int\""), "{time}");
    for ask in [&["doc", "String.split"][..], &["doc", "--show", "String.split"]] {
        let (ok, out) = mizan(&dir, ask);
        assert!(ok && out.contains("fn split(separator: String) -> List[String]"), "{out}");
    }
}
