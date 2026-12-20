//! `mizan repl`: an interactive session over the reference interpreter.
//!
//! The session is one growing program: accepted items (fn, record, enum, ...) sit before a
//! generated `main`, accepted statements sit inside it. Every input is checked as part of that
//! whole program; when it checks, the program is re-run and the output of earlier inputs is cut
//! off by length (the interpreter is deterministic). An input that does not check, or that panics,
//! is discarded, so the session always holds a program that checks and runs.
use mizan_eval::{Interp, SharedBuf};
use mizan_syntax::SourceMap;
use std::io::{BufRead, IsTerminal, Write};

const HELP: &str = "Enter items (fn, record, enum, type, trait, impl, import), statements (let, var, ...)
or expressions; an expression prints `= value : Type`. Input continues while brackets are open.
  :type <expr>   show the type of an expression without running it
  :reset         forget every item and statement
  :help          show this help
  :quit          leave (end of input works too)";

const ITEM_KW: &[&str] = &["fn", "record", "enum", "type", "trait", "impl", "import", "pub", "actor", "const", "law", "test"];
const STMT_KW: &[&str] = &["let", "var", "for", "while", "loop", "return", "break", "continue"];
const PROBE: &str = "MzReplProbe";
const SENTINEL: &str = "@@mizan-repl-value@@";

#[derive(Default)]
struct Session {
    imports: Vec<String>,
    items: Vec<String>,
    stmts: Vec<String>,
    /// Bytes of output the accepted statements print; a re-run shows only what follows.
    shown: usize,
}

fn first_word(s: &str) -> &str {
    s.trim_start().split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("")
}

fn is_item(s: &str) -> bool {
    s.trim_start().starts_with('@') || ITEM_KW.contains(&first_word(s))
}

