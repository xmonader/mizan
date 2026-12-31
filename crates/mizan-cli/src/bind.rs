//! `mizan bind <header.h>`: a first draft of the `foreign` block for a C header (docs/ffi.md),
//! from what clang prints of its syntax tree and macros. What cannot be translated is named in a
//! comment, and so is every guess: C does not say which pointer is a result, which length belongs
//! to which buffer, or when a result may be null.
use mizan_lsp::json::Json;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const USAGE: &str = "usage: mizan bind <header.h> [--lib name] [--only pattern]... [-o file]";

pub fn main(args: &[String]) -> u8 {
    let (mut header, mut lib, mut only, mut out) = (None, None, Vec::new(), None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--lib" => lib = it.next().cloned(),
            "--only" => only.extend(it.next().cloned()),
            "-o" => out = it.next().cloned(),
            _ if header.is_none() && !a.starts_with('-') => header = Some(a.clone()),
            _ => {
                eprintln!("{USAGE}");
                return 1;
            }
        }
    }
    let Some(header) = header else {
        eprintln!("{USAGE}");
        return 1;
    };
    match bind(&header, lib.as_deref(), &only) {
        Ok(Draft { text, warning }) => {
            if let Some(w) = warning {
                eprintln!("warning: {w}");
            }
            trust_note(out.as_deref());
            match out {
            Some(path) => match std::fs::write(&path, text) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("error: cannot write `{path}`: {e}");
                    1
                }
            },
                None => crate::print(text.trim_end()),
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// What `mizan bind` writes, and what it has to say about it.
struct Draft {
    text: String,
    warning: Option<String>,
}

/// Say what the draft needs from its package, when the package that it goes into (that of the
/// output file, else of the current directory) does not have it.
fn trust_note(out: Option<&str>) {
    let from = out.map(|o| Path::new(o).to_path_buf()).unwrap_or_else(|| PathBuf::from("x"));
    let Ok(from) = std::path::absolute(from) else { return };
    let manifest = from.ancestors().skip(1).map(|d| d.join("mizan.toml")).find(|p| p.is_file());
    let trusted = |p: &PathBuf| std::fs::read_to_string(p).is_ok_and(|t| t.lines().any(|l| l.split('#').next().is_some_and(|l| l.split_whitespace().collect::<String>() == "trusted=true")));
    match manifest {
        Some(p) if trusted(&p) => {}
        Some(p) => eprintln!("note: the draft is a `@trusted` module: add `trusted = true` under `[package]` in `{}`", p.display()),
        None => eprintln!("note: the draft is a `@trusted` module: it needs a package (`mizan new`) with `trusted = true` under `[package]` in its mizan.toml"),
    }
}

/// The headers that the named one includes: which include which, and which of them are taken
/// to belong to the same library.
struct Includes {
    /// The file that `#include` found.
    target: String,
    /// The files that each file is the first to include.
    children: HashMap<String, Vec<String>>,
    taken: HashSet<String>,
}

/// Is `dir` one that holds the headers of many libraries side by side?
fn system_folder(dir: &Path) -> bool {
    let triple = dir.parent().is_some_and(|p| p.ends_with("usr/include")) && dir.file_name().is_some_and(|n| n.to_string_lossy().contains("-linux-"));
    triple || ["usr/include", "usr/local/include", "opt/homebrew/include"].iter().any(|s| dir.ends_with(s))
}

impl Includes {
    /// From the line markers of the preprocessor: `# 1 "file" 1` enters a file, `... 2` returns.
    fn read(preprocessed: &str) -> Option<Includes> {
        let mut stack: Vec<&str> = Vec::new();
        let mut edges = Vec::new();
        for line in preprocessed.lines() {
            let Some(marker) = line.strip_prefix("# ") else { continue };
            let mut parts = marker.splitn(3, '"');
            let (Some(_), Some(file), Some(flags)) = (parts.next(), parts.next(), parts.next()) else { continue };
            match flags.split_whitespace().next() {
                Some("1") => {
                    edges.push((stack.last().copied().unwrap_or(""), file));
                    stack.push(file);
                }
                Some("2") => {
                    stack.pop();
                }
                _ if stack.is_empty() => stack.push(file),
                _ => {}
            }
        }
        let target = edges.iter().find(|e| e.0 == "<stdin>" && !e.1.starts_with('<'))?.1.to_string();
        let folder = Path::new(&target).parent()?.to_path_buf();
        let mut taken = HashSet::from([target.clone()]);
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        // The edges are in the order of the files, so a parent is decided before its children.
        for (from, to) in edges {
            children.entry(from.to_string()).or_default().push(to.to_string());
            let path = Path::new(to);
            // `bits/` holds the internals of a header, and `poll.h` may be all in `sys/poll.h`.
            let internal = path.parent().is_some_and(|d| d.components().any(|c| c.as_os_str() == "bits")) || path.file_name() == Path::new(&target).file_name();
            if taken.contains(from) && (internal || !system_folder(&folder) && path.starts_with(&folder)) {
                taken.insert(to.to_string());
            }
        }
        Some(Includes { target, children, taken })
    }

    /// The headers that a taken one includes and that are not taken, each with the number of
    /// wanted functions that it and what it includes declare.
    fn left_out(&self, functions: &HashMap<&str, Vec<&str>>, declared: &HashSet<&str>) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        let mut taken: Vec<&String> = self.taken.iter().collect();
        taken.sort();
        for from in taken {
            for child in self.children.get(from).into_iter().flatten().filter(|c| !self.taken.contains(*c)) {
                let (mut stack, mut names) = (vec![child], HashSet::<&str>::new());
                while let Some(f) = stack.pop() {
                    names.extend(functions.get(f.as_str()).into_iter().flatten().filter(|n| !declared.contains(**n)));
                    stack.extend(self.children.get(f).into_iter().flatten().filter(|c| !self.taken.contains(*c)));
                }
                if !names.is_empty() {
                    out.push((child.clone(), names.len()));
                }
            }
        }
        out
    }
}

