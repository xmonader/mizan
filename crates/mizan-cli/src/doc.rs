//! `mizan doc` (API documentation) and `mizan test --doc` (doc tests), docs/tooling.md.
use crate::testrun;
use mizan_doc::doctest::{self, Example};
use mizan_doc::html::Chrome;
use mizan_doc::{DocModule, Options};
use mizan_syntax::ast::{ItemKind, Module};
use mizan_syntax::{Diagnostic, SourceMap};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const USAGE: &str = "usage:
  mizan doc <file.mz|project> [-o DIR] [--format html|markdown] [--private]
                                   API docs from doc comments (default DIR: target/doc)
  mizan doc --std [-o DIR] [--format html|markdown]
                                   the standard library reference
  mizan doc --site SITE [--check]  regenerate the website's std/, reference/ and guide/ pages
                                   from the sources and docs/ (--check: fail if they differ)";

const REPO: &str = "https://github.com/xmonader/mizan/blob/main/";

pub fn main(args: &[String]) -> u8 {
    let (mut out, mut format, mut private, mut std_lib, mut site, mut check, mut target) = (None, "html".to_string(), false, false, None, false, None);
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next = args.get(i + 1).cloned();
        match a {
            "-o" | "--out" if next.is_some() => {
                out = next.map(PathBuf::from);
                i += 1;
            }
            "--format" if next.is_some() => {
                format = next.unwrap();
                i += 1;
            }
            "--site" if next.is_some() => {
                site = next.map(PathBuf::from);
                i += 1;
            }
            "--private" => private = true,
            "--std" => std_lib = true,
            "--check" => check = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            _ if !a.starts_with('-') && target.is_none() => target = Some(a.to_string()),
            _ => {
                eprintln!("error: unexpected argument `{a}`\n{USAGE}");
                return 1;
            }
        }
        i += 1;
    }
    if format != "html" && format != "markdown" {
        eprintln!("error: `--format` is `html` or `markdown`, not `{format}`");
        return 1;
    }
    if let Some(s) = site {
        return site_pages(&s, check);
    }
    let opts = Options { private, all_methods: false };
    let (mods, title, sources): (Vec<DocModule>, String, bool) = if std_lib {
        (std_docs(Options { all_methods: true, ..opts }), "Mizan standard library".into(), true)
    } else {
        let Some(t) = target else {
            eprintln!("{USAGE}");
            return 1;
        };
        match user_docs(&t, opts) {
            Ok(m) => (m, format!("{t} API"), false),
            Err(code) => return code,
        }
    };
    if format == "markdown" {
        let md = mizan_doc::markdown(&mods);
        match out {
            None => print!("{md}"),
            Some(d) => {
                let path = if d.extension().is_some_and(|e| e == "md") { d } else { d.join("api.md") };
                if let Some(p) = path.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                if let Err(e) = std::fs::write(&path, md) {
                    eprintln!("error: cannot write {}: {e}", path.display());
                    return 1;
                }
                println!("wrote {}", path.display());
            }
        }
        return 0;
    }
    let dir = out.unwrap_or_else(|| PathBuf::from("target/doc"));
    let ch = Chrome { root: String::new(), site: false, current: "Std" };
    let mut files: Vec<(PathBuf, String)> = vec![(dir.join("style.css"), mizan_doc::html::STYLE.to_string())];
    for m in &mods {
        let src = sources.then(|| std_source_link(&m.name)).flatten();
        files.push((dir.join(m.page()), mizan_doc::html::module_page(&ch, m, private, src.as_deref())));
    }
    files.push((dir.join("index.html"), mizan_doc::html::index_page(&ch, &title, "Modules and their public items, from doc comments.", &[], &mods)));
    if let Err(e) = write_all(&files) {
        eprintln!("error: {e}");
        return 1;
    }
    let n: usize = mods.iter().map(|m| m.items.len()).sum();
    println!("documented {} module(s), {n} item(s): {}", mods.len(), dir.join("index.html").display());
    0
}

fn write_all(files: &[(PathBuf, String)]) -> Result<(), String> {
    for (p, s) in files {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("cannot create {}: {e}", d.display()))?;
        }
        std::fs::write(p, s).map_err(|e| format!("cannot write {}: {e}", p.display()))?;
    }
    Ok(())
}

fn render_diags(sm: &SourceMap, diags: &[Diagnostic]) {
    for d in diags {
        eprint!("{}", d.render(sm));
    }
    eprintln!("{} error(s)", diags.len());
}

