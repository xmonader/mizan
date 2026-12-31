//! The reports of `mizan test --coverage`: a table in the terminal, marked source as HTML and an
//! lcov file.
use mizan_eval::coverage::{Coverage, Line};
use mizan_syntax::ast::Module;
use mizan_syntax::{SourceMap, Span};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Measure the program's own sources: the file that was given, or the `src/` of the project, but
/// not its dependencies or the standard library.
pub fn measure(modules: &[Module], sm: &SourceMap, target: &Path) -> Coverage {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let project = target.is_dir().then(|| real(&target.join("src")));
    let own: Vec<bool> = sm
        .files
        .iter()
        .map(|f| match &project {
            Some(src) => !f.name.starts_with('<') && f.name.ends_with(".mz") && real(Path::new(&f.name)).starts_with(src),
            None => Path::new(&f.name) == target,
        })
        .collect();
    // Code that an attribute macro such as `@derive` writes is nobody's to test.
    let written: Vec<Span> = mizan_check::expansions().into_iter().filter(|e| e.what.starts_with('@')).map(|e| e.span).collect();
    let generated = |s: Span| written.iter().any(|w| w.file == s.file && w.start <= s.start && s.end <= w.end);
    Coverage::new(modules, &|f| own.get(usize::from(f)).copied().unwrap_or(false), &generated)
}

struct File<'a> {
    name: String,
    text: &'a str,
    lines: BTreeMap<u32, Line>,
}

#[derive(Default, Clone, Copy)]
struct Totals {
    lines: (usize, usize),
    branches: (usize, usize),
}

impl Totals {
    fn add(&mut self, o: Totals) {
        self.lines = (self.lines.0 + o.lines.0, self.lines.1 + o.lines.1);
        self.branches = (self.branches.0 + o.branches.0, self.branches.1 + o.branches.1);
    }
}

fn totals(lines: &BTreeMap<u32, Line>) -> Totals {
    let code = lines.values().filter(|l| l.code);
    let ways = lines.values().flat_map(|l| &l.branches);
    Totals { lines: (code.clone().filter(|l| l.hits > 0).count(), code.count()), branches: (ways.clone().filter(|w| w.2 > 0).count(), ways.count()) }
}

/// `covered/total  percent`, rounded down so that 100% means all.
fn ratio((hit, all): (usize, usize)) -> String {
    if all == 0 {
        return "-".into();
    }
    let tenths = hit * 1000 / all;
    format!("{hit}/{all} {}.{}%", tenths / 10, tenths % 10)
}

/// The lines that did not run, as ranges; a line that ran but did not take every branch is marked.
fn uncovered(lines: &BTreeMap<u32, Line>) -> String {
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    // Lines with no code in between do not split a range.
    let mut open = false;
    for (&n, l) in lines.iter().filter(|(_, l)| l.code) {
        if l.hits == 0 {
            match ranges.last_mut() {
                Some(r) if open => r.1 = n,
                _ => ranges.push((n, n)),
            }
        }
        open = l.hits == 0;
    }
    let mut out: Vec<(u32, String)> = ranges.iter().map(|&(a, b)| (a, if a == b { a.to_string() } else { format!("{a}-{b}") })).collect();
    let missed = |n: u32| ranges.iter().any(|&(a, b)| a <= n && n <= b);
    out.extend(lines.iter().filter(|(&n, l)| l.branches.iter().any(|w| w.2 == 0) && !missed(n)).map(|(&n, _)| (n, format!("{n} (branch)"))));
    out.sort();
    out.into_iter().map(|x| x.1).collect::<Vec<_>>().join(", ")
}

