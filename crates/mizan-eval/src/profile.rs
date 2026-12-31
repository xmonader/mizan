//! Where an interpreted run spends its time (`mizan profile`), per Mizan function.
//!
//! Every call enters and leaves a node of a tree of call stacks, and the time between two such
//! events goes to the node on top. Each task has its own `Lane`, which counts only while the task
//! runs: waiting for a channel, a task, a socket or a timer is nobody's time. `par_map` workers
//! run side by side, so their times add up to more than the time that passed.
use mizan_syntax::ast::FnDecl;
use mizan_syntax::{SourceMap, Span};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Stacks are no deeper than this: further calls add to the node at the limit.
const DEPTH: usize = 128;

#[derive(Clone)]
struct Node {
    parent: u32,
    func: usize,
    own: Duration,
    calls: u64,
}

/// A tree of stacks. Node 0 is the root, which stands for no function; a node comes after its
/// parent.
#[derive(Default)]
struct Tree {
    nodes: Vec<Node>,
    children: HashMap<(u32, usize), u32>,
}

impl Tree {
    fn new() -> Tree {
        Tree { nodes: vec![Node { parent: 0, func: 0, own: Duration::ZERO, calls: 0 }], children: HashMap::new() }
    }

    fn child(&mut self, parent: u32, func: usize) -> u32 {
        let next = self.nodes.len() as u32;
        let i = *self.children.entry((parent, func)).or_insert(next);
        if i == next {
            self.nodes.push(Node { parent, func, own: Duration::ZERO, calls: 0 });
        }
        i
    }

    fn add(&mut self, other: &Tree) {
        let mut here = vec![0u32; other.nodes.len()];
        for (i, n) in other.nodes.iter().enumerate().skip(1) {
            let at = self.child(here[n.parent as usize], n.func);
            here[i] = at;
            let m = &mut self.nodes[at as usize];
            m.own += n.own;
            m.calls += n.calls;
        }
    }
}

#[derive(Default)]
struct Shared {
    tree: Option<Tree>,
    names: HashMap<usize, String>,
}

/// What all tasks of a run collect into.
#[derive(Clone, Default)]
pub struct Profile(Arc<Mutex<Shared>>);

/// The stack of one task.
pub(crate) struct Lane {
    profile: Profile,
    tree: Tree,
    /// The node on top for each open call.
    stack: Vec<u32>,
    last: Instant,
    running: bool,
    known: std::collections::HashSet<usize>,
}

impl Lane {
    pub(crate) fn new(profile: Profile) -> Lane {
        Lane { profile, tree: Tree::new(), stack: Vec::new(), last: Instant::now(), running: false, known: Default::default() }
    }

    fn top(&self) -> u32 {
        self.stack.last().copied().unwrap_or(0)
    }

    fn charge(&mut self) {
        let now = Instant::now();
        if self.running {
            let top = self.top() as usize;
            self.tree.nodes[top].own += now - self.last;
        }
        self.last = now;
    }

    /// A lane for a task or worker that this one starts: its calls are below the same stack. It
    /// does not count before [`Lane::resume`].
    pub(crate) fn fork(&self) -> Lane {
        let mut lane = Lane::new(self.profile.clone());
        let mut chain = Vec::new();
        let mut at = self.top();
        while at != 0 {
            chain.push(self.tree.nodes[at as usize].func);
            at = self.tree.nodes[at as usize].parent;
        }
        for func in chain.into_iter().rev() {
            let node = lane.tree.child(lane.top(), func);
            lane.stack.push(node);
        }
        lane
    }

    pub(crate) fn pause(&mut self) {
        self.charge();
        self.running = false;
    }

    pub(crate) fn resume(&mut self) {
        self.last = Instant::now();
        self.running = true;
    }

    pub(crate) fn enter(&mut self, func: usize, name: impl FnOnce() -> String) {
        self.charge();
        if self.known.insert(func) {
            self.profile.lock().names.entry(func).or_insert_with(name);
        }
        let top = self.top();
        // Direct recursion stays on one node, so a deep one does not make a deep stack.
        let node = if (top != 0 && self.tree.nodes[top as usize].func == func) || self.stack.len() >= DEPTH { top } else { self.tree.child(top, func) };
        self.tree.nodes[node as usize].calls += 1;
        self.stack.push(node);
    }

