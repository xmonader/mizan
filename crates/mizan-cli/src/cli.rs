//! The command line: one table of commands and options drives parsing, `--help`, shell
//! completion and `docs/cli.md`, so that they cannot differ.
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub struct Opt {
    pub name: &'static str,
    /// What the option takes, as shown: `dir`, `text|json`.
    pub value: Option<&'static str>,
    pub help: &'static str,
}

const fn flag(name: &'static str, help: &'static str) -> Opt {
    Opt { name, value: None, help }
}

const fn with(name: &'static str, value: &'static str, help: &'static str) -> Opt {
    Opt { name, value: Some(value), help }
}

/// Which words that are not options a command takes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Take {
    /// Between so many and so many.
    Words(usize, usize),
    /// A file or project; without one, the project of the current directory.
    Target,
    /// As `Target`, then the arguments of the Mizan program, which are passed on as they are.
    Program,
    /// Any number of files and projects; without one, the project of the current directory.
    Targets,
    /// So many words, then a directory that defaults to the project of the current directory.
    Dir(usize),
}

pub struct Command {
    /// One word, or two for `pkg` and `registry`.
    pub name: &'static str,
    pub group: &'static str,
    /// The operands, as shown.
    pub operands: &'static str,
    pub take: Take,
    pub purpose: &'static str,
    pub options: &'static [Opt],
    pub example: &'static str,
}

const FORMAT: Opt = with("--format", "text|json", "how diagnostics are written: for people, or JSON lines on stdout");
const TRUST: Opt = flag("--trust-proofs", "drop the run-time `ensures` checks that an earlier `mizan prove` proved (docs/verify.md)");
const ELIDE: Opt = flag("--elide-proved-checks", "drop every run-time check that the proof cache shows proved for this source (docs/verify.md)");
const WATCH: Opt = flag("--watch", "run again each time a source file of the project changes");
const NEW_KEY: Opt = flag("--accept-new-key", "accept that a registry signs with a key other than the recorded one");
const REGISTRY: Opt = with("--registry", "url", "the registry to use (default: $MIZAN_REGISTRY)");
const KEY_DIR: Opt = with("--key-dir", "dir", "where the signing key is (default: ~/.mizan/keys)");

pub const GROUPS: [&str; 4] = ["Write and run", "Understand a program", "Packages", "Tools"];