/// Open-bracket depth outside strings and `//` comments.
fn depth(s: &str) -> i64 {
    let (mut d, mut in_str, mut esc) = (0i64, false, false);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if in_str {
            match c {
                _ if esc => esc = false,
                '\\' => esc = true,
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '/' if it.peek() == Some(&'/') => {
                for c in it.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '(' | '[' | '{' => d += 1,
            ')' | ']' | '}' => d -= 1,
            _ => {}
        }
    }
    d
}

/// An item whose parse fails only at its very end (`fn f(x: Int) -> Int` before its contract
/// and body) needs more lines.
fn incomplete_item(src: &str) -> bool {
    let mut n = 0;
    let (_, diags) = mizan_syntax::parse_file(0, src, &mut n);
    let end = src.trim_end().len();
    diags.iter().any(|d| d.span.start as usize >= end)
}

/// Check `src`; when it checks and `run` is set, run `main`. `Err` holds rendered diagnostics;
/// `Ok` holds the output and the failure (panic or `Err` from `main`), if any.
fn check_and_run(src: &str, run: bool) -> Result<(String, Option<String>), String> {
    let mut sm = SourceMap::default();
    let (mods, info, diags) = mizan_check::analyze(&mut sm, "<repl>", src);
    if !diags.is_empty() {
        return Err(diags.iter().map(|d| d.render(&sm)).collect());
    }
    if !run {
        return Ok((String::new(), None));
    }
    let mods = mizan_check::erase_ghost(&mods);
    let buf = SharedBuf::default();
    let mut it = Interp::new(&mods, &info, &sm, Box::new(buf.clone()), Vec::new());
    let fail = match it.run_main() {
        Ok(None) => None,
        Ok(Some(e)) => Some(format!("error: statement returned Err({e})\n")),
        Err(p) => Some(p.render(&sm)),
    };
    drop(it);
    Ok((buf.text(), fail))
}

fn bind(expr: &str) -> String {
    format!("  let _mz_v = (\n{expr}\n)")
}

impl Session {
    fn program(&self, item: Option<&str>, extra: &[String]) -> String {
        let mut s = String::new();
        let (imports, items): (Vec<&str>, Vec<&str>) = match item {
            Some(i) if first_word(i) == "import" => (vec![i], vec![]),
            Some(i) => (vec![], vec![i]),
            None => (vec![], vec![]),
        };
        let lines = self.imports.iter().map(String::as_str).chain(imports).chain(self.items.iter().map(String::as_str)).chain(items);
        for l in lines {
            s.push_str(l);
            s.push('\n');
        }
        s.push_str("fn main(sys: System) -> Result[Unit, IoError] {\n");
        for l in self.stmts.iter().chain(extra) {
            s.push_str(l);
            s.push('\n');
        }
        s.push_str("  Ok(())\n}\n");
        s
    }

    /// The type of `expr` in the current session, read from the mismatch against a probe type.
    fn type_of(&self, expr: &str) -> Result<String, String> {
        let probe = format!("record {PROBE} {{ mz_repl_probe: Int }}");
        let src = self.program(Some(&probe), &[bind(expr), format!("  let _mz_p: {PROBE} = _mz_v")]);
        let mut sm = SourceMap::default();
        let (_, _, diags) = mizan_check::analyze(&mut sm, "<repl>", &src);
        let needle = format!("expected `{PROBE}`, found `");
        let (mut ty, mut other) = (None, String::new());
        for d in &diags {
            match d.message.split_once(needle.as_str()) {
                Some((_, rest)) => ty = Some(rest.strip_suffix('`').unwrap_or(rest).to_string()),
                None => other.push_str(&d.render(&sm)),
            }
        }
        if !other.is_empty() {
            return Err(other);
        }
        ty.ok_or_else(|| "error: cannot determine the type of this expression\n".to_string())
    }

    /// Run the session with `extra` statements; on success keep `keep` and return the new output.
    fn statement(&mut self, extra: Vec<String>, keep: String) -> (String, Option<String>) {
        match check_and_run(&self.program(None, &extra), true) {
            Err(d) => (d, None),
            Ok((out, fail)) => {
                let fresh = out.get(self.shown..).unwrap_or("").to_string();
                match fail {
                    None => {
                        self.shown = out.len();
                        self.stmts.push(keep);
                        (fresh, None)
                    }
                    Some(f) => (format!("{fresh}{f}"), None),
                }
            }
        }
    }

    fn submit(&mut self, input: &str) -> String {
        if input.trim().is_empty() {
            return String::new();
        }
        if is_item(input) {
            return match check_and_run(&self.program(Some(input), &[]), false) {
                Err(d) => d,
                Ok(_) => {
                    if first_word(input) == "import" {
                        self.imports.push(input.to_string());
                    } else {
                        self.items.push(input.to_string());
                    }
                    String::new()
                }
            };
        }
        let as_stmt = |s: &mut Session| -> String {
            let (text, rest) = s.statement(vec![input.to_string()], input.to_string());
            finish(s, text, rest)
        };
        if STMT_KW.contains(&first_word(input)) {
            return as_stmt(self);
        }
        let ty = match self.type_of(input) {
            Ok(t) => t,
            Err(_) => return as_stmt(self),
        };
        let keep = format!("  let _ = (\n{input}\n)");
        if ty == "Unit" {
            let (text, rest) = self.statement(vec![keep.clone()], keep);
            return finish(self, text, rest);
        }
        let show = vec![bind(input), format!("  let _ = sys.out.print_line(\"{SENTINEL}${{_mz_v}}\")")];
        let src = self.program(None, &show);
        match check_and_run(&src, true) {
            // The value has no text form: run it for its effects and show the type only.
            Err(_) => {
                let (text, rest) = self.statement(vec![keep.clone()], keep);
                let mut t = finish(self, text, rest);
                t.push_str(&format!("= <value> : {ty}\n"));
                t
            }
            Ok((out, Some(fail))) => format!("{}{fail}", out.get(self.shown..).unwrap_or("")),
            Ok((out, None)) => {
                let at = out.rfind(SENTINEL).unwrap_or(out.len());
                let fresh = out.get(self.shown..at).unwrap_or("").to_string();
                let v = out[at..].trim_start_matches(SENTINEL).strip_suffix('\n').unwrap_or("");
                let v = if ty == "String" { format!("\"{v}\"") } else { v.to_string() };
                self.shown = at;
                self.stmts.push(keep);
                format!("{fresh}= {v} : {ty}\n")
            }
        }
    }
}

/// Join a statement's text with any trailing failure text.
fn finish(_s: &mut Session, text: String, rest: Option<String>) -> String {
    text + rest.as_deref().unwrap_or("")
}

pub fn run() -> u8 {
    let interactive = std::io::stdin().is_terminal();
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let mut out = std::io::stdout();
    let mut s = Session::default();
    if interactive {
        let _ = writeln!(out, "Mizan REPL; :help for commands");
    }
    let mut buf = String::new();
    loop {
        if interactive {
            let _ = write!(out, "{}", if buf.is_empty() { "mz> " } else { "..> " });
            let _ = out.flush();
        }
        let line = match lines.next() {
            Some(Ok(l)) => l,
            _ => {
                if !buf.trim().is_empty() {
                    let _ = write!(out, "{}", s.submit(&buf));
                }
                break;
            }
        };
        if buf.is_empty() && line.trim_start().starts_with(':') {
            let cmd = line.trim();
            let (name, arg) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
            let text = match name {
                ":quit" | ":q" => break,
                ":reset" => {
                    s = Session::default();
                    "session reset\n".to_string()
                }
                ":help" => format!("{HELP}\n"),
                ":type" | ":t" if !arg.trim().is_empty() => match s.type_of(arg.trim()) {
                    Ok(t) => format!("{} : {t}\n", arg.trim()),
                    Err(d) => d,
                },
                _ => format!("unknown command `{cmd}`; :help lists the commands\n"),
            };
            let _ = write!(out, "{text}");
            continue;
        }
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(&line);
        let open = depth(&buf) > 0;
        let more_item = is_item(&buf) && !line.trim().is_empty() && incomplete_item(&buf);
        if open || more_item {
            continue;
        }
        let mut text = s.submit(&buf);
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        let _ = write!(out, "{text}");
        let _ = out.flush();
        buf.clear();
    }
    0
}
