//! The C code behind `struct` and `callback` of `foreign` blocks (docs/ffi.md). The C compiler
//! lays out the structs and calls the trampolines, so these follow the target's own rules; the
//! interpreter does the same in `cmem.rs` and `callback.rs`.
//!
//! Each definition is guarded, so it may be written as often as something needs it.
use crate::{box_value, cstr, ident, range_check};
use mizan_check::ffi::CType;
use mizan_check::names::plain;
use mizan_syntax::ast::{CCallback, CStruct, MemKind};
use std::collections::HashSet;
use std::fmt::Write as _;

/// The most callback parameters of one foreign function, as in the interpreter.
pub(crate) const SLOTS: usize = 4;

/// The functions there are for each callback that lives for a call, as in the interpreter.
const POOL: usize = 256;

/// The C name of struct `s`. It stands for the C type and what is declared of it, so two modules
/// that declare one struct alike share the type, as a C function that both declare requires.
pub(crate) fn struct_name(s: &CStruct) -> String {
    // FNV-1a.
    let hash = shape(s).bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    format!("mz_cs_{hash:016x}")
}

fn shape(s: &CStruct) -> String {
    let mut out = s.c_name.clone();
    for f in &s.fields {
        let ty = f.nested.as_ref().map_or_else(|| CType::of(Some(&f.ty)).map_or("void *", CType::c_name).to_string(), |n| shape(n));
        let _ = write!(out, ";{ty}[{:?}]", f.len);
    }
    out
}

fn guarded(out: &mut String, name: &str, body: &str) {
    let _ = writeln!(out, "#ifndef MZ_HAVE_{name}\n#define MZ_HAVE_{name}\n{body}#endif");
}

/// `defs` without the guarded definitions that `seen` has already. The preprocessor would skip
/// them, but a build in several units takes the definitions apart and does not read the guards.
pub fn once_only(defs: &str, seen: &mut HashSet<String>) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for line in defs.lines() {
        if let Some(name) = line.strip_prefix("#ifndef MZ_HAVE_") {
            // A block that holds another, of a struct in a struct, comes after it.
            skipping = !seen.insert(name.to_string());
        }
        if !skipping {
            out.push_str(line);
            out.push('\n');
        }
        if line == "#endif" {
            skipping = false;
        }
    }
    out
}

/// The `typedef` of `s`, and before it those of the structs it holds.
pub(crate) fn define_struct(out: &mut String, s: &CStruct) {
    let mut body = String::from("typedef struct {\n");
    for (i, f) in s.fields.iter().enumerate() {
        let ty = match &f.nested {
            Some(n) => {
                define_struct(out, n);
                struct_name(n)
            }
            None => CType::of(Some(&f.ty)).map_or("void *", CType::c_name).to_string(),
        };
        let len = f.len.map_or_else(String::new, |n| format!("[{n}]"));
        let _ = writeln!(body, "    {ty} f{i}{len};");
    }
    let name = struct_name(s);
    let _ = writeln!(body, "}} {name};");
    guarded(out, &name, &body);
}