pub const COMMANDS: &[Command] = &[
    Command { name: "new", group: GROUPS[0], operands: "<name>", take: Take::Words(1, 1), purpose: "create a project: <name>/mizan.toml and <name>/src/main.mz", options: &[], example: "mizan new shop" },
    Command {
        name: "run", group: GROUPS[0], operands: "[file.mz|project] [program args...]", take: Take::Program,
        purpose: "check a program, then run its `main`",
        options: &[WATCH, TRUST, ELIDE],
        example: "mizan run wordfreq.mz --top 3 notes.txt",
    },
    Command { name: "check", group: GROUPS[0], operands: "[file.mz|project]", take: Take::Target, purpose: "type-check without running", options: &[FORMAT], example: "mizan check --format json" },
    Command {
        name: "test", group: GROUPS[0], operands: "[file.mz|project]", take: Take::Target,
        purpose: "run `test` blocks and check the laws of traits on generated values",
        options: &[with("--backend", "c|llvm|wasm|all", "compile the tests and run them natively (default: the interpreter)"),
            flag("--coverage", "report the lines and branches that ran (docs/coverage.md)"),
            with("--coverage-out", "dir", "write the coverage report there (implies --coverage)"),
            WATCH, FORMAT, TRUST, ELIDE,
        ],
        example: "mizan test --coverage",
    },
    Command {
        name: "build", group: GROUPS[0], operands: "[file.mz|project]", take: Take::Target,
        purpose: "compile to an executable, a C library or a wasm module",
        options: &[
            with("-o", "path", "the file to write"),
            flag("--release", "optimize (without it, a quick build that can be debugged)"),
            flag("-g", "keep debugging information in an optimized build (docs/debugging.md)"),
            flag("-O0", "no optimization"),
            flag("-O1", "optimization level 1"),
            flag("-O2", "optimization level 2, that of --release"),
            flag("-O3", "optimization level 3"),
            with("--backend", "c|llvm", "the code generator (default: c; docs/native.md, docs/llvm.md)"),
            with("--target", "native|wasm32-wasi", "what to build for (docs/wasm.md)"),
            flag("--lib", "a C static library and its header (docs/ffi.md)"),
            flag("--emit-c", "write the C code instead of compiling it"),
            flag("--emit-llvm", "write the LLVM IR instead of compiling it"),
            with("--cc", "compiler", "the C compiler (default: $CC, else one that is found)"),
            with("--schedule", "parallel|deterministic", "how tasks are scheduled unless MIZAN_SCHEDULE says (docs/parallel.md)"),
            TRUST, ELIDE,
        ],
        example: "mizan build --release -o shop",
    },
    Command {
        name: "debug", group: GROUPS[0], operands: "[file.mz|project] [program args...]", take: Take::Program,
        purpose: "build a program for debugging and start gdb or lldb on it (docs/debugging.md)",
        options: &[
            with("--backend", "c|llvm", "the code generator (default: c)"),
            with("--debugger", "gdb|lldb", "which debugger (default: gdb, on macOS lldb; else the other)"),
            flag("--vscode", "write .vscode/launch.json and tasks.json instead of starting a debugger"),
        ],
        example: "mizan debug bank.mz -- --verbose",
    },
    Command {
        name: "fmt", group: GROUPS[0], operands: "[file.mz|dir ...]", take: Take::Targets,
        purpose: "format in the canonical style",
        options: &[flag("--check", "change nothing; list the files that are not formatted")],
        example: "mizan fmt --check",
    },
    Command { name: "repl", group: GROUPS[0], operands: "", take: Take::Words(0, 0), purpose: "an interactive session (:help lists its commands)", options: &[], example: "mizan repl" },
    Command {
        name: "doc", group: GROUPS[1], operands: "[project|file.mz ...]", take: Take::Targets,
        purpose: "documentation from doc comments and checked signatures (docs/doc.md)",
        options: &[
            with("-o", "dir", "write the pages there (default: .mizan-cache/doc)"),
            flag("--std", "include the standard library"),
            with("--home", "url", "a link back to a website, shown on every page"),
            flag("--private", "also what is not `pub`"),
            flag("--no-deps", "leave out the dependencies"),
            flag("--json", "write JSON to stdout instead of pages"),
            flag("--check", "compile and run the samples in doc comments"),
            flag("--missing", "list the public functions without a doc comment"),
            with("--show", "name", "print one declaration: `String.split`, `std.path`"),
        ],
        example: "mizan doc --show String.split",
    },
    Command {
        name: "profile", group: GROUPS[1], operands: "[file.mz|project] [program args...]", take: Take::Program,
        purpose: "run a program and report the time spent in each function (docs/profile.md)",
        options: &[with("-o", "dir", "where profile.folded is written (default: .mizan-cache/profile)")],
        example: "mizan profile -o out sim.mz 1000",
    },
    Command {
        name: "prove", group: GROUPS[1], operands: "[file.mz|project]", take: Take::Target,
        purpose: "prove @total and @proved code with an SMT solver (Z3 or cvc5)",
        options: &[with("--rlimit", "steps", "the solver's resource limit for one obligation"), flag("--no-cache", "prove again what was proved before"), FORMAT],
        example: "mizan prove bank.mz",
    },
    Command { name: "audit", group: GROUPS[1], operands: "[project]", take: Take::Dir(0), purpose: "list trusted modules, foreign functions and the capabilities of each dependency", options: &[], example: "mizan audit" },
    Command {
        name: "bind", group: GROUPS[1], operands: "<header.h>", take: Take::Words(1, 1),
        purpose: "draft the `foreign` block of a C header, with clang (docs/ffi.md)",
        options: &[
            with("--lib", "name", "the library to link (default: the header's name)"),
            with("--only", "pattern", "only what has this in its name, or matches it with `*`; may be given often"),
            with("-o", "file", "the file to write (default: stdout)"),
        ],
        example: "mizan bind zlib.h --lib z --only 'inflate*' --only z_stream",
    },
    Command { name: "expand", group: GROUPS[1], operands: "[file.mz|project]", take: Take::Target, purpose: "print the program after macro expansion", options: &[], example: "mizan expand point.mz" },
    Command { name: "core", group: GROUPS[1], operands: "<file.mz> [function]", take: Take::Words(1, 2), purpose: "print the Mizan Core term of a function without parameters, for proof/RefMain.lean", options: &[], example: "mizan core sum.mz main" },
    Command { name: "pkg lock", group: GROUPS[2], operands: "[dir]", take: Take::Dir(0), purpose: "resolve dependencies and write mizan.lock, keeping locked versions", options: &[NEW_KEY], example: "mizan pkg lock" },
    Command { name: "pkg update", group: GROUPS[2], operands: "[dir]", take: Take::Dir(0), purpose: "move registry dependencies to the newest versions that fit", options: &[NEW_KEY], example: "mizan pkg update" },
    Command {
        name: "pkg add", group: GROUPS[2], operands: "<name> [dir]", take: Take::Dir(1),
        purpose: "add a dependency to mizan.toml and lock it",
        options: &[
            with("--path", "dir", "a package in a directory"),
            with("--git", "url", "a package in a git repository, with --rev"),
            with("--rev", "revision", "the commit, tag or branch of --git"),
            with("--dir", "dir", "the folder of the package inside the repository"),
            REGISTRY,
            with("--version", "requirement", "which versions of a registry package fit"),
            with("--allow", "kinds", "the capabilities the package may use, separated by commas"),
        ],
        example: "mizan pkg add web --path ../web --allow Net",
    },
    Command { name: "pkg tree", group: GROUPS[2], operands: "[dir]", take: Take::Dir(0), purpose: "print the dependency tree", options: &[], example: "mizan pkg tree" },
    Command { name: "pkg vendor", group: GROUPS[2], operands: "[dir]", take: Take::Dir(0), purpose: "copy the dependencies into vendor/, which builds then use", options: &[], example: "mizan pkg vendor" },
    Command { name: "pkg diff-api", group: GROUPS[2], operands: "<old-dir> <new-dir>", take: Take::Words(2, 2), purpose: "sort the changes of a public API into breaking and compatible ones", options: &[], example: "mizan pkg diff-api v1 v2" },
    Command { name: "pkg check-version", group: GROUPS[2], operands: "<old-dir> <new-dir>", take: Take::Words(2, 2), purpose: "fail unless the version number fits the API changes", options: &[], example: "mizan pkg check-version v1 v2" },
    Command { name: "pkg keygen", group: GROUPS[2], operands: "", take: Take::Words(0, 0), purpose: "make a signing key", options: &[KEY_DIR], example: "mizan pkg keygen" },
    Command { name: "pkg publish", group: GROUPS[2], operands: "[dir]", take: Take::Dir(0), purpose: "check, test, sign and publish the package", options: &[REGISTRY, KEY_DIR], example: "mizan pkg publish --registry http://127.0.0.1:7878" },
    Command { name: "pkg yank", group: GROUPS[2], operands: "<name> <version>", take: Take::Words(2, 2), purpose: "withdraw a published version", options: &[REGISTRY, KEY_DIR], example: "mizan pkg yank shop 0.1.0" },
    Command {
        name: "pkg transfer", group: GROUPS[2], operands: "<name>", take: Take::Words(1, 1),
        purpose: "hand a package over to another signing key",
        options: &[with("--to", "ed25519:HEX", "the public key of the new owner"), with("--new-key-dir", "dir", "or the directory of the new key"), REGISTRY, KEY_DIR],
        example: "mizan pkg transfer shop --new-key-dir keys",
    },
    Command {
        name: "registry serve", group: GROUPS[2], operands: "", take: Take::Words(0, 0),
        purpose: "serve a package registry with a transparency log (docs/registry.md)",
        options: &[with("--root", "dir", "where the registry keeps its packages"), with("--addr", "host:port", "where to listen (default: 127.0.0.1:7878)")],
        example: "mizan registry serve --root data",
    },
    Command { name: "lsp", group: GROUPS[3], operands: "", take: Take::Words(0, 0), purpose: "the language server, over stdin and stdout (editors/README.md)", options: &[], example: "mizan lsp" },
    Command { name: "completion", group: GROUPS[3], operands: "<bash|zsh|fish>", take: Take::Words(1, 1), purpose: "print the completion script of a shell", options: &[], example: "source <(mizan completion bash)" },
    Command { name: "help", group: GROUPS[3], operands: "[command]", take: Take::Words(0, 2), purpose: "explain a command; --version prints the version", options: &[flag("--markdown", "print the page docs/cli.md")], example: "mizan help build" },
];

