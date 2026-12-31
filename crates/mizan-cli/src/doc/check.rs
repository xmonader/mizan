//! `mizan doc --check`: the samples of the doc comments are compiled, and their tests run.
//!
//! A sample is a file of its own. When it declares nothing, its statements (after the `import`
//! lines) are the body of a test. The `main` of a `mizan run` sample, and of one that is followed
//! by an `output` block, is run too.
use mizan_check::CheckOutput;
use mizan_eval::Interp;
use mizan_syntax::ast::{ItemKind, Module};
use mizan_syntax::SourceMap;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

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

/// Whether to run the sample's `main`, and what it has to print.
pub struct Main<'a> {
    pub run: bool,
    pub output: Option<&'a str>,
}

/// What a running sample writes to standard output.
#[derive(Clone, Default)]
struct Captured(Rc<RefCell<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Run the tests of the sample, which is the source file `file` of `sm`, and then its `main`.
fn run(mut modules: Vec<Module>, info: &CheckOutput, sm: &SourceMap, file: u16, main: &Main) -> Result<(), String> {
    for m in &mut modules {
        m.items.retain(|it| !matches!(it.kind, ItemKind::Test(_)) || it.span.file == file);
    }
    let modules = mizan_check::erase_ghost(&modules);
    let mut it = Interp::new(&modules, info, sm, Box::new(std::io::sink()), Vec::new());
    for t in it.run_tests() {
        t.result?;
    }
    if !main.run && main.output.is_none() {
        return Ok(());
    }
    let printed = Captured::default();
    let mut it = Interp::new(&modules, info, sm, Box::new(printed.clone()), Vec::new());
    match it.run_main() {
        Ok(None) => {}
        Ok(Some(e)) => return Err(format!("main returned Err({e})")),
        Err(p) => return Err(p.render(sm)),
    }
    drop(it);
    let got = String::from_utf8_lossy(&printed.0.borrow()).into_owned();
    match main.output {
        Some(want) if want != got => Err(format!("output differs\n--- expected\n{want}--- got\n{got}")),
        _ => Ok(()),
    }
}

/// Compile and run one sample; `Err` holds what is wrong, ready to print.
pub fn sample(code: &str, context: &Context, main: &Main) -> Result<(), String> {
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
            run(modules, &info, &sm, file, main)
        }
        Context::Package(dir, package) => {
            let imports = imports.replace(&format!("import {package}."), "import ");
            let source = format!("module {name}\n\n{imports}{rest}");
            let (project, info, diags) = mizan_check::project::analyze_with_module(&mut sm, dir, name, &source);
            if !diags.is_empty() {
                return Err(render(&diags, &sm));
            }
            let file = sm.files.iter().position(|f| f.name.ends_with("__doc_sample.mz")).unwrap_or_default() as u16;
            run(project.modules, &info, &sm, file, main)
        }
    }
}
