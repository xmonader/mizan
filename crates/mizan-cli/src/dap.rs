//! `mizan dap`: a Debug Adapter Protocol server on stdin/stdout for the interpreter
//! (docs/tooling.md). Editors such as VS Code start it, send `launch` with the program, and drive
//! the debugger engine of `debug.rs`.
//!
//! The program runs on its own thread. While it runs, this thread answers `threads`, `pause`,
//! breakpoint changes and `disconnect`; when it stops, the requests that read its state
//! (`stackTrace`, `scopes`, `variables`, `evaluate`) and the stepping requests are passed to the
//! program's thread, which answers them from the stopped frames.
use crate::debug::{children, eval_path, locals, render, Breakpoints, Engine, Frontend, Resume, Stop};
use mizan_eval::value::Value;
use mizan_lsp::json::Json;
use mizan_syntax::SourceMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

/// The client connection: framed writes with sequence numbers.
#[derive(Clone)]
struct Conn {
    out: Arc<Mutex<std::io::Stdout>>,
    seq: Arc<AtomicI64>,
}

impl Conn {
    fn send(&self, mut msg: Json) {
        msg.set("seq", Json::Num(self.seq.fetch_add(1, Ordering::SeqCst) as f64));
        let body = msg.to_string();
        let mut o = self.out.lock().unwrap();
        let _ = write!(o, "Content-Length: {}\r\n\r\n{body}", body.len());
        let _ = o.flush();
    }
    fn respond(&self, req: &Json, body: Json) {
        self.send(Json::obj([
            ("type", Json::Str("response".into())),
            ("request_seq", req.get("seq").cloned().unwrap_or(Json::Num(0.0))),
            ("success", Json::Bool(true)),
            ("command", req.get("command").cloned().unwrap_or(Json::Null)),
            ("body", body),
        ]));
    }
    fn fail(&self, req: &Json, msg: &str) {
        self.send(Json::obj([
            ("type", Json::Str("response".into())),
            ("request_seq", req.get("seq").cloned().unwrap_or(Json::Num(0.0))),
            ("success", Json::Bool(false)),
            ("command", req.get("command").cloned().unwrap_or(Json::Null)),
            ("message", Json::Str(msg.into())),
        ]));
    }
    fn event(&self, name: &str, body: Json) {
        self.send(Json::obj([("type", Json::Str("event".into())), ("event", Json::Str(name.into())), ("body", body)]));
    }
    fn output(&self, category: &str, text: &str) {
        self.event("output", Json::obj([("category", Json::Str(category.into())), ("output", Json::Str(text.into()))]));
    }
}

/// The program's output, as `output` events (stdout is the protocol channel).
struct OutEvents {
    conn: Conn,
    buf: Vec<u8>,
}

impl Write for OutEvents {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(b);
        if let Some(k) = self.buf.iter().rposition(|&c| c == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=k).collect();
            self.conn.output("stdout", &String::from_utf8_lossy(&line));
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if !self.buf.is_empty() {
            let rest = std::mem::take(&mut self.buf);
            self.conn.output("stdout", &String::from_utf8_lossy(&rest));
        }
        Ok(())
    }
}

/// Read one framed message; `None` at end of input.
fn read_msg(r: &mut impl BufRead) -> Option<Json> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some(v) = l.strip_prefix("Content-Length:") {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let mut body = vec![0u8; len?];
    r.read_exact(&mut body).ok()?;
    Json::parse(&String::from_utf8_lossy(&body)).ok()
}

fn num(n: i64) -> Json {
    Json::Num(n as f64)
}

fn arr(v: Vec<Json>) -> Json {
    Json::Arr(v)
}

/// The front end that runs on the program's thread while it is stopped.
struct DapFront {
    conn: Conn,
    rx: Receiver<Json>,
    stopped: Arc<AtomicBool>,
}

