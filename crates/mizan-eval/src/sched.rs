//! Deterministic cooperative scheduler for the tasks of structured scopes.
//!
//! Every task spawned in a scope runs on its own OS thread (so it has its own interpreter stack),
//! but only the task that holds the baton runs; the others sleep on a condition variable. The
//! baton moves only at well-defined points:
//!
//! - `s.spawn(f)`: the new task runs at once; the spawner resumes when the new task blocks or
//!   finishes and the spawner is next in the ready queue;
//! - a blocking operation (send to a full channel, receive from an empty one, `select`, `join`,
//!   waiting at the end of a scope): the task records what it waits on and the baton goes to the
//!   first task in the FIFO ready queue;
//! - a task finishing.
//!
//! A change that may unblock others (a send, a receive, a close, a task finishing) moves the tasks
//! waiting on that channel or task to the back of the ready queue; they re-check their condition
//! when they run. So a program always runs the same interleaving. When no task can run and none
//! waits for a timeout or a descriptor, the program is deadlocked: every waiting task is woken
//! with an error that lists each task and what it waits on.
//!
//! A task that waits for a socket or standard input names the descriptor. When no task can run,
//! the baton's holder sleeps in `poll` until one is ready or the earliest timeout; while other
//! tasks run, readiness is checked once the tasks that were ready at the last check have had
//! their turn, and no more often than [`iowait::pause`]. What `poll` reports runs in task order.
//!
//! Interpreter values use `Rc` and `RefCell`. They are only ever touched by the thread that holds
//! the baton, and the baton is handed over through the mutex below, which orders every access of
//! one thread before every access of the next; that is what makes sharing them across these
//! threads sound.
use std::collections::{BTreeMap, VecDeque};
use crate::iowait::{self, Fd};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Wait keys at or above this value name tasks (`TASK_KEY + id`); below it, channels.
pub const TASK_KEY: u64 = 1 << 40;

/// What a blocked task waits for.
pub struct Wait {
    /// For the deadlock report, e.g. `receive from channel #1 (created at f.mz:3:7)`.
    pub what: String,
    pub keys: Vec<u64>,
    /// Wake up at this time even if nothing happened (`select` with `after`).
    pub until: Option<Instant>,
    /// Wake up when this descriptor is ready to be read (`false`) or written (`true`).
    pub io: Option<(Fd, bool)>,
}

struct Task {
    name: String,
    wait: Option<Wait>,
    /// Why its blocking operations fail, once it was cancelled.
    cancelled: Option<&'static str>,
}

struct St {
    running: usize,
    ready: VecDeque<usize>,
    /// The unfinished tasks, by id.
    tasks: BTreeMap<usize, Task>,
    next_task: usize,
    deadlock: Option<String>,
    next_chan: u64,
    /// Switches to go before the descriptors are looked at again, and when they last were.
    io_round: usize,
    io_last: Instant,
}

pub struct Sched {
    st: Mutex<St>,
    cv: Condvar,
}

/// Error text returned to a task whose scope was cancelled.
pub const CANCELLED: &str = "task cancelled: another task of its scope failed";
/// The same after `s.cancel()`.
pub const STOPPED: &str = "task cancelled: its scope was cancelled";

/// Does a panic with this message say that some task was cancelled?
pub fn is_cancel(message: &str) -> bool {
    message == CANCELLED || message == STOPPED
}

impl Sched {
    pub fn new() -> Arc<Sched> {
        let main = Task { name: "main".into(), wait: None, cancelled: None };
        let st = St { running: 0, ready: VecDeque::new(), tasks: BTreeMap::from([(0, main)]), next_task: 1, deadlock: None, next_chan: 1, io_round: 0, io_last: Instant::now() };
        Arc::new(Sched { st: Mutex::new(st), cv: Condvar::new() })
    }

    fn lock(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn chan_id(&self) -> u64 {
        let mut g = self.lock();
        g.next_chan += 1;
        g.next_chan - 1
    }

    /// Register a task; it runs when it is given the baton (see [`Sched::start`]).
    pub fn add(&self, name: impl FnOnce(usize) -> String) -> usize {
        let mut g = self.lock();
        let id = g.next_task;
        g.next_task += 1;
        g.tasks.insert(id, Task { name: name(id), wait: None, cancelled: None });
        id
    }

    pub fn name(&self, id: usize) -> String {
        self.lock().tasks.get(&id).map(|t| t.name.clone()).unwrap_or_default()
    }

    fn wait_turn<'g>(&self, mut g: MutexGuard<'g, St>, me: usize) -> MutexGuard<'g, St> {
        while g.running != me {
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        g
    }

    fn outcome(g: &St, me: usize) -> Result<(), String> {
        if let Some(d) = &g.deadlock {
            return Err(d.clone());
        }
        g.tasks.get(&me).and_then(|t| t.cancelled).map_or(Ok(()), |c| Err(c.into()))
    }