/// A function in the draft that a safe wrapper is easy to write for, as that wrapper.
fn wrapper(functions: &str) -> Option<String> {
    let safe = |t: &str| match t {
        "CInt" | "CUInt" | "CLong" | "CSize" | "CChar" => Some("Int"),
        "CFloat" | "CDouble" => Some("Float64"),
        "CStr" => Some("String"),
        "Int8" | "Int16" | "Int32" | "Int64" => Some("Int64").filter(|_| t == "Int64"),
        _ => None,
    };
    functions.lines().find_map(|l| {
        let (name, rest) = l.strip_prefix("  fn ")?.split_once('(').filter(|(n, _)| !n.starts_with('_'))?;
        let (params, ret) = rest.split_once(')')?;
        let ret = match ret.strip_prefix(" -> ") {
            Some("CStr") => return None,
            Some(t) => safe(t)?,
            None if ret.is_empty() => "Unit",
            None => return None,
        };
        let (mut takes, mut gives) = (vec!["ffi: Foreign".to_string()], Vec::new());
        for p in params.split(", ").filter(|p| !p.is_empty()) {
            let (n, t) = p.split_once(": ")?;
            takes.push(format!("{n}: {}", safe(t)?));
            gives.push(if gives.is_empty() { n.to_string() } else { format!("{n}: {n}") });
        }
        Some(format!("pub fn call_{name}({}) -> {ret} = {name}({})", takes.join(", "), gives.join(", ")))
    })
}

fn clang() -> String {
    std::env::var("MIZAN_CLANG").unwrap_or_else(|_| "clang".into())
}

/// Run clang on `source` with `args`. Its status is not checked here: the syntax tree is printed
/// also for a source with errors, which the constants of macros rely on.
fn run(args: &[&str], source: &str) -> Result<std::process::Output, String> {
    let name = clang();
    let mut child = Command::new(&name)
        .args(["-x", "c", "-std=gnu11"])
        .args(args)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("`mizan bind` reads the header with clang, and `{name}` cannot be run ({e}): install clang, or set MIZAN_CLANG to its path"))?;
    let mut pipe = child.stdin.take().expect("piped");
    let source = source.to_string();
    let writer = std::thread::spawn(move || pipe.write_all(source.as_bytes()));
    let output = child.wait_with_output().map_err(|e| format!("cannot run `{name}`: {e}"))?;
    let _ = writer.join();
    Ok(output)
}

