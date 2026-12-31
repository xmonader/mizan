//! LLVM backend for Mizan.
//!
//! A type-checked program (after ghost erasure) is translated directly to one textual LLVM IR
//! module. The IR keeps statically known `Int`, `Float64` and `Bool` values unboxed (`i64`,
//! `double`, `i1`; checked arithmetic through `llvm.s*.with.overflow`), and everything else in
//! the native runtime's 16-byte tagged value (`%V = { i32, i64 }`), manipulated only through
//! the pointer-taking wrappers in `shim.c`. The runtime itself (`runtime.c`, `std.c`, `conc.c`
//! from `mizan-codegen-c`) is compiled by clang and linked, so value layout, reference counting,
//! copy on write, panic text and the task scheduler are the C backend's, byte for byte.
//!
//! Generics are monomorphized as in the C backend. Constructs this backend does not handle yet
//! are rejected with an `M1300`-range diagnostic, never compiled to wrong code.
use mizan_check::names::plain;
use mizan_check::{CheckOutput, ConvMode, IntKind, Res, Ty};
use mizan_codegen_c::{conv_code, literal_bytes, BUILTINS_MUT, RUNTIME, STATIC_BUILTINS};
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, SourceMap, Span};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

/// The pointer-based bridge between the IR and the C runtime.
pub const SHIM: &str = include_str!("shim.c");

/// A compiled program: the LLVM IR module and the C translation unit (runtime, bridge,
/// descriptor tables) it is linked with.
pub struct Program {
    pub ll: String,
    pub c: String,
}

/// Compile checked, ghost-erased modules to LLVM IR plus its runtime translation unit.
pub fn compile(mods: &[Module], info: &CheckOutput, sm: &SourceMap) -> Result<Program, Vec<Diagnostic>> {
    compile_for(mods, info, sm, false)
}

/// [`compile`] with DWARF metadata, so that a debugger shows the Mizan source.
pub fn compile_debug(mods: &[Module], info: &CheckOutput, sm: &SourceMap) -> Result<Program, Vec<Diagnostic>> {
    compile_for(mods, info, sm, true)
}

fn compile_for(mods: &[Module], info: &CheckOutput, sm: &SourceMap, debug: bool) -> Result<Program, Vec<Diagnostic>> {
    let mut g = Gen::new(mods, info, sm);
    g.dbg = debug.then(debug::Debug::new);
    let Some(main) = g.fns.get("main").copied() else {
        return Err(vec![Diagnostic::new("M0801", Span::default(), "the program has no `main` function")]);
    };
    g.run(main);
    if !g.diags.is_empty() {
        let mut seen = std::collections::HashSet::new();
        g.diags.retain(|d| seen.insert((d.code, d.span, d.message.clone())));
        return Err(g.diags);
    }
    Ok(g.finish())
}

/// Compile a library (`mizan build --backend llvm --lib`): every `@export("C")` function becomes
/// a C-ABI symbol defined in the IR. Returns the program (its runtime unit is built with
/// `MZ_LIB`) and the C header declaring the exports, the same header as the C backend's.
pub fn compile_lib(mods: &[Module], info: &CheckOutput, sm: &SourceMap) -> Result<(Program, String), Vec<Diagnostic>> {
    let exports: Vec<&FnDecl> = mods
        .iter()
        .flat_map(|m| &m.items)
        .filter_map(|it| match &it.kind {
            ItemKind::Fn(f) if f.export.is_some() => Some(f),
            _ => None,
        })
        .collect();
    if exports.is_empty() {
        return Err(vec![Diagnostic::new("M1010", Span::default(), "the library exports nothing: mark public functions with `@export(\"C\")`")]);
    }
    let mut g = Gen::new(mods, info, sm);
    g.lib = true;
    let header = g.run_lib(&exports);
    if g.uses_tls {
        g.diags.push(Diagnostic::new("M1304", Span::default(), "TLS (`std.tls`, `https://`) is not supported in `--lib` builds"));
    }
    if !g.diags.is_empty() {
        let mut seen = std::collections::HashSet::new();
        g.diags.retain(|d| seen.insert((d.code, d.span, d.message.clone())));
        return Err(g.diags);
    }
    let mut p = g.finish();
    p.c = format!("#include <stdbool.h>\n#define MZ_LIB 1\n{}", p.c);
    Ok((p, header))
}

/// Build `p` (from [`compile_lib`]) into the static library `out`; above `-O0` every symbol but
/// the exports is internalized before optimisation.
pub fn build_static_lib(p: &Program, out: &Path, opt: u8, exports: &[String]) -> Result<(), String> {
    if !ABI_SUPPORTED {
        return Err(ABI_REFUSAL.into());
    }
    let (clang, optt, link) = (tool("MIZAN_CLANG", "clang"), tool("MIZAN_OPT", "opt"), tool("MIZAN_LLVM_LINK", "llvm-link"));
    let ll = out.with_extension("mz.ll");
    let c = out.with_extension("rt.c");
    let rt = out.with_extension("rt.ll");
    let bc = out.with_extension("mz.bc");
    let (o1, o2) = (out.with_extension("mz.o"), out.with_extension("rt.o"));
    let _parts = [&ll, &c, &rt, &bc, &o1, &o2].map(|f| mizan_codegen_c::Temp::new(f.clone()));
    let module = format!("{}{}", target_header(&clang)?, p.ll);
    std::fs::write(&ll, module).map_err(|e| format!("cannot write {}: {e}", ll.display()))?;
    std::fs::write(&c, &p.c).map_err(|e| format!("cannot write {}: {e}", c.display()))?;
    let o = format!("-O{opt}");
    let r = (|| {
        let mut objs = vec![o1.clone()];
        if opt == 0 {
            run(Command::new(&clang).args(["-c", "-O0", "-w", "-o"]).arg(&o1).arg(&ll), &clang)?;
            run(Command::new(&clang).args(["-c", "-O0", "-w", "-std=c11", "-ffp-contract=off", "-o"]).arg(&o2).arg(&c), &clang)?;
            objs.push(o2.clone());
        } else {
            run(Command::new(&clang).args(["-S", "-emit-llvm", &o, "-w", "-std=c11", "-ffp-contract=off", "-o"]).arg(&rt).arg(&c), &clang)?;
            run(Command::new(&link).arg(&ll).arg(&rt).arg("-o").arg(&bc), &link)?;
            let keep = format!("-internalize-public-api-list={}", exports.join(","));
            run(Command::new(&optt).arg(format!("-passes=internalize,default<O{opt}>")).arg(&keep).arg(&bc).arg("-o").arg(&bc), &optt)?;
            run(Command::new(&clang).args(["-c", &o, "-o"]).arg(&o1).arg(&bc), &clang)?;
        }
        let _ = std::fs::remove_file(out);
        run(Command::new("ar").arg("rcs").arg(out).args(&objs), "ar")
    })();
    r
}

fn tool(var: &str, default: &str) -> String {
    std::env::var(var).ok().filter(|s| !s.is_empty()).unwrap_or_else(|| default.to_string())
}

/// Does this host's C calling convention match the bridge's by-value lowering of a `V`
/// (`{i64, i64}` returned in two registers, two `i64` arguments; see `shim.c`)? True for the SysV
/// x86-64 and AAPCS64 conventions (Linux, macOS, the BSDs); false on Windows, which passes a
/// 16-byte struct by reference.
pub const ABI_SUPPORTED: bool = cfg!(all(not(windows), any(target_arch = "x86_64", target_arch = "aarch64")));
const ABI_REFUSAL: &str = "the LLVM backend needs the SysV x86-64 or AAPCS64 C calling convention (Linux, macOS, the BSDs on x86-64 or AArch64); use the C backend here";

/// Are `clang`, `opt` and `llvm-link` available (`MIZAN_CLANG`, `MIZAN_OPT`, `MIZAN_LLVM_LINK`),
/// on a host whose C convention the bridge supports ([`ABI_SUPPORTED`])?
pub fn tools_available() -> bool {
    ABI_SUPPORTED
        && [tool("MIZAN_CLANG", "clang"), tool("MIZAN_OPT", "opt"), tool("MIZAN_LLVM_LINK", "llvm-link")]
            .iter()
            .all(|t| Command::new(t).arg("--version").output().is_ok_and(|o| o.status.success()))
}

/// The `target datalayout` and `target triple` lines clang uses by default (for the host, or for
/// the target a `MIZAN_CLANG` wrapper selects), read from the IR it emits for an empty C file.
/// The generated module carries them, so `opt` and `llvm-link` see the same layout as the
/// runtime clang compiles.
fn target_header(clang: &str) -> Result<String, String> {
    let o = Command::new(clang)
        .args(["-S", "-emit-llvm", "-x", "c", "-o", "-", "-"])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run `{clang}`: {e}"))?;
    if !o.status.success() {
        return Err(format!("`{clang}` failed:\n{}", String::from_utf8_lossy(&o.stderr)));
    }
    let ir = String::from_utf8_lossy(&o.stdout);
    let mut h = String::new();
    for l in ir.lines().filter(|l| l.starts_with("target datalayout") || l.starts_with("target triple")) {
        h.push_str(l);
        h.push('\n');
    }
    Ok(h)
}

fn run(cmd: &mut Command, what: &str) -> Result<(), String> {
    let o = cmd.output().map_err(|e| format!("cannot run `{what}`: {e}"))?;
    if !o.status.success() {
        return Err(format!("`{what}` failed:\n{}", String::from_utf8_lossy(&o.stderr)));
    }
    Ok(())
}

/// Build `p` into the executable `out` at optimisation level `opt` (0-3). `-O0` is the
/// development build of the C backend (`mizan_codegen_c::build_dev`); above it the runtime is lowered to IR, linked
/// with the program by `llvm-link` and optimised as one module by `opt`, so the bridge
/// wrappers inline into the program.
pub fn build_executable(p: &Program, out: &Path, opt: u8, libs: &[String], debuggable: bool) -> Result<(), String> {
    if !ABI_SUPPORTED {
        return Err(ABI_REFUSAL.into());
    }
    let (clang, optt, link) = (tool("MIZAN_CLANG", "clang"), tool("MIZAN_OPT", "opt"), tool("MIZAN_LLVM_LINK", "llvm-link"));
    let module = format!("{}{}", target_header(&clang)?, p.ll);
    if opt == 0 {
        return mizan_codegen_c::build_dev(&p.c, Some(&module), out, &clang, libs, debuggable);
    }
    let dir = mizan_codegen_c::BuildDir::new()?;
    let ll = out.with_extension("mz.ll");
    let c = out.with_extension("rt.c");
    let rt = out.with_extension("rt.ll");
    let bc = out.with_extension("mz.bc");
    let _parts = [&ll, &c, &rt, &bc].map(|f| mizan_codegen_c::Temp::new(f.clone()));
    std::fs::write(&ll, module).map_err(|e| format!("cannot write {}: {e}", ll.display()))?;
    std::fs::write(&c, &p.c).map_err(|e| format!("cannot write {}: {e}", c.display()))?;
    let o = format!("-O{opt}");
    let mut fin = Command::new(&clang);
    let r = (|| {
        run(Command::new(&clang).args(["-S", "-emit-llvm", &o, "-w", "-std=c11", "-ffp-contract=off", "-o"]).arg(&rt).arg(&c), &clang)?;
        run(Command::new(&link).arg(&ll).arg(&rt).arg("-o").arg(&bc), &link)?;
        run(Command::new(&optt).arg(&o).arg(&bc).arg("-o").arg(&bc), &optt)?;
        fin.arg(&o).arg("-o").arg(out).arg(&bc);
        if mizan_codegen_c::uses_tls(&p.c) {
            fin.args(mizan_codegen_c::tls_link_args(dir.path())?);
        }
        for l in libs {
            fin.arg(mizan_codegen_c::link_arg(&clang, l));
        }
        fin.arg("-lm").arg("-lpthread");
        run(&mut fin, &clang)
    })();
    r
}

/// How a value is held: unboxed `i64`/`double`/`i1`, a sized integer at its own width
/// (`i8` .. `i64`, docs/integers.md), or a pointer to a `%V`.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Rep {
    I,
    F,
    B,
    S(IntKind),
    P,
}

impl Rep {
    fn ll(self) -> &'static str {
        match self {
            Rep::I => "i64",
            Rep::F => "double",
            Rep::B => "i1",
            Rep::S(k) => iw(k),
            Rep::P => "ptr",
        }
    }
}

/// The IR integer type of a sized integer.
fn iw(k: IntKind) -> &'static str {
    match k.bits() {
        8 => "i8",
        16 => "i16",
        32 => "i32",
        _ => "i64",
    }
}

/// The runtime tag of a sized integer (`T_I8` .. `T_U64` in runtime.c).
fn sized_tag(k: IntKind) -> usize {
    21 + k.index()
}

/// The IR constant for value `v` of sized type `k`: its bit pattern read as signed.
fn sized_const(k: IntKind, v: i128) -> String {
    let b = k.bits();
    let m = 1i128 << b;
    let r = v.rem_euclid(m);
    (if r >= m / 2 { r - m } else { r }).to_string()
}

/// A value of representation `rep` held in IR register `x`.
fn val_of(rep: Rep, x: String) -> Val {
    match rep {
        Rep::I => Val::I(x),
        Rep::F => Val::F(x),
        Rep::S(k) => Val::S(k, x),
        _ => Val::B(x),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum K {
    /// This code owns a reference and must consume or drop it.
    Own,
    /// Borrowed from a variable or object that outlives the use.
    Bor,
    /// A boxed scalar or unit: no reference count.
    Imm,
}

#[derive(Clone)]
enum Val {
    I(String),
    F(String),
    B(String),
    S(IntKind, String),
    /// Pointer to a `%V`.
    P(String, K),
}

/// A variable: an `alloca` (or a pointer to the caller's `%V` for `inout`) and its representation.
#[derive(Clone)]
struct Slot {
    ptr: String,
    rep: Rep,
}

enum PSeg {
    Field(usize),
    Tup(usize),
    Key(Val),
}

struct Place {
    /// The place expression (the key of `Annotations::recheck`).
    id: NodeId,
    root: Slot,
    segs: Vec<PSeg>,
    /// The type of the root and of the place after each segment, where known.
    tys: Vec<Option<Ty>>,
}

/// What a loop hands to its body: an element, or the key and value of a map entry.
enum Elem {
    Val(Val),
    Entry(Val, Val),
}

enum ArgSlot {
    Val(Val),
    Place(Place),
}

#[derive(Clone)]
struct Lp {
    brk: String,
    cont: String,
    val: Option<Slot>,
}

#[derive(Clone)]
struct Sig {
    params: Vec<Rep>,
    ret: Rep,
}

type Job<'a> = (&'a FnDecl, Vec<(String, Ty)>, String);

/// What a scope of owned resources is, for the jumps that leave it (as in the C backend).
#[derive(Clone, Copy, PartialEq)]
enum RK {
    Block,
    /// A loop: `break` and `continue` drop the scopes inside it.
    Loop,
    /// A function, closure or `scope` body: `return` and `?` drop the scopes inside it.
    Boundary,
    /// Temporaries that an expression holds while a later part of it runs.
    Temp,
}

#[derive(Default)]
struct Fx {
    /// Scopes of variables that own resources (docs/resources.md), innermost last: the slots.
    rs: Vec<(RK, Vec<String>)>,
    body: String,
    decls: String,
    env: Vec<(String, Slot)>,
    owned: Vec<String>,
    /// Set while binding a pattern whose value outlives the variables: they borrow from it.
    lend: bool,
    /// The variables that borrow (parameters, pattern bindings), which nothing moves out of.
    borrowed: Vec<String>,
    scope: Vec<String>,
    loops: Vec<Lp>,
    tyenv: Vec<(String, Ty)>,
    in_old: bool,
    /// Compiling a built-in written in Mizan.
    core: bool,
    ret: Option<(Slot, String)>,
    ret_slot: Option<Slot>,
    dead: bool,
    /// The scrutinee of the `match` being compiled and its variant name, read once.
    match_id: Option<(String, String)>,
    /// The variable names taken in the function, and its symbol, which its closures are named after.
    used: std::collections::HashSet<String>,
    symbol: String,
    /// The function as a backtrace names it.
    display: String,
    /// The function's debug subprogram and where the code being written comes from.
    sp: Option<usize>,
    at: Option<Span>,
}

struct Gen<'a> {
    dbg: Option<debug::Debug>,
    /// The symbols of the functions so far, and the C symbols of `foreign` blocks.
    symbols: std::collections::HashSet<String>,
    foreign_names: std::collections::HashSet<String>,
    info: &'a CheckOutput,
    sm: &'a SourceMap,
    fns: HashMap<&'a str, &'a FnDecl>,
    impls: HashMap<(String, String), HashMap<&'a str, &'a FnDecl>>,
    /// The impl each method belongs to, for the parameters of a generic impl.
    impl_of: HashMap<usize, &'a ImplDecl>,
    records: HashMap<&'a str, &'a RecordDecl>,
    aliases: HashMap<&'a str, &'a AliasDecl>,
    variants: HashMap<(String, String), Vec<String>>,
    fids: HashMap<String, usize>,
    fnames: Vec<String>,
    /// Where each field of each variant sits, by (variant, field) name; `None` when two enums
    /// put it in different places.
    field_places: HashMap<(String, String), Option<usize>>,
    /// The descriptors of the variants with one field, for `mz_dtab`.
    singles: Vec<String>,
    vids: HashMap<String, usize>,
    descs: HashMap<String, usize>,
    desc_names: Vec<String>,
    descs_c: String,
    c_init: String,
    c_shims: String,
    // The guarded definitions of foreign calls that `c_shims` has.
    ffi_defs: std::collections::HashSet<String>,
    shims_done: BTreeSet<String>,
    decls: BTreeSet<String>,
    sites: HashMap<Span, String>,
    strs: HashMap<String, String>,
    globals: String,
    kstrs: HashMap<String, usize>,
    kstrs_v: Vec<String>,
    kbytes: HashMap<Vec<u8>, usize>,
    /// Variants without fields used: `@E{n}` holds the one object of each.
    variant0: BTreeSet<usize>,
    init: String,
    bodies: String,
    insts: HashMap<String, String>,
    sigs: HashMap<String, Sig>,
    queue: Vec<Job<'a>>,
    fvs: HashMap<String, String>,
    refines: HashMap<String, String>,
    actors: HashMap<&'a str, &'a ActorDecl>,
    actor_ids: HashMap<String, usize>,
    n: usize,
    fx: Fx,
    diags: Vec<Diagnostic>,
    /// Trait declarations, vtables (`trait|type`), `dyn` dispatch thunks (`trait.method`) and
    /// vtable entries already emitted.
    traits: HashMap<&'a str, &'a TraitDecl>,
    vtables: HashMap<String, String>,
    thunks: HashMap<String, String>,
    dyn_entries: BTreeSet<String>,
    /// A TLS built-in was compiled: the runtime unit links the TLS library.
    uses_tls: bool,
    /// Compiling a `--lib` build.
    lib: bool,
}

mod debug;
mod dynobj;

/// The interpreter's `free_idents`: names whose values a failed contract reports.
fn free_idents(e: &Expr, out: &mut Vec<String>) {
    let push = |n: &str, out: &mut Vec<String>| {
        if !out.iter().any(|x| x == n) {
            out.push(n.to_string())
        }
    };
    match &e.kind {
        ExprKind::Ident(n) => push(n, out),
        ExprKind::Unary(_, x) | ExprKind::Try(x) => free_idents(x, out),
        ExprKind::Binary(_, a, b) | ExprKind::Range { lo: a, hi: b, .. } | ExprKind::Index { recv: a, index: b } => {
            free_idents(a, out);
            free_idents(b, out);
        }
        ExprKind::Call { callee, args, .. } => {
            free_idents(callee, out);
            args.iter().for_each(|a| free_idents(&a.value, out));
        }
        ExprKind::MethodCall { recv, args, .. } => {
            free_idents(recv, out);
            args.iter().for_each(|a| free_idents(&a.value, out));
        }
        ExprKind::Field { recv, .. } => free_idents(recv, out),
        ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter().for_each(|x| free_idents(x, out)),
        ExprKind::If { cond, then, els } => {
            free_idents(cond, out);
            free_idents(then, out);
            if let Some(e) = els {
                free_idents(e, out);
            }
        }
        ExprKind::Quant { iter, .. } => free_idents(iter, out),
        ExprKind::Block(ss) => {
            for s in ss {
                if let StmtKind::Expr(x) = &s.kind {
                    free_idents(x, out)
                }
            }
        }
        _ => {}
    }
}

fn ident(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect()
}

fn cstr(s: &str) -> String {
    let mut o = String::from("\"");
    for b in s.bytes() {
        match b {
            b'"' => o.push_str("\\\""),
            b'\\' => o.push_str("\\\\"),
            b'\n' => o.push_str("\\n"),
            b'?' => o.push_str("\\?"),
            0x20..=0x7e => o.push(b as char),
            _ => {
                let _ = write!(o, "\\{:03o}", b);
            }
        }
    }
    o.push('"');
    o
}

fn type_key(t: &Ty) -> Option<String> {
    Some(match t {
        Ty::Int => "Int".into(),
        Ty::Sized(k) => k.name().into(),
        Ty::Float => "Float64".into(),
        Ty::Bool => "Bool".into(),
        Ty::Str => "String".into(),
        Ty::Unit => "Unit".into(),
        Ty::Duration => "Duration".into(),
        Ty::Range => "Range".into(),
        Ty::List(_) => "List".into(),
        Ty::Map(..) => "Map".into(),
        Ty::Option(_) => "Option".into(),
        Ty::Result(..) => "Result".into(),
        Ty::Named(n, _) => n.clone(),
        _ => return None,
    })
}

fn is_scalar(t: &Ty) -> bool {
    matches!(t, Ty::Int | Ty::Sized(_) | Ty::Float | Ty::Bool | Ty::Unit | Ty::Duration | Ty::Never)
}

fn opcode(op: BinOp) -> i32 {
    match op {
        BinOp::Add => 0,
        BinOp::Sub => 1,
        BinOp::Mul => 2,
        BinOp::Div => 3,
        BinOp::Rem => 4,
        BinOp::AddWrap => 5,
        BinOp::SubWrap => 6,
        BinOp::AddSat => 8,
        BinOp::SubSat => 9,
        BinOp::MulSat => 10,
        _ => 7,
    }
}

const DECLS: &str = "declare void @mzl_dup(ptr)
declare void @mzl_drop(ptr)
declare void @mzl_rdrop(ptr, ptr)
declare void @mzl_own(ptr, ptr)
declare void @mzl_disown(i64)
declare void @mzl_enter(ptr, ptr, ptr)
declare void @mzl_leave()
declare void @mzl_kstr(ptr, ptr, i64)
declare void @mzl_kbytes(ptr, ptr, i64)
declare ptr @mzl_sb_new()
declare void @mzl_sb_put(ptr, ptr, i64)
declare void @mzl_sb_show(ptr, ptr)
declare void @mzl_sb_done(ptr, ptr)
declare void @mzl_vec_from(ptr, i32, ptr, i64)
declare void @mzl_neg(ptr, ptr, ptr)
declare void @mzl_arith(ptr, i32, ptr, ptr, ptr)
declare void @mzl_panic(ptr, ptr) #1
declare void @mzl_append(ptr, ptr)
declare void @mzl_ovf(i32, i64, i64, ptr) #1
declare void @mzl_divzero(i32, i64, ptr) #1
declare i32 @mzl_eq(ptr, ptr)
declare i32 @mzl_cmpop(i32, ptr, ptr)
declare void @mzl_range(ptr, ptr, ptr, i32, ptr)
declare void @mzl_index(ptr, ptr, ptr, ptr)
declare void @mzl_index_nc(ptr, ptr, ptr)
declare void @mzl_field(ptr, ptr, i32, ptr)
declare void @mzl_tup(ptr, ptr, i64, ptr)
declare void @mzl_prop(ptr, ptr, ptr, ptr)
declare ptr @mzl_mut_field(ptr, i32, ptr)
declare ptr @mzl_mut_tup(ptr, i64, ptr)
declare ptr @mzl_mut_index(ptr, ptr, ptr)
declare void @mzl_set_index(ptr, ptr, ptr, ptr)
declare ptr @mzl_list_at(ptr, i64, ptr)
declare ptr @mzl_list_ref(ptr, i64, ptr)
declare void @mzl_list_push(ptr, ptr)
declare i64 @mzl_list_len(ptr)
declare ptr @mzl_vec_fld(ptr, i64)
declare ptr @mzl_vec_ref(ptr, i64)
declare ptr @mzl_agg_ref(ptr, i64)
declare i64 @mzl_byte_at(ptr, i64, ptr)
declare void @mzl_byte_set(ptr, i64, i64, ptr)
declare void @mzl_byte_push(ptr, i64, ptr)
declare i64 @mzl_bytes_len(ptr)
declare i64 @mzl_byte(ptr, i64)
declare i64 @mzl_map_len(ptr)
declare i64 @mzl_str_len0(ptr)
declare i64 @mzl_ishl(i64, i64, ptr)
declare i64 @mzl_ishr(i64, i64, ptr)
declare void @mzl_shift(ptr, ptr, ptr, ptr, i32)
declare i32 @mzl_streq(ptr, ptr)
declare void @mzl_cur(ptr, ptr)
declare i32 @mzl_step(ptr, ptr, ptr)
declare void @mzl_variant0(ptr, ptr)
declare void @mzl_recheck(ptr, ptr)
declare void @mzl_call(ptr, ptr, ptr, ptr)
declare i32 @mzl_vid(ptr)
declare i32 @mzl_try_good(ptr, ptr)
declare void @mzl_unwrap0(ptr, ptr)
declare void @mzl_with_copy(ptr, ptr, ptr)
declare void @mzl_with_own(ptr, ptr, ptr)
declare void @mzl_with_field(ptr, i32, ptr)
declare void @mzl_with_key(ptr, ptr, ptr)
declare void @mzl_iter_list(ptr, ptr, ptr)
declare i64 @mzl_len(ptr)
declare ptr @mzl_elem(ptr, i64)
declare ptr @mzl_fld(ptr, i64)
declare ptr @mzl_var_fld(ptr, i32, ptr)
declare ptr @mzl_var_at(ptr, i64, ptr)
declare void @mzl_range_lohi(ptr, ptr, ptr, ptr)
declare void @mzl_agg(ptr, i32, ptr, ptr)
declare ptr @mzl_desc(i32)
declare void @mzl_some(ptr, ptr)
declare void @mzl_ok(ptr, ptr)
declare void @mzl_err(ptr, ptr)
declare void @mzl_closure(ptr, ptr, i32, ptr)
declare void @mzl_fn_imm(ptr, ptr)
declare void @mzl_order_key(ptr, ptr)
declare void @mzl_const_keep(ptr, ptr, ptr)
declare i32 @mzl_const_claim(ptr)
declare ptr @mzl_env(ptr, i32)
declare void @mzl_contract(ptr, ptr, i32, ptr, ptr, ptr) #1
declare void @mzl_panic_v(ptr, ptr, ptr) #1
declare void @mzl_panic_refine(ptr, ptr) #1
declare i32 @mzl_pat_int(ptr, i64)
declare i32 @mzl_pat_range(ptr, i64, i64)
declare i32 @mzl_pat_str(ptr, ptr)
declare i32 @mzl_pat_bool(ptr, i32)
declare i32 @mzl_pat_tuple(ptr, i64)
declare i32 @mzl_pat_var(ptr, i32)
declare i32 @mzl_var_has_at(ptr, i32)
declare i32 @mzl_var_has(ptr, i32)
declare void @mzl_refine_range(ptr, ptr, ptr, ptr)
declare void @mzl_refine_pred(ptr, ptr, ptr, ptr)
declare i32 @mzl_parse_i64(ptr, ptr)
declare void @mzl_parse_err(ptr, ptr)
declare void @mzl_map_empty(ptr)
declare void @mzl_list_empty(ptr)
declare void @mzl_args_from(ptr, ptr)
declare ptr @mzl_fmt_neg(i64)
declare ptr @mzl_fmt_nodec(i64, i64)
declare void @mzl_main_result(ptr)
declare i64 @mzl_ms(ptr)
declare ptr @mzl_scope_begin(i64)
declare void @mzl_scope_obj(ptr, ptr)
declare void @mzl_catch_push(ptr)
declare void @mzl_catch_pop(ptr)
declare void @mzl_scope_end(ptr, ptr, ptr, i32, ptr)
declare i32 @_setjmp(ptr) #0
declare void @mzl_channel(ptr, ptr, ptr, ptr)
declare i32 @mzl_select(ptr, i32, i64, i64, i32, i32, ptr, ptr)
declare void @mzl_actor_msg(ptr, ptr, ptr, ptr, i32, ptr, i32)
declare void @mzl_int_conv(ptr, ptr, i32, i32, ptr)
declare void @mzl_sz_parse(ptr, i32, ptr)
declare {i64, i1} @llvm.sadd.with.overflow.i64(i64, i64)
declare {i64, i1} @llvm.ssub.with.overflow.i64(i64, i64)
declare {i64, i1} @llvm.smul.with.overflow.i64(i64, i64)
";

