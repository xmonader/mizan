//! Line and branch coverage for `mizan test --coverage` (docs/tooling.md).
//!
//! A line is executable when a statement, an expression body of a function, lambda or match arm
//! starts on it. A branch point is an `if` (then, else), a `match` (one branch per arm), a
//! `while` (another iteration, exit) or a `for` (at least one iteration, none). Test blocks and
//! the standard library are not measured.
use mizan_eval::value::Env;
use mizan_eval::Hook;
use mizan_syntax::ast::{visit, ExprKind, ItemKind, Module, NodeId};
use mizan_syntax::{SourceMap, Span};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

#[derive(Default, Clone)]
pub struct Opts {
    pub on: bool,
    pub html: Option<PathBuf>,
    pub lcov: Option<PathBuf>,
}

/// What ran: hit counts of (file, line) and of (branch point, arm).
#[derive(Default)]
pub struct Coverage {
    pub lines: HashMap<(u16, u32), u64>,
    pub branches: HashMap<(NodeId, usize), u64>,
}

impl Coverage {
    pub fn merge(all: Vec<Coverage>) -> Coverage {
        let mut c = Coverage::default();
        for x in all {
            for (k, v) in x.lines {
                *c.lines.entry(k).or_default() += v;
            }
            for (k, v) in x.branches {
                *c.branches.entry(k).or_default() += v;
            }
        }
        c
    }
}

impl<'a> Hook<'a> for Coverage {
    fn line(&mut self, span: Span, _env: &Env<'a>, _task: usize, _depth: usize) {
        *self.lines.entry((span.file, span.line)).or_default() += 1;
    }
    fn branch(&mut self, id: NodeId, arm: usize) {
        *self.branches.entry((id, arm)).or_default() += 1;
    }
}

pub struct Branch {
    pub id: NodeId,
    pub line: u32,
    pub arms: usize,
    pub what: &'static str,
}

#[derive(Default)]
pub struct FilePlan {
    pub lines: BTreeSet<u32>,
    pub branches: Vec<Branch>,
}

/// The executable lines and branch points of the program's own files (not the prelude, the
/// standard library or tests).
pub type Plan = BTreeMap<u16, FilePlan>;

pub fn plan(mods: &[Module], sm: &SourceMap) -> Plan {
    let mut p: Plan = BTreeMap::new();
    let own = |f: u16| !sm.file(f).name.starts_with('<');
    let add_expr = |e: &mizan_syntax::ast::Expr, p: &mut Plan| {
        visit(e, &mut |x| {
            if !own(x.span.file) {
                return;
            }
            let fp = p.entry(x.span.file).or_default();
            match &x.kind {
                ExprKind::Block(ss) => {
                    for s in ss {
                        fp.lines.insert(s.span.line);
                    }
                }
                ExprKind::Match { arms, .. } => {
                    for a in arms {
                        if !matches!(a.body.kind, ExprKind::Block(_)) {
                            fp.lines.insert(a.body.span.line);
                        }
                    }
                    fp.branches.push(Branch { id: x.id, line: x.span.line, arms: arms.len(), what: "match" });
                }
                ExprKind::If { .. } => fp.branches.push(Branch { id: x.id, line: x.span.line, arms: 2, what: "if" }),
                ExprKind::While { .. } => fp.branches.push(Branch { id: x.id, line: x.span.line, arms: 2, what: "while" }),
                ExprKind::For { .. } => fp.branches.push(Branch { id: x.id, line: x.span.line, arms: 2, what: "for" }),
                ExprKind::Lambda { body, .. } if !matches!(body.kind, ExprKind::Block(_)) => {
                    fp.lines.insert(body.span.line);
                }
                _ => {}
            }
        });
    };
    let mut fns: Vec<&mizan_syntax::ast::FnDecl> = Vec::new();
    for m in mods {
        for it in &m.items {
            let kind = match &it.kind {
                ItemKind::Attr { item, .. } => &item.kind,
                k => k,
            };
            match kind {
                ItemKind::Fn(f) => fns.push(f),
                ItemKind::Impl(im) => fns.extend(im.methods.iter()),
                ItemKind::Actor(a) => fns.extend(a.handlers.iter()),
                ItemKind::Record(r) => {
                    if let Some(d) = &r.drop {
                        add_expr(d, &mut p);
                    }
                }
                _ => {}
            }
        }
    }
    for f in fns {
        let Some(b) = &f.body else { continue };
        if f.foreign.is_some() {
            continue;
        }
        if f.expr_body && own(b.span.file) {
            p.entry(b.span.file).or_default().lines.insert(b.span.line);
        }
        add_expr(b, &mut p);
    }
    for fp in p.values_mut() {
        fp.branches.sort_by_key(|b| (b.line, b.id));
    }
    p
}