/// A glob with `*`, or else a part of the name.
fn matches(pattern: &str, name: &str) -> bool {
    if !pattern.contains('*') {
        return name.contains(pattern);
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let Some(mut rest) = name.strip_prefix(parts[0]) else { return false };
    let last = parts[parts.len() - 1];
    for p in &parts[1..parts.len() - 1] {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// A top-level declaration and the file it is written in.
struct Decl<'j> {
    node: &'j Json,
    file: String,
}

/// clang names the file of a location only when it differs from that of the location printed
/// before, so every location has to be read in order.
fn follow(j: &Json, file: &mut String) {
    match j {
        Json::Obj(ps) => {
            if j.get("offset").is_some() {
                if let Some(f) = j.get("file").and_then(Json::as_str) {
                    *file = f.to_string();
                }
            }
            ps.iter().filter(|(k, _)| k != "includedFrom").for_each(|(_, v)| follow(v, file));
        }
        Json::Arr(a) => a.iter().for_each(|v| follow(v, file)),
        _ => {}
    }
}

fn declarations(tree: &Json) -> Vec<Decl<'_>> {
    let mut file = String::new();
    let mut out = Vec::new();
    for node in children(tree) {
        let Json::Obj(members) = node else { continue };
        let mut at = None;
        for (k, v) in members {
            follow(v, &mut file);
            if k == "loc" {
                at = Some(file.clone());
            }
        }
        out.push(Decl { node, file: at.unwrap_or_else(|| file.clone()) });
    }
    out
}

fn children(j: &Json) -> &[Json] {
    j.get("inner").and_then(Json::as_arr).unwrap_or(&[])
}

fn kind(j: &Json) -> &str {
    j.get("kind").and_then(Json::as_str).unwrap_or("")
}

fn name(j: &Json) -> &str {
    j.get("name").and_then(Json::as_str).unwrap_or("")
}

fn qual_type(j: &Json) -> &str {
    j.at(&["type", "qualType"]).and_then(Json::as_str).unwrap_or("")
}

/// The value of the first constant expression under `j`.
fn constant(j: &Json) -> Option<i128> {
    if kind(j) == "ConstantExpr" {
        return j.get("value").and_then(Json::as_str)?.parse().ok();
    }
    children(j).iter().find_map(constant)
}

/// A C type, as far as a `foreign` block can tell them apart.
#[derive(Clone, Debug)]
enum Ty {
    /// A number or `void`, as Mizan writes it, with a remark about it.
    Plain(&'static str, Option<&'static str>),
    Char,
    Size,
    Pointer(Box<Ty>, bool),
    Array(Box<Ty>, Option<u64>),
    /// A struct by its key: `struct tag` or the typedef name of an unnamed one.
    Struct(String),
    Enum,
    Function(Box<Ty>, Vec<Ty>),
    Other,
}

struct Types {
    typedefs: HashMap<String, String>,
}

impl Types {
    /// Parse a `qualType` of clang. `const` is kept only for what a pointer points to.
    fn parse(&self, text: &str, depth: u8) -> Ty {
        let text = text.trim();
        let other = || Ty::Other;
        if depth > 20 {
            return other();
        }
        // `R (*)(A, B)` and `R (*name)[n]`.
        if let Some(open) = text.find("(*") {
            let ret = &text[..open];
            let Some(close) = text[open..].find(')').map(|i| open + i) else { return other() };
            let rest = text[close + 1..].trim();
            let Some(list) = rest.strip_prefix('(').and_then(|r| r.strip_suffix(')')) else { return other() };
            let mut params = Vec::new();
            let (mut nested, mut start) = (0i32, 0);
            for (i, c) in list.char_indices() {
                match c {
                    '(' => nested += 1,
                    ')' => nested -= 1,
                    ',' if nested == 0 => {
                        params.push(self.parse(&list[start..i], depth + 1));
                        start = i + 1;
                    }
                    _ => {}
                }
            }
            if !list.trim().is_empty() && list.trim() != "void" {
                params.push(self.parse(&list[start..], depth + 1));
            }
            let f = Ty::Function(Box::new(self.parse(ret, depth + 1)), params);
            let stars = text[open + 1..close].matches('*').count();
            return if stars == 1 { Ty::Pointer(Box::new(f), false) } else { other() };
        }
        if let Some(body) = text.strip_suffix(']') {
            let Some(open) = body.rfind('[') else { return other() };
            let len = body[open + 1..].trim().parse().ok();
            // `T[2][3]` is an array of arrays, the last bound innermost.
            return Ty::Array(Box::new(self.parse(&body[..open], depth + 1)), len);
        }
        let text = ["restrict", "__restrict", "volatile", "const"].iter().fold(text, |t, q| t.strip_suffix(q).map_or(t, str::trim_end));
        if let Some(to) = text.strip_suffix('*') {
            let to = to.trim_end();
            let constant = to.starts_with("const ") && !to.ends_with('*') || to.ends_with("const");
            return Ty::Pointer(Box::new(self.parse(to, depth + 1)), constant);
        }
        let text = text.trim_start_matches("const ").trim_start_matches("volatile ").trim_start_matches("const ");
        let plain = |m| Ty::Plain(m, None);
        match text {
            "void" => plain("Unit"),
            "int" | "signed int" => plain("CInt"),
            "unsigned int" => plain("CUInt"),
            "long" => plain("CLong"),
            "char" => Ty::Char,
            "size_t" => Ty::Size,
            "signed char" | "int8_t" => plain("Int8"),
            "unsigned char" | "uint8_t" => plain("UInt8"),
            "short" | "int16_t" => plain("Int16"),
            "unsigned short" | "uint16_t" => plain("UInt16"),
            "int32_t" => plain("Int32"),
            "uint32_t" => plain("UInt32"),
            "long long" | "int64_t" => plain("Int64"),
            "unsigned long long" | "uint64_t" => plain("UInt64"),
            "unsigned long" => Ty::Plain("UInt64", Some("`unsigned long` has 32 bits on Windows")),
            "_Bool" => Ty::Plain("UInt8", Some("`_Bool`: pass 0 or 1")),
            "float" | "_Float32" => plain("CFloat"),
            "double" | "_Float64" | "_Float32x" => plain("CDouble"),
            _ => {
                if let Some(to) = self.typedefs.get(text).filter(|to| *to != text) {
                    // An unnamed struct or enum is known by its typedef.
                    if to.contains("(unnamed") || to.contains("(anonymous") {
                        return if to.starts_with("enum") { Ty::Enum } else { Ty::Struct(text.to_string()) };
                    }
                    return self.parse(to, depth + 1);
                }
                if text.starts_with("struct ") {
                    Ty::Struct(text.to_string())
                } else if text.starts_with("enum ") {
                    Ty::Enum
                } else {
                    other()
                }
            }
        }
    }
}

/// Is `s` an identifier that Mizan does not reserve?
fn usable(s: &str) -> bool {
    let (toks, diags) = mizan_syntax::lexer::lex(0, s);
    diags.is_empty() && matches!(toks.first().map(|t| &t.tok), Some(mizan_syntax::lexer::Tok::Ident(n)) if n == s)
}

fn rename(s: &str) -> String {
    let mut n = s.to_string();
    while !usable(&n) || matches!(n.as_str(), "self" | "out" | "sink" | "ptr" | "new") {
        n.push('_');
    }
    n
}

fn screaming(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_uppercase()) && s.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// A struct of the headers: its fields, what C calls it, and whether this header declares it.
struct Record<'j> {
    node: &'j Json,
    c_name: String,
    name: String,
    here: bool,
}

