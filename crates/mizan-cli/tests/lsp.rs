//! `mizan lsp` as a process: framing over real pipes, a malformed message, a diagnostic and
//! a clean shutdown.
use std::io::{Read, Write};
use std::process::{Command, Stdio};

fn frame(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{body}", body.len())
}

#[test]
fn lsp_over_stdio() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mizan")).arg("lsp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("start mizan lsp");
    let mut input = String::new();
    input += &frame(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#);
    input += &frame(r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#);
    input += &frame("{oops");
    input += &frame(r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///nonexistent/x.mz","languageId":"mizan","version":1,"text":"module x\n\nfn f() -> Int = true\n"}}}"#);
    input += &frame(r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#);
    input += &frame(r#"{"jsonrpc":"2.0","method":"exit"}"#);
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let mut out = String::new();
    child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "{status:?}\n{out}");
    assert!(out.contains(r#""positionEncoding":"utf-16""#), "{out}");
    assert!(out.contains(r#""code":-32700"#), "{out}");
    assert!(out.contains(r#""code":"M0300""#), "{out}");
    assert!(out.contains(r#""id":2,"result":null"#), "{out}");
}
