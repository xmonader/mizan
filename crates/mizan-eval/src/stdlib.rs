//! Built-ins of the standard library (docs/stdlib.md): string, number, list, map and set
//! methods, and the `Clock`, `Rng`, `SecureRandom`, `Env` and `Process` capabilities and narrowed
//! or fake `Fs`.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path as FsPath, PathBuf};
use crate::net::{NetObj, Obj};
use crate::proc::{self, FakeProgram, Spec};

#[derive(Default)]
pub(super) struct StdState {
    /// The files behind `File` values, by id; `None` once closed.
    open_files: Vec<Option<filecall::OpenFile>>,
    /// Fake clocks, in Unix milliseconds.
    clocks: Vec<i64>,
    /// What they showed when they were made.
    clocks_born: Vec<i64>,
    /// PCG32 generators: (state, increment).
    rngs: Vec<(u64, u64)>,
    /// PCG32 states of `SecureRandom.fake`.
    fake_random: Vec<(u64, u64)>,
    /// In-memory file systems of `Fs.fake()`.
    stores: Vec<Store>,
    /// Narrowed file systems: (in-memory store, or `None` for the real one; root).
    roots: Vec<(Option<usize>, String)>,
    envs: Vec<Vec<(String, String)>>,
    /// `Signals.fake()`: whether `raise` was called.
    fake_signals: Vec<bool>,
    /// Narrowed and fake `Process`es.
    processes: Vec<Runner>,
    start: Option<std::time::Instant>,
    /// The program's standard input is empty (the REPL reads its own input from the real one).
    pub(super) no_stdin: bool,
}

#[derive(Default)]
struct Store {
    files: BTreeMap<String, Inode>,
    dirs: BTreeSet<String>,
    /// Permissions of the directories that `set_permissions` changed.
    dir_modes: BTreeMap<String, i64>,
    /// Counts writes: the modification time of a fake file, in milliseconds.
    ticks: i64,
    /// What `files` and `dirs` are after `crash`: `sync_dir` sets them.
    durable_files: BTreeMap<String, Inode>,
    durable_dirs: BTreeSet<String>,
    /// Counts crashes: a file opened before one is closed.
    epoch: u64,
}

enum Target {
    Real(PathBuf),
    Fake(usize, String),
}

type Opt<'a> = R<Option<Value<'a>>>;

#[path = "watch.rs"]
mod watch;
#[path = "filecall.rs"]
mod filecall;
use filecall::Inode;

/// The PCG32 stream of `SecureRandom.fake` (`Rng` uses 54).
const FAKE_RANDOM_STREAM: u64 = 55;

/// A `Process` other than `sys.process`.
#[derive(Clone)]
struct Runner {
    /// The programs it may run; `None` for any.
    only: Option<Vec<String>>,
    fake: Option<Rc<FakeRunner>>,
}

struct FakeRunner {
    programs: Vec<FakeProgram>,
    calls: RefCell<Vec<Vec<String>>>,
}

/// Whether `runner` may start `program` in `dir` with these environment variables changed. One
/// that is narrowed does not let the lookup or the loading of a program be redirected.
fn allows(runner: &Runner, program: &str, dir: &str, changed: &[String]) -> bool {
    let Some(only) = &runner.only else { return true };
    // Windows does not tell names of variables apart by case.
    let path = |n: &str| if cfg!(windows) { n.eq_ignore_ascii_case("PATH") } else { n == "PATH" };
    let redirects = |n: &String| path(n) || n.starts_with("LD_") || n.starts_with("DYLD_");
    let (sep, whole) = if cfg!(windows) {
        let p = program.as_bytes();
        let is_sep = |i: usize| matches!(p.get(i), Some(b'/' | b'\\'));
        (program.contains(['/', '\\', ':']), is_sep(0) && is_sep(1) || p.get(1) == Some(&b':') && is_sep(2))
    } else {
        (program.contains('/'), program.starts_with('/'))
    };
    only.iter().any(|x| x == program) && !changed.iter().any(redirects) && (dir.is_empty() || !sep || whole)
}

fn fake_program(v: &Value) -> FakeProgram {
    let Value::Record(r) = v else { return FakeProgram { name: String::new(), status: 0, stdout: String::new(), stderr: String::new(), echo: false } };
    let field = |name: &str| r.fields.iter().find(|(n, _)| &**n == name).map(|(_, v)| v);
    let text = |name: &str| field(name).map(|v| str_of(v).to_string()).unwrap_or_default();
    FakeProgram {
        name: text("name"),
        status: if let Some(Value::Int(n)) = field("status") { *n } else { 0 },
        stdout: text("stdout"),
        stderr: text("stderr"),
        echo: matches!(field("echo"), Some(Value::Bool(true))),
    }
}

fn rec<'a>(name: &'a str, fields: Vec<(&'a str, Value<'a>)>) -> Value<'a> {
    Value::Record(Rc::new(Rec { name, fields }))
}

fn mk<'a>(v: Vec<Value<'a>>) -> Value<'a> {
    Value::List(Rc::new(v))
}

fn pair<'a>(a: Value<'a>, b: Value<'a>) -> Value<'a> {
    Value::Tuple(Rc::new([a, b]))
}

fn flt(v: &Value) -> f64 {
    if let Value::Float(f) = v {
        *f
    } else {
        0.0
    }
}

fn dur(v: &Value) -> i64 {
    match v {
        Value::Duration(d) | Value::Int(d) => *d,
        _ => 0,
    }
}

/// What a file write stores: the UTF-8 of a `String`, or the `Bytes` themselves.
fn file_data<'v>(v: &'v Value) -> &'v [u8] {
    match v {
        Value::Str(s) => s.as_bytes(),
        Value::Bytes(b) => b,
        _ => &[],
    }
}

fn file_info<'a>(size: u64, is_dir: bool, is_link: bool) -> Value<'a> {
    rec("FileInfo", vec![("size", Value::Int(size as i64)), ("is_dir", Value::Bool(is_dir)), ("is_link", Value::Bool(is_link))])
}

/// The canonical form of the deepest part of `path` that exists, followed by the rest.
fn real_path(path: &FsPath) -> std::io::Result<PathBuf> {
    let mut probe: PathBuf = path.components().collect();
    let mut rest = Vec::new();
    while std::fs::symlink_metadata(&probe).is_err() {
        let Some(name) = probe.file_name() else { return Err(std::io::ErrorKind::NotFound.into()) };
        rest.push(name.to_owned());
        probe.pop();
        if probe.as_os_str().is_empty() {
            probe.push(".");
        }
    }
    let mut real = std::fs::canonicalize(&probe)?;
    real.extend(rest.iter().rev());
    Ok(real)
}

fn fs_err<'a>(kind: &'a str, path: &str, msg: Option<String>) -> Value<'a> {
    let mut f = vec![("path", string(path))];
    if let Some(m) = msg {
        f.push(("message", string(m)));
    }
    err(variant("FsError", kind, f))
}

pub(super) fn io_fs<'a>(path: &str, e: &std::io::Error) -> Value<'a> {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => fs_err("FsNotFound", path, None),
        PermissionDenied => fs_err("FsDenied", path, None),
        AlreadyExists => fs_err("FsExists", path, None),
        _ => fs_err("FsOther", path, Some(e.to_string())),
    }
}

/// `[+-]?digits(.digits)?([eE][+-]?digits)?`, the same grammar in both backends.
fn valid_float(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    let digits = |i: &mut usize| {
        let st = *i;
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
        *i > st
    };
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    if !digits(&mut i) {
        return false;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        if !digits(&mut i) {
            return false;
        }
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        if !digits(&mut i) {
            return false;
        }
    }
    i == b.len()
}

fn scalar(n: i64) -> Option<char> {
    u32::try_from(n).ok().and_then(char::from_u32)
}

fn pcg_step(st: &mut (u64, u64)) -> u32 {
    let old = st.0;
    st.0 = old.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(st.1);
    let xs = (((old >> 18) ^ old) >> 27) as u32;
    xs.rotate_right((old >> 59) as u32)
}

fn pcg_seed(seed: u64, seq: u64) -> (u64, u64) {
    let mut st = (0, (seq << 1) | 1);
    pcg_step(&mut st);
    st.0 = st.0.wrapping_add(seed);
    pcg_step(&mut st);
    st
}