impl<'a> Frontend<'a> for DapFront {
    fn stopped(&mut self, stop: &Stop<'_, 'a>) -> Resume {
        let reason = if stop.reason.starts_with("breakpoint") {
            "breakpoint"
        } else if stop.reason.starts_with("function") {
            "function breakpoint"
        } else if stop.reason == "pause" {
            "pause"
        } else if stop.reason == "entry" {
            "entry"
        } else {
            "step"
        };
        self.stopped.store(true, Ordering::SeqCst);
        // Tasks run one at a time and are shown as one thread; the description names the task.
        let description = if stop.task == 0 { stop.reason.clone() } else { format!("{} in task #{}", stop.reason, stop.task) };
        self.conn.event("stopped", Json::obj([("reason", Json::Str(reason.into())), ("description", Json::Str(description)), ("threadId", num(1)), ("allThreadsStopped", Json::Bool(true))]));
        // Composite values the client may expand: reference 1000 + k is `vals[k]`; frame `i`'s
        // locals are reference `i + 1` (frame 0 is the innermost).
        let mut vals: Vec<Value<'a>> = Vec::new();
        let n = stop.frames.len();
        let frame = |i: usize| stop.frames.get(n.wrapping_sub(1).wrapping_sub(i));
        let var = |name: &str, v: &Value<'a>, vals: &mut Vec<Value<'a>>| -> Json {
            let kids = !children(v).is_empty();
            let r = if kids {
                vals.push(v.clone());
                1000 + vals.len() as i64 - 1
            } else {
                0
            };
            Json::obj([("name", Json::Str(name.into())), ("value", Json::Str(render(v))), ("variablesReference", num(r))])
        };
        while let Ok(req) = self.rx.recv() {
            let cmd = req.get("command").and_then(Json::as_str).unwrap_or("").to_string();
            let args = req.get("arguments").cloned().unwrap_or(Json::Obj(Vec::new()));
            match cmd.as_str() {
                "stackTrace" => {
                    let mut fs = Vec::new();
                    for i in 0..n {
                        let f = frame(i).unwrap();
                        let at = f.line.unwrap_or(f.def);
                        let file = &stop.sm.file(at.file).name;
                        let path = std::path::Path::new(file).canonicalize().map(|p| p.display().to_string()).unwrap_or_else(|_| file.clone());
                        let name = std::path::Path::new(file).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        fs.push(Json::obj([
                            ("id", num(i as i64)),
                            ("name", Json::Str(f.name.clone())),
                            ("source", Json::obj([("name", Json::Str(name)), ("path", Json::Str(path))])),
                            ("line", num(at.line as i64)),
                            ("column", num(at.col as i64)),
                        ]));
                    }
                    self.conn.respond(&req, Json::obj([("stackFrames", arr(fs)), ("totalFrames", num(n as i64))]));
                }
                "scopes" => {
                    let id = args.get("frameId").and_then(Json::as_i64).unwrap_or(0);
                    self.conn.respond(&req, Json::obj([("scopes", arr(vec![Json::obj([("name", Json::Str("Locals".into())), ("presentationHint", Json::Str("locals".into())), ("variablesReference", num(id + 1)), ("expensive", Json::Bool(false))])]))]));
                }
                "variables" => {
                    let r = args.get("variablesReference").and_then(Json::as_i64).unwrap_or(0);
                    let mut out = Vec::new();
                    if (1..1000).contains(&r) {
                        if let Some(f) = frame(r as usize - 1) {
                            for (k, v) in locals(&f.env) {
                                out.push(var(k, v, &mut vals));
                            }
                        }
                    } else if r >= 1000 {
                        if let Some(v) = vals.get((r - 1000) as usize).cloned() {
                            for (k, c) in children(&v) {
                                out.push(var(&k, &c, &mut vals));
                            }
                        }
                    }
                    self.conn.respond(&req, Json::obj([("variables", arr(out))]));
                }
                "evaluate" => {
                    let id = args.get("frameId").and_then(Json::as_i64).unwrap_or(0) as usize;
                    let e = args.get("expression").and_then(Json::as_str).unwrap_or("");
                    match frame(id).map(|f| eval_path(&f.env, e)) {
                        Some(Ok(v)) => {
                            let j = var(e, &v, &mut vals);
                            let r = j.get("variablesReference").cloned().unwrap_or(num(0));
                            self.conn.respond(&req, Json::obj([("result", Json::Str(render(&v))), ("variablesReference", r)]));
                        }
                        Some(Err(m)) => self.conn.fail(&req, &m),
                        None => self.conn.fail(&req, "no frame"),
                    }
                }
                "continue" | "next" | "stepIn" | "stepOut" => {
                    self.stopped.store(false, Ordering::SeqCst);
                    let body = if cmd == "continue" { Json::obj([("allThreadsContinued", Json::Bool(true))]) } else { Json::Obj(Vec::new()) };
                    self.conn.respond(&req, body);
                    return match cmd.as_str() {
                        "continue" => Resume::Continue,
                        "next" => Resume::StepOver,
                        "stepIn" => Resume::StepIn,
                        _ => Resume::StepOut,
                    };
                }
                _ => self.conn.fail(&req, &format!("`{cmd}` is not supported while stopped")),
            }
        }
        Resume::Continue
    }
}

