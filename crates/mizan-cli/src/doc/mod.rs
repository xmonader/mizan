//! `mizan doc`: documentation from doc comments and checked signatures, as HTML, JSON or text in
//! the terminal; see docs/doc.md.
mod builtins;
mod check;
mod html;
mod json;
mod model;

use mizan_check::pkg::{self, Mode};
use mizan_syntax::SourceMap;
use model::{Decl, Docs, Kind, Source};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: mizan doc [project|file.mz ...] [--std] [-o dir] [--home url] [--private] [--no-deps]
                 [--json | --check | --missing]
       mizan doc [project] --show <name>   print one declaration (`mizan doc std.path` works too)";

/// Where the samples of a package's modules are compiled.
enum Origin {
    Std,
    Package(PathBuf),
    File(String),
}

#[derive(Default)]
struct Input {
    sources: Vec<Source>,
    /// By package name.
    origins: BTreeMap<String, Origin>,
    about: BTreeMap<String, String>,
    /// The packages named on the command line, whose samples and missing texts are reported.
    named: Vec<String>,
}

impl Input {
    fn add(&mut self, package: &str, local: &str, text: String) -> Result<(), String> {
        let name = if package == "std" { format!("std.{local}") } else { format!("{package}.{local}") };
        let mut sm = SourceMap::default();
        let file = sm.add(&name, &text);
        let (module, diags) = mizan_syntax::parse_file(file, &text, &mut 0);
        if let Some(d) = diags.first() {
            return Err(d.render(&sm));
        }
        self.sources.push(Source { name, package: package.to_string(), local: local.to_string(), text, module });
        Ok(())
    }

    fn std(&mut self) -> Result<(), String> {
        if self.origins.insert("std".into(), Origin::Std).is_some() {
            return Ok(());
        }
        self.about.insert("std".into(), "The standard library.".into());
        self.about.insert(builtins::PACKAGE.into(), "The built-in types; their methods need no import.".into());
        for (name, text) in mizan_check::STD_SOURCES {
            self.add("std", name.strip_prefix("std.").unwrap_or(name), text.to_string())?;
        }
        Ok(())
    }

    /// The modules of the package in `dir`, which has been checked.
    fn package(&mut self, name: &str, dir: &Path) -> Result<(), String> {
        if self.origins.insert(name.to_string(), Origin::Package(dir.to_path_buf())).is_some() {
            return Ok(());
        }
        let src = dir.join("src");
        let mut files = Vec::new();
        mz_files(&src, &mut files);
        for f in files {
            let rel = f.strip_prefix(&src).unwrap_or(&f).with_extension("");
            let local = rel.iter().map(|s| s.to_string_lossy()).collect::<Vec<_>>().join(".");
            let text = std::fs::read_to_string(&f).map_err(|e| format!("error: cannot read {}: {e}\n", f.display()))?;
            self.add(name, &local, text)?;
        }
        Ok(())
    }

    fn project(&mut self, dir: &Path, deps: bool) -> Result<(), String> {
        let mut sm = SourceMap::default();
        let render = |ds: &[mizan_syntax::Diagnostic], sm: &SourceMap| ds.iter().map(|d| d.render(sm)).collect::<String>();
        // The signatures are those of a program that checks.
        let (_, _, diags) = mizan_check::project::analyze(&mut sm, dir);
        if !diags.is_empty() {
            return Err(render(&diags, &sm));
        }
        let dir = std::path::absolute(dir).map_err(|e| format!("error: {}: {e}\n", dir.display()))?;
        let graph = pkg::resolve(&mut sm, &dir, Mode::Auto).map_err(|d| render(&d, &sm))?;
        let Some(root) = graph.packages.last() else { return Err("error: no package\n".into()) };
        self.named.push(root.name.clone());
        for p in &graph.packages {
            let own = p.name == root.name;
            if own || deps {
                self.package(&p.name, if own { &dir } else { &p.dir })?;
            }
        }
        Ok(())
    }

    fn file(&mut self, path: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("error: cannot read {}: {e}\n", path.display()))?;
        let mut sm = SourceMap::default();
        let (_, _, diags) = mizan_check::analyze(&mut sm, &path.display().to_string(), &text);
        if !diags.is_empty() {
            return Err(diags.iter().map(|d| d.render(&sm)).collect());
        }
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
        self.origins.insert(name.clone(), Origin::File(text.clone()));
        self.named.push(name.clone());
        self.add(&name, "main", text)
    }
}

