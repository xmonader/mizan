//! Language server for Mizan: LSP 3.17 over stdio with Content-Length framing.
//!
//! Diagnostics (parse, type and, on save, verification), hover, go to definition, find
//! references, document symbols, completion, formatting and rename. Positions are UTF-16
//! code units unless the client offers `utf-8` in `general.positionEncodings`.
pub mod index;
pub mod json;
pub mod pos;
pub mod server;

pub use json::Json;
pub use server::serve;

/// Run the server on the process's stdin and stdout.
pub fn run_stdio() -> i32 {
    let stdin = std::io::stdin();
    serve(stdin.lock(), Box::new(std::io::stdout()))
}