/// Static assertions that the header's type has the layout declared for `s`: its size, and the
/// offset, size, sort (integer, floating, pointer) and signedness of every field.
pub(crate) fn header_checks(s: &CStruct) -> String {
    let mut out = String::new();
    define_struct(&mut out, s);
    let (ours, theirs, name) = (struct_name(s), &s.c_name, plain(&s.name));
    let mut check = |test: String, what: String| {
        let _ = writeln!(out, "_Static_assert({test}, {});", cstr(&what));
    };
    check(format!("sizeof({theirs}) == sizeof({ours})"), format!("struct {name}: its size is not that of `{theirs}` in the header (a field is missing, extra or of another type)"));
    for (i, f) in s.fields.iter().enumerate() {
        let c = f.c_name.as_ref().unwrap_or(&f.name);
        let field = format!("struct {name}, field {}", f.name);
        let member = format!("(({theirs} *)0)->{c}");
        check(format!("__builtin_offsetof({theirs}, {c}) == __builtin_offsetof({ours}, f{i})"), format!("{field}: not at this offset in the header"));
        check(format!("sizeof({member}) == sizeof((({ours} *)0)->f{i})"), format!("{field}: not of this size in the header"));
        if f.nested.is_some() {
            continue;
        }
        let Some(k) = CType::of(Some(&f.ty)) else { continue };
        let one = if f.len.is_some() { format!("{member}[0]") } else { member };
        // The classes of `__builtin_classify_type`: integers 1 to 4, pointers 5, floating 8.
        let class = format!("__builtin_classify_type({one})");
        if k.is_float() {
            check(format!("{class} == 8"), format!("{field}: not a floating number in the header"));
        } else if k == CType::Ptr {
            check(format!("{class} == 5"), format!("{field}: not a pointer in the header"));
        } else {
            check(format!("{class} >= 1 && {class} <= 4"), format!("{field}: not an integer in the header"));
            let (signed, unsigned) = ("short: 1, int: 1, long: 1, long long: 1", "unsigned short: 1, unsigned int: 1, unsigned long: 1, unsigned long long: 1");
            let other = match k {
                CType::Int | CType::Long => Some((unsigned, "unsigned")),
                CType::UInt | CType::Size => Some((signed, "signed")),
                CType::Sized(ik) if ik.signed() => Some((unsigned, "unsigned")),
                CType::Sized(_) => Some((signed, "signed")),
                _ => None,
            };
            if let Some((types, sign)) = other {
                check(format!("!_Generic({one}, {types}, default: 0)"), format!("{field}: {sign} in the header"));
            }
        }
    }
    out
}