fn mz_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            mz_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "mz") {
            out.push(p);
        }
    }
}

struct Options {
    out: Option<PathBuf>,
    home: Option<String>,
    show: Option<String>,
    targets: Vec<String>,
    std: bool,
    private: bool,
    deps: bool,
    json: bool,
    check: bool,
    missing: bool,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut o = Options { out: None, home: None, show: None, targets: Vec::new(), std: false, private: false, deps: true, json: false, check: false, missing: false };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("error: `{a}` needs a value\n{USAGE}\n"));
        match a.as_str() {
            "-o" => o.out = Some(value()?.into()),
            "--home" => o.home = Some(value()?),
            "--show" => o.show = Some(value()?),
            "--std" => o.std = true,
            "--private" => o.private = true,
            "--no-deps" => o.deps = false,
            "--json" => o.json = true,
            "--check" => o.check = true,
            "--missing" => o.missing = true,
            s if s.starts_with('-') => return Err(format!("error: unknown option `{s}`\n{USAGE}\n")),
            // `mizan doc std.path.Path` is a question, not a directory.
            s if (s == "std" || s.starts_with("std.") || names_builtin(s)) && !Path::new(s).exists() => o.show = Some(s.to_string()),
            s => o.targets.push(s.to_string()),
        }
    }
    Ok(o)
}

/// `String` or `String.split`.
pub(crate) fn names_builtin(name: &str) -> bool {
    let first = name.split('.').next().unwrap_or(name);
    mizan_check::builtins::all().iter().any(|b| b.name == first)
}

fn collect(o: &Options) -> Result<Input, String> {
    let mut input = Input::default();
    let asks_std = o.std || o.show.as_deref().is_some_and(|s| s == "std" || s.starts_with("std.") || names_builtin(s));
    let mut targets = o.targets.clone();
    if targets.is_empty() && (!asks_std || Path::new("mizan.toml").is_file()) {
        if !Path::new("mizan.toml").is_file() {
            return Err(format!("error: `.` is not a project (no mizan.toml); name a project or a file, or pass --std\n{USAGE}\n"));
        }
        targets.push(".".into());
    }
    for t in &targets {
        let p = Path::new(t);
        if p.is_dir() {
            input.project(p, o.deps)?;
        } else {
            input.file(p)?;
        }
    }
    // Links into the standard library need its pages.
    if o.deps || asks_std {
        input.std()?;
    }
    if o.std {
        input.named.push("std".into());
        input.named.push(builtins::PACKAGE.into());
        input.origins.insert(builtins::PACKAGE.into(), Origin::Std);
    }
    Ok(input)
}

/// The samples of the named packages; returns the exit status.
fn check_samples(input: &Input, docs: &Docs) -> u8 {
    fn walk<'a>(d: &'a Decl, out: &mut Vec<(String, &'a str)>) {
        out.push((d.anchor.clone(), &d.doc));
        out.extend(d.members.iter().map(|m| (m.anchor.clone(), m.doc.as_str())));
        d.methods.iter().for_each(|m| walk(m, out));
    }
    let (mut checked, mut fragments, mut failed) = (0, 0, 0);
    for m in docs.modules.iter().filter(|m| input.named.contains(&m.package)) {
        let mut texts = vec![(String::new(), m.doc.as_str())];
        m.decls.iter().for_each(|d| walk(d, &mut texts));
        for (anchor, doc) in texts {
            let samples = mizan_syntax::doc::samples(doc);
            for (i, s) in samples.iter().enumerate() {
                if s.info == "mizan fragment" {
                    fragments += 1;
                }
                if !s.is_checked() {
                    continue;
                }
                checked += 1;
                let context = match &input.origins[&m.package] {
                    Origin::Std => check::Context::Std,
                    Origin::Package(dir) => check::Context::Package(dir, &m.package),
                    Origin::File(text) => check::Context::File(text),
                };
                let output = samples.get(i + 1).filter(|n| n.info == "output").map(|n| n.code.as_str());
                let main = check::Main { run: s.info == "mizan run", output };
                if let Err(e) = check::sample(&s.code, &context, &main) {
                    failed += 1;
                    let at = if anchor.is_empty() { m.name.clone() } else { format!("{}.{anchor}", m.name) };
                    eprintln!("FAIL {at}: sample {}\n  {}", i + 1, e.trim_end().replace('\n', "\n  "));
                }
            }
        }
    }
    println!("{checked} sample(s) checked, {fragments} fragment(s) skipped, {failed} failed");
    u8::from(failed > 0)
}