    pub(crate) fn leave(&mut self) {
        self.charge();
        self.stack.pop();
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        self.pause();
        self.profile.lock().tree.get_or_insert_with(Tree::new).add(&self.tree);
    }
}

/// The name of a function for the reports.
pub(crate) fn function_name(d: &FnDecl, owner: Option<&str>, module: Option<&str>, sm: &SourceMap) -> String {
    let name = mizan_check::names::plain(&d.name);
    let mut out = String::new();
    if let Some(m) = module {
        out = format!("{m}.");
    }
    if let Some(o) = owner {
        out = format!("{out}{o}.");
    }
    format!("{out}{name} {}", place(d.name_span, sm))
}

pub(crate) fn place(span: Span, sm: &SourceMap) -> String {
    let file = sm.files.get(usize::from(span.file)).map_or("", |f| f.name.as_str());
    let file = file.strip_prefix("./").unwrap_or(file);
    format!("({file}:{})", span.line)
}

/// One function of the report.
#[derive(Debug, Clone)]
pub struct Row {
    /// `module.Type.name (file:line)`.
    pub name: String,
    pub own: Duration,
    /// With everything it called; recursion is not counted twice.
    pub total: Duration,
    pub calls: u64,
}

pub struct Report {
    /// By own time, the largest first.
    pub rows: Vec<Row>,
    /// `a;b;c microseconds` lines, the input of flame graph tools.
    pub folded: String,
    /// The time of all functions together.
    pub sum: Duration,
}

impl Profile {
    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The report of the lanes that have ended.
    pub fn report(&self) -> Report {
        let shared = self.lock();
        let empty = Tree::new();
        let tree = shared.tree.as_ref().unwrap_or(&empty);
        let name = |f: usize| shared.names.get(&f).cloned().unwrap_or_else(|| "?".into());
        let n = tree.nodes.len();
        let mut below: Vec<Duration> = tree.nodes.iter().map(|x| x.own).collect();
        let mut kids: Vec<Vec<usize>> = vec![Vec::new(); n];
        for i in (1..n).rev() {
            let p = tree.nodes[i].parent as usize;
            let t = below[i];
            below[p] += t;
            kids[p].push(i);
        }
        let mut rows: BTreeMap<usize, Row> = BTreeMap::new();
        let mut folded: BTreeMap<String, u128> = BTreeMap::new();
        // Depth first, knowing how often each function is on the path: only the outermost node
        // of a function adds to its total.
        let mut open: HashMap<usize, usize> = HashMap::new();
        let mut path: Vec<String> = Vec::new();
        let mut todo: Vec<(usize, bool)> = kids[0].iter().map(|&k| (k, false)).collect();
        while let Some((i, done)) = todo.pop() {
            let node = &tree.nodes[i];
            if done {
                *open.entry(node.func).or_default() -= 1;
                path.pop();
                continue;
            }
            let row = rows.entry(node.func).or_insert_with(|| Row { name: name(node.func), own: Duration::ZERO, total: Duration::ZERO, calls: 0 });
            row.own += node.own;
            row.calls += node.calls;
            let depth = open.entry(node.func).or_default();
            if *depth == 0 {
                row.total += below[i];
            }
            *depth += 1;
            path.push(row.name.replace(';', ","));
            if node.own.as_micros() > 0 {
                *folded.entry(path.join(";")).or_default() += node.own.as_micros();
            }
            todo.push((i, true));
            todo.extend(kids[i].iter().map(|&k| (k, false)));
        }
        let mut rows: Vec<Row> = rows.into_values().filter(|r| r.calls > 0).collect();
        rows.sort_by(|a, b| b.own.cmp(&a.own).then_with(|| a.name.cmp(&b.name)));
        let sum = below[0];
        Report { rows, folded: folded.into_iter().map(|(k, v)| format!("{k} {v}\n")).collect(), sum }
    }
}