/// The modules of a file or project, parsed (not checked: docs do not need a program that
/// type-checks).
fn load(target: &str, sm: &mut SourceMap) -> Result<(Vec<Module>, Vec<String>), u8> {
    let p = Path::new(target);
    if p.is_dir() {
        let (proj, diags) = mizan_check::project::load(sm, p);
        if !diags.is_empty() {
            render_diags(sm, &diags);
            return Err(1);
        }
        let root = proj.manifest.name.clone();
        let keep: Vec<String> = proj.packages.clone().into_iter().map(|k| if k == root { "user".into() } else { k }).collect();
        Ok((proj.modules, keep))
    } else {
        let src = std::fs::read_to_string(p).map_err(|e| {
            eprintln!("error: cannot read {target}: {e}");
            1u8
        })?;
        let (mods, diags) = mizan_check::parse_program(sm, target, &src);
        if !diags.is_empty() {
            render_diags(sm, &diags);
            return Err(1);
        }
        let keep = (0..mods.len()).map(|i| if i == 1 { "user".to_string() } else { String::new() }).collect();
        Ok((mods, keep))
    }
}

fn user_docs(target: &str, opts: Options) -> Result<Vec<DocModule>, u8> {
    let mut sm = SourceMap::default();
    let (mods, keep) = load(target, &mut sm)?;
    let mut docs = mizan_doc::document(&mods, &sm, opts, &|i, m| keep.get(i).is_some_and(|k| k == "user") && !m.items.is_empty());
    docs.sort_by(|a, b| (a.name != "main", &a.name).cmp(&(b.name != "main", &b.name)));
    Ok(docs)
}

