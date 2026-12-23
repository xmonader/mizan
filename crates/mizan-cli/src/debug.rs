//! The interpreter's debugger: an engine (breakpoints, stepping, frames, values) used by the
//! terminal debugger `mizan debug` and by the Debug Adapter Protocol server `mizan dap`
//! (docs/tooling.md).
use mizan_eval::value::{show, Env, Value};
use mizan_eval::Hook;
use mizan_syntax::{SourceMap, Span};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// One call of the stopped task.
pub struct Frame<'a> {
    pub name: String,
    pub def: Span,
    /// The statement about to run (or running a call) in this frame.
    pub line: Option<Span>,
    /// The bindings in scope when `line` was reached.
    pub env: Env<'a>,
}

/// Breakpoints, shared with a DAP reader thread that may change them while the program runs.
#[derive(Default)]
pub struct Breakpoints {
    /// (file as the client named it, line).
    pub lines: Vec<(String, u32)>,
    pub functions: Vec<String>,
}

/// Does the file name `bp` (as the user wrote it) mean the source file `name`?
pub fn same_file(bp: &str, name: &str) -> bool {
    if bp == name {
        return true;
    }
    let (a, b) = (Path::new(bp), Path::new(name));
    if let (Ok(x), Ok(y)) = (a.canonicalize(), b.canonicalize()) {
        return x == y;
    }
    // `geo.mz` matches `src/geo.mz`.
    name.ends_with(&format!("/{bp}")) || bp.ends_with(&format!("/{name}"))
}

/// How the program goes on after a stop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Resume {
    Continue,
    StepIn,
    StepOver,
    StepOut,
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    Run,
    StepIn,
    Over { task: usize, depth: usize },
    Out { task: usize, depth: usize },
}

/// What a front end sees when the program stops.
pub struct Stop<'s, 'a> {
    pub sm: &'s SourceMap,
    /// The stopped task's calls, outermost first.
    pub frames: &'s [Frame<'a>],
    pub task: usize,
    pub reason: String,
    pub bps: &'s Mutex<Breakpoints>,
}

pub trait Frontend<'a> {
    fn stopped(&mut self, stop: &Stop<'_, 'a>) -> Resume;
}

pub struct Engine<'a, F> {
    sm: &'a SourceMap,
    frames: HashMap<usize, Vec<Frame<'a>>>,
    pub bps: Arc<Mutex<Breakpoints>>,
    mode: Mode,
    pending: Option<String>,
    /// (depth, file, line, offset) of the last statement of each task, so that a line with
    /// several statements stops once, while a line run again (a loop) stops again.
    last: HashMap<usize, (usize, u16, u32, u32)>,
    pub pause: Arc<AtomicBool>,
    pub front: F,
    /// The first stop is the program's entry.
    entry: bool,
}

impl<'a, F: Frontend<'a>> Engine<'a, F> {
    pub fn new(sm: &'a SourceMap, front: F, stop_on_entry: bool) -> Self {
        Engine {
            sm,
            frames: HashMap::new(),
            bps: Arc::new(Mutex::new(Breakpoints::default())),
            mode: if stop_on_entry { Mode::StepIn } else { Mode::Run },
            pending: None,
            last: HashMap::new(),
            pause: Arc::new(AtomicBool::new(false)),
            front,
            entry: stop_on_entry,
        }
    }

    fn stop(&mut self, task: usize, reason: String) {
        let depth = self.frames.get(&task).map(|f| f.len()).unwrap_or(0);
        let frames = self.frames.remove(&task).unwrap_or_default();
        let r = {
            let stop = Stop { sm: self.sm, frames: &frames, task, reason, bps: &self.bps };
            self.front.stopped(&stop)
        };
        self.frames.insert(task, frames);
        self.mode = match r {
            Resume::Continue => Mode::Run,
            Resume::StepIn => Mode::StepIn,
            Resume::StepOver => Mode::Over { task, depth },
            Resume::StepOut => Mode::Out { task, depth },
        };
    }
}

impl<'a, F: Frontend<'a>> Hook<'a> for Engine<'a, F> {
    fn enter(&mut self, name: &str, def: Span, _call: Span, task: usize) {
        self.frames.entry(task).or_default().push(Frame { name: name.to_string(), def, line: None, env: Vec::new() });
        let hit = {
            let b = self.bps.lock().unwrap();
            b.functions.iter().any(|f| f == name || name.rsplit('.').next() == Some(f.as_str()))
        };
        if hit {
            self.pending = Some(name.to_string());
        }
    }

