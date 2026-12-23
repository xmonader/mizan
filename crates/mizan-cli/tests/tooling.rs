//! The developer tools around the interpreter: `mizan debug` (a scripted session), `mizan dap`
//! (scripted Debug Adapter Protocol sessions), `mizan run --profile`, `mizan test --coverage`
//! reports, `--junit`, snapshots, `mizan bench` and `mizan doc`.
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn mizan() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mizan"))
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mizan-tooling-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn target() -> PathBuf {
    root().join("tests/conformance/306_debug_target.mz").canonicalize().unwrap()
}

#[test]
fn terminal_debugger_script() {
    let mut c = mizan().arg("debug").arg(target()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(b"break add\ncontinue\nbacktrace\nlocals\nprint st.count\nwatch st.longest\nnext\nfinish\ndelete\nbreak 18\ncontinue\nprint st\ncontinue\n").unwrap();
    let o = c.wait_with_output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    for want in [
        "stopped at", "306_debug_target.mz:14 in main (entry)",
        "breakpoint 1 at function add",
        "306_debug_target.mz:9 in add (function breakpoint `add`)",
        "*#0 add at ",
        " #1 main at ",
        "st = Stats(count: 0, longest: \"\")",
        "w = \"alpha\"",
        "watch 1: st.longest = \"\"",
        "306_debug_target.mz:10 in add (step)",
        "deleted all breakpoints",
        "breakpoint 1 at ",
        "306_debug_target.mz:18 in main (breakpoint)",
        "Stats(count: 3, longest: \"gammas\")",
        "3 words, longest \"gammas\"",
        "program exited with code 0",
    ] {
        assert!(out.contains(want), "missing {want:?} in\n{out}");
    }
    assert!(o.status.success());
}

/// A DAP client: framed messages, read on a thread so a test can time out.
struct Dap {
    child: std::process::Child,
    rx: mpsc::Receiver<String>,
    seq: i64,
}

impl Dap {
    fn start() -> Dap {
        let mut child = mizan().arg("dap").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut r = BufReader::new(out);
            loop {
                let mut len = 0;
                loop {
                    let mut l = String::new();
                    if r.read_line(&mut l).unwrap_or(0) == 0 {
                        return;
                    }
                    let l = l.trim_end();
                    if l.is_empty() {
                        break;
                    }
                    if let Some(v) = l.strip_prefix("Content-Length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut b = vec![0; len];
                if r.read_exact(&mut b).is_err() || tx.send(String::from_utf8(b).unwrap()).is_err() {
                    return;
                }
            }
        });
        Dap { child, rx, seq: 0 }
    }
    fn send(&mut self, cmd: &str, args: &str) {
        self.seq += 1;
        let body = format!("{{\"seq\":{},\"type\":\"request\",\"command\":\"{cmd}\",\"arguments\":{args}}}", self.seq);
        let stdin = self.child.stdin.as_mut().unwrap();
        write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        stdin.flush().unwrap();
    }
    /// Messages up to and including the first that contains `want`.
    fn until(&mut self, want: &str) -> String {
        let mut seen = String::new();
        loop {
            match self.rx.recv_timeout(Duration::from_secs(20)) {
                Ok(m) => {
                    seen += &m;
                    seen.push('\n');
                    if m.contains(want) {
                        return seen;
                    }
                }
                Err(_) => panic!("no message containing {want:?}; got:\n{seen}"),
            }
        }
    }
}

fn path_json(p: &Path) -> String {
    format!("\"{}\"", p.display().to_string().replace('\\', "\\\\"))
}

#[test]
fn dap_breakpoint_variables_and_steps() {
    let prog = target();
    let p = path_json(&prog);
    let mut d = Dap::start();
    d.send("initialize", "{\"adapterID\":\"mizan\"}");
    let m = d.until("\"event\":\"initialized\"");
    assert!(m.contains("\"supportsConfigurationDoneRequest\":true"), "{m}");
    d.send("launch", &format!("{{\"program\":{p}}}"));
    d.until("\"command\":\"launch\"");
    d.send("setBreakpoints", &format!("{{\"source\":{{\"path\":{p}}},\"breakpoints\":[{{\"line\":10}}]}}"));
    let m = d.until("\"command\":\"setBreakpoints\"");
    assert!(m.contains("\"verified\":true"), "{m}");
    d.send("configurationDone", "{}");
    let m = d.until("\"event\":\"stopped\"");
    assert!(m.contains("\"reason\":\"breakpoint\""), "{m}");
    d.send("stackTrace", "{\"threadId\":1}");
    let m = d.until("\"command\":\"stackTrace\"");
    assert!(m.contains("\"name\":\"add\"") && m.contains("\"line\":10") && m.contains("\"name\":\"main\""), "{m}");
    d.send("scopes", "{\"frameId\":0}");
    d.until("\"command\":\"scopes\"");
    d.send("variables", "{\"variablesReference\":1}");
    let m = d.until("\"command\":\"variables\"");
    assert!(m.contains("\"name\":\"st\"") && m.contains("\"name\":\"longer\"") && m.contains("\"value\":\"true\""), "{m}");
    // `st` is a record: it has children.
    assert!(m.contains("\"variablesReference\":1000"), "{m}");
    d.send("variables", "{\"variablesReference\":1000}");
    let m = d.until("\"command\":\"variables\"");
    assert!(m.contains("\"name\":\"count\"") && m.contains("\"name\":\"longest\""), "{m}");
    d.send("evaluate", "{\"expression\":\"w.len()\",\"frameId\":0}");
    let m = d.until("\"command\":\"evaluate\"");
    assert!(m.contains("\"result\":\"5\""), "{m}");
    d.send("stepOut", "{\"threadId\":1}");
    let m = d.until("\"event\":\"stopped\"");
    assert!(m.contains("\"reason\":\"breakpoint\"") || m.contains("\"reason\":\"step\""), "{m}");
    d.send("setBreakpoints", &format!("{{\"source\":{{\"path\":{p}}},\"breakpoints\":[]}}"));
    d.until("\"command\":\"setBreakpoints\"");
    d.send("continue", "{\"threadId\":1}");
    let m = d.until("\"event\":\"terminated\"");
    assert!(m.contains("3 words, longest \\\"gammas\\\""), "{m}");
    assert!(m.contains("\"exitCode\":0"), "{m}");
    d.send("disconnect", "{}");
    let _ = d.child.wait();
}

#[test]
fn dap_stop_on_entry_and_function_breakpoint() {
    let p = path_json(&target());
    let mut d = Dap::start();
    d.send("initialize", "{}");
    d.until("initialized");
    d.send("launch", &format!("{{\"program\":{p},\"stopOnEntry\":true}}"));
    d.until("\"command\":\"launch\"");
    d.send("setFunctionBreakpoints", "{\"breakpoints\":[{\"name\":\"add\"}]}");
    d.until("\"command\":\"setFunctionBreakpoints\"");
    d.send("configurationDone", "{}");
    let m = d.until("\"event\":\"stopped\"");
    assert!(m.contains("\"reason\":\"entry\""), "{m}");
    d.send("next", "{\"threadId\":1}");
    let m = d.until("\"event\":\"stopped\"");
    assert!(m.contains("\"reason\":\"step\""), "{m}");
    d.send("continue", "{\"threadId\":1}");
    let m = d.until("\"event\":\"stopped\"");
    assert!(m.contains("\"reason\":\"function breakpoint\""), "{m}");
    d.send("stackTrace", "{\"threadId\":1}");
    let m = d.until("\"command\":\"stackTrace\"");
    assert!(m.contains("\"line\":9"), "{m}");
    d.send("evaluate", "{\"expression\":\"nope\",\"frameId\":0}");
    let m = d.until("\"command\":\"evaluate\"");
    assert!(m.contains("\"success\":false") && m.contains("no variable"), "{m}");
    d.send("disconnect", "{}");
    let _ = d.child.wait();
}

#[test]
fn dap_reports_compile_errors() {
    let dir = tmp("dapbad");
    let f = dir.join("bad.mz");
    std::fs::write(&f, "fn main(sys: System) -> Result[Unit, IoError] {\n  sys.out.print_line(nope)\n}\n").unwrap();
    let mut d = Dap::start();
    d.send("initialize", "{}");
    d.until("initialized");
    d.send("launch", &format!("{{\"program\":{}}}", path_json(&f)));
    d.until("\"command\":\"launch\"");
    d.send("configurationDone", "{}");
    let m = d.until("\"event\":\"terminated\"");
    assert!(m.contains("M0101") && m.contains("\"exitCode\":1"), "{m}");
    d.send("disconnect", "{}");
    let _ = d.child.wait();
}

#[test]
fn profile_table_and_folded_stacks() {
    let dir = tmp("profile");
    let folded = dir.join("p.folded");
    let o = mizan().arg("run").arg(target()).arg("--profile-out").arg(&folded).output().unwrap();
    assert!(o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(String::from_utf8_lossy(&o.stdout), "3 words, longest \"gammas\"\n");
    assert!(err.contains("self ms") && err.contains("calls  function"), "{err}");
    let add = err.lines().find(|l| l.contains(" add  (")).unwrap_or_else(|| panic!("{err}"));
    assert!(add.split_whitespace().nth(3) == Some("3"), "add should have 3 calls: {add}");
    let f = std::fs::read_to_string(&folded).unwrap();
    assert!(f.lines().any(|l| l.starts_with("main;add ")), "{f}");
    assert!(f.lines().all(|l| l.rsplit_once(' ').is_some_and(|(_, n)| n.parse::<u64>().is_ok())), "{f}");
}

#[test]
fn native_profile() {
    if cfg!(windows) || Command::new("cc").arg("--version").output().is_err() {
        eprintln!("note: skipping the native profiler test: no C compiler");
        return;
    }
    let dir = tmp("nprof");
    let exe = dir.join("prog");
    let o = mizan().arg("build").arg(target()).arg("--profile").arg("-o").arg(&exe).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let folded = dir.join("n.folded");
    let o = Command::new(&exe).env("MIZAN_PROFILE_OUT", &folded).output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "3 words, longest \"gammas\"\n");
    let err = String::from_utf8_lossy(&o.stderr);
    let add = err.lines().find(|l| l.ends_with("  add")).unwrap_or_else(|| panic!("{err}"));
    assert_eq!(add.split_whitespace().nth(3), Some("3"), "{err}");
    let f = std::fs::read_to_string(&folded).unwrap();
    assert!(f.lines().any(|l| l.starts_with("main;add ")), "{f}");
    let o = mizan().arg("build").arg(target()).arg("--profile").arg("--backend").arg("llvm").output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("C backend"));
}