/// Every Mizan-written std module, documented from its source.
fn std_docs(opts: Options) -> Vec<DocModule> {
    let mut sm = SourceMap::default();
    let mut out = Vec::new();
    let mut next = 0;
    for (name, src) in mizan_check::STD_SOURCES {
        let f = sm.add(&format!("<{name}>"), src);
        let (m, _) = mizan_syntax::parse_file(f, src, &mut next);
        out.push(mizan_doc::document_module(&m, f, &sm, opts));
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn std_source_link(module: &str) -> Option<String> {
    let file = module.strip_prefix("std.")?;
    Some(format!("{REPO}crates/mizan-check/src/std/{file}.mz"))
}

// ===== the website =====

/// Link targets of the docs pages, from the Markdown sources' point of view: `dir` is the
/// docs subdirectory the page comes from (`reference`, `guide`, or empty for docs/ itself).
fn site_link(dir: &str, target: &str) -> String {
    if target.starts_with("http://") || target.starts_with("https://") || target.starts_with('#') || target.starts_with("mailto:") {
        return target.to_string();
    }
    let (path, frag) = match target.split_once('#') {
        Some((p, f)) => (p, format!("#{f}")),
        None => (target, String::new()),
    };
    // Resolve against docs/<dir>/.
    let mut parts: Vec<&str> = if dir.is_empty() { vec!["docs"] } else { vec!["docs", dir] };
    for seg in path.split('/') {
        match seg {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            s => parts.push(s),
        }
    }
    let full = parts.join("/");
    let up = "../";
    let published = |sub: &str, file: &str| {
        let stem = file.trim_end_matches(".md");
        format!("{up}{sub}/{}.html{frag}", if stem == "README" { "index" } else { stem })
    };
    if let Some(f) = full.strip_prefix("docs/reference/") {
        if f.ends_with(".md") && !f.contains('/') {
            return published("reference", f);
        }
    }
    if let Some(f) = full.strip_prefix("docs/guide/") {
        if f.ends_with(".md") && !f.contains('/') {
            return published("guide", f);
        }
    }
    if full == "docs/stdlib.md" {
        return format!("{up}std/core.html{frag}");
    }
    if full == "docs/tooling.md" {
        return format!("{up}guide/tooling.html{frag}");
    }
    format!("{REPO}{full}{frag}")
}

/// Regenerate (or, with `check`, compare) the website's generated pages.
fn site_pages(site: &Path, check: bool) -> u8 {
    let docs = site.parent().map(|p| p.join("docs")).unwrap_or_else(|| PathBuf::from("docs"));
    let mut files: Vec<(PathBuf, String)> = Vec::new();
    // std/
    let ch = Chrome { root: "../".into(), site: true, current: "Std" };
    let mods = std_docs(Options { private: false, all_methods: true });
    for m in &mods {
        files.push((site.join("std").join(m.page()), mizan_doc::html::module_page(&ch, m, false, std_source_link(&m.name).as_deref())));
    }
    match std::fs::read_to_string(docs.join("stdlib.md")) {
        Ok(src) => files.push((site.join("std/core.html"), mizan_doc::html::markdown_page(&ch, &src, &|t| site_link("", t)))),
        Err(e) => {
            eprintln!("error: cannot read {}: {e}", docs.join("stdlib.md").display());
            return 1;
        }
    }
    let extra = vec![("core.html".to_string(), "Built-in types and the library overview".to_string(), "String, List, Map, Set, numbers, capabilities, test fakes, and which backends run each.".to_string())];
    files.push((site.join("std/index.html"), mizan_doc::html::index_page(&ch, "Standard library reference", "Generated with <code>mizan doc --std</code> from the doc comments of the standard modules written in Mizan, and from docs/stdlib.md for the built-in types.", &extra, &mods)));
    // reference/ and guide/
    for (sub, current) in [("reference", "Reference"), ("guide", "Guides")] {
        let ch = Chrome { root: "../".into(), site: true, current };
        let dir = docs.join(sub);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            eprintln!("error: cannot read {}", dir.display());
            return 1;
        };
        let mut mds: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
        mds.sort();
        for p in mds {
            let src = std::fs::read_to_string(&p).unwrap_or_default();
            let name = p.file_stem().unwrap().to_string_lossy().replace("README", "index");
            files.push((site.join(sub).join(format!("{name}.html")), mizan_doc::html::markdown_page(&ch, &src, &|t| site_link(sub, t))));
        }
    }
    // docs/tooling.md is published with the guides.
    match std::fs::read_to_string(docs.join("tooling.md")) {
        Ok(src) => {
            let ch = Chrome { root: "../".into(), site: true, current: "Guides" };
            files.push((site.join("guide/tooling.html"), mizan_doc::html::markdown_page(&ch, &src, &|t| site_link("", t))));
        }
        Err(e) => {
            eprintln!("error: cannot read {}: {e}", docs.join("tooling.md").display());
            return 1;
        }
    }
    if check {
        let mut stale = Vec::new();
        for (p, s) in &files {
            if std::fs::read_to_string(p).ok().as_deref() != Some(s.as_str()) {
                stale.push(p.display().to_string());
            }
        }
        for (dir, ext) in [("std", "html"), ("reference", "html"), ("guide", "html")] {
            if let Ok(rd) = std::fs::read_dir(site.join(dir)) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.extension().is_some_and(|x| x == ext) && !files.iter().any(|(q, _)| *q == p) {
                        stale.push(format!("{} (no source; delete it)", p.display()));
                    }
                }
            }
        }
        if stale.is_empty() {
            println!("{} generated page(s) are up to date", files.len());
            return 0;
        }
        for s in &stale {
            println!("out of date: {s}");
        }
        eprintln!("run `mizan doc --site {}` to regenerate", site.display());
        return 1;
    }
    if let Err(e) = write_all(&files) {
        eprintln!("error: {e}");
        return 1;
    }
    println!("wrote {} page(s) under {}", files.len(), site.display());
    0
}

// ===== doc tests =====

/// Parse the examples of `text` into tests of `m` (file `fid`, named `name`). Returns the
/// examples with their test names.
fn inject(m: &mut Module, sm: &mut SourceMap, name: &str, text: &str, next: &mut u32, head: Option<&str>, o: &mut testrun::Opts) -> Vec<(Example, String)> {
    let exs = doctest::examples(text);
    let mut named = Vec::new();
    for ex in exs {
        let n = ex.test_name(name);
        if ex.has("ignore") {
            o.ignored.push(n);
            continue;
        }
        if ex.has("panics") {
            o.panics.insert(n.clone());
        }
        if ex.has("no_run") {
            o.check_only.insert(n.clone());
        }
        named.push((ex, n));
    }
    if named.is_empty() {
        return named;
    }
    let refs: Vec<(&Example, String)> = named.iter().map(|(e, n)| (e, n.clone())).collect();
    let vt = doctest::test_source(text.lines().count(), &refs, head);
    let vf = sm.add(name, &vt);
    let (vm, d) = mizan_syntax::parse_file(vf, &vt, next);
    for dg in d {
        // A syntax error in an example: the example fails, the others still run.
        if let Some((_, n)) = named.iter().find(|(e, _)| dg.span.line >= e.line && dg.span.line <= e.end) {
            o.pre_failed.push((n.clone(), dg.render(sm)));
        }
    }
    let bad: HashSet<String> = o.pre_failed.iter().map(|p| p.0.clone()).collect();
    for it in vm.items {
        if let ItemKind::Test(t) = &it.kind {
            if !bad.contains(&t.name) {
                m.items.push(it);
            }
        }
    }
    named.retain(|(_, n)| !bad.contains(n));
    named
}