struct Binder<'j> {
    types: Types,
    records: BTreeMap<String, Record<'j>>,
    /// Typedef names of function pointers.
    function_types: HashSet<String>,
    only: Vec<String>,
    /// The structs that are written, in the order they need each other.
    structs: Vec<String>,
    written: HashMap<String, Option<String>>,
    callbacks: Vec<String>,
    callback_names: HashSet<String>,
    functions: String,
}

impl<'j> Binder<'j> {
    fn wanted(&self, name: &str) -> bool {
        self.only.is_empty() || self.only.iter().any(|p| matches(p, name))
    }

    /// The Mizan name of the struct `key`, writing its declaration; or why it has none.
    fn structure(&mut self, key: &str) -> Result<String, String> {
        if let Some(done) = self.written.get(key) {
            return done.clone().ok_or_else(|| format!("`{key}` cannot be declared"));
        }
        let Some(r) = self.records.get(key) else { return Err(format!("`{key}` is opaque")) };
        let (node, c_name, mz_name) = (r.node, r.c_name.clone(), r.name.clone());
        // A struct that contains itself by value does not exist in C; this stops the recursion.
        self.written.insert(key.to_string(), None);
        let mut body = String::new();
        let mut problem = None;
        for f in children(node) {
            match kind(f) {
                "FieldDecl" => {}
                "RecordDecl" | "IndirectFieldDecl" => {
                    if kind(f) == "IndirectFieldDecl" {
                        problem = Some("it has an unnamed union or struct member".to_string());
                    }
                    continue;
                }
                _ => continue,
            }
            let field = name(f);
            if field.is_empty() || f.get("isBitfield").and_then(Json::as_bool) == Some(true) {
                problem = Some("it has bit-fields".to_string());
                continue;
            }
            let mut ty = self.types.parse(qual_type(f), 0);
            let mut len = String::new();
            if let Ty::Array(element, n) = &ty {
                match n {
                    Some(n) if *n > 0 => len = format!("[{n}]"),
                    _ => problem = Some(format!("field `{field}` is a flexible array")),
                }
                ty = (**element).clone();
            }
            let (mizan, note) = match ty {
                Ty::Plain(m, note) if m != "Unit" => (m.to_string(), note),
                Ty::Char => ("CChar".to_string(), None),
                Ty::Size => ("CSize".to_string(), None),
                Ty::Enum => ("CUInt".to_string(), Some("an enum: `CInt` if it has negative values")),
                Ty::Pointer(to, _) => (format!("Ptr[{}]", self.pointee(&to)), None),
                Ty::Struct(k) => match self.structure(&k) {
                    Ok(n) => (n, None),
                    Err(why) => {
                        problem = Some(format!("field `{field}`: {why}"));
                        continue;
                    }
                },
                _ => {
                    problem = Some(format!("field `{field}` has the type `{}`", qual_type(f)));
                    continue;
                }
            };
            let renamed = rename(field);
            let c = if renamed == field { String::new() } else { format!(" = \"{field}\"") };
            let note = note.map_or_else(String::new, |n| format!(" // {n}"));
            let _ = writeln!(body, "    {renamed}: {mizan}{len}{c}{note}");
        }
        if body.is_empty() && problem.is_none() {
            problem = Some("it has no fields".to_string());
        }
        let c = if c_name == mz_name { String::new() } else { format!(" = \"{c_name}\"") };
        if let Some(why) = problem {
            // A struct with a field left out would have another layout.
            self.structs.push(format!("  // `{c_name}` is not declared: {why}. Use a `Ptr[Unit]` and C functions.\n"));
            return Err(why);
        }
        self.structs.push(format!("  struct {mz_name}{c} {{\n{body}  }}\n"));
        self.written.insert(key.to_string(), Some(mz_name.clone()));
        Ok(mz_name)
    }

    /// What `Ptr[..]` says about where a pointer points.
    fn pointee(&mut self, to: &Ty) -> String {
        match to {
            Ty::Struct(k) if self.records.contains_key(k) => self.structure(k).unwrap_or_else(|_| "Unit".into()),
            Ty::Char => "CChar".into(),
            Ty::Plain("UInt8", _) => "UInt8".into(),
            _ => "Unit".into(),
        }
    }

