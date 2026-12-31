//! Lifecycle, framing, robustness, diagnostics (single files, projects, verification).
#[path = "../../mizan-cli/tests/support/tmp.rs"]
mod tmp;

mod common;
use common::*;

#[test]
fn lifecycle_and_encoding() {
    let input = req(1, "initialize", Json::obj([("capabilities", Json::obj([("general", Json::obj([("positionEncodings", vec![Json::from("utf-8"), "utf-16".into()].into())]))]))]))
        + &note("initialized", Json::obj([]))
        + &end();
    let (code, msgs) = session(&input);
    assert_eq!(code, 0);
    let caps = result(&msgs, 1).get("capabilities").unwrap();
    assert_eq!(caps.get("positionEncoding").unwrap().as_str(), Some("utf-8"));
    assert_eq!(caps.at(&["renameProvider", "prepareProvider"]), Some(&Json::Bool(true)));
    // No shutdown before the end of input: exit code 1. Requests before initialize fail.
    let (code, msgs) = session(&(req(5, "textDocument/hover", Json::obj([])) + &init()));
    assert_eq!(code, 1);
    assert_eq!(num(response(&msgs, 5), &["error", "code"]), -32002);
    let (_, msgs) = session(&init());
    assert_eq!(result(&msgs, 0).at(&["capabilities", "positionEncoding"]).unwrap().as_str(), Some("utf-16"));
}

#[test]
fn malformed_input_keeps_serving() {
    let uri = "file:///nonexistent/mizan-lsp/m.mz";
    let input = init()
        + "Content-Length: 9\r\n\r\n{not json"
        + "X-Header: no length\r\n\r\n"
        + &frame("[1,2]")
        + &frame("{\"jsonrpc\":\"2.0\",\"id\":7,\"params\":{}}")
        + &req(2, "foo/bar", Json::Null)
        + &note("$/unknownNotification", Json::obj([]))
        + &req(3, "textDocument/hover", Json::obj([("textDocument", doc(uri))]))
        + &open(uri, &format!("module m\n\n{MAIN}"))
        + &at(4, "textDocument/hover", uri, 2, 8)
        + &end();
    let (code, msgs) = session(&input);
    assert_eq!(code, 0);
    let parse_errors = msgs.iter().filter(|m| m.at(&["error", "code"]).and_then(Json::as_i64) == Some(-32700)).count();
    assert_eq!(parse_errors, 2, "{msgs:?}");
    assert!(msgs.iter().any(|m| m.at(&["error", "code"]).and_then(Json::as_i64) == Some(-32600)));
    assert_eq!(num(response(&msgs, 7), &["error", "code"]), -32600);
    assert_eq!(num(response(&msgs, 2), &["error", "code"]), -32601);
    assert_eq!(num(response(&msgs, 3), &["error", "code"]), -32602);
    let hover = result(&msgs, 4).at(&["contents", "value"]).unwrap().as_str().unwrap();
    assert!(hover.contains("pub fn main(sys: System) -> Unit"), "{hover}");
}

#[test]
fn diagnostics_then_fix_and_utf16_positions() {
    let uri = "file:///nonexistent/mizan-lsp/d.mz";
    let bad = "module d\n\nfn f() -> Int {\n  let x: Int = \"s\"\n  x\n}\n";
    let good = "module d\n\nfn f() -> Int {\n  let s = 1\n  let n = [\"é😀\", \"\"].len() + s\n  n\n}\n";
    let input = init()
        + &open(uri, bad)
        + &change(uri, good)
        // `s` after the non-ASCII string: UTF-16 character 30 on line 4 (byte 34).
        + &at(1, "textDocument/definition", uri, 4, 30)
        + &end();
    let (_, msgs) = session(&input);
    let ds = diagnostics(&msgs, uri);
    assert_eq!(ds.len(), 2);
    let d = &ds[0][0];
    assert_eq!(d.get("code").unwrap().as_str(), Some("M0300"), "{d}");
    assert_eq!(num(d, &["range", "start", "line"]), 3);
    assert_eq!(num(d, &["severity"]), 1);
    assert!(ds[1].is_empty(), "{:?}", ds[1]);
    let def = result(&msgs, 1);
    assert_eq!(num(def, &["range", "start", "line"]), 3);
    assert_eq!(num(def, &["range", "start", "character"]), 6);
}