/// A command line that fits the table.
pub struct Parsed {
    pub command: &'static Command,
    /// Options in the order given, by their name in the table.
    pub options: Vec<(&'static str, Option<String>)>,
    pub operands: Vec<String>,
    /// The arguments of the Mizan program.
    pub rest: Vec<String>,
}

impl Parsed {
    pub fn has(&self, name: &str) -> bool {
        self.options.iter().any(|o| o.0 == name)
    }

    pub fn value(&self, name: &str) -> Option<&str> {
        self.options.iter().rev().find(|o| o.0 == name).and_then(|o| o.1.as_deref())
    }

    /// The arguments in the order the command's own code reads them: the required words, the
    /// options, the others.
    pub fn argv(&self) -> Vec<String> {
        let required = match self.command.take {
            Take::Dir(n) => n,
            Take::Words(min, _) => min,
            _ => 0,
        }
        .min(self.operands.len());
        let mut out = self.operands[..required].to_vec();
        for (name, value) in &self.options {
            out.push(name.to_string());
            out.extend(value.clone());
        }
        out.extend(self.operands[required..].iter().cloned());
        out
    }
}

/// What to do when nothing is left to run: print, and exit with the status.
pub enum Stop {
    Print(String),
    Fail(String),
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut left = i + 1;
        for j in 0..b.len() {
            let here = (row[j] + usize::from(x != b[j])).min(row[j + 1] + 1).min(left + 1);
            row[j] = std::mem::replace(&mut left, here);
        }
        row[b.len()] = left;
    }
    row[b.len()]
}

