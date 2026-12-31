//! `Command` in the interpreter on Windows (docs/process.md). The programs of
//! `tests/stdlib/550_command.mz` run `sh`; here the program started is `mizan` itself.
#![cfg(windows)]
use std::process::Command;

#[test]
fn starts_programs() {
    let mizan = env!("CARGO_BIN_EXE_mizan").replace('\\', "/");
    let dir = std::env::temp_dir().join(format!("mizan-command-windows-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("x.bat"), "@echo off\r\n").unwrap();
    let src = format!(
        r#"module c

import std.process.{{Command}}

fn show(sys: System, c: Command) {{
  match c.output() {{
    Ok(o) => sys.out.print_line("${{o.status}} ${{o.text().starts_with("mizan ")}}")
    Err(e) => sys.out.print_line(e.message())
  }}
}}

fn main(sys: System) -> Unit {{
  show(sys, c: Command.new(sys.process, program: "{mizan}").arg("--version"))
  show(sys, c: Command.new(sys.process, program: "no_such_program_here"))
  show(sys, c: Command.new(sys.process, program: "./x.bat").arg("a\"&b\n"))
}}
"#
    );
    std::fs::write(dir.join("c.mz"), src).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_mizan")).args(["run", "c.mz"]).current_dir(&dir).output().expect("run mizan");
    let _ = std::fs::remove_dir_all(&dir);
    let out = String::from_utf8_lossy(&o.stdout);
    let want = "Exited(code: 0) true\nno_such_program_here: No such file or directory (os error 2)\n./x.bat: batch file arguments are invalid\n";
    assert_eq!(out, want, "{}", String::from_utf8_lossy(&o.stderr));
}