/// The code of one operation on the memory of struct `s`, into `code`. `arg(i)` is the argument
/// `i` of the generated foreign function: the pointer, an index for an array field, the value.
pub(crate) fn operate(defs: &mut String, code: &mut String, s: &CStruct, kind: MemKind, arg: &dyn Fn(usize) -> String, t: &str) {
    define_struct(defs, s);
    guarded(defs, "MZBUF", "typedef struct { void *p; size_t n; } MzBuf;\n");
    let ty = struct_name(s);
    let name = plain(&s.name);
    // The struct, then the (pointer, length) of the buffer that each field owns.
    let owned = format!("((sizeof({ty}) + 15) / 16 * 16)");
    let n = s.fields.len();
    if kind == MemKind::New {
        let oom = cstr(&format!("out of memory for a `{name}`"));
        let _ = writeln!(code, "void *mz_p = calloc(1, {owned} + {n} * sizeof(MzBuf));\nif (!mz_p) mz_panic(site, {oom});\n{t} = mz_int((int64_t)(intptr_t)mz_p);");
        return;
    }
    if kind == MemKind::Size {
        let _ = writeln!(code, "{t} = mz_int((int64_t)sizeof({ty}));");
        return;
    }
    let p = format!("(({ty} *)(intptr_t){}.u.i)", arg(0));
    if kind == MemKind::Free {
        let _ = writeln!(
            code,
            "char *mz_p = (char *){p};\nif (mz_p) {{\nMzBuf *mz_b = (MzBuf *)(mz_p + {owned});\nfor (size_t mz_i = 0; mz_i < {n}; mz_i++) free(mz_b[mz_i].p);\nfree(mz_p);\n}}\n{t} = MZ_UNIT;"
        );
        return;
    }
    let (MemKind::Get(i) | MemKind::Set(i) | MemKind::Addr(i) | MemKind::SetBytes(i) | MemKind::SetBuffer(i) | MemKind::Buffer(i)) = kind else { return };
    let f = &s.fields[i];
    let what = format!("`{name}.{}`", f.name);
    let _ = writeln!(code, "{ty} *mz_p = {p};\nif (!mz_p) mz_panic(site, {});", cstr(&format!("{what} of a null pointer")));
    let mut field = format!("mz_p->f{i}");
    let mut next = 1;
    if let Some(len) = f.len {
        let x = format!("{}.u.i", arg(1));
        let out = cstr(&format!("index %lld out of bounds for {what} (length {len})"));
        let _ = writeln!(code, "if ({x} < 0 || (uint64_t){x} >= {len}u) mz_panicf(site, {out}, (long long){x});");
        field = format!("{field}[{x}]");
        next = 2;
    }
    let k = CType::of(Some(&f.ty)).unwrap_or(CType::Unit);
    match kind {
        MemKind::Addr(_) => {
            let _ = writeln!(code, "{t} = mz_int((int64_t)(intptr_t)&{field});");
        }
        MemKind::Get(_) => {
            box_value(code, k, &field, "mz_v", &what);
            let _ = writeln!(code, "{t} = mz_v;");
        }
        MemKind::Set(_) => {
            let v = arg(next);
            if k.is_integer() {
                range_check(code, k, &format!("{v}.u.i"), &format!("the value for {what}"), false);
            }
            let value = match k {
                CType::Float => format!("(float){v}.u.f"),
                CType::Double => format!("{v}.u.f"),
                CType::Ptr => format!("(void *)(intptr_t){v}.u.i"),
                _ => format!("({}){v}.u.i", k.c_name()),
            };
            let _ = writeln!(code, "{field} = {value};\n{t} = MZ_UNIT;");
        }
        MemKind::SetBytes(_) | MemKind::SetBuffer(_) => {
            let v = arg(1);
            if matches!(kind, MemKind::SetBytes(_)) {
                let _ = writeln!(code, "size_t mz_n = (size_t)BYT({v})->len;");
            } else {
                let negative = cstr(&format!("a buffer for {what} cannot have %lld bytes"));
                let _ = writeln!(code, "if ({v}.u.i < 0) mz_panicf(site, {negative}, (long long){v}.u.i);\nsize_t mz_n = (size_t){v}.u.i;");
            }
            let oom = cstr(&format!("out of memory for a buffer of %llu bytes for {what}"));
            let _ = writeln!(code, "void *mz_new = calloc(1, mz_n ? mz_n : 1);\nif (!mz_new) mz_panicf(site, {oom}, (unsigned long long)mz_n);");
            if matches!(kind, MemKind::SetBytes(_)) {
                let _ = writeln!(code, "if (mz_n) memcpy(mz_new, BYT({v})->p, mz_n);");
            }
            let _ = writeln!(
                code,
                "MzBuf *mz_b = (MzBuf *)((char *)mz_p + {owned}) + {i};\nfree(mz_b->p);\nmz_b->p = mz_new;\nmz_b->n = mz_n;\n{field} = mz_new;\n{t} = MZ_UNIT;"
            );
        }
        MemKind::Buffer(_) => {
            let v = format!("{}.u.i", arg(1));
            let short = cstr(&format!("`{name}.{}_bytes` asks for %lld bytes, but the buffer that the struct owns for it has %llu", f.name));
            let _ = writeln!(
                code,
                "MzBuf *mz_b = (MzBuf *)((char *)mz_p + {owned}) + {i};\nif ({v} < 0 || (uint64_t){v} > mz_b->n) mz_panicf(site, {short}, (long long){v}, (unsigned long long)mz_b->n);\n{t} = mz_int((int64_t)(intptr_t)mz_b->p);"
            );
        }
        _ => {}
    }
}

fn param_types(c: &CCallback) -> Vec<CType> {
    c.params.iter().map(|p| CType::of(Some(&p.ty)).unwrap_or(CType::Ptr)).collect()
}

fn result_type(c: &CCallback) -> CType {
    c.ret.as_ref().and_then(|t| CType::of(Some(t))).unwrap_or(CType::Unit)
}

/// The type of a pointer to the C function of callback `c`, with `name` as what is declared.
pub(crate) fn pointer_type(c: &CCallback, name: &str) -> String {
    let ps: Vec<&str> = param_types(c).into_iter().map(CType::c_name).collect();
    let ps = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
    format!("{} (*{name})({ps})", result_type(c).c_name())
}