fn files<'a>(c: &Coverage, sm: &'a SourceMap) -> Vec<File<'a>> {
    let here = std::env::current_dir().ok();
    let mut out: Vec<File> = c
        .lines()
        .into_iter()
        .map(|(f, lines)| {
            let file = &sm.files[usize::from(f)];
            let path = Path::new(&file.name);
            let short = here.as_ref().and_then(|h| path.strip_prefix(h).ok()).unwrap_or(path);
            File { name: short.display().to_string(), text: &file.text, lines }
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn table(files: &[File]) -> String {
    let width = files.iter().map(|f| f.name.len()).max().unwrap_or(0).max(5);
    let mut out = format!("\ncoverage (interpreter)\n{:width$}  {:>16}  {:>16}  not covered\n", "file", "lines", "branches");
    let mut all = Totals::default();
    for f in files {
        let t = totals(&f.lines);
        all.add(t);
        let _ = writeln!(out, "{:width$}  {:>16}  {:>16}  {}", f.name, ratio(t.lines), ratio(t.branches), uncovered(&f.lines));
    }
    let _ = writeln!(out, "{:width$}  {:>16}  {:>16}", "total", ratio(all.lines), ratio(all.branches));
    out
}

fn lcov(files: &[File]) -> String {
    let mut out = String::new();
    for f in files {
        let _ = writeln!(out, "TN:\nSF:{}", f.name);
        let t = totals(&f.lines);
        for (n, l) in &f.lines {
            // lcov wants each way of a line numbered within its block, and `-` for a branch
            // that was never reached.
            for &(group, way, hits) in &l.branches {
                let reached = f.lines.values().flat_map(|x| &x.branches).any(|w| w.0 == group && w.2 > 0);
                let taken = if reached { hits.to_string() } else { "-".into() };
                let _ = writeln!(out, "BRDA:{n},{group},{way},{taken}");
            }
        }
        let _ = writeln!(out, "BRF:{}\nBRH:{}", t.branches.1, t.branches.0);
        for (n, l) in f.lines.iter().filter(|(_, l)| l.code) {
            let _ = writeln!(out, "DA:{n},{}", l.hits);
        }
        let _ = writeln!(out, "LF:{}\nLH:{}\nend_of_record", t.lines.1, t.lines.0);
    }
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

const STYLE: &str = "body{font:15px/1.5 system-ui,sans-serif;margin:1rem;color:#1c1e23;background:#fbfaf6}\
table{border-collapse:collapse}th,td{text-align:left;padding:.2rem .8rem;border-bottom:1px solid #e2ddd1}\
pre{font:13px/1.5 ui-monospace,Menlo,Consolas,monospace;overflow-x:auto}\
pre span{display:block;min-width:max-content}pre i{display:inline-block;width:8ch;text-align:right;margin-right:1.5ch;font-style:normal;opacity:.6}\
.hit{background:#dcf0d4}.miss{background:#f8d5d0}.part{background:#fbe9b7}a{color:#0a6a65}\
@media(prefers-color-scheme:dark){body{color:#e8e5dd;background:#0f1114}th,td{border-color:#2b303a}\
.hit{background:#16311c}.miss{background:#43191a}.part{background:#3d3211}a{color:#63cdc3}}";

fn page(title: &str, body: &str) -> String {
    format!("<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<h1>{}</h1>\n{body}</body>\n</html>\n", esc(title), esc(title))
}

fn source_page(f: &File) -> String {
    let t = totals(&f.lines);
    let mut body = format!("<p><a href=\"index.html\">All files</a>. Lines {}, branches {}. The number before a line is how often it ran.</p>\n<pre>", ratio(t.lines), ratio(t.branches));
    for (i, text) in f.text.lines().enumerate() {
        let n = i as u32 + 1;
        let (class, count, note) = match f.lines.get(&n) {
            None => ("", String::new(), String::new()),
            Some(l) => {
                let missed = l.branches.iter().filter(|w| w.2 == 0).count();
                let class = if l.code && l.hits == 0 { "miss" } else if missed > 0 { "part" } else { "hit" };
                let note = if missed > 0 { format!("{missed} of {} branches from this line not taken", l.branches.len()) } else { String::new() };
                (class, if l.code { l.hits.to_string() } else { String::new() }, note)
            }
        };
        let _ = write!(body, "<span id=\"L{n}\" class=\"{class}\" title=\"{note}\"><i>{count}</i><i>{n}</i>{}</span>", esc(text));
    }
    body.push_str("</pre>\n");
    page(&f.name, &body)
}

fn index_page(files: &[File]) -> String {
    let mut body = String::from("<table>\n<tr><th>File</th><th>Lines</th><th>Branches</th></tr>\n");
    let mut all = Totals::default();
    for (i, f) in files.iter().enumerate() {
        let t = totals(&f.lines);
        all.add(t);
        let _ = writeln!(body, "<tr><td><a href=\"file{i}.html\">{}</a></td><td>{}</td><td>{}</td></tr>", esc(&f.name), ratio(t.lines), ratio(t.branches));
    }
    let _ = writeln!(body, "<tr><th>total</th><th>{}</th><th>{}</th></tr>\n</table>", ratio(all.lines), ratio(all.branches));
    page("Coverage", &body)
}

/// Print the table and write `index.html`, one page per file and `lcov.info` into `dir`.
pub fn report(c: &Coverage, sm: &SourceMap, dir: &Path) -> Result<PathBuf, String> {
    let files = files(c, sm);
    print!("{}", table(&files));
    let write = |name: &str, text: String| std::fs::write(dir.join(name), text);
    std::fs::create_dir_all(dir)
        .and_then(|()| write("lcov.info", lcov(&files)))
        .and_then(|()| write("index.html", index_page(&files)))
        .and_then(|()| files.iter().enumerate().try_for_each(|(i, f)| write(&format!("file{i}.html"), source_page(f))))
        .map_err(|e| format!("cannot write the coverage report to {}: {e}", dir.display()))?;
    Ok(dir.join("index.html"))
}