struct FileStat {
    name: String,
    lines: (usize, usize),
    branches: (usize, usize),
}

fn pct(a: usize, b: usize) -> String {
    if b == 0 {
        "-".into()
    } else {
        format!("{:.1}%", 100.0 * a as f64 / b as f64)
    }
}

/// Print the summary and write the reports asked for. Returns 1 when a report cannot be written.
pub fn report(plan: &Plan, c: &Coverage, sm: &SourceMap, o: &Opts) -> u8 {
    let mut stats = Vec::new();
    for (&f, fp) in plan {
        let hit = fp.lines.iter().filter(|l| c.lines.get(&(f, **l)).copied().unwrap_or(0) > 0).count();
        let arms: usize = fp.branches.iter().map(|b| b.arms).sum();
        let taken: usize = fp.branches.iter().map(|b| (0..b.arms).filter(|a| c.branches.get(&(b.id, *a)).copied().unwrap_or(0) > 0).count()).sum();
        stats.push(FileStat { name: sm.file(f).name.clone(), lines: (hit, fp.lines.len()), branches: (taken, arms) });
    }
    let w = stats.iter().map(|s| s.name.len()).max().unwrap_or(4).max(5);
    eprintln!("coverage:");
    eprintln!("  {:w$}  {:>15}  {:>15}", "file", "lines", "branches");
    let (mut lh, mut lt, mut bh, mut bt) = (0, 0, 0, 0);
    for s in &stats {
        eprintln!("  {:w$}  {:>15}  {:>15}", s.name, format!("{}/{} {}", s.lines.0, s.lines.1, pct(s.lines.0, s.lines.1)), format!("{}/{} {}", s.branches.0, s.branches.1, pct(s.branches.0, s.branches.1)));
        lh += s.lines.0;
        lt += s.lines.1;
        bh += s.branches.0;
        bt += s.branches.1;
    }
    eprintln!("  {:w$}  {:>15}  {:>15}", "total", format!("{lh}/{lt} {}", pct(lh, lt)), format!("{bh}/{bt} {}", pct(bh, bt)));
    if let Some(path) = &o.lcov {
        let mut s = String::from("TN:\n");
        for (&f, fp) in plan {
            s += &format!("SF:{}\n", sm.file(f).name);
            for (bi, b) in fp.branches.iter().enumerate() {
                let any = (0..b.arms).any(|a| c.branches.contains_key(&(b.id, a)));
                for a in 0..b.arms {
                    let n = c.branches.get(&(b.id, a)).copied().unwrap_or(0);
                    s += &format!("BRDA:{},{bi},{a},{}\n", b.line, if any || n > 0 { n.to_string() } else { "-".into() });
                }
            }
            let arms: usize = fp.branches.iter().map(|b| b.arms).sum();
            let taken: usize = fp.branches.iter().map(|b| (0..b.arms).filter(|a| c.branches.get(&(b.id, *a)).copied().unwrap_or(0) > 0).count()).sum();
            s += &format!("BRF:{arms}\nBRH:{taken}\n");
            for l in &fp.lines {
                s += &format!("DA:{l},{}\n", c.lines.get(&(f, *l)).copied().unwrap_or(0));
            }
            let hit = fp.lines.iter().filter(|l| c.lines.get(&(f, **l)).copied().unwrap_or(0) > 0).count();
            s += &format!("LF:{}\nLH:{hit}\nend_of_record\n", fp.lines.len());
        }
        if let Err(e) = std::fs::write(path, s) {
            eprintln!("error: cannot write {}: {e}", path.display());
            return 1;
        }
        eprintln!("lcov report: {}", path.display());
    }
    if let Some(dir) = &o.html {
        if let Err(e) = html(dir, plan, c, sm, &stats) {
            eprintln!("error: cannot write the coverage report to {}: {e}", dir.display());
            return 1;
        }
        eprintln!("HTML report: {}", dir.join("index.html").display());
    }
    0
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

const CSS: &str = "body{font:14px/1.45 system-ui,sans-serif;margin:2rem;color:#1d2433}table{border-collapse:collapse}td,th{padding:.25rem .75rem;border-bottom:1px solid #dde;text-align:left}td.n{text-align:right;font-variant-numeric:tabular-nums}pre{font:13px/1.5 ui-monospace,monospace;margin:0}.l{display:block;white-space:pre}.hit{background:#e3f6e8}.miss{background:#fde4e4}.part{background:#fff3cd}.ln,.ct{display:inline-block;width:4.5em;color:#778;text-align:right;margin-right:1em;user-select:none}.ct{width:6em}";

fn html(dir: &std::path::Path, plan: &Plan, c: &Coverage, sm: &SourceMap, stats: &[FileStat]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let page_of = |name: &str| -> String { format!("{}.html", name.trim_start_matches("./").replace(['/', '\\', '.', ':'], "_")) };
    let mut idx = format!("<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>Coverage</title><style>{CSS}</style></head><body>\n<h1>Coverage</h1>\n<table><thead><tr><th>File</th><th>Lines</th><th></th><th>Branches</th><th></th></tr></thead><tbody>\n");
    for s in stats {
        idx += &format!(
            "<tr><td><a href=\"{}\">{}</a></td><td class=\"n\">{}/{}</td><td class=\"n\">{}</td><td class=\"n\">{}/{}</td><td class=\"n\">{}</td></tr>\n",
            esc(&page_of(&s.name)),
            esc(&s.name),
            s.lines.0,
            s.lines.1,
            pct(s.lines.0, s.lines.1),
            s.branches.0,
            s.branches.1,
            pct(s.branches.0, s.branches.1)
        );
    }
    idx += "</tbody></table>\n<p>Green: run. Red: never run. Yellow: a branch on this line was never taken.</p>\n</body></html>\n";
    std::fs::write(dir.join("index.html"), idx)?;
    for (&f, fp) in plan {
        let sf = sm.file(f);
        let mut partial: HashMap<u32, Vec<String>> = HashMap::new();
        for b in &fp.branches {
            let missed: Vec<usize> = (0..b.arms).filter(|a| c.branches.get(&(b.id, *a)).copied().unwrap_or(0) == 0).collect();
            if !missed.is_empty() {
                let names: Vec<String> = missed
                    .iter()
                    .map(|a| match (b.what, a) {
                        ("if", 0) => "then".into(),
                        ("if", _) => "else".into(),
                        ("while", 0) | ("for", 0) => "loop body".into(),
                        ("while", _) => "loop exit".into(),
                        ("for", _) => "no iterations".into(),
                        (_, a) => format!("arm {}", a + 1),
                    })
                    .collect();
                partial.entry(b.line).or_default().push(format!("{}: {} not taken", b.what, names.join(", ")));
            }
        }
        let mut body = format!("<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>{0}</title><style>{CSS}</style></head><body>\n<p><a href=\"index.html\">Coverage</a></p>\n<h1>{0}</h1>\n<pre>", esc(&sf.name));
        for (i, l) in sf.text.lines().enumerate() {
            let n = i as u32 + 1;
            let count = c.lines.get(&(f, n)).copied().unwrap_or(0);
            let (cls, ct) = if fp.lines.contains(&n) {
                if count == 0 {
                    ("miss", "0".to_string())
                } else if partial.contains_key(&n) {
                    ("part", count.to_string())
                } else {
                    ("hit", count.to_string())
                }
            } else if partial.contains_key(&n) {
                ("part", String::new())
            } else {
                ("", String::new())
            };
            let title = partial.get(&n).map(|v| format!(" title=\"{}\"", esc(&v.join("; ")))).unwrap_or_default();
            body += &format!("<span class=\"l {cls}\"{title}><span class=\"ln\">{n}</span><span class=\"ct\">{ct}</span>{}</span>", esc(l));
        }
        body += "</pre>\n</body></html>\n";
        std::fs::write(dir.join(page_of(&sf.name)), body)?;
    }
    Ok(())
}
