//! Helpers to drive the server loop with scripted JSON-RPC over in-memory pipes.
#![allow(dead_code)]
pub use mizan_lsp::{serve, Json};
use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Default)]
pub struct Buf(pub Rc<RefCell<Vec<u8>>>);

impl Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn frame(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{body}", body.len())
}

pub fn req(id: i64, method: &str, params: Json) -> String {
    frame(&Json::obj([("jsonrpc", "2.0".into()), ("id", id.into()), ("method", method.into()), ("params", params)]).to_string())
}

pub fn note(method: &str, params: Json) -> String {
    frame(&Json::obj([("jsonrpc", "2.0".into()), ("method", method.into()), ("params", params)]).to_string())
}

pub fn init() -> String {
    req(0, "initialize", Json::obj([("capabilities", Json::obj([]))])) + &note("initialized", Json::obj([]))
}

pub fn end() -> String {
    req(999, "shutdown", Json::Null) + &note("exit", Json::Null)
}

pub fn doc(uri: &str) -> Json {
    Json::obj([("uri", uri.into())])
}

pub fn open(uri: &str, text: &str) -> String {
    note("textDocument/didOpen", Json::obj([("textDocument", Json::obj([("uri", uri.into()), ("languageId", "mizan".into()), ("version", 1i64.into()), ("text", text.into())]))]))
}

pub fn change(uri: &str, text: &str) -> String {
    note(
        "textDocument/didChange",
        Json::obj([
            ("textDocument", Json::obj([("uri", uri.into()), ("version", 2i64.into())])),
            ("contentChanges", vec![Json::obj([("text", text.into())])].into()),
        ]),
    )
}

pub fn at(id: i64, method: &str, uri: &str, line: i64, ch: i64) -> String {
    req(id, method, Json::obj([("textDocument", doc(uri)), ("position", Json::obj([("line", line.into()), ("character", ch.into())]))]))
}

/// Run a session; returns the exit code and every message the server sent.
pub fn session(input: &str) -> (i32, Vec<Json>) {
    let out = Buf::default();
    let code = serve(std::io::Cursor::new(input.as_bytes().to_vec()), Box::new(out.clone()));
    let bytes = out.0.borrow().clone();
    let s = String::from_utf8(bytes).unwrap();
    let mut msgs = Vec::new();
    let mut rest = s.as_str();
    while let Some(i) = rest.find("Content-Length: ") {
        let r = &rest[i + 16..];
        let nl = r.find("\r\n\r\n").unwrap();
        let n: usize = r[..nl].parse().unwrap();
        let body = &r[nl + 4..nl + 4 + n];
        msgs.push(Json::parse(body).unwrap());
        rest = &r[nl + 4 + n..];
    }
    (code, msgs)
}

pub fn response(msgs: &[Json], id: i64) -> &Json {
    msgs.iter().find(|m| m.get("id").and_then(Json::as_i64) == Some(id)).unwrap_or_else(|| panic!("no response {id}"))
}

pub fn result(msgs: &[Json], id: i64) -> &Json {
    let r = response(msgs, id);
    r.get("result").unwrap_or_else(|| panic!("error for {id}: {r}"))
}

pub fn diagnostics<'a>(msgs: &'a [Json], uri: &str) -> Vec<&'a [Json]> {
    msgs.iter()
        .filter(|m| m.get("method").and_then(Json::as_str) == Some("textDocument/publishDiagnostics") && m.at(&["params", "uri"]).and_then(Json::as_str) == Some(uri))
        .map(|m| m.at(&["params", "diagnostics"]).unwrap().as_arr().unwrap())
        .collect()
}

pub fn num(j: &Json, path: &[&str]) -> i64 {
    j.at(path).and_then(Json::as_i64).unwrap_or_else(|| panic!("no {path:?} in {j}"))
}

pub fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mizan-lsp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn uri_of(p: &Path) -> String {
    let p = p.display().to_string().replace('\\', "/");
    // `C:/a` needs the slash that a Unix path starts with.
    format!("file://{}{p}", if p.starts_with('/') { "" } else { "/" })
}

pub const MAIN: &str = "pub fn main(sys: System) -> Unit {\n  sys.out.print_line(\"hi\")\n}\n";


pub fn project(name: &str) -> (PathBuf, String, String, String, String) {
    let d = tmp(name);
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::write(d.join("mizan.toml"), "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nauthors = [\"xmonader <xmonader@gmail.com>\"]\nlicense = \"Apache-2.0\"\n").unwrap();
    let util = "module util\n\npub record Point {\n  x: Int\n  y: Int\n}\n\npub fn add(a: Int, b: Int) -> Int = a + b\n";
    let main = "module main\n\nimport util.{Point, add}\n\npub fn main(sys: System) -> Unit {\n  let p = Point(x: 1, y: 2)\n  let s = add(p.x, b: p.y)\n  sys.out.print_line(\"${add(s, b: 1)}\")\n}\n";
    std::fs::write(d.join("src/util.mz"), util).unwrap();
    std::fs::write(d.join("src/main.mz"), main).unwrap();
    let (mu, uu) = (uri_of(&d.join("src/main.mz")), uri_of(&d.join("src/util.mz")));
    (d, mu, uu, main.to_string(), util.to_string())
}