/// Check `mods`; diagnostics inside an example fail that example (which is then removed and the
/// rest checked again). Returns the check output, or the exit code after printing other errors.
fn check_examples(mods: &mut [Module], sm: &SourceMap, named: &[(Example, String)], ex_files: &HashSet<u16>, o: &mut testrun::Opts, project: Option<&mizan_check::project::Project>) -> Result<mizan_check::CheckOutput, u8> {
    loop {
        let (info, diags) = match project {
            Some(p) => {
                let p2 = mizan_check::project::Project { manifest: p.manifest.clone(), modules: mods.to_vec(), names: p.names.clone(), packages: p.packages.clone() };
                mizan_check::project::check_project(&p2)
            }
            None => mizan_check::check(mods),
        };
        if diags.is_empty() {
            return Ok(info);
        }
        let mut failed: HashSet<String> = HashSet::new();
        let mut other = Vec::new();
        for d in diags {
            let hit = ex_files.contains(&d.span.file).then(|| named.iter().find(|(e, _)| d.span.line >= e.line && d.span.line <= e.end)).flatten();
            match hit {
                Some((_, n)) => {
                    if !o.pre_failed.iter().any(|p| &p.0 == n) {
                        o.pre_failed.push((n.clone(), d.render(sm)));
                    } else if let Some(p) = o.pre_failed.iter_mut().find(|p| &p.0 == n) {
                        p.1 += &d.render(sm);
                    }
                    failed.insert(n.clone());
                }
                None => other.push(d),
            }
        }
        if !other.is_empty() {
            render_diags(sm, &other);
            return Err(1);
        }
        for m in mods.iter_mut() {
            m.items.retain(|it| !matches!(&it.kind, ItemKind::Test(t) if failed.contains(&t.name)));
        }
    }
}

/// `mizan test --doc <file.mz|project|file.md|dir>...`.
pub fn test_main(targets: &[String], base: testrun::Opts) -> u8 {
    let mut code = 0;
    let mut md_files = Vec::new();
    let mut mz = Vec::new();
    for t in targets {
        let p = Path::new(t);
        if p.is_dir() && !p.join("mizan.toml").is_file() {
            let mut fs: Vec<PathBuf> = std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
            fs.sort();
            md_files.extend(fs.into_iter().filter(|f| f.extension().is_some_and(|x| x == "md")));
        } else if p.extension().is_some_and(|x| x == "md") {
            md_files.push(p.to_path_buf());
        } else if t == "std" {
            mz.push(None);
        } else {
            mz.push(Some(t.clone()));
        }
    }
    for t in mz {
        let r = match &t {
            Some(t) => doc_tests_of(t, &base),
            None => std_doc_tests(&base),
        };
        code = code.max(r);
    }
    if !md_files.is_empty() {
        code = code.max(markdown_tests(&md_files));
    }
    code
}

fn fresh_opts(base: &testrun::Opts) -> testrun::Opts {
    testrun::Opts { filters: base.filters.clone(), exact: base.exact, jobs: base.jobs, junit: base.junit.clone(), only: Some(HashSet::new()), ..Default::default() }
}