fn set_breakpoints(bps: &Mutex<Breakpoints>, conn: &Conn, req: &Json) {
    let args = req.get("arguments").cloned().unwrap_or(Json::Obj(Vec::new()));
    let path = args.at(&["source", "path"]).and_then(Json::as_str).unwrap_or("").to_string();
    let lines: Vec<i64> = args.get("breakpoints").and_then(Json::as_arr).map(|a| a.iter().filter_map(|b| b.get("line").and_then(Json::as_i64)).collect()).unwrap_or_default();
    let mut b = bps.lock().unwrap();
    b.lines.retain(|(f, _)| *f != path);
    let mut out = Vec::new();
    for l in lines {
        b.lines.push((path.clone(), l as u32));
        out.push(Json::obj([("verified", Json::Bool(true)), ("line", num(l))]));
    }
    conn.respond(req, Json::obj([("breakpoints", arr(out))]));
}

fn set_fn_breakpoints(bps: &Mutex<Breakpoints>, conn: &Conn, req: &Json) {
    let names: Vec<String> = req.at(&["arguments", "breakpoints"]).and_then(Json::as_arr).map(|a| a.iter().filter_map(|b| b.get("name").and_then(Json::as_str).map(str::to_string)).collect()).unwrap_or_default();
    let mut b = bps.lock().unwrap();
    b.functions = names.clone();
    conn.respond(req, Json::obj([("breakpoints", arr(names.iter().map(|_| Json::obj([("verified", Json::Bool(true))])).collect()))]));
}