#[test]
fn coverage_reports_junit_snapshots_bench() {
    let dir = tmp("cov");
    let src = "fn sign(n: Int) -> Int {\n  if n > 0 {\n    let one = 1\n    one\n  } else {\n    let other = -1\n    other\n  }\n}\n\ntest \"pos\" {\n  assert sign(3) == 1\n}\n\nsnapshot \"list\" {\n  [sign(1), sign(2)]\n}\n\nbench \"sign\" {\n  let _ = sign(4)\n}\n";
    std::fs::write(dir.join("s.mz"), src).unwrap();
    let run = |args: &[&str]| {
        let o = mizan().args(args).current_dir(&dir).output().unwrap();
        (o.status.code().unwrap(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let (code, out, _) = run(&["test", "s.mz"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("no snapshot snapshots/s/list.snap yet"), "{out}");
    let (code, out, _) = run(&["test", "s.mz", "--update-snapshots"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(std::fs::read_to_string(dir.join("snapshots/s/list.snap")).unwrap(), "[1, 1]");
    let (code, out, err) = run(&["test", "s.mz", "--coverage", "--lcov", "c.lcov", "--coverage-dir", "cov", "--junit", "j.xml"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(err.contains("s.mz") && err.contains("3/5 60.0%") && err.contains("1/2 50.0%"), "{err}");
    let lcov = std::fs::read_to_string(dir.join("c.lcov")).unwrap();
    assert!(lcov.contains("SF:s.mz") && lcov.contains("DA:6,0") && lcov.contains("DA:3,") && lcov.contains("BRDA:2,0,1,0") && lcov.contains("LF:5") && lcov.contains("LH:3"), "{lcov}");
    let html = std::fs::read_to_string(dir.join("cov/s_mz.html")).unwrap();
    assert!(html.contains("class=\"l miss\"") && html.contains("class=\"l hit\""), "{html}");
    assert!(std::fs::read_to_string(dir.join("cov/index.html")).unwrap().contains("60.0%"));
    let junit = std::fs::read_to_string(dir.join("j.xml")).unwrap();
    assert!(junit.contains("<testsuite name=\"s.mz\" tests=\"2\" failures=\"0\"") && junit.contains("name=\"pos\"") && junit.contains("name=\"list\""), "{junit}");
    let (code, out, _) = run(&["bench", "s.mz", "--time", "50"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("bench sign ... ") && out.contains("/iter"), "{out}");
    // A failing case in JUnit.
    std::fs::write(dir.join("snapshots/s/list.snap"), "[9]").unwrap();
    let (code, out, _) = run(&["test", "s.mz", "--junit", "j2.xml"]);
    assert_eq!(code, 1);
    assert!(out.contains("- [9]") && out.contains("+ [1, 1]"), "{out}");
    let junit = std::fs::read_to_string(dir.join("j2.xml")).unwrap();
    assert!(junit.contains("failures=\"1\"") && junit.contains("<failure message="), "{junit}");
}

#[test]
fn doc_html_markdown_and_std() {
    let dir = tmp("doc");
    let file = root().join("tests/conformance/304_doc_tests.mz");
    let o = mizan().arg("doc").arg(&file).arg("-o").arg(dir.join("html")).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let page = std::fs::read_to_string(dir.join("html/main.html")).unwrap();
    assert!(page.contains("id=\"fn.clamp\"") && page.contains("requires") && page.contains("Clamp <code>x</code> into"), "{page}");
    assert!(dir.join("html/index.html").is_file() && dir.join("html/style.css").is_file());
    let o = mizan().arg("doc").arg(&file).arg("--format").arg("markdown").output().unwrap();
    let md = String::from_utf8_lossy(&o.stdout);
    assert!(md.contains("### `clamp`") && md.contains("- `requires lo <= hi`"), "{md}");
    let o = mizan().arg("doc").arg("--std").arg("-o").arg(dir.join("std")).output().unwrap();
    assert!(o.status.success());
    let json = std::fs::read_to_string(dir.join("std/std.json.html")).unwrap();
    assert!(json.contains("Module <code>std.json</code>"), "{json}");
}

#[test]
fn site_pages_are_generated_from_the_sources() {
    let o = mizan().arg("doc").arg("--site").arg(root().join("site")).arg("--check").output().unwrap();
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

#[test]
fn docs_examples_run() {
    // Relative paths, as in CI: panic messages in the expected output name `docs/...`.
    let o = mizan().current_dir(root()).arg("test").arg("--doc").arg("docs/reference").arg("docs/guide").arg("docs/tooling.md").output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{out}{}", String::from_utf8_lossy(&o.stderr));
    let n: usize = out.lines().last().and_then(|l| l.split_whitespace().next()).and_then(|n| n.parse().ok()).unwrap_or(0);
    assert!(n >= 100, "only {n} examples passed:\n{out}");
}
