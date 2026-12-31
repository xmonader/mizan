//! `Command` in the interpreter and in a native program on Windows (docs/process.md). The programs of
//! `tests/stdlib/550_command.mz` run `sh`; here the program started is `mizan` itself.
#![cfg(windows)]
use std::process::Command;

#[path = "support/tmp.rs"]
mod tmp;

#[test]
fn starts_programs() {
    let mizan = env!("CARGO_BIN_EXE_mizan").replace('\\', "/");
    let dir = tmp::dir("command-windows");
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
  match sys.process.run("{mizan}", ["--version"]) {{
    Ok(o) => sys.out.print_line("${{o.status}}")
    Err(e) => sys.out.print_line(e.message())
  }}
}}
"#
    );
    std::fs::write(dir.join("c.mz"), src).unwrap();
    let mizan = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_mizan")).args(args).current_dir(&dir).output().expect("run mizan");
    let interpreted = mizan(&["run", "c.mz"]);
    let built = mizan(&["build", "c.mz", "-o", "c.exe"]);
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let native = Command::new(dir.join("c.exe")).current_dir(&dir).output().expect("run c.exe");
    let want = "Exited(code: 0) true\nno_such_program_here: No such file or directory (os error 2)\n./x.bat: batch files run through cmd.exe, which this program does not use\n0\n";
    for o in [interpreted, native] {
        assert_eq!(String::from_utf8_lossy(&o.stdout), want, "{}", String::from_utf8_lossy(&o.stderr));
    }
}