    fn exit(&mut self, task: usize) {
        if let Some(fs) = self.frames.get_mut(&task) {
            fs.pop();
        }
    }

    fn line(&mut self, span: Span, env: &Env<'a>, task: usize, _depth: usize) {
        let fs = self.frames.entry(task).or_default();
        if fs.is_empty() {
            fs.push(Frame { name: "<test>".into(), def: span, line: None, env: Vec::new() });
        }
        let depth = fs.len();
        if let Some(f) = fs.last_mut() {
            f.line = Some(span);
            f.env = env.clone();
        }
        let here = (depth, span.file, span.line, span.start);
        let moved = match self.last.insert(task, here) {
            Some((d, f, l, st)) => !(d == depth && f == span.file && l == span.line && span.start > st),
            None => true,
        };
        let reason = if self.pause.swap(false, Ordering::SeqCst) {
            Some("pause".to_string())
        } else if let Some(f) = self.pending.take() {
            Some(format!("function breakpoint `{f}`"))
        } else if moved && {
            let b = self.bps.lock().unwrap();
            let name = &self.sm.file(span.file).name;
            b.lines.iter().any(|(f, l)| *l == span.line && same_file(f, name))
        } {
            Some("breakpoint".into())
        } else if !moved {
            None
        } else {
            match self.mode {
                Mode::Run => None,
                Mode::StepIn => Some(if std::mem::take(&mut self.entry) { "entry".into() } else { "step".into() }),
                Mode::Over { task: t, depth: d } if (t == task && depth <= d) || !self.frames.get(&t).is_some_and(|f| !f.is_empty()) => Some("step".into()),
                Mode::Out { task: t, depth: d } if (t == task && depth < d) || !self.frames.get(&t).is_some_and(|f| !f.is_empty()) => Some("step".into()),
                _ => None,
            }
        };
        if let Some(r) = reason {
            self.stop(task, r);
        }
    }
}

// ===== values =====

/// Evaluate a watch or print expression: a name followed by `.field`, `.0`, `[3]`, `["key"]`
/// and `.len()`. Values are read from the frame's bindings; nothing runs.
pub fn eval_path<'a>(env: &Env<'a>, expr: &str) -> Result<Value<'a>, String> {
    let e = expr.trim();
    let name_end = e.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(e.len());
    let name = &e[..name_end];
    if name.is_empty() {
        return Err(format!("`{e}`: a watch is a variable name followed by `.field`, `[index]` or `.len()`"));
    }
    let mut v = env.iter().rev().find(|(k, _)| &**k == name).map(|(_, v)| v.clone()).ok_or_else(|| format!("no variable `{name}` in this frame"))?;
    let mut rest = &e[name_end..];
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix(".len()") {
            v = match &v {
                Value::List(l) => Value::Int(l.len() as i64),
                Value::Map(m) => Value::Int(m.len() as i64),
                Value::Str(s) => Value::Int(s.chars().count() as i64),
                _ => return Err("`.len()` needs a list, map or string".into()),
            };
            rest = r;
        } else if let Some(r) = rest.strip_prefix('.') {
            let end = r.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(r.len());
            let f = &r[..end];
            v = child(&v, f).ok_or_else(|| format!("no field `{f}`"))?;
            rest = &r[end..];
        } else if let Some(r) = rest.strip_prefix('[') {
            let end = r.find(']').ok_or("missing `]`")?;
            let key = r[..end].trim();
            v = index(&v, key).ok_or_else(|| format!("no element `{key}`"))?;
            rest = &r[end + 1..];
        } else {
            return Err(format!("cannot read `{rest}`: a watch is a variable name followed by `.field`, `[index]` or `.len()`"));
        }
    }
    Ok(v)
}

fn child<'a>(v: &Value<'a>, f: &str) -> Option<Value<'a>> {
    match v {
        Value::Record(r) => r.fields.iter().find(|(k, _)| &**k == f).map(|(_, x)| x.clone()),
        Value::Variant(x) => x.fields.iter().find(|(k, _)| &**k == f).map(|(_, x)| x.clone()),
        Value::Tuple(t) => f.parse::<usize>().ok().and_then(|i| t.get(i).cloned()),
        Value::Dyn(d) => child(&d.val, f),
        _ => None,
    }
}