/// Print the declarations called `name`: `std.path`, `std.path.Path.join`, `Cookie`.
fn show(docs: &Docs, name: &str) -> u8 {
    fn text(code: &model::Code) -> String {
        code.iter().map(|p| p.text.as_str()).collect()
    }
    fn print(d: &Decl, indent: &str) {
        let block = |s: &str| s.lines().map(|l| format!("{indent}{l}\n")).collect::<String>();
        print!("{}", block(&text(&d.code)));
        for (w, c) in d.requires.iter().map(|c| ("requires", c)).chain(d.ensures.iter().map(|c| ("ensures", c))).chain(d.invariants.iter().map(|c| ("invariant", c))) {
            println!("{indent}  {w} {}", text(c));
        }
        if !d.needs.is_empty() {
            println!("{indent}  needs {}", d.needs.iter().map(|n| n.0.as_str()).collect::<Vec<_>>().join(", "));
        }
        if !d.doc.is_empty() {
            print!("{}", block(&d.doc).lines().map(|l| format!("    {l}\n")).collect::<String>());
        }
    }
    fn full(d: &Decl) {
        print(d, "");
        for m in &d.members {
            let doc = html::summary(&m.doc);
            let doc = if doc.is_empty() { doc } else { format!("  // {doc}") };
            println!("  {}{doc}", text(&m.code));
        }
        for m in &d.methods {
            println!();
            print(m, "  ");
        }
    }
    let mut found = 0;
    for m in &docs.modules {
        if m.name == name {
            println!("module {}\n\n{}\n", m.name, m.doc);
            for d in &m.decls {
                println!("{}  {}", text(&d.code).replace('\n', " "), html::summary(&d.doc));
                for x in &d.methods {
                    println!("  {}  {}", text(&x.code).replace('\n', " "), html::summary(&x.doc));
                }
            }
            return 0;
        }
        let rest = name.strip_prefix(&format!("{}.", m.name)).unwrap_or(name);
        for d in &m.decls {
            if d.anchor == rest {
                full(d);
                found += 1;
            } else if let Some(x) = d.methods.iter().find(|x| x.anchor == rest || (d.kind == Kind::Impl && x.name == rest)) {
                print(x, "");
                found += 1;
            } else if let Some(mm) = d.members.iter().find(|mm| mm.anchor == rest) {
                println!("{}\n    {}", text(&mm.code), mm.doc);
                found += 1;
            }
        }
    }
    if found == 0 {
        eprintln!("error: nothing is documented as `{name}` (try `--private`, or a full name such as `std.path.Path.join`)");
    }
    u8::from(found == 0)
}

fn write_site(files: &[(String, String)], dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir.join("assets"))?;
    for (name, text) in files {
        std::fs::write(dir.join(name), text)?;
    }
    Ok(())
}

pub fn main(args: &[String]) -> u8 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return 0;
    }
    let (o, mut input) = match options(args).and_then(|o| collect(&o).map(|i| (o, i))) {
        Ok(x) => x,
        Err(e) => {
            eprint!("{e}");
            return 1;
        }
    };
    // In a single file nothing need be `pub`, and `--check` must not pass over a sample.
    let file_only = !o.std && !o.targets.is_empty() && o.targets.iter().all(|t| Path::new(t).is_file());
    let docs = model::build(std::mem::take(&mut input.sources), o.private || o.check && file_only);
    if let Some(name) = &o.show {
        return show(&docs, name);
    }
    if o.check {
        return check_samples(&input, &docs);
    }
    if o.missing {
        for p in &input.named {
            let (missing, total) = model::missing(&docs, p);
            for m in &missing {
                println!("{m}");
            }
            println!("{p}: {} of {total} public functions and methods are documented", total - missing.len());
        }
        return 0;
    }
    if o.json {
        println!("{}", json::of(&docs));
        return 0;
    }
    let dir = o.out.clone().unwrap_or_else(|| {
        let base = o.targets.first().map(Path::new).filter(|p| p.is_dir()).unwrap_or(Path::new("."));
        base.join(".mizan-cache").join("doc")
    });
    let files = html::render(&docs, &input.about, o.home.as_deref());
    if let Err(e) = write_site(&files, &dir) {
        eprintln!("error: cannot write to {}: {e}", dir.display());
        return 1;
    }
    println!("documented {} module(s): {}", docs.modules.len(), dir.join("index.html").display());
    0
}
