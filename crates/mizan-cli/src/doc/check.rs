//! `mizan doc --check`: the samples of the doc comments are compiled, and their tests run.
//!
//! A sample is a file of its own. When it declares nothing, its statements (after the `import`
//! lines) are the body of a test.
use mizan_check::CheckOutput;
use mizan_eval::Interp;
use mizan_syntax::ast::{ItemKind, Module};
use mizan_syntax::SourceMap;
use std::path::Path;

/// Where the samples of a module are compiled.
pub enum Context<'a> {
    /// A module of the standard library.
    Std,
    /// A module of the package in this directory; the package's own name is left out of the
    /// sample's imports, which are written as a user of the package writes them.
    Package(&'a Path, &'a str),
    /// A single file: its declarations come before the sample's.
    File(&'a str),
}

const DECLARATIONS: &[&str] = &["fn ", "pub ", "record ", "enum ", "type ", "trait ", "impl ", "impl[", "test ", "actor ", "resource ", "macro ", "foreign ", "@", "module "];

/// The sample as a source file: its `import` lines, then its declarations or a test.
fn program(code: &str) -> (String, String) {
    let (mut imports, mut rest) = (String::new(), String::new());
    for line in code.lines() {
        let t = line.trim();
        if rest.is_empty() && (t.starts_with("import ") || t.is_empty() || t.starts_with("//")) {
            imports.push_str(line);
            imports.push('\n');
        } else {
            rest.push_str(line);
            rest.push('\n');
        }
    }
    if !rest.is_empty() && !DECLARATIONS.iter().any(|d| rest.starts_with(d)) {
        let body: String = rest.lines().map(|l| format!("  {l}\n")).collect();
        rest = format!("test \"doc sample\" {{\n{body}}}\n");
    }
    (imports, rest)
}

/// Run the tests of the sample, which is the source file `file` of `sm`.
fn run(mut modules: Vec<Module>, info: &CheckOutput, sm: &SourceMap, file: u16) -> Result<(), String> {
    for m in &mut modules {
        m.items.retain(|it| !matches!(it.kind, ItemKind::Test(_)) || it.span.file == file);
    }
    let modules = mizan_check::erase_ghost(&modules);
    let mut it = Interp::new(&modules, info, sm, Box::new(std::io::sink()), Vec::new());
    for t in it.run_tests() {
        t.result?;
    }
    Ok(())
}

/// Compile and run one sample; `Err` holds what is wrong, ready to print.
pub fn sample(code: &str, context: &Context) -> Result<(), String> {
    let mut sm = SourceMap::default();
    let (imports, rest) = program(code);
    let render = |diags: &[mizan_syntax::Diagnostic], sm: &SourceMap| diags.iter().map(|d| d.render(sm)).collect::<String>();
    let name = "__doc_sample";
    match context {
        Context::Std | Context::File(_) => {
            let source = match context {
                Context::File(text) if imports.trim().is_empty() => format!("{text}\n{rest}"),
                _ => format!("{imports}{rest}"),
            };
            let (modules, info, diags) = mizan_check::analyze(&mut sm, name, &source);
            if !diags.is_empty() {
                return Err(render(&diags, &sm));
            }
            let file = sm.files.iter().position(|f| f.name == name).unwrap_or_default() as u16;
            run(modules, &info, &sm, file)
        }
        Context::Package(dir, package) => {
            let imports = imports.replace(&format!("import {package}."), "import ");
            let source = format!("module {name}\n\n{imports}{rest}");
            let (project, info, diags) = mizan_check::project::analyze_with_module(&mut sm, dir, name, &source);
            if !diags.is_empty() {
                return Err(render(&diags, &sm));
            }
            let file = sm.files.iter().position(|f| f.name.ends_with("__doc_sample.mz")).unwrap_or_default() as u16;
            run(project.modules, &info, &sm, file)
        }
    }
}