fn index<'a>(v: &Value<'a>, key: &str) -> Option<Value<'a>> {
    match v {
        Value::List(l) => key.parse::<usize>().ok().and_then(|i| l.get(i).cloned()),
        Value::Map(m) => m.iter().find(|(k, _)| show(&k.0, false) == key || show(&k.0, true) == key).map(|(_, x)| x.clone()),
        _ => None,
    }
}

/// The parts of a composite value, for expanding it in a debugger: (label, value).
pub fn children<'a>(v: &Value<'a>) -> Vec<(String, Value<'a>)> {
    match v {
        Value::Record(r) => r.fields.iter().map(|(k, x)| (k.to_string(), x.clone())).collect(),
        Value::Variant(x) => x.fields.iter().map(|(k, x)| (k.to_string(), x.clone())).collect(),
        Value::Tuple(t) => t.iter().enumerate().map(|(i, x)| (i.to_string(), x.clone())).collect(),
        Value::List(l) => l.iter().take(1000).enumerate().map(|(i, x)| (format!("[{i}]"), x.clone())).collect(),
        Value::Map(m) => m.iter().take(1000).map(|(k, x)| (format!("[{}]", show(&k.0, false)), x.clone())).collect(),
        Value::Dyn(d) => children(&d.val),
        _ => Vec::new(),
    }
}

/// A value as the debugger prints it (strings quoted).
pub fn render(v: &Value) -> String {
    let s = show(v, false);
    if s.chars().count() > 400 {
        format!("{}...", s.chars().take(400).collect::<String>())
    } else {
        s
    }
}

/// Bindings of a frame worth showing: the latest of each name, compiler temporaries left out.
pub fn locals<'e, 'a>(env: &'e Env<'a>) -> Vec<(&'e str, &'e Value<'a>)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (k, v) in env.iter().rev() {
        let k: &str = k;
        if k.contains('$') || k.contains(' ') || !seen.insert(k) {
            continue;
        }
        if matches!(v, Value::Func(_)) && k.chars().next().is_some_and(|c| c.is_uppercase()) {
            continue;
        }
        out.push((k, v));
    }
    out.reverse();
    out
}

// ===== the terminal debugger =====

pub struct Terminal<R: BufRead, W: Write> {
    input: R,
    out: W,
    watches: Vec<String>,
    /// Frame selected by `frame N` (0 is the innermost).
    selected: usize,
    eof: bool,
}