fn doc_tests_of(target: &str, base: &testrun::Opts) -> u8 {
    let mut sm = SourceMap::default();
    let mut o = fresh_opts(base);
    let mut next = 0x4000_0000;
    let p = Path::new(target);
    let (mut mods, project, named, ex_files) = if p.is_dir() {
        let (proj, diags) = mizan_check::project::load(&mut sm, p);
        if !diags.is_empty() {
            render_diags(&sm, &diags);
            return 1;
        }
        let mut mods = proj.modules.clone();
        let mut named = Vec::new();
        let mut ex_files = HashSet::new();
        for (i, m) in mods.iter_mut().enumerate() {
            if proj.packages[i] != proj.manifest.name {
                continue;
            }
            let Some(f) = m.items.first().map(|it| it.span.file) else { continue };
            let (name, text) = (sm.file(f).name.clone(), sm.file(f).text.clone());
            let before = sm.files.len();
            named.extend(inject(m, &mut sm, &name, &text, &mut next, None, &mut o));
            ex_files.extend((before..sm.files.len()).map(|k| k as u16));
        }
        (mods, Some(proj), named, ex_files)
    } else {
        let src = match std::fs::read_to_string(p) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: cannot read {target}: {e}");
                return 1;
            }
        };
        let (mut mods, diags) = mizan_check::parse_program(&mut sm, target, &src);
        if !diags.is_empty() {
            render_diags(&sm, &diags);
            return 1;
        }
        let before = sm.files.len();
        let named = inject(&mut mods[1], &mut sm, target, &src, &mut next, None, &mut o);
        let ex_files: HashSet<u16> = (before..sm.files.len()).map(|k| k as u16).collect();
        (mods, None, named, ex_files)
    };
    let _ = mizan_check::desugar::desugar(&mut mods, &mut next);
    let info = match check_examples(&mut mods, &sm, &named, &ex_files, &mut o, project.as_ref()) {
        Ok(i) => i,
        Err(c) => return c,
    };
    let only: HashSet<String> = named.iter().map(|(_, n)| n.clone()).filter(|n| base.filters.is_empty() || base.filters.iter().any(|f| n.contains(f.as_str()))).collect();
    o.only = Some(only);
    let mods = mizan_check::erase_ghost(&mods);
    testrun::run(&mods, &info, &sm, target, &o)
}

/// Doc tests of the standard library: each std module's examples run in a program that imports
/// its public items.
fn std_doc_tests(base: &testrun::Opts) -> u8 {
    let mut code = 0;
    let mut any = false;
    for (name, src) in mizan_check::STD_SOURCES {
        if doctest::examples(src).is_empty() {
            continue;
        }
        any = true;
        let mut sm = SourceMap::default();
        let mut next0 = 0;
        let f = sm.add("<doc>", src);
        let (m, _) = mizan_syntax::parse_file(f, src, &mut next0);
        let names: Vec<String> = m
            .items
            .iter()
            .filter(|it| it.is_pub)
            .filter_map(|it| match &it.kind {
                ItemKind::Fn(f) => Some(f.name.clone()),
                ItemKind::Record(r) => Some(r.name.clone()),
                ItemKind::Enum(e) => Some(e.name.clone()),
                ItemKind::Alias(a) => Some(a.name.clone()),
                ItemKind::Trait(t) => Some(t.name.clone()),
                ItemKind::Actor(a) => Some(a.name.clone()),
                _ => None,
            })
            .collect();
        let head = format!("import {name}.{{{}}}", names.join(", "));
        let file = format!("{name}.doc");
        let mut sm = SourceMap::default();
        let (mut mods, diags) = mizan_check::parse_program(&mut sm, &file, &format!("{head}\n"));
        if !diags.is_empty() {
            render_diags(&sm, &diags);
            return 1;
        }
        let mut o = fresh_opts(base);
        let mut next = 0x4000_0000;
        let before = sm.files.len();
        let named = inject(&mut mods[1], &mut sm, &format!("<{name}>"), src, &mut next, None, &mut o);
        let ex_files: HashSet<u16> = (before..sm.files.len()).map(|k| k as u16).collect();
        let _ = mizan_check::desugar::desugar(&mut mods, &mut next);
        let info = match check_examples(&mut mods, &sm, &named, &ex_files, &mut o, None) {
            Ok(i) => i,
            Err(c) => return c,
        };
        o.only = Some(named.iter().map(|(_, n)| n.clone()).collect());
        let mods = mizan_check::erase_ghost(&mods);
        println!("{name}:");
        code = code.max(testrun::run(&mods, &info, &sm, name, &o));
    }
    if !any {
        println!("0 passed, 0 failed, 0 skipped (no examples in the standard library's doc comments)");
    }
    code
}