pub fn main() -> u8 {
    let conn = Conn { out: Arc::new(Mutex::new(std::io::stdout())), seq: Arc::new(AtomicI64::new(1)) };
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let bps = Arc::new(Mutex::new(Breakpoints::default()));
    let mut launch: Option<Json> = None;
    // Until `configurationDone`: capabilities, the launch request and breakpoints.
    loop {
        let Some(req) = read_msg(&mut input) else { return 0 };
        let cmd = req.get("command").and_then(Json::as_str).unwrap_or("").to_string();
        match cmd.as_str() {
            "initialize" => {
                conn.respond(
                    &req,
                    Json::obj([
                        ("supportsConfigurationDoneRequest", Json::Bool(true)),
                        ("supportsFunctionBreakpoints", Json::Bool(true)),
                        ("supportsEvaluateForHovers", Json::Bool(true)),
                        ("supportsTerminateRequest", Json::Bool(true)),
                    ]),
                );
                conn.event("initialized", Json::Obj(Vec::new()));
            }
            "launch" => {
                launch = Some(req.clone());
                conn.respond(&req, Json::Obj(Vec::new()));
            }
            "setBreakpoints" => set_breakpoints(&bps, &conn, &req),
            "setFunctionBreakpoints" => set_fn_breakpoints(&bps, &conn, &req),
            "setExceptionBreakpoints" => conn.respond(&req, Json::obj([("breakpoints", arr(Vec::new()))])),
            "threads" => conn.respond(&req, Json::obj([("threads", arr(vec![Json::obj([("id", num(1)), ("name", Json::Str("main".into()))])]))])),
            "configurationDone" => {
                conn.respond(&req, Json::Obj(Vec::new()));
                break;
            }
            "disconnect" | "terminate" => {
                conn.respond(&req, Json::Obj(Vec::new()));
                return 0;
            }
            _ => conn.fail(&req, &format!("`{cmd}` is not supported before configurationDone")),
        }
    }
    let Some(launch) = launch else {
        conn.output("stderr", "no launch request before configurationDone\n");
        conn.event("terminated", Json::Obj(Vec::new()));
        return 1;
    };
    let la = launch.get("arguments").cloned().unwrap_or(Json::Obj(Vec::new()));
    let program = la.get("program").and_then(Json::as_str).unwrap_or("").to_string();
    let prog_args: Vec<String> = la.get("args").and_then(Json::as_arr).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let stop_on_entry = la.get("stopOnEntry").and_then(Json::as_bool).unwrap_or(false);
    if let Some(cwd) = la.get("cwd").and_then(Json::as_str) {
        let _ = std::env::set_current_dir(cwd);
    }
    let mut sm = SourceMap::default();
    let is_project = std::path::Path::new(&program).is_dir();
    let (mods, info, diags) = if is_project {
        let (p, o, d) = mizan_check::project::analyze(&mut sm, std::path::Path::new(&program));
        (p.modules, o, d)
    } else {
        match std::fs::read_to_string(&program) {
            Ok(src) => mizan_check::analyze(&mut sm, &program, &src),
            Err(e) => {
                conn.output("stderr", &format!("error: cannot read {program}: {e}\n"));
                conn.event("terminated", Json::Obj(Vec::new()));
                return 1;
            }
        }
    };
    if !diags.is_empty() {
        for d in &diags {
            conn.output("stderr", &d.render(&sm));
        }
        conn.event("exited", Json::obj([("exitCode", num(1))]));
        conn.event("terminated", Json::Obj(Vec::new()));
        // Answer until the client disconnects.
        while let Some(req) = read_msg(&mut input) {
            conn.respond(&req, Json::Obj(Vec::new()));
            if req.get("command").and_then(Json::as_str) == Some("disconnect") {
                break;
            }
        }
        return 1;
    }
    let mods = mizan_check::erase_ghost(&mods);
    let (tx, rx) = channel::<Json>();
    let stopped = Arc::new(AtomicBool::new(false));
    let pause = Arc::new(AtomicBool::new(false));
    std::thread::scope(|s| {
        let (conn2, stopped2, pause2, bps2) = (conn.clone(), stopped.clone(), pause.clone(), bps.clone());
        let (mods, info, sm) = (&mods, &info, &sm);
        std::thread::Builder::new()
            .stack_size(1 << 30)
            .spawn_scoped(s, move || {
                let front = DapFront { conn: conn2.clone(), rx, stopped: stopped2 };
                let mut engine = Engine::new(sm, front, stop_on_entry);
                engine.bps = bps2;
                engine.pause = pause2;
                let engine = std::rc::Rc::new(std::cell::RefCell::new(engine));
                let mut it = mizan_eval::Interp::new(mods, info, sm, Box::new(OutEvents { conn: conn2.clone(), buf: Vec::new() }), prog_args);
                it.set_hook(engine.clone());
                let r = it.run_main();
                drop(it);
                let code = match r {
                    Ok(None) => 0,
                    Ok(Some(e)) => {
                        conn2.output("stderr", &format!("error: main returned Err({e})\n"));
                        1
                    }
                    Err(p) => {
                        conn2.output("stderr", &p.render(sm));
                        1
                    }
                };
                conn2.event("exited", Json::obj([("exitCode", num(code))]));
                conn2.event("terminated", Json::Obj(Vec::new()));
            })
            .expect("spawn the program thread");
        while let Some(req) = read_msg(&mut input) {
            let cmd = req.get("command").and_then(Json::as_str).unwrap_or("").to_string();
            match cmd.as_str() {
                "threads" => conn.respond(&req, Json::obj([("threads", arr(vec![Json::obj([("id", num(1)), ("name", Json::Str("main".into()))])]))])),
                "setBreakpoints" => set_breakpoints(&bps, &conn, &req),
                "setFunctionBreakpoints" => set_fn_breakpoints(&bps, &conn, &req),
                "setExceptionBreakpoints" => conn.respond(&req, Json::obj([("breakpoints", arr(Vec::new()))])),
                "pause" => {
                    pause.store(true, Ordering::SeqCst);
                    conn.respond(&req, Json::Obj(Vec::new()));
                }
                "disconnect" | "terminate" => {
                    conn.respond(&req, Json::Obj(Vec::new()));
                    if cmd == "terminate" {
                        conn.event("terminated", Json::Obj(Vec::new()));
                    }
                    std::process::exit(0);
                }
                "stackTrace" | "scopes" | "variables" | "evaluate" | "continue" | "next" | "stepIn" | "stepOut" if stopped.load(Ordering::SeqCst) => {
                    if tx.send(req.clone()).is_err() {
                        conn.fail(&req, "the program has ended");
                    }
                }
                _ => conn.fail(&req, &format!("`{cmd}` is not available while the program runs")),
            }
        }
        // The client went away: end the program too.
        std::process::exit(0);
    })
}