const HELP: &str = "commands:
  break FILE:LINE | break LINE | break FUNCTION   set a breakpoint (b)
  delete N | delete                               remove breakpoint N, or all
  breakpoints                                     list breakpoints (info b)
  continue (c, run)   step (s)   next (n)   finish (out)
  print PATH (p)    a variable, then .field, .0, [index], [\"key\"], .len()
  locals         the bindings of the selected frame
  backtrace (bt) the calls of the stopped task; frame N selects one
  watch PATH     print PATH at every stop; unwatch N removes it
  list (l)       the source around the current line
  quit (q)       stop the program";

impl<R: BufRead, W: Write> Terminal<R, W> {
    pub fn new(input: R, out: W) -> Self {
        Terminal { input, out, watches: Vec::new(), selected: 0, eof: false }
    }

    fn listing(&mut self, sm: &SourceMap, at: Span, around: u32) {
        let text = &sm.file(at.file).text;
        let lo = at.line.saturating_sub(around).max(1);
        for (i, l) in text.lines().enumerate().skip(lo as usize - 1).take((2 * around + 1) as usize) {
            let n = i as u32 + 1;
            let mark = if n == at.line { ">" } else { " " };
            let _ = writeln!(self.out, "{mark} {n:>4} | {l}");
        }
    }

    fn frame_at<'s, 'a>(&self, stop: &'s Stop<'s, 'a>) -> Option<&'s Frame<'a>> {
        let n = stop.frames.len();
        if n == 0 {
            return None;
        }
        stop.frames.get(n - 1 - self.selected.min(n - 1))
    }
}

impl<'a, R: BufRead, W: Write> Frontend<'a> for Terminal<R, W> {
    fn stopped(&mut self, stop: &Stop<'_, 'a>) -> Resume {
        if self.eof {
            return Resume::Continue;
        }
        self.selected = 0;
        let top = stop.frames.last();
        if let Some(f) = top {
            if let Some(at) = f.line {
                let task = if stop.task == 0 { String::new() } else { format!(" (task #{})", stop.task) };
                let _ = writeln!(self.out, "stopped at {}:{} in {}{task} ({})", stop.sm.file(at.file).name, at.line, f.name, stop.reason);
                self.listing(stop.sm, at, 1);
            }
            for (i, w) in self.watches.iter().enumerate() {
                let v = eval_path(&f.env, w).map(|v| render(&v)).unwrap_or_else(|e| format!("<{e}>"));
                let _ = writeln!(self.out, "watch {}: {w} = {v}", i + 1);
            }
        }
        loop {
            let _ = write!(self.out, "(mizan) ");
            let _ = self.out.flush();
            let mut line = String::new();
            match self.input.read_line(&mut line) {
                Ok(0) | Err(_) => {
                    // End of input: run to the end without stopping again.
                    let _ = writeln!(self.out);
                    self.eof = true;
                    return Resume::Continue;
                }
                Ok(_) => {}
            }
            let line = line.trim();
            let (cmd, arg) = match line.split_once(char::is_whitespace) {
                Some((c, a)) => (c, a.trim()),
                None => (line, ""),
            };
            match cmd {
                "" => {}
                "c" | "continue" | "r" | "run" => return Resume::Continue,
                "s" | "step" => return Resume::StepIn,
                "n" | "next" => return Resume::StepOver,
                "finish" | "out" => return Resume::StepOut,
                "q" | "quit" => {
                    let _ = writeln!(self.out, "quit");
                    let _ = self.out.flush();
                    std::process::exit(0);
                }
                "h" | "help" => {
                    let _ = writeln!(self.out, "{HELP}");
                }
                "b" | "break" => {
                    if arg.is_empty() {
                        let _ = writeln!(self.out, "usage: break FILE:LINE | LINE | FUNCTION");
                        continue;
                    }
                    let mut b = stop.bps.lock().unwrap();
                    let cur = top.and_then(|f| f.line).map(|s| stop.sm.file(s.file).name.clone()).unwrap_or_default();
                    let parsed = match arg.rsplit_once(':') {
                        Some((f, l)) => l.parse::<u32>().ok().map(|l| (f.to_string(), l)),
                        None => arg.parse::<u32>().ok().map(|l| (cur.clone(), l)),
                    };
                    match parsed {
                        Some((f, l)) => {
                            b.lines.push((f.clone(), l));
                            let _ = writeln!(self.out, "breakpoint {} at {f}:{l}", b.lines.len() + b.functions.len());
                        }
                        None => {
                            b.functions.push(arg.to_string());
                            let _ = writeln!(self.out, "breakpoint {} at function {arg}", b.lines.len() + b.functions.len());
                        }
                    }
                }
                "delete" => {
                    let mut b = stop.bps.lock().unwrap();
                    if arg.is_empty() {
                        b.lines.clear();
                        b.functions.clear();
                        let _ = writeln!(self.out, "deleted all breakpoints");
                    } else if let Ok(n) = arg.parse::<usize>() {
                        let nl = b.lines.len();
                        if n >= 1 && n <= nl {
                            b.lines.remove(n - 1);
                        } else if n > nl && n <= nl + b.functions.len() {
                            b.functions.remove(n - 1 - nl);
                        } else {
                            let _ = writeln!(self.out, "no breakpoint {n}");
                            continue;
                        }
                        let _ = writeln!(self.out, "deleted breakpoint {n}");
                    }
                }
                "breakpoints" | "info" => {
                    let b = stop.bps.lock().unwrap();
                    if b.lines.is_empty() && b.functions.is_empty() {
                        let _ = writeln!(self.out, "no breakpoints");
                    }
                    for (i, (f, l)) in b.lines.iter().enumerate() {
                        let _ = writeln!(self.out, "{}: {f}:{l}", i + 1);
                    }
                    for (i, f) in b.functions.iter().enumerate() {
                        let _ = writeln!(self.out, "{}: function {f}", b.lines.len() + i + 1);
                    }
                }
                "p" | "print" => match self.frame_at(stop) {
                    Some(f) => {
                        let r = eval_path(&f.env, arg).map(|v| render(&v)).unwrap_or_else(|e| format!("error: {e}"));
                        let _ = writeln!(self.out, "{r}");
                    }
                    None => {
                        let _ = writeln!(self.out, "no frame");
                    }
                },
                "locals" => {
                    if let Some(f) = self.frame_at(stop) {
                        let ls = locals(&f.env);
                        if ls.is_empty() {
                            let _ = writeln!(self.out, "no locals");
                        }
                        for (k, v) in ls {
                            let _ = writeln!(self.out, "{k} = {}", render(v));
                        }
                    }
                }
                "bt" | "backtrace" | "where" => {
                    for (i, f) in stop.frames.iter().rev().enumerate() {
                        let at = f.line.map(|s| format!("{}:{}", stop.sm.file(s.file).name, s.line)).unwrap_or_else(|| stop.sm.location(f.def));
                        let mark = if i == self.selected { "*" } else { " " };
                        let _ = writeln!(self.out, "{mark}#{i} {} at {at}", f.name);
                    }
                }
                "frame" | "f" => match arg.parse::<usize>() {
                    Ok(n) if n < stop.frames.len() => {
                        self.selected = n;
                        let f = &stop.frames[stop.frames.len() - 1 - n];
                        let at = f.line.map(|s| format!("{}:{}", stop.sm.file(s.file).name, s.line)).unwrap_or_default();
                        let _ = writeln!(self.out, "#{n} {} at {at}", f.name);
                    }
                    _ => {
                        let _ = writeln!(self.out, "no frame {arg}");
                    }
                },
                "watch" | "w" => {
                    if arg.is_empty() {
                        for (i, w) in self.watches.iter().enumerate() {
                            let _ = writeln!(self.out, "watch {}: {w}", i + 1);
                        }
                    } else {
                        self.watches.push(arg.to_string());
                        let v = self.frame_at(stop).map(|f| eval_path(&f.env, arg).map(|v| render(&v)).unwrap_or_else(|e| format!("<{e}>"))).unwrap_or_default();
                        let _ = writeln!(self.out, "watch {}: {arg} = {v}", self.watches.len());
                    }
                }
                "unwatch" => match arg.parse::<usize>() {
                    Ok(n) if n >= 1 && n <= self.watches.len() => {
                        self.watches.remove(n - 1);
                    }
                    _ => {
                        let _ = writeln!(self.out, "no watch {arg}");
                    }
                },
                "l" | "list" => {
                    if let Some(at) = self.frame_at(stop).and_then(|f| f.line) {
                        self.listing(stop.sm, at, 5);
                    }
                }
                other => {
                    let _ = writeln!(self.out, "unknown command `{other}`; type `help`");
                }
            }
        }
    }
}

/// `mizan debug <file|project> [--break SPEC]... [program args]`.
pub fn main(file: &str, mods: &[mizan_syntax::ast::Module], info: &mizan_check::CheckOutput, sm: &SourceMap, args: Vec<String>) -> u8 {
    let mut prog_args = Vec::new();
    let mut initial = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        if a == "--break" {
            if let Some(b) = it.next() {
                initial.push(b);
            }
        } else {
            prog_args.push(a);
        }
    }
    let stdin = std::io::stdin();
    let term = Terminal::new(stdin.lock(), std::io::stdout());
    let engine = Engine::new(sm, term, initial.is_empty());
    {
        let mut b = engine.bps.lock().unwrap();
        for spec in initial {
            match spec.rsplit_once(':') {
                Some((f, l)) if l.parse::<u32>().is_ok() => b.lines.push((f.to_string(), l.parse().unwrap())),
                _ => match spec.parse::<u32>() {
                    Ok(l) => b.lines.push((file.to_string(), l)),
                    Err(_) => b.functions.push(spec),
                },
            }
        }
    }
    println!("mizan debug: {file} (type `help` for commands)");
    let engine = std::rc::Rc::new(std::cell::RefCell::new(engine));
    let mut interp = mizan_eval::Interp::new(mods, info, sm, Box::new(std::io::stdout()), prog_args);
    interp.set_hook(engine.clone());
    let r = interp.run_main();
    drop(interp);
    let code = match r {
        Ok(None) => 0,
        Ok(Some(e)) => {
            eprintln!("error: main returned Err({e})");
            1
        }
        Err(p) => {
            eprint!("{}", p.render(sm));
            1
        }
    };
    println!("program exited with code {code}");
    code
}