impl<'a> Interp<'a> {
    /// `sys.clock`, `sys.rng`, `sys.env`, `sys.process`.
    pub(super) fn sys_field(&mut self, b: &str) -> Value<'a> {
        match b {
            "sys_stdin" => Value::Cap(Cap::In),
            "sys_clock" => Value::Cap(Cap::Clock),
            "sys_foreign" => Value::Unit,
            "sys_rng" => {
                let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
                let seed = t ^ (u64::from(std::process::id()) << 32) ^ (self.std.borrow().rngs.len() as u64);
                self.std.borrow_mut().rngs.push(pcg_seed(seed, 54));
                Value::Cap(Cap::Rng(self.std.borrow().rngs.len() - 1))
            }
            "sys_random" => Value::Cap(Cap::SecureRandom),
            "sys_env" => Value::Cap(Cap::Env(usize::MAX)),
            "sys_signals" => Value::Cap(Cap::Signals),
            "sys_net" => Value::Net(Rc::new(crate::net::NetObj::new(crate::net::Obj::Cap(crate::net::Policy::default())))),
            _ => Value::Cap(Cap::Process),
        }
    }

    pub(super) fn std_static(&mut self, m: &str, args: Vec<Value<'a>>, span: Span) -> R<Value<'a>> {
        let a0 = args.first().cloned().unwrap_or(Value::Unit);
        if m.starts_with("bytes_") {
            return self.bytes_static(m, &a0, span);
        }
        Ok(match m {
            "float_from_bits" => Value::Float(f64::from_bits(int(&a0) as u64)),
            "parse_float" => {
                let s = str_of(&a0);
                match s.parse::<f64>() {
                    Ok(f) if valid_float(&s) => ok(Value::Float(f)),
                    _ => err(string(format!("`{s}` is not a Float64"))),
                }
            }
            "parse_bool" => match &*str_of(&a0) {
                "true" => ok(Value::Bool(true)),
                "false" => ok(Value::Bool(false)),
                s => err(string(format!("`{s}` is not a Bool"))),
            },
            "from_codes" => {
                let mut s = String::new();
                for c in list_of(&a0).iter() {
                    let n = int(c);
                    match scalar(n) {
                        Some(ch) => s.push(ch),
                        None => return self.panic(span, format!("{n} is not a Unicode scalar value")),
                    }
                }
                string(s)
            }
            "set_empty" => Value::Map(Rc::new(BTreeMap::new())),
            "ptr_null" => Value::Int(0),
            "set_from" => self.map_of(list_of(&a0).iter().map(|x| (x.clone(), Value::Unit)).collect(), span)?,
            "map_from" => {
                let pairs = list_of(&a0).iter().filter_map(|p| if let Value::Tuple(t) = p { Some((t[0].clone(), t[1].clone())) } else { None }).collect();
                self.map_of(pairs, span)?
            }
            "clock_fake" => {
                self.std.borrow_mut().clocks.push(int(&a0));
                self.std.borrow_mut().clocks_born.push(int(&a0));
                Value::Cap(Cap::FakeClock(self.std.borrow().clocks.len() - 1))
            }
            "rng_seeded" => {
                self.std.borrow_mut().rngs.push(pcg_seed(int(&a0) as u64, 54));
                Value::Cap(Cap::Rng(self.std.borrow().rngs.len() - 1))
            }
            "secure_fake" => {
                self.std.borrow_mut().fake_random.push(pcg_seed(int(&a0) as u64, FAKE_RANDOM_STREAM));
                Value::Cap(Cap::FakeSecureRandom(self.std.borrow().fake_random.len() - 1))
            }
            "fs_fake" => {
                self.std.borrow_mut().stores.push(Store::default());
                let store = self.std.borrow().stores.len() - 1;
                self.std.borrow_mut().roots.push((Some(store), String::new()));
                Value::Cap(Cap::FsAt { write: true, id: self.std.borrow().roots.len() - 1 })
            }
            "net_fake" => {
                let policy = crate::net::Policy { fake: Some(Default::default()), ..Default::default() };
                Value::Net(Rc::new(crate::net::NetObj::new(crate::net::Obj::Cap(policy))))
            }
            "signals_fake" => {
                self.std.borrow_mut().fake_signals.push(false);
                Value::Cap(Cap::FakeSignals(self.std.borrow().fake_signals.len() - 1))
            }
            "process_fake" => {
                let programs = list_of(&a0).iter().map(fake_program).collect();
                let fake = Rc::new(FakeRunner { programs, calls: RefCell::default() });
                self.process_value(Runner { only: None, fake: Some(fake) })
            }
            "env_fake" => {
                let v = list_of(&a0)
                    .iter()
                    .filter_map(|p| if let Value::Tuple(t) = p { Some((str_of(&t[0]).to_string(), str_of(&t[1]).to_string())) } else { None })
                    .collect();
                self.std.borrow_mut().envs.push(v);
                Value::Cap(Cap::Env(self.std.borrow().envs.len() - 1))
            }
            _ => return self.panic(span, format!("internal error: no static built-in `{m}`")),
        })
    }

    fn runner(&self, c: Cap) -> Runner {
        match c {
            Cap::ProcessAt(i) => self.std.borrow().processes[i].clone(),
            _ => Runner { only: None, fake: None },
        }
    }

    fn process_value(&mut self, runner: Runner) -> Value<'a> {
        let mut std = self.std.borrow_mut();
        std.processes.push(runner);
        Value::Cap(Cap::ProcessAt(std.processes.len() - 1))
    }

    /// `process.start(spec, previous)`: a `Result[ProcHandle, IoError]`.
    fn process_start(&mut self, c: Cap, spec: &Value<'a>, previous: &Value<'a>, span: Span) -> R<Value<'a>> {
        let Value::Record(r) = spec else { return self.panic(span, "internal error: no process spec") };
        let field = |name: &str| r.fields.iter().find(|(n, _)| &**n == name).map(|(_, v)| v.clone()).unwrap_or(Value::Unit);
        let text = |v: &Value<'a>| str_of(v).to_string();
        let texts = |v: &Value<'a>| list_of(v).iter().map(text).collect::<Vec<_>>();
        let number = |name: &str| if let Value::Int(n) = field(name) { n } else { 0 };
        let flag = |name: &str| matches!(field(name), Value::Bool(true));
        let spec = Spec {
            program: text(&field("program")),
            args: texts(&field("args")),
            dir: text(&field("dir")),
            clear: flag("clear"),
            set: list_of(&field("set")).iter().filter_map(|p| if let Value::Tuple(t) = p { Some((text(&t[0]), text(&t[1]))) } else { None }).collect(),
            unset: texts(&field("unset")),
            stdin: number("stdin"),
            data: if let Value::Bytes(b) = field("data") { b.to_vec() } else { Vec::new() },
            stdout: number("stdout"),
            stderr: number("stderr"),
            group: flag("group"),
        };
        let runner = self.runner(c);
        let mut changed: Vec<String> = spec.unset.iter().cloned().chain(spec.set.iter().map(|(n, _)| n.clone())).collect();
        if spec.clear {
            changed.push("PATH".into());
        }
        if !allows(&runner, &spec.program, &spec.dir, &changed) {
            return Ok(err(io_error(format!("{}: this Process does not allow it", spec.program))));
        }
        // The output of the program before it, which the new one reads.
        let from = list_of(previous).first().and_then(|h| match h {
            Value::Net(n) => match &n.obj {
                Obj::Proc(p) => p.borrow_mut().pipes[1].take(),
                _ => None,
            },
            _ => None,
        });
        let _ = self.out.flush();
        let made = match &runner.fake {
            Some(f) => {
                f.calls.borrow_mut().push(std::iter::once(spec.program.clone()).chain(spec.args.iter().cloned()).collect());
                match f.programs.iter().find(|p| p.name == spec.program) {
                    Some(p) => proc::fake(p, &spec, from),
                    // the words of Unix on every system, as `process.run` has them
                    None => Err(std::io::Error::other("No such file or directory (os error 2)")),
                }
            }
            None => proc::start(&spec, from),
        };
        Ok(match made {
            Ok(p) => ok(Value::Net(Rc::new(NetObj::new(Obj::Proc(RefCell::new(p)))))),
            Err(e) => err(io_error(format!("{}: {e}", spec.program))),
        })
    }

    /// A std built-in method, or `None` when `m` is one of the core built-ins.
    pub(super) fn std_builtin(&mut self, m: &str, recv: &Value<'a>, args: &[Value<'a>], span: Span) -> Option<R<Value<'a>>> {
        if m == "core_panic" {
            return Some(self.panic(span, str_of(recv).to_string()));
        }
        if m == "ptr_is_null" {
            return Some(Ok(Value::Bool(matches!(recv, Value::Int(0)))));
        }
        if m == "ptr_copy_bytes" || m == "ptr_copy_cstr" {
            return Some(crate::ffi::copy(recv, args.first(), m == "ptr_copy_cstr").or_else(|e| self.panic(span, e)));
        }
        let a0 = args.first().cloned().unwrap_or(Value::Unit);
        let a1 = args.get(1).cloned().unwrap_or(Value::Unit);
        let r = match recv {
            Value::Bytes(b) if m.starts_with("crypto_") => self.crypto_method(m, b, args, span),
            Value::Bytes(b) if m == "bytes_match_length" => self.match_length(b, args, span),
            Value::Bytes(b) => self.bytes_method(m, b, &a0, &a1, span),
            Value::Str(s) => self.std_str(m, s, &a0, &a1, span),
            Value::Int(n) => self.std_int(m, *n, &a0, span),
            Value::Sized(k, b) => self.std_sized(m, *k, sized_get(*k, *b), &a0, span),
            Value::Float(f) => self.std_float(m, *f, &a0, span),
            Value::Duration(d) => self.std_dur(m, *d, &a0, span),
            Value::List(l) => self.std_list(m, l.clone(), a0, &a1, span),
            Value::Map(mp) => {
                let k = if m == "set_contains" { self.key(a0.clone(), span) } else { Ok(Key(Value::Unit, None)) };
                k.map(|k| std_map(m, mp, &a0, &k))
            }
            Value::Cap(c) if m == "process_allows" => match args {
                [program, dir, changed] => {
                    let changed: Vec<String> = list_of(changed).iter().map(|x| str_of(x).to_string()).collect();
                    Ok(Some(Value::Bool(allows(&self.runner(*c), &str_of(program), &str_of(dir), &changed))))
                }
                _ => Ok(None),
            },
            Value::Cap(c) => self.std_cap(m, *c, &a0, &a1, span),
            Value::Net(_) if m == "net_tls_upgrade" => match args {
                [stream, name, config] => self.tls_upgrade(stream, name, config, span).map(Some),
                _ => Ok(None),
            },
            Value::Net(o) => self.net_method(m, o, &a0, &a1, span),
            _ => Ok(None),
        };
        match r {
            Ok(Some(v)) => Some(Ok(v)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }

    fn match_length(&mut self, b: &[u8], args: &[Value<'a>], span: Span) -> Opt<'a> {
        let arg = |k: usize| args.get(k).map_or(0, int);
        let (i, j, limit) = (arg(0), arg(1), arg(2));
        let n = b.len() as i64;
        if i < 0 || i > n || j < 0 || j > n || limit < 0 {
            return self.panic(span, format!("match_length({i}, {j}, {limit}) is out of range for length {n}"));
        }
        let same = b[i as usize..].iter().zip(&b[j as usize..]).take(limit as usize).take_while(|(x, y)| x == y).count();
        Ok(Some(Value::Int(same as i64)))
    }

    fn std_str(&mut self, m: &str, s: &Text, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> Opt<'a> {
        Ok(Some(match m {
            "str_find" => match s.find(&*str_of(a0)) {
                Some(b) => some(Value::Int(s.position(b) as i64)),
                None => none(),
            },
            "replace" => {
                let (a, b) = (str_of(a0), str_of(a1));
                if a.is_empty() {
                    Value::Str(s.clone())
                } else {
                    string(s.replace(&*a, &b))
                }
            }
            "str_slice" => {
                let (lo, hi, n) = (int(a0), int(a1), s.char_count() as i64);
                if lo < 0 || hi < lo || hi > n {
                    return self.panic(span, format!("slice {lo}..<{hi} is out of range for length {n}"));
                }
                string(&s[s.offset(lo as usize)..s.offset(hi as usize)])
            }
            "repeat" => {
                let k = int(a0);
                if k < 0 {
                    return self.panic(span, format!("repeat count {k} is negative"));
                }
                if (s.len() as i64).saturating_mul(k) > 1 << 30 {
                    return self.panic(span, "repeat result is too long");
                }
                string(s.repeat(k as usize))
            }
            "codes" => mk(s.chars().map(|c| Value::Int(c as i64)).collect()),
            _ => return Ok(None),
        }))
    }

    fn std_int(&mut self, m: &str, x: i64, a0: &Value<'a>, span: Span) -> Opt<'a> {
        let y = int(a0);
        Ok(Some(Value::Int(match m {
            "to_char" => match scalar(x) {
                Some(c) => return Ok(Some(string(c.to_string()))),
                None => return self.panic(span, format!("{x} is not a Unicode scalar value")),
            },
            "bit_and" => x & y,
            "bit_or" => x | y,
            "bit_xor" => x ^ y,
            "shift_left" | "shift_right" => {
                if !(0..64).contains(&y) {
                    return self.panic(span, format!("shift amount {y} is out of range 0..63"));
                }
                if m == "shift_left" {
                    ((x as u64) << y) as i64
                } else {
                    ((x as u64) >> y) as i64
                }
            }
            "wrapping_add" => x.wrapping_add(y),
            "wrapping_sub" => x.wrapping_sub(y),
            "wrapping_mul" => x.wrapping_mul(y),
            "bit_not" => !x,
            _ => return Ok(None),
        })))
    }

    fn std_float(&mut self, m: &str, f: f64, a0: &Value<'a>, span: Span) -> Opt<'a> {
        Ok(Some(match m {
            "powf" => Value::Float(crate::pow::pow(f, flt(a0))),
            "is_nan" => Value::Bool(f.is_nan()),
            "float_bits" => Value::Int(f.to_bits() as i64),
            "format_float" => {
                let p = int(a0);
                if !(0..=30).contains(&p) {
                    return self.panic(span, format!("format precision {p} is out of range 0..30"));
                }
                string(if f.is_nan() {
                    "NaN".to_string()
                } else if f.is_infinite() {
                    if f > 0.0 { "inf" } else { "-inf" }.to_string()
                } else {
                    format!("{:.*}", p as usize, f)
                })
            }
            _ => return Ok(None),
        }))
    }

    fn std_dur(&mut self, m: &str, d: i64, a0: &Value<'a>, span: Span) -> Opt<'a> {
        let o = dur(a0);
        Ok(Some(match m {
            "to_millis" => Value::Int(d),
            "dur_add" | "dur_sub" => match if m == "dur_add" { d.checked_add(o) } else { d.checked_sub(o) } {
                Some(v) => Value::Duration(v),
                None => return self.panic(span, "duration overflow"),
            },
            _ => return Ok(None),
        }))
    }

    fn std_list(&mut self, m: &str, l: Rc<Vec<Value<'a>>>, a0: Value<'a>, a1: &Value<'a>, span: Span) -> Opt<'a> {
        let len = l.len() as i64;
        Ok(Some(match m {
            "binary_search" => {
                let (mut lo, mut hi) = (0usize, l.len());
                let want = self.order_form(&a0, span)?;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    match cmp_values(&self.order_form(&l[mid], span)?, &want) {
                        std::cmp::Ordering::Less => lo = mid + 1,
                        std::cmp::Ordering::Greater => hi = mid,
                        std::cmp::Ordering::Equal => return Ok(Some(ok(Value::Int(mid as i64)))),
                    }
                }
                err(Value::Int(lo as i64))
            }
            "index_of" => match l.iter().position(|x| values_eq(x, &a0)) {
                Some(i) => some(Value::Int(i as i64)),
                None => none(),
            },
            "list_min" | "list_max" => {
                let want = if m == "list_min" { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater };
                let mut best: Option<(Value<'a>, &Value<'a>)> = None;
                for x in l.iter() {
                    let f = self.order_form(x, span)?;
                    if best.as_ref().is_none_or(|(b, _)| cmp_values(&f, b) == want) {
                        best = Some((f, x));
                    }
                }
                match best {
                    Some((_, b)) => some(b.clone()),
                    None => none(),
                }
            }
            "list_sum" => match l.iter().try_fold(0i64, |a, x| a.checked_add(int(x))) {
                Some(v) => Value::Int(v),
                None => return self.panic(span, "integer overflow: the sum of the list"),
            },
            "list_sum_float" => Value::Float(l.iter().fold(0.0, |a, x| a + flt(x))),
            "to_set" => self.map_of(l.iter().map(|x| (x.clone(), Value::Unit)).collect(), span)?,
            "list_slice" => {
                let (lo, hi) = (int(&a0), int(a1));
                if lo < 0 || hi < lo || hi > len {
                    return self.panic(span, format!("slice {lo}..<{hi} is out of range for length {len}"));
                }
                mk(l[lo as usize..hi as usize].to_vec())
            }
            _ => return Ok(None),
        }))
    }

    fn std_cap(&mut self, m: &str, c: Cap, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> Opt<'a> {
        if let Some(v) = self.file_op(m, c, a0, a1, span)? {
            return Ok(Some(v));
        }
        if m == "fs_notifier" {
            return Ok(Some(self.fs_notifier(c, a0)));
        }
        if m == "fs_await_notice" {
            return self.fs_await_notice(a0, dur(a1), span).map(Some);
        }
        if m.starts_with("fs_") || (m == "read_text" && matches!(c, Cap::FsAt { .. })) {
            return self.fs_op(m, c, a0, a1, span).map(Some);
        }
        Ok(Some(match (m, c) {
            ("out_write_bytes", Cap::Out) => {
                self.out.write(file_data(a0));
                Value::Unit
            }
            ("out_write_bytes", Cap::ErrOut) => {
                self.write_err(file_data(a0));
                Value::Unit
            }
            ("out_is_terminal", Cap::Out | Cap::ErrOut) => {
                use std::io::IsTerminal;
                Value::Bool(if matches!(c, Cap::Out) { std::io::stdout().is_terminal() } else { std::io::stderr().is_terminal() })
            }
            ("in_take", Cap::In) => self.stdin_take(if matches!(a0, Value::Bool(true)) { super::stdin::Want::Line } else { super::stdin::Want::All }, span)?,
            ("in_some", Cap::In) => self.stdin_take(super::stdin::Want::Some, span)?,
            // A host that reads the real input itself keeps its terminal as it is.
            ("in_raw", Cap::In) => {
                let _ = self.out.flush();
                Value::Bool(!self.std.borrow().no_stdin && super::stdin::raw::set(matches!(a0, Value::Bool(true))))
            }
            ("out_width" | "out_height", Cap::Out | Cap::ErrOut) => {
                let size = super::stdin::raw::size(if matches!(c, Cap::Out) { 1 } else { 2 });
                match size.map(|(rows, columns)| if m == "out_width" { columns } else { rows }).filter(|n| *n > 0) {
                    Some(n) => some(Value::Int(i64::from(n))),
                    None => none(),
                }
            }
            ("out_screen", Cap::Out) => {
                let (enter, leave) = (str_of(a0).to_string(), str_of(a1).to_string());
                if enter.len() > 256 || leave.len() > 256 {
                    return self.panic(span, "`set_screen` takes at most 256 bytes of each");
                }
                let _ = self.out.flush();
                // A host that reads the real input itself keeps its terminal as it is.
                if !self.std.borrow().no_stdin {
                    super::stdin::raw::screen(&enter, &leave);
                }
                Value::Unit
            }
            ("out_resumes", Cap::Out) => Value::Int(super::stdin::raw::resumes()),
            ("out_suspend", Cap::Out) => {
                let _ = self.out.flush();
                super::stdin::raw::suspend();
                Value::Unit
            }
            ("in_ready", Cap::In) => self.stdin_ready(dur(a0), span)?,
            ("read_only", Cap::FsAt { id, .. }) => Value::Cap(Cap::FsAt { write: false, id }),
            ("clock_now", Cap::Clock) => {
                let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
                rec("Instant", vec![("unix_millis", Value::Int(ms))])
            }
            ("clock_now", Cap::FakeClock(i)) => rec("Instant", vec![("unix_millis", Value::Int(self.std.borrow().clocks[i]))]),
            ("clock_ticks", Cap::Clock) => Value::Duration(self.std.borrow_mut().start.get_or_insert_with(std::time::Instant::now).elapsed().as_millis() as i64),
            ("clock_ticks", Cap::FakeClock(i)) => Value::Duration(self.std.borrow().clocks[i]),
            ("clock_sleep", Cap::Clock) => {
                let _ = self.out.flush();
                let ms = dur(a0).max(0) as u64;
                if self.handler_depth > 0 {
                    self.handler_sleep(ms, span)?;
                } else {
                    self.parked(|s| s.sched.sleep(s.me, ms)).map_err(|m| self.block_panic(m, span))?;
                }
                Value::Unit
            }
            ("clock_yield", Cap::Clock | Cap::FakeClock(_)) => {
                if self.handler_depth == 0 {
                    self.parked(|s| s.sched.yield_now(s.me)).map_err(|m| self.block_panic(m, span))?;
                }
                Value::Unit
            }
            ("clock_sleep", Cap::FakeClock(i)) => {
                self.fake_sleep(i, dur(a0).max(0), span)?;
                Value::Unit
            }
            ("clock_advance", Cap::FakeClock(i)) => {
                let clock = &mut self.std.borrow_mut().clocks[i];
                *clock = clock.saturating_add(dur(a0).max(0));
                Value::Unit
            }
            ("clock_advance", _) => return self.panic(span, "`advance` needs a fake clock (`Clock.fake`)"),
            ("rng_next", Cap::Rng(i)) => Value::Int(i64::from(pcg_step(&mut self.std.borrow_mut().rngs[i]))),
            ("rng_next_u64", Cap::Rng(i)) => Value::Int(self.rng_u64(i) as i64),
            ("secure_next_u64", _) => {
                let b = self.random_bytes(c, 8, "int_in", span)?;
                Value::Int(b.iter().fold(0u64, |x, b| x << 8 | u64::from(*b)) as i64)
            }
            ("secure_bytes", _) => {
                let n = int(a0);
                Value::Bytes(Rc::new(self.random_bytes(c, n, "bytes", span)?))
            }
            ("secure_token_hex", _) => {
                use std::fmt::Write as _;
                let n = int(a0);
                let b = self.random_bytes(c, n, "token_hex", span)?;
                let mut s = String::new();
                if s.try_reserve_exact(b.len().saturating_mul(2)).is_err() {
                    return self.panic(span, format!("SecureRandom.token_hex: cannot allocate {n} bytes"));
                }
                for x in b {
                    let _ = write!(s, "{x:02x}");
                }
                string(s)
            }
            ("env_get", Cap::Env(i)) => {
                let k = str_of(a0);
                let v = if i == usize::MAX {
                    // No name holds a `=`; some systems (macOS) would ignore what follows it.
                    if k.contains('=') { None } else { std::env::var(&*k).ok() }
                } else { self.std.borrow().envs[i].iter().find(|(n, _)| **n == *k).map(|(_, v)| v.clone()) };
                match v {
                    Some(v) => some(string(v)),
                    None => none(),
                }
            }
            ("env_vars", Cap::Env(i)) => {
                let mut v: Vec<(String, String)> = if i == usize::MAX { real_env() } else { self.std.borrow().envs[i].clone() };
                v.sort();
                mk(v.into_iter().map(|(a, b)| pair(string(a), string(b))).collect())
            }
            ("signals_watch", Cap::Signals) => {
                crate::signals::watch();
                Value::Unit
            }
            ("signals_watch", Cap::FakeSignals(_)) => Value::Unit,
            ("signals_requested", Cap::Signals | Cap::FakeSignals(_)) => Value::Bool(self.stop_requested(c)),
            ("signals_wait", Cap::Signals | Cap::FakeSignals(_)) => self.stop_wait(c, dur(a0), span)?,
            ("signals_raise", Cap::FakeSignals(i)) => {
                self.std.borrow_mut().fake_signals[i] = true;
                Value::Unit
            }
            ("signals_raise", Cap::Signals) => return self.panic(span, "`raise` needs fake signals (`Signals.fake`)"),
            ("process_only", Cap::Process | Cap::ProcessAt(_)) => {
                let mut runner = self.runner(c);
                let names: Vec<String> = list_of(a0).iter().map(|x| str_of(x).to_string()).collect();
                runner.only = Some(match runner.only {
                    Some(old) => names.into_iter().filter(|n| old.contains(n)).collect(),
                    None => names,
                });
                self.process_value(runner)
            }
            ("process_calls", Cap::Process | Cap::ProcessAt(_)) => {
                let Some(fake) = self.runner(c).fake else { return self.panic(span, "`calls` needs a fake process (`Process.fake`)") };
                let calls = fake.calls.borrow().iter().map(|argv| Value::List(Rc::new(argv.iter().map(|a| string(a.clone())).collect()))).collect();
                Value::List(Rc::new(calls))
            }
            ("process_start", Cap::Process | Cap::ProcessAt(_)) => self.process_start(c, a0, a1, span)?,
            ("process_run", Cap::ProcessAt(_)) if self.runner(c).fake.is_some() => {
                let runner = self.runner(c);
                let cmd = str_of(a0).to_string();
                let found = runner.fake.as_ref().and_then(|f| {
                    let mut argv = vec![cmd.clone()];
                    argv.extend(list_of(a1).iter().map(|x| str_of(x).to_string()));
                    f.calls.borrow_mut().push(argv);
                    f.programs.iter().find(|p| p.name == cmd).cloned()
                });
                match found {
                    _ if !allows(&runner, &cmd, "", &[]) => err(io_error(format!("{cmd}: this Process does not allow it"))),
                    Some(p) => ok(rec("ProcessOutput", vec![("status", Value::Int(p.status)), ("stdout", string(p.stdout)), ("stderr", string(p.stderr))])),
                    None => err(io_error(format!("{cmd}: No such file or directory (os error 2)"))),
                }
            }
            ("process_run", Cap::ProcessAt(_)) if !allows(&self.runner(c), &str_of(a0), "", &[]) => err(io_error(format!("{}: this Process does not allow it", str_of(a0)))),
            ("process_exit", Cap::ProcessAt(_)) => return self.panic(span, "a narrowed or fake `Process` cannot end the program"),
            ("process_run", Cap::Process | Cap::ProcessAt(_)) => {
                let cmd = str_of(a0);
                let args: Vec<String> = list_of(a1).iter().map(|x| str_of(x).to_string()).collect();
                let _ = self.out.flush();
                if let Some(e) = proc::batch_refused(&cmd) {
                    return Ok(Some(err(io_error(format!("{cmd}: {e}")))));
                }
                match std::process::Command::new(&*cmd).args(&args).output() {
                    Ok(o) => ok(rec(
                        "ProcessOutput",
                        vec![
                            ("status", Value::Int(i64::from(o.status.code().unwrap_or(-1)))),
                            ("stdout", string(String::from_utf8_lossy(&o.stdout).into_owned())),
                            ("stderr", string(String::from_utf8_lossy(&o.stderr).into_owned())),
                        ],
                    )),
                    Err(e) => err(io_error(format!("{cmd}: {}", proc::spawn_error(e)))),
                }
            }
            ("process_exit", Cap::Process) => {
                let failed = self.end_output();
                let mut code = int(a0) as i32;
                if let Some(e) = failed.filter(|_| code == 0) {
                    eprintln!("error: cannot write to standard output: {e}");
                    code = 1;
                }
                std::process::exit(code)
            }
            _ => return Ok(None),
        }))
    }

    fn stop_requested(&self, c: Cap) -> bool {
        match c {
            Cap::FakeSignals(i) => self.std.borrow().fake_signals[i],
            _ => {
                crate::signals::watch();
                crate::signals::requested()
            }
        }
    }

    /// Wait up to `ms` for a request to stop, while other tasks run.
    fn stop_wait(&mut self, c: Cap, ms: i64, span: Span) -> R<Value<'a>> {
        let now = std::time::Instant::now;
        let until = now().checked_add(std::time::Duration::from_millis(ms.max(0) as u64));
        loop {
            if self.stop_requested(c) || until.is_some_and(|u| self.timed_out(u)) {
                return Ok(Value::Bool(self.stop_requested(c)));
            }
            let next = now() + std::time::Duration::from_millis(10);
            let next = until.map_or(next, |u| u.min(next));
            self.block_for(crate::sched::Wait { what: "wait for a signal (I/O)".into(), keys: Vec::new(), until: Some(next), io: None }, span)?;
        }
    }

    /// The next bytes of `sys.random`, or of a fake's stream. There is no weaker source to fall
    /// back on: when the operating system gives none, the program panics.
    fn random_fill(&mut self, c: Cap, buf: &mut [u8], span: Span) -> R<()> {
        if let Cap::FakeSecureRandom(i) = c {
            let st = &mut self.std.borrow_mut().fake_random[i];
            buf.iter_mut().for_each(|b| *b = (pcg_step(st) >> 24) as u8);
        } else if mizan_tls::crypto::random::fill(buf).is_err() {
            return self.panic(span, "cannot read random bytes from the operating system");
        }
        Ok(())
    }

    fn random_bytes(&mut self, c: Cap, n: i64, what: &str, span: Span) -> R<Vec<u8>> {
        if n < 0 {
            return self.panic(span, format!("SecureRandom.{what}: length {n} is negative"));
        }
        let mut b = Vec::new();
        if usize::try_from(n).ok().and_then(|k| b.try_reserve_exact(k).ok().map(|()| b.resize(k, 0))).is_none() {
            return self.panic(span, format!("SecureRandom.{what}: cannot allocate {n} bytes"));
        }
        self.random_fill(c, &mut b, span)?;
        Ok(b)
    }

    fn rng_u64(&mut self, i: usize) -> u64 {
        let std = &mut *self.std.borrow_mut();
        let st = &mut std.rngs[i];
        (u64::from(pcg_step(st)) << 32) | u64::from(pcg_step(st))
    }

    fn fs_target(&self, c: Cap, p: &str) -> Result<Target, Value<'a>> {
        let Cap::FsAt { id, .. } = c else { return Ok(Target::Real(PathBuf::from(p))) };
        let std = self.std.borrow();
        let (store, root) = &std.roots[id];
        let mut comps = Vec::new();
        for part in p.split('/') {
            match part {
                "" | "." => {}
                ".." => return Err(fs_err("FsEscapes", p, None)),
                x => comps.push(x),
            }
        }
        let rel = comps.join("/");
        match store {
            Some(s) => Ok(Target::Fake(*s, if root.is_empty() { rel } else if rel.is_empty() { root.clone() } else { format!("{root}/{rel}") })),
            None => confined(root, p).map(Target::Real).ok_or_else(|| fs_err("FsEscapes", p, None)),
        }
    }

    /// `fs.notifier(dirs)`: an inotify descriptor, as a pipe, that becomes readable when
    /// something happens in one of the directories that the capability reaches.
    fn fs_notifier(&mut self, c: Cap, dirs: &Value<'a>) -> Value<'a> {
        let real: Vec<PathBuf> = list_of(dirs)
            .iter()
            .filter_map(|d| match self.fs_target(c, &str_of(d)) {
                Ok(Target::Real(p)) => Some(p),
                _ => None,
            })
            .collect();
        match watch::open(&real) {
            Some(f) => some(super::netcall::wrap(Obj::Pipe(RefCell::new(Some(proc::end(f))), RefCell::new(Vec::new())))),
            None => none(),
        }
    }

    pub(super) fn fake_clocks(&self) -> Vec<i64> {
        self.std.borrow().clocks.clone()
    }

    /// `sleep` on a fake clock moves it on, but not past the deadline of a scope around this task,
    /// counted in its own time from the scope's start (or from its own, if that was later).
    fn fake_sleep(&mut self, i: usize, ms: i64, span: Span) -> R<()> {
        let (now, born) = (self.std.borrow().clocks[i], self.std.borrow().clocks_born[i]);
        let mut first: Option<(i64, std::time::Duration)> = None;
        let mut l = self.limits.as_deref();
        while let Some(s) = l {
            let end = s.clocks.get(i).unwrap_or(&born).saturating_add(s.deadline.as_millis() as i64);
            if first.is_none_or(|(e, _)| end < e) {
                first = Some((end, s.deadline));
            }
            l = s.up.as_deref();
        }
        let then = now.saturating_add(ms);
        let over = first.filter(|(end, _)| then > *end);
        self.std.borrow_mut().clocks[i] = over.map_or(then, |(end, _)| end.max(now));
        match over {
            Some((_, d)) => self.panic(span, crate::sched::over_text(d)),
            None => Ok(()),
        }
    }

    /// An actor handler cannot block: there the whole thread sleeps, until the deadline of the
    /// actor's scope at most.
    fn handler_sleep(&mut self, ms: u64, span: Span) -> R<()> {
        let now = std::time::Instant::now();
        let wanted = std::time::Duration::from_millis(ms);
        if let Some((end, d)) = self.end {
            let left = end.saturating_duration_since(now);
            if left < wanted || left.is_zero() {
                std::thread::sleep(left);
                return self.panic(span, crate::sched::over_text(d));
            }
        }
        std::thread::sleep(wanted);
        Ok(())
    }

    /// `fs.await_notice(notifier, limit)`: the time waited.
    fn fs_await_notice(&mut self, notice: &Value<'a>, limit: i64, span: Span) -> R<Value<'a>> {
        let started = std::time::Instant::now();
        let ms = limit.max(0) as u64;
        let _ = self.out.flush();
        let file = match notice {
            Value::Variant(v) => v.fields.first().and_then(|(_, x)| match x {
                Value::Net(n) => Some(n.clone()),
                _ => None,
            }),
            _ => None,
        };
        match &file {
            Some(n) if self.handler_depth == 0 => {
                let Obj::Pipe(f, _) = &n.obj else { return self.panic(span, "not a notifier") };
                let fd = f.borrow().as_ref().map(crate::iowait::fd);
                let Some(fd) = fd else { return self.panic(span, "the notifier is closed") };
                let mut poll = super::netcall::Poll { deadline: started.checked_add(std::time::Duration::from_millis(ms)), hard: None };
                if !watch::drain(f.borrow_mut().as_mut().and_then(proc::file)) && self.io_pause("a file to change", fd, false, &mut poll, span)? {
                    // The rest of a burst, such as an editor writing a file in several steps.
                    self.parked(|s| s.sched.sleep(s.me, 20)).map_err(|m| self.block_panic(m, span))?;
                    watch::drain(f.borrow_mut().as_mut().and_then(proc::file));
                }
            }
            _ if self.handler_depth > 0 => self.handler_sleep(ms, span)?,
            _ => self.parked(|s| s.sched.sleep(s.me, ms)).map_err(|m| self.block_panic(m, span))?,
        }
        Ok(Value::Duration(started.elapsed().as_millis() as i64))
    }

    fn fs_op(&mut self, m: &str, c: Cap, a0: &Value<'a>, a1: &Value<'a>, span: Span) -> R<Value<'a>> {
        let p = str_of(a0).to_string();
        let t = match self.fs_target(c, &p) {
            Ok(t) => t,
            Err(e) => {
                return Ok(match m {
                    "fs_exists" => Value::Bool(false),
                    "fs_under" => return self.panic(span, format!("`under({p})` escapes the root")),
                    _ => e,
                })
            }
        };
        if m == "fs_under" {
            let write = matches!(c, Cap::Fs | Cap::FsAt { write: true, .. });
            let entry = match t {
                Target::Fake(s, k) => (Some(s), k),
                Target::Real(pb) => {
                    let abs = std::fs::canonicalize(&pb).unwrap_or_else(|_| std::env::current_dir().map(|d| d.join(&pb)).unwrap_or(pb));
                    (None, abs.display().to_string())
                }
            };
            self.std.borrow_mut().roots.push(entry);
            return Ok(Value::Cap(Cap::FsAt { write, id: self.std.borrow().roots.len() - 1 }));
        }
        if m == "fs_set_permissions" && !matches!(a1, Value::Int(0..=0o7777)) {
            return self.panic(span, format!("set_permissions: {} is not a mode in 0..=0o7777", show(a1, false)));
        }
        if matches!(m, "fs_remove_dir" | "fs_remove_dir_all") {
            if let Cap::FsAt { id, .. } = c {
                let root = &self.std.borrow().roots[id].1;
                let is_root = match &t {
                    Target::Real(pb) => pb.as_os_str() == root.as_str(),
                    Target::Fake(_, k) => k == root,
                };
                if is_root {
                    return Ok(fs_err("FsOther", &p, Some("cannot remove the root of the file system".into())));
                }
            }
        }
        let t2 = if m == "fs_rename" {
            match self.fs_target(c, &str_of(a1)) {
                Ok(t) => Some(t),
                Err(e) => return Ok(e),
            }
        } else {
            None
        };
        let unit = || ok(Value::Unit);
        let narrowed = matches!(c, Cap::FsAt { .. });
        Ok(match t {
            Target::Real(pb) => match m {
                "read_text" | "fs_read_text" => match read_data(&pb, narrowed).and_then(|b| String::from_utf8(b).map_err(|_| not_utf8())) {
                    Ok(s) => ok(string(s)),
                    Err(e) => io_fs(&p, &e),
                },
                "fs_read_bytes" => match read_data(&pb, narrowed) {
                    Ok(b) => ok(Value::Bytes(Rc::new(b))),
                    Err(e) => io_fs(&p, &e),
                },
                "fs_exists" => Value::Bool(pb.exists()),
                "fs_list_dir" => match std::fs::read_dir(&pb) {
                    Ok(rd) => {
                        let mut names: Vec<String> = rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
                        names.sort();
                        ok(mk(names.into_iter().map(string).collect()))
                    }
                    Err(e) => io_fs(&p, &e),
                },
                "fs_metadata" => match std::fs::metadata(&pb) {
                    Ok(md) => ok(file_info(md.len(), md.is_dir(), std::fs::symlink_metadata(&pb).is_ok_and(|l| l.file_type().is_symlink()))),
                    Err(e) => io_fs(&p, &e),
                },
                "fs_write_text" | "fs_write_bytes" | "fs_append_text" | "fs_append_bytes" => {
                    use std::io::Write as _;
                    let mut o = std::fs::OpenOptions::new();
                    if m.starts_with("fs_append") {
                        o.append(true);
                    } else {
                        o.write(true).truncate(true);
                    }
                    match open_data(o.create(true), &pb, narrowed).and_then(|mut f| f.write_all(file_data(a1))) {
                        Ok(()) => unit(),
                        Err(e) => io_fs(&p, &e),
                    }
                }
                "fs_create_dir" => match std::fs::create_dir(&pb) {
                    Ok(()) => unit(),
                    Err(e) => io_fs(&p, &e),
                },
                "fs_remove_dir" => match std::fs::remove_dir(&pb) {
                    Ok(()) => unit(),
                    Err(e) => io_fs(&p, &e),
                },
                // Removes a symbolic link, never what it names, at any depth.
                "fs_remove_dir_all" => match std::fs::remove_dir_all(&pb) {
                    Ok(()) => unit(),
                    Err(e) => io_fs(&p, &e),
                },
                "fs_modified" => match std::fs::metadata(&pb).and_then(|md| md.modified()) {
                    Ok(at) => {
                        let nanos = match at.duration_since(std::time::UNIX_EPOCH) {
                            Ok(d) => d.as_nanos() as i128,
                            Err(e) => -(e.duration().as_nanos() as i128),
                        };
                        ok(rec("Instant", vec![("unix_millis", Value::Int(nanos.div_euclid(1_000_000) as i64))]))
                    }
                    Err(e) => io_fs(&p, &e),
                },
                "fs_real_path" => match real_path(&pb) {
                    Ok(path) => match path.to_str() {
                        Some(s) => ok(string(s)),
                        None => fs_err("FsOther", &p, Some("the real path is not valid UTF-8".into())),
                    },
                    Err(e) => io_fs(&p, &e),
                },
                "fs_permissions" => match std::fs::metadata(&pb) {
                    Ok(md) => {
                        #[cfg(unix)]
                        let mode = i64::from(std::os::unix::fs::PermissionsExt::mode(&md.permissions()) & 0o7777);
                        #[cfg(not(unix))]
                        let mode = if md.permissions().readonly() { 0o444 } else { 0o644 };
                        ok(Value::Int(mode))
                    }
                    Err(e) => io_fs(&p, &e),
                },
                "fs_set_permissions" => {
                    let Value::Int(mode) = a1 else { return self.panic(span, "internal error: mode") };
                    #[cfg(unix)]
                    let r = std::fs::set_permissions(&pb, std::os::unix::fs::PermissionsExt::from_mode(*mode as u32));
                    #[cfg(not(unix))]
                    let r = std::fs::metadata(&pb).and_then(|md| {
                        let mut perm = md.permissions();
                        perm.set_readonly(mode & 0o200 == 0);
                        std::fs::set_permissions(&pb, perm)
                    });
                    match r {
                        Ok(()) => unit(),
                        Err(e) => io_fs(&p, &e),
                    }
                }
                "fs_create_dir_all" => match std::fs::create_dir_all(&pb) {
                    Ok(()) => unit(),
                    Err(e) => io_fs(&p, &e),
                },
                "fs_remove_file" => match std::fs::remove_file(&pb) {
                    Ok(()) => unit(),
                    Err(e) => io_fs(&p, &e),
                },
                _ => match t2 {
                    Some(Target::Real(to)) => match std::fs::rename(&pb, &to) {
                        Ok(()) => unit(),
                        Err(e) => io_fs(&p, &e),
                    },
                    _ => fs_err("FsOther", &p, Some("internal error: rename".into())),
                },
            },
            Target::Fake(s, k) => {
                let std = &mut *self.std.borrow_mut();
                let st = &mut std.stores[s];
                let parent_ok = |st: &Store, k: &str| k.rsplit_once('/').is_none_or(|(par, _)| st.dirs.contains(par));
                match m {
                    "read_text" | "fs_read_text" => match st.files.get(&k) {
                        Some(i) => match std::str::from_utf8(&i.borrow().data) {
                            Ok(s) => ok(string(s)),
                            Err(_) => fs_err("FsOther", &p, Some("stream did not contain valid UTF-8".into())),
                        },
                        None => fs_err("FsNotFound", &p, None),
                    },
                    "fs_read_bytes" => match st.files.get(&k) {
                        Some(i) => ok(Value::Bytes(Rc::new(i.borrow().data.clone()))),
                        None => fs_err("FsNotFound", &p, None),
                    },
                    "fs_exists" => Value::Bool(k.is_empty() || st.files.contains_key(&k) || st.dirs.contains(&k)),
                    "fs_list_dir" => {
                        if !(k.is_empty() || st.dirs.contains(&k)) {
                            fs_err("FsNotFound", &p, None)
                        } else {
                            let pre = if k.is_empty() { String::new() } else { format!("{k}/") };
                            let names: BTreeSet<String> = st
                                .files
                                .keys()
                                .chain(st.dirs.iter())
                                .filter_map(|x| x.strip_prefix(&pre))
                                .filter(|r| !r.is_empty() && !r.contains('/'))
                                .map(String::from)
                                .collect();
                            ok(mk(names.into_iter().map(string).collect()))
                        }
                    }
                    "fs_metadata" => match st.files.get(&k) {
                        Some(i) => ok(file_info(i.borrow().data.len() as u64, false, false)),
                        None if k.is_empty() || st.dirs.contains(&k) => ok(file_info(0, true, false)),
                        None => fs_err("FsNotFound", &p, None),
                    },
                    "fs_write_text" | "fs_append_text" | "fs_write_bytes" | "fs_append_bytes" => {
                        if !parent_ok(st, &k) {
                            fs_err("FsNotFound", &p, None)
                        } else if k.is_empty() || st.dirs.contains(&k) {
                            fs_err("FsOther", &p, Some("is a directory".into()))
                        } else {
                            st.ticks += 1;
                            let mut i = st.files.entry(k).or_default().borrow_mut();
                            i.mtime = st.ticks;
                            let f = &mut i.data;
                            if m.starts_with("fs_write") {
                                f.clear();
                            }
                            f.extend_from_slice(file_data(a1));
                            unit()
                        }
                    }
                    "fs_create_dir_all" => {
                        let mut acc = String::new();
                        let mut bad = false;
                        for part in k.split('/').filter(|x| !x.is_empty()) {
                            if !acc.is_empty() {
                                acc.push('/');
                            }
                            acc.push_str(part);
                            if st.files.contains_key(&acc) {
                                bad = true;
                                break;
                            }
                            st.dirs.insert(acc.clone());
                        }
                        if bad {
                            fs_err("FsExists", &p, None)
                        } else {
                            unit()
                        }
                    }
                    "fs_create_dir" => {
                        if k.is_empty() || st.dirs.contains(&k) || st.files.contains_key(&k) {
                            fs_err("FsExists", &p, None)
                        } else if !parent_ok(st, &k) {
                            fs_err("FsNotFound", &p, None)
                        } else {
                            st.dirs.insert(k);
                            unit()
                        }
                    }
                    "fs_remove_dir" | "fs_remove_dir_all" => {
                        let pre = format!("{k}/");
                        if st.files.contains_key(&k) {
                            fs_err("FsOther", &p, Some("Not a directory (os error 20)".into()))
                        } else if !st.dirs.contains(&k) {
                            fs_err("FsNotFound", &p, None)
                        } else if m == "fs_remove_dir" && st.files.keys().chain(st.dirs.iter()).any(|x| x.starts_with(&pre)) {
                            fs_err("FsOther", &p, Some("Directory not empty (os error 39)".into()))
                        } else {
                            st.files.retain(|x, _| !x.starts_with(&pre));
                            st.dirs.retain(|x| x != &k && !x.starts_with(&pre));
                            st.dir_modes.retain(|x, _| x != &k && !x.starts_with(&pre));
                            unit()
                        }
                    }
                    "fs_real_path" => fs_err("FsOther", &p, Some("an in-memory file system has no real path".into())),
                    "fs_modified" | "fs_permissions" | "fs_set_permissions" => {
                        let new = if let Value::Int(n) = a1 { *n } else { 0 };
                        let time = m == "fs_modified";
                        let at = |t: i64| ok(rec("Instant", vec![("unix_millis", Value::Int(t))]));
                        if let Some(i) = st.files.get(&k) {
                            let mut i = i.borrow_mut();
                            match m {
                                "fs_set_permissions" => {
                                    i.mode = Some(new);
                                    unit()
                                }
                                _ if time => at(i.mtime),
                                _ => ok(Value::Int(i.mode.unwrap_or(0o644))),
                            }
                        } else if k.is_empty() || st.dirs.contains(&k) {
                            match m {
                                "fs_set_permissions" => {
                                    st.dir_modes.insert(k, new);
                                    unit()
                                }
                                _ if time => at(0),
                                _ => ok(Value::Int(st.dir_modes.get(&k).copied().unwrap_or(0o755))),
                            }
                        } else {
                            fs_err("FsNotFound", &p, None)
                        }
                    }
                    "fs_remove_file" => match st.files.remove(&k) {
                        Some(_) => unit(),
                        None => fs_err("FsNotFound", &p, None),
                    },
                    _ => match t2 {
                        Some(Target::Fake(_, to)) => {
                            if !parent_ok(st, &to) {
                                fs_err("FsNotFound", &str_of(a1), None)
                            } else {
                                match st.files.remove(&k) {
                                    Some(b) => {
                                        st.files.insert(to, b);
                                        unit()
                                    }
                                    None => fs_err("FsNotFound", &p, None),
                                }
                            }
                        }
                        _ => fs_err("FsOther", &p, Some("internal error: rename".into())),
                    },
                }
            }
        })
    }

    pub(super) fn std_builtin_mut(&mut self, m: &str, place: &Place<'a>, args: &[Value<'a>], span: Span) -> Option<R<Value<'a>>> {
        if !matches!(m, "map_update" | "set_insert" | "set_remove") && !m.starts_with("list_") {
            return None;
        }
        if m == "list_sort_by" || m == "list_sort" && self.program.order_keys {
            // Finding the keys runs the program's code, which can panic: the list changes after it.
            let old = match self.at(place) {
                Ok(v) => v.clone(),
                Err(e) => return Some(self.panic(span, e)),
            };
            let new = match self.builtin(if m == "list_sort" { "sorted" } else { "sorted_by" }, old, args.to_vec(), span) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            if let Ok(at) = self.at_mut(place) {
                *at = new;
            }
            return Some(Ok(Value::Unit));
        }
        let a0 = args.first().cloned().unwrap_or(Value::Unit);
        let a1 = args.get(1).cloned().unwrap_or(Value::Unit);
        let key = match m {
            "map_update" | "set_insert" | "set_remove" => match self.key(a0.clone(), span) {
                Ok(k) => k,
                Err(e) => return Some(Err(e)),
            },
            _ => Key(Value::Unit, None),
        };
        if m == "map_update" {
            let old = match self.at_mut(place) {
                Ok(Value::Map(mp)) => mp.get(&key).cloned().unwrap_or(a1),
                _ => return Some(self.panic(span, "internal error: bad map_update")),
            };
            let f = args.get(2).cloned().unwrap_or(Value::Unit);
            let nv = match self.call_value(&f, vec![old], span) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            if let Ok(Value::Map(mp)) = self.at_mut(place) {
                Rc::make_mut(mp).insert(key, nv);
            }
            return Some(Ok(Value::Unit));
        }
        let res: Result<Value<'a>, String> = match (m, self.at_mut(place)) {
            ("list_insert", Ok(Value::List(l))) => {
                let (i, n) = (int(&a0), l.len() as i64);
                if i < 0 || i > n {
                    Err(format!("insert index {i} is out of range for length {n}"))
                } else {
                    Rc::make_mut(l).insert(i as usize, a1);
                    Ok(Value::Unit)
                }
            }
            ("list_sort" | "list_reverse" | "list_append", Ok(Value::List(l))) => {
                let l = Rc::make_mut(l);
                match m {
                    "list_sort" => l.sort_by(cmp_values),
                    "list_reverse" => l.reverse(),
                    _ => l.extend(list_of(&a0).iter().cloned()),
                }
                Ok(Value::Unit)
            }
            ("list_remove", Ok(Value::List(l))) => {
                let (i, n) = (int(&a0), l.len() as i64);
                if i < 0 || i >= n {
                    Err(format!("remove index {i} is out of range for length {n}"))
                } else {
                    Ok(Rc::make_mut(l).remove(i as usize))
                }
            }
            ("set_insert", Ok(Value::Map(mp))) => Ok(Value::Bool(Rc::make_mut(mp).insert(key, Value::Unit).is_none())),
            ("set_remove", Ok(Value::Map(mp))) => Ok(Value::Bool(Rc::make_mut(mp).remove(&key).is_some())),
            (_, Err(e)) => Err(e),
            _ => Err(format!("internal error: bad mutating method `{m}`")),
        };
        Some(match res {
            Ok(v) => Ok(v),
            Err(msg) => self.panic(span, msg),
        })
    }
}

fn std_map<'a>(m: &str, mp: &Rc<BTreeMap<Key<'a>, Value<'a>>>, a0: &Value<'a>, key: &Key<'a>) -> Option<Value<'a>> {
    let other = || match a0 {
        Value::Map(o) => o.clone(),
        _ => Rc::new(BTreeMap::new()),
    };
    let keys = |it: Vec<&Key<'a>>| {
        let mut out = BTreeMap::new();
        for k in it {
            // Of two equal keys the first stays, which `collect` does not promise.
            out.entry(k.clone()).or_insert(Value::Unit);
        }
        Value::Map(Rc::new(out))
    };
    Some(match m {
        "set_contains" => Value::Bool(mp.contains_key(key)),
        "set_len" => Value::Int(mp.len() as i64),
        "set_is_empty" => Value::Bool(mp.is_empty()),
        "set_to_list" => mk(mp.keys().map(|k| k.0.clone()).collect()),
        "set_intersection" => {
            let o = other();
            keys(mp.keys().filter(|k| o.contains_key(k)).collect())
        }
        "set_difference" => {
            let o = other();
            keys(mp.keys().filter(|k| !o.contains_key(k)).collect())
        }
        _ => return None,
    })
}

