//! Mizan syntax: spans, diagnostics, lexer, AST and parser.
pub mod ast;
pub mod diag;
pub mod doc;
pub mod fmt;
pub mod lexer;
pub mod parser;
pub mod span;

pub use diag::Diagnostic;
pub use span::{SourceFile, SourceMap, Span};

/// Lex and parse one source file. Node ids start at `*next_id` and the counter is advanced.
pub fn parse_file(file: u16, src: &str, next_id: &mut u32) -> (ast::Module, Vec<Diagnostic>) {
    let (toks, mut diags) = lexer::lex(file, src);
    let mut p = parser::Parser::new(toks, *next_id);
    let m = p.parse_module();
    *next_id = p.next_id;
    diags.extend(p.diags);
    (m, diags)
}