/// The body of a trampoline for callback `c`: box what C passed, call the closure `closure` and
/// give back its result. A panic is kept for `mz_cb_raise`, because it may not leave through C
/// frames; after one, callbacks return zero without running.
fn trampoline_body(c: &CCallback, closure: &str, site: &str) -> String {
    let name = plain(&c.name);
    let ret = result_type(c);
    let state = c.user_data.as_ref().filter(|u| u.0.is_none()).map(|u| u.1.as_str());
    let mut b = String::new();
    if ret != CType::Unit {
        let _ = writeln!(b, "    {} mz_r = 0;", ret.c_name());
    }
    let back = if ret == CType::Unit { "return;" } else { "return mz_r;" };
    let _ = writeln!(b, "    if (mz_cb_panic) {back}\n    MzCatch mz_c;\n    mz_catch_push(&mz_c);\n    if (!setjmp(mz_c.jb)) {{\n    const char *site = {site};");
    let mut n = 0;
    let mut code = String::new();
    for (i, (p, k)) in c.params.iter().zip(param_types(c)).enumerate() {
        if Some(p.name.as_str()) == state {
            continue;
        }
        box_value(&mut code, k, &format!("a{i}"), &format!("mz_a{n}"), &format!("parameter `{}` of callback `{name}`: C", p.name));
        n += 1;
    }
    b += &code;
    let args: Vec<String> = (0..n).map(|i| format!("mz_a{i}")).collect();
    if n == 0 {
        let _ = writeln!(b, "    V mz_x = mz_call({closure}, NULL, site);");
    } else {
        let _ = writeln!(b, "    V mz_as[] = {{{}}};\n    V mz_x = mz_call({closure}, mz_as, site);", args.join(", "));
    }
    if ret != CType::Unit {
        let who = format!("the result of callback `{name}`");
        if ret.is_float() {
            let _ = writeln!(b, "    mz_r = ({})mz_x.u.f;", ret.c_name());
        } else {
            if ret.is_integer() {
                range_check(&mut b, ret, "mz_x.u.i", &who, false);
            }
            let cast = if ret == CType::Ptr { "(void *)(intptr_t)" } else { "" };
            let _ = writeln!(b, "    mz_r = {cast}mz_x.u.i;");
        }
    }
    let _ = writeln!(b, "    mz_drop(mz_x);\n    mz_catch_pop(&mz_c);\n    }} else {{\n    mz_cb_panic = mz_caught;\n    }}\n    {back}");
    b
}

fn signature(c: &CCallback) -> String {
    let ps: Vec<String> = param_types(c).into_iter().enumerate().map(|(i, k)| format!("{} a{i}", k.c_name())).collect();
    if ps.is_empty() { "void".to_string() } else { ps.join(", ") }
}

/// The functions that C can be given for a callback that lives only for its foreign call, and
/// what a call needs to take one of them: `table[k]` finds its closure in `slots[k]`, and `pick`
/// gives a `k` that no running call holds.
pub(crate) struct Pool {
    pub table: String,
    pub slots: String,
    pub pick: String,
}