    /// Declare a callback for the function type `f`, named `wanted`.
    fn callback(&mut self, wanted: &str, ret: &Ty, params: &[Ty]) -> Result<String, String> {
        if let Some(done) = self.callback_names.get(wanted) {
            return Ok(done.clone());
        }
        let mut ps = Vec::new();
        let mut state = false;
        for (i, p) in params.iter().enumerate() {
            let t = match p {
                Ty::Plain(m, _) if *m != "Unit" => (*m).to_string(),
                Ty::Char => "CChar".into(),
                Ty::Size => "CSize".into(),
                Ty::Enum => "CInt".into(),
                Ty::Pointer(to, true) if matches!(**to, Ty::Char) => "CStr".into(),
                Ty::Pointer(to, _) => {
                    state |= matches!(**to, Ty::Plain("Unit", _));
                    format!("Ptr[{}]", self.pointee(to))
                }
                _ => return Err("a parameter that a callback cannot have".into()),
            };
            ps.push(format!("a{i}: {t}"));
        }
        let ret = match ret {
            Ty::Plain("Unit", _) => String::new(),
            Ty::Plain(m, _) => format!(" -> {m}"),
            Ty::Size => " -> CSize".into(),
            Ty::Char => " -> CChar".into(),
            Ty::Enum => " -> CInt".into(),
            Ty::Pointer(to, _) => format!(" -> Ptr[{}]", self.pointee(to)),
            _ => return Err("a result that a callback cannot have".into()),
        };
        let note = if state {
            "  // If C keeps this function, write `user_data a0` (or `user_data get(a0)`): which\n  // parameter or function gives back the `void *` it was registered with.\n"
        } else {
            ""
        };
        self.callbacks.push(format!("{note}  callback {wanted}({}){ret}\n", ps.join(", ")));
        self.callback_names.insert(wanted.to_string());
        Ok(wanted.to_string())
    }

    fn function(&mut self, d: &Json) {
        let c_name = name(d);
        let skip = |why: &str| format!("  // `{c_name}` is not declared: {why}.\n");
        if d.get("storageClass").and_then(Json::as_str) == Some("static") || d.get("inline").and_then(Json::as_bool) == Some(true) {
            let line = skip("it is `static` or `inline`, so the library has no symbol for it");
            self.functions.push_str(&line);
            return;
        }
        let full = qual_type(d);
        let Some(open) = full.find('(') else { return };
        // The result of a function that returns a function pointer is spelled around it.
        if full[open..].starts_with("(*") {
            let line = skip("it returns a function pointer");
            self.functions.push_str(&line);
            return;
        }
        let ret_text = &full[..open];
        if d.get("variadic").and_then(Json::as_bool) == Some(true) {
            let line = skip("it is variadic; declare each list of arguments that you use, with `...` where C has it");
            self.functions.push_str(&line);
            return;
        }
        let params: Vec<&Json> = children(d).iter().filter(|c| kind(c) == "ParmVarDecl").collect();
        let mut names: Vec<String> = params.iter().enumerate().map(|(i, p)| if name(p).is_empty() { format!("a{i}") } else { rename(name(p)) }).collect();
        for i in 0..names.len() {
            while names[..i].contains(&names[i]) {
                names[i].push('_');
            }
        }
        let mut notes: Vec<String> = Vec::new();
        let mut written: Vec<String> = Vec::new();
        let types: Vec<Ty> = params.iter().map(|p| self.types.parse(qual_type(p), 0)).collect();
        for (i, ty) in types.iter().enumerate() {
            let mz = names[i].clone();
            // A `const void *` or byte pointer with the length after it.
            if i > 0 {
                let previous_is_bytes = matches!(&types[i - 1], Ty::Pointer(to, true) if matches!(**to, Ty::Plain("Unit" | "UInt8", _)));
                let length_name = ["n", "len", "length", "size", "nbyte", "bytes", "sz"].iter().any(|s| mz == *s || mz.ends_with(&format!("_{s}")) || mz.ends_with("len") || mz.ends_with("Len"));
                let length_type = match ty {
                    Ty::Size => Some("CSize"),
                    Ty::Plain(m @ ("CInt" | "CUInt" | "UInt64"), _) => Some(*m),
                    _ => None,
                };
                if let (true, true, Some(t)) = (previous_is_bytes, length_name, length_type) {
                    written.push(format!("{mz}: {t} = len({})", names[i - 1]));
                    notes.push(format!("`{mz}` is taken to be the length in bytes of `{}`", names[i - 1]));
                    continue;
                }
            }
            let next_is_length = types.get(i + 1).is_some_and(|t| matches!(t, Ty::Size | Ty::Plain("CInt" | "CUInt" | "UInt64", _)));
            let text = match ty {
                Ty::Plain("Unit", _) => continue,
                Ty::Plain(m, note) => {
                    notes.extend(note.map(|n| format!("`{mz}`: {n}")));
                    format!("{mz}: {m}")
                }
                Ty::Char => format!("{mz}: CChar"),
                Ty::Size => format!("{mz}: CSize"),
                Ty::Enum => format!("{mz}: CInt"),
                Ty::Struct(k) => match self.structure(k) {
                    Ok(s) => format!("{mz}: {s}"),
                    Err(why) => return self.not_declared(c_name, &why),
                },
                Ty::Array(element, _) => {
                    notes.push(format!("`{mz}` is an array in C"));
                    format!("{mz}: Ptr[{}]", self.pointee(element))
                }
                Ty::Pointer(to, constant) => match (&**to, constant) {
                    (Ty::Char, true) => format!("{mz}: CStr"),
                    (Ty::Plain("Unit" | "UInt8", _), true) if next_is_length => format!("{mz}: CBytes"),
                    (Ty::Function(r, ps), _) => {
                        // The typedef names the callback, when there is one.
                        let spelled = params[i].at(&["type", "qualType"]).and_then(Json::as_str).unwrap_or("");
                        let wanted = if self.function_types.contains(spelled) { spelled.to_string() } else { format!("{c_name}_{mz}") };
                        match self.callback(&wanted, r, ps) {
                            Ok(cb) => format!("{mz}: {cb}"),
                            Err(why) => {
                                notes.push(format!("`{mz}` is a function pointer with {why}"));
                                format!("{mz}: Ptr[Unit]")
                            }
                        }
                    }
                    (Ty::Pointer(inner, _), false) if !matches!(**inner, Ty::Char) => {
                        notes.push(format!("`{mz}` is taken to be a result (`out`); it may be an array or be read too"));
                        format!("out {mz}: Ptr[{}]", self.pointee(inner))
                    }
                    (Ty::Plain(m, _), false) if *m != "Unit" && *m != "UInt8" => {
                        notes.push(format!("`{mz}` is taken to be a result (`out`); it may be an array or be read too"));
                        format!("out {mz}: {m}")
                    }
                    (Ty::Size, false) => {
                        notes.push(format!("`{mz}` is taken to be a result (`out`); it may be read too"));
                        format!("out {mz}: CSize")
                    }
                    (to, _) => {
                        if matches!(to, Ty::Char) {
                            notes.push(format!("`{mz}` is a buffer that C writes: pass memory that lives in C"));
                        }
                        format!("{mz}: Ptr[{}]", self.pointee(to))
                    }
                },
                Ty::Function(..) | Ty::Other => return self.not_declared(c_name, &format!("parameter `{mz}` has the type `{}`", qual_type(params[i]))),
            };
            written.push(text);
        }
        let ret = match self.types.parse(ret_text, 0) {
            Ty::Plain("Unit", _) => String::new(),
            Ty::Plain(m, note) => {
                notes.extend(note.map(|n| format!("result: {n}")));
                format!(" -> {m}")
            }
            Ty::Char => " -> CChar".into(),
            Ty::Size => " -> CSize".into(),
            Ty::Enum => " -> CInt".into(),
            Ty::Struct(k) => match self.structure(&k) {
                Ok(s) => format!(" -> {s}"),
                Err(why) => return self.not_declared(c_name, &why),
            },
            Ty::Pointer(to, constant) => match (&*to, constant) {
                (Ty::Char, true) => {
                    notes.push("the result is `None` for a null pointer; write `CStr` when C never gives one".into());
                    " -> Option[CStr]".into()
                }
                (to, _) => format!(" -> Ptr[{}]", self.pointee(to)),
            },
            _ => return self.not_declared(c_name, &format!("its result has the type `{}`", ret_text.trim())),
        };
        for n in notes {
            let _ = writeln!(self.functions, "  // {n}.");
        }
        let mut mz = c_name.to_string();
        while !usable(&mz) {
            mz.push('_');
        }
        let symbol = if mz == c_name { String::new() } else { format!(" = \"{c_name}\"") };
        let _ = writeln!(self.functions, "  fn {mz}({}){ret}{symbol}", written.join(", "));
    }