/// The candidate that `typed` most likely means.
fn closest<'a>(typed: &str, among: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let dashes = |s: &str| s.trim_start_matches('-').to_string();
    let t = dashes(typed);
    among.map(|c| (distance(&t, &dashes(c)), c)).filter(|(d, _)| *d <= 1 + t.len() / 5).min_by_key(|(d, _)| *d).map(|(_, c)| c)
}

fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.name == name)
}

/// The commands that begin with the word `name`, such as those of `pkg`.
fn family(name: &str) -> Vec<&'static Command> {
    COMMANDS.iter().filter(|c| c.name.split_once(' ').is_some_and(|(first, _)| first == name)).collect()
}

fn usage(c: &Command) -> String {
    let options = if c.options.is_empty() { "" } else { " [options]" };
    format!("mizan {}{options} {}", c.name, c.operands).trim_end().to_string()
}

fn option_text(o: &Opt) -> String {
    match o.value {
        Some(v) => format!("{} <{v}>", o.name),
        None => o.name.to_string(),
    }
}

/// `mizan help <command>`.
pub fn help(c: &Command) -> String {
    let mut out = format!("{}\n\nusage: {}\n", c.purpose, usage(c));
    if !c.options.is_empty() {
        let width = c.options.iter().map(|o| option_text(o).len()).max().unwrap_or(0);
        out.push_str("\noptions:\n");
        for o in c.options {
            let _ = writeln!(out, "  {:width$}  {}", option_text(o), o.help);
        }
    }
    let note = match c.take {
        Take::Target | Take::Targets => "\nWithout a file or project, the project of the current directory is used (the nearest\ndirectory upwards with a mizan.toml).\n",
        Take::Program => "\nWithout a file or project, the project of the current directory is used. mizan's options\ncome before the path, or directly after it; everything from the first other word, or after\n`--`, goes to the program unchanged.\n",
        Take::Dir(_) => "\nWithout a directory, the project of the current directory is used.\n",
        Take::Words(..) => "",
    };
    out.push_str(note);
    let _ = write!(out, "\nexample: {}", c.example);
    out
}

