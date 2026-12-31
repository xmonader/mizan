//! `mizan audit [project]`: the trust base of a project. Lists every trusted package and
//! module, every foreign function with the contract `mizan prove` assumes for it, `--unchecked`
//! usage, and the capability kinds each dependency uses and is allowed.
use mizan_syntax::ast::{CShape, CSource, MemKind, MemOp};
use mizan_syntax::ast::ItemKind;
use mizan_syntax::SourceMap;
use std::fmt::Write as _;
use std::path::Path;

pub fn main(args: &[String]) -> u8 {
    let dir = match args {
        [] => ".",
        [d] if !d.starts_with('-') => d.as_str(),
        _ => {
            eprintln!("usage: mizan audit [project]");
            return 1;
        }
    };
    let mut sm = SourceMap::default();
    match report(&mut sm, Path::new(dir)) {
        Ok(s) => {
            print!("{s}");
            0
        }
        Err(d) => {
            for x in &d {
                eprint!("{}", x.render(&sm));
            }
            eprintln!("{} error(s)", d.len());
            1
        }
    }
}

/// The audit report of the project in `dir`.
pub fn report(sm: &mut SourceMap, dir: &Path) -> Result<String, Vec<mizan_syntax::Diagnostic>> {
    let graph = mizan_check::pkg::resolve(sm, dir, mizan_check::pkg::Mode::Auto)?;
    let (project, diags) = mizan_check::project::load(sm, dir);
    if !diags.is_empty() {
        return Err(diags);
    }
    let root = graph.root();
    let mut o = String::new();
    let _ = writeln!(o, "audit: {} {}", root.name, root.version);
    let pkg_of = |p: &str| if p == root.name { "(root)".to_string() } else { p.to_string() };
    o.push_str("\ntrusted packages:\n");
    let mut any = false;
    for p in graph.packages.iter().filter(|p| p.manifest.trusted) {
        any = true;
        let src = if p.name == root.name { "root".to_string() } else { p.source.clone() };
        let _ = writeln!(o, "  {} {} ({src})", p.name, p.version);
    }
    if !any {
        o.push_str("  none\n");
    }
    o.push_str("\ntrusted modules:\n");
    any = false;
    for ((m, name), pkg) in project.modules.iter().zip(&project.names).zip(&project.packages) {
        if m.trusted {
            any = true;
            let _ = writeln!(o, "  {name} in {}", pkg_of(pkg));
        }
    }
    if !any {
        o.push_str("  none\n");
    }
    o.push_str("\nforeign functions (contracts assumed by `mizan prove`, checked at run time):\n");
    any = false;
    for (m, name) in project.modules.iter().zip(&project.names) {
        for it in &m.items {
            let ItemKind::Fn(f) = &it.kind else { continue };
            let (Some(lib), Some(sig)) = (&f.foreign, f.cabi.as_deref()) else { continue };
            // What reads and writes the memory of a struct is listed with the structs.
            if sig.memory.is_some() {
                continue;
            }
            any = true;
            // A function that passes structs by value is listed as it is declared.
            let source = f.name.strip_suffix("__byvalue");
            let wrapper = source.and_then(|n| {
                m.items.iter().find_map(|it| match &it.kind {
                    ItemKind::Fn(w) if w.name == n => Some(w),
                    _ => None,
                })
            });
            let f_name = source.unwrap_or(&f.name);
            let (requires, ensures) = wrapper.map_or((&f.requires, &f.ensures), |w| (&w.requires, &w.ensures));
            let mut by_value_result = None;
            // The C parameters as declared: `out` and lengths change what may be written where.
            let mut ps: Vec<String> = sig.params.iter().filter(|p| !matches!(&p.shape, CShape::Result(_))).map(|p| {
                let t = sm.snippet(p.ty.span);
                match p.source {
                    CSource::Out => format!("out {}: {t}", p.name),
                    CSource::Len(i) => format!("{}: {t} = len({})", p.name, f.params.get(i).map_or("?", |x| x.name.as_str())),
                    CSource::Arg(_) => format!("{}: {t}", p.name),
                }
            }).collect();
            if let Some(CShape::Result(s)) = sig.params.first().map(|p| &p.shape) {
                by_value_result = Some(s.name.clone());
            }
            if let Some(at) = sig.variadic {
                ps.insert(at.min(ps.len()), "...".into());
            }
            let ret = by_value_result.map(|s| format!(" -> {s}")).or_else(|| sig.ret.as_ref().map(|t| format!(" -> {}", sm.snippet(t.span)))).unwrap_or_default();
            let sym = f.symbol.as_ref().filter(|s| *s != f_name).map(|s| format!(", symbol \"{s}\"")).unwrap_or_default();
            let _ = writeln!(o, "  {name}.{f_name}({}){ret}  [C, lib \"{lib}\"{sym}]", ps.join(", "));
            for r in requires {
                let _ = writeln!(o, "    requires {}", sm.snippet(r.span));
            }
            for e in ensures {
                let _ = writeln!(o, "    ensures {}", sm.snippet(e.span));
            }
            if requires.is_empty() && ensures.is_empty() {
                o.push_str("    no contract: nothing is assumed or checked\n");
            }
        }
    }
    if !any {
        o.push_str("  none\n");
    }
    let (mut structs, mut callbacks) = (Vec::new(), std::collections::BTreeSet::new());
    for (m, name) in project.modules.iter().zip(&project.names) {
        for it in &m.items {
            let ItemKind::Fn(f) = &it.kind else { continue };
            let Some(sig) = f.cabi.as_deref() else { continue };
            if let Some(MemOp::Struct { of, kind: MemKind::New }) = sig.memory.as_deref() {
                let checked = of.header.as_ref().map_or("not checked: the block names no header".to_string(), |h| format!("checked against {h} when built"));
                structs.push(format!("  {name}.{} = {}  [{checked}]\n", of.name, of.c_name));
            }
            for p in sig.params.iter().filter(|_| sig.memory.is_none()) {
                if let CShape::Callback(c) | CShape::Kept(c) = &p.shape {
                    let kept = if matches!(p.shape, CShape::Kept(_)) { "kept by C" } else { "during the call" };
                    callbacks.insert(format!("  {name}.{}, {kept}\n", c.name));
                }
            }
        }
    }
    if !structs.is_empty() {
        o.push_str("\nforeign structs:\n");
        structs.iter().for_each(|c| o.push_str(c));
    }
    if !callbacks.is_empty() {
        o.push_str("\ncallbacks from C (its signature is not checked):\n");
        callbacks.iter().for_each(|c| o.push_str(c));
    }
    let constants: Vec<String> = project.modules.iter().zip(&project.names).flat_map(|(m, name)| {
        m.items.iter().filter_map(move |it| {
            let ItemKind::Fn(f) = &it.kind else { return None };
            let (None, Some(sig), Some(body)) = (&f.foreign, f.cabi.as_deref(), &f.body) else { return None };
            let checked = sig.header.as_ref().map_or("not checked: the block names no header".to_string(), |h| format!("checked against {h} when built"));
            Some(format!("  {name}.{} = {}  [{checked}]\n", f.name, mizan_check::ffi::const_value(body)?))
        })
    }).collect();
    if !constants.is_empty() {
        o.push_str("\nforeign constants:\n");
        constants.iter().for_each(|c| o.push_str(c));
    }
    o.push_str("\nexported functions:\n");
    any = false;
    for (m, name) in project.modules.iter().zip(&project.names) {
        for it in &m.items {
            if let ItemKind::Fn(f) = &it.kind {
                if let Some(abi) = &f.export {
                    any = true;
                    let _ = writeln!(o, "  {name}.{} as \"{abi}\"", f.name);
                }
            }
        }
    }
    if !any {
        o.push_str("  none\n");
    }
    o.push_str("\n--unchecked usage:\n  none (no `--unchecked` build mode exists yet; every contract is checked at run time)\n");
    o.push_str("\ncapabilities per dependency:\n");
    any = false;
    for p in &graph.packages {
        for d in &p.manifest.dependencies {
            let Some(dp) = graph.get(&d.name) else { continue };
            any = true;
            let list = |v: &[String]| if v.is_empty() { "none".to_string() } else { v.join(", ") };
            let _ = writeln!(o, "  {} -> {}: uses [{}], allowed [{}]{}", pkg_of(&p.name), d.name, list(&dp.manifest.uses), list(&d.allow), if dp.manifest.trusted { ", trusted" } else { "" });
        }
    }
    if !any {
        o.push_str("  none\n");
    }
    Ok(o)
}
