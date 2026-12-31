//! `mizan debug`: build a program for debugging and start gdb or lldb on it, with the printer of
//! Mizan values loaded (docs/debugging.md).
use crate::cli::Parsed;
use std::path::{Path, PathBuf};
use std::process::Command;

// The printers travel in the binary, so that nobody has to find them.
const GDB_PRINTER: &str = include_str!("../../../tools/mizan_gdb.py");
const LLDB_PRINTER: &str = include_str!("../../../tools/mizan_lldb.py");

const NONE: &str = "error: no debugger found: install gdb (`apt install gdb`, `dnf install gdb`) or lldb (`apt install lldb`, `xcode-select --install` on macOS)";

#[derive(Clone, Copy, PartialEq)]
enum Debugger {
    Gdb,
    Lldb,
}

impl Debugger {
    fn name(self) -> &'static str {
        match self {
            Debugger::Gdb => "gdb",
            Debugger::Lldb => "lldb",
        }
    }

    fn installed(self) -> bool {
        Command::new(self.name()).arg("--version").output().is_ok_and(|o| o.status.success())
    }

    /// The one asked for, else the system's own: lldb on macOS, gdb elsewhere, else the other.
    fn find(asked: Option<&str>) -> Result<Debugger, String> {
        let order = match asked {
            Some("gdb") => vec![Debugger::Gdb],
            Some("lldb") => vec![Debugger::Lldb],
            Some(d) => return Err(format!("error: unknown debugger `{d}` (gdb or lldb)")),
            None if cfg!(target_os = "macos") => vec![Debugger::Lldb, Debugger::Gdb],
            None => vec![Debugger::Gdb, Debugger::Lldb],
        };
        order.into_iter().find(|d| d.installed()).ok_or_else(|| NONE.to_string())
    }
}

pub fn main(p: &Parsed) -> u8 {
    match run(p) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn run(p: &Parsed) -> Result<u8, String> {
    let input = p.operands.first().cloned().unwrap_or_default();
    let backend = p.value("--backend").unwrap_or("c");
    let debugger = Debugger::find(p.value("--debugger"))?;
    let path = Path::new(&input);
    // What is built stays with the project, else here, like the other reports.
    let base = if path.is_dir() { path.to_path_buf() } else { PathBuf::from(".") };
    let name = if path.is_dir() { path.canonicalize().ok().and_then(|p| p.file_name().map(|s| s.to_owned())) } else { path.file_stem().map(|s| s.to_owned()) };
    let name = name.map_or_else(|| "program".to_string(), |n| n.to_string_lossy().into_owned());
    let dir = base.join(".mizan-cache").join("debug");
    let write = |file: &Path, text: &str| std::fs::write(file, text).map_err(|e| format!("error: cannot write {}: {e}", file.display()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("error: cannot create {}: {e}", dir.display()))?;
    let program = dir.join(&name);
    let printer = dir.join(format!("mizan_{}.py", debugger.name()));
    write(&printer, if debugger == Debugger::Gdb { GDB_PRINTER } else { LLDB_PRINTER })?;
    let program_text = program.to_string_lossy().into_owned();
    let args = [input.as_str(), "-g", "-o", &program_text, "--backend", backend].map(String::from);
    let code = crate::build::build_quietly(&args);
    if code != 0 {
        return Ok(code);
    }
    if p.has("--vscode") {
        let input = if path.is_dir() { "." } else { input.as_str() };
        for (file, text) in vscode(&name, input, debugger, &p.rest) {
            let target = base.join(".vscode").join(file);
            if target.exists() {
                println!("{} exists and was not changed; add this to it:\n{text}", target.display());
                continue;
            }
            std::fs::create_dir_all(base.join(".vscode")).map_err(|e| format!("error: cannot create .vscode: {e}"))?;
            write(&target, &text)?;
            println!("wrote {}", target.display());
        }
        return Ok(0);
    }
    start(debugger, &printer, &program, &p.rest)
}

fn start(debugger: Debugger, printer: &Path, program: &Path, args: &[String]) -> Result<u8, String> {
    let mut c = Command::new(debugger.name());
    match debugger {
        // `-ix` runs before the program is read, so that the printer is there from the start.
        Debugger::Gdb => c.arg("-q").arg("-ix").arg(printer).arg("--args").arg(program).args(args),
        Debugger::Lldb => c.arg("-O").arg(format!("command script import \"{}\"", printer.display())).arg("--").arg(program).args(args),
    };
    let failed = |e| format!("error: cannot run {}: {e}", debugger.name());
    // The debugger takes this process's place, so that Ctrl-C reaches it and not us.
    #[cfg(unix)]
    {
        Err(failed(std::os::unix::process::CommandExt::exec(&mut c)))
    }
    #[cfg(not(unix))]
    {
        c.status().map(|s| s.code().map_or(1, |c| c as u8)).map_err(failed)
    }
}

fn json(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `launch.json` and `tasks.json` for VS Code: with its C/C++ extension for gdb, with CodeLLDB
/// for lldb.
fn vscode(name: &str, input: &str, debugger: Debugger, args: &[String]) -> [(&'static str, String); 2] {
    let task = json(&format!("mizan: build {name}"));
    let built = format!(".mizan-cache/debug/{name}");
    let program = json(&format!("${{workspaceFolder}}/{built}"));
    let printer = format!("${{workspaceFolder}}/.mizan-cache/debug/mizan_{}.py", debugger.name());
    let args = args.iter().map(|a| json(a)).collect::<Vec<_>>().join(", ");
    let own = match debugger {
        Debugger::Gdb => format!(
            "\"type\": \"cppdbg\",\n      \"MIMode\": \"gdb\",\n      \"setupCommands\": [\n        {{ \"text\": {} }},\n        {{ \"text\": \"-enable-pretty-printing\" }},\n        {{ \"text\": \"-enable-frame-filters\" }}\n      ]",
            json(&format!("source {printer}"))
        ),
        Debugger::Lldb => format!("\"type\": \"lldb\",\n      \"initCommands\": [{}]", json(&format!("command script import '{printer}'"))),
    };
    let launch = format!(
        "{{\n  \"version\": \"0.2.0\",\n  \"configurations\": [\n    {{\n      \"name\": {},\n      \"request\": \"launch\",\n      \"program\": {program},\n      \"args\": [{args}],\n      \"cwd\": \"${{workspaceFolder}}\",\n      \"preLaunchTask\": {task},\n      {own}\n    }}\n  ]\n}}\n",
        json(&format!("mizan: {name}"))
    );
    let tasks = format!(
        "{{\n  \"version\": \"2.0.0\",\n  \"tasks\": [\n    {{\n      \"label\": {task},\n      \"type\": \"process\",\n      \"command\": \"mizan\",\n      \"args\": [\"build\", {}, \"-g\", \"-o\", {}],\n      \"options\": {{ \"cwd\": \"${{workspaceFolder}}\" }}\n    }}\n  ]\n}}\n",
        json(input),
        json(&built)
    );
    [("launch.json", launch), ("tasks.json", tasks)]
}