/// `mizan --help`.
pub fn overview() -> String {
    let mut out = String::from("usage: mizan <command> [options] [file.mz|project]\n");
    let width = COMMANDS.iter().map(|c| c.name.len()).max().unwrap_or(0);
    for g in GROUPS {
        let _ = writeln!(out, "\n{g}:");
        for c in COMMANDS.iter().filter(|c| c.group == g) {
            let _ = writeln!(out, "  {:width$}  {}", c.name, c.purpose);
        }
    }
    out.push_str("\n`mizan help <command>` explains a command and its options; `mizan --version` prints the version.\nA project is a directory with mizan.toml and src/; its entry point is src/main.mz.");
    out
}

fn help_for(words: &[String]) -> Result<String, Stop> {
    if words.is_empty() {
        return Ok(overview());
    }
    let name = words.join(" ");
    if let Some(c) = find(&name) {
        return Ok(help(c));
    }
    let of = family(&name);
    if !of.is_empty() {
        return Ok(of.iter().map(|c| format!("{:24} {}", c.name, c.purpose)).collect::<Vec<_>>().join("\n"));
    }
    Err(unknown_command(&name))
}

fn unknown_command(name: &str) -> Stop {
    let hint = closest(name, COMMANDS.iter().map(|c| c.name)).map(|c| format!("; did you mean `mizan {c}`?")).unwrap_or_default();
    Stop::Fail(format!("error: unknown command `{name}`{hint}\n`mizan --help` lists the commands"))
}

/// The nearest directory upwards with a `mizan.toml`, as a path from the current one.
pub fn project_root() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let depth = cwd.ancestors().position(|d| d.join("mizan.toml").is_file())?;
    Some(if depth == 0 { PathBuf::from(".") } else { std::iter::repeat_n("..", depth).collect() })
}

/// Read `args` by the table.
pub fn parse(args: &[String]) -> Result<Parsed, Stop> {
    let Some(first) = args.first() else { return Err(Stop::Fail(overview())) };
    match first.as_str() {
        "--help" | "-h" => return Err(Stop::Print(help_for(&args[1..])?)),
        "--version" | "-V" | "version" => return Err(Stop::Print(format!("mizan {}", env!("CARGO_PKG_VERSION")))),
        _ => {}
    }
    let (command, mut at) = match (find(first), args.get(1)) {
        (Some(c), _) => (c, 1),
        (None, second) => match second.and_then(|s| find(&format!("{first} {s}"))) {
            Some(c) => (c, 2),
            None if !family(first).is_empty() => {
                let listed = help_for(std::slice::from_ref(first))?;
                return Err(match second.map(String::as_str) {
                    Some("--help" | "-h") => Stop::Print(listed),
                    Some(s) => Stop::Fail(format!("error: unknown command `mizan {first} {s}`\n{listed}")),
                    None => Stop::Fail(listed),
                });
            }
            None => return Err(unknown_command(first)),
        },
    };
    let mut p = Parsed { command, options: Vec::new(), operands: Vec::new(), rest: Vec::new() };
    let program = command.take == Take::Program;
    let fail = |m: String| Stop::Fail(format!("error: {m}\nusage: {}\n`mizan help {}` explains the options", usage(command), command.name));
    while at < args.len() {
        let a = &args[at];
        at += 1;
        let name = a.split_once('=').map_or(a.as_str(), |(n, _)| n);
        let option = command.options.iter().find(|o| o.name == name && (name == a || o.value.is_some()));
        // After the program's path only mizan's own options are not the program's.
        if program && !p.operands.is_empty() && option.is_none() {
            let skip = usize::from(a == "--");
            p.rest = args[at - 1 + skip..].to_vec();
            break;
        }
        if a == "--" {
            if program {
                p.rest = args[at..].to_vec();
            } else {
                p.operands.extend(args[at..].iter().cloned());
            }
            break;
        }
        if let Some(o) = option {
            let value = match (o.value, a.split_once('=')) {
                (None, _) => None,
                (Some(_), Some((_, v))) => Some(v.to_string()),
                (Some(what), None) => {
                    let v = args.get(at).ok_or_else(|| fail(format!("`{}` needs a value: <{what}>", o.name)))?;
                    at += 1;
                    Some(v.clone())
                }
            };
            p.options.push((o.name, value));
        } else if a == "--help" || a == "-h" {
            return Err(Stop::Print(help(command)));
        } else if a.len() > 1 && a.starts_with('-') {
            let mut hint = closest(name, command.options.iter().map(|o| o.name)).map(|o| format!("; did you mean `{o}`?")).unwrap_or_default();
            if program {
                hint.push_str(&format!("\nto pass it to the program, write `mizan {} [path] -- {a}`", command.name));
            }
            return Err(fail(format!("unknown option `{a}` for `mizan {}`{hint}", command.name)));
        } else {
            p.operands.push(a.clone());
        }
    }
    check_operands(&mut p).map_err(fail)?;
    Ok(p)
}