/// The environment of the process. Text that is not Unicode becomes U+FFFD (`std::env::vars`
/// panics on it), and the `=C:` entries in which Windows keeps each drive's folder are left out.
fn real_env() -> Vec<(String, String)> {
    std::env::vars_os()
        .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
        .filter(|(k, _)| !k.starts_with('='))
        .collect()
}

const NOT_REGULAR: &str = "not a regular file";

fn not_regular() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Unsupported, NOT_REGULAR)
}

/// What `read_to_string` says of bytes that are not text.
fn not_utf8() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, "stream did not contain valid UTF-8")
}

/// Open a file to read or write all of it. A capability narrowed with `under` (`narrowed`) is used
/// with names from strangers: it opens only regular files (and directories, to fail on them as
/// before), and does not wait for the other end of a pipe to find that out.
fn open_data(o: &mut std::fs::OpenOptions, path: &std::path::Path, narrowed: bool) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    if narrowed {
        std::os::unix::fs::OpenOptionsExt::custom_flags(o, filecall::NONBLOCK_NOCTTY);
    }
    let file = match o.open(path) {
        Ok(f) => f,
        // What opening a socket, or a pipe nobody reads, says differs between systems.
        Err(_) if narrowed && std::fs::metadata(path).is_ok_and(|md| !md.is_file() && !md.is_dir()) => return Err(not_regular()),
        Err(e) => return Err(e),
    };
    if narrowed {
        let md = file.metadata()?;
        if !md.is_file() && !md.is_dir() {
            return Err(not_regular());
        }
    }
    Ok(file)
}