    fn not_declared(&mut self, name: &str, why: &str) {
        let _ = writeln!(self.functions, "  // `{name}` is not declared: {why}.");
    }
}

/// The names of the object-like macros that the headers taken define.
fn macros(preprocessed: &str, includes: &Includes) -> Vec<String> {
    let (mut file, mut names, mut seen) = (String::new(), Vec::new(), HashSet::new());
    for line in preprocessed.lines() {
        if let Some(marker) = line.strip_prefix("# ") {
            if let Some(f) = marker.split('"').nth(1) {
                file = f.to_string();
            }
        } else if let Some(def) = line.strip_prefix("#define ") {
            let end = def.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(def.len());
            let (name, rest) = def.split_at(end);
            // `NAME(` is a macro with parameters; an empty one is a flag.
            if includes.taken.contains(&file) && !rest.starts_with('(') && !rest.trim().is_empty() && seen.insert(name) {
                names.push(name.to_string());
            }
        }
    }
    names
}

/// The values of those macros that are integer constants: clang evaluates each as the value of an
/// enumerator, and the others are errors.
fn macro_values(include: &str, names: &[String]) -> Result<HashMap<String, i128>, String> {
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    let mut source = include.to_string();
    for (i, n) in names.iter().enumerate() {
        // A pointer or floating value is refused here rather than converted.
        let _ = writeln!(source, "enum {{ mz_macro_{i} = __builtin_choose_expr(__builtin_classify_type({n}) == 1, ({n}), (void)0) }};");
    }
    let out = run(&["-fsyntax-only", "-ferror-limit=0", "-w", "-Xclang", "-ast-dump=json", "-Xclang", "-ast-dump-filter=mz_macro_"], &source)?;
    let mut values = HashMap::new();
    // With a filter, clang prints one JSON value after another, each from a line `{` to a line
    // `}`, in some versions after a line of text.
    let text = String::from_utf8_lossy(&out.stdout);
    let mut chunk = String::new();
    for line in text.lines() {
        if chunk.is_empty() && line != "{" {
            continue;
        }
        chunk.push_str(line);
        chunk.push('\n');
        if line != "}" {
            continue;
        }
        let parsed = Json::parse(chunk.trim());
        chunk.clear();
        let Ok(j) = parsed else { continue };
        let Some(i) = name(&j).strip_prefix("mz_macro_").and_then(|i| i.parse::<usize>().ok()) else { continue };
        if let (Some(n), Some(v)) = (names.get(i), constant(&j)) {
            values.insert(n.clone(), v);
        }
    }
    Ok(values)
}