/// How many words there are, that the paths among them exist, and the default project.
fn check_operands(p: &mut Parsed) -> Result<(), String> {
    let command = p.command;
    let (min, max) = match command.take {
        Take::Words(a, b) => (a, b),
        Take::Target => (0, 1),
        Take::Program => (0, 1),
        Take::Targets => (0, usize::MAX),
        Take::Dir(n) => (n, n + 1),
    };
    if p.operands.len() > max {
        return Err(format!("unexpected argument `{}`", p.operands[max]));
    }
    if p.operands.len() < min {
        return Err(format!("`mizan {}` needs {}", command.name, command.operands));
    }
    // `mizan doc std.path` is a question about the library, not a path.
    let question = |w: &str| command.name == "doc" && (w == "std" || w.starts_with("std.") || crate::doc::names_builtin(w));
    let paths = match command.take {
        Take::Words(..) => 0..0,
        Take::Dir(n) => n..p.operands.len(),
        _ => 0..p.operands.len(),
    };
    for w in &p.operands[paths] {
        if !Path::new(w).exists() && !question(w) {
            let hint = if command.take == Take::Program { format!("; to pass it to the program of this project, write `mizan {} -- {w}`", command.name) } else { String::new() };
            return Err(format!("`{w}` does not exist{hint}"));
        }
    }
    let wants = match command.take {
        Take::Words(..) => false,
        Take::Target | Take::Program => p.operands.is_empty(),
        Take::Targets => p.operands.is_empty() && !(command.name == "doc" && (p.has("--std") || p.value("--show").is_some_and(|s| s.starts_with("std") || crate::doc::names_builtin(s)))),
        Take::Dir(n) => p.operands.len() == n,
    };
    if wants {
        match project_root() {
            Some(root) => p.operands.push(root.display().to_string()),
            // The package commands say themselves what is missing.
            None if matches!(command.take, Take::Dir(_)) => {}
            None => return Err(format!("no mizan.toml in this directory or above it; name {}", if command.name == "fmt" { "files or a directory" } else { "a file or a project" })),
        }
    }
    Ok(())
}

/// The first and second words of the commands, for completion.
fn words() -> (Vec<&'static str>, Vec<(&'static str, Vec<&'static str>)>) {
    let mut first: Vec<&str> = Vec::new();
    let mut seconds: Vec<(&str, Vec<&str>)> = Vec::new();
    for c in COMMANDS {
        let (a, b) = c.name.split_once(' ').map_or((c.name, None), |(a, b)| (a, Some(b)));
        if !first.contains(&a) {
            first.push(a);
        }
        if let Some(b) = b {
            match seconds.iter_mut().find(|s| s.0 == a) {
                Some(s) => s.1.push(b),
                None => seconds.push((a, vec![b])),
            }
        }
    }
    (first, seconds)
}