#[test]
fn project_uses_open_buffers() {
    let (dir, mu, uu, main, util) = project("overlay");
    // Break `util` in its buffer only: `main` sees the change, and fixing it clears both files.
    let broken = util.replace("pub fn add", "fn add");
    let input = init() + &open(&mu, &main) + &open(&uu, &broken) + &change(&uu, &util) + &end();
    let (_, msgs) = session(&input);
    let m = diagnostics(&msgs, &mu);
    assert_eq!(m[0].len(), 0);
    let codes: Vec<&str> = m[1].iter().map(|d| d.get("code").unwrap().as_str().unwrap()).collect();
    assert!(codes.contains(&"M0110"), "{codes:?}");
    assert!(m.last().unwrap().is_empty());
    assert!(diagnostics(&msgs, &uu).last().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn verification_on_save() {
    let d = tmp("prove");
    let path = d.join("v.mz");
    let src = "module v @proved

fn last_sum(xs: List[Int]) -> Int
  requires xs.len() <= 100
  requires forall k in xs.indices { 0 <= xs[k] and xs[k] <= 100 }
{
  var total = 0
  var i = 0
  while i <= xs.len()
    invariant 0 <= i and i <= xs.len() + 1
    invariant 0 <= total and total <= 100 * i
    decreases xs.len() + 1 - i
  {
    total += xs[i]
    i += 1
  }
  total
}
";
    std::fs::write(&path, src).unwrap();
    let uri = uri_of(&path);
    let input = init() + &open(&uri, src) + &note("textDocument/didSave", Json::obj([("textDocument", doc(&uri))])) + &end();
    let (_, msgs) = session(&input);
    let ds = diagnostics(&msgs, &uri);
    assert!(ds[0].is_empty(), "check alone passes: {:?}", ds[0]);
    let saved = ds[1];
    if saved.iter().any(|d| d.get("code").unwrap().as_str() == Some("M0900")) {
        eprintln!("note: no SMT solver found, verification-on-save not exercised");
        return;
    }
    let d0 = saved.iter().find(|d| d.get("code").unwrap().as_str() == Some("M0903")).unwrap_or_else(|| panic!("{saved:?}"));
    assert_eq!(num(d0, &["range", "start", "line"]), 13);
    assert!(d0.get("message").unwrap().as_str().unwrap().contains("i ="), "{d0}");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn incremental_change_fixes_the_error() {
    let uri = "file:///nonexistent/mizan-lsp/i.mz";
    let bad = "module i\n\nfn f() -> Int = \"é\" + 1\n";
    // Replace `"é" + 1` (UTF-16 characters 16..23 on line 2) with `41 + 1`.
    let edit = note(
        "textDocument/didChange",
        Json::obj([
            ("textDocument", Json::obj([("uri", uri.into()), ("version", 2i64.into())])),
            (
                "contentChanges",
                vec![Json::obj([
                    ("range", Json::obj([("start", Json::obj([("line", 2i64.into()), ("character", 16i64.into())])), ("end", Json::obj([("line", 2i64.into()), ("character", 19i64.into())]))])),
                    ("text", "41".into()),
                ])]
                .into(),
            ),
        ]),
    );
    let (_, msgs) = session(&(init() + &open(uri, bad) + &edit + &at(1, "textDocument/hover", uri, 2, 17) + &end()));
    let ds = diagnostics(&msgs, uri);
    assert!(!ds[0].is_empty());
    assert!(ds[1].is_empty(), "{:?}", ds[1]);
    assert_eq!(result(&msgs, 1).at(&["contents", "value"]).unwrap().as_str(), Some("```mizan\nInt\n```"));
}