/// Every call takes the next function of the pool, so that one which C kept from an earlier call
/// finds its own slot off and ends the program, instead of running the closure of a later call.
pub(crate) fn during(defs: &mut String, c: &CCallback) -> Pool {
    let id = ident(&c.name);
    let pool = Pool { table: format!("mz_cbt_{id}"), slots: format!("mz_cbs_{id}"), pick: format!("mz_cbp_{id}") };
    let Pool { table, slots, pick } = &pool;
    guarded(defs, "MZSLOT", "typedef struct { V f; const char *site; int on; } MzSlot;\n");
    let ret = result_type(c).c_name();
    let params = signature(c);
    let args: String = (0..c.params.len()).map(|i| format!(", a{i}")).collect();
    let back = if result_type(c) == CType::Unit { "" } else { "return " };
    let rest = if c.params.is_empty() { String::new() } else { format!(", {params}") };
    let mut body = format!(
        "static _Thread_local MzSlot {slots}[{POOL}];\nstatic _Thread_local unsigned mz_cbn_{id};\nstatic {ret} mz_cbb_{id}(MzSlot *mz_s{rest}) {{\n    if (!mz_s->on) mz_cb_lost();\n{}}}\n",
        trampoline_body(c, "mz_s->f", "mz_s->site")
    );
    for k in 0..POOL {
        let _ = writeln!(body, "static {ret} mz_cb_{id}_{k}({params}) {{ {back}mz_cbb_{id}(&{slots}[{k}]{args}); }}");
    }
    let names: Vec<String> = (0..POOL).map(|k| format!("mz_cb_{id}_{k}")).collect();
    let declared: Vec<&str> = param_types(c).into_iter().map(CType::c_name).collect();
    let declared = if declared.is_empty() { "void".to_string() } else { declared.join(", ") };
    // Through a `typedef`, so that a build in several units can read the table's name.
    let _ = writeln!(body, "typedef {ret} (*mz_cbf_{id})({declared});\nstatic mz_cbf_{id} const {table}[{POOL}] = {{{}}};", names.join(", "));
    let _ = writeln!(
        body,
        "static unsigned {pick}(const char *site) {{\n    for (unsigned mz_i = 0; mz_i < {POOL}; mz_i++) {{\n        unsigned k = mz_cbn_{id}++ % {POOL};\n        if (!{slots}[k].on) return k;\n    }}\n    mz_panic(site, {});\n}}",
        cstr(&format!("more than {POOL} foreign calls with a `{}` callback inside one another", plain(&c.name)))
    );
    guarded(defs, table, &body);
    pool
}

/// The function that C calls for a kept callback, which finds its closure from the `void *`.
pub(crate) fn kept(defs: &mut String, c: &CCallback) -> String {
    let id = ident(&c.name);
    let tramp = format!("mz_cbk_{id}");
    guarded(defs, "MZKEPT", "typedef struct { V f; const char *site; } MzKept;\n");
    let mut decl = String::new();
    let (getter, x) = c.user_data.clone().unwrap_or((None, String::new()));
    let at = c.params.iter().position(|p| p.name == x).unwrap_or(0);
    let state = match &getter {
        Some(sym) => {
            let alias = format!("mz_ffig_{}", ident(sym));
            let _ = writeln!(decl, "void *{alias}(void *) __asm__(MZ_SYM({}));", cstr(sym));
            format!("{alias}(a{at})")
        }
        None => format!("a{at}"),
    };
    let body = format!(
        "{decl}static {} {tramp}({}) {{\n    MzKept *mz_k = (MzKept *){state};\n    if (!mz_k) mz_cb_lost();\n{}}}\n",
        result_type(c).c_name(),
        signature(c),
        trampoline_body(c, "mz_k->f", "mz_k->site")
    );
    guarded(defs, &tramp, &body);
    tramp
}

/// `Name.keep(closure)` and the release of what it made.
pub(crate) fn keep(defs: &mut String, code: &mut String, arg: &dyn Fn(usize) -> String, t: &str, release: bool) {
    guarded(defs, "MZKEPT", "typedef struct { V f; const char *site; } MzKept;\n");
    let a = arg(0);
    if release {
        let _ = writeln!(code, "MzKept *mz_k = (MzKept *)(intptr_t){a}.u.i;\nif (mz_k) {{ mz_drop(mz_k->f); free(mz_k); }}\n{t} = MZ_UNIT;");
    } else {
        // C may call from the task that the resource moves to.
        let _ = writeln!(code, "MzKept *mz_k = (MzKept *)calloc(1, sizeof *mz_k);\nif (!mz_k) mz_panic(site, \"out of memory for a callback\");\nmz_k->f = mz_dup({a});\nmz_share(mz_k->f);\nmz_k->site = site;\n{t} = mz_int((int64_t)(intptr_t)mz_k);");
    }
}
