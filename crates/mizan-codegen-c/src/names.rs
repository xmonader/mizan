//! The names the generated code gives to Mizan things, chosen so that a debugger shows names a
//! Mizan programmer knows (docs/debugging.md). Both backends use them.
use mizan_check::Ty;
use std::collections::HashSet;

/// The part of a C identifier that stands for `s`.
fn ident(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect()
}

/// `name`, or `name__2` and so on: the first that `used` does not have yet, which then has it.
pub fn unique(used: &mut HashSet<String>, name: String) -> String {
    let mut n = 1;
    let mut out = name.clone();
    while !used.insert(out.clone()) {
        n += 1;
        out = format!("{name}__{n}");
    }
    out
}

/// The symbol of a function: its module (`main` when it names none), the type of a method and
/// its name, joined with `__`.
pub fn symbol(used: &mut HashSet<String>, qualified: &str, self_type: Option<&str>) -> String {
    let mut parts: Vec<String> = qualified.split("::").map(ident).collect();
    let name = parts.pop().unwrap_or_default();
    if parts.is_empty() {
        parts.push("main".into());
    }
    parts.extend(self_type.map(ident));
    parts.push(name);
    let s = parts.join("__");
    // `mz` starts the names of the runtime.
    let s = if s.starts_with("mz") || s.starts_with(|c: char| c.is_ascii_digit()) { format!("u_{s}") } else { s };
    unique(used, s)
}

/// A function as a backtrace names it: `store.insert`, `Shape.area`.
pub fn display(qualified: &str, self_type: Option<&str>) -> String {
    let mut parts: Vec<&str> = qualified.split("::").collect();
    let name = parts.pop().unwrap_or_default();
    parts.extend(self_type);
    parts.push(name);
    parts.join(".")
}

/// The name of the type a method is compiled for, from the substitutions of its instance.
pub fn self_type(tyenv: &[(String, Ty)]) -> Option<String> {
    tyenv.iter().find(|(k, _)| k == "Self").map(|(_, t)| match t {
        Ty::Named(n, _) => n.clone(),
        t => format!("{t:?}").split(['(', ' ']).next().unwrap_or_default().to_string(),
    })
}

/// The words that a variable cannot be in C: keywords, lower-case macros of the system headers
/// and the functions of the C library that generated code calls.
const TAKEN: &[&str] = &[
    "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else", "enum", "extern", "float", "for", "goto", "if", "inline", "int", "long", "register", "restrict", "return",
    "short", "signed", "sizeof", "static", "struct", "switch", "typedef", "union", "unsigned", "void", "volatile", "while", "asm", "typeof", "bool", "true", "false", "offsetof", "errno", "h_errno",
    "stdin", "stdout", "stderr", "unix", "linux", "complex", "imaginary", "noreturn", "alignas", "alignof", "math_errhandling", "setjmp", "longjmp", "fabs", "sqrt", "floor", "ceil", "round", "trunc",
    "fmod", "pow", "exp", "log", "memcpy", "memcmp", "memset", "memmove", "strlen", "strcmp", "snprintf", "free", "malloc", "realloc", "calloc", "abort", "exit", "isnan", "isinf", "isfinite", "signbit",
    "nan", "intptr_t", "uintptr_t", "int64_t", "uint64_t", "int32_t", "uint32_t", "int16_t", "uint16_t", "int8_t", "uint8_t", "size_t", "ret", "site", "self", "env", "done", "main",
];

/// The name of the C variable for the Mizan variable `name`; `foreign` are the C symbols the
/// program calls, which a variable must not hide.
pub fn variable(used: &mut HashSet<String>, name: &str, foreign: &HashSet<String>) -> String {
    let s = ident(name);
    // Names the generated code makes itself. Its temporaries start with `mz`, as the runtime does.
    let generated = s.strip_prefix('S').or_else(|| s.strip_prefix('L')).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let system = ["mz", "sb_", "st_", "si_", "sa_", "sin_", "tv_", "d_", "s6_"].iter().any(|p| s.starts_with(p));
    // Capitals and `_` begin the macros and types of C headers.
    let capital = !s.starts_with(|c: char| c.is_ascii_lowercase());
    let s = if TAKEN.contains(&s.as_str()) || generated || system || capital || foreign.contains(&s) { format!("{s}_") } else { s };
    let s = if s.starts_with("mz") || s.starts_with("__") { format!("v_{s}") } else { s };
    unique(used, s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_readable_and_distinct() {
        let mut used = HashSet::new();
        assert_eq!(symbol(&mut used, "app::store::insert", None), "app__store__insert");
        assert_eq!(symbol(&mut used, "area", Some("Shape")), "main__Shape__area");
        assert_eq!(symbol(&mut used, "area", Some("Shape")), "main__Shape__area__2");
        let (mut used, none) = (HashSet::new(), HashSet::new());
        assert_eq!(variable(&mut used, "total", &none), "total");
        assert_eq!(variable(&mut used, "total", &none), "total__2");
        assert_eq!(variable(&mut used, "int", &none), "int_");
        assert_eq!(variable(&mut used, "t12", &none), "t12");
        assert_eq!(variable(&mut used, "mz_t1", &none), "v_mz_t1_");
        assert_eq!(variable(&mut used, "old$x", &none), "old_x");
    }
}