impl<'a> Gen<'a> {
    fn new(mods: &'a [Module], info: &'a CheckOutput, sm: &'a SourceMap) -> Self {
        let mut g = Gen {
            info,
            sm,
            fns: HashMap::new(),
            impls: HashMap::new(),
            impl_of: HashMap::new(),
            records: HashMap::new(),
            aliases: HashMap::new(),
            variants: HashMap::new(),
            fids: HashMap::new(),
            fnames: Vec::new(),
            field_places: HashMap::new(),
            singles: Vec::new(),
            vids: HashMap::new(),
            descs: HashMap::new(),
            desc_names: ["&MZ_D_SOME", "&MZ_D_NONE", "&MZ_D_OK", "&MZ_D_ERR"].map(String::from).to_vec(),
            descs_c: String::new(),
            c_init: String::new(),
            c_shims: String::new(),
            ffi_defs: Default::default(),
            shims_done: BTreeSet::new(),
            uses_tls: false,
            lib: false,
            decls: BTreeSet::new(),
            sites: HashMap::new(),
            strs: HashMap::new(),
            globals: String::new(),
            kstrs: HashMap::new(),
            kstrs_v: Vec::new(),
            kbytes: HashMap::new(),
            variant0: BTreeSet::new(),
            init: String::new(),
            bodies: String::new(),
            insts: HashMap::new(),
            sigs: HashMap::new(),
            queue: Vec::new(),
            fvs: HashMap::new(),
            refines: HashMap::new(),
            actors: HashMap::new(),
            actor_ids: HashMap::new(),
            dbg: None,
            symbols: std::collections::HashSet::new(),
            foreign_names: mods.iter().flat_map(|m| &m.items).filter_map(|it| match &it.kind {
                ItemKind::Fn(f) if f.foreign.is_none() && f.cabi.is_some() => Some(f.c_symbol().to_string()),
                _ => None,
            }).collect(),
            n: 0,
            fx: Fx::default(),
            diags: Vec::new(),
            traits: HashMap::new(),
            vtables: HashMap::new(),
            thunks: HashMap::new(),
            dyn_entries: BTreeSet::new(),
        };
        g.fid("value");
        g.fid("error");
        for v in ["None", "Some", "Err", "Ok"] {
            g.vid(v);
        }
        for (k, v) in [("Option.Some", 0), ("Option.None", 1), ("Result.Ok", 2), ("Result.Err", 3)] {
            g.descs.insert(format!("V:{k}"), v);
        }
        let mut enums = Vec::new();
        for m in mods {
            for item in &m.items {
                match &item.kind {
                    ItemKind::Fn(f) => {
                        g.fns.insert(&f.name, f);
                    }
                    ItemKind::Record(r) => {
                        g.records.insert(&r.name, r);
                    }
                    ItemKind::Alias(a) => {
                        g.aliases.insert(&a.name, a);
                    }
                    ItemKind::Trait(t) => {
                        g.traits.insert(&t.name, t);
                    }
                    ItemKind::Enum(e) => {
                        enums.push(e);
                        for v in &e.variants {
                            g.variants.insert((e.name.clone(), v.name.clone()), v.fields.iter().map(|f| f.name.clone()).collect());
                        }
                    }
                    ItemKind::Impl(im) => {
                        let TypeKind::Named(key, _) = &im.target.kind else { continue };
                        let tn = mizan_check::impl_trait_key(im);
                        let e = g.impls.entry((tn, key.clone())).or_default();
                        for f in &im.methods {
                            e.insert(&f.name, f);
                            g.impl_of.insert(f as *const FnDecl as usize, im);
                        }
                    }
                    ItemKind::Actor(a) => {
                        g.actors.insert(&a.name, a);
                    }
                    _ => {}
                }
            }
        }
        let mut recs: Vec<&'a RecordDecl> = g.records.values().copied().collect();
        recs.sort_by(|a, b| a.name.cmp(&b.name));
        for r in recs {
            let var = format!("D_{}_{}", g.next(), ident(&r.name));
            let inv = if r.invariants.is_empty() { None } else { Some(g.invariant_fn(r)) };
            let fields: Vec<String> = r.fields.iter().map(|f| f.name.clone()).collect();
            let drop = if r.resource && r.drop.is_some() { Some(g.dropper_fn(r)) } else { None };
            let k = g.emit_desc(&var, &r.name, None, 0, &fields, inv.as_deref(), drop.as_deref());
            g.descs.insert(format!("R:{}", r.name), k);
        }
        for e in enums {
            for v in &e.variants {
                if g.descs.contains_key(&format!("V:{}.{}", e.name, v.name)) {
                    continue;
                }
                let var = format!("D_{}_{}_{}", g.next(), ident(&e.name), ident(&v.name));
                let vid = g.vid(&v.name);
                let fields: Vec<String> = v.fields.iter().map(|f| f.name.clone()).collect();
                let k = g.emit_desc(&var, &v.name, Some(&e.name), vid, &fields, None, None);
                g.descs.insert(format!("V:{}.{}", e.name, v.name), k);
            }
        }
        for (key, var) in [("R:IoError", "mz_ioerror_desc"), ("R:Full", "mz_full_desc"), ("V:AskError.Failed", "mz_askfail_desc"), ("R:TaskPanic", "mz_taskpanic_desc")] {
            if let Some(k) = g.descs.get(key) {
                let _ = writeln!(g.c_init, "    {var} = {};", g.desc_names[*k]);
            }
        }
        for (i, (name, ename, fields)) in mizan_codegen_c::OS_DESCS.iter().enumerate() {
            let var = format!("D_os_{i}");
            let vid = ename.map_or(0, |_| g.vid(name));
            let fields: Vec<String> = fields.iter().map(|f| f.to_string()).collect();
            let k = g.emit_desc(&var, name, *ename, vid, &fields, None, None);
            let _ = writeln!(g.c_init, "    mz_os_desc[{i}] = {};", g.desc_names[k]);
        }
        for (i, key) in mizan_codegen_c::NET_DESC_KEYS.iter().enumerate() {
            if let Some(k) = g.descs.get(*key) {
                let _ = writeln!(g.c_init, "    mz_net_desc[{i}] = {};", g.desc_names[*k]);
            }
        }
        g
    }

    fn next(&mut self) -> usize {
        self.n += 1;
        self.n
    }

    fn fid(&mut self, name: &str) -> usize {
        if let Some(i) = self.fids.get(name) {
            return *i;
        }
        self.fnames.push(name.to_string());
        self.fids.insert(name.to_string(), self.fnames.len() - 1);
        self.fnames.len() - 1
    }

    fn vid(&mut self, name: &str) -> usize {
        let n = self.vids.len();
        *self.vids.entry(name.to_string()).or_insert(n)
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_desc(&mut self, var: &str, name: &str, ename: Option<&str>, vid: usize, fields: &[String], inv: Option<&str>, drop: Option<&str>) -> usize {
        let ids: Vec<String> = fields.iter().map(|f| self.fid(f).to_string()).collect();
        let (f, n) = if fields.is_empty() {
            ("NULL".to_string(), "NULL".to_string())
        } else {
            let names: Vec<String> = fields.iter().map(|f| cstr(f)).collect();
            let _ = writeln!(self.descs_c, "static const int {var}_f[] = {{{}}};", ids.join(", "));
            let _ = writeln!(self.descs_c, "static const char *const {var}_n[] = {{{}}};", names.join(", "));
            (format!("{var}_f"), format!("{var}_n"))
        };
        for x in [inv, drop].into_iter().flatten() {
            let _ = writeln!(self.descs_c, "void {x}(V r, const char *site);");
        }
        if ename.is_some() {
            for (i, f) in fields.iter().enumerate() {
                let at = self.field_places.entry((name.to_string(), f.clone())).or_insert(Some(i));
                if *at != Some(i) {
                    *at = None;
                }
            }
        }
        // A variant with one field may be held without an object (`runtime.c`, `MZ_INL`).
        let ix = if ename.is_some() && fields.len() == 1 {
            self.singles.push(format!("&{var}"));
            self.singles.len() + mizan_codegen_c::MZ_BUILTIN_DESCS.len()
        } else {
            0
        };
        let _ = writeln!(
            self.descs_c,
            "static const MzDesc {var} = {{{}, {}, {vid}, {}, {f}, {n}, {}, {}, {ix}}};",
            cstr(name),
            ename.map(cstr).unwrap_or_else(|| "NULL".into()),
            fields.len(),
            inv.unwrap_or("NULL"),
            drop.unwrap_or("NULL")
        );
        self.desc_names.push(format!("&{var}"));
        self.desc_names.len() - 1
    }

    /// A NUL-terminated private string constant holding exactly the bytes of `s`.
    fn cs(&mut self, s: &str) -> String {
        if let Some(g) = self.strs.get(s) {
            return g.clone();
        }
        let name = format!("@s{}", self.next());
        let mut lit = String::new();
        for b in s.bytes() {
            if (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\' {
                lit.push(b as char);
            } else {
                let _ = write!(lit, "\\{b:02X}");
            }
        }
        let _ = writeln!(self.globals, "{name} = private unnamed_addr constant [{} x i8] c\"{lit}\\00\"", s.len() + 1);
        self.strs.insert(s.to_string(), name.clone());
        name
    }

    fn site(&mut self, span: Span) -> String {
        // A built-in written in Mizan reports its caller's line.
        if self.fx.core {
            return "%site".into();
        }
        if let Some(s) = self.sites.get(&span) {
            return s.clone();
        }
        let text = mizan_syntax::diag::render_location(self.sm, span);
        let g = self.cs(&text);
        self.sites.insert(span, g.clone());
        g
    }

    fn kstr(&mut self, s: &str) -> Val {
        let i = match self.kstrs.get(s) {
            Some(i) => *i,
            None => {
                self.kstrs_v.push(s.to_string());
                self.kstrs.insert(s.to_string(), self.kstrs_v.len() - 1);
                let i = self.kstrs_v.len() - 1;
                let c = self.cs(s);
                let _ = writeln!(self.globals, "@K{i} = internal global %V zeroinitializer");
                let _ = writeln!(self.init, "  call void @mzl_kstr(ptr @K{i}, ptr {c}, i64 {})", s.len());
                i
            }
        };
        Val::P(format!("@K{i}"), K::Bor)
    }

    /// The bytes of a literal, part of the program and made once, as `kstr` does for text.
    fn kbytes(&mut self, bytes: Vec<u8>) -> Val {
        let next = self.kbytes.len();
        if let Some(i) = self.kbytes.get(&bytes) {
            return Val::P(format!("@B{i}"), K::Bor);
        }
        let data = format!("@b{}", self.next());
        let mut lit = String::new();
        for &b in &bytes {
            if (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\' {
                lit.push(b as char);
            } else {
                let _ = write!(lit, "\\{b:02X}");
            }
        }
        let _ = writeln!(self.globals, "{data} = private unnamed_addr constant [{} x i8] c\"{lit}\\00\"", bytes.len() + 1);
        let _ = writeln!(self.globals, "@B{next} = internal global %V zeroinitializer");
        let _ = writeln!(self.init, "  call void @mzl_kbytes(ptr @B{next}, ptr {data}, i64 {})", bytes.len());
        self.kbytes.insert(bytes, next);
        Val::P(format!("@B{next}"), K::Bor)
    }

    fn unsup(&mut self, code: &'static str, span: Span, what: &str) -> Val {
        self.diags.push(
            Diagnostic::new(code, span, format!("the LLVM backend does not support {what} yet"))
                .with_note("build with the C backend (`mizan build` without `--backend llvm`) or run it with `mizan run`; docs/llvm.md lists what the LLVM backend supports"),
        );
        Val::P("@UNIT".into(), K::Imm)
    }

    /// Declare a C bridge function `name` (emitted into the runtime unit) for the IR.
    fn shim(&mut self, name: &str, c: String, ir: String) {
        if self.shims_done.insert(name.to_string()) {
            self.c_shims.push_str(&c);
            self.c_shims.push('\n');
            self.decls.insert(ir);
        }
    }

    // ===== IR emission =====
    fn emit(&mut self, s: &str) {
        if self.fx.dead {
            let l = format!("d{}", self.next());
            let _ = writeln!(self.fx.body, "{l}:");
            self.fx.dead = false;
        }
        match self.location() {
            // Every call needs a location, and the last line of the instruction gets it too.
            Some(loc) => {
                let mut lines = s.lines().peekable();
                while let Some(l) = lines.next() {
                    let located = lines.peek().is_none() || l.contains("call ");
                    let _ = match located {
                        true => writeln!(self.fx.body, "  {l}, !dbg !{loc}"),
                        false => writeln!(self.fx.body, "  {l}"),
                    };
                }
            }
            None => {
                let _ = writeln!(self.fx.body, "  {s}");
            }
        }
    }

    /// Count the call and note the frame for backtraces.
    fn enter(&mut self) {
        let name = self.cs(&self.fx.display.clone());
        self.fx.decls.push_str("  %mz_frame = alloca [3 x ptr], align 8\n");
        self.emit(&format!("call void @mzl_enter(ptr %mz_frame, ptr {name}, ptr %site)"));
    }

    /// The debug location of the code being written, if the function has debug information.
    fn location(&mut self) -> Option<usize> {
        let (sp, at) = (self.fx.sp?, self.fx.at?);
        self.dbg.as_mut().map(|d| d.location(sp, at))
    }

    /// Give the function being compiled, with the symbol `symbol`, a debug subprogram.
    fn debug_function(&mut self, symbol: &str, at: Span) {
        self.fx.symbol = symbol.to_string();
        if at.line == 0 || self.fx.core {
            return;
        }
        self.fx.at = Some(at);
        self.fx.sp = self.dbg.as_mut().map(|d| d.function(self.sm, symbol, at));
    }

    /// Describe the variable `name`, held as `rep` at `ptr`, to a debugger. `arg` counts the
    /// parameters from 1; `indirect` says that `ptr` is an argument holding the address. `ptr`
    /// must be defined in the entry block.
    fn declare(&mut self, name: &str, ptr: &str, rep: Rep, arg: usize, indirect: bool) {
        // `old(..)` values are not variables of the program.
        let (Some(sp), Some(at)) = (self.fx.sp, self.fx.at) else { return };
        if name.contains('$') || name.contains(':') || name.contains('@') || self.dbg.is_none() {
            return;
        }
        let name = mizan_codegen_c::names::variable(&mut self.fx.used, name, &self.foreign_names);
        let mut address = ptr.to_string();
        let mut op = "";
        if indirect {
            address = format!("%ind{}", self.next());
            let _ = writeln!(self.fx.decls, "  {address} = alloca ptr\n  store ptr {ptr}, ptr {address}");
            op = "DW_OP_deref";
        }
        let Some(d) = self.dbg.as_mut() else { return };
        let ty = match rep {
            Rep::P => d.value_type(),
            Rep::S(k) => d.scalar_type(rep.ll(), k.signed()),
            _ => d.scalar_type(rep.ll(), true),
        };
        let var = d.variable(self.sm, sp, &name, arg, ty, at);
        let loc = d.location(sp, at);
        let _ = writeln!(self.fx.decls, "  call void @llvm.dbg.declare(metadata ptr {address}, metadata !{var}, metadata !DIExpression({op})), !dbg !{loc}");
    }

    fn ins(&mut self, s: &str) -> String {
        let v = format!("%v{}", self.next());
        self.emit(&format!("{v} = {s}"));
        v
    }

    fn term(&mut self, s: &str) {
        self.emit(s);
        self.fx.dead = true;
    }

    fn br(&mut self, l: &str) {
        self.term(&format!("br label %{l}"));
    }

    fn cbr(&mut self, c: &str, t: &str, f: &str) {
        self.term(&format!("br i1 {c}, label %{t}, label %{f}"));
    }

    fn lbl(&mut self, l: &str) {
        if !self.fx.dead {
            self.br(l);
        }
        let _ = writeln!(self.fx.body, "{l}:");
        self.fx.dead = false;
    }

    fn label(&mut self) -> String {
        format!("L{}", self.next())
    }

    /// Branch to a fresh failure block unless `ok`; returns the label to resume at with `resume`.
    fn guard(&mut self, ok: &str) -> String {
        let (good, bad) = (self.label(), self.label());
        self.cbr(ok, &good, &bad);
        self.lbl(&bad);
        good
    }

    fn resume(&mut self, good: &str) {
        if !self.fx.dead {
            self.term("unreachable");
        }
        self.lbl(good);
    }

    fn tmpv(&mut self) -> String {
        let t = format!("%t{}", self.next());
        let _ = writeln!(self.fx.decls, "  {t} = alloca %V, align 8\n  store %V zeroinitializer, ptr {t}");
        t
    }

    fn slot(&mut self, rep: Rep) -> String {
        if rep == Rep::P {
            return self.tmpv();
        }
        let t = format!("%x{}", self.next());
        let zero = match rep {
            Rep::I | Rep::S(_) => "0",
            Rep::F => "0.0",
            _ => "false",
        };
        let _ = writeln!(self.fx.decls, "  {t} = alloca {}\n  store {} {zero}, ptr {t}", rep.ll(), rep.ll());
        t
    }

    fn array(&mut self, n: usize) -> String {
        let t = format!("%arr{}", self.next());
        let _ = writeln!(self.fx.decls, "  {t} = alloca [{n} x %V], align 8");
        t
    }

    fn elem(&mut self, arr: &str, n: usize, i: usize) -> String {
        self.ins(&format!("getelementptr inbounds [{n} x %V], ptr {arr}, i64 0, i64 {i}"))
    }

    fn pay(&mut self, p: &str) -> String {
        self.ins(&format!("getelementptr inbounds %V, ptr {p}, i32 0, i32 1"))
    }

    fn copy(&mut self, src: &str, dst: &str) {
        let x = self.ins(&format!("load %V, ptr {src}"));
        self.emit(&format!("store %V {x}, ptr {dst}"));
    }

    fn drop_p(&mut self, p: &str) {
        self.emit(&format!("call void @mzl_drop(ptr {p})"));
    }

    fn set_unit(&mut self, p: &str) {
        self.copy("@UNIT", p);
    }

    // ===== values =====
    fn ty_now(&self, t: &Ty) -> Ty {
        t.subst(&self.fx.tyenv)
    }

    /// The type of the value `expr` gives for `e`, with refinement and `distinct` types replaced by
    /// the type that represents them.
    fn ety(&self, e: &Expr) -> Option<Ty> {
        if self.info.ann.dyn_coerce.contains_key(&e.id) {
            return None;
        }
        let mut t = self.ty_now(self.info.ann.types.get(&e.id)?);
        for _ in 0..32 {
            match &t {
                Ty::Named(n, _) => match self.info.refined.get(n) {
                    Some(b) => t = b.clone(),
                    None => break,
                },
                _ => break,
            }
        }
        Some(t)
    }

    fn is_str(&self, e: &Expr) -> bool {
        self.ety(e) == Some(Ty::Str)
    }

    fn rep_ty(&self, t: &Ty) -> Rep {
        match self.ty_now(t) {
            Ty::Int => Rep::I,
            Ty::Sized(k) => Rep::S(k),
            Ty::Float => Rep::F,
            Ty::Bool => Rep::B,
            _ => Rep::P,
        }
    }

    fn rep_e(&self, e: &Expr) -> Rep {
        self.info.ann.types.get(&e.id).map(|t| self.rep_ty(t)).unwrap_or(Rep::P)
    }

    fn rep_pat(&self, p: &Pattern) -> Option<Rep> {
        self.info.ann.types.get(&p.id).map(|t| self.rep_ty(t))
    }

    fn scalar(&self, e: &Expr) -> bool {
        self.info.ann.types.get(&e.id).map(|t| is_scalar(&self.ty_now(t))).unwrap_or(false)
    }

    fn kind_of(&self, e: &Expr) -> K {
        if self.scalar(e) {
            K::Imm
        } else {
            K::Own
        }
    }

    fn rep_texpr(&self, t: Option<&TypeExpr>, tyenv: &[(String, Ty)]) -> Rep {
        let Some(t) = t else { return Rep::P };
        match &t.kind {
            TypeKind::Named(n, a) if a.is_empty() => match n.as_str() {
                "Int" => Rep::I,
                "Float64" => Rep::F,
                "Bool" => Rep::B,
                s if IntKind::from_name(s).is_some() => Rep::S(IntKind::from_name(s).unwrap()),
                _ => match tyenv.iter().rev().find(|(k, _)| k == n).map(|(_, t)| t) {
                    Some(Ty::Int) => Rep::I,
                    Some(Ty::Sized(k)) => Rep::S(*k),
                    Some(Ty::Float) => Rep::F,
                    Some(Ty::Bool) => Rep::B,
                    _ => Rep::P,
                },
            },
            _ => Rep::P,
        }
    }

    fn sig_of(&self, d: &FnDecl, tyenv: &[(String, Ty)]) -> Sig {
        let params = d
            .params
            .iter()
            .map(|p| {
                if p.inout {
                    Rep::P
                } else if p.ty.is_none() && p.name == "self" {
                    match tyenv.iter().find(|(k, _)| k == "Self").map(|(_, t)| t) {
                        Some(Ty::Int) => Rep::I,
                        Some(Ty::Sized(k)) => Rep::S(*k),
                        Some(Ty::Float) => Rep::F,
                        Some(Ty::Bool) => Rep::B,
                        _ => Rep::P,
                    }
                } else {
                    self.rep_texpr(p.ty.as_ref(), tyenv)
                }
            })
            .collect();
        Sig { params, ret: self.rep_texpr(d.ret.as_ref(), tyenv) }
    }

    /// Store `v` boxed into the `%V` at `dst` (no reference count change).
    fn store_boxed(&mut self, dst: &str, v: &Val) {
        let (tag, ty, x) = match v {
            Val::P(p, _) => {
                let p = p.clone();
                self.copy(&p, dst);
                return;
            }
            Val::I(x) => (2, "i64", x.clone()),
            Val::S(k, x) => {
                let x = if k.bits() == 64 { x.clone() } else { self.ins(&format!("{} {} {x} to i64", if k.signed() { "sext" } else { "zext" }, iw(*k))) };
                (sized_tag(*k), "i64", x)
            }
            Val::F(x) => (3, "double", x.clone()),
            Val::B(x) => {
                let z = self.ins(&format!("zext i1 {x} to i64"));
                (1, "i64", z)
            }
        };
        self.emit(&format!("store i32 {tag}, ptr {dst}"));
        let q = self.pay(dst);
        self.emit(&format!("store {ty} {x}, ptr {q}"));
    }

    /// A pointer to `v` as a `%V` (boxing a scalar into a fresh temporary).
    fn bref(&mut self, v: &Val) -> String {
        match v {
            Val::P(p, _) => p.clone(),
            _ => {
                let t = self.tmpv();
                self.store_boxed(&t, v);
                t
            }
        }
    }

    /// A pointer to an owned `%V` holding `v`, whose ownership passes to the consumer.
    fn take(&mut self, v: &Val) -> String {
        match v {
            Val::P(p, K::Bor) => {
                let p = p.clone();
                let t = self.tmpv();
                self.copy(&p, &t);
                self.emit(&format!("call void @mzl_dup(ptr {t})"));
                t
            }
            _ => self.bref(v),
        }
    }

    fn rel(&mut self, v: &Val) {
        if let Val::P(p, K::Own) = v {
            let p = p.clone();
            self.drop_p(&p);
        }
    }

    fn own(&mut self, v: Val) -> Val {
        match v {
            Val::P(_, K::Bor) => {
                let t = self.take(&v);
                Val::P(t, K::Own)
            }
            _ => v,
        }
    }

    fn unbox_i(&mut self, v: &Val) -> String {
        match v {
            Val::I(x) => x.clone(),
            _ => {
                let p = self.bref(v);
                let q = self.pay(&p);
                self.ins(&format!("load i64, ptr {q}"))
            }
        }
    }

    fn unbox_s(&mut self, v: &Val, k: IntKind) -> String {
        match v {
            Val::S(_, x) => x.clone(),
            _ => {
                let p = self.bref(v);
                let q = self.pay(&p);
                let x = self.ins(&format!("load i64, ptr {q}"));
                if k.bits() == 64 {
                    x
                } else {
                    self.ins(&format!("trunc i64 {x} to {}", iw(k)))
                }
            }
        }
    }

    fn unbox_f(&mut self, v: &Val) -> String {
        match v {
            Val::F(x) => x.clone(),
            _ => {
                let p = self.bref(v);
                let q = self.pay(&p);
                self.ins(&format!("load double, ptr {q}"))
            }
        }
    }

    /// `mz_truth`: a `Bool` that is true.
    fn truth(&mut self, v: &Val) -> String {
        match v {
            Val::B(x) => x.clone(),
            Val::I(_) | Val::F(_) | Val::S(..) => "false".into(),
            Val::P(p, _) => {
                let p = p.clone();
                let tg = self.ins(&format!("load i32, ptr {p}"));
                let a = self.ins(&format!("icmp eq i32 {tg}, 1"));
                let q = self.pay(&p);
                let x = self.ins(&format!("load i64, ptr {q}"));
                let b = self.ins(&format!("icmp ne i64 {x}, 0"));
                self.ins(&format!("and i1 {a}, {b}"))
            }
        }
    }

    fn conv(&mut self, v: &Val, rep: Rep) -> Val {
        match rep {
            Rep::I => Val::I(self.unbox_i(v)),
            Rep::S(k) => Val::S(k, self.unbox_s(v, k)),
            Rep::F => Val::F(self.unbox_f(v)),
            Rep::B => Val::B(self.truth(v)),
            Rep::P => match v {
                Val::P(..) => v.clone(),
                _ => Val::P(self.bref(v), K::Imm),
            },
        }
    }

    /// A typed IR argument for parameter representation `rep`, consuming `v`.
    fn arg(&mut self, v: &Val, rep: Rep) -> String {
        match rep {
            Rep::P => format!("ptr {}", self.take(v)),
            r => match self.conv(v, r) {
                Val::I(x) | Val::F(x) | Val::B(x) | Val::S(_, x) => format!("{} {x}", r.ll()),
                Val::P(..) => unreachable!(),
            },
        }
    }

    fn load_slot(&mut self, s: &Slot) -> Val {
        match s.rep {
            Rep::P => Val::P(s.ptr.clone(), K::Bor),
            r => {
                let x = self.ins(&format!("load {}, ptr {}", r.ll(), s.ptr));
                val_of(r, x)
            }
        }
    }

    /// Store `v` into `s` without dropping what `s` held.
    fn store_into(&mut self, s: &Slot, v: &Val) {
        match s.rep {
            Rep::P => {
                let t = self.take(v);
                self.copy(&t, &s.ptr);
            }
            r => {
                let x = self.conv(v, r);
                let (Val::I(x) | Val::F(x) | Val::B(x) | Val::S(_, x)) = x else { unreachable!() };
                self.emit(&format!("store {} {x}, ptr {}", r.ll(), s.ptr));
            }
        }
    }

    fn dup_into(&mut self, dst: &str, v: &Val) {
        self.store_boxed(dst, v);
        if matches!(v, Val::P(..)) {
            self.emit(&format!("call void @mzl_dup(ptr {dst})"));
        }
    }

    fn slot_val(&mut self, s: &Slot, k: K) -> Val {
        match s.rep {
            Rep::P => Val::P(s.ptr.clone(), k),
            _ => self.load_slot(s),
        }
    }

    fn new_local(&mut self, name: &str, rep: Rep) -> Slot {
        let ptr = self.slot(rep);
        if rep == Rep::P {
            self.fx.owned.push(ptr.clone());
            self.fx.scope.push(ptr.clone());
        }
        let s = Slot { ptr, rep };
        self.declare(name, &s.ptr, rep, 0, false);
        self.fx.env.push((name.to_string(), s.clone()));
        s
    }

    fn lookup(&self, n: &str) -> Option<Slot> {
        self.fx.env.iter().rev().find(|(k, _)| k == n).map(|(_, c)| c.clone())
    }

    fn res(&self, id: NodeId) -> Option<&'a Res> {
        self.info.ann.res.get(&id)
    }