fn read_data(path: &std::path::Path, narrowed: bool) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    if !narrowed {
        return std::fs::read(path);
    }
    let mut file = open_data(std::fs::OpenOptions::new().read(true), path, true)?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok(data)
}

/// The real file `p` names under the directory `root` (`under`); `None` when that leaves it: an
/// absolute path, a `..`, or a link that points outside.
pub(super) fn confined(root: &str, p: &str) -> Option<PathBuf> {
    let comps: Vec<&str> = p.split('/').filter(|x| !matches!(*x, "" | ".")).collect();
    if p.starts_with('/') || comps.contains(&"..") || (cfg!(windows) && !comps.iter().all(|c| plain_windows_name(c))) {
        return None;
    }
    let full = if comps.is_empty() { PathBuf::from(root) } else { FsPath::new(root).join(comps.join("/")) };
    // The deepest existing ancestor, symlinks resolved, must stay under the root.
    let mut probe = full.clone();
    loop {
        if std::fs::symlink_metadata(&probe).is_ok() {
            match std::fs::canonicalize(&probe) {
                Ok(cp) if cp.starts_with(root) => break,
                _ => return None,
            }
        }
        if !probe.pop() {
            break;
        }
    }
    Some(full)
}

/// Whether Windows reads `name`, one `/`-separated part of a confined path, as the name of one
/// entry of its folder and nothing else. Refused: `\` (a separator), `:` (a drive or an alternate
/// data stream), a trailing dot or space (Windows drops them, so two spellings would name one
/// file) and the device names, with or without an extension.
fn plain_windows_name(name: &str) -> bool {
    if name.contains(['\\', ':']) || name.ends_with(['.', ' ']) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ').to_ascii_uppercase();
    let port = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    let numbered = port.is_some_and(|n| matches!(n.chars().collect::<Vec<_>>()[..], ['0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}']));
    !numbered && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
}

#[cfg(test)]
mod windows_name_tests {
    #[test]
    fn names_that_windows_reads_differently_are_refused() {
        for bad in [r"..\x", r"\\server\share", "C:", "C:x", "f:stream", "f::$DATA", "a.", "a ", ".. ", "...", "NUL", "nul.txt", "Aux .c", "com1", "LPT9.log", "COM\u{b9}", "conin$"] {
            assert!(!super::plain_windows_name(bad), "{bad}");
        }
        for good in ["a", ".hidden", "a.b", "nullable", "console", "com", "com10", "PROGRA~1", "\u{e9}"] {
            assert!(super::plain_windows_name(good), "{good}");
        }
    }
}