/// Doc tests of Markdown files: each ```mizan fence is a program.
fn markdown_tests(files: &[PathBuf]) -> u8 {
    let (mut passed, mut failed, mut skipped) = (0, 0, 0);
    for path in files {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: cannot read {}: {e}", path.display());
                return 1;
            }
        };
        let name = path.display().to_string();
        let total = text.lines().count();
        for ex in doctest::markdown_examples(&text, &name) {
            let label = format!("{name}:{}", ex.line);
            if ex.has("ignore") {
                skipped += 1;
                println!("example {label} ... ignored");
                continue;
            }
            let src = doctest::program_source(total, &ex);
            match run_md_example(&name, &src, &ex) {
                Ok(Some(why)) => {
                    skipped += 1;
                    println!("example {label} ... skipped: {why}");
                }
                Ok(None) => {
                    passed += 1;
                    println!("example {label} ... ok");
                }
                Err(m) => {
                    failed += 1;
                    println!("example {label} ... FAILED");
                    for l in m.lines() {
                        println!("    {l}");
                    }
                }
            }
        }
    }
    println!("{passed} passed, {failed} failed, {skipped} skipped");
    u8::from(failed > 0)
}

/// `Ok(None)`: passed; `Ok(Some(why))`: skipped; `Err(msg)`: failed.
fn run_md_example(name: &str, src: &str, ex: &Example) -> Result<Option<String>, String> {
    let mut sm = SourceMap::default();
    let (mods, info, diags) = mizan_check::analyze(&mut sm, name, src);
    if ex.has("prove") {
        // `mizan prove`: every obligation proved, or exactly the failures `error=` names.
        if !diags.is_empty() {
            return Err(diags.iter().map(|d| d.render(&sm)).collect());
        }
        let o = mizan_verify::prove(&mods, &info, &sm, &mizan_verify::Options::new(mizan_verify::DEFAULT_RLIMIT, None));
        if o.diags.iter().any(|d| d.code == "M0900") {
            return Ok(Some("no SMT solver (z3 or cvc5)".into()));
        }
        let mut got: Vec<String> = o.diags.iter().map(|d| d.code.to_string()).collect();
        got.sort();
        got.dedup();
        let want = ex.errors().unwrap_or_default();
        let shown: String = o.diags.iter().map(|d| d.render(&sm)).collect();
        if got != want || (want.is_empty() && !o.ok()) {
            return Err(format!("`mizan prove`: expected {}, got {}: {}\n{shown}", if want.is_empty() { "every obligation proved".into() } else { want.join(", ") }, if got.is_empty() { "no failures".into() } else { got.join(", ") }, o.summary()));
        }
        return Ok(None);
    }
    if let Some(want) = ex.errors() {
        let mut got: Vec<String> = diags.iter().map(|d| d.code.to_string()).collect();
        got.sort();
        got.dedup();
        let mut want = want;
        want.dedup();
        if got == want {
            return Ok(None);
        }
        let shown: String = diags.iter().map(|d| d.render(&sm)).collect();
        return Err(format!("expected {}, got {}\n{shown}", want.join(", "), if got.is_empty() { "no diagnostics".into() } else { got.join(", ") }));
    }
    if !diags.is_empty() {
        return Err(diags.iter().map(|d| d.render(&sm)).collect());
    }
    if ex.has("no_run") {
        // Type-checked only: it reads real files, arguments or the network.
        return if ex.output.is_some() { Err("a `no_run` example cannot have an `output` block".into()) } else { Ok(None) };
    }
    let mods = mizan_check::erase_ghost(&mods);
    let buf = mizan_eval::SharedBuf::default();
    let mut it = mizan_eval::Interp::new(&mods, &info, &sm, Box::new(buf.clone()), Vec::new());
    if ex.has("test") {
        let mut fails = String::new();
        for r in it.run_tests() {
            if let Err(e) = r.result {
                fails += &format!("test {} failed:\n{e}", r.name);
            }
        }
        return if fails.is_empty() { Ok(None) } else { Err(fails) };
    }
    let has_main = mods.iter().any(|m| m.items.iter().any(|i| matches!(&i.kind, ItemKind::Fn(f) if f.name == "main")));
    if !has_main {
        return if ex.output.is_some() { Err("an example with an `output` block needs `main`".into()) } else { Ok(None) };
    }
    let r = it.run_main();
    let mut got = buf.text();
    let panicked = match r {
        Ok(None) => false,
        Ok(Some(e)) => {
            got += &format!("error: main returned Err({e})\n");
            false
        }
        Err(p) => {
            got += &p.render(&sm);
            true
        }
    };
    if panicked != ex.has("panics") {
        return Err(if panicked { format!("the program panicked:\n{got}") } else { "the program was expected to panic, and it did not".into() });
    }
    if let Some(want) = &ex.output {
        if *want != got {
            return Err(format!("output differs\n--- expected\n{want}--- got\n{got}"));
        }
    }
    Ok(None)
}
