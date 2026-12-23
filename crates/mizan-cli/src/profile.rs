//! `mizan run --profile`: an instrumenting profiler for the interpreter (docs/tooling.md).
//!
//! Every call and return is timed with a monotonic clock. A function's total time counts each
//! call once even when it recurses; its self time excludes the calls it makes. Times are wall
//! clock, so time a task spends blocked (on `join`, a channel, a deadline) counts as self time
//! of the function that waits. The folded-stacks file has one line per call path,
//! `main;parse;next_token 1234`, with the self time in microseconds: the input format of
//! flamegraph.pl, inferno and speedscope.
use mizan_eval::value::Env;
use mizan_eval::Hook;
use mizan_syntax::{SourceMap, Span};
use std::collections::HashMap;
use std::time::{Duration, Instant};

struct Frame {
    name: String,
    start: Instant,
    children: Duration,
}

#[derive(Default, Clone)]
pub struct Stat {
    pub calls: u64,
    pub total: Duration,
    pub selft: Duration,
}

#[derive(Default)]
pub struct Profiler {
    /// Call stacks, one per task.
    stacks: HashMap<usize, Vec<Frame>>,
    pub stats: HashMap<String, Stat>,
    pub folded: HashMap<String, Duration>,
    /// Where each function is defined, for the table.
    pub defs: HashMap<String, Span>,
}

impl<'a> Hook<'a> for Profiler {
    fn line(&mut self, _span: Span, _env: &Env<'a>, _task: usize, _depth: usize) {}
    fn enter(&mut self, name: &str, def: Span, _call: Span, task: usize) {
        let name = if name == "<lambda>" { format!("<lambda {}:{}>", def.line, def.col) } else { name.to_string() };
        self.defs.entry(name.clone()).or_insert(def);
        self.stacks.entry(task).or_default().push(Frame { name, start: Instant::now(), children: Duration::ZERO });
    }
    fn exit(&mut self, task: usize) {
        let now = Instant::now();
        let Some(stack) = self.stacks.get_mut(&task) else { return };
        let Some(f) = stack.pop() else { return };
        let total = now - f.start;
        let selft = total.saturating_sub(f.children);
        let recursive = stack.iter().any(|g| g.name == f.name);
        if let Some(parent) = stack.last_mut() {
            parent.children += total;
        }
        let mut path: Vec<&str> = stack.iter().map(|g| g.name.as_str()).collect();
        if task != 0 {
            path.insert(0, "<task>");
        }
        path.push(&f.name);
        *self.folded.entry(path.join(";")).or_default() += selft;
        let s = self.stats.entry(f.name).or_default();
        s.calls += 1;
        s.selft += selft;
        if !recursive {
            s.total += total;
        }
    }
}

fn ms(d: Duration) -> String {
    format!("{:.3}", d.as_secs_f64() * 1000.0)
}

impl Profiler {
    /// The flat table, slowest self time first, at most `top` rows.
    pub fn table(&self, sm: &SourceMap, wall: Duration, top: usize) -> String {
        let mut rows: Vec<(&String, &Stat)> = self.stats.iter().collect();
        rows.sort_by(|a, b| b.1.selft.cmp(&a.1.selft).then(a.0.cmp(b.0)));
        let mut s = format!("profile: {} ms wall clock, {} functions\n", ms(wall), rows.len());
        s += &format!("{:>12} {:>7} {:>12} {:>10}  function\n", "self ms", "self %", "total ms", "calls");
        let w = wall.as_secs_f64().max(1e-9);
        for (name, st) in rows.into_iter().take(top) {
            let at = self.defs.get(name).map(|d| format!("  ({})", sm.location(*d))).unwrap_or_default();
            s += &format!("{:>12} {:>6.1}% {:>12} {:>10}  {name}{at}\n", ms(st.selft), 100.0 * st.selft.as_secs_f64() / w, ms(st.total), st.calls);
        }
        s
    }

    pub fn folded_text(&self) -> String {
        let mut lines: Vec<(&String, &Duration)> = self.folded.iter().collect();
        lines.sort();
        lines.into_iter().map(|(k, v)| format!("{k} {}\n", v.as_micros())).collect()
    }
}