    /// Can the variables of an arm borrow from a value that a variable holds? Not if the arm can
    /// change or give away a variable.
    fn keeps_still(&self, a: &Arm) -> bool {
        let mut moved = false;
        for e in a.guard.iter().chain([&a.body]) {
            if self.has_mut(e) {
                return false;
            }
            mizan_syntax::ast::visit(e, &mut |x| moved |= self.own_res().moves.contains(&x.id));
        }
        !moved
    }

    fn has_mut(&self, e: &Expr) -> bool {
        self.info.ann.has_mut(e)
    }

    /// `v` waits for the rest of its expression: a `?` or a jump there releases it. Undone by
    /// taking the entry off `fx.rs`.
    fn hold(&mut self, v: &Val) {
        let os = match v {
            Val::P(p, K::Own) => vec![p.clone()],
            _ => Vec::new(),
        };
        self.fx.rs.push((RK::Temp, os));
    }

    fn eval_list(&mut self, xs: &[&'a Expr]) -> Vec<Val> {
        let mut out = Vec::with_capacity(xs.len());
        let mark = self.fx.rs.len();
        for (i, x) in xs.iter().enumerate() {
            let v = self.expr(x);
            let later = xs[i + 1..].iter().any(|y| self.has_mut(y));
            let v = if later { self.own(v) } else { v };
            self.hold(&v);
            out.push(v);
        }
        self.fx.rs.truncate(mark);
        out
    }

    /// A failed contract: panic with the values of the expression's free variables.
    fn contract(&mut self, msg: &str, e: &Expr, site: &str, extra: Option<&str>) {
        let mut names = Vec::new();
        free_idents(e, &mut names);
        let found: Vec<(String, Slot)> = names.into_iter().filter_map(|n| self.lookup(&n).map(|c| (n, c))).collect();
        let m = self.cs(&format!("{msg} `{}`", self.sm.snippet(e.span)));
        let extra = extra.unwrap_or("null").to_string();
        if found.is_empty() {
            self.emit(&format!("call void @mzl_contract(ptr {site}, ptr {m}, i32 0, ptr null, ptr null, ptr {extra})"));
            self.term("unreachable");
            return;
        }
        let n = found.len();
        let nm: Vec<String> = found.iter().map(|(x, _)| format!("ptr {}", self.cs(x))).collect();
        let g = format!("@nm{}", self.next());
        let _ = writeln!(self.globals, "{g} = private constant [{n} x ptr] [{}]", nm.join(", "));
        let arr = self.array(n);
        for (i, (_, s)) in found.iter().enumerate() {
            let v = self.slot_val(s, K::Bor);
            let p = self.elem(&arr, n, i);
            self.store_boxed(&p, &v);
        }
        self.emit(&format!("call void @mzl_contract(ptr {site}, ptr {m}, i32 {n}, ptr {g}, ptr {arr}, ptr {extra})"));
        self.term("unreachable");
    }

    fn check_contract(&mut self, c: &Val, msg: &str, e: &Expr, site: &str, extra: Option<&str>) {
        let t = self.truth(c);
        let good = self.guard(&t);
        self.contract(msg, e, site, extra);
        self.resume(&good);
    }

    fn drops(&mut self) {
        for l in self.fx.owned.clone() {
            self.drop_p(&l);
        }
    }

    // ===== whole program =====
    /// Register every `order_key` (`impl Ord for T`) with the runtime, which orders values by it.
    fn order_keys(&mut self) {
        let mut ks: Vec<(String, &'a FnDecl)> = self.impls.iter().filter(|((t, _), _)| t == "Ord").filter_map(|((_, k), m)| m.get("order_key").map(|f| (k.clone(), *f))).collect();
        ks.sort_by(|a, b| a.0.cmp(&b.0));
        for (ty, f) in ks {
            let c = self.inst(f, vec![("Self".into(), Ty::named(&ty))]);
            self.fn_value(f, &c);
            let name = self.cs(&ty);
            let _ = writeln!(self.init, "  call void @mzl_order_key(ptr {name}, ptr @tr_{c})");
        }
    }

    fn run(&mut self, main: &'a FnDecl) {
        self.order_keys();
        let c = self.inst(main, Vec::new());
        let site = self.site(main.name_span);
        while let Some((d, tyenv, cname)) = self.queue.pop() {
            self.compile_fn(d, tyenv, &cname);
        }
        let sig = self.sigs[&c].clone();
        let mut args = Vec::new();
        let mut pre = String::from("  %cap = alloca %V, align 8\n  store i32 5, ptr %cap\n  %capp = getelementptr inbounds %V, ptr %cap, i32 0, i32 1\n  store i64 0, ptr %capp\n  %r = alloca %V, align 8\n  store %V zeroinitializer, ptr %r\n");
        if !main.params.is_empty() {
            args.push("ptr %cap".to_string());
        }
        args.push(format!("ptr {site}"));
        let call = match sig.ret {
            Rep::P => format!("  call void @{c}(ptr %r, {})\n", args.join(", ")),
            r => {
                let (tag, ty) = match r {
                    Rep::I => (2, "i64"),
                    Rep::F => (3, "double"),
                    // `main` returns Unit or a Result, never a sized integer.
                    Rep::S(k) => (sized_tag(k), iw(k)),
                    _ => (1, "i1"),
                };
                let store = if r == Rep::B { "  %rz = zext i1 %rv to i64\n  store i64 %rz, ptr %rp\n".to_string() } else { format!("  store {ty} %rv, ptr %rp\n") };
                format!("  %rv = call {ty} @{c}({})\n  store i32 {tag}, ptr %r\n  %rp = getelementptr inbounds %V, ptr %r, i32 0, i32 1\n{store}", args.join(", "))
            }
        };
        pre.push_str(&self.init);
        let _ = write!(self.bodies, "define void @mzl_main() {{\nentry:\n{pre}{call}  call void @mzl_main_result(ptr %r)\n  ret void\n}}\n");
    }

    /// Compile the exports and their C-ABI wrappers; `mz_program` (unused) and the exports
    /// initialise the runtime once. Returns the header.
    fn run_lib(&mut self, exports: &[&'a FnDecl]) -> String {
        self.order_keys();
        let mut header = String::from("/* Generated by `mizan build --lib`. */\n#pragma once\n#include <stdbool.h>\n#include <stdint.h>\n\n");
        let mut wanted = Vec::new();
        for d in exports {
            if !d.is_pub || !d.generics.is_empty() {
                self.unsup("M1010", d.name_span, &format!("`@export(\"C\")` on `{}`, which is not a public non-generic function; that", d.name));
                continue;
            }
            let mut cps = Vec::new();
            let mut ok = true;
            for (i, p) in d.params.iter().enumerate() {
                if p.inout {
                    self.unsup("M1010", p.span, &format!("`inout` parameters (`{}`) of exported functions", p.name));
                    ok = false;
                    continue;
                }
                match mizan_codegen_c::export_type(p.ty.as_ref()).filter(|t| t.0 != "void") {
                    Some((ct, _, _)) => cps.push(format!("{ct} p{i}")),
                    None => {
                        self.unsup("M1010", p.span, &format!("the type of exported parameter `{}` (only Int, Float64, Bool and the sized integers cross the C ABI); that", p.name));
                        ok = false;
                    }
                }
            }
            let Some((rt, _, _)) = mizan_codegen_c::export_type(d.ret.as_ref()) else {
                self.unsup("M1010", d.name_span, &format!("the result type of exported function `{}` (only Int, Float64, Bool, the sized integers and Unit cross the C ABI); that", d.name));
                continue;
            };
            if !ok {
                continue;
            }
            let _ = writeln!(header, "{rt} {}({});", d.c_symbol(), if cps.is_empty() { "void".to_string() } else { cps.join(", ") });
            let c = self.inst(d, Vec::new());
            let site = self.site(d.name_span);
            wanted.push((*d, c, site, rt == "void"));
        }
        while let Some((d, tyenv, cname)) = self.queue.pop() {
            self.compile_fn(d, tyenv, &cname);
        }
        // An integer narrower than 32 bits, or a Bool, is extended as the C ABI expects.
        let ext = |r: Rep| match r {
            Rep::B => "zeroext ",
            Rep::S(k) if k.bits() < 32 => {
                if k.signed() {
                    "signext "
                } else {
                    "zeroext "
                }
            }
            _ => "",
        };
        for (d, c, site, unit) in wanted {
            let sig = self.sigs[&c].clone();
            if sig.params.contains(&Rep::P) || (!unit && sig.ret == Rep::P) {
                self.unsup("M1306", d.name_span, &format!("the exported function `{}`, whose parameters or result are boxed here; that", d.name));
                continue;
            }
            let ps: Vec<String> = sig.params.iter().enumerate().map(|(i, r)| format!("{}{} %p{i}", r.ll(), ext(*r))).collect();
            let mut args: Vec<String> = sig.params.iter().enumerate().map(|(i, r)| format!("{} %p{i}", r.ll())).collect();
            args.push(format!("ptr {site}"));
            let body = if unit {
                if sig.ret == Rep::P {
                    format!("  %r = alloca %V, align 8\n  store %V zeroinitializer, ptr %r\n  call void @{c}(ptr %r, {})\n  call void @mzl_drop(ptr %r)\n  ret void\n", args.join(", "))
                } else {
                    format!("  %r = call {} @{c}({})\n  ret void\n", sig.ret.ll(), args.join(", "))
                }
            } else {
                format!("  %r = call {} @{c}({})\n  ret {} %r\n", sig.ret.ll(), args.join(", "), sig.ret.ll())
            };
            let rt = if unit { "void".to_string() } else { format!("{}{}", ext(sig.ret), sig.ret.ll()) };
            let _ = write!(self.bodies, "define {rt} @{}({}) {{\nentry:\n  call void @mzl_lib_init()\n{body}}}\n", d.c_symbol(), ps.join(", "));
        }
        let init = std::mem::take(&mut self.init);
        let _ = write!(self.bodies, "define void @mzl_main() {{\nentry:\n{init}  ret void\n}}\n");
        self.decls.insert("declare void @mzl_lib_init()".into());
        header
    }

    fn finish(self) -> Program {
        let mut ll = String::from("; Generated by the Mizan LLVM backend.\n%V = type { i32, i64 }\n@UNIT = private constant %V zeroinitializer\n");
        ll.push_str(&self.globals);
        ll.push_str(DECLS);
        for d in &self.decls {
            ll.push_str(d);
            ll.push('\n');
        }
        ll.push_str(&self.bodies);
        if let Some(d) = &self.dbg {
            ll.push_str(&d.finish());
        }
        ll.push_str("attributes #0 = { returns_twice }\nattributes #1 = { noreturn }\n");
        let mut c = String::with_capacity(RUNTIME.len() + SHIM.len() + 4096);
        if self.uses_tls {
            c.push_str(mizan_codegen_c::TLS_MARK);
        }
        c.push_str(RUNTIME);
        let names: Vec<String> = self.fnames.iter().map(|f| cstr(f)).collect();
        let _ = writeln!(c, "const char *const mz_fnames[] = {{{}}};", names.join(", "));
        c.push_str(&self.descs_c);
        c.push_str(&mizan_codegen_c::dtab(&self.singles));
        let _ = writeln!(c, "static const MzDesc *const mzl_descs[] = {{{}}};", self.desc_names.join(", "));
        c.push_str("const MzDesc *mzl_desc(int k) { return mzl_descs[k]; }\n");
        c.push_str(SHIM);
        c.push_str(&self.c_shims);
        if self.lib {
            let _ = write!(c, "void mzl_main(void);\nvoid mzl_lib_init(void) {{\n    static int done = 0;\n    if (done) return;\n    done = 1;\n{}    mzl_main();\n}}\nstatic void mz_program(void) {{ mzl_lib_init(); }}\n", self.c_init);
        } else {
            let _ = write!(c, "void mzl_main(void);\nstatic void mz_program(void) {{\n{}    mzl_main();\n}}\n", self.c_init);
        }
        Program { ll, c }
    }

    fn inst(&mut self, d: &'a FnDecl, tyenv: Vec<(String, Ty)>) -> String {
        let key = format!("{:p}{:?}", d, tyenv);
        if let Some(c) = self.insts.get(&key) {
            return c.clone();
        }
        let self_type = mizan_codegen_c::names::self_type(&tyenv);
        let c = mizan_codegen_c::names::symbol(&mut self.symbols, &d.name, self_type.as_deref());
        let sig = self.sig_of(d, &tyenv);
        self.sigs.insert(c.clone(), sig);
        self.insts.insert(key, c.clone());
        self.queue.push((d, tyenv, c.clone()));
        c
    }

    fn generic_env(&self, d: &FnDecl, targs: &[Ty], self_ty: Option<&Ty>, trait_args: &[Ty]) -> Vec<(String, Ty)> {
        self.info.type_env(self.impl_of.get(&(d as *const FnDecl as usize)).copied(), self_ty, trait_args, d, targs)
    }

    fn find_impl(&self, self_ty: &Ty, trait_name: &Option<String>, trait_args: &[Ty], name: &str) -> Option<&'a FnDecl> {
        let tn = trait_name.as_deref().unwrap_or_default();
        let mut t = self_ty.clone();
        for _ in 0..32 {
            let key = type_key(&t)?;
            if let Some(f) = self.impls.get(&(self.info.traits.key(tn, trait_args, &t), key.clone())).and_then(|m| m.get(name)) {
                return Some(f);
            }
            t = self.info.refined.get(&key)?.clone();
        }
        None
    }

    /// Return `v` from the function as `{i64, i64}` (the C ABI of a returned `V`).
    fn ret_v_abi(&mut self, p: &str) {
        let tg = self.ins(&format!("load i32, ptr {p}"));
        let tz = self.ins(&format!("zext i32 {tg} to i64"));
        let q = self.pay(p);
        let u = self.ins(&format!("load i64, ptr {q}"));
        let r0 = self.ins(&format!("insertvalue {{i64, i64}} poison, i64 {tz}, 0"));
        let r1 = self.ins(&format!("insertvalue {{i64, i64}} {r0}, i64 {u}, 1"));
        self.term(&format!("ret {{i64, i64}} {r1}"));
    }

    fn func_text(&mut self, head: &str) {
        let sp = self.fx.sp.map_or_else(String::new, |sp| format!(" !dbg !{sp}"));
        let _ = write!(self.bodies, "{head}{sp} {{\nentry:\n{}  br label %start\nstart:\n{}}}\n", self.fx.decls, self.fx.body);
    }

    fn compile_fn(&mut self, d: &'a FnDecl, tyenv: Vec<(String, Ty)>, cname: &str) {
        let sig = self.sigs[cname].clone();
        let core = d.name.starts_with(mizan_check::CORE_PREFIX);
        let display = mizan_codegen_c::names::display(&d.name, mizan_codegen_c::names::self_type(&tyenv).as_deref());
        let saved = std::mem::replace(&mut self.fx, Fx { tyenv, core, display, ..Fx::default() });
        let mut ps = Vec::new();
        if sig.ret == Rep::P {
            ps.push("ptr %out".to_string());
        }
        self.debug_function(cname, d.name_span);
        self.rs_push(RK::Boundary);
        let mut sinks = Vec::new();
        for (i, p) in d.params.iter().enumerate() {
            let r = sig.params[i];
            ps.push(format!("{} %a{i}", r.ll()));
            if p.inout {
                self.declare(&p.name, &format!("%a{i}"), Rep::P, i + 1, true);
                self.fx.env.push((p.name.clone(), Slot { ptr: format!("%a{i}"), rep: Rep::P }));
            } else if r == Rep::P {
                let s = self.tmpv();
                self.copy(&format!("%a{i}"), &s);
                if mizan_codegen_c::borrows_param(d, p) {
                    self.fx.borrowed.push(s.clone());
                } else {
                    self.fx.owned.push(s.clone());
                }
                if p.sink && self.own_res().owner_params.contains(&p.span) {
                    sinks.push(s.clone());
                }
                self.declare(&p.name, &s, r, i + 1, false);
                self.fx.env.push((p.name.clone(), Slot { ptr: s, rep: r }));
            } else {
                let s = self.slot(r);
                self.emit(&format!("store {} %a{i}, ptr {s}", r.ll()));
                self.declare(&p.name, &s, r, i + 1, false);
                self.fx.env.push((p.name.clone(), Slot { ptr: s, rep: r }));
            }
        }
        ps.push("ptr %site".into());
        let rs = Slot { ptr: self.slot(sig.ret), rep: sig.ret };
        self.fx.ret_slot = Some(rs.clone());
        if !core {
            self.enter();
        }
        for s in sinks {
            self.add_owner(&s);
        }
        for req in &d.requires {
            let c = self.expr(req);
            let note = self.cs(&format!("the caller of `{}` must ensure it (declared at {})", plain(&d.name), self.sm.location(req.span)));
            self.check_contract(&c, "precondition failed:", req, "%site", Some(&note));
            self.rel(&c);
        }
        let old = self.info.old_plan(d, &|n| self.records.contains_key(n));
        for (i, p) in d.params.iter().enumerate().filter(|(_, p)| old.copies.contains(p.name.as_str())) {
            let l = self.new_local(&format!("old${}", p.name), Rep::P);
            self.dup_into(&l.ptr, &Val::P(format!("%a{i}"), K::Bor));
        }
        for call in old.values {
            if let ExprKind::Call { args, .. } = &call.kind {
                let v = self.expr(&args[0].value);
                let l = self.new_local(&format!("old@{:?}", call.id), Rep::P);
                self.store_into(&l, &v);
            }
        }
        if d.foreign.is_some() {
            self.foreign_call(d, &rs);
        } else {
            let body = d.body.as_ref().expect("function body");
            let v = self.expr(body);
            self.store_into(&rs, &v);
        }
        self.rs_pop();
        self.lbl("mz_done");
        if !d.ensures.is_empty() {
            self.fx.env.push(("result".into(), rs.clone()));
            for en in &d.ensures {
                let c = self.expr(en);
                let site = self.site(en.span);
                let note = self.cs(&format!("`{}` broke its own guarantee", plain(&d.name)));
                self.check_contract(&c, "postcondition failed:", en, &site, Some(&note));
                self.rel(&c);
            }
        }
        if !core {
            self.emit("call void @mzl_leave()");
        }
        self.drops();
        if sig.ret == Rep::P {
            self.copy(&rs.ptr, "%out");
            self.term("ret void");
        } else {
            let x = self.ins(&format!("load {}, ptr {}", sig.ret.ll(), rs.ptr));
            self.term(&format!("ret {} {x}", sig.ret.ll()));
        }
        let rt = if sig.ret == Rep::P { "void" } else { sig.ret.ll() };
        self.func_text(&format!("define internal {rt} @{cname}({})", ps.join(", ")));
        self.fx = saved;
    }

    /// The body of a `foreign "C"` function (docs/ffi.md): its arguments go to a C bridge
    /// function, built by the C backend's `foreign_call`, that checks them, calls the symbol
    /// through its real prototype and boxes the result.
    fn foreign_call(&mut self, d: &'a FnDecl, rs: &Slot) {
        let name = format!("mzl_ffi{}_{}", self.next(), ident(&d.name));
        let (proto, code) = match mizan_codegen_c::foreign_call(d, &|i| format!("a[{i}]"), "t", false) {
            Ok(x) => x,
            Err((span, what)) => {
                self.unsup("M1303", span, &what);
                return;
            }
        };
        let proto = mizan_codegen_c::once_only(&proto, &mut self.ffi_defs);
        self.shim(&name, format!("{proto}\nvoid {name}(V *o, V *a, const char *site) {{\n    V t;\n{code}    *o = t;\n}}"), format!("declare void @{name}(ptr, ptr, ptr)"));
        let n = d.params.len().max(1);
        let arr = format!("%ffa{}", self.next());
        let _ = writeln!(self.fx.decls, "  {arr} = alloca [{n} x %V], align 8");
        for i in 0..d.params.len() {
            let slot = self.fx.env[i].1.clone();
            let v = self.load_slot(&slot);
            let b = self.bref(&v);
            let e = self.ins(&format!("getelementptr inbounds %V, ptr {arr}, i64 {i}"));
            self.copy(&b, &e);
        }
        let t = self.tmpv();
        self.emit(&format!("call void @{name}(ptr {t}, ptr {arr}, ptr %site)"));
        self.store_into(rs, &Val::P(t, K::Own));
    }

    /// A record invariant, called by the runtime through `MzDesc.inv` with the C ABI
    /// `void (V r, const char *site)`.
    fn invariant_fn(&mut self, r: &'a RecordDecl) -> String {
        let name = format!("mzl_inv{}_{}", self.next(), ident(&r.name));
        let saved = std::mem::take(&mut self.fx);
        let rv = self.tmpv();
        self.emit(&format!("%rt32 = trunc i64 %rt to i32\n  store i32 %rt32, ptr {rv}"));
        let q = self.pay(&rv);
        self.emit(&format!("store i64 %ru, ptr {q}"));
        for (i, f) in r.fields.iter().enumerate() {
            let p = self.ins(&format!("call ptr @mzl_fld(ptr {rv}, i64 {i})"));
            self.fx.env.push((f.name.clone(), Slot { ptr: p, rep: Rep::P }));
        }
        let dummy = Slot { ptr: self.tmpv(), rep: Rep::P };
        self.fx.ret_slot = Some(dummy);
        for inv in &r.invariants {
            let c = self.expr(inv);
            self.check_contract(&c, &format!("invariant of `{}` violated:", plain(&r.name)), inv, "%site", None);
            self.rel(&c);
        }
        self.lbl("mz_done");
        self.drops();
        self.term("ret void");
        self.func_text(&format!("define void @{name}(i64 %rt, i64 %ru, ptr %site)"));
        self.fx = saved;
        name
    }

    /// A resource record's `drop` block, called by the runtime through `MzDesc.drop` with the C
    /// ABI `void (V self, const char *site)`: `self` and the fields are borrowed.
    fn dropper_fn(&mut self, r: &'a RecordDecl) -> String {
        let name = mizan_codegen_c::names::symbol(&mut self.symbols, &format!("{}::drop", r.name), None);
        let Some(body) = &r.drop else { return name };
        let saved = std::mem::take(&mut self.fx);
        self.fx.display = format!("drop of {}", mizan_codegen_c::names::display(&r.name, None));
        self.debug_function(&name, body.span);
        let rv = self.tmpv();
        self.emit(&format!("%rt32 = trunc i64 %rt to i32\n  store i32 %rt32, ptr {rv}"));
        let q = self.pay(&rv);
        self.emit(&format!("store i64 %ru, ptr {q}"));
        self.fx.env.push(("self".into(), Slot { ptr: rv.clone(), rep: Rep::P }));
        for (i, f) in r.fields.iter().enumerate() {
            let p = self.ins(&format!("call ptr @mzl_fld(ptr {rv}, i64 {i})"));
            self.fx.env.push((f.name.clone(), Slot { ptr: p, rep: Rep::P }));
        }
        let dummy = Slot { ptr: self.tmpv(), rep: Rep::P };
        self.fx.ret_slot = Some(dummy);
        self.rs_push(RK::Boundary);
        self.enter();
        let v = self.expr(body);
        self.rel(&v);
        self.rs_pop();
        self.lbl("mz_done");
        self.emit("call void @mzl_leave()");
        self.drops();
        self.term("ret void");
        self.func_text(&format!("define void @{name}(i64 %rt, i64 %ru, ptr %site)"));
        self.fx = saved;
        name
    }

    // ===== resources (docs/resources.md) =====
    fn own_res(&self) -> &'a mizan_check::Ownership {
        &self.info.ann.own
    }

    /// Register slot `p` as the owner of a resource in the innermost scope, and at run time on
    /// the owner stack a panic unwinds.
    fn add_owner(&mut self, p: &str) {
        if let Some((_, os)) = self.fx.rs.last_mut() {
            os.push(p.to_string());
            self.emit(&format!("call void @mzl_own(ptr {p}, ptr %site)"));
        }
    }

    fn rs_push(&mut self, k: RK) {
        self.fx.rs.push((k, Vec::new()));
    }

    fn drop_owners(&mut self, os: &[String]) {
        for o in os.iter().rev() {
            self.emit("call void @mzl_disown(i64 1)");
            self.emit(&format!("call void @mzl_rdrop(ptr {o}, ptr %site)"));
            self.drop_p(o);
            self.set_unit(o);
        }
    }

    /// End the innermost scope, dropping what it still owns.
    fn rs_pop(&mut self) {
        if let Some((_, os)) = self.fx.rs.pop() {
            self.drop_owners(&os);
        }
    }

    /// The drops for a jump out to the innermost scope of kind `to` (included for a boundary,
    /// excluded for a loop).
    fn exit_drops(&mut self, to: RK) {
        let mut all = Vec::new();
        for (k, os) in self.fx.rs.iter().rev() {
            if *k == to && to == RK::Loop {
                break;
            }
            all.push((*k, os.clone()));
            if *k == to {
                break;
            }
        }
        for (k, os) in all {
            if k == RK::Temp {
                os.iter().for_each(|t| self.drop_p(t));
            } else {
                self.drop_owners(&os);
            }
        }
    }

    /// `i32 @rfN(ptr v, ptr msg)`: does `v` satisfy refinement `alias` (and its bases)?
    fn refine(&mut self, alias: &str, targs: &[Ty]) -> String {
        let key = format!("{alias}{targs:?}");
        if let Some(c) = self.refines.get(&key) {
            return c.clone();
        }
        let name = format!("rf{}_{}", self.next(), ident(alias));
        self.refines.insert(key, name.clone());
        let base = match self.info.refined.get(alias) {
            Some(Ty::Named(b, _)) if self.info.refined.contains_key(b) => Some(self.refine(&b.clone(), &[])),
            _ => None,
        };
        let decl = self.aliases.get(alias).copied();
        let saved = std::mem::take(&mut self.fx);
        let ok = self.slot(Rep::B);
        self.emit(&format!("store i1 true, ptr {ok}"));
        self.fx.ret_slot = Some(Slot { ptr: self.tmpv(), rep: Rep::P });
        if let Some(b) = base {
            let r = self.ins(&format!("call i32 @{b}(ptr %v, ptr %msg)"));
            let c = self.ins(&format!("icmp ne i32 {r}, 0"));
            let (good, bad) = (self.label(), self.label());
            self.cbr(&c, &good, &bad);
            self.lbl(&bad);
            self.term("ret i32 0");
            self.lbl(&good);
        }
        if let Some(AliasDecl { kind: AliasKind::Refined { lo, hi, pred, .. }, generics, .. }) = decl {
            if lo.is_some() || hi.is_some() {
                let tg = self.ins("load i32, ptr %v");
                let isint = self.ins(&format!("icmp eq i32 {tg}, 2"));
                let q = self.pay("%v");
                let x = self.ins(&format!("load i64, ptr {q}"));
                let mut cond = "false".to_string();
                if let Some(l) = lo {
                    let c = self.ins(&format!("icmp slt i64 {x}, {l}"));
                    cond = self.ins(&format!("or i1 {cond}, {c}"));
                }
                if let Some(h) = hi {
                    let c = self.ins(&format!("icmp sgt i64 {x}, {h}"));
                    cond = self.ins(&format!("or i1 {cond}, {c}"));
                }
                let bad = self.ins(&format!("and i1 {isint}, {cond}"));
                let r = format!("{}..{}", lo.map(|l| l.to_string()).unwrap_or_default(), hi.map(|h| format!("={h}")).unwrap_or_default());
                let (ga, rr) = (self.cs(alias), self.cs(&r));
                let (good, badl) = (self.label(), self.label());
                self.cbr(&bad, &badl, &good);
                self.lbl(&badl);
                self.emit(&format!("call void @mzl_refine_range(ptr %msg, ptr %v, ptr {ga}, ptr {rr})"));
                self.term("ret i32 0");
                self.lbl(&good);
            }
            if let Some(p) = pred {
                self.fx.tyenv = generics.iter().map(|g| g.name.clone()).zip(targs.iter().cloned()).collect();
                self.fx.env.push(("it".into(), Slot { ptr: "%v".into(), rep: Rep::P }));
                let c = self.expr(p);
                let t = self.truth(&c);
                let sm = self.sm;
                let (text, ga) = (self.cs(sm.snippet(p.span)), self.cs(alias));
                let (good, bad) = (self.label(), self.label());
                self.cbr(&t, &good, &bad);
                self.lbl(&bad);
                self.emit(&format!("call void @mzl_refine_pred(ptr %msg, ptr %v, ptr {text}, ptr {ga})\n  store i1 false, ptr {ok}"));
                self.lbl(&good);
                self.rel(&c);
            }
        }
        self.lbl("mz_done");
        self.drops();
        let r = self.ins(&format!("load i1, ptr {ok}"));
        let z = self.ins(&format!("zext i1 {r} to i32"));
        self.term(&format!("ret i32 {z}"));
        self.func_text(&format!("define internal i32 @{name}(ptr %v, ptr %msg)"));
        self.fx = saved;
        name
    }

    /// A function value for a compiled instance: a trampoline with the C ABI of `MzFnPtr`.
    fn fn_value(&mut self, d: &FnDecl, cname: &str) -> Val {
        if let Some(f) = self.fvs.get(cname) {
            return Val::P(f.clone(), K::Bor);
        }
        let sig = self.sigs[cname].clone();
        let (tr, fv) = (format!("tr_{cname}"), format!("@fv_{cname}"));
        let saved = std::mem::take(&mut self.fx);
        let out = self.tmpv();
        let mut args = Vec::new();
        if sig.ret == Rep::P {
            args.push(format!("ptr {out}"));
        }
        for (j, p) in d.params.iter().enumerate() {
            let aj = self.ins(&format!("getelementptr inbounds %V, ptr %a, i64 {j}"));
            if p.inout {
                let io = self.lent_place(&aj);
                args.push(format!("ptr {io}"));
            } else if sig.params[j] == Rep::P {
                args.push(format!("ptr {aj}"));
            } else {
                let a = self.arg(&Val::P(aj, K::Imm), sig.params[j]);
                args.push(a);
            }
        }
        args.push("ptr %site".into());
        if sig.ret == Rep::P {
            self.emit(&format!("call void @{cname}({})", args.join(", ")));
        } else {
            let r = self.ins(&format!("call {} @{cname}({})", sig.ret.ll(), args.join(", ")));
            let v = val_of(sig.ret, r);
            self.store_boxed(&out, &v);
        }
        for (j, p) in d.params.iter().enumerate() {
            if mizan_codegen_c::borrows_param(d, p) {
                let aj = self.ins(&format!("getelementptr inbounds %V, ptr %a, i64 {j}"));
                self.emit(&format!("call void @mzl_drop(ptr {aj})"));
            }
        }
        self.ret_v_abi(&out);
        self.func_text(&format!("define internal {{i64, i64}} @{tr}(ptr %self, ptr %a, ptr %site)"));
        self.fx = saved;
        let _ = writeln!(self.globals, "{fv} = internal global %V zeroinitializer");
        let _ = writeln!(self.init, "  call void @mzl_fn_imm(ptr {fv}, ptr @{tr})");
        self.fvs.insert(cname.to_string(), fv.clone());
        Val::P(fv, K::Bor)
    }

    fn desc(&mut self, enum_name: &str, variant: &str, span: Span) -> Option<String> {
        match self.descs.get(&format!("V:{enum_name}.{variant}")) {
            Some(k) => {
                let k = *k;
                Some(self.ins(&format!("call ptr @mzl_desc(i32 {k})")))
            }
            None => {
                self.unsup("M1300", span, &format!("the variant `{variant}`"));
                None
            }
        }
    }

    fn agg(&mut self, tag: i32, desc: &str, vals: &[String]) -> Val {
        let t = self.tmpv();
        if vals.is_empty() {
            self.emit(&format!("call void @mzl_agg(ptr {t}, i32 {tag}, ptr {desc}, ptr null)"));
        } else {
            let n = vals.len();
            let arr = self.array(n);
            for (i, v) in vals.iter().enumerate() {
                let p = self.elem(&arr, n, i);
                self.copy(v, &p);
            }
            self.emit(&format!("call void @mzl_agg(ptr {t}, i32 {tag}, ptr {desc}, ptr {arr})"));
        }
        Val::P(t, K::Own)
    }

    fn nullary(&mut self, enum_name: &str, variant: &str, span: Span) -> Val {
        let Some(k) = self.descs.get(&format!("V:{enum_name}.{variant}")).copied() else {
            return self.unsup("M1300", span, &format!("the variant `{variant}`"));
        };
        if !self.variant0.contains(&k) {
            self.variant0.insert(k);
            let _ = writeln!(self.globals, "@E{k} = internal global %V zeroinitializer");
            let _ = writeln!(self.init, "  %e{k} = call ptr @mzl_desc(i32 {k})\n  call void @mzl_variant0(ptr @E{k}, ptr %e{k})");
        }
        Val::P(format!("@E{k}"), K::Bor)
    }

    /// Panic at `site` unless the value at `p` satisfies refinement `alias`.
    fn check_refine(&mut self, alias: &str, targs: &[Ty], p: &str, site: &str) {
        let rf = self.refine(alias, targs);
        let m = self.tmpv();
        let r = self.ins(&format!("call i32 @{rf}(ptr {p}, ptr {m})"));
        let c = self.ins(&format!("icmp ne i32 {r}, 0"));
        let good = self.guard(&c);
        self.emit(&format!("call void @mzl_panic_refine(ptr {site}, ptr {m})"));
        self.resume(&good);
    }

    // ===== expressions =====
    fn expr(&mut self, e: &'a Expr) -> Val {
        let outer = self.fx.at;
        self.fx.at = Some(e.span).filter(|s| s.line > 0).or(outer);
        let v = self.expr_here(e);
        self.fx.at = outer;
        v
    }

    fn expr_here(&mut self, e: &'a Expr) -> Val {
        let v = self.expr_kind(e);
        if let Some(Ty::Named(alias, targs)) = self.info.ann.narrow.get(&e.id) {
            let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
            let site = self.site(e.span);
            let p = self.bref(&v);
            self.check_refine(alias, &targs, &p, &site);
        }
        if let Some((tr, t)) = self.info.ann.dyn_coerce.get(&e.id) {
            return self.box_dyn(e, v, tr, t);
        }
        v
    }

    fn unit(&self) -> Val {
        Val::P("@UNIT".into(), K::Imm)
    }

    fn expr_kind(&mut self, e: &'a Expr) -> Val {
        match &e.kind {
            ExprKind::Int(n) => match self.info.ann.types.get(&e.id) {
                Some(Ty::Sized(k)) => Val::S(*k, sized_const(*k, *n)),
                _ => Val::I(n.to_string()),
            },
            ExprKind::Float(f) => Val::F(format!("0x{:016X}", f.to_bits())),
            ExprKind::Bool(b) => Val::B(b.to_string()),
            ExprKind::Unit => self.unit(),
            ExprKind::Str(segs) => {
                let xs: Vec<&'a Expr> = segs.iter().filter_map(|s| if let StrSeg::Expr(x) = s { Some(x) } else { None }).collect();
                if xs.is_empty() {
                    let s: String = segs.iter().map(|s| if let StrSeg::Lit(l) = s { l.as_str() } else { "" }).collect();
                    return self.kstr(&s);
                }
                let vals = self.eval_list(&xs);
                let b = self.ins("call ptr @mzl_sb_new()");
                let mut vi = vals.iter();
                for s in segs {
                    match s {
                        StrSeg::Lit(l) => {
                            let c = self.cs(l);
                            self.emit(&format!("call void @mzl_sb_put(ptr {b}, ptr {c}, i64 {})", l.len()));
                        }
                        StrSeg::Expr(_) => {
                            let v = vi.next().unwrap().clone();
                            let p = self.bref(&v);
                            self.emit(&format!("call void @mzl_sb_show(ptr {b}, ptr {p})"));
                        }
                    }
                }
                let t = self.tmpv();
                self.emit(&format!("call void @mzl_sb_done(ptr {b}, ptr {t})"));
                for v in &vals {
                    self.rel(v);
                }
                Val::P(t, K::Own)
            }
            ExprKind::Ident(n) => self.ident(e, n),
            ExprKind::List(items) | ExprKind::Tuple(items) => {
                let tag = if matches!(e.kind, ExprKind::List(_)) { 7 } else { 8 };
                let xs: Vec<&'a Expr> = items.iter().collect();
                let vals = self.eval_list(&xs);
                let t = self.tmpv();
                if vals.is_empty() {
                    self.emit(&format!("call void @mzl_vec_from(ptr {t}, i32 {tag}, ptr null, i64 0)"));
                } else {
                    let n = vals.len();
                    let taken: Vec<String> = vals.iter().map(|v| self.take(v)).collect();
                    let arr = self.array(n);
                    for (i, tv) in taken.iter().enumerate() {
                        let p = self.elem(&arr, n, i);
                        self.copy(tv, &p);
                    }
                    self.emit(&format!("call void @mzl_vec_from(ptr {t}, i32 {tag}, ptr {arr}, i64 {n})"));
                }
                Val::P(t, K::Own)
            }
            ExprKind::Unary(op, x) => {
                let v = self.expr(x);
                let r = match op {
                    UnOp::Not => {
                        let t = self.truth(&v);
                        Val::B(self.ins(&format!("xor i1 {t}, true")))
                    }
                    UnOp::Neg => {
                        let site = self.site(e.span);
                        match &v {
                            Val::I(x) => {
                                let ok = self.ins(&format!("icmp ne i64 {x}, -9223372036854775808"));
                                let good = self.guard(&ok);
                                let p = self.bref(&v);
                                let t = self.tmpv();
                                self.emit(&format!("call void @mzl_neg(ptr {t}, ptr {p}, ptr {site})"));
                                self.resume(&good);
                                Val::I(self.ins(&format!("sub i64 0, {x}")))
                            }
                            Val::F(x) => Val::F(self.ins(&format!("fneg double {x}"))),
                            Val::S(k, x) if k.signed() => {
                                let (k, w) = (*k, iw(*k));
                                let ok = self.ins(&format!("icmp ne {w} {x}, {}", sized_const(k, k.min())));
                                let good = self.guard(&ok);
                                let p = self.bref(&v);
                                let t = self.tmpv();
                                self.emit(&format!("call void @mzl_neg(ptr {t}, ptr {p}, ptr {site})"));
                                self.resume(&good);
                                Val::S(k, self.ins(&format!("sub {w} 0, {x}")))
                            }
                            _ => {
                                let p = self.bref(&v);
                                let t = self.tmpv();
                                self.emit(&format!("call void @mzl_neg(ptr {t}, ptr {p}, ptr {site})"));
                                Val::P(t, K::Imm)
                            }
                        }
                    }
                };
                self.rel(&v);
                r
            }
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => {
                let s = self.slot(Rep::B);
                let a = self.expr(l);
                let ta = self.truth(&a);
                self.emit(&format!("store i1 {ta}, ptr {s}"));
                self.rel(&a);
                let (rhs, end) = (self.label(), self.label());
                if *op == BinOp::And {
                    self.cbr(&ta, &rhs, &end);
                } else {
                    self.cbr(&ta, &end, &rhs);
                }
                self.lbl(&rhs);
                let b = self.expr(r);
                let tb = self.truth(&b);
                self.emit(&format!("store i1 {tb}, ptr {s}"));
                self.rel(&b);
                self.lbl(&end);
                Val::B(self.ins(&format!("load i1, ptr {s}")))
            }
            ExprKind::Binary(op, l, r) => {
                let vals = self.eval_list(&[&**l, &**r]);
                let site = self.site(e.span);
                let k = self.kind_of(e);
                if let (BinOp::Add, Val::P(a, K::Own), true) = (op, &vals[0], self.is_str(l) && self.is_str(r)) {
                    let b = self.bref(&vals[1]);
                    self.emit(&format!("call void @mzl_append(ptr {a}, ptr {b})"));
                    self.rel(&vals[1]);
                    return vals[0].clone();
                }
                if matches!(op, BinOp::Eq | BinOp::Ne) && self.is_str(l) && self.is_str(r) {
                    let (a, b) = (self.bref(&vals[0]), self.bref(&vals[1]));
                    let c = self.ins(&format!("call i32 @mzl_streq(ptr {a}, ptr {b})"));
                    let c = self.ins(&format!("icmp {} i32 {c}, 0", if *op == BinOp::Eq { "ne" } else { "eq" }));
                    self.rel(&vals[0]);
                    self.rel(&vals[1]);
                    return Val::B(c);
                }
                let res = self.binop(*op, &vals[0], &vals[1], &site, k);
                self.rel(&vals[0]);
                self.rel(&vals[1]);
                res
            }
            ExprKind::Range { lo, hi, inclusive } => {
                let vals = self.eval_list(&[&**lo, &**hi]);
                let site = self.site(e.span);
                let (a, b) = (self.bref(&vals[0]), self.bref(&vals[1]));
                let t = self.tmpv();
                self.emit(&format!("call void @mzl_range(ptr {t}, ptr {a}, ptr {b}, i32 {}, ptr {site})", *inclusive as i32));
                Val::P(t, K::Own)
            }
            ExprKind::Call { callee, args, .. } => self.call(e, callee, args),
            ExprKind::MethodCall { recv, args, .. } => {
                let is_static = matches!(&recv.applied().kind, ExprKind::Ident(n) if self.lookup(n).is_none()) && self.res(recv.id).is_none();
                self.method_like(e, recv, args, is_static)
            }
            ExprKind::Field { recv, name, .. } => self.field(e, recv, name),
            ExprKind::Index { recv, index } => {
                let vals = self.eval_list(&[&**recv, &**index]);
                let site = self.site(e.span);
                if !self.info.elided_bounds.contains(&e.id) {
                    let r = self.bref(&vals[0]);
                    let (t, child) = (self.ety(recv), self.ety(e));
                    let v = self.seg_get(&PSeg::Key(vals[1].clone()), t.as_ref(), child.as_ref(), &r, &site);
                    let v = self.child_val(e, &vals[0], v);
                    self.rel(&vals[1]);
                    return v;
                }
                let (r, k) = (self.bref(&vals[0]), self.bref(&vals[1]));
                let t = self.tmpv();
                // `--elide-proved-checks`: the bounds check was proved (docs/verify.md).
                self.emit(&format!("call void @mzl_index_nc(ptr {t}, ptr {r}, ptr {k})"));
                let v = self.borrow_from(e, &vals[0], t);
                self.rel(&vals[1]);
                v
            }
            ExprKind::Try(inner) => {
                // `impl From[E1] for E2`: the checker resolved a conversion for the error.
                let conv = match self.info.ann.res.get(&e.id) {
                    Some(Res::Method { self_ty, trait_name, trait_args, name, targs }) => {
                        let st = self.ty_now(self_ty);
                        let trait_args: Vec<Ty> = trait_args.iter().map(|t| self.ty_now(t)).collect();
                        let Some(d) = self.find_impl(&st, trait_name, &trait_args, name) else {
                            return self.unsup("M1300", e.span, &format!("the conversion `{name}` for `{st}`"));
                        };
                        let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                        let tyenv = self.generic_env(d, &targs, Some(&st), &trait_args);
                        let lent = d.params.first().is_some_and(|p| mizan_codegen_c::borrows_param(d, p));
                        Some((self.inst(d, tyenv), lent))
                    }
                    _ => None,
                };
                let v = self.expr(inner);
                let v = self.own(v);
                let p = self.take(&v);
                let site = self.site(e.span);
                let g = self.ins(&format!("call i32 @mzl_try_good(ptr {p}, ptr {site})"));
                let c = self.ins(&format!("icmp ne i32 {g}, 0"));
                let (good, bad) = (self.label(), self.label());
                self.cbr(&c, &good, &bad);
                self.lbl(&bad);
                if let Some((c, lent)) = conv {
                    self.convert_error(&p, &c, lent, &site);
                }
                self.ret_to(&Val::P(p.clone(), K::Own));
                self.lbl(&good);
                let t = self.tmpv();
                self.emit(&format!("call void @mzl_unwrap0(ptr {t}, ptr {p})"));
                self.result(e, t)
            }
            ExprKind::With { recv, updates } => {
                let v = self.expr(recv);
                let site = self.site(e.span);
                let p = self.bref(&v);
                let t = self.tmpv();
                let f = if matches!(v, Val::P(_, K::Own)) { "mzl_with_own" } else { "mzl_with_copy" };
                self.emit(&format!("call void @{f}(ptr {t}, ptr {p}, ptr {site})"));
                self.hold(&Val::P(t.clone(), K::Own));
                for u in updates {
                    match u {
                        Update::Field(f, _, x) => {
                            let x = self.expr(x);
                            let fid = self.fid(f);
                            let tx = self.take(&x);
                            self.emit(&format!("call void @mzl_with_field(ptr {t}, i32 {fid}, ptr {tx})"));
                        }
                        Update::Key(k, x) => {
                            let vals = self.eval_list(&[k, x]);
                            let (tk, tx) = (self.take(&vals[0]), self.take(&vals[1]));
                            self.emit(&format!("call void @mzl_with_key(ptr {t}, ptr {tk}, ptr {tx})"));
                        }
                    }
                }
                self.fx.rs.pop();
                self.emit(&format!("call void @mzl_recheck(ptr {t}, ptr {site})"));
                Val::P(t, K::Own)
            }
            ExprKind::If { cond, then, els } => {
                let c = self.expr(cond);
                let rep = self.rep_e(e);
                let s = Slot { ptr: self.slot(rep), rep };
                let tc = self.truth(&c);
                let (th, el, end) = (self.label(), self.label(), self.label());
                self.cbr(&tc, &th, &el);
                self.lbl(&th);
                let v = self.expr(then);
                self.store_into(&s, &v);
                self.br(&end);
                self.lbl(&el);
                match els {
                    Some(x) => {
                        let v = self.expr(x);
                        self.store_into(&s, &v);
                    }
                    None => {
                        let u = self.unit();
                        self.store_into(&s, &u);
                    }
                }
                self.lbl(&end);
                let k = self.kind_of(e);
                self.slot_val(&s, k)
            }
            ExprKind::Match { scrut, arms } => self.match_expr(e, scrut, arms),
            ExprKind::Block(stmts) => self.block(stmts),
            ExprKind::Lambda { params, body, .. } => self.lambda(e, params, body),
            ExprKind::While { cond, invariants, decreases, body } => {
                let (top, end) = (self.label(), self.label());
                self.fx.loops.push(Lp { brk: end.clone(), cont: top.clone(), val: None });
                let (dp, dh) = (self.slot(Rep::I), self.slot(Rep::B));
                // No measure yet, also when this loop starts again inside another one.
                self.emit(&format!("store i1 false, ptr {dh}"));
                self.lbl(&top);
                for inv in invariants {
                    let c = self.expr(inv);
                    let site = self.site(inv.span);
                    self.check_contract(&c, "loop invariant failed:", inv, &site, None);
                    self.rel(&c);
                }
                let c = self.expr(cond);
                let tc = self.truth(&c);
                let go = self.label();
                self.cbr(&tc, &go, &end);
                self.lbl(&go);
                self.rel(&c);
                if let Some(d) = decreases {
                    let m = self.expr(d);
                    let site = self.site(d.span);
                    let mv = match &m {
                        Val::I(x) => x.clone(),
                        _ => {
                            let p = self.bref(&m);
                            let tg = self.ins(&format!("load i32, ptr {p}"));
                            let isint = self.ins(&format!("icmp eq i32 {tg}, 2"));
                            let x = self.unbox_i(&m);
                            self.ins(&format!("select i1 {isint}, i64 {x}, i64 0"))
                        }
                    };
                    let ok = self.ins(&format!("icmp sge i64 {mv}, 0"));
                    let good = self.guard(&ok);
                    let nb = self.ins(&format!("call ptr @mzl_fmt_neg(i64 {mv})"));
                    self.contract("loop measure is negative:", d, &site, Some(&nb));
                    self.resume(&good);
                    let h = self.ins(&format!("load i1, ptr {dh}"));
                    let pv = self.ins(&format!("load i64, ptr {dp}"));
                    let ge = self.ins(&format!("icmp sge i64 {mv}, {pv}"));
                    let bad = self.ins(&format!("and i1 {h}, {ge}"));
                    let ok2 = self.ins(&format!("xor i1 {bad}, true"));
                    let good = self.guard(&ok2);
                    let nb = self.ins(&format!("call ptr @mzl_fmt_nodec(i64 {pv}, i64 {mv})"));
                    self.contract("loop measure did not decrease:", d, &site, Some(&nb));
                    self.resume(&good);
                    self.emit(&format!("store i64 {mv}, ptr {dp}\n  store i1 true, ptr {dh}"));
                    self.rel(&m);
                }
                self.rs_push(RK::Loop);
                let v = self.expr(body);
                self.rel(&v);
                self.fx.rs.pop();
                self.br(&top);
                self.lbl(&end);
                self.fx.loops.pop();
                self.unit()
            }
            ExprKind::For { pat, iter, body } => {
                let pair = match &pat.kind {
                    PatKind::Tuple(ps) if ps.len() == 2 => Some(ps),
                    _ => None,
                };
                self.for_loop(iter, pair.is_some(), &mut |g, x| {
                    // The loop holds what it walks over, so its variables can borrow.
                    g.fx.lend = true;
                    match (pair, &x) {
                        (Some(ps), Elem::Entry(k, v)) => {
                            g.bind_pat(&ps[0], k);
                            g.bind_pat(&ps[1], v);
                        }
                        (_, Elem::Val(x) | Elem::Entry(x, _)) => g.bind_pat(pat, x),
                    }
                    g.fx.lend = false;
                    let v = g.expr(body);
                    g.rel(&v);
                });
                self.unit()
            }
            ExprKind::Loop(body) => {
                let rep = self.rep_e(e);
                let s = Slot { ptr: self.slot(rep), rep };
                let (top, end) = (self.label(), self.label());
                self.fx.loops.push(Lp { brk: end.clone(), cont: top.clone(), val: Some(s.clone()) });
                self.lbl(&top);
                self.rs_push(RK::Loop);
                let v = self.expr(body);
                self.rel(&v);
                self.fx.rs.pop();
                self.br(&top);
                self.lbl(&end);
                self.fx.loops.pop();
                let k = self.kind_of(e);
                self.slot_val(&s, k)
            }
            ExprKind::Break(v) => {
                let Some(lp) = self.fx.loops.last().cloned() else { return self.unsup("M1300", e.span, "`break` here") };
                match (v, &lp.val) {
                    (Some(x), Some(s)) => {
                        let x = self.expr(x);
                        self.store_into(s, &x);
                    }
                    (Some(x), None) => {
                        let x = self.expr(x);
                        self.rel(&x);
                    }
                    (None, Some(s)) => {
                        let u = self.unit();
                        self.store_into(s, &u);
                    }
                    (None, None) => {}
                }
                self.exit_drops(RK::Loop);
                self.br(&lp.brk);
                self.unit()
            }
            ExprKind::MacroCall(_) | ExprKind::Quote(_) => self.unsup("M1300", e.span, "an unexpanded macro use"),
            ExprKind::TypeArgs { .. } => self.unsup("M1300", e.span, "explicit type arguments"),
            ExprKind::Continue => {
                let Some(lp) = self.fx.loops.last().cloned() else { return self.unsup("M1300", e.span, "`continue` here") };
                self.exit_drops(RK::Loop);
                self.br(&lp.cont);
                self.unit()
            }
            ExprKind::Return(v) => {
                let x = match v {
                    Some(x) => self.expr(x),
                    None => self.unit(),
                };
                self.ret_to(&x);
                self.unit()
            }
            ExprKind::Quant { forall, var, iter, body } => {
                let s = self.slot(Rep::B);
                let f = *forall;
                self.emit(&format!("store i1 {f}, ptr {s}"));
                let name = var.0.clone();
                self.for_loop(iter, false, &mut |g, x| {
                    let (Elem::Val(x) | Elem::Entry(x, _)) = x;
                    let rep = match &x {
                        Val::I(_) => Rep::I,
                        Val::S(k, _) => Rep::S(*k),
                        Val::F(_) => Rep::F,
                        Val::B(_) => Rep::B,
                        Val::P(..) => Rep::P,
                    };
                    let l = g.new_local(&name, rep);
                    if rep == Rep::P {
                        g.drop_p(&l.ptr);
                    }
                    g.store_into(&l, &x);
                    let b = g.expr(body);
                    let tb = g.truth(&b);
                    let differs = g.ins(&format!("icmp ne i1 {tb}, {f}"));
                    let (set, cont) = (g.label(), g.label());
                    g.cbr(&differs, &set, &cont);
                    g.lbl(&set);
                    g.emit(&format!("store i1 {}, ptr {s}", !f));
                    let brk = g.fx.loops.last().unwrap().brk.clone();
                    g.br(&brk);
                    g.lbl(&cont);
                    g.rel(&b);
                });
                Val::B(self.ins(&format!("load i1, ptr {s}")))
            }
            ExprKind::Scope { deadline, param, body } => self.scope_expr(e, deadline.as_deref(), &param.0, body),
            ExprKind::Channel { capacity, .. } => {
                let v = self.expr(capacity);
                let (site, csite) = (self.site(e.span), self.site(capacity.span));
                let p = self.bref(&v);
                let t = self.tmpv();
                self.emit(&format!("call void @mzl_channel(ptr {t}, ptr {p}, ptr {csite}, ptr {site})"));
                self.rel(&v);
                Val::P(t, K::Own)
            }
            ExprKind::Select { arms } => self.select_expr(e, arms),
        }
    }

    /// `a op b` for every operator but `and`/`or`: unboxed when both sides are, else through
    /// the runtime's generic `mz_arith`/`mz_eq`/`mz_cmpop`.
    fn binop(&mut self, op: BinOp, a: &Val, b: &Val, site: &str, k: K) -> Val {
        let cmp = |op: BinOp| match op {
            BinOp::Lt => Some(("slt", 0)),
            BinOp::Le => Some(("sle", 1)),
            BinOp::Gt => Some(("sgt", 2)),
            BinOp::Ge => Some(("sge", 3)),
            _ => None,
        };
        match (op, a, b) {
            (BinOp::Eq | BinOp::Ne, Val::I(x), Val::I(y)) => {
                let c = if op == BinOp::Eq { "eq" } else { "ne" };
                Val::B(self.ins(&format!("icmp {c} i64 {x}, {y}")))
            }
            (BinOp::Eq | BinOp::Ne, Val::S(k, x), Val::S(_, y)) => {
                let c = if op == BinOp::Eq { "eq" } else { "ne" };
                Val::B(self.ins(&format!("icmp {c} {} {x}, {y}", iw(*k))))
            }
            (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, Val::S(k, x), Val::S(_, y)) => {
                let c = match (op, k.signed()) {
                    (BinOp::Lt, true) => "slt",
                    (BinOp::Le, true) => "sle",
                    (BinOp::Gt, true) => "sgt",
                    (BinOp::Ge, true) => "sge",
                    (BinOp::Lt, false) => "ult",
                    (BinOp::Le, false) => "ule",
                    (BinOp::Gt, false) => "ugt",
                    _ => "uge",
                };
                Val::B(self.ins(&format!("icmp {c} {} {x}, {y}", iw(*k))))
            }
            (_, Val::S(k, x), Val::S(_, y)) => {
                let (k, x, y) = (*k, x.clone(), y.clone());
                Val::S(k, self.sized_arith(op, k, &x, &y, site))
            }
            (BinOp::Eq | BinOp::Ne, Val::B(x), Val::B(y)) => {
                let c = if op == BinOp::Eq { "eq" } else { "ne" };
                Val::B(self.ins(&format!("icmp {c} i1 {x}, {y}")))
            }
            (BinOp::Eq | BinOp::Ne, _, _) => {
                let (pa, pb) = (self.bref(a), self.bref(b));
                let r = self.ins(&format!("call i32 @mzl_eq(ptr {pa}, ptr {pb})"));
                let c = if op == BinOp::Eq { "ne" } else { "eq" };
                Val::B(self.ins(&format!("icmp {c} i32 {r}, 0")))
            }
            (_, Val::I(x), Val::I(y)) if cmp(op).is_some() => {
                let (c, _) = cmp(op).unwrap();
                Val::B(self.ins(&format!("icmp {c} i64 {x}, {y}")))
            }
            (_, Val::F(x), Val::F(y)) if cmp(op).is_some() => {
                // NaN compares false; otherwise the runtime's total order on the bits.
                let (c, _) = cmp(op).unwrap();
                let nan = self.ins(&format!("fcmp uno double {x}, {y}"));
                let mut keys = Vec::new();
                for z in [x, y] {
                    let bits = self.ins(&format!("bitcast double {z} to i64"));
                    let s = self.ins(&format!("ashr i64 {bits}, 63"));
                    let m = self.ins(&format!("lshr i64 {s}, 1"));
                    keys.push(self.ins(&format!("xor i64 {bits}, {m}")));
                }
                let r = self.ins(&format!("icmp {c} i64 {}, {}", keys[0], keys[1]));
                Val::B(self.ins(&format!("select i1 {nan}, i1 false, i1 {r}")))
            }
            (_, _, _) if cmp(op).is_some() => {
                let (_, n) = cmp(op).unwrap();
                let (pa, pb) = (self.bref(a), self.bref(b));
                let r = self.ins(&format!("call i32 @mzl_cmpop(i32 {n}, ptr {pa}, ptr {pb})"));
                Val::B(self.ins(&format!("icmp ne i32 {r}, 0")))
            }
            (_, Val::I(x), Val::I(y)) => Val::I(self.int_arith(op, x, y, site)),
            (BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem, Val::F(x), Val::F(y)) => {
                let i = match op {
                    BinOp::Add => "fadd",
                    BinOp::Sub => "fsub",
                    BinOp::Mul => "fmul",
                    BinOp::Div => "fdiv",
                    _ => "frem",
                };
                Val::F(self.ins(&format!("{i} double {x}, {y}")))
            }
            _ => {
                let (pa, pb) = (self.bref(a), self.bref(b));
                let t = self.tmpv();
                self.emit(&format!("call void @mzl_arith(ptr {t}, i32 {}, ptr {pa}, ptr {pb}, ptr {site})", opcode(op)));
                Val::P(t, k)
            }
        }
    }

    fn int_arith(&mut self, op: BinOp, x: &str, y: &str, site: &str) -> String {
        let o = opcode(op);
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                let f = match op {
                    BinOp::Add => "sadd",
                    BinOp::Sub => "ssub",
                    _ => "smul",
                };
                let r = self.ins(&format!("call {{i64, i1}} @llvm.{f}.with.overflow.i64(i64 {x}, i64 {y})"));
                let v = self.ins(&format!("extractvalue {{i64, i1}} {r}, 0"));
                let ov = self.ins(&format!("extractvalue {{i64, i1}} {r}, 1"));
                let ok = self.ins(&format!("xor i1 {ov}, true"));
                let good = self.guard(&ok);
                self.emit(&format!("call void @mzl_ovf(i32 {o}, i64 {x}, i64 {y}, ptr {site})"));
                self.resume(&good);
                v
            }
            BinOp::Div | BinOp::Rem => {
                let nz = self.ins(&format!("icmp ne i64 {y}, 0"));
                let good = self.guard(&nz);
                self.emit(&format!("call void @mzl_divzero(i32 {o}, i64 {x}, ptr {site})"));
                self.resume(&good);
                let a = self.ins(&format!("icmp eq i64 {x}, -9223372036854775808"));
                let b = self.ins(&format!("icmp eq i64 {y}, -1"));
                let ov = self.ins(&format!("and i1 {a}, {b}"));
                let ok = self.ins(&format!("xor i1 {ov}, true"));
                let good = self.guard(&ok);
                self.emit(&format!("call void @mzl_ovf(i32 {o}, i64 {x}, i64 {y}, ptr {site})"));
                self.resume(&good);
                self.ins(&format!("{} i64 {x}, {y}", if op == BinOp::Div { "sdiv" } else { "srem" }))
            }
            BinOp::AddWrap => self.ins(&format!("add i64 {x}, {y}")),
            BinOp::SubWrap => self.ins(&format!("sub i64 {x}, {y}")),
            BinOp::AddSat | BinOp::SubSat | BinOp::MulSat => self.saturating(op, true, "i64", x, y),
            _ => self.ins(&format!("mul i64 {x}, {y}")),
        }
    }

    /// `x +| y`, `x -| y`, `x *| y` at width `w` through LLVM's saturating intrinsics.
    fn saturating(&mut self, op: BinOp, signed: bool, w: &str, x: &str, y: &str) -> String {
        let s = if signed { "s" } else { "u" };
        if op == BinOp::MulSat {
            let f = format!("llvm.{s}mul.fix.sat.{w}");
            self.decls.insert(format!("declare {w} @{f}({w}, {w}, i32)"));
            self.ins(&format!("call {w} @{f}({w} {x}, {w} {y}, i32 0)"))
        } else {
            let f = format!("llvm.{s}{}.sat.{w}", if op == BinOp::AddSat { "add" } else { "sub" });
            self.decls.insert(format!("declare {w} @{f}({w}, {w})"));
            self.ins(&format!("call {w} @{f}({w} {x}, {w} {y})"))
        }
    }

    /// Arithmetic on two unboxed values of sized type `k` (docs/integers.md): checked operators
    /// through `llvm.{s,u}*.with.overflow` at the type's width, wrapping ones as plain IR
    /// arithmetic, saturating ones through the `.sat` intrinsics. On a failure the operands are
    /// boxed and handed to the runtime, which reports the panic exactly as the C backend does.
    fn sized_arith(&mut self, op: BinOp, k: IntKind, x: &str, y: &str, site: &str) -> String {
        let w = iw(k);
        let s = if k.signed() { "s" } else { "u" };
        let fail = |g: &mut Self| {
            let (pa, pb) = (g.bref(&Val::S(k, x.to_string())), g.bref(&Val::S(k, y.to_string())));
            let t = g.tmpv();
            g.emit(&format!("call void @mzl_arith(ptr {t}, i32 {}, ptr {pa}, ptr {pb}, ptr {site})", opcode(op)));
        };
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                let f = format!("llvm.{s}{}.with.overflow.{w}", match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    _ => "mul",
                });
                if !(k.signed() && k.bits() == 64) {
                    // The signed i64 forms are declared for `Int` in DECLS.
                    self.decls.insert(format!("declare {{{w}, i1}} @{f}({w}, {w})"));
                }
                let r = self.ins(&format!("call {{{w}, i1}} @{f}({w} {x}, {w} {y})"));
                let v = self.ins(&format!("extractvalue {{{w}, i1}} {r}, 0"));
                let ov = self.ins(&format!("extractvalue {{{w}, i1}} {r}, 1"));
                let ok = self.ins(&format!("xor i1 {ov}, true"));
                let good = self.guard(&ok);
                fail(self);
                self.resume(&good);
                v
            }
            BinOp::Div | BinOp::Rem => {
                let mut ok = self.ins(&format!("icmp ne {w} {y}, 0"));
                if k.signed() {
                    let a = self.ins(&format!("icmp eq {w} {x}, {}", sized_const(k, k.min())));
                    let b = self.ins(&format!("icmp eq {w} {y}, -1"));
                    let ov = self.ins(&format!("and i1 {a}, {b}"));
                    let nov = self.ins(&format!("xor i1 {ov}, true"));
                    ok = self.ins(&format!("and i1 {ok}, {nov}"));
                }
                let good = self.guard(&ok);
                fail(self);
                self.resume(&good);
                let i = match (op, k.signed()) {
                    (BinOp::Div, true) => "sdiv",
                    (BinOp::Div, false) => "udiv",
                    (_, true) => "srem",
                    _ => "urem",
                };
                self.ins(&format!("{i} {w} {x}, {y}"))
            }
            BinOp::AddWrap => self.ins(&format!("add {w} {x}, {y}")),
            BinOp::SubWrap => self.ins(&format!("sub {w} {x}, {y}")),
            BinOp::MulWrap => self.ins(&format!("mul {w} {x}, {y}")),
            _ => self.saturating(op, k.signed(), w, x, y),
        }
    }

    /// A child (through runtime accessor result `t`, a non-owning copy) of `parent`.
    fn borrow_from(&mut self, e: &Expr, parent: &Val, t: String) -> Val {
        let sc = self.scalar(e);
        self.child_of(sc, parent, t)
    }

    /// `borrow_from` for a child that is a scalar or not.
    fn child_of(&mut self, sc: bool, parent: &Val, t: String) -> Val {
        if matches!(parent, Val::P(_, K::Own)) {
            self.emit(&format!("call void @mzl_dup(ptr {t})"));
            self.rel(parent);
            Val::P(t, if sc { K::Imm } else { K::Own })
        } else {
            Val::P(t, if sc { K::Imm } else { K::Bor })
        }
    }

    /// Replace the `Err` at `p` with the `Err` of what `from` (the function `c`) makes of its
    /// error. `from` borrows its argument or takes it over.
    fn convert_error(&mut self, p: &str, c: &str, lent: bool, site: &str) {
        let sig = self.sigs[c].clone();
        let ex = self.tmpv();
        self.emit(&format!("call void @mzl_unwrap0(ptr {ex}, ptr {p})"));
        let arg = match sig.params.first().copied() {
            Some(rep) if rep != Rep::P => {
                let x = self.payload(&ex, rep);
                self.arg(&x, rep)
            }
            _ => format!("ptr {ex}"),
        };
        let made = self.tmpv();
        if sig.ret == Rep::P {
            self.emit(&format!("call void @{c}(ptr {made}, {arg}, ptr {site})"));
        } else {
            let r = self.ins(&format!("call {} @{c}({arg}, ptr {site})", sig.ret.ll()));
            self.store_boxed(&made, &val_of(sig.ret, r));
        }
        self.emit(&format!("call void @mzl_err(ptr {p}, ptr {made})"));
        if lent {
            self.drop_p(&ex);
        }
    }

    fn ret_to(&mut self, v: &Val) {
        match self.fx.ret.clone() {
            Some((s, l)) => {
                self.store_into(&s, v);
                self.exit_drops(RK::Boundary);
                self.br(&l);
            }
            None => {
                let s = self.fx.ret_slot.clone().expect("return slot");
                self.store_into(&s, v);
                self.exit_drops(RK::Boundary);
                self.br("mz_done");
            }
        }
    }

    /// `scope(deadline: d) { s => body }`: the body runs inline under a panic catcher
    /// (`_setjmp`), exactly as in the C backend.
    fn scope_expr(&mut self, e: &'a Expr, deadline: Option<&'a Expr>, param: &str, body: &'a Expr) -> Val {
        let site = self.site(e.span);
        let dl = match deadline {
            Some(Expr { kind: ExprKind::Ident(n), .. }) if n == "none" => "-1".to_string(),
            Some(x) => {
                let v = self.expr(x);
                let p = self.bref(&v);
                let ms = self.ins(&format!("call i64 @mzl_ms(ptr {p})"));
                self.rel(&v);
                ms
            }
            None => "-1".to_string(),
        };
        let t = self.tmpv();
        let lbl = self.label();
        let k = self.next();
        let _ = writeln!(self.fx.decls, "  %scs{k} = alloca ptr\n  %cc{k} = alloca [512 x i8], align 16");
        let sc = self.ins(&format!("call ptr @mzl_scope_begin(i64 {dl})"));
        self.emit(&format!("store volatile ptr {sc}, ptr %scs{k}"));
        let mark = self.fx.env.len();
        let l = self.new_local(param, Rep::P);
        self.drop_p(&l.ptr);
        self.emit(&format!("call void @mzl_scope_obj(ptr {}, ptr {sc})", l.ptr));
        self.emit(&format!("call void @mzl_catch_push(ptr %cc{k})"));
        let r = self.ins(&format!("call i32 @_setjmp(ptr %cc{k}) #0"));
        let z = self.ins(&format!("icmp eq i32 {r}, 0"));
        let (bodyl, caught, join) = (self.label(), self.label(), self.label());
        self.cbr(&z, &bodyl, &caught);
        self.lbl(&bodyl);
        let ts = Slot { ptr: t.clone(), rep: Rep::P };
        let saved = self.fx.ret.replace((ts.clone(), lbl.clone()));
        self.rs_push(RK::Boundary);
        let v = self.expr(body);
        self.store_into(&ts, &v);
        self.rs_pop();
        self.fx.ret = saved;
        self.lbl(&lbl);
        self.emit(&format!("call void @mzl_catch_pop(ptr %cc{k})"));
        self.br(&join);
        self.lbl(&caught);
        let sc2 = self.ins(&format!("load volatile ptr, ptr %scs{k}"));
        let ign = self.tmpv();
        self.emit(&format!("call void @mzl_scope_end(ptr {ign}, ptr {sc2}, ptr @UNIT, i32 1, ptr {site})"));
        self.lbl(&join);
        self.drop_p(&l.ptr);
        self.set_unit(&l.ptr);
        let sc3 = self.ins(&format!("load volatile ptr, ptr %scs{k}"));
        let t2 = self.tmpv();
        self.emit(&format!("call void @mzl_scope_end(ptr {t2}, ptr {sc3}, ptr {t}, i32 0, ptr {site})"));
        self.fx.env.truncate(mark);
        Val::P(t2, K::Own)
    }

    /// Iterate a range, list or map; `each` compiles the body with the element.
    /// A `for` over `iter`; with `pair`, the entries of a map come as key and value.
    fn for_loop(&mut self, iter: &'a Expr, pair: bool, each: &mut dyn FnMut(&mut Self, Elem)) {
        let ity = self.ety(iter);
        let (top, body, cont, end) = (self.label(), self.label(), self.label(), self.label());
        let k = self.slot(Rep::I);
        let mut held = None;
        // Slots are zeroed once, at function entry; a loop may start again inside another, also
        // after a jump that left it early.
        let hold = |g: &mut Self, it: &Val| {
            let h = g.tmpv();
            g.fx.owned.push(h.clone());
            let t = g.take(it);
            g.drop_p(&h);
            g.copy(&t, &h);
            h
        };
        let test = |g: &mut Self, n: &str| {
            let kv = g.ins(&format!("load i64, ptr {k}"));
            let c = g.ins(&format!("icmp slt i64 {kv}, {n}"));
            g.cbr(&c, &body, &end);
            g.lbl(&body);
            kv
        };
        let x = match (&iter.kind, &ity) {
            (ExprKind::Range { lo, hi, inclusive }, Some(Ty::Range)) => {
                // The bounds are read directly: no range value is made.
                let vals = self.eval_list(&[&**lo, &**hi]);
                let (l, mut h) = (self.unbox_i(&vals[0]), self.unbox_i(&vals[1]));
                if *inclusive {
                    let ok = self.ins(&format!("icmp ne i64 {h}, 9223372036854775807"));
                    let good = self.guard(&ok);
                    let (site, m) = (self.site(iter.span), self.cs("integer overflow in range bound"));
                    self.emit(&format!("call void @mzl_panic(ptr {site}, ptr {m})"));
                    self.resume(&good);
                    h = self.ins(&format!("add i64 {h}, 1"));
                }
                self.emit(&format!("store i64 {l}, ptr {k}"));
                self.lbl(&top);
                Elem::Val(Val::I(test(self, &h)))
            }
            (_, Some(Ty::Range)) => {
                let (lo, hi) = (self.slot(Rep::I), self.slot(Rep::I));
                let it = self.expr(iter);
                let site = self.site(iter.span);
                let p = self.bref(&it);
                self.emit(&format!("call void @mzl_range_lohi(ptr {p}, ptr {lo}, ptr {hi}, ptr {site})"));
                self.rel(&it);
                let l0 = self.ins(&format!("load i64, ptr {lo}"));
                self.emit(&format!("store i64 {l0}, ptr {k}"));
                self.lbl(&top);
                let h = self.ins(&format!("load i64, ptr {hi}"));
                Elem::Val(Val::I(test(self, &h)))
            }
            (_, Some(Ty::Map(..))) if pair => {
                // Entries are read in place; the loop holds the map, so a change copies it.
                let it = self.expr(iter);
                let h = hold(self, &it);
                let c = format!("%cur{}", self.next());
                let (kp, vp) = (format!("{c}k"), format!("{c}v"));
                let _ = writeln!(self.fx.decls, "  {c} = alloca [3 x i64], align 8\n  {kp} = alloca ptr, align 8\n  {vp} = alloca ptr, align 8");
                self.emit(&format!("call void @mzl_cur(ptr {c}, ptr {h})"));
                self.lbl(&top);
                let more = self.ins(&format!("call i32 @mzl_step(ptr {c}, ptr {kp}, ptr {vp})"));
                let more = self.ins(&format!("icmp ne i32 {more}, 0"));
                self.cbr(&more, &body, &end);
                self.lbl(&body);
                let (a, b) = (self.ins(&format!("load ptr, ptr {kp}")), self.ins(&format!("load ptr, ptr {vp}")));
                held = Some(h);
                Elem::Entry(Val::P(a, K::Bor), Val::P(b, K::Bor))
            }
            _ => {
                let it = self.expr(iter);
                let elem = match &ity {
                    Some(Ty::List(t)) => Some(t.subst(&self.fx.tyenv)),
                    _ => None,
                };
                let bytes = matches!(&ity, Some(Ty::Named(b, _)) if b == "Bytes");
                let h = if elem.is_some() || bytes {
                    hold(self, &it)
                } else {
                    let h = self.tmpv();
                    self.fx.owned.push(h.clone());
                    self.drop_p(&h);
                    let p = self.bref(&it);
                    let site = self.site(iter.span);
                    self.emit(&format!("call void @mzl_iter_list(ptr {h}, ptr {p}, ptr {site})"));
                    self.rel(&it);
                    h
                };
                self.emit(&format!("store i64 0, ptr {k}"));
                self.lbl(&top);
                let len = if elem.is_some() {
                    "mzl_list_len"
                } else if bytes {
                    "mzl_bytes_len"
                } else {
                    "mzl_len"
                };
                let n = self.ins(&format!("call i64 @{len}(ptr {h})"));
                let kv = test(self, &n);
                let x = if bytes {
                    Val::I(self.ins(&format!("call i64 @mzl_byte(ptr {h}, i64 {kv})")))
                } else {
                    let f = if elem.is_some() { "mzl_vec_fld" } else { "mzl_elem" };
                    let q = self.ins(&format!("call ptr @{f}(ptr {h}, i64 {kv})"));
                    match elem.map(|t| self.rep_ty(&t)) {
                        None | Some(Rep::P) => Val::P(q, K::Bor),
                        Some(rep) => self.payload(&q, rep),
                    }
                };
                held = Some(h);
                Elem::Val(x)
            }
        };
        self.fx.loops.push(Lp { brk: end.clone(), cont: cont.clone(), val: None });
        let (mark, smark) = (self.fx.env.len(), self.fx.scope.len());
        self.rs_push(RK::Loop);
        self.rs_push(RK::Block);
        each(self, x);
        self.rs_pop();
        self.fx.rs.pop();
        self.cleanup(mark, smark);
        self.fx.loops.pop();
        self.lbl(&cont);
        let kv = self.ins(&format!("load i64, ptr {k}"));
        let k1 = self.ins(&format!("add i64 {kv}, 1"));
        self.emit(&format!("store i64 {k1}, ptr {k}"));
        self.br(&top);
        self.lbl(&end);
        if let Some(h) = held {
            self.drop_p(&h);
            self.set_unit(&h);
        }
    }

    fn cleanup(&mut self, mark: usize, smark: usize) {
        let locals: Vec<String> = self.fx.scope.drain(smark..).collect();
        for l in locals {
            self.drop_p(&l);
            self.set_unit(&l);
        }
        self.fx.env.truncate(mark);
    }

    fn ident(&mut self, e: &'a Expr, n: &str) -> Val {
        if self.fx.in_old {
            if let Some(s) = self.lookup(&format!("old${n}")) {
                return self.slot_val(&s, K::Bor);
            }
        }
        if let Some(s) = self.lookup(n) {
            if s.rep == Rep::P && self.own_res().moves.contains(&e.id) && !self.fx.borrowed.contains(&s.ptr) {
                // A resource moves out: the slot holds Unit from here on (docs/resources.md).
                let t = self.tmpv();
                self.copy(&s.ptr, &t);
                self.set_unit(&s.ptr);
                return Val::P(t, K::Own);
            }
            return self.slot_val(&s, K::Bor);
        }
        match self.res(e.id) {
            Some(Res::Fn { name, targs }) => {
                let Some(d) = self.fns.get(name.as_str()).copied() else { return self.unsup("M1300", e.span, "this function") };
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                let tyenv = self.generic_env(d, &targs, None, &[]);
                let c = self.inst(d, tyenv);
                self.fn_value(d, &c)
            }
            Some(Res::Variant { enum_name, variant }) => self.nullary(enum_name, variant, e.span),
            _ => self.unsup("M1300", e.span, &format!("the name `{n}` here")),
        }
    }

    fn lambda(&mut self, e: &'a Expr, params: &'a [Param], body: &'a Expr) -> Val {
        let mut names: Vec<String> = Vec::new();
        visit(body, &mut |x| {
            if let ExprKind::Ident(n) = &x.kind {
                if !names.contains(n) {
                    names.push(n.clone());
                }
            }
        });
        let captured: Vec<(String, Slot)> = names.into_iter().filter_map(|n| self.lookup(&n).map(|c| (n, c))).collect();
        let par_rep: Vec<Rep> = match self.ety(e) {
            Some(Ty::Fn(ps, _)) => ps.iter().map(|t| self.rep_ty(t)).collect(),
            _ => Vec::new(),
        };
        let name = mizan_codegen_c::names::unique(&mut self.symbols, format!("{}__closure", self.fx.symbol));
        let tyenv = self.fx.tyenv.clone();
        let caps: Vec<String> = self.own_res().move_caps.get(&body.id).cloned().unwrap_or_default();
        let saved = std::mem::replace(&mut self.fx, Fx { tyenv, ..Fx::default() });
        self.fx.display = format!("closure in {}", saved.display);
        self.debug_function(&name, body.span);
        let rs = Slot { ptr: self.tmpv(), rep: Rep::P };
        self.fx.ret_slot = Some(rs.clone());
        self.rs_push(RK::Boundary);
        self.enter();
        for (i, (n, c)) in captured.iter().enumerate() {
            let l = self.new_local(n, c.rep);
            let p = self.ins(&format!("call ptr @mzl_env(ptr %self, i32 {i})"));
            if c.rep != Rep::P {
                let v = self.payload(&p, c.rep);
                self.store_into(&l, &v);
                continue;
            }
            self.copy(&p, &l.ptr);
            self.emit(&format!("call void @mzl_dup(ptr {})", l.ptr));
            if caps.contains(n) {
                self.add_owner(&l.ptr);
            }
        }
        for (i, p) in params.iter().enumerate() {
            let rep = par_rep.get(i).copied().unwrap_or(Rep::P);
            if p.inout {
                let a = self.ins(&format!("getelementptr inbounds %V, ptr %a, i64 {i}"));
                let ptr = self.lent_place(&a);
                self.fx.env.push((p.name.clone(), Slot { ptr, rep: Rep::P }));
                continue;
            }
            let l = self.new_local(&p.name, rep);
            let a = self.ins(&format!("getelementptr inbounds %V, ptr %a, i64 {i}"));
            if rep != Rep::P {
                let v = self.payload(&a, rep);
                self.store_into(&l, &v);
                continue;
            }
            self.copy(&a, &l.ptr);
        }
        let v = self.expr(body);
        self.store_into(&rs, &v);
        self.rs_pop();
        self.lbl("mz_done");
        self.emit("call void @mzl_leave()");
        self.drops();
        self.ret_v_abi(&rs.ptr);
        self.func_text(&format!("define internal {{i64, i64}} @{name}(ptr %self, ptr %a, ptr %site)"));
        self.fx = saved;
        let t = self.tmpv();
        if captured.is_empty() {
            self.emit(&format!("call void @mzl_closure(ptr {t}, ptr @{name}, i32 0, ptr null)"));
        } else {
            let n = captured.len();
            let arr = self.array(n);
            for (i, (_, s)) in captured.iter().enumerate() {
                let v = self.slot_val(s, K::Bor);
                let p = self.elem(&arr, n, i);
                self.dup_into(&p, &v);
            }
            self.emit(&format!("call void @mzl_closure(ptr {t}, ptr @{name}, i32 {n}, ptr {arr})"));
        }
        // Resources a `spawn` closure moves in now belong to the task.
        for (n, s) in &captured {
            if caps.contains(n) && s.rep == Rep::P {
                self.drop_p(&s.ptr);
                self.set_unit(&s.ptr);
            }
        }
        Val::P(t, K::Own)
    }

    /// `x` as a statement: a resource nobody wants drops at once.
    fn statement(&mut self, x: &'a Expr) -> Val {
        let v = self.expr(x);
        let owned = self.own_res().drop_now.contains(&x.id);
        if !owned && !self.info.ann.unwanted.contains(&x.id) {
            return v;
        }
        if owned {
            let p = self.bref(&v);
            self.emit(&format!("call void @mzl_rdrop(ptr {p}, ptr %site)"));
        }
        self.rel(&v);
        self.unit()
    }

    fn block(&mut self, stmts: &'a [Stmt]) -> Val {
        let (mark, smark) = (self.fx.env.len(), self.fx.scope.len());
        self.rs_push(RK::Block);
        let mut last = self.unit();
        for (i, s) in stmts.iter().enumerate() {
            self.fx.at = Some(s.span).filter(|s| s.line > 0).or(self.fx.at);
            match &s.kind {
                StmtKind::Expr(x) => {
                    let v = self.statement(x);
                    if i + 1 == stmts.len() {
                        last = self.own(v);
                    } else {
                        self.rel(&v);
                    }
                }
                StmtKind::Let { pat, value, .. } => match value {
                    Some(x) => {
                        let v = self.expr(x);
                        if self.own_res().drop_now.contains(&x.id) {
                            let p = self.bref(&v);
                            self.emit(&format!("call void @mzl_rdrop(ptr {p}, ptr %site)"));
                            self.rel(&v);
                        } else if let PatKind::Bind(n) = &pat.kind {
                            let rep = self.rep_pat(pat).unwrap_or_else(|| self.rep_e(x));
                            if rep == Rep::P {
                                let tv = self.take(&v);
                                let l = self.new_local(n, Rep::P);
                                self.drop_p(&l.ptr);
                                self.copy(&tv, &l.ptr);
                                if self.own_res().owners.contains(&pat.id) {
                                    self.add_owner(&l.ptr);
                                }
                            } else {
                                let l = self.new_local(n, rep);
                                self.store_into(&l, &v);
                            }
                        } else {
                            self.bind_pat(pat, &v);
                            self.rel(&v);
                        }
                    }
                    None => {
                        if let PatKind::Bind(n) = &pat.kind {
                            let l = self.new_local(n, Rep::P);
                            self.drop_p(&l.ptr);
                            self.set_unit(&l.ptr);
                            if self.own_res().owners.contains(&pat.id) {
                                self.add_owner(&l.ptr);
                            }
                        }
                    }
                },
                StmtKind::Assign { target, op, value } => self.assign(s.span, target, *op, value),
                StmtKind::Assert(x) => {
                    let c = self.expr(x);
                    let site = self.site(x.span);
                    self.check_contract(&c, "assertion failed:", x, &site, None);
                    self.rel(&c);
                }
            }
        }
        self.rs_pop();
        self.cleanup(mark, smark);
        last
    }

    fn bind_pat(&mut self, p: &Pattern, src: &Val) {
        match &p.kind {
            PatKind::Bind(n) => {
                let rep = self.rep_pat(p).unwrap_or(Rep::P);
                if rep == Rep::P {
                    if self.fx.lend && !self.own_res().owners.contains(&p.id) {
                        let l = Slot { ptr: self.tmpv(), rep: Rep::P };
                        let from = self.bref(src);
                        self.copy(&from, &l.ptr);
                        self.fx.borrowed.push(l.ptr.clone());
                        self.declare(n, &l.ptr, Rep::P, 0, false);
                        self.fx.env.push((n.clone(), l));
                        return;
                    }
                    let l = self.new_local(n, Rep::P);
                    self.drop_p(&l.ptr);
                    self.dup_into(&l.ptr, src);
                    if self.own_res().owners.contains(&p.id) {
                        self.add_owner(&l.ptr);
                    }
                } else {
                    let l = self.new_local(n, rep);
                    self.store_into(&l, src);
                }
            }
            PatKind::Tuple(ps) => {
                let s = self.bref(src);
                for (i, sp) in ps.iter().enumerate() {
                    let x = self.ins(&format!("call ptr @mzl_elem(ptr {s}, i64 {i})"));
                    self.bind_pat(sp, &Val::P(x, K::Bor));
                }
            }
            PatKind::Or(_) => {
                // Borrow each name's value from the first alternative that matches, then bind it.
                let to: Vec<(&Pattern, String)> = p.binders().into_iter().map(|b| (b, self.tmpv())).collect();
                if to.is_empty() {
                    return;
                }
                let s = self.bref(src);
                self.pat_sources(p, &s, &to);
                for (b, t) in &to {
                    self.bind_pat(b, &Val::P(t.clone(), K::Bor));
                }
            }
            PatKind::Variant { name, fields, positional, .. } => {
                let s = self.bref(src);
                for (i, sp) in positional.iter().enumerate() {
                    let t = self.tmpv();
                    let x = self.ins(&format!("call ptr @mzl_var_at(ptr {s}, i64 {i}, ptr {t})"));
                    self.bind_pat(sp, &Val::P(x, K::Bor));
                }
                for pf in fields {
                    let x = self.field_of(&s, name, &pf.name);
                    self.bind_pat(&pf.pat, &Val::P(x, K::Bor));
                }
            }
            _ => {}
        }
    }

    /// Copy into each slot of `to`, as a borrow, the value that `p`, which matches `src`, binds to
    /// its name.
    fn pat_sources(&mut self, p: &Pattern, src: &str, to: &[(&Pattern, String)]) {
        match &p.kind {
            PatKind::Bind(n) => {
                if let Some((_, t)) = to.iter().find(|(b, _)| matches!(&b.kind, PatKind::Bind(m) if m == n)) {
                    self.copy(src, t);
                }
            }
            PatKind::Tuple(ps) => {
                for (i, sp) in ps.iter().enumerate() {
                    let x = self.ins(&format!("call ptr @mzl_elem(ptr {src}, i64 {i})"));
                    self.pat_sources(sp, &x, to);
                }
            }
            PatKind::Variant { name, fields, positional, .. } => {
                for (i, sp) in positional.iter().enumerate() {
                    let t = self.tmpv();
                    let x = self.ins(&format!("call ptr @mzl_var_at(ptr {src}, i64 {i}, ptr {t})"));
                    self.pat_sources(sp, &x, to);
                }
                for pf in fields {
                    let x = self.field_of(src, name, &pf.name);
                    self.pat_sources(&pf.pat, &x, to);
                }
            }
            PatKind::Or(alts) if !p.binders().is_empty() => {
                let end = self.label();
                for (i, a) in alts.iter().enumerate() {
                    let next = self.label();
                    if i + 1 < alts.len() {
                        self.pat_test(a, src, &next);
                    }
                    self.pat_sources(a, src, to);
                    self.br(&end);
                    if i + 1 < alts.len() {
                        self.lbl(&next);
                    }
                }
                self.lbl(&end);
            }
            _ => {}
        }
    }

    /// A pointer to the field `field` of the variant `name` that `src` is known to hold.
    fn field_of(&mut self, src: &str, name: &str, field: &str) -> String {
        let t = self.tmpv();
        match self.field_places.get(&(name.to_string(), field.to_string())) {
            Some(Some(i)) => self.ins(&format!("call ptr @mzl_var_at(ptr {src}, i64 {i}, ptr {t})")),
            _ => {
                let fid = self.fid(field);
                self.ins(&format!("call ptr @mzl_var_fld(ptr {src}, i32 {fid}, ptr {t})"))
            }
        }
    }

    fn test(&mut self, c: &str, fail: &str) {
        let b = self.ins(&format!("icmp ne i32 {c}, 0"));
        let ok = self.label();
        self.cbr(&b, &ok, fail);
        self.lbl(&ok);
    }

    /// Branch to `fail` unless `src` matches `p` (the C backend's `pat_cond`, in order).
    fn pat_test(&mut self, p: &Pattern, src: &str, fail: &str) {
        match &p.kind {
            PatKind::Wild | PatKind::Bind(_) | PatKind::Macro(_) => {}
            PatKind::Or(alts) => {
                let ok = self.label();
                for (i, a) in alts.iter().enumerate() {
                    if i + 1 == alts.len() {
                        self.pat_test(a, src, fail);
                        self.br(&ok);
                    } else {
                        let next = self.label();
                        self.pat_test(a, src, &next);
                        self.br(&ok);
                        self.lbl(&next);
                    }
                }
                self.lbl(&ok);
            }
            PatKind::Int(n) => {
                let c = self.ins(&format!("call i32 @mzl_pat_int(ptr {src}, i64 {n})"));
                self.test(&c, fail);
            }
            PatKind::Range(a, b) => {
                let c = self.ins(&format!("call i32 @mzl_pat_range(ptr {src}, i64 {a}, i64 {b})"));
                self.test(&c, fail);
            }
            PatKind::Str(s) => {
                let Val::P(k, _) = self.kstr(s) else { unreachable!() };
                let c = self.ins(&format!("call i32 @mzl_pat_str(ptr {src}, ptr {k})"));
                self.test(&c, fail);
            }
            PatKind::Bool(b) => {
                let c = self.ins(&format!("call i32 @mzl_pat_bool(ptr {src}, i32 {})", *b as i32));
                self.test(&c, fail);
            }
            PatKind::Tuple(ps) => {
                let c = self.ins(&format!("call i32 @mzl_pat_tuple(ptr {src}, i64 {})", ps.len()));
                self.test(&c, fail);
                for (i, sp) in ps.iter().enumerate() {
                    let x = self.ins(&format!("call ptr @mzl_elem(ptr {src}, i64 {i})"));
                    self.pat_test(sp, &x, fail);
                }
            }
            PatKind::Variant { name, fields, positional, .. } => {
                let vid = self.vid(name);
                match self.fx.match_id.clone() {
                    Some((of, id)) if of == src => {
                        let b = self.ins(&format!("icmp eq i32 {id}, {vid}"));
                        let ok = self.label();
                        self.cbr(&b, &ok, fail);
                        self.lbl(&ok);
                    }
                    _ => {
                        let c = self.ins(&format!("call i32 @mzl_pat_var(ptr {src}, i32 {vid})"));
                        self.test(&c, fail);
                    }
                }
                for (i, sp) in positional.iter().enumerate() {
                    let c = self.ins(&format!("call i32 @mzl_var_has_at(ptr {src}, i32 {i})"));
                    self.test(&c, fail);
                    let t = self.tmpv();
                    let x = self.ins(&format!("call ptr @mzl_var_at(ptr {src}, i64 {i}, ptr {t})"));
                    self.pat_test(sp, &x, fail);
                }
                for pf in fields {
                    // The variant's name has matched, so a field with one known place is there.
                    let t = self.tmpv();
                    let x = match self.field_places.get(&(name.to_string(), pf.name.to_string())) {
                        Some(Some(i)) => self.ins(&format!("call ptr @mzl_var_at(ptr {src}, i64 {i}, ptr {t})")),
                        _ => {
                            let fid = self.fid(&pf.name);
                            let c = self.ins(&format!("call i32 @mzl_var_has(ptr {src}, i32 {fid})"));
                            self.test(&c, fail);
                            self.ins(&format!("call ptr @mzl_var_fld(ptr {src}, i32 {fid}, ptr {t})"))
                        }
                    };
                    self.pat_test(&pf.pat, &x, fail);
                }
            }
        }
    }

    fn match_expr(&mut self, e: &'a Expr, scrut: &'a Expr, arms: &'a [Arm]) -> Val {
        let s = self.expr(scrut);
        let mut sp = self.bref(&s);
        // A temporary scrutinee is held for the whole match, where nothing can change it.
        let owned = matches!(s, Val::P(_, K::Own));
        if owned {
            // Released at the end of the match, or later when a jump leaves the arm.
            let h = self.tmpv();
            self.drop_p(&h);
            self.copy(&sp, &h);
            self.fx.owned.push(h.clone());
            sp = h;
        }
        let rep = self.rep_e(e);
        let t = Slot { ptr: self.slot(rep), rep };
        let end = self.label();
        // With many variant arms the variant is read once, so the arms become a jump table.
        let outer_id = self.fx.match_id.take();
        if arms.iter().flat_map(|a| a.pat.alternatives()).filter(|p| matches!(p.kind, PatKind::Variant { .. })).count() >= 3 && !arms.iter().any(|a| a.guard.as_ref().is_some_and(|g| self.has_mut(g))) {
            let id = self.ins(&format!("call i32 @mzl_vid(ptr {sp})"));
            self.fx.match_id = Some((sp.clone(), id));
        }
        for arm in arms {
            let next = self.label();
            self.pat_test(&arm.pat, &sp, &next);
            let (mark, smark) = (self.fx.env.len(), self.fx.scope.len());
            self.rs_push(RK::Block);
            self.fx.lend = owned || self.keeps_still(arm);
            self.bind_pat(&arm.pat, &Val::P(sp.clone(), K::Bor));
            self.fx.lend = false;
            if let Some(g) = &arm.guard {
                let gv = self.expr(g);
                let tg = self.truth(&gv);
                let ok = self.label();
                // A failed guard hands the value on to the next arm: forget the bindings' owners.
                let n = self.fx.rs.last().map(|(_, os)| os.len()).unwrap_or(0);
                if n > 0 {
                    let gf = self.label();
                    self.cbr(&tg, &ok, &gf);
                    self.lbl(&gf);
                    self.emit(&format!("call void @mzl_disown(i64 {n})"));
                    self.br(&next);
                } else {
                    self.cbr(&tg, &ok, &next);
                }
                self.lbl(&ok);
            }
            let v = self.statement(&arm.body);
            self.store_into(&t, &v);
            self.rs_pop();
            self.cleanup(mark, smark);
            self.br(&end);
            self.lbl(&next);
        }
        self.fx.match_id = outer_id;
        let site = self.site(e.span);
        let pre = self.cs("no match arm matched ");
        self.emit(&format!("call void @mzl_panic_v(ptr {site}, ptr {pre}, ptr {sp})"));
        self.term("unreachable");
        self.lbl(&end);
        if owned {
            self.drop_p(&sp);
            self.set_unit(&sp);
        }
        let k = self.kind_of(e);
        self.slot_val(&t, k)
    }

    // ===== places =====
    fn place(&mut self, e: &'a Expr, own_keys: bool) -> Option<Place> {
        match &e.kind {
            ExprKind::Ident(n) => match self.lookup(n) {
                Some(root) => Some(Place { id: e.id, root, segs: Vec::new(), tys: vec![self.ety(e)] }),
                None => {
                    self.unsup("M1300", e.span, &format!("assignment to `{n}`"));
                    None
                }
            },
            ExprKind::Field { recv, name, .. } => {
                let mut p = self.place(recv, own_keys)?;
                p.id = e.id;
                if self.res(e.id) != Some(&Res::Unwrap) {
                    match name.parse::<usize>() {
                        Ok(i) => p.segs.push(PSeg::Tup(i)),
                        Err(_) => {
                            let fid = self.fid(name);
                            p.segs.push(PSeg::Field(fid));
                        }
                    }
                    p.tys.push(self.ety(e));
                }
                Some(p)
            }
            ExprKind::Index { recv, index } => {
                let mut p = self.place(recv, own_keys)?;
                p.id = e.id;
                let k = self.expr(index);
                let k = if own_keys { self.own(k) } else { k };
                self.hold(&k);
                p.segs.push(PSeg::Key(k));
                p.tys.push(self.ety(e));
                Some(p)
            }
            _ => {
                self.unsup("M1300", e.span, "this assignment target");
                None
            }
        }
    }

    fn chain(&mut self, pl: &Place, upto: usize, site: &str) -> Vec<String> {
        let mut ps = vec![pl.root.ptr.clone()];
        for (seg, t) in pl.segs[..upto].iter().zip(&pl.tys) {
            let prev = ps.last().unwrap().clone();
            let p = self.seg_ref(seg, t.as_ref(), &prev, site);
            ps.push(p);
        }
        ps
    }

    /// A pointer to the child `seg` of the place `prev` (of type `t`), made unique.
    fn seg_ref(&mut self, seg: &PSeg, t: Option<&Ty>, prev: &str, site: &str) -> String {
        match (seg, t) {
            (PSeg::Field(fid), _) => match self.field_pos(t, &self.fnames[*fid]) {
                Some(i) => self.ins(&format!("call ptr @mzl_agg_ref(ptr {prev}, i64 {i})")),
                None => self.ins(&format!("call ptr @mzl_mut_field(ptr {prev}, i32 {fid}, ptr {site})")),
            },
            (PSeg::Tup(i), Some(Ty::Tuple(_))) => self.ins(&format!("call ptr @mzl_vec_ref(ptr {prev}, i64 {i})")),
            (PSeg::Tup(i), _) => self.ins(&format!("call ptr @mzl_mut_tup(ptr {prev}, i64 {i}, ptr {site})")),
            (PSeg::Key(k), Some(Ty::List(_))) => {
                let i = self.unbox_i(k);
                self.ins(&format!("call ptr @mzl_list_ref(ptr {prev}, i64 {i}, ptr {site})"))
            }
            (PSeg::Key(k), _) => {
                let kp = self.bref(k);
                self.ins(&format!("call ptr @mzl_mut_index(ptr {prev}, ptr {kp}, ptr {site})"))
            }
        }
    }

    /// The child `seg` of the value at `r` (of type `t`), as a borrow or an unboxed scalar.
    fn seg_get(&mut self, seg: &PSeg, t: Option<&Ty>, child: Option<&Ty>, r: &str, site: &str) -> Val {
        let q = match (seg, t) {
            (PSeg::Field(fid), _) => match self.field_pos(t, &self.fnames[*fid]) {
                Some(i) => self.ins(&format!("call ptr @mzl_fld(ptr {r}, i64 {i})")),
                None => {
                    let t = self.tmpv();
                    self.emit(&format!("call void @mzl_field(ptr {t}, ptr {r}, i32 {fid}, ptr {site})"));
                    return Val::P(t, K::Bor);
                }
            },
            (PSeg::Tup(i), Some(Ty::Tuple(_))) => self.ins(&format!("call ptr @mzl_vec_fld(ptr {r}, i64 {i})")),
            (PSeg::Tup(i), _) => {
                let t = self.tmpv();
                self.emit(&format!("call void @mzl_tup(ptr {t}, ptr {r}, i64 {i}, ptr {site})"));
                return Val::P(t, K::Bor);
            }
            (PSeg::Key(k), Some(Ty::List(_))) => {
                let i = self.unbox_i(k);
                self.ins(&format!("call ptr @mzl_list_at(ptr {r}, i64 {i}, ptr {site})"))
            }
            (PSeg::Key(k), Some(Ty::Named(b, _))) if b == "Bytes" => {
                let i = self.unbox_i(k);
                return Val::I(self.ins(&format!("call i64 @mzl_byte_at(ptr {r}, i64 {i}, ptr {site})")));
            }
            (PSeg::Key(k), _) => {
                let kp = self.bref(k);
                let t = self.tmpv();
                self.emit(&format!("call void @mzl_index(ptr {t}, ptr {r}, ptr {kp}, ptr {site})"));
                return Val::P(t, K::Bor);
            }
        };
        self.read_at(child, &q)
    }

    /// The value at `q` (inside an object), of type `t`.
    fn read_at(&mut self, t: Option<&Ty>, q: &str) -> Val {
        match t.map(|t| self.rep_ty(t)) {
            None | Some(Rep::P) => {
                let t = self.tmpv();
                self.copy(q, &t);
                Val::P(t, K::Bor)
            }
            Some(rep) => self.payload(q, rep),
        }
    }

    /// The scalar in the `%V` at `q`, known to have representation `rep`.
    fn payload(&mut self, q: &str, rep: Rep) -> Val {
        if rep == Rep::B {
            let q = self.pay(q);
            let x = self.ins(&format!("load i64, ptr {q}"));
            return Val::B(self.ins(&format!("icmp ne i64 {x}, 0")));
        }
        self.conv(&Val::P(q.to_string(), K::Imm), rep)
    }

    /// A child read with `seg_get` from `parent`, which is released if it was a temporary.
    fn child_val(&mut self, e: &Expr, parent: &Val, v: Val) -> Val {
        match v {
            Val::P(t, _) => self.borrow_from(e, parent, t),
            v => {
                self.rel(parent);
                v
            }
        }
    }

    /// The position of field `name` when values of type `t` are records that have it.
    fn field_pos(&self, t: Option<&Ty>, name: &str) -> Option<usize> {
        let Some(Ty::Named(n, _)) = t else { return None };
        self.records.get(n.as_str())?.fields.iter().position(|f| f.name == name)
    }

    /// May a value of type `t` be a record with invariants?
    fn has_inv(&self, t: Option<&Ty>) -> bool {
        match t {
            Some(Ty::Named(n, _)) => self.records.get(n.as_str()).is_none_or(|r| !r.invariants.is_empty()),
            Some(Ty::Param(_)) | None => true,
            Some(_) => false,
        }
    }

    /// After a change of `pl`: check the invariants of the records around it and the refinements
    /// of its parts (`Annotations::recheck`), innermost first. `ps` points to the parts of the
    /// place, from its variable; `result` is the unowned value of the call that changed it.
    fn recheck(&mut self, pl: &Place, ps: &[String], result: Option<(&'a Expr, &Val)>, site: &str) {
        let n = pl.segs.len();
        let info = self.info;
        let parts = info.ann.recheck.get(&pl.id).map_or(&[][..], |v| v);
        // A resource that nobody owns yet drops when a check panics.
        let owned = match result {
            Some((e, Val::P(t, _))) if (n > 0 || !parts.is_empty()) && self.own_res().results.contains(&e.id) => Some(t.clone()),
            _ => None,
        };
        if let Some(t) = &owned {
            self.emit(&format!("call void @mzl_own(ptr {t}, ptr %site)"));
        }
        for k in (0..=n).rev() {
            if k < n && self.has_inv(pl.tys[k].as_ref()) {
                self.emit(&format!("call void @mzl_recheck(ptr {}, ptr {site})", ps[k]));
            }
            for (_, t) in parts.iter().filter(|(d, _)| *d == k) {
                let Ty::Named(alias, targs) = self.ty_now(t) else { continue };
                if info.refined.contains_key(&alias) {
                    self.check_refine(&alias, &targs, &ps[k], site);
                }
            }
        }
        if owned.is_some() {
            self.emit("call void @mzl_disown(i64 1)");
        }
    }

    /// `recheck` for a whole variable kept unboxed.
    fn recheck_unboxed(&mut self, pl: &Place, result: Option<(&'a Expr, &Val)>, site: &str) {
        if self.info.ann.recheck.contains_key(&pl.id) {
            let v = self.load_slot(&pl.root);
            let p = self.bref(&v);
            self.recheck(pl, &[p], result, site);
        }
    }

    fn rel_keys(&mut self, pl: &Place) {
        for s in &pl.segs {
            if let PSeg::Key(k) = s {
                self.rel(k);
            }
        }
    }

    /// The strings that `target = value` appends to the string variable `target`, when `value` is
    /// `target + a + b ...` and evaluating them cannot change it.
    fn appended(&self, target: &'a Expr, value: &'a Expr) -> Option<Vec<&'a Expr>> {
        let (mut e, mut out) = (value, Vec::new());
        while let ExprKind::Binary(BinOp::Add, l, r) = &e.kind {
            if !self.is_str(l) || !self.is_str(r) || self.info.ann.narrow.contains_key(&e.id) || self.has_mut(r) {
                return None;
            }
            out.push(&**r);
            e = l;
        }
        let same = self.same_place(target, e);
        (same && !out.is_empty() && self.is_str(e)).then(|| out.into_iter().rev().collect())
    }

    /// Do both name the same variable, or the same field of it (`a.b.c`)?
    fn same_place(&self, a: &Expr, b: &Expr) -> bool {
        !self.info.ann.narrow.contains_key(&b.id)
            && match (&a.kind, &b.kind) {
                (ExprKind::Ident(a), ExprKind::Ident(b)) => a == b,
                (ExprKind::Field { recv: r, name: n, .. }, ExprKind::Field { recv: s, name: m, .. }) => n == m && self.same_place(r, s),
                _ => false,
            }
    }

    /// The updates of `target = target with { ... }`, when they can be made in place: nothing can
    /// observe the target half changed.
    fn with_in_place(&self, target: &'a Expr, value: &'a Expr) -> Option<&'a [Update]> {
        let (ExprKind::Ident(name), ExprKind::With { recv, updates }) = (&target.kind, &value.kind) else { return None };
        let t = self.ety(recv);
        let ok = matches!(&recv.kind, ExprKind::Ident(n) if n == name)
            && match &t {
                Some(Ty::Map(..)) => true,
                Some(Ty::Named(n, _)) => self.records.contains_key(n.as_str()) && !self.has_inv(t.as_ref()),
                _ => false,
            }
            && ![recv.id, value.id].iter().any(|i| self.info.ann.narrow.contains_key(i) || self.info.ann.dyn_coerce.contains_key(i))
            && !self.own_res().moves.contains(&recv.id)
            && !self.own_res().drop_old.contains(&target.id)
            && !self.has_mut(value);
        ok.then_some(updates)
    }

    fn assign(&mut self, span: Span, target: &'a Expr, op: Option<BinOp>, value: &'a Expr) {
        let mark = self.fx.rs.len();
        self.assign_place(span, target, op, value);
        self.fx.rs.truncate(mark);
    }

    fn assign_place(&mut self, span: Span, target: &'a Expr, op: Option<BinOp>, value: &'a Expr) {
        let Some(pl) = self.place(target, self.has_mut(value)) else { return };
        let tsite = self.site(target.span);
        if let (None, Some(xs)) = (op, self.appended(target, value)) {
            // Owned, so that a borrow of the target itself is not changed with it.
            let vals: Vec<Val> = self.eval_list(&xs).into_iter().map(|v| self.own(v)).collect();
            let ps = (!pl.segs.is_empty()).then(|| self.chain(&pl, pl.segs.len(), &tsite));
            let at = ps.as_ref().map_or_else(|| pl.root.ptr.clone(), |ps| ps[ps.len() - 1].clone());
            for v in &vals {
                let b = self.bref(v);
                self.emit(&format!("call void @mzl_append(ptr {at}, ptr {b})"));
                self.rel(v);
            }
            if let Some(ps) = ps {
                self.recheck(&pl, &ps, None, &tsite);
                self.rel_keys(&pl);
            }
            return;
        }
        if let (None, Some(us)) = (op, self.with_in_place(target, value)) {
            // Every new value first, then the changes.
            let ty = match &value.kind {
                ExprKind::With { recv, .. } => self.ety(recv),
                _ => None,
            };
            let xs: Vec<&'a Expr> = us.iter().flat_map(|u| match u {
                Update::Field(_, _, x) => vec![x],
                Update::Key(k, x) => vec![k, x],
            }).collect();
            let vals = self.eval_list(&xs);
            let mut vals = vals.iter().map(|v| self.take(v)).collect::<Vec<_>>().into_iter();
            for u in us {
                let v = vals.next().unwrap();
                match u {
                    Update::Field(f, _, _) => {
                        let fid = self.fid(f);
                        let r = pl.root.ptr.clone();
                        match self.field_pos(ty.as_ref(), f) {
                            Some(_) => {
                                let q = self.seg_ref(&PSeg::Field(fid), ty.as_ref(), &r, &tsite);
                                self.drop_p(&q);
                                self.copy(&v, &q);
                            }
                            None => self.emit(&format!("call void @mzl_with_field(ptr {r}, i32 {fid}, ptr {v})")),
                        }
                    }
                    Update::Key(..) => {
                        let x = vals.next().unwrap();
                        self.emit(&format!("call void @mzl_with_key(ptr {}, ptr {v}, ptr {x})", pl.root.ptr));
                    }
                }
            }
            return;
        }
        if pl.segs.is_empty() && pl.root.rep != Rep::P {
            let nv = match op {
                None => self.expr(value),
                Some(op) => {
                    let cur = self.load_slot(&pl.root);
                    let rv = self.expr(value);
                    let ssite = self.site(span);
                    let r = self.binop(op, &cur, &rv, &ssite, K::Imm);
                    self.rel(&rv);
                    r
                }
            };
            self.store_into(&pl.root, &nv);
            self.recheck_unboxed(&pl, None, &tsite);
            return;
        }
        let nv = match op {
            None => {
                let v = self.expr(value);
                self.own(v)
            }
            Some(op) => {
                let mut cv = Val::P(pl.root.ptr.clone(), K::Bor);
                for (i, seg) in pl.segs.iter().enumerate() {
                    let cur = self.bref(&cv);
                    cv = self.seg_get(seg, pl.tys[i].as_ref(), pl.tys[i + 1].as_ref(), &cur, &tsite);
                }
                // The value may change the target (`n += bump(inout n)`): the old one was read first.
                let kept = self.has_mut(value);
                if kept {
                    cv = self.own(cv);
                    self.hold(&cv);
                } else if let Val::P(p, _) = cv {
                    cv = Val::P(p, K::Bor);
                }
                let rv = self.expr(value);
                if op == BinOp::Add && self.is_str(value) && !kept {
                    let rv = self.own(rv);
                    let b = self.bref(&rv);
                    let ps = self.chain(&pl, pl.segs.len(), &tsite);
                    self.emit(&format!("call void @mzl_append(ptr {}, ptr {b})", ps.last().unwrap()));
                    self.rel(&rv);
                    self.recheck(&pl, &ps, None, &tsite);
                    self.rel_keys(&pl);
                    return;
                }
                let ssite = self.site(span);
                let r = self.binop(op, &cv, &rv, &ssite, K::Own);
                self.rel(&rv);
                self.rel(&cv);
                r
            }
        };
        let n = pl.segs.len();
        let nv = match (&nv, pl.tys[n - n.min(1)].as_ref()) {
            // One byte: stored from its number.
            (Val::I(_), Some(Ty::Named(b, _))) if n > 0 && b == "Bytes" => nv,
            _ => Val::P(self.take(&nv), K::Own),
        };
        let drop_old = self.own_res().drop_old.contains(&target.id);
        if n == 0 {
            let nv = self.bref(&nv);
            if drop_old {
                self.replace_resource(&pl.root.ptr, &nv);
            } else {
                self.drop_p(&pl.root.ptr);
                self.copy(&nv, &pl.root.ptr);
            }
            self.recheck(&pl, std::slice::from_ref(&pl.root.ptr), None, &tsite);
            return;
        }
        let ps = self.chain(&pl, n - 1, &tsite);
        let last = ps.last().unwrap().clone();
        match (&pl.segs[n - 1], pl.tys[n - 1].as_ref()) {
            (PSeg::Key(k), Some(Ty::Named(b, _))) if b == "Bytes" => {
                let (i, x) = (self.unbox_i(k), self.unbox_i(&nv));
                self.emit(&format!("call void @mzl_byte_set(ptr {last}, i64 {i}, i64 {x}, ptr {tsite})"));
            }
            (PSeg::Key(k), t) if !drop_old && !matches!(t, Some(Ty::List(_))) => {
                let (kp, nv) = (self.bref(k), self.bref(&nv));
                self.emit(&format!("call void @mzl_set_index(ptr {last}, ptr {kp}, ptr {nv}, ptr {tsite})"));
            }
            (seg, t) => {
                let s = self.seg_ref(seg, t, &last, &tsite);
                let nv = self.bref(&nv);
                if drop_old {
                    self.replace_resource(&s, &nv);
                } else {
                    if pl.tys[n].as_ref().is_none_or(|t| !is_scalar(t)) {
                        self.drop_p(&s);
                    }
                    self.copy(&nv, &s);
                }
            }
        }
        let whole = self.info.ann.recheck.get(&pl.id).is_some_and(|v| v.iter().any(|(d, _)| *d == n));
        let ps = if whole { self.chain(&pl, n, &tsite) } else { ps };
        self.recheck(&pl, &ps, None, &tsite);
        self.rel_keys(&pl);
    }

    /// Store `nv` at `dst`, then drop the resource it held. The new value is in place before the
    /// old one drops: a `drop` block that panics leaves each of them to be dropped once.
    fn replace_resource(&mut self, dst: &str, nv: &str) {
        let old = self.tmpv();
        self.copy(dst, &old);
        self.copy(nv, dst);
        self.emit(&format!("call void @mzl_rdrop(ptr {old}, ptr %site)"));
        self.drop_p(&old);
    }

    // ===== calls =====
    fn call(&mut self, e: &'a Expr, callee: &'a Expr, args: &'a [Arg]) -> Val {
        if matches!(self.res(e.id), Some(Res::Builtin(b)) if b == "old") {
            if let Some(s) = self.lookup(&format!("old@{:?}", e.id)) {
                return self.slot_val(&s, K::Imm); // computed at entry
            }
            let prev = std::mem::replace(&mut self.fx.in_old, true);
            let v = self.expr(&args[0].value);
            self.fx.in_old = prev;
            return v;
        }
        if self.info.ann.piped_method.contains(&e.id) {
            return self.method_like(e, &args[0].value, &args[1..], false);
        }
        match self.res(e.id) {
            Some(Res::Fn { name, targs }) => {
                let Some(d) = self.fns.get(name.as_str()).copied() else { return self.unsup("M1300", e.span, "this call") };
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                let tyenv = self.generic_env(d, &targs, None, &[]);
                if mizan_check::is_literal_const(d) {
                    return self.expr(d.body.as_ref().expect("a constant has a body"));
                }
                let mut c = self.inst(d, tyenv);
                if mizan_check::is_const(d) {
                    c = self.kept_const(&c);
                }
                self.call_decl(e, d, &c, None, args)
            }
            Some(Res::Record(n)) => self.construct_record(e, n, args),
            Some(Res::Variant { enum_name, variant }) => self.construct_variant(e, enum_name, variant, args),
            Some(Res::ActorNew(n)) => self.actor_new(n, e.span),
            Some(Res::Method { .. }) => self.method_like(e, callee, args, true),
            _ => {
                let f = self.expr(callee);
                self.call_value(e, f, args)
            }
        }
    }

    /// The function that returns the constant compiled as `c`, evaluating it only once.
    fn kept_const(&mut self, c: &str) -> String {
        let k = format!("k_{c}");
        if self.sigs.contains_key(&k) {
            return k;
        }
        let sig = self.sigs[c].clone();
        let enter = format!("entry:\n  %s = load atomic i32, ptr @s{k} acquire, align 4\n  %ready = icmp eq i32 %s, 2\n  br i1 %ready, label %hit, label %miss\n");
        let _ = writeln!(self.globals, "@s{k} = internal global i32 0, align 4");
        if sig.ret == Rep::P {
            let _ = writeln!(self.globals, "@v{k} = internal global %V zeroinitializer");
            let _ = write!(
                self.bodies,
                "define internal void @{k}(ptr %ret, ptr %site) {{\n{enter}hit:\n  %v = load %V, ptr @v{k}\n  store %V %v, ptr %ret\n  call void @mzl_dup(ptr %ret)\n  ret void\nmiss:\n  call void @{c}(ptr %ret, ptr %site)\n  call void @mzl_const_keep(ptr @v{k}, ptr @s{k}, ptr %ret)\n  ret void\n}}\n"
            );
        } else {
            let t = sig.ret.ll();
            let _ = writeln!(self.globals, "@v{k} = internal global {t} zeroinitializer");
            let _ = write!(
                self.bodies,
                "define internal {t} @{k}(ptr %site) {{\n{enter}hit:\n  %v = load {t}, ptr @v{k}\n  ret {t} %v\nmiss:\n  %r = call {t} @{c}(ptr %site)\n  %w = call i32 @mzl_const_claim(ptr @s{k})\n  %first = icmp ne i32 %w, 0\n  br i1 %first, label %keep, label %out\nkeep:\n  store {t} %r, ptr @v{k}\n  store atomic i32 2, ptr @s{k} release, align 4\n  br label %out\nout:\n  ret {t} %r\n}}\n"
            );
        }
        self.sigs.insert(k.clone(), sig);
        k
    }

    /// Call the function value `fv`.
    /// The place lent by the `inout` argument at `a` of a function value: its address, in the
    /// integer of a `V` (`call_lending`).
    fn lent_place(&mut self, a: &str) -> String {
        let Val::I(x) = self.payload(a, Rep::I) else { unreachable!("an integer payload") };
        self.ins(&format!("inttoptr i64 {x} to ptr"))
    }

    /// A call of a function value with `inout` arguments, each passed as the address of its
    /// place; the callee reads and writes through it.
    fn call_lending(&mut self, e: &'a Expr, fv: Val, args: &'a [Arg]) -> Val {
        let fv = self.own(fv);
        let mark = self.fx.rs.len();
        self.hold(&fv);
        let mut slots = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let later = args[i + 1..].iter().any(|b| b.inout || self.has_mut(&b.value));
            if a.inout {
                match self.place(&a.value, later) {
                    Some(p) => slots.push(ArgSlot::Place(p)),
                    None => return self.unit(),
                }
            } else {
                let v = self.expr(&a.value);
                let v = if later { self.own(v) } else { v };
                self.hold(&v);
                slots.push(ArgSlot::Val(v));
            }
        }
        self.fx.rs.truncate(mark);
        // The other arguments are taken before the places are made unique (`call_decl`).
        let slots: Vec<ArgSlot> = slots
            .into_iter()
            .map(|s| match s {
                ArgSlot::Val(v) => ArgSlot::Val(self.own(v)),
                x => x,
            })
            .collect();
        let site = self.site(e.span);
        let n = args.len();
        let arr = self.array(n);
        let mut writeback: Vec<(String, Slot)> = Vec::new();
        let mut places = Vec::new();
        for (i, slot) in slots.into_iter().enumerate() {
            let elem = self.elem(&arr, n, i);
            match slot {
                ArgSlot::Place(pl) => {
                    let ptr = if pl.segs.is_empty() && pl.root.rep != Rep::P {
                        let cur = self.load_slot(&pl.root);
                        let t = self.tmpv();
                        self.store_boxed(&t, &cur);
                        writeback.push((t.clone(), pl.root.clone()));
                        places.push((pl, None));
                        t
                    } else {
                        let ps = self.chain(&pl, pl.segs.len(), &site);
                        let p = ps.last().unwrap().clone();
                        places.push((pl, Some(ps)));
                        p
                    };
                    let x = self.ins(&format!("ptrtoint ptr {ptr} to i64"));
                    self.store_boxed(&elem, &Val::I(x));
                }
                ArgSlot::Val(v) => {
                    let tv = self.take(&v);
                    self.copy(&tv, &elem);
                }
            }
        }
        let f = self.bref(&fv);
        let t = self.tmpv();
        self.emit(&format!("call void @mzl_call(ptr {t}, ptr {f}, ptr {arr}, ptr {site})"));
        let res = Val::P(t.clone(), self.kind_of(e));
        for (cell, root) in &writeback {
            let v = Val::P(cell.clone(), K::Imm);
            self.store_into(root, &v);
        }
        for (pl, ps) in places {
            match ps {
                Some(ps) => self.recheck(&pl, &ps, Some((e, &res)), &site),
                None => self.recheck_unboxed(&pl, Some((e, &res)), &site),
            }
            self.rel_keys(&pl);
        }
        self.rel(&fv);
        self.result(e, t)
    }

    fn call_value(&mut self, e: &'a Expr, fv: Val, args: &'a [Arg]) -> Val {
        if args.iter().any(|a| a.inout) {
            return self.call_lending(e, fv, args);
        }
        let xs: Vec<&'a Expr> = args.iter().map(|a| &a.value).collect();
        let fv = if xs.iter().any(|x| self.has_mut(x)) { self.own(fv) } else { fv };
        let mark = self.fx.rs.len();
        self.hold(&fv);
        let vals = self.eval_list(&xs);
        self.fx.rs.truncate(mark);
        let site = self.site(e.span);
        let f = self.bref(&fv);
        let t = self.tmpv();
        if vals.is_empty() {
            self.emit(&format!("call void @mzl_call(ptr {t}, ptr {f}, ptr null, ptr {site})"));
        } else {
            let taken: Vec<String> = vals.iter().map(|v| self.take(v)).collect();
            let arr = self.array(vals.len());
            for (i, tv) in taken.iter().enumerate() {
                let p = self.elem(&arr, vals.len(), i);
                self.copy(tv, &p);
            }
            self.emit(&format!("call void @mzl_call(ptr {t}, ptr {f}, ptr {arr}, ptr {site})"));
        }
        self.rel(&fv);
        self.result(e, t)
    }

    /// Call a compiled function instance with the interpreter's argument rules: written order,
    /// named arguments placed by name. `inout` arguments (and an `inout self` receiver) are
    /// passed as pointers to their places, which are looked up after every argument has been
    /// evaluated; the invariants of the records around them are rechecked after the call.
    /// `recv`: the receiver of a method call.
    fn call_decl(&mut self, e: &'a Expr, d: &'a FnDecl, cname: &str, recv: Option<&'a Expr>, args: &'a [Arg]) -> Val {
        let sig = self.sigs[cname].clone();
        let offset = usize::from(recv.is_some());
        let mut self_slot = None;
        let mark = self.fx.rs.len();
        if let Some(r) = recv {
            let later = args.iter().any(|a| a.inout || self.has_mut(&a.value));
            self_slot = Some(if d.params.first().is_some_and(|p| p.inout) || self.info.ann.inout_self.contains(&e.id) {
                match self.place(r, later) {
                    Some(p) => ArgSlot::Place(p),
                    None => return self.unit(),
                }
            } else {
                let sv = self.expr(r);
                let sv = if later { self.own(sv) } else { sv };
                self.hold(&sv);
                ArgSlot::Val(sv)
            });
        }
        let params = &d.params[offset..];
        let mut slots: Vec<Option<ArgSlot>> = (0..params.len().max(args.len())).map(|_| None).collect();
        for (i, a) in args.iter().enumerate() {
            let pi = match &a.name {
                Some((n, _)) => params.iter().position(|p| p.name == *n).unwrap_or(i),
                None => i,
            };
            let later = args[i + 1..].iter().any(|b| b.inout || self.has_mut(&b.value));
            if a.inout {
                match self.place(&a.value, later) {
                    Some(p) => slots[pi] = Some(ArgSlot::Place(p)),
                    None => return self.unit(),
                }
            } else {
                let v = self.expr(&a.value);
                let v = if later { self.own(v) } else { v };
                self.hold(&v);
                slots[pi] = Some(ArgSlot::Val(v));
            }
        }
        self.fx.rs.truncate(mark);
        let site = self.site(e.span);
        let mut argv = Vec::new();
        let mut after: Vec<String> = Vec::new();
        let mut writeback: Vec<(String, Slot)> = Vec::new();
        let mut places = Vec::new();
        let mut lent = Vec::new();
        let mut slots: Vec<Option<ArgSlot>> = self_slot.into_iter().map(Some).chain(slots).collect();
        if d.params.iter().any(|p| p.inout) {
            // Take the other arguments before the places are made unique: a value that shares
            // storage with a place must count as a reference to it by then.
            for s in slots.iter_mut() {
                *s = match s.take() {
                    Some(ArgSlot::Val(v)) => Some(ArgSlot::Val(self.own(v))),
                    x => x,
                };
            }
        }
        for (j, p) in d.params.iter().enumerate() {
            let rep = sig.params[j];
            let slot = slots.get_mut(j).and_then(|s| s.take());
            match (p.inout, slot) {
                (true, Some(ArgSlot::Place(pl))) => {
                    if pl.segs.is_empty() && pl.root.rep != Rep::P {
                        let cur = self.load_slot(&pl.root);
                        let t = self.tmpv();
                        self.store_boxed(&t, &cur);
                        argv.push(format!("ptr {t}"));
                        writeback.push((t, pl.root.clone()));
                        places.push((pl, None));
                    } else {
                        let n = pl.segs.len();
                        let ps = self.chain(&pl, n, &site);
                        argv.push(format!("ptr {}", ps.last().unwrap()));
                        places.push((pl, Some(ps)));
                    }
                }
                (true, other) => {
                    let t = self.tmpv();
                    if let Some(ArgSlot::Val(v)) = other {
                        let tv = self.take(&v);
                        self.copy(&tv, &t);
                    }
                    argv.push(format!("ptr {t}"));
                    after.push(t);
                }
                (false, Some(ArgSlot::Val(v))) if rep == Rep::P && mizan_codegen_c::borrows_param(d, p) => {
                    let a = self.bref(&v);
                    argv.push(format!("ptr {a}"));
                    lent.push(v);
                }
                (false, Some(ArgSlot::Val(v))) => {
                    let a = self.arg(&v, rep);
                    argv.push(a);
                }
                (false, _) => {
                    let u = self.unit();
                    let a = self.arg(&u, rep);
                    argv.push(a);
                }
            }
        }
        argv.push(format!("ptr {site}"));
        let res = if sig.ret == Rep::P {
            let t = self.tmpv();
            self.emit(&format!("call void @{cname}(ptr {t}, {})", argv.join(", ")));
            Val::P(t, self.kind_of(e))
        } else {
            let r = self.ins(&format!("call {} @{cname}({})", sig.ret.ll(), argv.join(", ")));
            val_of(sig.ret, r)
        };
        for v in &lent {
            self.rel(v);
        }
        // Store every value first, then check the places in parameter order.
        for (t, root) in &writeback {
            let v = Val::P(t.clone(), K::Imm);
            self.store_into(root, &v);
        }
        for (pl, ps) in places {
            match ps {
                Some(ps) => self.recheck(&pl, &ps, Some((e, &res)), &site),
                None => self.recheck_unboxed(&pl, Some((e, &res)), &site),
            }
            self.rel_keys(&pl);
        }
        for t in after {
            self.drop_p(&t);
            self.set_unit(&t);
        }
        res
    }

    /// A checked or truncating conversion between integers without a call where it succeeds.
    fn int_conv(&mut self, x: &Val, to: Option<IntKind>, mode: ConvMode, site: &str) -> Option<Val> {
        let (from, wide) = match x {
            Val::I(x) => (None, x.clone()),
            Val::S(k, x) if k.bits() == 64 => (Some(*k), x.clone()),
            Val::S(k, y) => (Some(*k), self.ins(&format!("{} {} {y} to i64", if k.signed() { "sext" } else { "zext" }, iw(*k)))),
            _ => return None,
        };
        let code = conv_code(mode);
        if code == 1 {
            // The bounds as 64 bits, in the signedness of the source.
            let unsigned = matches!(from, Some(k) if !k.signed());
            let (lo, hi) = to.map_or((i64::MIN as i128, i64::MAX as i128), |k| (k.min(), k.max()));
            let mut ok = "true".to_string();
            if unsigned {
                if hi < u64::MAX as i128 {
                    ok = self.ins(&format!("icmp ule i64 {wide}, {hi}"));
                }
            } else {
                let a = self.ins(&format!("icmp sge i64 {wide}, {lo}"));
                let b = self.ins(&format!("icmp sle i64 {wide}, {}", hi.min(i64::MAX as i128)));
                ok = self.ins(&format!("and i1 {a}, {b}"));
            }
            let good = self.guard(&ok);
            let (p, t) = (self.bref(x), self.tmpv());
            self.emit(&format!("call void @mzl_int_conv(ptr {t}, ptr {p}, i32 {}, i32 1, ptr {site})", to.map_or(2, sized_tag)));
            self.resume(&good);
        } else if code != 0 && code != 3 {
            return None;
        }
        Some(match to {
            None => Val::I(wide),
            Some(k) if k.bits() == 64 => Val::S(k, wide),
            Some(k) => Val::S(k, self.ins(&format!("trunc i64 {wide} to {}", iw(k)))),
        })
    }

    /// The value at `t` that a call for `e` gave: a scalar is read out.
    fn result(&mut self, e: &Expr, t: String) -> Val {
        match self.rep_e(e) {
            Rep::P => Val::P(t, self.kind_of(e)),
            rep => self.payload(&t, rep),
        }
    }

    /// A built-in method as a few instructions, for the types that allow it.
    fn inline_builtin(&mut self, m: &str, tys: &[Option<Ty>], vals: &[Val], site: &str) -> Option<Val> {
        let len = match (m, tys[0].as_ref()?) {
            ("len" | "is_empty", Ty::List(_)) => "mzl_list_len",
            ("len" | "is_empty", Ty::Map(..)) | ("set_len", _) => "mzl_map_len",
            ("is_empty", Ty::Str) => "mzl_str_len0",
            ("bytes_len" | "bytes_is_empty", _) => "mzl_bytes_len",
            _ => "",
        };
        if !len.is_empty() {
            let r = self.bref(&vals[0]);
            let n = self.ins(&format!("call i64 @{len}(ptr {r})"));
            return Some(if m.ends_with("is_empty") { Val::B(self.ins(&format!("icmp eq i64 {n}, 0"))) } else { Val::I(n) });
        }
        match (m, &vals[0], vals.get(1)) {
            ("bit_and" | "bit_or" | "bit_xor", Val::I(x), Some(Val::I(y))) => Some(Val::I(self.ins(&format!("{} i64 {x}, {y}", &m[4..])))),
            ("bit_and" | "bit_or" | "bit_xor", Val::S(k, x), Some(Val::S(j, y))) if k == j => {
                Some(Val::S(*k, self.ins(&format!("{} {} {x}, {y}", &m[4..], iw(*k)))))
            }
            ("bit_not", Val::I(x), None) => Some(Val::I(self.ins(&format!("xor i64 {x}, -1")))),
            ("shift_left", Val::I(x), Some(Val::I(n))) => Some(Val::I(self.ins(&format!("call i64 @mzl_ishl(i64 {x}, i64 {n}, ptr {site})")))),
            ("shift_right", Val::I(x), Some(Val::I(n))) => Some(Val::I(self.ins(&format!("call i64 @mzl_ishr(i64 {x}, i64 {n}, ptr {site})")))),
            ("shift_left" | "shift_right", Val::S(k, _), Some(Val::I(_))) => {
                let (r, n, t) = (self.bref(&vals[0]), self.bref(&vals[1]), self.tmpv());
                self.emit(&format!("call void @mzl_shift(ptr {t}, ptr {r}, ptr {n}, ptr {site}, i32 {})", (m == "shift_left") as i32));
                Some(self.payload(&t, Rep::S(*k)))
            }
            ("wrapping_add" | "wrapping_sub" | "wrapping_mul", Val::I(x), Some(Val::I(y))) => Some(Val::I(self.ins(&format!("{} i64 {x}, {y}", &m[9..])))),
            ("min" | "max", Val::I(x), Some(Val::I(y))) => {
                let c = self.ins(&format!("icmp {} i64 {x}, {y}", if m == "min" { "slt" } else { "sgt" }));
                Some(Val::I(self.ins(&format!("select i1 {c}, i64 {x}, i64 {y}"))))
            }
            ("to_float", Val::I(x), None) => Some(Val::F(self.ins(&format!("sitofp i64 {x} to double")))),
            _ => None,
        }
    }

    fn method_like(&mut self, e: &'a Expr, recv: &'a Expr, args: &'a [Arg], is_static: bool) -> Val {
        let Some(res) = self.res(e.id) else { return self.unsup("M1300", e.span, "this call") };
        if let Some((name, targs)) = self.info.ann.core_calls.get(&e.id) {
            let Some(d) = self.fns.get(name.as_str()).copied() else { return self.unsup("M1300", e.span, "this call") };
            let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
            let tyenv = self.generic_env(d, &targs, None, &[]);
            let c = self.inst(d, tyenv);
            let recv = (!matches!(res, Res::StaticBuiltin(_))).then_some(recv);
            return self.call_decl(e, d, &c, recv, args);
        }
        let site = self.site(e.span);
        match res {
            // A function in a field: `r.f(x)`.
            Res::Closure => {
                let ExprKind::MethodCall { name, .. } = &e.kind else { return self.unsup("M1300", e.span, "this call") };
                let r = self.expr(recv);
                let (fid, p, t) = (self.fid(name), self.bref(&r), self.tmpv());
                self.emit(&format!("call void @mzl_field(ptr {t}, ptr {p}, i32 {fid}, ptr {site})"));
                let f = self.child_of(false, &r, t);
                self.call_value(e, f, args)
            }
            Res::StaticBuiltin(m) => {
                if !STATIC_BUILTINS.contains(&m.as_str()) {
                    return self.unsup("M1304", e.span, &format!("the built-in function `{m}`"));
                }
                if let Some(bytes) = literal_bytes(m, args) {
                    return self.kbytes(bytes);
                }
                let xs: Vec<&'a Expr> = args.iter().map(|a| &a.value).collect();
                let vals = self.eval_list(&xs);
                let a0 = vals.first().map(|v| self.bref(v)).unwrap_or_else(|| "@UNIT".into());
                let a1 = vals.get(1).map(|v| self.bref(v)).unwrap_or_else(|| "@UNIT".into());
                let f = format!("mzl_s_{m}");
                self.shim(&f, format!("void {f}(V *o, V *a0, V *a1, const char *s) {{ *o = mz_s_{m}(*a0, *a1, s); }}"), format!("declare void @{f}(ptr, ptr, ptr, ptr)"));
                let t = self.tmpv();
                self.emit(&format!("call void @{f}(ptr {t}, ptr {a0}, ptr {a1}, ptr {site})"));
                for v in &vals {
                    self.rel(v);
                }
                self.result(e, t)
            }
            Res::Builtin(m) => {
                if !mizan_codegen_c::has_builtin(m) {
                    return self.unsup("M1304", e.span, &format!("the built-in method `{m}`"));
                }
                if mizan_codegen_c::TLS_BUILTINS.contains(&m.as_str()) {
                    self.uses_tls = true;
                }
                let mut xs: Vec<&'a Expr> = vec![recv];
                xs.extend(args.iter().map(|a| &a.value));
                let vals = self.eval_list(&xs);
                let tys: Vec<Option<Ty>> = xs.iter().map(|x| self.ety(x)).collect();
                if let Some(v) = self.inline_builtin(m, &tys, &vals, &site) {
                    for v in &vals {
                        self.rel(v);
                    }
                    return v;
                }
                let r = self.bref(&vals[0]);
                let a0 = vals.get(1).map(|v| self.bref(v)).unwrap_or_else(|| "@UNIT".into());
                let a1 = vals.get(2).map(|v| self.bref(v)).unwrap_or_else(|| "@UNIT".into());
                let f = format!("mzl_b_{m}");
                let t = self.tmpv();
                // Built-ins take two arguments after the receiver; `net.tls_upgrade` takes three.
                if let Some(v) = vals.get(3) {
                    let a2 = self.bref(v);
                    self.shim(&f, format!("void {f}(V *o, V *r, V *a0, V *a1, V *a2, const char *s) {{ *o = mz_b_{m}(*r, *a0, *a1, *a2, s); }}"), format!("declare void @{f}(ptr, ptr, ptr, ptr, ptr, ptr)"));
                    self.emit(&format!("call void @{f}(ptr {t}, ptr {r}, ptr {a0}, ptr {a1}, ptr {a2}, ptr {site})"));
                } else {
                    self.shim(&f, format!("void {f}(V *o, V *r, V *a0, V *a1, const char *s) {{ *o = mz_b_{m}(*r, *a0, *a1, s); }}"), format!("declare void @{f}(ptr, ptr, ptr, ptr, ptr)"));
                    self.emit(&format!("call void @{f}(ptr {t}, ptr {r}, ptr {a0}, ptr {a1}, ptr {site})"));
                }
                for v in &vals {
                    self.rel(v);
                }
                self.result(e, t)
            }
            Res::BuiltinMut(m) => {
                if !BUILTINS_MUT.contains(&m.as_str()) {
                    return self.unsup("M1304", e.span, &format!("the built-in method `{m}`"));
                }
                let later = args.iter().any(|a| self.has_mut(&a.value));
                let mark = self.fx.rs.len();
                let Some(pl) = self.place(recv, later) else { return self.unit() };
                if pl.root.rep != Rep::P {
                    return self.unsup("M1300", e.span, &format!("`{m}` on an unboxed variable"));
                }
                let xs: Vec<&'a Expr> = args.iter().map(|a| &a.value).collect();
                let vals = self.eval_list(&xs);
                self.fx.rs.truncate(mark);
                match (m.as_str(), pl.tys.last().unwrap()) {
                    ("push", Some(Ty::List(_))) => {
                        let x = self.take(&vals[0]);
                        let ps = self.chain(&pl, pl.segs.len(), &site);
                        self.emit(&format!("call void @mzl_list_push(ptr {}, ptr {x})", ps.last().unwrap()));
                        self.recheck(&pl, &ps, None, &site);
                        self.rel_keys(&pl);
                        return self.unit();
                    }
                    ("bytes_push", Some(Ty::Named(..))) => {
                        let x = self.unbox_i(&vals[0]);
                        let ps = self.chain(&pl, pl.segs.len(), &site);
                        self.emit(&format!("call void @mzl_byte_push(ptr {}, i64 {x}, ptr {site})", ps.last().unwrap()));
                        self.recheck(&pl, &ps, None, &site);
                        self.rel_keys(&pl);
                        return self.unit();
                    }
                    _ => {}
                }
                let mut cargs: Vec<String> = vals.iter().map(|v| self.take(v)).collect();
                while cargs.len() < 2 {
                    cargs.push("@UNIT".into());
                }
                let k = cargs.len();
                let f = format!("mzl_bm_{m}_{k}");
                let ps_c: Vec<String> = (0..k).map(|i| format!("V *a{i}")).collect();
                let as_c: Vec<String> = (0..k).map(|i| format!("*a{i}")).collect();
                let ir_ps = vec!["ptr"; k + 3].join(", ");
                self.shim(
                    &f,
                    format!("void {f}(V *o, V *p, {}, const char *s) {{ *o = mz_bm_{m}(p, {}, s); }}", ps_c.join(", "), as_c.join(", ")),
                    format!("declare void @{f}({ir_ps})"),
                );
                let n = pl.segs.len();
                let ps = self.chain(&pl, n, &site);
                let t = self.tmpv();
                let cargs: Vec<String> = cargs.iter().map(|c| format!("ptr {c}")).collect();
                self.emit(&format!("call void @{f}(ptr {t}, ptr {}, {}, ptr {site})", ps[n], cargs.join(", ")));
                let res = Val::P(t.clone(), self.kind_of(e));
                self.recheck(&pl, &ps, Some((e, &res)), &site);
                self.rel_keys(&pl);
                self.result(e, t)
            }
            Res::Method { self_ty, trait_name, trait_args, name, targs } => {
                let st = self.ty_now(self_ty);
                if let Ty::Dyn(tr) = &st {
                    return self.dyn_call(e, &tr.name, name, recv, args, is_static);
                }
                let trait_args: Vec<Ty> = trait_args.iter().map(|t| self.ty_now(t)).collect();
                let Some(d) = self.find_impl(&st, trait_name, &trait_args, name) else {
                    return self.unsup("M1300", e.span, &format!("the method `{name}` for `{st}`"));
                };
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                let tyenv = self.generic_env(d, &targs, Some(&st), &trait_args);
                let c = self.inst(d, tyenv);
                let has_self = d.params.first().is_some_and(|p| p.name == "self" && p.ty.is_none());
                if is_static || !has_self {
                    self.call_decl(e, d, &c, None, args)
                } else {
                    self.call_decl(e, d, &c, Some(recv), args)
                }
            }
            Res::Variant { enum_name, variant } => self.construct_variant(e, enum_name, variant, args),
            Res::Check { alias, targs } => {
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                let rf = self.refine(alias, &targs);
                let x = self.expr(&args[0].value);
                let xo = self.take(&x);
                let t = self.tmpv();
                let m = self.tmpv();
                let r = self.ins(&format!("call i32 @{rf}(ptr {xo}, ptr {m})"));
                let c = self.ins(&format!("icmp ne i32 {r}, 0"));
                let (good, bad, end) = (self.label(), self.label(), self.label());
                self.cbr(&c, &good, &bad);
                self.lbl(&good);
                self.emit(&format!("call void @mzl_ok(ptr {t}, ptr {xo})"));
                self.br(&end);
                self.lbl(&bad);
                self.emit(&format!("call void @mzl_err(ptr {t}, ptr {m})"));
                self.drop_p(&xo);
                self.lbl(&end);
                Val::P(t, K::Own)
            }
            Res::Parse { alias } => {
                let s = self.expr(&args[0].value);
                let sp = self.bref(&s);
                let t = self.tmpv();
                let nslot = self.slot(Rep::I);
                let r = self.ins(&format!("call i32 @mzl_parse_i64(ptr {sp}, ptr {nslot})"));
                let c = self.ins(&format!("icmp ne i32 {r}, 0"));
                let (good, bad, end) = (self.label(), self.label(), self.label());
                self.cbr(&c, &good, &bad);
                self.lbl(&bad);
                self.emit(&format!("call void @mzl_parse_err(ptr {t}, ptr {sp})"));
                self.br(&end);
                self.lbl(&good);
                let n = self.ins(&format!("load i64, ptr {nslot}"));
                let nb = self.bref(&Val::I(n));
                match alias {
                    Some(al) => {
                        let rf = self.refine(al, &[]);
                        let m = self.tmpv();
                        let r = self.ins(&format!("call i32 @{rf}(ptr {nb}, ptr {m})"));
                        let c = self.ins(&format!("icmp ne i32 {r}, 0"));
                        let (ok, no) = (self.label(), self.label());
                        self.cbr(&c, &ok, &no);
                        self.lbl(&ok);
                        self.emit(&format!("call void @mzl_ok(ptr {t}, ptr {nb})"));
                        self.br(&end);
                        self.lbl(&no);
                        self.emit(&format!("call void @mzl_err(ptr {t}, ptr {m})"));
                    }
                    None => self.emit(&format!("call void @mzl_ok(ptr {t}, ptr {nb})")),
                }
                self.lbl(&end);
                self.rel(&s);
                Val::P(t, K::Own)
            }
            Res::From => {
                let x = self.expr(&args[0].value);
                let tx = self.take(&x);
                Val::P(tx, self.kind_of(e))
            }
            Res::IntConv { to, mode } => {
                let x = self.expr(&args[0].value);
                let site = self.site(e.span);
                if let Some(v) = self.int_conv(&x, *to, *mode, &site) {
                    return v;
                }
                let p = self.bref(&x);
                let t = self.tmpv();
                let tag = to.map_or(2, sized_tag);
                self.emit(&format!("call void @mzl_int_conv(ptr {t}, ptr {p}, i32 {tag}, i32 {}, ptr {site})", conv_code(*mode)));
                self.rel(&x);
                if *mode == ConvMode::Try {
                    Val::P(t, K::Own)
                } else {
                    self.payload(&t, to.map_or(Rep::I, Rep::S))
                }
            }
            Res::IntParse(k) => {
                let s = self.expr(&args[0].value);
                let p = self.bref(&s);
                let t = self.tmpv();
                self.emit(&format!("call void @mzl_sz_parse(ptr {t}, i32 {}, ptr {p})", sized_tag(*k)));
                self.rel(&s);
                Val::P(t, K::Own)
            }
            Res::MapEmpty | Res::ListEmpty => {
                let t = self.tmpv();
                let f = if *res == Res::MapEmpty { "mzl_map_empty" } else { "mzl_list_empty" };
                self.emit(&format!("call void @{f}(ptr {t})"));
                Val::P(t, K::Own)
            }
            Res::ArgsFrom => {
                let l = self.expr(&args[0].value);
                let p = self.bref(&l);
                let t = self.tmpv();
                self.emit(&format!("call void @mzl_args_from(ptr {t}, ptr {p})"));
                self.rel(&l);
                Val::P(t, K::Own)
            }
            Res::Send(h) => self.actor_msg(e, recv, args, h, false),
            Res::Ask(h) => self.actor_msg(e, recv, args, h, true),
            Res::ActorNew(n) => self.actor_new(n, e.span),
            _ => self.unsup("M1300", e.span, "this call"),
        }
    }

    /// `T.check`, `T.parse`, `T.from` as function values: trampolines with the `MzFnPtr` ABI.
    fn static_value(&mut self, res: &Res) -> Val {
        let key = match res {
            Res::Check { alias, targs } => {
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                format!("check:{}", self.refine(alias, &targs))
            }
            Res::Parse { alias } => {
                if let Some(al) = alias {
                    self.refine(al, &[]);
                }
                format!("parse:{alias:?}")
            }
            _ => "from".into(),
        };
        if let Some(f) = self.fvs.get(&key) {
            return Val::P(f.clone(), K::Bor);
        }
        let name = format!("st{}", self.next());
        let saved = std::mem::take(&mut self.fx);
        let out = self.tmpv();
        let a0 = self.ins("getelementptr inbounds %V, ptr %a, i64 0");
        let rf = key.split_once(':').map(|(_, r)| r.to_string()).unwrap_or_default();
        match res {
            Res::Check { .. } => {
                let m = self.tmpv();
                let r = self.ins(&format!("call i32 @{rf}(ptr {a0}, ptr {m})"));
                let c = self.ins(&format!("icmp ne i32 {r}, 0"));
                let (good, bad, end) = (self.label(), self.label(), self.label());
                self.cbr(&c, &good, &bad);
                self.lbl(&good);
                self.emit(&format!("call void @mzl_ok(ptr {out}, ptr {a0})"));
                self.br(&end);
                self.lbl(&bad);
                self.drop_p(&a0);
                self.emit(&format!("call void @mzl_err(ptr {out}, ptr {m})"));
                self.lbl(&end);
            }
            Res::Parse { alias } => {
                let nslot = self.slot(Rep::I);
                let r = self.ins(&format!("call i32 @mzl_parse_i64(ptr {a0}, ptr {nslot})"));
                let c = self.ins(&format!("icmp ne i32 {r}, 0"));
                let (good, bad, end) = (self.label(), self.label(), self.label());
                self.cbr(&c, &good, &bad);
                self.lbl(&bad);
                self.emit(&format!("call void @mzl_parse_err(ptr {out}, ptr {a0})"));
                self.br(&end);
                self.lbl(&good);
                let n = self.ins(&format!("load i64, ptr {nslot}"));
                let nb = self.bref(&Val::I(n));
                match alias {
                    Some(al) => {
                        let rf = self.refine(al, &[]);
                        let m = self.tmpv();
                        let r = self.ins(&format!("call i32 @{rf}(ptr {nb}, ptr {m})"));
                        let c = self.ins(&format!("icmp ne i32 {r}, 0"));
                        let (ok, no) = (self.label(), self.label());
                        self.cbr(&c, &ok, &no);
                        self.lbl(&ok);
                        self.emit(&format!("call void @mzl_ok(ptr {out}, ptr {nb})"));
                        self.br(&end);
                        self.lbl(&no);
                        self.emit(&format!("call void @mzl_err(ptr {out}, ptr {m})"));
                    }
                    None => self.emit(&format!("call void @mzl_ok(ptr {out}, ptr {nb})")),
                }
                self.lbl(&end);
                self.drop_p(&a0);
            }
            _ => self.copy(&a0, &out),
        }
        self.ret_v_abi(&out);
        self.func_text(&format!("define internal {{i64, i64}} @{name}(ptr %self, ptr %a, ptr %site)"));
        self.fx = saved;
        let fv = format!("@fv_{name}");
        let _ = writeln!(self.globals, "{fv} = internal global %V zeroinitializer");
        let _ = writeln!(self.init, "  call void @mzl_fn_imm(ptr {fv}, ptr @{name})");
        self.fvs.insert(key, fv.clone());
        Val::P(fv, K::Bor)
    }

    fn select_expr(&mut self, e: &'a Expr, arms: &'a [SelectArm]) -> Val {
        let k = self.next();
        let n = arms.len();
        let site = self.site(e.span);
        let chs = self.array(n.max(1));
        let selv = self.tmpv();
        let aft = self.slot(Rep::I);
        self.emit(&format!("store i64 -1, ptr {aft}"));
        let (mut closed, mut after) = (-1i64, -1i64);
        for (i, a) in arms.iter().enumerate() {
            let p = self.elem(&chs, n.max(1), i);
            match &a.kind {
                SelectKind::Recv { chan, .. } => {
                    let v = self.expr(chan);
                    self.dup_into(&p, &v);
                    self.rel(&v);
                }
                SelectKind::After(d) => {
                    let v = self.expr(d);
                    self.set_unit(&p);
                    let b = self.bref(&v);
                    let ms = self.ins(&format!("call i64 @mzl_ms(ptr {b})"));
                    self.emit(&format!("store i64 {ms}, ptr {aft}"));
                    self.rel(&v);
                    after = i as i64;
                }
                SelectKind::Closed => {
                    self.set_unit(&p);
                    closed = i as i64;
                }
            }
        }
        let av = self.ins(&format!("load i64, ptr {aft}"));
        let idx = self.ins(&format!("call i32 @mzl_select(ptr {chs}, i32 {n}, i64 {k}, i64 {av}, i32 {closed}, i32 {after}, ptr {selv}, ptr {site})"));
        for ci in 0..n {
            let p = self.elem(&chs, n.max(1), ci);
            self.drop_p(&p);
        }
        let rep = self.rep_e(e);
        let t = Slot { ptr: self.slot(rep), rep };
        let end = self.label();
        for (i, a) in arms.iter().enumerate() {
            let (arm, next) = (self.label(), self.label());
            let c = self.ins(&format!("icmp eq i32 {idx}, {i}"));
            self.cbr(&c, &arm, &next);
            self.lbl(&arm);
            let (mark, smark) = (self.fx.env.len(), self.fx.scope.len());
            self.rs_push(RK::Block);
            if let SelectKind::Recv { pat, .. } = &a.kind {
                self.bind_pat(pat, &Val::P(selv.clone(), K::Bor));
            }
            let v = self.expr(&a.body);
            self.store_into(&t, &v);
            self.rs_pop();
            self.cleanup(mark, smark);
            self.br(&end);
            self.lbl(&next);
        }
        self.lbl(&end);
        self.drop_p(&selv);
        self.set_unit(&selv);
        let kk = self.kind_of(e);
        self.slot_val(&t, if kk == K::Imm { K::Imm } else { K::Own })
    }

    /// `A()`: compiles actor `A` once (field initialisers, invariant, one function per handler,
    /// registered with the runtime's actor table from C) and evaluates to its index.
    fn actor_new(&mut self, n: &str, span: Span) -> Val {
        if let Some(k) = self.actor_ids.get(n) {
            return Val::I(k.to_string());
        }
        let Some(a) = self.actors.get(n).copied() else { return self.unsup("M1300", span, "this actor") };
        let k = self.actor_ids.len();
        self.actor_ids.insert(n.to_string(), k);
        let base = mizan_codegen_c::names::symbol(&mut self.symbols, &a.name, None);
        let saved = std::mem::take(&mut self.fx);
        self.fx.ret_slot = Some(Slot { ptr: self.tmpv(), rep: Rep::P });
        for (i, f) in a.fields.iter().enumerate() {
            let v = self.expr(&f.init);
            let t = self.take(&v);
            let p = self.ins(&format!("getelementptr inbounds %V, ptr %f, i64 {i}"));
            self.copy(&t, &p);
        }
        self.lbl("mz_done");
        self.drops();
        self.term("ret void");
        self.func_text(&format!("define void @{base}_init(ptr %f)"));
        let mut cdecl = format!("void {base}_init(V *f);\n");
        self.fx = Fx::default();
        let inv = if a.invariants.is_empty() {
            "NULL".to_string()
        } else {
            self.fx.ret_slot = Some(Slot { ptr: self.tmpv(), rep: Rep::P });
            for (i, f) in a.fields.iter().enumerate() {
                let p = self.ins(&format!("getelementptr inbounds %V, ptr %f, i64 {i}"));
                self.fx.env.push((f.name.clone(), Slot { ptr: p, rep: Rep::P }));
            }
            let msg = format!("invariant of actor `{}` violated:", plain(&a.name));
            for inv in &a.invariants {
                let c = self.expr(inv);
                self.check_contract(&c, &msg, inv, "%site", None);
                self.rel(&c);
            }
            self.lbl("mz_done");
            self.drops();
            self.term("ret void");
            self.func_text(&format!("define void @{base}_inv(ptr %f, ptr %site)"));
            self.fx = Fx::default();
            cdecl += &format!("void {base}_inv(V *f, const char *site);\n");
            format!("{base}_inv")
        };
        let mut hs = Vec::new();
        for hd in &a.handlers {
            let name = mizan_codegen_c::names::unique(&mut self.symbols, format!("{base}__{}", hd.name));
            self.fx.display = mizan_codegen_c::names::display(&format!("{}::{}", a.name, hd.name), None);
            self.debug_function(&name, hd.body.as_ref().map_or(hd.span, |b| b.span));
            let rs = Slot { ptr: self.tmpv(), rep: Rep::P };
            self.fx.ret_slot = Some(rs.clone());
            for (i, f) in a.fields.iter().enumerate() {
                let p = self.ins(&format!("getelementptr inbounds %V, ptr %f, i64 {i}"));
                self.fx.env.push((f.name.clone(), Slot { ptr: p, rep: Rep::P }));
            }
            for (i, p) in hd.params.iter().enumerate() {
                let q = self.ins(&format!("getelementptr inbounds %V, ptr %a, i64 {i}"));
                self.fx.owned.push(q.clone());
                self.fx.env.push((p.name.clone(), Slot { ptr: q, rep: Rep::P }));
            }
            self.enter();
            let body = hd.body.as_ref().expect("handler body");
            let v = self.expr(body);
            self.store_into(&rs, &v);
            self.lbl("mz_done");
            self.emit("call void @mzl_leave()");
            self.drops();
            self.ret_v_abi(&rs.ptr);
            self.func_text(&format!("define {{i64, i64}} @{name}(ptr %f, ptr %a, ptr %site)"));
            self.fx = Fx::default();
            cdecl += &format!("V {name}(V *f, V *a, const char *site);\n");
            hs.push(name);
        }
        self.fx = saved;
        let hn: Vec<String> = a.handlers.iter().map(|h| cstr(&h.name)).collect();
        let (hs, hn) = if hs.is_empty() { ("NULL".to_string(), "NULL".to_string()) } else { (hs.join(", "), hn.join(", ")) };
        let _ = write!(
            self.c_shims,
            "{cdecl}static const MzHandler {base}_hs[] = {{{hs}}};\nstatic const char *const {base}_hn[] = {{{hn}}};\nstatic const MzActorDesc {base}_d = {{{}, {}, {base}_init, {inv}, {}, {base}_hs, {base}_hn}};\n",
            cstr(&a.name),
            a.fields.len(),
            a.handlers.len()
        );
        let _ = writeln!(self.c_init, "    mz_actor_reg({k}, &{base}_d);");
        Val::I(k.to_string())
    }

    /// `a.send(h(args))` / `a.ask(h(args))`.
    fn actor_msg(&mut self, e: &'a Expr, recv: &'a Expr, args: &'a [Arg], h: &str, ask: bool) -> Val {
        let Some(ExprKind::Call { args: margs, .. }) = args.first().map(|a| &a.value.kind) else {
            return self.unsup("M1300", e.span, "this actor message");
        };
        let params: Vec<String> = self.actors.values().flat_map(|a| a.handlers.iter()).find(|x| x.name == h).map(|x| x.params.iter().map(|p| p.name.clone()).collect()).unwrap_or_default();
        let rv = self.expr(recv);
        let rv = self.own(rv);
        let mark = self.fx.rs.len();
        self.hold(&rv);
        let xs: Vec<&'a Expr> = margs.iter().map(|a| &a.value).collect();
        let vals = self.eval_list(&xs);
        self.fx.rs.truncate(mark);
        let mut slots = vec!["@UNIT".to_string(); params.len().max(margs.len())];
        for (i, (a, v)) in margs.iter().zip(vals.iter()).enumerate() {
            let pi = match &a.name {
                Some((n, _)) => params.iter().position(|p| p == n).unwrap_or(i),
                None => i,
            };
            slots[pi] = self.take(v);
        }
        let site = self.site(e.span);
        let n = slots.len();
        let av = if n == 0 {
            "@UNIT".to_string()
        } else {
            let arr = self.array(n);
            for (i, s) in slots.iter().enumerate() {
                let p = self.elem(&arr, n, i);
                self.copy(s, &p);
            }
            arr
        };
        let hs = self.cs(h);
        let rp = self.bref(&rv);
        let t = self.tmpv();
        self.emit(&format!("call void @mzl_actor_msg(ptr {t}, ptr {rp}, ptr {hs}, ptr {av}, i32 {n}, ptr {site}, i32 {})", ask as i32));
        self.rel(&rv);
        Val::P(t, self.kind_of(e))
    }

    fn construct_record(&mut self, e: &'a Expr, name: &str, args: &'a [Arg]) -> Val {
        let Some(decl) = self.records.get(name).copied() else { return self.unsup("M1300", e.span, &format!("the record `{name}`")) };
        let k = self.descs[&format!("R:{name}")];
        let vals = self.ordered(args, &decl.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>());
        let site = self.site(e.span);
        let d = self.ins(&format!("call ptr @mzl_desc(i32 {k})"));
        let v = self.agg(10, &d, &vals);
        if let Val::P(t, _) = &v {
            self.emit(&format!("call void @mzl_recheck(ptr {t}, ptr {site})"));
        }
        v
    }

    /// Evaluate arguments in written order and return them (owned) in field order.
    fn ordered(&mut self, args: &'a [Arg], names: &[String]) -> Vec<String> {
        let mut slots: Vec<Option<String>> = vec![None; names.len()];
        let xs: Vec<&'a Expr> = args.iter().map(|a| &a.value).collect();
        let vals = self.eval_list(&xs);
        for (a, v) in args.iter().zip(vals) {
            let n = a.name.as_ref().map(|n| n.0.as_str()).unwrap_or("");
            let i = names.iter().position(|f| f == n).unwrap_or(0);
            let tv = self.take(&v);
            if let Some(slot) = slots.get_mut(i) {
                if let Some(old) = slot.replace(tv) {
                    self.drop_p(&old);
                }
            }
        }
        slots.into_iter().map(|s| s.unwrap_or_else(|| "@UNIT".into())).collect()
    }

    fn construct_variant(&mut self, e: &'a Expr, enum_name: &str, variant: &str, args: &'a [Arg]) -> Val {
        if matches!(enum_name, "Option" | "Result") && !args.is_empty() {
            let x = self.expr(&args[0].value);
            let tx = self.take(&x);
            let t = self.tmpv();
            let f = match variant {
                "Err" => "mzl_err",
                "Ok" => "mzl_ok",
                _ => "mzl_some",
            };
            self.emit(&format!("call void @{f}(ptr {t}, ptr {tx})"));
            return Val::P(t, K::Own);
        }
        let Some(desc) = self.desc(enum_name, variant, e.span) else { return self.unit() };
        let names = self.variants.get(&(enum_name.to_string(), variant.to_string())).cloned().unwrap_or_default();
        let vals = self.ordered(args, &names);
        self.agg(11, &desc, &vals)
    }

    fn field(&mut self, e: &'a Expr, recv: &'a Expr, name: &str) -> Val {
        match self.res(e.id) {
            Some(Res::FloatPi) => return Val::F(format!("0x{:016X}", std::f64::consts::PI.to_bits())),
            Some(Res::FloatE) => return Val::F(format!("0x{:016X}", std::f64::consts::E.to_bits())),
            Some(Res::IntLimit { kind, max }) => {
                return match kind {
                    Some(k) => Val::S(*k, sized_const(*k, if *max { IntKind::max(*k) } else { IntKind::min(*k) })),
                    None => Val::I(if *max { i64::MAX } else { i64::MIN }.to_string()),
                };
            }
            Some(Res::Unwrap) => return self.expr(recv),
            Some(Res::Builtin(b)) if b == "sys_foreign" => return self.unit(),
            Some(Res::Builtin(b)) if b == "sys_net" => {
                self.shim("mzl_net_sys", "void mzl_net_sys(V *o) { *o = mz_net_sys(); }".into(), "declare void @mzl_net_sys(ptr)".into());
                let t = self.tmpv();
                self.emit(&format!("call void @mzl_net_sys(ptr {t})"));
                return Val::P(t, K::Own);
            }
            Some(Res::Builtin(b)) if matches!(b.as_str(), "sys_stdin" | "sys_clock" | "sys_rng" | "sys_random" | "sys_env" | "sys_process" | "sys_signals") => {
                let f = format!("mzl_{b}");
                self.shim(&f, format!("void {f}(V *o) {{ *o = mz_{b}(); }}"), format!("declare void @{f}(ptr)"));
                let t = self.tmpv();
                self.emit(&format!("call void @{f}(ptr {t})"));
                return Val::P(t, K::Own);
            }
            Some(Res::Builtin(b)) if b.starts_with("sys_") => return self.unsup("M1304", e.span, &format!("the capability `sys.{}`", &b[4..])),
            Some(Res::Builtin(b)) => {
                let v = self.expr(recv);
                let site = self.site(e.span);
                let bs = self.cs(b);
                let p = self.bref(&v);
                let t = self.tmpv();
                self.emit(&format!("call void @mzl_prop(ptr {t}, ptr {bs}, ptr {p}, ptr {site})"));
                self.rel(&v);
                return Val::P(t, self.kind_of(e));
            }
            Some(Res::Method { self_ty, trait_name, trait_args, name, targs }) => {
                let st = self.ty_now(self_ty);
                if let Ty::Dyn(tr) = &st {
                    return self.dyn_fn_value(e, &tr.name, name);
                }
                let trait_args: Vec<Ty> = trait_args.iter().map(|t| self.ty_now(t)).collect();
                let Some(d) = self.find_impl(&st, trait_name, &trait_args, name) else {
                    return self.unsup("M1300", e.span, &format!("the method `{name}` for `{st}`"));
                };
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                let tyenv = self.generic_env(d, &targs, Some(&st), &trait_args);
                let c = self.inst(d, tyenv);
                return self.fn_value(d, &c);
            }
            Some(Res::Variant { enum_name, variant }) => return self.nullary(enum_name, variant, e.span),
            Some(r @ (Res::Check { .. } | Res::Parse { .. } | Res::From)) => return self.static_value(r),
            _ => {}
        }
        let v = self.expr(recv);
        let site = self.site(e.span);
        let p = self.bref(&v);
        let seg = match name.parse::<usize>() {
            Ok(i) => PSeg::Tup(i),
            Err(_) => PSeg::Field(self.fid(name)),
        };
        let (t, child) = (self.ety(recv), self.ety(e));
        let x = self.seg_get(&seg, t.as_ref(), child.as_ref(), &p, &site);
        self.child_val(e, &v, x)
    }
}