fn bind(header: &str, lib: Option<&str>, only: &[String]) -> Result<Draft, String> {
    let is_path = std::path::Path::new(header).is_file();
    let spelled = if is_path { std::fs::canonicalize(header).map_err(|e| e.to_string())?.display().to_string() } else { header.to_string() };
    let include = if is_path { format!("#include \"{spelled}\"\n") } else { format!("#include <{spelled}>\n") };
    let out = run(&["-fsyntax-only", "-Xclang", "-ast-dump=json"], &include)?;
    if !out.status.success() {
        return Err(format!("clang cannot read `{header}`:\n{}", String::from_utf8_lossy(&out.stderr).trim_end()));
    }
    let tree = Json::parse(String::from_utf8_lossy(&out.stdout).trim()).map_err(|e| format!("cannot read what clang printed: {e}"))?;
    let decls = declarations(&tree);
    let preprocessed = run(&["-E", "-dD"], &include)?;
    let preprocessed = String::from_utf8_lossy(&preprocessed.stdout);
    let includes = Includes::read(&preprocessed).ok_or_else(|| format!("cannot tell which file `{header}` is from what clang printed"))?;

    let mut types = Types { typedefs: HashMap::new() };
    let mut function_types = HashSet::new();
    for d in &decls {
        if kind(d.node) == "TypedefDecl" {
            let to = qual_type(d.node);
            // `size_t` keeps its name; fixed-width types are recognised by theirs.
            if name(d.node) != "size_t" && !name(d.node).ends_with("int8_t") && !(name(d.node).ends_with("_t") && name(d.node).trim_start_matches('u').starts_with("int")) {
                types.typedefs.insert(name(d.node).to_string(), to.to_string());
            }
            if to.contains("(*)") {
                function_types.insert(name(d.node).to_string());
            }
        }
    }
    // Structs, under `struct tag`, or under the typedef name when they have no tag.
    let mut records: BTreeMap<String, Record> = BTreeMap::new();
    // `typedef struct tag name;` gives the struct its name.
    let mut alias: HashMap<String, String> = HashMap::new();
    for d in &decls {
        if kind(d.node) == "TypedefDecl" {
            let to = qual_type(d.node);
            if to.starts_with("struct ") && !to.ends_with('*') && !to.ends_with(']') {
                alias.entry(to.to_string()).or_insert_with(|| name(d.node).to_string());
            }
        }
    }
    let mut unnamed: Option<&Decl> = None;
    for d in &decls {
        match kind(d.node) {
            "RecordDecl" if d.node.get("tagUsed").and_then(Json::as_str) == Some("struct") && d.node.get("completeDefinition").is_some() => {
                if name(d.node).is_empty() {
                    unnamed = Some(d);
                    continue;
                }
                let key = format!("struct {}", name(d.node));
                let (c_name, mz) = match alias.get(&key) {
                    Some(a) => (a.clone(), a.clone()),
                    None => (key.clone(), rename(name(d.node))),
                };
                records.insert(key, Record { node: d.node, c_name, name: mz, here: includes.taken.contains(&d.file) });
            }
            // The typedef of an unnamed struct comes right after it.
            "TypedefDecl" => {
                let to = qual_type(d.node);
                if let Some(u) = unnamed.take() {
                    if to.starts_with("struct ") && (to.contains("(unnamed") || to.contains("(anonymous") || to == format!("struct {}", name(d.node))) {
                        let n = name(d.node).to_string();
                        records.insert(n.clone(), Record { node: u.node, c_name: n.clone(), name: rename(&n), here: includes.taken.contains(&u.file) });
                    }
                }
            }
            _ => unnamed = None,
        }
    }
    // A typedef of a tagless struct names the struct itself in `qualType`: look it up by name.
    for k in records.keys() {
        if !k.starts_with("struct ") {
            types.typedefs.remove(k);
            types.typedefs.insert(k.clone(), "struct (unnamed)".into());
        }
    }
    // Two structs may not have one Mizan name, nor a struct and a function: C keeps `struct stat`
    // and `stat` apart, Mizan does not.
    let mut taken: HashSet<String> = decls.iter().filter(|d| kind(d.node) == "FunctionDecl" && includes.taken.contains(&d.file)).map(|d| name(d.node).to_string()).collect();
    for r in records.values_mut() {
        while !taken.insert(r.name.clone()) {
            r.name.push('_');
        }
    }

    let mut b = Binder { types, records, function_types, only: only.to_vec(), structs: Vec::new(), written: HashMap::new(), callbacks: Vec::new(), callback_names: HashSet::new(), functions: String::new() };

    // Constants: enumerators, then macros.
    let mut constants = String::new();
    let mut seen = HashSet::new();
    let mut constant_line = |out: &mut String, n: &str, v: i128| {
        if !seen.insert(n.to_string()) {
            return;
        }
        if !screaming(n) {
            let _ = writeln!(out, "  // `{n}` = {v} is not declared: a constant is written in SCREAMING_CASE.");
            return;
        }
        let t = if i32::try_from(v).is_ok() {
            "CInt"
        } else if u32::try_from(v).is_ok() {
            "CUInt"
        } else if i64::try_from(v).is_ok() {
            "Int64"
        } else {
            let _ = writeln!(out, "  // `{n}` = {v} is not declared: it does not fit in an `Int`.");
            return;
        };
        let _ = writeln!(out, "  const {n}: {t} = {v}");
    };
    for d in decls.iter().filter(|d| includes.taken.contains(&d.file) && kind(d.node) == "EnumDecl") {
        let mut next = 0;
        for c in children(d.node).iter().filter(|c| kind(c) == "EnumConstantDecl") {
            let value = constant(c).unwrap_or(next);
            next = value + 1;
            if b.wanted(name(c)) {
                constant_line(&mut constants, name(c), value);
            }
        }
    }
    let names: Vec<String> = macros(&preprocessed, &includes).into_iter().filter(|n| b.wanted(n) && !n.starts_with('_')).collect();
    let values = macro_values(&include, &names)?;
    let mut others = Vec::new();
    for n in &names {
        match values.get(n) {
            Some(v) => constant_line(&mut constants, n, *v),
            None => others.push(n.as_str()),
        }
    }
    if !others.is_empty() {
        let _ = writeln!(constants, "  // Not integer constants: {}.", others.join(", "));
    }

    let mut done = HashSet::new();
    let mut elsewhere: HashMap<&str, Vec<&str>> = HashMap::new();
    for d in decls.iter().filter(|d| kind(d.node) == "FunctionDecl") {
        let n = name(d.node);
        // A name of an internal header that starts with `__` is the library's own.
        if !b.wanted(n) || d.file != includes.target && n.starts_with("__") {
            continue;
        }
        if !includes.taken.contains(&d.file) {
            elsewhere.entry(&d.file).or_default().push(n);
        } else if done.insert(n) {
            b.function(d.node);
        }
    }
    let left_out = includes.left_out(&elsewhere, &done);
    if !left_out.is_empty() {
        let list: Vec<String> = left_out.iter().map(|(f, n)| format!("{f} ({n})")).collect();
        let _ = writeln!(b.functions, "  // Left out, as headers of their own (counted with what they include): the functions of {}.", list.join(", "));
    }
    // The structs of this header, also those that no function names.
    let here: Vec<String> = b.records.iter().filter(|(_, r)| r.here && b.wanted(&r.name)).map(|(k, _)| k.clone()).collect();
    for k in here {
        let _ = b.structure(&k);
    }

    let stem = std::path::Path::new(header).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut module: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if !usable(&module) || module == "main" {
        module = format!("c_{module}");
    }
    let lib = lib.map_or_else(|| stem.strip_prefix("lib").unwrap_or(&stem).to_string(), str::to_string);
    // The header as a build finds it: by the path given, else by its name.
    let quoted = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"").replace("${", "\\${");
    let header_name = std::path::Path::new(header).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let in_block = if is_path { header_name } else { header.to_string() };
    let mut text = format!(
        "// A draft made by `mizan bind {header}`. The compiler cannot see the C side: compare every\n// declaration with the header and the library's documentation before relying on it.\n@trusted\nmodule {module}\n\nforeign \"C\" lib \"{}\" header \"{}\" {{\n",
        quoted(&lib),
        quoted(&in_block)
    );
    let sections = [constants, b.structs.concat(), b.callbacks.concat(), b.functions.clone()];
    let mut first = true;
    for s in sections.iter().filter(|s| !s.is_empty()) {
        if !first {
            text.push('\n');
        }
        first = false;
        text.push_str(s);
    }
    text.push_str("}\n");
    let example = wrapper(&b.functions).unwrap_or_else(|| "pub fn open(ffi: Foreign, name: String) -> Int = some_function(name)".into());
    let _ = write!(
        text,
        "\n// The functions above are private to this module, as all of a `foreign` block are. A `pub`\n// function makes one usable outside: it takes `Foreign` and has no C types in its signature.\n//\n//   {example}\n"
    );
    let warning = (!b.functions.lines().any(|l| l.starts_with("  fn "))).then(|| {
        let others = if left_out.is_empty() { String::new() } else { format!("; headers that it includes declare some, such as `{}`", left_out[0].0) };
        format!("the draft of `{header}` has no functions{others}")
    });
    let text = mizan_syntax::fmt::format(&text).map_err(|d| format!("internal error: the draft does not parse: {}\n{text}", d.first().map(|d| d.message.clone()).unwrap_or_default()))?;
    Ok(Draft { text, warning })
}