    /// Why `id` was cancelled, if it was.
    pub fn cancelled(&self, id: usize) -> Option<&'static str> {
        self.lock().tasks.get(&id).and_then(|t| t.cancelled)
    }

    pub fn deadlocked(&self) -> bool {
        self.lock().deadlock.is_some()
    }

    fn set_wait(g: &mut St, me: usize, w: Wait) {
        if let Some(t) = g.tasks.get_mut(&me) {
            t.wait = Some(w);
        }
    }

    /// Called first by a task's thread: wait until the task is given the baton.
    pub fn first_turn(&self, me: usize) {
        drop(self.wait_turn(self.lock(), me));
    }

    /// Run `child` now; `me` resumes when it is next in the ready queue.
    pub fn start(&self, me: usize, child: usize) -> Result<(), String> {
        let mut g = self.lock();
        g.ready.push_front(me);
        g.running = child;
        self.cv.notify_all();
        let g = self.wait_turn(g, me);
        Self::outcome(&g, me)
    }

    fn wake_in(g: &mut St, key: u64) {
        for (&i, t) in &mut g.tasks {
            if t.wait.as_ref().is_some_and(|w| w.keys.contains(&key)) {
                t.wait = None;
                g.ready.push_back(i);
            }
        }
    }

    /// Make the tasks waiting on `key` runnable.
    pub fn wake(&self, key: u64) {
        Self::wake_in(&mut self.lock(), key);
    }

    /// Block `me` until woken (or `w.until`). Fails at once, and on waking, when the program is
    /// deadlocked or `me` was cancelled; the caller re-checks its condition after `Ok`.
    pub fn block(&self, me: usize, w: Wait) -> Result<(), String> {
        let mut g = self.lock();
        Self::outcome(&g, me)?;
        Self::set_wait(&mut g, me, w);
        let g = self.next(g);
        let g = self.wait_turn(g, me);
        Self::outcome(&g, me)
    }

    /// Like [`Sched::block`], but it reports neither deadlock nor cancellation (which wake it): used to wait for the tasks
    /// of a scope, which must always finish before the scope does.
    pub fn block_always(&self, me: usize, w: Wait) {
        let mut g = self.lock();
        Self::set_wait(&mut g, me, w);
        let g = self.next(g);
        drop(self.wait_turn(g, me));
    }

    /// Deadlock or cancellation of `me`, if any.
    pub fn check(&self, me: usize) -> Result<(), String> {
        Self::outcome(&self.lock(), me)
    }

    /// `me` has finished: wake its joiners and hand the baton on.
    pub fn finish(&self, me: usize) {
        let mut g = self.lock();
        g.tasks.remove(&me);
        Self::wake_in(&mut g, TASK_KEY + me as u64);
        drop(self.next(g));
    }

    /// Cancel unfinished tasks: their current and future blocking operations fail, with `why`.
    pub fn cancel(&self, ids: &[usize], why: &'static str) {
        let mut g = self.lock();
        let g = &mut *g;
        for &i in ids {
            let Some(t) = g.tasks.get_mut(&i).filter(|t| t.cancelled.is_none()) else { continue };
            t.cancelled = Some(why);
            if t.wait.take().is_some() {
                g.ready.push_back(i);
            }
        }
    }

    /// `fd` is about to be closed, or what was waited for has been taken: the tasks waiting for
    /// it run again.
    pub fn wake_fd(&self, fd: Fd) {
        let mut g = self.lock();
        let g = &mut *g;
        for (&i, t) in &mut g.tasks {
            if t.wait.as_ref().and_then(|w| w.io).is_some_and(|(x, _)| x == fd) {
                t.wait = None;
                g.ready.push_back(i);
            }
        }
    }

    /// Make the tasks whose descriptor is ready runnable, waiting at most `timeout` for one.
    fn poll(st: &mut St, timeout: Option<Duration>) {
        let (ids, fds): (Vec<usize>, Vec<(Fd, bool)>) = st.tasks.iter().filter_map(|(&i, t)| Some((i, t.wait.as_ref()?.io?))).unzip();
        for (i, ready) in ids.into_iter().zip(iowait::ready(&fds, timeout)) {
            if let Some(t) = st.tasks.get_mut(&i).filter(|_| ready) {
                t.wait = None;
                st.ready.push_back(i);
            }
        }
        st.io_round = st.ready.len();
        st.io_last = Instant::now();
    }

    /// Hand the baton to the next runnable task. The caller is blocked or finished.
    fn next<'g>(&self, mut g: MutexGuard<'g, St>) -> MutexGuard<'g, St> {
        loop {
            let now = Instant::now();
            let st = &mut *g;
            for (&i, t) in &mut st.tasks {
                if t.wait.as_ref().and_then(|w| w.until).is_some_and(|u| u <= now) {
                    t.wait = None;
                    st.ready.push_back(i);
                }
            }
            let waiting_io = st.tasks.values().filter(|t| t.wait.as_ref().is_some_and(|w| w.io.is_some())).count();
            if waiting_io > 0 && !st.ready.is_empty() {
                if st.io_round > 0 {
                    st.io_round -= 1;
                } else if now.duration_since(st.io_last) >= iowait::pause(waiting_io) {
                    Self::poll(st, Some(Duration::ZERO));
                }
            }
            if let Some(n) = g.ready.pop_front() {
                g.running = n;
                self.cv.notify_all();
                return g;
            }
            let earliest = g.tasks.values().filter_map(|t| t.wait.as_ref().and_then(|w| w.until)).min();
            if waiting_io > 0 {
                Self::poll(&mut g, earliest.map(|u| u.saturating_duration_since(now)));
                continue;
            }
            if let Some(u) = earliest {
                let d = u.saturating_duration_since(now);
                g = self.cv.wait_timeout(g, d).map(|r| r.0).unwrap_or_else(|e| e.into_inner().0);
                continue;
            }
            let mut msg = String::from("deadlock: every task is blocked");
            let st = &mut *g;
            for (&i, t) in &mut st.tasks {
                if let Some(w) = t.wait.take() {
                    msg += &format!("\n{} waits to {}", t.name, w.what);
                    st.ready.push_back(i);
                }
            }
            if st.ready.is_empty() {
                return g;
            }
            st.deadlock.get_or_insert(msg);
        }
    }
}