/// `mizan completion <shell>`.
pub fn completion(shell: &str) -> Option<String> {
    let (first, seconds) = words();
    let names = |c: &Command| c.options.iter().map(|o| o.name).collect::<Vec<_>>().join(" ");
    match shell {
        "bash" | "zsh" => {
            // zsh reads the bash form.
            let head = if shell == "zsh" { "autoload -U +X bashcompinit && bashcompinit\n" } else { "" };
            let mut out = format!("{head}_mizan() {{\n  local cur=\"${{COMP_WORDS[COMP_CWORD]}}\" words= options=\n  if [ \"$COMP_CWORD\" -eq 1 ]; then\n    words=\"{} --help --version\"\n", first.join(" "));
            for (a, bs) in &seconds {
                let _ = writeln!(out, "  elif [ \"$COMP_CWORD\" -eq 2 ] && [ \"${{COMP_WORDS[1]}}\" = {a} ]; then\n    words=\"{}\"", bs.join(" "));
            }
            out.push_str("  else\n    case \"${COMP_WORDS[1]} ${COMP_WORDS[2]}\" in\n");
            for c in COMMANDS.iter().filter(|c| !c.options.is_empty()) {
                let pattern = if c.name.contains(' ') { format!("\"{}\"", c.name) } else { format!("\"{} \"*", c.name) };
                let _ = writeln!(out, "      {pattern}) options=\"{}\" ;;", names(c));
            }
            out.push_str("    esac\n    [[ \"$cur\" == -* ]] && words=\"$options --help\"\n  fi\n  if [ -n \"$words\" ]; then\n    COMPREPLY=($(compgen -W \"$words\" -- \"$cur\"))\n  else\n    COMPREPLY=($(compgen -f -- \"$cur\"))\n  fi\n}\ncomplete -o filenames -F _mizan mizan");
            Some(out)
        }
        "fish" => {
            let mut out = String::new();
            for c in COMMANDS {
                let (a, b) = c.name.split_once(' ').map_or((c.name, None), |(a, b)| (a, Some(b)));
                let quote = |s: &str| s.replace('\\', "\\\\").replace('\'', "\\'");
                let when = match b {
                    None => {
                        let _ = writeln!(out, "complete -c mizan -n __fish_use_subcommand -a {a} -d '{}'", quote(c.purpose));
                        format!("__fish_seen_subcommand_from {a}")
                    }
                    Some(b) => {
                        let _ = writeln!(out, "complete -c mizan -n __fish_use_subcommand -a {a}");
                        let _ = writeln!(out, "complete -c mizan -n '__fish_seen_subcommand_from {a}' -a {b} -d '{}'", quote(c.purpose));
                        format!("__fish_seen_subcommand_from {a}; and __fish_seen_subcommand_from {b}")
                    }
                };
                for o in c.options {
                    let spec = match (o.name.strip_prefix("--"), o.name.strip_prefix('-')) {
                        (Some(long), _) => format!("-l {long}"),
                        (None, Some(short)) if short.len() == 1 => format!("-s {short}"),
                        (None, Some(old)) => format!("-o {old}"),
                        _ => continue,
                    };
                    let value = if o.value.is_some() { " -r" } else { "" };
                    let _ = writeln!(out, "complete -c mizan -n '{when}' {spec}{value} -d '{}'", quote(o.help));
                }
            }
            let mut lines: Vec<&str> = out.lines().collect();
            lines.dedup();
            Some(lines.join("\n"))
        }
        _ => None,
    }
}

/// The page `docs/cli.md`.
pub fn markdown() -> String {
    let mut out = String::from(
        "# The `mizan` command\n\nThis page is printed by `mizan help --markdown`; a test keeps it the same as the program's table.\n\nOptions may stand before or after the path, `--option=value` is `--option value`, and `--` ends the\noptions. A command that takes a file or project uses, without one, the project of the current\ndirectory: the nearest directory upwards with a `mizan.toml`. For `run` and `profile`, mizan's\noptions come before the path or directly after it; everything from the first other word, or after\n`--`, goes to the program unchanged.\n\nShell completion: `source <(mizan completion bash)` in `~/.bashrc`, `source <(mizan completion zsh)`\nin `~/.zshrc` after `compinit`, or `mizan completion fish > ~/.config/fish/completions/mizan.fish`.\n",
    );
    for g in GROUPS {
        let _ = writeln!(out, "\n## {g}");
        for c in COMMANDS.iter().filter(|c| c.group == g) {
            let _ = writeln!(out, "\n### `mizan {}`\n\n{}.\n\n```sh\n{}\n```", c.name, capital(c.purpose), usage(c));
            if !c.options.is_empty() {
                out.push_str("\n| Option | What it does |\n|---|---|\n");
                for o in c.options {
                    let _ = writeln!(out, "| `{}` | {} |", option_text(o).replace('|', "\\|"), o.help);
                }
            }
            let _ = writeln!(out, "\nExample: `{}`", c.example);
        }
    }
    out
}

fn capital(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}
