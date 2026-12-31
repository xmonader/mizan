//! Native compilation for Mizan.
//!
//! A type-checked program (after ghost erasure) is translated to one portable C11 file: the
//! runtime in `runtime.c` followed by one C function per reachable function instance. Generic
//! functions and methods are monomorphized: every distinct substitution of type parameters gets
//! its own C function, so trait-static calls such as `T.empty()` resolve at compile time.
//!
//! Values use the interpreter's model (a 16-byte tagged word, reference-counted heap objects,
//! copy on write), and every panic message, contract note and source location is produced by
//! the same rules as `mizan run`, so a native binary prints what the interpreter prints.
//! Constructs the backend does not handle yet are rejected with an `M1000`-range diagnostic
//! instead of being compiled to wrong code.
use mizan_check::ffi::{param_type, CType};
use mizan_check::names::plain;
use mizan_check::{CheckOutput, ConvMode, IntKind, Res, Ty};
use mizan_syntax::ast::*;
use mizan_syntax::{Diagnostic, SourceMap, Span};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

/// The variants with one field that the runtime itself defines, first in `mz_dtab`.
pub const MZ_BUILTIN_DESCS: [&str; 3] = ["&MZ_D_SOME", "&MZ_D_OK", "&MZ_D_ERR"];

/// `mz_dtab`: the descriptors of the variants with one field, from 1.
pub fn dtab(singles: &[String]) -> String {
    let all: Vec<&str> = MZ_BUILTIN_DESCS.iter().copied().chain(singles.iter().map(String::as_str)).collect();
    format!("const MzDesc *const mz_dtab[] = {{NULL, {}}};\n", all.join(", "))
}

/// The C runtime prepended to every generated program.
pub const RUNTIME: &str = concat!(include_str!("win.c"), include_str!("runtime.c"), include_str!("unicase.inc"), include_str!("std.c"), include_str!("winsock.c"), include_str!("conc.c"), include_str!("wasm_tasks.c"), include_str!("net.c"), include_str!("tls.c"), include_str!("fs_win.c"), include_str!("os.c"), include_str!("file.c"), include_str!("proc.c"), include_str!("crypto.c"));

/// Built-in methods the runtime implements (`mz_b_<name>`).
pub const BUILTINS: &[&str] = &[
    "ptr_is_null", "ptr_copy_bytes", "ptr_copy_cstr", "core_panic",
    "len", "is_empty", "split", "words", "lines", "lowercase", "uppercase", "trim", "to_string", "contains",
    "starts_with", "ends_with", "abs", "min", "max", "to_float", "sqrt", "floor", "ceil", "round", "to_int", "get",
    "contains_key", "entries", "keys", "values", "fold", "is_some", "is_ok", "is_none", "is_err", "or", "ok", "ok_or",
    "and_then", "map_err", "map", "first", "last", "map_range", "filter", "any", "all", "sorted", "sorted_by", "reversed", "take", "skip",
    "concat", "indices", "join", "to_list", "print_line", "print", "out_write_bytes", "out_is_terminal", "out_width", "out_height", "flush", "read_only", "read_text", "flag", "positional",
    // std (std.c)
    "chars", "codes", "to_char", "str_find", "replace", "str_slice", "repeat", "format_float", "float_bits",
    "powf", "is_nan", "bit_and", "bit_or", "bit_xor", "shift_left",
    "shift_right", "bit_not", "wrapping_add", "wrapping_sub", "wrapping_mul", "to_millis", "dur_add", "dur_sub", "binary_search",
    "list_slice",
    "list_sum", "list_sum_float", "list_min", "list_max", "index_of", "compare", "hash",
    // concurrency (conc.c)
    "spawn", "spawn_isolated", "cancel", "map_result", "start", "send", "try_send", "close", "recv", "par_map",
    // sets (maps with unit values) and more map operations (std.c)
    "to_set", "set_contains", "set_len", "set_is_empty", "set_to_list", 
    "set_intersection", "set_difference", 
    // networking (net.c)
    "net_only", "net_only_port", "net_connect", "net_connect_timeout", "net_listen", "net_listen_backlog", "net_udp", "net_under", "net_connect_unix", "net_listen_unix", "net_lookup",
    "sock_set_timeout", "sock_clear_timeout", "sock_set_deadline", "sock_clear_deadline", "sock_time_left", "net_monotonic", "tlsl_accept_tcp", "sock_close", "sock_local_addr", "sock_port", "tcpl_accept",
    "tcp_peer_addr", "tcp_shutdown", "tcp_read", "tcp_read_exact", "tcp_read_line", "tcp_read_line_max",
    "tcp_read_rest", "tcp_write", "tcp_write_text", "udp_send_to", "udp_send_text_to", "udp_recv_from",
    // Bytes (std.c)
    "bytes_len", "bytes_is_empty", "bytes_get", "bytes_slice", "bytes_take", "bytes_skip", "bytes_concat",
    "bytes_index_of", "bytes_starts_with", "bytes_ends_with", "bytes_to_list", "bytes_to_text", "bytes_to_text_lossy",
    "bytes_u16_le", "bytes_u16_be", "bytes_u32_le", "bytes_u32_be", "bytes_i64_le", "bytes_i64_be", "bytes_match_length", "bytes_slice_text",
    // std.crypto (crypto.c)
    "crypto_crc32", "crypto_ct_eq",
    // OS capabilities (os.c)
    "clock_now", "clock_ticks", "clock_sleep", "clock_yield", "clock_advance", "rng_next", "rng_next_u64", "in_take", "in_some", "in_raw", "in_ready", "out_screen", "out_resumes", "out_suspend",
    "env_get", "env_vars", "process_run", "process_exit", "process_only", "process_calls", "process_allows", "process_start", "process_fake", "proc_pipe", "proc_wait", "proc_signal", "proc_finish", "proc_id", "signals_watch", "signals_requested", "signals_wait", "signals_raise", "fs_read_text", "fs_read_bytes", "fs_exists",
    "fs_notifier", "fs_await_notice",
    "fs_list_dir", "fs_metadata", "fs_under", "fs_write_text", "fs_append_text", "fs_create_dir_all", "fs_remove_file",
    "fs_rename", "fs_write_bytes", "fs_append_bytes",
    "fs_create_dir", "fs_remove_dir", "fs_remove_dir_all", "fs_modified", "fs_permissions", "fs_set_permissions", "fs_real_path",
    // open files (file.c)
    "fs_handle_open", "fs_sync_dir", "fs_crash", "file_read_at", "file_write_at", "file_len", "file_set_len", "file_sync",
    "file_try_lock", "file_lock_wait", "file_unlock", "file_close",
    "secure_bytes", "secure_next_u64", "secure_token_hex",
];
/// The records and `FsError` variants os.c builds, in `mz_os_desc` order: (name, enum,
/// fields). The shapes are those of `std.time`, `std.fs` and `std.process`; they are emitted
/// for every program because a value can be made and printed without importing its module,
/// as under `mizan run`.
pub const OS_DESCS: [(&str, Option<&str>, &[&str]); 8] = [
    ("Instant", None, &["unix_millis"]),
    ("FileInfo", None, &["size", "is_dir", "is_link"]),
    ("ProcessOutput", None, &["status", "stdout", "stderr"]),
    ("FsNotFound", Some("FsError"), &["path"]),
    ("FsDenied", Some("FsError"), &["path"]),
    ("FsExists", Some("FsError"), &["path"]),
    ("FsEscapes", Some("FsError"), &["path"]),
    ("FsOther", Some("FsError"), &["path", "message"]),
];
/// The `std.net` and `std.tls` descriptors the runtime builds values with, in `mz_net_desc`
/// order (net.c, tls.c).
pub const NET_DESC_KEYS: [&str; 14] = [
    "V:NetError.NetDenied", "V:NetError.NetRefused", "V:NetError.NetTimeout", "V:NetError.NetBadAddress",
    "V:NetError.NetTooLarge", "V:NetError.NetClosed", "V:NetError.NetOther", "R:Datagram",
    "V:TlsError.TlsNet", "V:TlsError.TlsCertificate", "V:TlsError.TlsAlert", "V:TlsError.TlsProtocol",
    "V:TlsError.TlsConfig", "V:TlsError.TlsClientFailed",
];
/// TLS built-ins (tls.c). They need the `mizan-tls` static library, which `build.rs` builds;
/// without it they are rejected with `M1004`.
pub const TLS_BUILTINS: &[&str] = &["net_tls_connect", "net_tls_connect_with", "net_tls_listen", "net_tls_upgrade", "tlsl_accept", "tlsl_upgrade", "tls_alpn", "tls_server_name", "tls_version", "tls_cipher_suite", "crypto_sigverify", "crypto_run"];
/// The `mizan-tls` static library (docs/tls.md, "Backends"); empty when it could not be built.
const TLS_ARCHIVE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libmizan_tls_c.a"));

/// Can native programs use TLS in this build of `mizan`?
pub fn tls_available() -> bool {
    !TLS_ARCHIVE.is_empty()
}

/// Does `d` borrow its parameter `p` instead of owning it? Every parameter does but an `inout`
/// one, which is the caller's place, and a `sink` one, which the function takes over: values do not
/// change under a borrow, so the caller keeps its reference and no count moves. Whoever calls a
/// function with values it owns (a function value, a `dyn` entry) releases them after the call.
pub fn borrows_param(_d: &FnDecl, p: &Param) -> bool {
    !p.inout && !p.sink
}

/// Is `m` a built-in this backend can compile (`mz_b_<m>` in the runtime)?
pub fn has_builtin(m: &str) -> bool {
    (BUILTINS.contains(&m) && !(cfg!(windows) && windows_os_missing(m).is_some())) || (tls_available() && TLS_BUILTINS.contains(&m))
}

/// What the OS built-in `m` (os.c) belongs to, for the targets that do not have it: Windows
/// (`M1004`) and wasm32-wasi.
pub fn os_capability(m: &str) -> Option<&'static str> {
    [
        ("in_", "standard input (`sys.stdin`)"),
        ("out_screen", "`Out.set_screen`"),
        ("out_resumes", "`Out.resumes`"),
        ("out_suspend", "`Out.suspend`"),
        ("clock_", "the `Clock` capability"),
        ("rng_", "the `Rng` capability"),
        ("secure_", "the `SecureRandom` capability"),
        ("env_", "the `Env` capability"),
        ("fs_", "the `Fs` operations beyond `FsRead.read_text`"),
        ("file_", "open files (`std.file`)"),
        ("process_", "the `Process` capability"),
        ("proc_", "the `Process` capability"),
        ("signals_", "the `Signals` capability"),
    ]
    .iter()
    .find(|(p, _)| m.starts_with(p))
    .map(|(_, what)| *what)
}

/// What a Windows executable lacks of what `os_capability` names.
fn windows_os_missing(m: &str) -> Option<&'static str> {
    let there = ["clock_", "rng_", "secure_", "env_", "signals_", "fs_", "file_", "process_", "proc_"].iter().any(|p| m.starts_with(p));
    os_capability(m).filter(|_| !there)
}

/// What a Windows executable cannot do yet, of the built-ins that `os_capability` does not
/// name: rejected with `M1004` when the program is built (docs/platforms.md).
fn windows_missing(m: &str) -> Option<&'static str> {
    matches!(m, "net_under" | "net_connect_unix" | "net_listen_unix").then_some("Unix sockets on Windows")
}

/// The line a wasm C unit starts with when the program uses tasks, channels or actors: the
/// module is then built with stack switching (docs/wasm.md).
pub const WASM_TASKS_MARK: &str = "#define MZ_WASM_TASKS 1\n";

/// The line a generated C unit starts with when the program uses TLS.
pub const TLS_MARK: &str = "#define MZ_TLS 1\n";

/// Is `mark` among the first lines of `c`? Not only the first: `--schedule` puts its own before.
fn marked(c: &str, mark: &str) -> bool {
    c.lines().take(8).any(|l| l == mark.trim_end())
}

/// Does the generated C unit `c` need the TLS library?
pub fn uses_tls(c: &str) -> bool {
    marked(c, TLS_MARK)
}

/// Linker arguments for the TLS library: the archive, written into the private folder `dir` of
/// the build, and the system libraries the Rust standard library needs.
pub fn tls_link_args(dir: &Path) -> Result<Vec<String>, String> {
    let path = dir.join("libmizan_tls.a");
    std::fs::write(&path, TLS_ARCHIVE).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let mut v = vec![path.display().to_string()];
    if cfg!(windows) {
        // What the Rust standard library and the system's certificate store need.
        v.extend(["-lws2_32", "-lbcrypt", "-lcrypt32", "-ladvapi32", "-luserenv", "-lntdll"].map(String::from));
    } else {
        v.extend(["-lpthread", "-lm"].map(String::from));
    }
    if cfg!(target_os = "linux") {
        v.push("-ldl".into());
    }
    Ok(v)
}

/// Whether the wasm target rejects the built-in `m` as networking (`M1205`).
pub fn wasm_net_builtin(m: &str) -> bool {
    ["net_", "sock_", "tcp_", "tcpl_", "udp_", "tls_", "tlsl_"].iter().any(|p| m.starts_with(p))
}
/// Static functions of built-in types the runtime implements (`mz_s_<name>`).
pub const STATIC_BUILTINS: &[&str] = &["parse_float", "float_from_bits", "parse_bool", "from_codes", "set_empty", "set_from", "map_from", "ptr_null", "clock_fake", "rng_seeded", "env_fake", "process_fake", "fs_fake", "signals_fake", "net_fake",
    "secure_fake", "bytes_empty", "bytes_from_list", "bytes_from_text", "bytes_from_latin1", "bytes_zeros"];
pub const BUILTINS_MUT: &[&str] = &["push", "pop", "remove", "insert", "list_insert", "list_remove", "list_sort", "list_sort_by",
    "list_reverse", "list_append", "map_update", "set_insert", "set_remove",
    "bytes_push", "bytes_append", "bytes_append_slice", "bytes_append_back", "bytes_set_u32_le", "bytes_append_text",
    "crypto_sha1", "crypto_sha256", "crypto_sha512"];

/// The bytes that the static built-in `m` makes of a literal, when it can do so without failing.
pub fn literal_bytes(m: &str, args: &[Arg]) -> Option<Vec<u8>> {
    let text = match args {
        [a] => match &a.value.kind {
            ExprKind::Str(segs) => match &segs[..] {
                [] => "",
                [StrSeg::Lit(l)] => l,
                _ => return None,
            },
            _ => return None,
        },
        _ => return None,
    };
    match m {
        "bytes_from_text" => Some(text.as_bytes().to_vec()),
        "bytes_from_latin1" => text.chars().map(|c| u8::try_from(c).ok()).collect(),
        _ => None,
    }
}

/// Compile checked, ghost-erased modules to a C11 translation unit.
pub fn compile(mods: &[Module], info: &CheckOutput, sm: &SourceMap) -> Result<String, Vec<Diagnostic>> {
    compile_for(mods, info, sm, false, false)
}

/// [`compile`] with `#line` directives, so that a debugger shows the Mizan source.
pub fn compile_debug(mods: &[Module], info: &CheckOutput, sm: &SourceMap) -> Result<String, Vec<Diagnostic>> {
    compile_for(mods, info, sm, false, true)
}

/// Compile for `wasm32-wasi`: like [`compile`], but constructs the WebAssembly build cannot run
/// (anything that catches a panic, threads, FFI, the file system) are rejected with
/// `M1200`-`M1204` diagnostics. Build the result with [`build_wasm`].
pub fn compile_wasm(mods: &[Module], info: &CheckOutput, sm: &SourceMap) -> Result<String, Vec<Diagnostic>> {
    compile_for(mods, info, sm, true, false)
}

fn compile_for(mods: &[Module], info: &CheckOutput, sm: &SourceMap, wasm: bool, debug: bool) -> Result<String, Vec<Diagnostic>> {
    let mut g = Gen::new(mods, info, sm);
    g.wasm = wasm;
    g.debug = debug;
    let Some(main) = g.fns.get("main").copied() else {
        return Err(vec![Diagnostic::new("M0801", Span::default(), "the program has no `main` function")]);
    };
    g.run(main);
    if !g.diags.is_empty() {
        let mut seen = std::collections::HashSet::new();
        g.diags.retain(|d| seen.insert((d.code, d.span, d.message.clone())));
        // one diagnostic for each thing Windows lacks, not one for each built-in of it
        if cfg!(windows) && !wasm {
            let mut said = std::collections::HashSet::new();
            g.diags.retain(|d| !d.message.contains("on Windows") || said.insert(d.message.clone()));
        }
        return Err(g.diags);
    }
    Ok(g.finish())
}

/// C type, wrap-into-V function and unwrap expression (of `r`) for an exported signature type.
pub fn export_type(t: Option<&TypeExpr>) -> Option<(&'static str, &'static str, &'static str)> {
    let Some(t) = t else { return Some(("void", "", "")) };
    match &t.kind {
        TypeKind::Tuple(ts) if ts.is_empty() => Some(("void", "", "")),
        TypeKind::Named(n, a) if a.is_empty() => match n.as_str() {
            "Int" => Some(("int64_t", "mz_int", "r.u.i")),
            "Float64" => Some(("double", "mz_float", "r.u.f")),
            "Bool" => Some(("bool", "mz_bool", "r.u.i != 0")),
            "Unit" => Some(("void", "", "")),
            s => IntKind::from_name(s).map(|k| {
                let wrap = match k {
                    IntKind::I8 => "mz_from_i8",
                    IntKind::I16 => "mz_from_i16",
                    IntKind::I32 => "mz_from_i32",
                    IntKind::I64 => "mz_from_i64",
                    IntKind::U8 => "mz_from_u8",
                    IntKind::U16 => "mz_from_u16",
                    IntKind::U32 => "mz_from_u32",
                    IntKind::U64 => "mz_from_u64",
                };
                (k.c_type(), wrap, "r.u.i")
            }),
        },
        _ => None,
    }
}

/// Libraries named by `foreign "C" lib "..."` blocks, in first-use order.
pub fn foreign_libs(mods: &[Module]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for m in mods {
        for it in &m.items {
            if let ItemKind::Fn(f) = &it.kind {
                if let Some(l) = f.foreign.as_ref().filter(|_| !f.cabi.as_ref().is_some_and(|s| s.memory.is_some())) {
                    if !v.contains(l) {
                        v.push(l.clone());
                    }
                }
            }
        }
    }
    v
}

/// The argument that links the library named by `foreign "C" lib "..."`, as the interpreter
/// finds it: a path or an exact file name (`libfoo.so.2`) is taken as written, and a library
/// that has no development link (`libfoo.so`) is linked by its versioned file.
pub fn link_arg(cc: &str, lib: &str) -> String {
    if lib.contains('/') {
        return lib.to_string();
    }
    if lib.contains(".so") {
        return format!("-l:{lib}");
    }
    // Where the compiler would find `file`; it prints the bare name when it does not.
    let find = |file: String| {
        let o = Command::new(cc).arg(format!("-print-file-name={file}")).output().ok()?;
        let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
        (p != file && Path::new(&p).exists()).then_some(p)
    };
    if cfg!(target_os = "linux") && find(format!("lib{lib}.so")).is_none() && find(format!("lib{lib}.a")).is_none() {
        for v in ["6", "1", "0", "2", "3"] {
            if let Some(p) = find(format!("lib{lib}.so.{v}")) {
                return p;
            }
        }
    }
    format!("-l{lib}")
}

/// Compare the constants and structs of `foreign ... header "x.h"` blocks with the C header, by
/// compiling static assertions. A header that the compiler cannot find is returned as a note: what
/// is declared from it is then not checked. A wrong value or layout is an error.
pub fn check_constants(mods: &[Module], cc: &str) -> Result<Vec<String>, String> {
    let mut headers: Vec<(&str, String)> = Vec::new();
    for it in mods.iter().flat_map(|m| &m.items) {
        let ItemKind::Fn(f) = &it.kind else { continue };
        let (None, Some(sig), Some(body)) = (&f.foreign, f.cabi.as_deref(), &f.body) else { continue };
        let (Some(header), Some(value)) = (sig.header.as_deref(), mizan_check::ffi::const_value(body)) else { continue };
        let name = plain(&f.name);
        let value = if value == i128::from(i64::MIN) { "(-9223372036854775807LL - 1)".to_string() } else if value > i128::from(i64::MAX) { format!("{value}ULL") } else { format!("{value}LL") };
        let line = format!("_Static_assert(({name}) == {value}, \"constant {name} of the foreign block is not the value in the header\");\n");
        match headers.iter_mut().find(|h| h.0 == header) {
            Some(h) => h.1.push_str(&line),
            None => headers.push((header, line)),
        }
    }
    for it in mods.iter().flat_map(|m| &m.items) {
        let ItemKind::Fn(f) = &it.kind else { continue };
        let Some(MemOp::Struct { of, kind: MemKind::New }) = f.cabi.as_ref().and_then(|s| s.memory.as_deref()) else { continue };
        let Some(header) = of.header.as_deref() else { continue };
        let checks = cffi::header_checks(of);
        match headers.iter_mut().find(|h| h.0 == header) {
            Some(h) => h.1.push_str(&checks),
            None => headers.push((header, checks)),
        }
    }
    let compile = |source: String| -> Result<std::process::Output, String> {
        let mut child = Command::new(cc)
            .args(["-std=gnu11", "-fsyntax-only", "-x", "c", "-"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run the C compiler `{cc}`: {e}"))?;
        if let Some(mut pipe) = child.stdin.take() {
            use std::io::Write as _;
            // A compiler that stops early closes the pipe; its status says why.
            let _ = pipe.write_all(source.as_bytes());
        }
        child.wait_with_output().map_err(|e| format!("cannot run the C compiler `{cc}`: {e}"))
    };
    let mut notes = Vec::new();
    for (header, asserts) in headers {
        let include = format!("#include <stddef.h>\n#include <stdint.h>\n#include <{header}>\n");
        if !compile(include.clone())?.status.success() {
            notes.push(format!("note: the header `{header}` was not found, so the constants and structs declared from it are not checked"));
            continue;
        }
        let o = compile(include + &asserts)?;
        if !o.status.success() {
            return Err(format!("the constants or structs of a `foreign` block do not match `{header}`:\n{}", String::from_utf8_lossy(&o.stderr)));
        }
    }
    Ok(notes)
}

/// The C code of a call to the foreign function `d` (docs/ffi.md): the argument checks, the
/// call through a private alias bound to the real symbol, and the results boxed into the `V`
/// variable `t`. `arg(i)` is the C expression of Mizan argument `i` (a `V`); the code uses
/// `site`. Returns the alias prototype and the code, or the span and text of an `M1010`
/// diagnostic.
///
/// For `wasm32-wasi` (`wasm`), the function is an import from the wasm module named by its
/// `lib`, and the range checks follow wasm32's C types (`long` and `size_t` are 32 bits).
pub fn foreign_call(d: &FnDecl, arg: &dyn Fn(usize) -> String, t: &str, wasm: bool) -> Result<(String, String), (Span, String)> {
    let Some(sig) = d.cabi.as_deref() else {
        return Err((d.name_span, format!("the foreign function `{}`", d.name)));
    };
    let name = plain(d.name.strip_suffix("__byvalue").unwrap_or(&d.name));
    let mut code = String::new();
    // Definitions that the call needs: structs and trampolines.
    let mut defs = String::new();
    match sig.memory.as_deref() {
        Some(MemOp::Struct { of, kind }) => {
            cffi::operate(&mut defs, &mut code, of, *kind, arg, t);
            return Ok((defs, format!("{{\n{code}}}\n")));
        }
        Some(m @ (MemOp::Keep(_) | MemOp::Release(_))) => {
            cffi::keep(&mut defs, &mut code, arg, t, matches!(m, MemOp::Release(_)));
            return Ok((defs, format!("{{\n{code}}}\n")));
        }
        None => {}
    }
    let mut ps = Vec::new();
    let mut args = Vec::new();
    let mut outs = Vec::new();
    // What sets up the callbacks of this call, and the slots they are found in.
    let mut arm = String::new();
    let mut slots: Vec<String> = Vec::new();
    let mut into = None;
    for (i, p) in sig.params.iter().enumerate() {
        let Some(k) = param_type(p).filter(|k| *k != CType::Unit) else {
            return Err((p.span, format!("the foreign parameter type of `{}`", p.name)));
        };
        let c = k.c_name();
        match &p.shape {
            CShape::Plain => {}
            CShape::Result(s) => {
                cffi::define_struct(&mut defs, s);
                let CSource::Arg(x) = p.source else { continue };
                into = Some(format!("*(({} *)(intptr_t){}.u.i)", cffi::struct_name(s), arg(x)));
                continue;
            }
            CShape::ByValue(s) => {
                cffi::define_struct(&mut defs, s);
                let CSource::Arg(x) = p.source else { continue };
                let (ty, a) = (cffi::struct_name(s), arg(x));
                let null = cstr(&format!("argument `{}` of foreign function `{name}` is a null pointer", p.name));
                let _ = writeln!(code, "if (!{a}.u.i) mz_panic(site, {null});");
                ps.push(ty.clone());
                args.push(format!("*(({ty} *)(intptr_t){a}.u.i)"));
                continue;
            }
            CShape::Callback(cb) => {
                let CSource::Arg(x) = p.source else { continue };
                let slot = slots.len();
                if slot == cffi::SLOTS || wasm {
                    return Err((p.span, format!("the callback parameter `{}`", p.name)));
                }
                let pool = cffi::during(&mut defs, cb);
                let _ = writeln!(arm, "unsigned mz_k{slot} = {}(site);\n{}[mz_k{slot}] = (MzSlot){{{}, site, 1}};", pool.pick, pool.slots, arg(x));
                slots.push(format!("{}[mz_k{slot}]", pool.slots));
                ps.push(cffi::pointer_type(cb, ""));
                args.push(format!("{}[mz_k{slot}]", pool.table));
                continue;
            }
            CShape::Kept(cb) => {
                let tramp = cffi::kept(&mut defs, cb);
                ps.push(cffi::pointer_type(cb, ""));
                args.push(tramp);
                continue;
            }
        }
        match p.source {
            CSource::Out => {
                ps.push(format!("{c} *"));
                let _ = writeln!(code, "{c} mz_o{i} = 0;");
                args.push(format!("&mz_o{i}"));
                outs.push((k, format!("mz_o{i}"), p.name.clone()));
            }
            CSource::Len(x) => {
                ps.push(c.to_string());
                let Some(of) = sig.params.iter().find(|q| q.source == CSource::Arg(x)) else {
                    return Err((p.span, format!("the foreign length parameter `{}`", p.name)));
                };
                let a = arg(x);
                let who = format!("the length of argument `{}` of foreign function `{name}`", of.name);
                let len = match CType::of(Some(&of.ty)) {
                    Some(CType::Buf { text, nullable }) => {
                        let s = if text { "STR" } else { "BYT" };
                        if nullable {
                            format!("(mz_good({a}, \"len\", site) ? {s}(mz_inner({a}))->len : 0)")
                        } else {
                            format!("{s}({a})->len")
                        }
                    }
                    _ => return Err((p.span, format!("the foreign length parameter `{}`", p.name))),
                };
                let _ = writeln!(code, "int64_t mz_n{i} = {len};");
                range_check(&mut code, k, &format!("mz_n{i}"), &who, wasm);
                args.push(format!("({c})mz_n{i}"));
            }
            CSource::Arg(x) => {
                ps.push(c.to_string());
                let a = arg(x);
                let who = format!("argument `{}` of foreign function `{name}`", p.name);
                if k.is_integer() {
                    range_check(&mut code, k, &format!("{a}.u.i"), &who, wasm);
                }
                // The value behind `Some`, or a null pointer for `None`.
                let (some, v) = match k {
                    CType::Str { nullable: true } | CType::Buf { nullable: true, .. } => (Some(format!("mz_good({a}, \"ffi\", site)")), format!("mz_inner({a})")),
                    _ => (None, a.clone()),
                };
                let value = match k {
                    CType::Float => format!("(float){a}.u.f"),
                    CType::Double => format!("{a}.u.f"),
                    CType::Str { .. } => {
                        let nul = cstr(&format!("{who} contains a NUL byte, so it cannot be passed as a CStr"));
                        let test = some.as_ref().map_or(String::new(), |s| format!("{s} && "));
                        let _ = writeln!(code, "if ({test}memchr(STR({v})->s, 0, (size_t)STR({v})->len)) mz_panic(site, {nul});");
                        format!("(const char *)STR({v})->s")
                    }
                    CType::Ptr => format!("(void *)(intptr_t){a}.u.i"),
                    CType::Buf { text: true, .. } => format!("(const void *)STR({v})->s"),
                    // An empty `Bytes` may own no buffer; C must still get a non-null address.
                    CType::Buf { text: false, .. } => format!("(BYT({v})->p ? (const void *)BYT({v})->p : (const void *)\"\")"),
                    _ => format!("({c}){a}.u.i"),
                };
                args.push(match some {
                    Some(s) => format!("({s} ? {value} : ({c})0)"),
                    None => value,
                });
            }
        }
    }
    let Some(rk) = CType::of(sig.ret.as_ref()).filter(|k| !matches!(k, CType::Buf { .. })) else {
        return Err((d.name_span, format!("the foreign result type of `{}`", d.name)));
    };
    let sym = d.c_symbol();
    let alias = format!("mz_ffi_{}", ident(sym));
    // A wasm import passes integers narrower than 32 bits as i32, and another module need not
    // extend them: declare them 32 bits wide and narrow the result here.
    let wide = |k: &str| -> String {
        match k {
            "int8_t" | "int16_t" | "char" if wasm => "int32_t".into(),
            "uint8_t" | "uint16_t" if wasm => "uint32_t".into(),
            _ => k.to_string(),
        }
    };
    let params = if ps.is_empty() { "void".to_string() } else { ps.iter().map(|k| wide(k)).collect::<Vec<_>>().join(", ") };
    // A variadic function is declared with what comes before its `...`; C promotes the rest.
    let ret_type = match &sig.params.first().map(|p| &p.shape) {
        Some(CShape::Result(s)) => cffi::struct_name(s),
        _ => rk.c_name().to_string(),
    };
    let params = match sig.variadic {
        Some(_) if wasm => return Err((d.name_span, format!("the variadic foreign function `{}` on wasm", d.name))),
        Some(n) => format!("{}, ...", ps[..n.min(ps.len())].join(", ")),
        None => params,
    };
    let proto = if wasm {
        let lib = d.foreign.as_deref().unwrap_or("env");
        format!("{} {alias}({params}) __attribute__((import_module({}), import_name({})));", wide(rk.c_name()), cstr(lib), cstr(sym))
    } else {
        format!("{ret_type} {alias}({params}) __asm__(MZ_SYM({}));", cstr(sym))
    };
    let call = format!("{alias}({})", args.join(", "));
    // After every check of the arguments: a panic there leaves no callback armed.
    code += &arm;
    let mut results = Vec::new();
    // Between these two only C's own code runs (conc.c, "calls that block").
    let blocking = sig.blocking && !wasm;
    if blocking {
        code += "MzTask *mz_far_t = mz_go_away();\n";
    }
    if let Some(into) = &into {
        let _ = writeln!(code, "{into} = {call};");
    } else if rk == CType::Unit {
        let _ = writeln!(code, "{call};");
    } else {
        let _ = writeln!(code, "{} mz_r = {call};", rk.c_name());
        results.push((rk, "mz_r".to_string(), String::new()));
    }
    if blocking {
        code += "mz_go_back(mz_far_t);\n";
    }
    for slot in &slots {
        let _ = writeln!(code, "{slot}.on = 0;");
    }
    if !wasm {
        // A callback that ran during this call may have panicked.
        let _ = writeln!(code, "if (mz_cb_panic) mz_cb_raise();");
    }
    results.extend(outs);
    let boxed: Vec<String> = results.iter().enumerate().map(|(n, (k, x, out))| {
        let what = match out.as_str() {
            "" => format!("foreign function `{name}`"),
            p => format!("`out` parameter `{p}` of foreign function `{name}`"),
        };
        let v = format!("mz_v{n}");
        box_value(&mut code, *k, x, &v, &what);
        v
    }).collect();
    let _ = match boxed.as_slice() {
        [] => writeln!(code, "{t} = MZ_UNIT;"),
        [v] => writeln!(code, "{t} = {v};"),
        many => writeln!(code, "{{ V mz_xs[] = {{{}}}; {t} = mz_vec_from(T_TUPLE, mz_xs, {}); }}", many.join(", "), many.len()),
    };
    // The locals of one call must not clash with another's in the same function.
    Ok((defs + &proto, format!("{{\n{code}}}\n")))
}

/// Declare the `V` variable `v` and box into it the C value `x` of type `k`, which `what` names
/// in the panic for a value that Mizan cannot hold.
fn box_value(code: &mut String, k: CType, x: &str, v: &str, what: &str) {
    let _ = writeln!(code, "V {v};");
    let _ = match k {
        CType::Float | CType::Double => writeln!(code, "{v} = mz_float((double){x});"),
        CType::Str { nullable } => {
            let null = cstr(&format!("{what} returned a null CStr"));
            let utf8 = cstr(&format!("{what} returned a CStr that is not valid UTF-8"));
            let check = format!("if (!mz_utf8_valid((const unsigned char *){x}, (int64_t)strlen({x}))) mz_panic(site, {utf8});");
            if nullable {
                writeln!(code, "if ({x}) {{ {check} {v} = mz_some(mz_str({x}, (int64_t)strlen({x}))); }} else {v} = mz_none();")
            } else {
                writeln!(code, "if (!{x}) mz_panic(site, {null}); {check} {v} = mz_str({x}, (int64_t)strlen({x}));")
            }
        }
        CType::Ptr => writeln!(code, "{v} = mz_int((int64_t)(intptr_t){x});"),
        CType::Size => writeln!(code, "if ((uint64_t){x} > (uint64_t)INT64_MAX) mz_panic(site, {}); {v} = mz_int((int64_t){x});", cstr(&format!("{what} returned a CSize too large for Int"))),
        CType::Char => writeln!(code, "{v} = mz_int((int64_t)(unsigned char){x});"),
        CType::Sized(ik) => writeln!(code, "{v} = mz_sized({}, (int64_t){x});", int_tag(Some(ik))),
        _ => writeln!(code, "{v} = mz_int((int64_t){x});"),
    };
}

/// A panic unless the `int64_t` expression `x` fits in the C integer type `k`.
fn range_check(code: &mut String, k: CType, x: &str, who: &str, wasm: bool) {
    let (lo, hi, why) = match k {
        CType::Int => (Some("INT32_MIN"), Some("INT32_MAX"), "does not fit in a CInt (32 bits)"),
        CType::UInt => (Some("0"), Some("4294967295LL"), "does not fit in a CUInt (32 bits, not negative)"),
        CType::Char => (Some("-128"), Some("255"), "does not fit in a CChar (one byte)"),
        CType::Long if wasm => (Some("INT32_MIN"), Some("INT32_MAX"), "does not fit in a CLong (32 bits on wasm32)"),
        CType::Size if wasm => (Some("0"), Some("4294967295LL"), "does not fit in a CSize (32 bits on wasm32)"),
        CType::Size => (Some("0"), None, "but a CSize cannot be negative"),
        // A length narrower than `Int`.
        CType::Sized(ik) if x.starts_with("mz_n") && ik.bits() < 64 => {
            let hi = match ik {
                IntKind::I8 => "INT8_MAX",
                IntKind::U8 => "UINT8_MAX",
                IntKind::I16 => "INT16_MAX",
                IntKind::U16 => "UINT16_MAX",
                IntKind::I32 => "INT32_MAX",
                _ => "4294967295LL",
            };
            (None, Some(hi), "does not fit in the C length type")
        }
        _ => return,
    };
    let test: Vec<String> = lo.map(|l| format!("{x} < {l}")).into_iter().chain(hi.map(|h| format!("{x} > {h}"))).collect();
    let _ = writeln!(code, "if ({}) mz_panicf(site, {}, (long long){x});", test.join(" || "), cstr(&format!("{who} is %lld, which {why}").replace("which but", "but")));
}

/// Compile a library: every `@export("C")` function becomes a C-ABI symbol. Returns the C
/// translation unit (to build with `-DMZ_LIB`) and the generated header.
pub fn compile_lib(mods: &[Module], info: &CheckOutput, sm: &SourceMap) -> Result<(String, String), Vec<Diagnostic>> {
    let mut g = Gen::new(mods, info, sm);
    let exports: Vec<&FnDecl> = mods.iter().flat_map(|m| &m.items).filter_map(|it| match &it.kind {
        ItemKind::Fn(f) if f.export.is_some() => Some(f),
        _ => None,
    }).collect();
    if exports.is_empty() {
        return Err(vec![Diagnostic::new("M1010", Span::default(), "the library exports nothing: mark public functions with `@export(\"C\")`")]);
    }
    let header = g.run_lib(&exports);
    if g.uses_tls {
        g.diags.push(Diagnostic::new("M1004", Span::default(), "TLS (`std.tls`, `https://`) is not supported in `--lib` builds"));
    }
    if !g.diags.is_empty() {
        let mut seen = std::collections::HashSet::new();
        g.diags.retain(|d| seen.insert((d.code, d.span, d.message.clone())));
        return Err(g.diags);
    }
    Ok((format!("#include <stdbool.h>\n#define MZ_LIB 1\n{}", g.finish()), header))
}

/// Build `c` (from [`compile_lib`]) into the static library `out` (`libname.a`) with `cc` and `ar`.
pub fn build_static_lib(c: &str, out: &Path, cc: &str, opt: u8) -> Result<(), String> {
    let c_path = out.with_extension("mz.c");
    let o_path = out.with_extension("mz.o");
    let _parts = [Temp::new(c_path.clone()), Temp::new(o_path.clone())];
    std::fs::write(&c_path, c).map_err(|e| format!("cannot write {}: {e}", c_path.display()))?;
    let r = Command::new(cc).arg("-std=c11").arg("-ffp-contract=off").arg(format!("-O{opt}")).arg("-c").arg("-o").arg(&o_path).arg(&c_path).output();
    let o = r.map_err(|e| format!("cannot run the C compiler `{cc}`: {e}"))?;
    if !o.status.success() {
        return Err(format!("the C compiler `{cc}` failed:\n{}", String::from_utf8_lossy(&o.stderr)));
    }
    let _ = std::fs::remove_file(out);
    let a = Command::new("ar").arg("rcs").arg(out).arg(&o_path).output();
    let a = a.map_err(|e| format!("cannot run `ar`: {e}"))?;
    if !a.status.success() {
        return Err(format!("`ar` failed:\n{}", String::from_utf8_lossy(&a.stderr)));
    }
    Ok(())
}

/// Write `c` next to `out` and build it as one unit with the C compiler `cc` (`-O2` when
/// `release`, else `-O1`).
pub fn build_executable(c: &str, out: &Path, cc: &str, release: bool) -> Result<(), String> {
    build_executable_with(c, out, cc, release, &[])
}

/// Like [`build_executable`], also linking `-l<lib>` for each foreign library.
pub fn build_executable_with(c: &str, out: &Path, cc: &str, release: bool, libs: &[String]) -> Result<(), String> {
    build_optimized(c, out, cc, if release { 2 } else { 1 }, false, libs)
}

/// Build `c` as one unit at optimization level `opt`: the build of `--release` and `-O1` to
/// `-O3`. Development builds are [`build_dev`].
pub fn build_optimized(c: &str, out: &Path, cc: &str, opt: u8, debug: bool, libs: &[String]) -> Result<(), String> {
    let c_path = out.with_extension("mz.c");
    let _c = Temp::new(c_path.clone());
    std::fs::write(&c_path, c).map_err(|e| format!("cannot write {}: {e}", c_path.display()))?;
    let mut cmd = Command::new(cc);
    cmd.arg("-std=c11").arg("-ffp-contract=off").arg(format!("-O{opt}")).arg("-o").arg(out).arg(&c_path);
    if debug {
        cmd.arg("-g");
    }
    let dir = native::BuildDir::new()?;
    if uses_tls(c) {
        cmd.args(tls_link_args(dir.path())?);
    }
    for l in libs {
        cmd.arg(link_arg(cc, l));
    }
    // Windows C libraries include the math functions and have no separate libm (clang there
    // fails on `-lm`); tasks need pthreads, which only Unix builds use.
    if !cfg!(windows) {
        cmd.arg("-lm");
    }
    if cfg!(unix) {
        cmd.arg("-lpthread");
    }
    cmd.args(windows_link_args());
    let o = cmd.output().map_err(|e| format!("cannot run the C compiler `{cc}`: {e}"))?;
    if !o.status.success() {
        return Err(format!("the C compiler `{cc}` failed:\n{}", String::from_utf8_lossy(&o.stderr)));
    }
    Ok(())
}

/// What linking needs on Windows, after the program and its libraries.
pub(crate) fn windows_link_args() -> &'static [&'static str] {
    // MinGW's thread-local variables come from its pthread library: linked statically, the
    // executable needs no DLL of the compiler to run.
    if cfg!(windows) { &["-static", "-lws2_32", "-lbcrypt", "-lshell32"] } else { &[] }
}

/// Built-in methods the wasm target rejects, with their diagnostic code and description.
fn wasm_rejected_builtin(m: &str) -> Option<(&'static str, &'static str)> {
    match m {
        "crypto_sigverify" => Some(("M1004", "signature verification (`PublicKey` in `std.crypto`)")),
        "crypto_run" => Some(("M1004", "ciphers and private keys (`std.crypto`)")),
        _ if wasm_net_builtin(m) => Some(("M1205", "networking (WASI preview1 cannot open sockets)")),
        _ if os_capability(m).is_some() => os_capability(m).map(|what| ("M1004", what)),
        _ => None,
    }
}

/// Built-ins of structured concurrency: a wasm module that uses them switches stacks.
fn wasm_task_builtin(m: &str) -> bool {
    matches!(m, "spawn" | "spawn_isolated" | "cancel" | "map_result" | "start" | "send" | "try_send" | "close" | "recv" | "par_map")
}

/// The freestanding libc subset a wasm build links (see `src/wasm/`).
const WASM_LIBC_H: &str = include_str!("wasm/mzlibc.h");
const WASM_LIBC_C: &str = include_str!("wasm/libc.c");
const WASM_SWITCH_C: &str = include_str!("wasm/switch.c");

/// Does the wasm C unit `c` use tasks (and so need stack switching)?
pub fn uses_wasm_tasks(c: &str) -> bool {
    marked(c, WASM_TASKS_MARK)
}

/// Build `c` (from [`compile_wasm`]) into the WebAssembly module `out` with `clang`
/// (`--target=wasm32-wasi`, freestanding, no sysroot) and `wasm-ld`. The module imports only
/// WASI preview1 functions and exports `_start`.
pub fn build_wasm(c: &str, out: &Path, clang: &str, release: bool) -> Result<(), String> {
    let folder = native::BuildDir::new()?;
    let dir = folder.path();
    let inc = dir.join("include");
    let write = |p: &Path, s: &str| std::fs::write(p, s).map_err(|e| format!("cannot write {}: {e}", p.display()));
    let r = (|| {
        std::fs::create_dir_all(&inc).map_err(|e| format!("cannot create {}: {e}", inc.display()))?;
        write(&inc.join("mzlibc.h"), WASM_LIBC_H)?;
        for h in ["stdio.h", "stdlib.h", "string.h", "math.h", "setjmp.h", "errno.h", "time.h"] {
            write(&inc.join(h), "#include \"mzlibc.h\"\n")?;
        }
        write(&dir.join("prog.c"), c)?;
        write(&dir.join("libc.c"), WASM_LIBC_C)?;
        let mut cmd = Command::new(clang);
        cmd.arg("--target=wasm32-wasi").arg("-std=c11").arg("-ffp-contract=off").arg(if release { "-O2" } else { "-O1" });
        cmd.args(["-nostdlib", "-ffreestanding", "-fno-exceptions", "-w"]).arg("-isystem").arg(&inc);
        cmd.args(["-Wl,-z,stack-size=33554432", "-Wl,--gc-sections"]);
        if release {
            cmd.arg("-Wl,--strip-all");
        }
        cmd.arg("-o").arg(out).arg(dir.join("prog.c")).arg(dir.join("libc.c"));
        let tasks = uses_wasm_tasks(c);
        if tasks {
            write(&dir.join("switch.c"), WASM_SWITCH_C)?;
            cmd.arg(dir.join("switch.c"));
        }
        let o = cmd.output().map_err(|e| format!("cannot run `{clang}` for the wasm32-wasi target: {e}"))?;
        if !o.status.success() {
            return Err(format!("`{clang}` failed for the wasm32-wasi target:\n{}", String::from_utf8_lossy(&o.stderr)));
        }
        if tasks {
            let m = std::fs::read(out).map_err(|e| format!("cannot read {}: {e}", out.display()))?;
            let m = add_stack_switching(&m)?;
            std::fs::write(out, m).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
        }
        Ok(())
    })();
    r
}

#[derive(Clone, Copy, PartialEq)]
enum K {
    /// The C variable holds a reference this code owns and must consume or drop.
    Own,
    /// Borrowed from a variable or object that outlives the use.
    Bor,
    /// A scalar: no reference count.
    Imm,
}

#[derive(Clone)]
struct CV {
    c: String,
    k: K,
}

fn imm(c: impl Into<String>) -> CV {
    CV { c: c.into(), k: K::Imm }
}

enum PSeg {
    Field(usize),
    Tup(usize),
    Key(CV),
}

struct Place {
    /// The place expression (the key of `Annotations::recheck`).
    id: NodeId,
    root: String,
    segs: Vec<PSeg>,
    /// The static type of the root and of the place after each segment, where known.
    tys: Vec<Option<Ty>>,
}

enum Slot {
    Val(CV),
    Place(Place),
}

/// The C signature of a function instance: the parameters (and the result) whose static type is a
/// scalar cross as plain C values, the others as `V`.
#[derive(Clone, Default)]
struct Sig {
    params: Vec<Option<Ty>>,
    ret: Option<Ty>,
}

/// A function instance waiting to be compiled: declaration, type arguments, C name.
type Job<'a> = (&'a FnDecl, Vec<(String, Ty)>, String);

/// What a loop hands to its body: an element, or the key and value of a map entry (expressions of
/// type `V`).
enum Elem {
    Val(String),
    Entry(String, String),
}

/// What a scope of owned resources is, for the jumps that leave it.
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
    /// Scopes of variables that own resources (docs/resources.md), innermost last.
    rs: Vec<(RK, Vec<String>)>,
    body: String,
    decls: String,
    env: Vec<(String, String)>,
    owned: Vec<String>,
    /// Set while binding a pattern whose value outlives the variables: they borrow from it.
    lend: bool,
    /// The variables that borrow (parameters, pattern bindings), which nothing moves out of.
    borrowed: Vec<String>,
    scope: Vec<String>,
    loops: Vec<Option<String>>,
    tyenv: Vec<(String, Ty)>,
    in_old: bool,
    /// Compiling a built-in written in Mizan.
    core: bool,
    /// Where `return` and `?` go inside a `scope` body: (result variable, label).
    ret: Option<(String, String)>,
    /// C variables that hold a scalar of this type: they are never reference counted.
    scalars: HashMap<String, Ty>,
    /// The scrutinee of the `match` being compiled and the variable holding its variant name.
    match_id: Option<(String, String)>,
    /// The C variables of the function, and its own name, which its closures are named after.
    used: HashSet<String>,
    symbol: String,
    /// The last number `next` gave.
    n: usize,
    /// The function as a backtrace names it.
    display: String,
    /// Where the code being written comes from, for `#line`.
    at: Option<Span>,
}

struct Gen<'a> {
    info: &'a CheckOutput,
    sm: &'a SourceMap,
    fns: HashMap<&'a str, &'a FnDecl>,
    impls: HashMap<(String, String), HashMap<&'a str, &'a FnDecl>>,
    /// The impl each impl method belongs to (keyed by the method's address), for generic impls.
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
    /// Constants with a function that keeps their value (`kept_const`).
    consts: std::collections::HashSet<String>,
    /// Write `#line` directives.
    debug: bool,
    /// The names of the functions so far, and the C symbols of `foreign` blocks.
    symbols: HashSet<String>,
    foreign_names: HashSet<String>,
    /// The path `#line` gives each source file.
    paths: HashMap<u16, String>,
    kstrs: HashMap<String, usize>,
    kstrs_v: Vec<String>,
    kbytes: HashMap<Vec<u8>, usize>,
    kbytes_v: Vec<Vec<u8>>,
    actors: HashMap<&'a str, &'a ActorDecl>,
    actor_ids: HashMap<String, usize>,
    descs: HashMap<String, String>,
    descs_c: String,
    globals: String,
    protos: String,
    // The guarded definitions of foreign calls that `protos` has.
    ffi_defs: HashSet<String>,
    bodies: String,
    init: String,
    insts: HashMap<String, String>,
    sigs: HashMap<String, Sig>,
    queue: Vec<Job<'a>>,
    fvs: HashMap<String, String>,
    refines: HashMap<String, String>,
    fx: Fx,
    diags: Vec<Diagnostic>,
    /// Compiling for `wasm32-wasi`: reject what that target cannot run (M1200-M1204).
    wasm: bool,
    /// Trait declarations, vtables (`trait|type`) and `dyn` dispatch thunks (`trait.method`).
    traits: HashMap<&'a str, &'a TraitDecl>,
    vtables: HashMap<String, String>,
    thunks: HashMap<String, String>,
    /// Resource records with a `drop` block and the C function compiled from it.
    droppers: Vec<(&'a RecordDecl, String)>,
    /// A TLS built-in was compiled: the unit starts with `TLS_MARK` and links the TLS library.
    uses_tls: bool,
    /// Structured concurrency was compiled: a wasm unit starts with `WASM_TASKS_MARK`.
    wasm_tasks: bool,
}

mod cache;
mod cffi;
mod cleanup;
pub use cffi::once_only;
mod dynobj;
mod native;
pub mod names;
mod split;
pub use native::{build_dev, dev_compiler, BuildDir};
pub use cleanup::Temp;
#[cfg(test)]
#[path = "../../mizan-cli/tests/support/tmp.rs"]
mod testdir;
mod wasm_ss;
pub use wasm_ss::add_stack_switching;

fn ident(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect()
}

/// A C string literal holding exactly the bytes of `s`.
fn cstr(s: &str) -> String {
    cbytes(s.as_bytes())
}

fn cbytes(bytes: &[u8]) -> String {
    let mut o = String::from("\"");
    for &b in bytes {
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

fn int_lit(n: i64) -> String {
    if n == i64::MIN {
        "INT64_MIN".into()
    } else {
        format!("{n}LL")
    }
}

/// The runtime tag of an integer type (`T_INT` for `Int`, `T_I8` .. `T_U64` for sized ones).
pub fn int_tag(k: Option<IntKind>) -> &'static str {
    match k {
        None => "T_INT",
        Some(IntKind::I8) => "T_I8",
        Some(IntKind::I16) => "T_I16",
        Some(IntKind::I32) => "T_I32",
        Some(IntKind::I64) => "T_I64",
        Some(IntKind::U8) => "T_U8",
        Some(IntKind::U16) => "T_U16",
        Some(IntKind::U32) => "T_U32",
        Some(IntKind::U64) => "T_U64",
    }
}

/// The runtime's code for a conversion mode (`mz_int_conv`).
pub fn conv_code(m: ConvMode) -> i32 {
    match m {
        ConvMode::From => 0,
        ConvMode::Narrow => 1,
        ConvMode::Try => 2,
        ConvMode::Wrapping => 3,
        ConvMode::Saturating => 4,
    }
}

/// The 64 stored bits of integer `v` of type `k`, as a C expression.
fn int_bits(k: Option<IntKind>, v: i128) -> String {
    match k {
        None => int_lit(v as i64),
        Some(k) => format!("mz_sized({}, {})", int_tag(Some(k)), int_lit(v as i64)),
    }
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

/// The C type a scalar crosses a call as.
fn c_scalar(t: &Ty) -> &'static str {
    if *t == Ty::Float {
        "double"
    } else {
        "int64_t"
    }
}

/// The payload of `v`, an expression of type `V` that holds a scalar of type `t`.
fn payload(t: &Ty, v: &str) -> String {
    if *t == Ty::Float {
        format!("{v}.u.f")
    } else {
        format!("{v}.u.i")
    }
}

/// A `V` of scalar type `t` made from its payload: the C compiler sees a constant tag.
fn boxed(t: &Ty, x: &str) -> String {
    match t {
        Ty::Int => format!("mz_int({x})"),
        Ty::Float => format!("mz_float({x})"),
        Ty::Bool => format!("mz_sized(T_BOOL, {x})"),
        Ty::Sized(k) => format!("mz_sized({}, {x})", int_tag(Some(*k))),
        _ => format!("mz_dur({x})"),
    }
}

/// The scalars held unboxed: their payload is all that is read of them.
fn unboxed(t: &Ty) -> bool {
    matches!(t, Ty::Int | Ty::Sized(_) | Ty::Float | Ty::Bool | Ty::Duration)
}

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
            consts: Default::default(),
            debug: false,
            symbols: HashSet::new(),
            foreign_names: mods.iter().flat_map(|m| &m.items).filter_map(|it| match &it.kind {
                ItemKind::Fn(f) if f.foreign.is_none() && f.cabi.is_some() => Some(f.c_symbol().to_string()),
                _ => None,
            }).collect(),
            paths: HashMap::new(),
            kstrs: HashMap::new(),
            kstrs_v: Vec::new(),
            kbytes: HashMap::new(),
            kbytes_v: Vec::new(),
            actors: HashMap::new(),
            actor_ids: HashMap::new(),
            descs: HashMap::new(),
            descs_c: String::new(),
            globals: String::new(),
            protos: String::new(),
            ffi_defs: HashSet::new(),
            bodies: String::new(),
            init: String::new(),
            insts: HashMap::new(),
            sigs: HashMap::new(),
            queue: Vec::new(),
            fvs: HashMap::new(),
            refines: HashMap::new(),
            fx: Fx::default(),
            diags: Vec::new(),
            wasm: false,
            traits: HashMap::new(),
            vtables: HashMap::new(),
            thunks: HashMap::new(),
            droppers: Vec::new(),
            uses_tls: false,
            wasm_tasks: false,
        };
        g.fid("value");
        g.fid("error");
        for v in ["None", "Some", "Err", "Ok"] {
            g.vid(v);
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
                        }
                        for f in &im.methods {
                            g.impl_of.insert(f as *const FnDecl as usize, im);
                        }
                    }
                    ItemKind::Actor(a) => {
                        g.actors.insert(&a.name, a);
                    }
                    ItemKind::Trait(t) => {
                        g.traits.insert(&t.name, t);
                    }
                    _ => {}
                }
            }
        }
        // Descriptors for every record and enum variant; record invariants become C functions.
        let mut recs: Vec<&'a RecordDecl> = g.records.values().copied().collect();
        recs.sort_by(|a, b| a.name.cmp(&b.name));
        for r in recs {
            let var = format!("D_{}_{}", g.next(), ident(&r.name));
            let inv = if r.invariants.is_empty() { None } else { Some(g.invariant_fn(r)) };
            let fields: Vec<String> = r.fields.iter().map(|f| f.name.clone()).collect();
            let drop = if r.resource && r.drop.is_some() {
                let c = names::symbol(&mut g.symbols, &format!("{}::drop", r.name), None);
                let _ = writeln!(g.protos, "static void {c}(V self, const char *site);");
                g.droppers.push((r, c.clone()));
                Some(c)
            } else {
                None
            };
            g.emit_desc(&var, &r.name, None, 0, &fields, inv.as_deref(), drop.as_deref());
            g.descs.insert(format!("R:{}", r.name), var);
        }
        for e in enums {
            for v in &e.variants {
                let var = format!("D_{}_{}_{}", g.next(), ident(&e.name), ident(&v.name));
                let vid = g.vid(&v.name);
                let fields: Vec<String> = v.fields.iter().map(|f| f.name.clone()).collect();
                g.emit_desc(&var, &v.name, Some(&e.name), vid, &fields, None, None);
                g.descs.insert(format!("V:{}.{}", e.name, v.name), var);
            }
        }
        if let Some(d) = g.descs.get("R:IoError") {
            g.init += &format!("    mz_ioerror_desc = &{d};\n");
        }
        if let Some(d) = g.descs.get("R:Full") {
            g.init += &format!("    mz_full_desc = &{d};\n");
        }
        if let Some(d) = g.descs.get("V:AskError.Failed") {
            g.init += &format!("    mz_askfail_desc = &{d};\n");
        }
        if let Some(d) = g.descs.get("R:TaskPanic") {
            g.init += &format!("    mz_taskpanic_desc = &{d};\n");
        }
        for (i, (name, ename, fields)) in OS_DESCS.iter().enumerate() {
            let var = format!("D_os_{i}");
            let vid = ename.map_or(0, |_| g.vid(name));
            let fields: Vec<String> = fields.iter().map(|f| f.to_string()).collect();
            g.emit_desc(&var, name, *ename, vid, &fields, None, None);
            g.init += &format!("    mz_os_desc[{i}] = &{var};\n");
        }
        for (i, key) in NET_DESC_KEYS.iter().enumerate() {
            if let Some(d) = g.descs.get(*key) {
                g.init += &format!("    mz_net_desc[{i}] = &{d};\n");
            }
        }
        g
    }

    /// A number for a name that is local to the C function being written.
    fn next(&mut self) -> usize {
        self.fx.n += 1;
        self.fx.n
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
    fn emit_desc(&mut self, var: &str, name: &str, ename: Option<&str>, vid: usize, fields: &[String], inv: Option<&str>, drop: Option<&str>) {
        let ids: Vec<String> = fields.iter().map(|f| self.fid(f).to_string()).collect();
        let (f, n) = if fields.is_empty() {
            ("NULL".to_string(), "NULL".to_string())
        } else {
            let names: Vec<String> = fields.iter().map(|f| cstr(f)).collect();
            let _ = writeln!(self.descs_c, "static const int {var}_f[] = {{{}}};", ids.join(", "));
            let _ = writeln!(self.descs_c, "static const char *const {var}_n[] = {{{}}};", names.join(", "));
            (format!("{var}_f"), format!("{var}_n"))
        };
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
            self.singles.len() + MZ_BUILTIN_DESCS.len()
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
        if ename.is_some() && fields.is_empty() {
            // The one (immortal) value of a variant without fields.
            let _ = writeln!(self.descs_c, "static MzAgg {var}_v = {{{{-1}}, &{var}}};");
        }
    }

    fn site(&mut self, span: Span) -> String {
        // A built-in written in Mizan reports its caller's line.
        if self.fx.core {
            return "site".into();
        }
        // The text itself, not a numbered constant: the code of a function then does not change
        // with what the functions before it hold, and its compiled object stays cached.
        cstr(&mizan_syntax::diag::render_location(self.sm, span))
    }

    fn kstr(&mut self, s: &str) -> String {
        let i = match self.kstrs.get(s) {
            Some(i) => *i,
            None => {
                self.kstrs_v.push(s.to_string());
                self.kstrs.insert(s.to_string(), self.kstrs_v.len() - 1);
                self.kstrs_v.len() - 1
            }
        };
        format!("mz_k[{i}]")
    }

    fn wasm_unsup(&mut self, code: &'static str, span: Span, what: &str) -> CV {
        self.diags.push(
            Diagnostic::new(code, span, format!("the wasm32-wasi target does not support {what} yet"))
                .with_note("build a native executable with `mizan build` or run it with `mizan run`; docs/wasm.md lists what the wasm target supports"),
        );
        imm("MZ_UNIT")
    }

    fn unsup(&mut self, code: &'static str, span: Span, what: &str) -> CV {
        self.diags.push(
            Diagnostic::new(code, span, format!("the native backend does not support {what} yet"))
                .with_note("run this program with `mizan run`; docs/native.md lists what `mizan build` supports"),
        );
        imm("MZ_UNIT")
    }

    // ===== function contexts =====
    fn emit(&mut self, s: &str) {
        match self.fx.at.filter(|_| self.debug && !self.fx.core) {
            Some(at) => {
                let line = self.line_directive(at);
                for l in s.lines() {
                    self.fx.body.push_str(&line);
                    self.fx.body.push_str(l);
                    self.fx.body.push('\n');
                }
            }
            None => {
                self.fx.body.push_str(s);
                self.fx.body.push('\n');
            }
        }
    }

    /// The `#line` directive for code that comes from `at`.
    fn line_directive(&mut self, at: Span) -> String {
        let sm = self.sm;
        let path = self.paths.entry(at.file).or_insert_with(|| {
            let name = &sm.file(at.file).name;
            // A module of the standard library is not a file.
            let full = std::path::Path::new(name).is_file().then(|| std::path::absolute(name).ok()).flatten();
            full.map_or_else(|| name.clone(), |p| p.to_string_lossy().into_owned())
        });
        format!("#line {} {}\n", at.line, cstr(path))
    }

    /// The finished function `text`, which starts at `span`: the lines that no expression claimed
    /// belong to its first line, and what follows the function belongs to no source.
    fn located(&mut self, text: String, span: Span) -> String {
        if !self.debug || self.fx.core || span.line == 0 {
            return text;
        }
        let line = self.line_directive(span);
        let mut out = String::with_capacity(text.len() * 2);
        let mut claimed = false;
        for (i, l) in text.lines().enumerate() {
            let directive = l.starts_with("#line ");
            // The first directive goes inside the body: before the signature it would be
            // taken apart from the function when the unit is split.
            if i > 0 && !directive && !claimed {
                out.push_str(&line);
            }
            claimed = directive;
            out.push_str(l);
            out.push('\n');
        }
        out.push_str("#line 1 \"<mizan>\"\n");
        out
    }

    /// Count the call and note the frame for backtraces.
    fn enter(&mut self) {
        let name = cstr(&self.fx.display);
        self.fx.decls.push_str("    MzFrame mz_frame;\n");
        self.emit(&format!("    mz_enter(&mz_frame, {name}, site);"));
    }

    /// The C name of a new variable for the Mizan variable `name`.
    fn var(&mut self, name: &str) -> String {
        names::variable(&mut self.fx.used, name, &self.foreign_names)
    }

    fn tmp(&mut self) -> String {
        let t = format!("mz_t{}", self.next());
        let _ = writeln!(self.fx.decls, "    V {t} = MZ_UNIT;");
        t
    }

    fn ptmp(&mut self) -> String {
        let t = format!("mz_p{}", self.next());
        let _ = writeln!(self.fx.decls, "    V *{t} = NULL;");
        t
    }

    fn label(&mut self) -> String {
        format!("L{}", self.next())
    }

    fn new_local(&mut self, name: &str) -> String {
        let c = self.var(name);
        let _ = writeln!(self.fx.decls, "    V {c} = MZ_UNIT;");
        self.fx.env.push((name.to_string(), c.clone()));
        self.fx.owned.push(c.clone());
        self.fx.scope.push(c.clone());
        c
    }

    /// A variable that holds a scalar of type `t`: nothing to release when its scope ends.
    fn new_scalar(&mut self, name: &str, t: Ty) -> String {
        let c = self.var(name);
        let _ = writeln!(self.fx.decls, "    V {c} = {};", boxed(&t, "0"));
        self.fx.env.push((name.to_string(), c.clone()));
        self.fx.scalars.insert(c.clone(), t);
        c
    }

    fn lookup(&self, n: &str) -> Option<String> {
        self.fx.env.iter().rev().find(|(k, _)| k == n).map(|(_, c)| c.clone())
    }

    fn ty_now(&self, t: &Ty) -> Ty {
        t.subst(&self.fx.tyenv)
    }

    fn scalar(&self, e: &Expr) -> bool {
        self.info.ann.types.get(&e.id).map(|t| is_scalar(&self.resolve(self.ty_now(t)))).unwrap_or(false)
    }

    /// `t` with refinement and `distinct` types replaced by the type that represents them. (What is
    /// inside a refinement of a generic type may name that alias's own parameters.)
    fn resolve(&self, mut t: Ty) -> Ty {
        for _ in 0..32 {
            match &t {
                Ty::Named(n, _) => match self.info.refined.get(n) {
                    Some(b) => t = b.clone(),
                    None => break,
                },
                _ => break,
            }
        }
        t
    }

    /// The type of the value `expr` gives for `e`, as represented at run time.
    fn ety(&self, e: &Expr) -> Option<Ty> {
        if self.info.ann.dyn_coerce.contains_key(&e.id) {
            return None;
        }
        self.info.ann.types.get(&e.id).map(|t| self.resolve(self.ty_now(t)))
    }

    /// Like `ety`, for scalars held unboxed.
    fn sty(&self, e: &Expr) -> Option<Ty> {
        self.ety(e).filter(unboxed)
    }

    /// The scalar type a binding pattern binds, if it does.
    fn pat_sty(&self, p: &Pattern) -> Option<Ty> {
        self.info.ann.types.get(&p.id).map(|t| self.resolve(self.ty_now(t))).filter(unboxed)
    }

    /// The condition `v` (the value of `e`) as a C truth value.
    fn truth(&self, e: &Expr, v: &str) -> String {
        if self.ety(e) == Some(Ty::Bool) {
            format!("({v}.u.i != 0)")
        } else {
            format!("mz_truth({v})")
        }
    }

    /// `access` (an expression of type `V`), with a constant tag when its type `t` is a scalar.
    fn retag(t: Option<&Ty>, access: String) -> String {
        match t {
            Some(t) if unboxed(t) => boxed(t, &payload(t, &access)),
            _ => access,
        }
    }

    /// The position of field `name` when values of type `t` are records that have it.
    fn field_pos(&self, t: Option<&Ty>, name: &str) -> Option<usize> {
        let Some(Ty::Named(n, _)) = t else { return None };
        self.records.get(n.as_str())?.fields.iter().position(|f| f.name == name)
    }

    /// May a value of type `t` be a record with invariants (so that `mz_recheck` has work)?
    fn has_inv(&self, t: Option<&Ty>) -> bool {
        match t {
            Some(Ty::Named(n, _)) => self.records.get(n.as_str()).is_none_or(|r| !r.invariants.is_empty()),
            Some(Ty::Param(_)) | None => true,
            Some(_) => false,
        }
    }

    /// An operator applied to `a` and `b` (expressions of type `V`), both of type `t` when known.
    fn arith(op: BinOp, t: Option<&Ty>, a: &str, b: &str, site: &str) -> String {
        let o = Self::opcode(op);
        match t {
            Some(Ty::Int) => format!("mz_int(mz_iop({o}, {a}.u.i, {b}.u.i, {site}))"),
            Some(Ty::Float) => format!("mz_float(mz_fop({o}, {a}.u.f, {b}.u.f))"),
            Some(Ty::Sized(k)) => format!("mz_sz_{}({o}, {a}, {b}, {site})", int_tag(Some(*k))),
            _ => format!("mz_arith({o}, {a}, {b}, {site})"),
        }
    }

    /// A comparison of `a` and `b`, both of type `t` when known, as a C truth value.
    fn compare(op: BinOp, t: Option<&Ty>, a: &str, b: &str) -> String {
        let (n, c) = match op {
            BinOp::Eq => (0, "=="),
            BinOp::Ne => (0, "!="),
            BinOp::Lt => (0, "<"),
            BinOp::Le => (1, "<="),
            BinOp::Gt => (2, ">"),
            _ => (3, ">="),
        };
        let eq = matches!(op, BinOp::Eq | BinOp::Ne);
        match t {
            Some(Ty::Sized(IntKind::U64)) => format!("(uint64_t){a}.u.i {c} (uint64_t){b}.u.i"),
            Some(Ty::Int | Ty::Sized(_) | Ty::Bool | Ty::Duration) => format!("{a}.u.i {c} {b}.u.i"),
            Some(Ty::Float) if eq => format!("{a}.u.f {c} {b}.u.f"),
            Some(Ty::Float) => format!("mz_fcmp({n}, {a}.u.f, {b}.u.f)"),
            Some(Ty::Str) if eq => format!("{}mz_streq({a}, {b})", if op == BinOp::Ne { "!" } else { "" }),
            _ if eq => format!("{}mz_eq({a}, {b})", if op == BinOp::Ne { "!" } else { "" }),
            _ => format!("mz_cmpop({n}, {a}, {b})"),
        }
    }

    fn res(&self, id: NodeId) -> Option<&'a Res> {
        self.info.ann.res.get(&id)
    }

    fn take(&mut self, v: &CV) -> String {
        match v.k {
            K::Bor => format!("mz_dup({})", v.c),
            _ => v.c.clone(),
        }
    }

    fn rel(&mut self, v: &CV) {
        if v.k == K::Own {
            let s = format!("mz_drop({});", v.c);
            self.emit(&s);
        }
    }

    fn own(&mut self, v: CV) -> CV {
        if v.k != K::Bor {
            return v;
        }
        let t = self.tmp();
        self.emit(&format!("{t} = mz_dup({});", v.c));
        CV { c: t, k: K::Own }
    }

    /// Like `own`, and also copies a scalar out of its variable, so later code cannot change it.
    fn pin(&mut self, v: CV) -> CV {
        match v.k {
            K::Bor => self.own(v),
            K::Imm if ["(", "a[", "f[", "AGG("].iter().any(|p| v.c.starts_with(p)) || self.fx.env.iter().any(|(_, c)| *c == v.c) => {
                let t = self.tmp();
                self.emit(&format!("{t} = {};", v.c));
                imm(t)
            }
            _ => v,
        }
    }

    fn result(&mut self, e: &Expr, t: String) -> CV {
        CV { c: t, k: if self.scalar(e) { K::Imm } else { K::Own } }
    }

    /// A child of `parent` read through `access` (a C expression over `parent`'s variable).
    fn borrow_from(&mut self, e: &Expr, parent: CV, access: String) -> CV {
        let sc = self.scalar(e);
        self.child_of(sc, parent, access)
    }

    /// `borrow_from` for a child that is a scalar or not.
    fn child_of(&mut self, sc: bool, parent: CV, access: String) -> CV {
        let t = self.tmp();
        if parent.k == K::Own {
            self.emit(&format!("{t} = mz_dup({access}); mz_drop({});", parent.c));
            CV { c: t, k: if sc { K::Imm } else { K::Own } }
        } else {
            self.emit(&format!("{t} = {access};"));
            CV { c: t, k: if sc { K::Imm } else { K::Bor } }
        }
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
    fn hold(&mut self, v: &CV) {
        let os = if v.k == K::Own { vec![v.c.clone()] } else { Vec::new() };
        self.fx.rs.push((RK::Temp, os));
    }

    /// Evaluate in order; a borrowed value is copied when a later sibling may assign.
    fn eval_list(&mut self, xs: &[&'a Expr]) -> Vec<CV> {
        let mut out = Vec::with_capacity(xs.len());
        let mark = self.fx.rs.len();
        for (i, x) in xs.iter().enumerate() {
            let v = self.expr(x);
            let later = xs[i + 1..].iter().any(|y| self.has_mut(y));
            let v = if later { self.pin(v) } else { v };
            self.hold(&v);
            out.push(v);
        }
        self.fx.rs.truncate(mark);
        out
    }

    fn contract(&mut self, msg: &str, e: &Expr, site: &str, extra: Option<&str>) {
        let mut names = Vec::new();
        free_idents(e, &mut names);
        let found: Vec<(String, String)> = names.into_iter().filter_map(|n| self.lookup(&n).map(|c| (n, c))).collect();
        let m = cstr(&format!("{msg} `{}`", self.sm.snippet(e.span)));
        let extra = extra.map(|s| s.to_string()).unwrap_or_else(|| "NULL".into());
        if found.is_empty() {
            self.emit(&format!("mz_contract({site}, {m}, 0, NULL, NULL, {extra});"));
        } else {
            let nm: Vec<String> = found.iter().map(|(n, _)| cstr(n)).collect();
            let vs: Vec<String> = found.iter().map(|(_, c)| c.clone()).collect();
            self.emit(&format!(
                "{{ static const char *const mz_nm[] = {{{}}}; V mz_vs[] = {{{}}}; mz_contract({site}, {m}, {}, mz_nm, mz_vs, {extra}); }}",
                nm.join(", "),
                vs.join(", "),
                found.len()
            ));
        }
    }

    fn drops(&self) -> String {
        let mut s = String::new();
        for l in &self.fx.owned {
            let _ = writeln!(s, "    mz_drop({l});");
        }
        s
    }

    // ===== resources =====
    fn own_res(&self) -> &'a mizan_check::Ownership {
        &self.info.ann.own
    }

    /// Register `c` as the owner of a resource in the innermost scope, and at run time on the
    /// owner stack that a panic unwinds (`mz_unwind`).
    fn add_owner(&mut self, c: &str) {
        if let Some((_, os)) = self.fx.rs.last_mut() {
            os.push(c.to_string());
            self.emit(&format!("mz_own(&{c}, site);"));
        }
    }

    fn rs_push(&mut self, k: RK) {
        self.fx.rs.push((k, Vec::new()));
    }

    fn drop_code(os: &[String]) -> String {
        let mut s = String::new();
        for o in os.iter().rev() {
            let _ = write!(s, "mz_disown(1); mz_rdrop({o}, site); mz_drop({o}); {o} = MZ_UNIT; ");
        }
        s
    }

    /// End the innermost scope, dropping what it still owns.
    fn rs_pop(&mut self) {
        if let Some((_, os)) = self.fx.rs.pop() {
            if !os.is_empty() {
                let c = Self::drop_code(&os);
                self.emit(&c);
            }
        }
    }

    /// The drops for a jump out to the innermost scope of kind `to` (included for a boundary,
    /// excluded for a loop).
    fn exit_drops(&self, to: RK) -> String {
        let mut s = String::new();
        for (k, os) in self.fx.rs.iter().rev() {
            if *k == to && to == RK::Loop {
                break;
            }
            if *k == RK::Temp {
                os.iter().for_each(|t| s += &format!("mz_drop({t}); "));
            } else {
                s += &Self::drop_code(os);
            }
            if *k == to {
                break;
            }
        }
        s
    }

    /// The C function for a resource record's `drop` block: `self` and the fields are borrowed.
    fn compile_dropper(&mut self, r: &'a RecordDecl, cname: &str) {
        let Some(body) = &r.drop else { return };
        let saved = std::mem::take(&mut self.fx);
        self.fx.symbol = cname.to_string();
        self.fx.display = format!("drop of {}", names::display(&r.name, None));
        self.fx.at = Some(body.span).filter(|s| s.line > 0);
        self.fx.env.push(("self".into(), "self".into()));
        for (i, f) in r.fields.iter().enumerate() {
            self.fx.env.push((f.name.clone(), format!("AGG(self)->f[{i}]")));
        }
        self.rs_push(RK::Boundary);
        self.enter();
        let v = self.expr(body);
        self.rel(&v);
        self.fx.rs.pop();
        self.emit("mz_done: ;\nmz_leave();");
        let drops = self.drops();
        let text = format!("static void {cname}(V self, const char *site) {{\n    V ret = MZ_UNIT; (void)ret;\n{}{}{drops}}}\n", self.fx.decls, self.fx.body);
        let text = self.located(text, body.span);
        self.bodies.push_str(&text);
        self.fx = saved;
    }

    /// Register every `order_key` (`impl Ord for T`) with the runtime, which orders values by it.
    fn order_keys(&mut self) {
        let mut ks: Vec<(String, &'a FnDecl)> = self.impls.iter().filter(|((t, _), _)| t == "Ord").filter_map(|((_, k), m)| m.get("order_key").map(|f| (k.clone(), *f))).collect();
        ks.sort_by(|a, b| a.0.cmp(&b.0));
        for (ty, f) in ks {
            let c = self.inst(f, vec![("Self".into(), Ty::named(&ty))]);
            self.fn_value(f, &c);
            let _ = writeln!(self.init, "    mz_order_key({}, tr_{c});", cstr(&ty));
        }
    }

    fn compile_droppers(&mut self) {
        self.order_keys();
        for (r, c) in std::mem::take(&mut self.droppers) {
            self.compile_dropper(r, &c);
        }
        while let Some((d, tyenv, cname)) = self.queue.pop() {
            self.compile_fn(d, tyenv, &cname);
        }
    }

    // ===== whole program =====
    fn run(&mut self, main: &'a FnDecl) {
        self.compile_droppers();
        let c = self.inst(main, Vec::new());
        let site = self.site(main.name_span);
        let arg: Vec<String> = if main.params.is_empty() { Vec::new() } else { vec!["mz_cap(CAP_SYSTEM)".into()] };
        while let Some((d, tyenv, cname)) = self.queue.pop() {
            self.compile_fn(d, tyenv, &cname);
        }
        let _ = write!(self.bodies, "static void mz_init(void) {{\n{}", self.init);
        for (i, s) in self.kstrs_v.clone().iter().enumerate() {
            let _ = writeln!(self.bodies, "    mz_k[{i}] = mz_str_imm({}, {});", cstr(s), s.len());
        }
        for (i, b) in self.kbytes_v.iter().enumerate() {
            let _ = writeln!(self.bodies, "    mz_kb[{i}] = mz_bytes_imm({}, {});", cbytes(b), b.len());
        }
        let _ = writeln!(self.bodies, "}}\nstatic void mz_program(void) {{\n    mz_init();\n    mz_main_result({});\n}}", self.call_expr(&c, &arg, &site));
    }

    fn finish(self) -> String {
        let mut o = String::with_capacity(RUNTIME.len() + self.bodies.len() + 4096);
        if self.uses_tls {
            o.push_str(TLS_MARK);
        }
        if self.wasm_tasks && self.wasm {
            o.push_str(WASM_TASKS_MARK);
        }
        o.push_str(RUNTIME);
        let names: Vec<String> = self.fnames.iter().map(|f| cstr(f)).collect();
        let _ = writeln!(o, "const char *const mz_fnames[] = {{{}}};", names.join(", "));
        o.push_str(&self.protos);
        o.push_str(&self.descs_c);
        o.push_str(&dtab(&self.singles));
        let _ = writeln!(o, "static V mz_k[{}];", self.kstrs_v.len().max(1));
        let _ = writeln!(o, "static V mz_kb[{}];", self.kbytes_v.len().max(1));
        o.push_str(&self.globals);
        o.push_str(&self.bodies);
        o
    }

    /// The C signature; `names` are those of the parameters in a definition.
    fn sig(d: &FnDecl, c: &str, s: &Sig, names: Option<&[String]>) -> String {
        let name = |i: usize, x: &str| names.map_or_else(|| format!("{x}{i}"), |n| if x == "x_" { format!("x_{}", n[i]) } else { n[i].clone() });
        let mut ps: Vec<String> = (d.params.iter().enumerate())
            .map(|(i, p)| match s.params.get(i) {
                Some(Some(t)) => format!("{} {}", c_scalar(t), name(i, if names.is_some() { "x_" } else { "x" })),
                _ if p.inout => format!("V *{}", name(i, "a")),
                _ => format!("V {}", name(i, "a")),
            })
            .collect();
        ps.push("const char *site".into());
        format!("static {} {c}({})", s.ret.as_ref().map_or("V", c_scalar), ps.join(", "))
    }

    /// The scalar type written as `t` in a signature.
    fn sig_ty(&self, t: Option<&TypeExpr>, tyenv: &[(String, Ty)]) -> Option<Ty> {
        let TypeKind::Named(n, a) = &t?.kind else { return None };
        if !a.is_empty() {
            return None;
        }
        let t = match tyenv.iter().rev().find(|(k, _)| k == n) {
            Some((_, t)) => t.clone(),
            None => match n.as_str() {
                "Int" => Ty::Int,
                "Float64" => Ty::Float,
                "Bool" => Ty::Bool,
                _ => IntKind::from_name(n).map_or_else(|| Ty::Named(n.clone(), Vec::new()), Ty::Sized),
            },
        };
        Some(self.resolve(t)).filter(unboxed)
    }

    fn sig_of(&self, d: &FnDecl, tyenv: &[(String, Ty)]) -> Sig {
        let param = |p: &Param| {
            if p.inout {
                None
            } else if p.ty.is_none() && p.name == "self" {
                tyenv.iter().find(|(k, _)| k == "Self").map(|(_, t)| self.resolve(t.clone())).filter(unboxed)
            } else {
                self.sig_ty(p.ty.as_ref(), tyenv)
            }
        };
        Sig { params: d.params.iter().map(param).collect(), ret: self.sig_ty(d.ret.as_ref(), tyenv) }
    }

    /// A call of the compiled instance `c` with arguments of type `V` (and `V *` for `inout`
    /// ones), as an expression of type `V`.
    fn call_expr(&self, c: &str, args: &[String], site: &str) -> String {
        let sig = self.sigs.get(c).cloned().unwrap_or_default();
        let mut xs: Vec<String> = (args.iter().enumerate())
            .map(|(i, a)| match sig.params.get(i) {
                Some(Some(t)) => payload(t, a),
                _ => a.clone(),
            })
            .collect();
        xs.push(site.to_string());
        let call = format!("{c}({})", xs.join(", "));
        match &sig.ret {
            Some(t) => boxed(t, &call),
            None => call,
        }
    }

    fn inst(&mut self, d: &'a FnDecl, tyenv: Vec<(String, Ty)>) -> String {
        let key = format!("{:p}{:?}", d, tyenv);
        if let Some(c) = self.insts.get(&key) {
            return c.clone();
        }
        let self_type = names::self_type(&tyenv);
        let c = names::symbol(&mut self.symbols, &d.name, self_type.as_deref());
        let sig = self.sig_of(d, &tyenv);
        let _ = writeln!(self.protos, "{};", Self::sig(d, &c, &sig, None));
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

    fn compile_fn(&mut self, d: &'a FnDecl, tyenv: Vec<(String, Ty)>, cname: &str) {
        let core = d.name.starts_with(mizan_check::CORE_PREFIX);
        let display = names::display(&d.name, names::self_type(&tyenv).as_deref());
        let saved = std::mem::replace(&mut self.fx, Fx { tyenv, core, display, ..Fx::default() });
        self.rs_push(RK::Boundary);
        let mut sinks = Vec::new();
        let sig = self.sigs.get(cname).cloned().unwrap_or_default();
        self.fx.symbol = cname.to_string();
        self.fx.at = Some(d.name_span).filter(|s| s.line > 0);
        let params: Vec<String> = d.params.iter().map(|p| self.var(&p.name)).collect();
        for (i, p) in d.params.iter().enumerate() {
            let a = &params[i];
            if p.inout {
                self.fx.env.push((p.name.clone(), format!("(*{a})")));
            } else if let Some(Some(t)) = sig.params.get(i) {
                let _ = writeln!(self.fx.decls, "    V {a} = {};", boxed(t, &format!("x_{a}")));
                self.fx.env.push((p.name.clone(), a.clone()));
                self.fx.scalars.insert(a.clone(), t.clone());
            } else {
                self.fx.env.push((p.name.clone(), a.clone()));
                if borrows_param(d, p) {
                    self.fx.borrowed.push(a.clone());
                } else {
                    self.fx.owned.push(a.clone());
                }
                if p.sink && self.own_res().owner_params.contains(&p.span) {
                    sinks.push(a.clone());
                }
            }
        }
        if !core {
            self.enter();
        }
        for a in sinks {
            self.add_owner(&a);
        }
        for req in &d.requires {
            let c = self.expr(req);
            let ok = self.truth(req, &c.c);
            self.emit(&format!("if (!{ok}) {{"));
            let note = cstr(&format!("the caller of `{}` must ensure it (declared at {})", plain(&d.name), self.sm.location(req.span)));
            self.contract("precondition failed:", req, "site", Some(&note));
            self.emit("}");
            self.rel(&c);
        }
        let old = self.info.old_plan(d, &|n| self.records.contains_key(n));
        for (i, p) in d.params.iter().enumerate().filter(|(_, p)| old.copies.contains(p.name.as_str())) {
            let l = self.new_local(&format!("old${}", p.name));
            self.emit(&format!("{l} = mz_dup((*{}));", params[i]));
        }
        for call in old.values {
            if let ExprKind::Call { args, .. } = &call.kind {
                let v = self.expr(&args[0].value);
                let t = self.take(&v);
                let l = self.new_local(&format!("old@{:?}", call.id));
                self.emit(&format!("{l} = {t};"));
            }
        }
        let t = if d.foreign.is_some() {
            self.foreign_body(d, &params)
        } else {
            let body = d.body.as_ref().expect("function body");
            let v = self.expr(body);
            self.take(&v)
        };
        self.emit(&format!("ret = {t};"));
        self.rs_pop();
        self.emit("mz_done: ;");
        if !d.ensures.is_empty() {
            self.fx.env.push(("result".into(), "ret".into()));
            for en in &d.ensures {
                let c = self.expr(en);
                let site = self.site(en.span);
                let ok = self.truth(en, &c.c);
                self.emit(&format!("if (!{ok}) {{"));
                let note = cstr(&format!("`{}` broke its own guarantee", plain(&d.name)));
                self.contract("postcondition failed:", en, &site, Some(&note));
                self.emit("}");
                self.rel(&c);
            }
        }
        if !core {
            self.emit("mz_leave();");
        }
        let drops = self.drops();
        let ret = sig.ret.as_ref().map_or("ret".into(), |t| payload(t, "ret"));
        let text = format!("{} {{\n    V ret = MZ_UNIT;\n{}{}{drops}    return {ret};\n}}\n", Self::sig(d, cname, &sig, Some(&params)), self.fx.decls, self.fx.body);
        let text = self.located(text, d.name_span);
        self.bodies.push_str(&text);
        self.fx = saved;
    }

    /// The body of a `foreign "C"` function: check and convert the arguments, call the C
    /// symbol (declared with its real prototype), and convert the result.
    fn foreign_body(&mut self, d: &'a FnDecl, params: &[String]) -> String {
        let t = self.tmp();
        if let (true, Some(sig)) = (self.wasm, d.cabi.as_deref()) {
            // One report for each struct or kept callback, not for each of its functions.
            if let Some(m) = &sig.memory {
                let what = match &**m {
                    MemOp::Struct { of, kind: MemKind::New } => Some(format!("struct `{}`", plain(&of.name))),
                    MemOp::Keep(c) => Some(format!("kept callback `{}`", plain(&c.name))),
                    _ => None,
                };
                if let Some(what) = what {
                    self.wasm_unsup("M1203", d.name_span, &format!("the {what} of a `foreign` block: a wasm32-wasi module shares no memory with C"));
                }
                return t;
            }
            let types = sig.params.iter().map(|p| Some(&p.ty)).chain(std::iter::once(sig.ret.as_ref()));
            if types.into_iter().any(|t| CType::of(t).is_some_and(CType::is_address)) || sig.params.iter().any(|p| p.source == CSource::Out) {
                self.wasm_unsup("M1203", d.name_span, &format!("the foreign function `{}`: on wasm32-wasi a foreign function is an import from another module, which cannot read this module's memory, so pointers, strings, bytes and `out` parameters cannot cross", d.name));
                return t;
            }
        }
        match foreign_call(d, &|i| params[i].clone(), &t, self.wasm) {
            Ok((proto, code)) => {
                let proto = cffi::once_only(&proto, &mut self.ffi_defs);
                let _ = writeln!(self.protos, "{proto}");
                self.emit(&code);
            }
            Err((span, what)) => {
                self.unsup("M1010", span, &what);
            }
        }
        t
    }

    /// Emit `mz_init`, a no-op program and a C-ABI wrapper for each `@export("C")` function.
    fn run_lib(&mut self, exports: &[&'a FnDecl]) -> String {
        self.compile_droppers();
        let mut header = String::from("/* Generated by `mizan build --lib`. */\n#pragma once\n#include <stdbool.h>\n#include <stdint.h>\n\n");
        let mut wrappers = String::new();
        for d in exports {
            if !d.is_pub || !d.generics.is_empty() {
                self.unsup("M1010", d.name_span, &format!("`@export(\"C\")` on `{}`, which is not a public non-generic function; that", d.name));
                continue;
            }
            let mut ps = Vec::new();
            let mut args = Vec::new();
            for (i, p) in d.params.iter().enumerate() {
                if p.inout {
                    self.unsup("M1010", p.span, &format!("`inout` parameters (`{}`) of exported functions", p.name));
                    continue;
                }
                let Some((ct, wrap, _)) = export_type(p.ty.as_ref()).filter(|t| t.0 != "void") else {
                    self.unsup("M1010", p.span, &format!("the type of exported parameter `{}` (only Int, Float64, Bool and the sized integers cross the C ABI); that", p.name));
                    continue;
                };
                ps.push(format!("{ct} p{i}"));
                args.push(format!("{wrap}(p{i})"));
            }
            let Some((rt, _, unwrap)) = export_type(d.ret.as_ref()) else {
                self.unsup("M1010", d.name_span, &format!("the result type of exported function `{}` (only Int, Float64, Bool, the sized integers and Unit cross the C ABI); that", d.name));
                continue;
            };
            let c = self.inst(d, Vec::new());
            let site = self.site(d.name_span);
            let call = self.call_expr(&c, &args, &site);
            let proto = format!("{rt} {}({})", d.c_symbol(), if ps.is_empty() { "void".to_string() } else { ps.join(", ") });
            let _ = writeln!(header, "{proto};");
            let ret = if rt == "void" { "mz_drop(r);".to_string() } else { format!("{rt} x = {unwrap}; mz_drop(r); return x;") };
            let _ = writeln!(wrappers, "{proto} {{\n    mz_lib_init();\n    V r = {call};\n    {ret}\n}}");
        }
        while let Some((d, tyenv, cname)) = self.queue.pop() {
            self.compile_fn(d, tyenv, &cname);
        }
        let _ = write!(self.bodies, "static void mz_init(void) {{\n{}", self.init);
        for (i, s) in self.kstrs_v.clone().iter().enumerate() {
            let _ = writeln!(self.bodies, "    mz_k[{i}] = mz_str_imm({}, {});", cstr(s), s.len());
        }
        for (i, b) in self.kbytes_v.iter().enumerate() {
            let _ = writeln!(self.bodies, "    mz_kb[{i}] = mz_bytes_imm({}, {});", cbytes(b), b.len());
        }
        let _ = writeln!(self.bodies, "}}\nstatic void mz_lib_init(void) {{\n    static int done = 0;\n    if (!done) {{ done = 1; mz_init(); }}\n}}\nstatic void mz_program(void) {{ mz_lib_init(); }}");
        self.bodies.push_str(&wrappers);
        header
    }

    fn invariant_fn(&mut self, r: &'a RecordDecl) -> String {
        let name = names::unique(&mut self.symbols, format!("{}__invariant", ident(&r.name)));
        let saved = std::mem::take(&mut self.fx);
        self.fx.used.insert("r".into());
        for (i, f) in r.fields.iter().enumerate() {
            self.fx.env.push((f.name.clone(), format!("AGG(r)->f[{i}]")));
        }
        for inv in &r.invariants {
            let c = self.expr(inv);
            self.emit(&format!("if (!mz_truth({})) {{", c.c));
            self.contract(&format!("invariant of `{}` violated:", plain(&r.name)), inv, "site", None);
            self.emit("}");
            self.rel(&c);
        }
        let drops = self.drops();
        let _ = writeln!(self.protos, "static void {name}(V r, const char *site);");
        let _ = write!(
            self.bodies,
            "static void {name}(V r, const char *site) {{\n    V ret = MZ_UNIT;\n{}{}\nmz_done: ;\n{drops}    (void)ret;\n}}\n",
            self.fx.decls, self.fx.body
        );
        self.fx = saved;
        name
    }

    /// `static int rfN(V v, V *msg)`: does `v` satisfy refinement `alias` (and its bases)?
    fn refine(&mut self, alias: &str, targs: &[Ty]) -> String {
        let key = format!("{alias}{targs:?}");
        if let Some(c) = self.refines.get(&key) {
            return c.clone();
        }
        let name = names::unique(&mut self.symbols, format!("{}__refine", ident(alias)));
        self.refines.insert(key, name.clone());
        let _ = writeln!(self.protos, "static int {name}(V v, V *msg);");
        let mut pre = String::new();
        if let Some(Ty::Named(base, _)) = self.info.refined.get(alias) {
            if self.info.refined.contains_key(base) {
                let b = self.refine(&base.clone(), &[]);
                let _ = writeln!(pre, "    if (!{b}(v, msg)) return 0;");
            }
        }
        let decl = self.aliases.get(alias).copied();
        let saved = std::mem::take(&mut self.fx);
        self.fx.used.extend(["v", "msg", "ok"].map(String::from));
        if let Some(AliasDecl { kind: AliasKind::Refined { lo, hi, pred, .. }, generics, .. }) = decl {
            let mut conds = Vec::new();
            if let Some(l) = lo {
                conds.push(format!("v.u.i < {}", int_lit(*l)));
            }
            if let Some(h) = hi {
                conds.push(format!("v.u.i > {}", int_lit(*h)));
            }
            if !conds.is_empty() {
                let r = format!("{}..{}", lo.map(|l| l.to_string()).unwrap_or_default(), hi.map(|h| format!("={h}")).unwrap_or_default());
                let _ = writeln!(pre, "    if (v.t == T_INT && ({})) {{ *msg = mz_refine_range(v, {}, {}); return 0; }}", conds.join(" || "), cstr(alias), cstr(&r));
            }
            if let Some(p) = pred {
                self.fx.tyenv = generics.iter().map(|g| g.name.clone()).zip(targs.iter().cloned()).collect();
                self.fx.env.push(("it".into(), "v".into()));
                let c = self.expr(p);
                let text = cstr(self.sm.snippet(p.span));
                self.emit(&format!("if (!mz_truth({})) {{ *msg = mz_refine_pred(v, {text}, {}); ok = 0; }}", c.c, cstr(alias)));
                self.rel(&c);
            }
        }
        let drops = self.drops();
        let _ = write!(
            self.bodies,
            "static int {name}(V v, V *msg) {{\n    V ret = MZ_UNIT;\n    int ok = 1;\n{}{pre}{}\nmz_done: ;\n{drops}    (void)ret; (void)msg;\n    return ok;\n}}\n",
            self.fx.decls, self.fx.body
        );
        self.fx = saved;
        name
    }

    /// A function value for a compiled function instance.
    fn fn_value(&mut self, d: &FnDecl, cname: &str) -> CV {
        if let Some(f) = self.fvs.get(cname) {
            return CV { c: f.clone(), k: K::Bor };
        }
        let tr = format!("tr_{cname}");
        let fv = format!("fv_{cname}");
        let mut b = format!("static V {tr}(MzFn *self, V *a, const char *site) {{\n    (void)self;\n");
        let mut args = Vec::new();
        for (j, p) in d.params.iter().enumerate() {
            if p.inout {
                args.push(format!("(V *)(intptr_t)a[{j}].u.i"));
            } else {
                args.push(format!("a[{j}]"));
            }
        }
        let _ = writeln!(b, "    V r = {};", self.call_expr(cname, &args, "site"));
        for (j, p) in d.params.iter().enumerate() {
            if borrows_param(d, p) {
                let _ = writeln!(b, "    mz_drop(a[{j}]);");
            }
        }
        b += "    return r;\n}\n";
        self.bodies += &b;
        let _ = writeln!(self.protos, "static V {tr}(MzFn *, V *, const char *);");
        let _ = writeln!(self.globals, "static V {fv};");
        let _ = writeln!(self.init, "    {fv} = mz_fn_imm({tr});");
        self.fvs.insert(cname.to_string(), fv.clone());
        CV { c: fv, k: K::Bor }
    }

    /// `T.check`, `T.parse`, `T.from` as function values.
    fn static_value(&mut self, res: &Res, span: Span) -> CV {
        let (key, body) = match res {
            Res::Check { alias, targs } => {
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                let rf = self.refine(alias, &targs);
                (format!("check:{rf}"), format!("    V m; if ({rf}(a[0], &m)) return mz_ok(a[0]);\n    mz_drop(a[0]);\n    return mz_err(m);\n"))
            }
            Res::Parse { alias } => {
                let ok = match alias {
                    Some(al) => {
                        let rf = self.refine(al, &[]);
                        format!("{{ V m; if ({rf}(mz_int(n), &m)) r = mz_ok(mz_int(n)); else r = mz_err(m); }}")
                    }
                    None => "r = mz_ok(mz_int(n));".into(),
                };
                (format!("parse:{alias:?}"), format!("    int64_t n; V r;\n    if (!mz_parse_i64(a[0], &n)) r = mz_parse_err(a[0]); else {ok}\n    mz_drop(a[0]);\n    return r;\n"))
            }
            Res::From => ("from".into(), "    return a[0];\n".into()),
            _ => return self.unsup("M1009", span, "this function value"),
        };
        if let Some(f) = self.fvs.get(&key) {
            return CV { c: f.clone(), k: K::Bor };
        }
        let st = names::unique(&mut self.symbols, format!("mz_st_{}", ident(&key)));
        let fv = format!("fv_{st}");
        let _ = write!(self.bodies, "static V {st}(MzFn *self, V *a, const char *site) {{\n    (void)self; (void)site;\n{body}}}\n");
        let _ = writeln!(self.protos, "static V {st}(MzFn *, V *, const char *);");
        let _ = writeln!(self.globals, "static V {fv};");
        let _ = writeln!(self.init, "    {fv} = mz_fn_imm({st});");
        self.fvs.insert(key, fv.clone());
        CV { c: fv, k: K::Bor }
    }

    fn desc(&mut self, enum_name: &str, variant: &str, span: Span) -> Option<String> {
        match (enum_name, variant) {
            ("Option", "Some") => Some("&MZ_D_SOME".into()),
            ("Option", "None") => Some("&MZ_D_NONE".into()),
            ("Result", "Ok") => Some("&MZ_D_OK".into()),
            ("Result", "Err") => Some("&MZ_D_ERR".into()),
            _ => match self.descs.get(&format!("V:{enum_name}.{variant}")) {
                Some(d) => Some(format!("&{d}")),
                None => {
                    self.unsup("M1009", span, &format!("the variant `{variant}`"));
                    None
                }
            },
        }
    }

    fn nullary(&mut self, enum_name: &str, variant: &str, span: Span) -> CV {
        if (enum_name, variant) == ("Option", "None") {
            return imm("mz_none()");
        }
        let Some(d) = self.desc(enum_name, variant, span) else { return imm("MZ_UNIT") };
        imm(format!("mz_obj(T_VAR, {d}_v)"))
    }

    // ===== expressions =====
    fn expr(&mut self, e: &'a Expr) -> CV {
        let outer = self.fx.at;
        self.fx.at = Some(e.span).filter(|s| s.line > 0).or(outer);
        let v = self.expr_here(e);
        self.fx.at = outer;
        v
    }

    fn expr_here(&mut self, e: &'a Expr) -> CV {
        let v = self.expr_kind(e);
        if let Some(Ty::Named(alias, targs)) = self.info.ann.narrow.get(&e.id) {
            let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
            let rf = self.refine(alias, &targs);
            let site = self.site(e.span);
            self.emit(&format!("{{ V mz_m; if (!{rf}({}, &mz_m)) mz_panic_refine({site}, mz_m); }}", v.c));
        }
        if let Some((tr, t)) = self.info.ann.dyn_coerce.get(&e.id) {
            return self.box_dyn(e, v, tr, t);
        }
        v
    }

    fn expr_kind(&mut self, e: &'a Expr) -> CV {
        match &e.kind {
            ExprKind::Int(n) => match self.info.ann.types.get(&e.id) {
                Some(Ty::Sized(k)) => imm(int_bits(Some(*k), *n)),
                _ => imm(format!("mz_int({})", int_lit(*n as i64))),
            },
            ExprKind::Float(f) => imm(format!("mz_fbits(0x{:016x}ULL)", f.to_bits())),
            ExprKind::Bool(b) => imm(format!("mz_bool({})", *b as i32)),
            ExprKind::Unit => imm("MZ_UNIT"),
            ExprKind::Str(segs) => {
                let xs: Vec<&'a Expr> = segs.iter().filter_map(|s| if let StrSeg::Expr(x) = s { Some(x) } else { None }).collect();
                if xs.is_empty() {
                    let s: String = segs.iter().map(|s| if let StrSeg::Lit(l) = s { l.as_str() } else { "" }).collect();
                    return CV { c: self.kstr(&s), k: K::Bor };
                }
                let vals = self.eval_list(&xs);
                let t = self.tmp();
                let mut code = String::from("{ MzSB mz_b; sb_init(&mz_b);");
                let mut vi = vals.iter();
                for s in segs {
                    match s {
                        StrSeg::Lit(l) => {
                            let _ = write!(code, " sb_put(&mz_b, {}, {});", cstr(l), l.len());
                        }
                        StrSeg::Expr(_) => {
                            let _ = write!(code, " sb_show(&mz_b, {}, 1);", vi.next().unwrap().c);
                        }
                    }
                }
                let _ = write!(code, " {t} = sb_done(&mz_b); }}");
                self.emit(&code);
                for v in &vals {
                    self.rel(v);
                }
                CV { c: t, k: K::Own }
            }
            ExprKind::Ident(n) => self.ident(e, n),
            ExprKind::List(items) | ExprKind::Tuple(items) => {
                let tag = if matches!(e.kind, ExprKind::List(_)) { "T_LIST" } else { "T_TUPLE" };
                let xs: Vec<&'a Expr> = items.iter().collect();
                let vals = self.eval_list(&xs);
                let t = self.tmp();
                if vals.is_empty() {
                    self.emit(&format!("{t} = mz_vec_from({tag}, NULL, 0);"));
                } else {
                    let taken: Vec<String> = vals.iter().map(|v| self.take(v)).collect();
                    self.emit(&format!("{{ V mz_xs[] = {{{}}}; {t} = mz_vec_from({tag}, mz_xs, {}); }}", taken.join(", "), vals.len()));
                }
                CV { c: t, k: K::Own }
            }
            ExprKind::Unary(op, x) => {
                let v = self.expr(x);
                let t = self.tmp();
                match op {
                    UnOp::Not => {
                        let b = self.truth(x, &v.c);
                        self.emit(&format!("{t} = mz_bool(!{b});"));
                    }
                    UnOp::Neg if self.sty(x) == Some(Ty::Float) => self.emit(&format!("{t} = mz_float(-{}.u.f);", v.c)),
                    UnOp::Neg => {
                        let site = self.site(e.span);
                        self.emit(&format!("{t} = mz_neg({}, {site});", v.c));
                    }
                }
                self.rel(&v);
                imm(t)
            }
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => {
                let t = self.tmp();
                let a = self.expr(l);
                let c = self.truth(l, &a.c);
                self.emit(&format!("{t} = mz_bool({c});"));
                self.rel(&a);
                self.emit(&format!("if ({}{t}.u.i) {{", if *op == BinOp::And { "" } else { "!" }));
                let b = self.expr(r);
                let c = self.truth(r, &b.c);
                self.emit(&format!("{t} = mz_bool({c});"));
                self.rel(&b);
                self.emit("}");
                imm(t)
            }
            ExprKind::Binary(op, l, r) => {
                let vals = self.eval_list(&[&**l, &**r]);
                let (a, b) = (&vals[0].c, &vals[1].c);
                let t = self.tmp();
                let site = self.site(e.span);
                let ty = self.ety(l).filter(|t| Some(t) == self.ety(r).as_ref());
                if *op == BinOp::Add && ty == Some(Ty::Str) && vals[0].k == K::Own {
                    self.emit(&format!("{t} = mz_append({a}, {b});"));
                    self.rel(&vals[1]);
                    return CV { c: t, k: K::Own };
                }
                let cmp = matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
                let code = if cmp {
                    format!("mz_bool({})", Self::compare(*op, ty.as_ref(), a, b))
                } else {
                    Self::arith(*op, ty.as_ref(), a, b, &site)
                };
                self.emit(&format!("{t} = {code};"));
                self.rel(&vals[0]);
                self.rel(&vals[1]);
                if cmp {
                    imm(t)
                } else {
                    self.result(e, t)
                }
            }
            ExprKind::Range { lo, hi, inclusive } => {
                let vals = self.eval_list(&[&**lo, &**hi]);
                let t = self.tmp();
                let site = self.site(e.span);
                self.emit(&format!("{t} = mz_range_new({}, {}, {}, {site});", vals[0].c, vals[1].c, *inclusive as i32));
                CV { c: t, k: K::Own }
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
                let (r, k) = (&vals[0].c, &vals[1].c);
                let access = if self.info.elided_bounds.contains(&e.id) {
                    // `--elide-proved-checks`: a list read whose bounds check was proved.
                    format!("VEC({r})->a[{k}.u.i]")
                } else {
                    Self::index_code(self.ety(recv).as_ref(), r, k, &site)
                };
                let access = Self::retag(self.sty(e).as_ref(), access);
                let v = self.borrow_from(e, vals[0].clone(), access);
                self.rel(&vals[1]);
                v
            }
            ExprKind::TypeArgs { callee, .. } => self.expr(callee),
            ExprKind::Try(inner) => {
                // `impl From[E1] for E2`: the checker resolved a conversion for the error.
                let conv = match self.info.ann.res.get(&e.id) {
                    Some(Res::Method { self_ty, trait_name, trait_args, name, targs }) => {
                        let st = self.ty_now(self_ty);
                        let trait_args: Vec<Ty> = trait_args.iter().map(|t| self.ty_now(t)).collect();
                        let Some(d) = self.find_impl(&st, trait_name, &trait_args, name) else {
                            return self.unsup("M1009", e.span, &format!("the conversion `{name}` for `{st}`"));
                        };
                        let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                        let tyenv = self.generic_env(d, &targs, Some(&st), &trait_args);
                        let lent = d.params.first().is_some_and(|p| borrows_param(d, p));
                        Some((self.inst(d, tyenv), lent))
                    }
                    _ => None,
                };
                let v = self.expr(inner);
                let v = self.own(v);
                let t = self.tmp();
                let site = self.site(e.span);
                let r = self.ret_to(&v.c);
                let fix = match conv {
                    // `from` borrows its argument or takes it over.
                    Some((c, lent)) => {
                        let after = if lent { "mz_drop(mz_ex); " } else { "" };
                        format!("{{ V mz_ex = mz_unwrap({0}); {0} = mz_err({1}); {after}}} ", v.c, self.call_expr(&c, &["mz_ex".into()], &site))
                    }
                    None => String::new(),
                };
                self.emit(&format!(
                    "if (mz_try_good({0}, {site})) {{ {t} = mz_unwrap({0}); }} else {{ {fix}{r} }}",
                    v.c
                ));
                self.result(e, t)
            }
            ExprKind::With { recv, updates } => {
                let v = self.expr(recv);
                let t = self.tmp();
                let site = self.site(e.span);
                let f = if v.k == K::Own { "mz_with_own" } else { "mz_with_copy" };
                self.emit(&format!("{t} = {f}({}, {site});", v.c));
                self.hold(&CV { c: t.clone(), k: K::Own });
                for u in updates {
                    match u {
                        Update::Field(f, _, x) => {
                            let x = self.expr(x);
                            let fid = self.fid(f);
                            let tx = self.take(&x);
                            self.emit(&format!("mz_with_field(&{t}, {fid}, {tx});"));
                        }
                        Update::Key(k, x) => {
                            let vals = self.eval_list(&[k, x]);
                            let (tk, tx) = (self.take(&vals[0]), self.take(&vals[1]));
                            self.emit(&format!("mz_with_key(&{t}, {tk}, {tx});"));
                        }
                    }
                }
                self.fx.rs.pop();
                self.emit(&format!("mz_recheck({t}, {site});"));
                CV { c: t, k: K::Own }
            }
            ExprKind::If { cond, then, els } => {
                let c = self.expr(cond);
                let t = self.tmp();
                let b = self.truth(cond, &c.c);
                self.emit(&format!("if ({b}) {{"));
                let v = self.expr(then);
                let tv = self.take(&v);
                self.emit(&format!("{t} = {tv};\n}} else {{"));
                match els {
                    Some(x) => {
                        let v = self.expr(x);
                        let tv = self.take(&v);
                        self.emit(&format!("{t} = {tv};"));
                    }
                    None => self.emit(&format!("{t} = MZ_UNIT;")),
                }
                self.emit("}");
                self.result(e, t)
            }
            ExprKind::Match { scrut, arms } => self.match_expr(e, scrut, arms),
            ExprKind::Block(stmts) => self.block(stmts),
            ExprKind::Lambda { params, body, .. } => self.lambda(e, params, body),
            ExprKind::While { cond, invariants, decreases, body } => {
                self.fx.loops.push(None);
                let (dp, dh) = (format!("mz_dp{}", self.next()), format!("mz_dh{}", self.next()));
                if decreases.is_some() {
                    let _ = writeln!(self.fx.decls, "    int64_t {dp} = 0; int {dh} = 0;");
                    // No measure yet, also when this loop starts again inside another one.
                    self.emit(&format!("{dh} = 0;"));
                }
                self.emit("for (;;) {");
                for inv in invariants {
                    let c = self.expr(inv);
                    let site = self.site(inv.span);
                    let ok = self.truth(inv, &c.c);
                    self.emit(&format!("if (!{ok}) {{"));
                    self.contract("loop invariant failed:", inv, &site, None);
                    self.emit("}");
                    self.rel(&c);
                }
                let c = self.expr(cond);
                let b = self.truth(cond, &c.c);
                self.emit(&format!("if (!{b}) break;"));
                self.rel(&c);
                if let Some(d) = decreases {
                    let m = self.expr(d);
                    let site = self.site(d.span);
                    self.emit(&format!("{{ int64_t mz_mv = mz_toi({}); char mz_nb[160];", m.c));
                    self.emit("if (mz_mv < 0) { snprintf(mz_nb, sizeof mz_nb, \"`decreases` must stay >= 0, but it is %lld\", (long long)mz_mv);");
                    self.contract("loop measure is negative:", d, &site, Some("mz_nb"));
                    self.emit(&format!(
                        "}}\nif ({dh} && mz_mv >= {dp}) {{ snprintf(mz_nb, sizeof mz_nb, \"it was %lld on the previous iteration and is %lld now\", (long long){dp}, (long long)mz_mv);"
                    ));
                    self.contract("loop measure did not decrease:", d, &site, Some("mz_nb"));
                    self.emit(&format!("}}\n{dp} = mz_mv; {dh} = 1; }}"));
                    self.rel(&m);
                }
                self.rs_push(RK::Loop);
                let v = self.expr(body);
                self.rel(&v);
                self.fx.rs.pop();
                self.emit("}");
                self.fx.loops.pop();
                imm("MZ_UNIT")
            }
            ExprKind::For { pat, iter, body } => {
                let pair = match &pat.kind {
                    PatKind::Tuple(ps) if ps.len() == 2 => Some(ps),
                    _ => None,
                };
                self.for_loop(iter, pair.is_some(), &mut |g, x, _| {
                    // The loop holds what it walks over, so its variables can borrow.
                    g.fx.lend = true;
                    match (pair, x) {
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
                imm("MZ_UNIT")
            }
            ExprKind::Loop(body) => {
                let t = self.tmp();
                self.fx.loops.push(Some(t.clone()));
                self.emit("for (;;) {");
                self.rs_push(RK::Loop);
                let v = self.expr(body);
                self.rel(&v);
                self.fx.rs.pop();
                self.emit("}");
                self.fx.loops.pop();
                self.result(e, t)
            }
            ExprKind::Break(v) => {
                let target = self.fx.loops.last().cloned().flatten();
                match (v, target) {
                    (Some(x), Some(t)) => {
                        let x = self.expr(x);
                        let tx = self.take(&x);
                        self.emit(&format!("{t} = {tx};"));
                    }
                    (Some(x), None) => {
                        let x = self.expr(x);
                        self.rel(&x);
                    }
                    (None, Some(t)) => self.emit(&format!("{t} = MZ_UNIT;")),
                    (None, None) => {}
                }
                let d = self.exit_drops(RK::Loop);
                self.emit(&format!("{d}break;"));
                imm("MZ_UNIT")
            }
            ExprKind::MacroCall(_) | ExprKind::Quote(_) => self.unsup("M1009", e.span, "an unexpanded macro use"),
            ExprKind::Continue => {
                let d = self.exit_drops(RK::Loop);
                self.emit(&format!("{d}continue;"));
                imm("MZ_UNIT")
            }
            ExprKind::Return(v) => {
                let tx = match v {
                    Some(x) => {
                        let x = self.expr(x);
                        self.take(&x)
                    }
                    None => "MZ_UNIT".into(),
                };
                let r = self.ret_to(&tx);
                self.emit(&r);
                imm("MZ_UNIT")
            }
            ExprKind::Quant { forall, var, iter, body } => {
                let t = self.tmp();
                let f = *forall as i32;
                self.emit(&format!("{t} = mz_bool({f});"));
                let name = var.0.clone();
                self.for_loop(iter, false, &mut |g, x, st| {
                    let (Elem::Val(x) | Elem::Entry(x, _)) = x;
                    if let Some(st) = st {
                        let l = g.new_scalar(&name, st.clone());
                        g.emit(&format!("{l} = {x};"));
                    } else {
                        let l = g.new_local(&name);
                        g.emit(&format!("mz_drop({l}); {l} = mz_dup({x});"));
                    }
                    let b = g.expr(body);
                    let c = g.truth(body, &b.c);
                    g.emit(&format!("if ({c} != {f}) {{ {t} = mz_bool({}); break; }}", 1 - f));
                    g.rel(&b);
                });
                imm(t)
            }
            ExprKind::Scope { deadline, param, body } => {
                self.wasm_tasks = true;
                self.scope_expr(e, deadline.as_deref(), &param.0, body)
            }
            ExprKind::Channel { capacity, .. } => {
                self.wasm_tasks = true;
                self.channel_expr(e, capacity)
            }
            ExprKind::Select { arms } => {
                self.wasm_tasks = true;
                self.select_expr(e, arms)
            }
        }
    }

    // ===== concurrency =====
    fn ret_to(&self, v: &str) -> String {
        let drops = self.exit_drops(RK::Boundary);
        match &self.fx.ret {
            Some((var, lbl)) => format!("{var} = {v}; {drops}goto {lbl};"),
            None => format!("ret = {v}; {drops}goto mz_done;"),
        }
    }

    /// `scope(deadline: d) { s => body }`. The body runs inline under a panic catcher, so a failing
    /// body still cancels and waits for its tasks before its panic goes on, as in the interpreter;
    /// `return` and `?` in the body give the scope's value.
    fn scope_expr(&mut self, e: &'a Expr, deadline: Option<&'a Expr>, param: &str, body: &'a Expr) -> CV {
        let site = self.site(e.span);
        let dl = match deadline {
            Some(Expr { kind: ExprKind::Ident(n), .. }) if n == "none" => "-1".to_string(),
            Some(x) => {
                let v = self.expr(x);
                let t = self.tmp();
                self.emit(&format!("{t} = mz_int(mz_ms({}));", v.c));
                self.rel(&v);
                format!("{t}.u.i")
            }
            None => "-1".to_string(),
        };
        let k = self.next();
        let t = self.tmp();
        let lbl = self.label();
        self.emit(&format!("{{ MzScope *volatile mz_sc{k} = mz_scope_begin({dl});\nMzCatch mz_cc{k};"));
        let mark = self.fx.env.len();
        let l = self.new_local(param);
        self.emit(&format!("mz_drop({l}); {l} = mz_dup(mz_obj(T_SCOPE, mz_sc{k}));"));
        let wasm_catch = if self.wasm { format!("\nmz_catch_scope(&mz_cc{k}, mz_sc{k}, {site});") } else { String::new() };
        self.emit(&format!("mz_catch_push(&mz_cc{k});{wasm_catch}\nif (setjmp(mz_cc{k}.jb) == 0) {{"));
        let saved = self.fx.ret.replace((t.clone(), lbl.clone()));
        self.rs_push(RK::Boundary);
        let v = self.expr(body);
        let tv = self.take(&v);
        self.fx.rs.pop();
        self.fx.ret = saved;
        self.emit(&format!("{t} = {tv};\n{lbl}: ;\nmz_catch_pop(&mz_cc{k});\n}} else {{\nmz_scope_end(mz_sc{k}, MZ_UNIT, mz_caught, {site});\n}}"));
        self.emit(&format!("mz_drop({l}); {l} = MZ_UNIT;\n{t} = mz_scope_end(mz_sc{k}, {t}, NULL, {site});\n}}"));
        self.fx.env.truncate(mark);
        CV { c: t, k: K::Own }
    }

    fn channel_expr(&mut self, e: &'a Expr, capacity: &'a Expr) -> CV {
        let v = self.expr(capacity);
        let site = self.site(e.span);
        let csite = self.site(capacity.span);
        let t = self.tmp();
        self.emit(&format!("{t} = mz_channel({}, {csite}, {site});", v.c));
        self.rel(&v);
        CV { c: t, k: K::Own }
    }

    fn select_expr(&mut self, e: &'a Expr, arms: &'a [SelectArm]) -> CV {
        let k = self.next();
        let n = arms.len();
        let site = self.site(e.span);
        self.emit(&format!("{{ V mz_chs{k}[{}]; V mz_selv{k} = MZ_UNIT; int64_t mz_aft{k} = -1; int mz_idx{k};", n.max(1)));
        let (mut closed, mut after) = (-1i64, -1i64);
        for (i, a) in arms.iter().enumerate() {
            match &a.kind {
                SelectKind::Recv { chan, .. } => {
                    let v = self.expr(chan);
                    self.emit(&format!("mz_chs{k}[{i}] = mz_dup({});", v.c));
                    self.rel(&v);
                }
                SelectKind::After(d) => {
                    let v = self.expr(d);
                    self.emit(&format!("mz_chs{k}[{i}] = MZ_UNIT; mz_aft{k} = mz_ms({});", v.c));
                    self.rel(&v);
                    after = i as i64;
                }
                SelectKind::Closed => {
                    self.emit(&format!("mz_chs{k}[{i}] = MZ_UNIT;"));
                    closed = i as i64;
                }
            }
        }
        self.emit(&format!(
            "mz_idx{k} = mz_select(mz_chs{k}, {n}, mz_turn({k}), mz_aft{k}, {closed}, {after}, &mz_selv{k}, {site});\nfor (int mz_ci = 0; mz_ci < {n}; mz_ci++) mz_drop(mz_chs{k}[mz_ci]);"
        ));
        let t = self.tmp();
        let end = self.label();
        for (i, a) in arms.iter().enumerate() {
            self.emit(&format!("if (mz_idx{k} == {i}) {{"));
            let (mark, smark) = (self.fx.env.len(), self.fx.scope.len());
            self.rs_push(RK::Block);
            if let SelectKind::Recv { pat, .. } = &a.kind {
                self.bind_pat(pat, &format!("mz_selv{k}"));
            }
            let v = self.expr(&a.body);
            let tv = self.take(&v);
            self.emit(&format!("{t} = {tv};"));
            self.rs_pop();
            self.cleanup(mark, smark);
            self.emit(&format!("goto {end};\n}}"));
        }
        self.emit(&format!("{end}: ;\nmz_drop(mz_selv{k});\n}}"));
        CV { c: t, k: K::Own }
    }

    /// `A()`: compiles actor `A` once (field initialisers, invariant check, one C function per
    /// handler with the fields as places) and evaluates to its index in the runtime's table.
    fn actor_new(&mut self, n: &str, span: Span) -> CV {
        self.wasm_tasks = true;
        if let Some(k) = self.actor_ids.get(n) {
            return imm(format!("mz_int({k})"));
        }
        let Some(a) = self.actors.get(n).copied() else { return self.unsup("M1003", span, "this actor") };
        let k = self.actor_ids.len();
        self.actor_ids.insert(n.to_string(), k);
        let base = names::symbol(&mut self.symbols, &a.name, None);
        let saved = std::mem::take(&mut self.fx);
        self.fx.used.insert("f".into());
        for (i, f) in a.fields.iter().enumerate() {
            let v = self.expr(&f.init);
            let t = self.take(&v);
            self.emit(&format!("f[{i}] = {t};"));
        }
        self.emit("goto mz_done;\nmz_done: ;");
        let drops = self.drops();
        let _ = writeln!(self.protos, "static void {base}_init(V *f);");
        let _ = write!(self.bodies, "static void {base}_init(V *f) {{\n    V ret = MZ_UNIT;\n    (void)ret;\n{}{}{drops}}}\n", self.fx.decls, self.fx.body);
        self.fx = Fx::default();
        let inv = if a.invariants.is_empty() {
            "NULL".to_string()
        } else {
            self.fx.used.insert("f".into());
            for (i, f) in a.fields.iter().enumerate() {
                self.fx.env.push((f.name.clone(), format!("f[{i}]")));
            }
            let msg = format!("invariant of actor `{}` violated:", plain(&a.name));
            for inv in &a.invariants {
                let c = self.expr(inv);
                self.emit(&format!("if (!mz_truth({})) {{", c.c));
                self.contract(&msg, inv, "site", None);
                self.emit("}");
                self.rel(&c);
            }
            let drops = self.drops();
            let _ = writeln!(self.protos, "static void {base}_inv(V *f, const char *site);");
            let _ = write!(self.bodies, "static void {base}_inv(V *f, const char *site) {{\n{}{}{drops}}}\n", self.fx.decls, self.fx.body);
            self.fx = Fx::default();
            format!("{base}_inv")
        };
        let mut hs = Vec::new();
        for hd in &a.handlers {
            for (i, f) in a.fields.iter().enumerate() {
                self.fx.env.push((f.name.clone(), format!("f[{i}]")));
            }
            for (i, p) in hd.params.iter().enumerate() {
                self.fx.env.push((p.name.clone(), format!("a[{i}]")));
                self.fx.owned.push(format!("a[{i}]"));
            }
            let body = hd.body.as_ref().expect("handler body");
            let name = names::unique(&mut self.symbols, format!("{base}__{}", hd.name));
            self.fx.symbol = name.clone();
            self.fx.display = names::display(&format!("{}::{}", a.name, hd.name), None);
            self.fx.used.extend(["a".to_string(), "f".to_string()]);
            self.fx.at = Some(body.span).filter(|s| s.line > 0);
            self.enter();
            let v = self.expr(body);
            let t = self.take(&v);
            self.emit(&format!("ret = {t};\nmz_done: ;\nmz_leave();"));
            let drops = self.drops();
            let _ = writeln!(self.protos, "static V {name}(V *f, V *a, const char *site);");
            let text = format!(
                "static V {name}(V *f, V *a, const char *site) {{\n    V ret = MZ_UNIT;\n    (void)f; (void)a;\n{}{}{drops}    return ret;\n}}\n",
                self.fx.decls, self.fx.body
            );
            let text = self.located(text, body.span);
            self.bodies.push_str(&text);
            self.fx = Fx::default();
            hs.push(name);
        }
        self.fx = saved;
        let hn: Vec<String> = a.handlers.iter().map(|h| cstr(&h.name)).collect();
        let (hs, hn) = if hs.is_empty() { ("NULL".to_string(), "NULL".to_string()) } else { (hs.join(", "), hn.join(", ")) };
        let _ = writeln!(
            self.bodies,
            "static const MzHandler {base}_hs[] = {{{hs}}};\nstatic const char *const {base}_hn[] = {{{hn}}};\nstatic const MzActorDesc {base}_d = {{{}, {}, {base}_init, {inv}, {}, {base}_hs, {base}_hn}};",
            cstr(&a.name),
            a.fields.len(),
            a.handlers.len()
        );
        self.init += &format!("    mz_actor_reg({k}, &{base}_d);\n");
        imm(format!("mz_int({k})"))
    }

    /// `a.send(h(args))` / `a.ask(h(args))`.
    fn actor_msg(&mut self, e: &'a Expr, recv: &'a Expr, args: &'a [Arg], h: &str, ask: bool) -> CV {
        self.wasm_tasks = true;
        let Some(ExprKind::Call { args: margs, .. }) = args.first().map(|a| &a.value.kind) else {
            return self.unsup("M1003", e.span, "this actor message");
        };
        let params: Vec<String> = self
            .actors
            .values()
            .flat_map(|a| a.handlers.iter())
            .find(|x| x.name == h)
            .map(|x| x.params.iter().map(|p| p.name.clone()).collect())
            .unwrap_or_default();
        let rv = self.expr(recv);
        let rv = self.pin(rv);
        let mark = self.fx.rs.len();
        self.hold(&rv);
        let xs: Vec<&'a Expr> = margs.iter().map(|a| &a.value).collect();
        let vals = self.eval_list(&xs);
        self.fx.rs.truncate(mark);
        let mut slots = vec!["MZ_UNIT".to_string(); params.len().max(margs.len())];
        for (i, (a, v)) in margs.iter().zip(vals.iter()).enumerate() {
            let pi = match &a.name {
                Some((n, _)) => params.iter().position(|p| p == n).unwrap_or(i),
                None => i,
            };
            slots[pi] = self.take(v);
        }
        let site = self.site(e.span);
        let t = self.tmp();
        let n = slots.len();
        let av = if n == 0 { "MZ_UNIT".to_string() } else { slots.join(", ") };
        self.emit(&format!("{{ V mz_av[] = {{{av}}}; {t} = mz_actor_msg({}, {}, mz_av, {n}, {site}, {}); }}", rv.c, cstr(h), ask as i32));
        self.rel(&rv);
        self.result(e, t)
    }

    fn opcode(op: BinOp) -> &'static str {
        match op {
            BinOp::Add => "OP_ADD",
            BinOp::Sub => "OP_SUB",
            BinOp::Mul => "OP_MUL",
            BinOp::Div => "OP_DIV",
            BinOp::Rem => "OP_REM",
            BinOp::AddWrap => "OP_ADDW",
            BinOp::SubWrap => "OP_SUBW",
            BinOp::AddSat => "OP_ADDS",
            BinOp::SubSat => "OP_SUBS",
            BinOp::MulSat => "OP_MULS",
            _ => "OP_MULW",
        }
    }

    /// Iterate a range, list or map; `each` compiles the body with the element's C expression and
    /// its type when that is a scalar. With `pair`, the entries of a map come as key and value.
    fn for_loop(&mut self, iter: &'a Expr, pair: bool, each: &mut dyn FnMut(&mut Self, &Elem, Option<&Ty>)) {
        let site = self.site(iter.span);
        let ty = self.ety(iter);
        let k = format!("mz_k{}", self.next());
        let (lo, hi) = (format!("mz_lo{}", self.next()), format!("mz_hi{}", self.next()));
        let mut held = None;
        let elem = match (&iter.kind, &ty) {
            (ExprKind::Range { lo: a, hi: b, inclusive }, Some(Ty::Range)) => {
                // The bounds are read directly: no range value is made.
                let vals = self.eval_list(&[&**a, &**b]);
                let x = self.tmp();
                let _ = writeln!(self.fx.decls, "    int64_t {k} = 0, {lo} = 0, {hi} = 0;");
                self.emit(&format!("{lo} = {}.u.i; {hi} = {}.u.i;", vals[0].c, vals[1].c));
                if *inclusive {
                    self.emit(&format!("if ({hi} == INT64_MAX) mz_panic({site}, \"integer overflow in range bound\");\n{hi}++;"));
                }
                self.emit(&format!("for ({k} = {lo}; {k} < {hi}; {k}++) {{\n{x} = mz_int({k});"));
                (Elem::Val(x), Some(Ty::Int))
            }
            (_, Some(Ty::Range)) => {
                let it = self.expr(iter);
                let x = self.tmp();
                let _ = writeln!(self.fx.decls, "    int64_t {k} = 0, {lo} = 0, {hi} = 0;");
                self.emit(&format!("if ({0}.t != T_RANGE) mz_panic({site}, \"internal error: not iterable\");\n{lo} = RNG({0})->lo; {hi} = RNG({0})->hi;", it.c));
                self.rel(&it);
                self.emit(&format!("for ({k} = {lo}; {k} < {hi}; {k}++) {{\n{x} = mz_int({k});"));
                (Elem::Val(x), Some(Ty::Int))
            }
            (_, Some(Ty::Map(..))) if pair => {
                // Entries are read in place; the loop holds the map, so a change copies it.
                let it = self.expr(iter);
                let h = self.tmp();
                self.fx.owned.push(h.clone());
                let (kp, vp) = (self.ptmp(), self.ptmp());
                let _ = writeln!(self.fx.decls, "    MzCur {k} = {{0}};");
                let ti = self.take(&it);
                self.emit(&format!("{{ V mz_hv = {ti}; mz_drop({h}); {h} = mz_hv; }}\n{k} = mz_cur(MAP({h}));\nwhile (mz_step(&{k}, &{kp}, &{vp})) {{"));
                held = Some(h);
                (Elem::Entry(format!("(*{kp})"), format!("(*{vp})")), None)
            }
            _ => {
                let it = self.expr(iter);
                let x = self.tmp();
                let h = self.tmp();
                self.fx.owned.push(h.clone());
                let _ = writeln!(self.fx.decls, "    int64_t {k} = 0;");
                self.emit(&format!("mz_drop({h}); {h} = mz_iter_list({}, {site});", it.c));
                self.rel(&it);
                held = Some(h.clone());
                match &ty {
                    Some(Ty::List(t)) => {
                        let st = Some(self.resolve((**t).clone())).filter(unboxed);
                        let access = Self::retag(st.as_ref(), format!("VEC({h})->a[{k}]"));
                        self.emit(&format!("for ({k} = 0; {k} < VEC({h})->len; {k}++) {{\n{x} = {access};"));
                        (Elem::Val(x), st)
                    }
                    Some(Ty::Named(n, _)) if n == "Bytes" => {
                        self.emit(&format!("for ({k} = 0; {k} < BYT({h})->len; {k}++) {{\n{x} = mz_int(BYT({h})->p[{k}]);"));
                        (Elem::Val(x), Some(Ty::Int))
                    }
                    _ => {
                        self.emit(&format!("for ({k} = 0; {k} < mz_iter_len({h}); {k}++) {{\n{x} = mz_iter_at({h}, {k});"));
                        (Elem::Val(x), None)
                    }
                }
            }
        };
        let (x, st) = elem;
        self.fx.loops.push(None);
        let (mark, smark) = (self.fx.env.len(), self.fx.scope.len());
        self.rs_push(RK::Loop);
        self.rs_push(RK::Block);
        each(self, &x, st.as_ref());
        self.rs_pop();
        self.fx.rs.pop();
        self.cleanup(mark, smark);
        self.fx.loops.pop();
        self.emit("}");
        if let Some(h) = held {
            self.emit(&format!("mz_drop({h}); {h} = MZ_UNIT;"));
        }
    }

    fn cleanup(&mut self, mark: usize, smark: usize) {
        let locals: Vec<String> = self.fx.scope.drain(smark..).collect();
        for l in locals {
            self.emit(&format!("mz_drop({l}); {l} = MZ_UNIT;"));
        }
        self.fx.env.truncate(mark);
    }

    fn ident(&mut self, e: &'a Expr, n: &str) -> CV {
        let k = if self.scalar(e) { K::Imm } else { K::Bor };
        if self.fx.in_old {
            if let Some(c) = self.lookup(&format!("old${n}")) {
                return CV { c, k };
            }
        }
        if let Some(c) = self.lookup(n) {
            if self.own_res().moves.contains(&e.id) && !self.fx.borrowed.contains(&c) {
                let t = self.tmp();
                self.emit(&format!("{t} = {c}; {c} = MZ_UNIT;"));
                return CV { c: t, k: K::Own };
            }
            return CV { c, k };
        }
        match self.res(e.id) {
            Some(Res::Fn { name, targs }) => {
                let Some(d) = self.fns.get(name.as_str()).copied() else { return self.unsup("M1009", e.span, "this function") };
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                let tyenv = self.generic_env(d, &targs, None, &[]);
                let c = self.inst(d, tyenv);
                self.fn_value(d, &c)
            }
            Some(Res::Variant { enum_name, variant }) => self.nullary(enum_name, variant, e.span),
            _ => self.unsup("M1009", e.span, &format!("the name `{n}` here")),
        }
    }

    fn lambda(&mut self, e: &'a Expr, params: &'a [Param], body: &'a Expr) -> CV {
        let mut names: Vec<String> = Vec::new();
        visit(body, &mut |x| {
            if let ExprKind::Ident(n) = &x.kind {
                if !names.contains(n) {
                    names.push(n.clone());
                }
            }
        });
        let captured: Vec<(String, String)> = names.into_iter().filter_map(|n| self.lookup(&n).map(|c| (n, c))).collect();
        let cap_ty: Vec<Option<Ty>> = captured.iter().map(|(_, c)| self.fx.scalars.get(c).cloned()).collect();
        let par_ty: Vec<Option<Ty>> = match self.ety(e) {
            Some(Ty::Fn(ps, _)) => ps.into_iter().map(|t| Some(self.resolve(t)).filter(unboxed)).collect(),
            _ => Vec::new(),
        };
        let name = names::unique(&mut self.symbols, format!("{}__closure", self.fx.symbol));
        let tyenv = self.fx.tyenv.clone();
        let caps: Vec<String> = self.own_res().move_caps.get(&body.id).cloned().unwrap_or_default();
        let used = ["a".to_string()].into_iter().collect();
        let display = format!("closure in {}", self.fx.display);
        let at = Some(body.span).filter(|s| s.line > 0);
        let saved = std::mem::replace(&mut self.fx, Fx { tyenv, used, at, symbol: name.clone(), display, ..Fx::default() });
        self.rs_push(RK::Boundary);
        self.enter();
        for (i, (n, _)) in captured.iter().enumerate() {
            if let Some(t) = &cap_ty[i] {
                let l = self.new_scalar(n, t.clone());
                self.emit(&format!("{l} = {};", Self::retag(Some(t), format!("self->env[{i}]"))));
                continue;
            }
            let l = self.new_local(n);
            self.emit(&format!("{l} = mz_dup(self->env[{i}]);"));
            if caps.contains(n) {
                self.add_owner(&l);
            }
        }
        for (i, p) in params.iter().enumerate() {
            if p.inout {
                // `a[i]` holds the address of the caller's place (`call_lending`).
                let _ = writeln!(self.fx.decls, "    V *mz_io{i} = NULL;");
                self.emit(&format!("mz_io{i} = (V *)(intptr_t)a[{i}].u.i;"));
                self.fx.env.push((p.name.clone(), format!("(*mz_io{i})")));
                continue;
            }
            if let Some(Some(t)) = par_ty.get(i) {
                let l = self.new_scalar(&p.name, t.clone());
                self.emit(&format!("{l} = {};", Self::retag(Some(t), format!("a[{i}]"))));
                continue;
            }
            let l = self.new_local(&p.name);
            self.emit(&format!("{l} = a[{i}];"));
        }
        let v = self.expr(body);
        let t = self.take(&v);
        self.emit(&format!("ret = {t};"));
        self.rs_pop();
        self.emit("mz_done: ;\nmz_leave();");
        let drops = self.drops();
        let _ = writeln!(self.protos, "static V {name}(MzFn *self, V *a, const char *site);");
        let text = format!(
            "static V {name}(MzFn *self, V *a, const char *site) {{\n    V ret = MZ_UNIT;\n    (void)self; (void)a;\n{}{}{drops}    return ret;\n}}\n",
            self.fx.decls, self.fx.body
        );
        let text = self.located(text, body.span);
        self.bodies.push_str(&text);
        self.fx = saved;
        let t = self.tmp();
        if captured.is_empty() {
            self.emit(&format!("{t} = mz_closure({name}, 0, NULL);"));
        } else {
            let env: Vec<String> = captured.iter().map(|(_, c)| format!("mz_dup({c})")).collect();
            self.emit(&format!("{{ V mz_env[] = {{{}}}; {t} = mz_closure({name}, {}, mz_env); }}", env.join(", "), captured.len()));
        }
        for (n, c) in &captured {
            if caps.contains(n) {
                self.emit(&format!("mz_drop({c}); {c} = MZ_UNIT;"));
            }
        }
        CV { c: t, k: K::Own }
    }

    /// `x` as a statement: a resource nobody wants drops at once.
    fn statement(&mut self, x: &'a Expr) -> CV {
        let v = self.expr(x);
        let owned = self.own_res().drop_now.contains(&x.id);
        if !owned && !self.info.ann.unwanted.contains(&x.id) {
            return v;
        }
        if owned {
            self.emit(&format!("mz_rdrop({}, site);", v.c));
        }
        self.rel(&v);
        imm("MZ_UNIT")
    }

    fn block(&mut self, stmts: &'a [Stmt]) -> CV {
        let (mark, smark) = (self.fx.env.len(), self.fx.scope.len());
        self.rs_push(RK::Block);
        let mut last = imm("MZ_UNIT");
        for (i, s) in stmts.iter().enumerate() {
            self.fx.at = Some(s.span).filter(|s| s.line > 0).or(self.fx.at);
            match &s.kind {
                StmtKind::Expr(x) => {
                    let v = self.statement(x);
                    if i + 1 == stmts.len() {
                        last = self.pin(v);
                    } else {
                        self.rel(&v);
                    }
                }
                StmtKind::Let { pat, value, .. } => match value {
                    Some(x) => {
                        let v = self.expr(x);
                        if self.own_res().drop_now.contains(&x.id) {
                            self.emit(&format!("mz_rdrop({}, site);", v.c));
                            self.rel(&v);
                        } else if let PatKind::Bind(n) = &pat.kind {
                            if let Some(t) = self.sty(x) {
                                let l = self.new_scalar(n, t.clone());
                                self.emit(&format!("{l} = {};", v.c));
                                continue;
                            }
                            let tv = self.take(&v);
                            let l = self.new_local(n);
                            self.emit(&format!("mz_drop({l}); {l} = {tv};"));
                            if self.own_res().owners.contains(&pat.id) {
                                self.add_owner(&l);
                            }
                        } else {
                            self.bind_pat(pat, &v.c);
                            self.rel(&v);
                        }
                    }
                    None => {
                        if let PatKind::Bind(n) = &pat.kind {
                            let l = self.new_local(n);
                            self.emit(&format!("mz_drop({l}); {l} = MZ_UNIT;"));
                            if self.own_res().owners.contains(&pat.id) {
                                self.add_owner(&l);
                            }
                        }
                    }
                },
                StmtKind::Assign { target, op, value } => self.assign(s.span, target, *op, value),
                StmtKind::Assert(x) => {
                    let c = self.expr(x);
                    let site = self.site(x.span);
                    let ok = self.truth(x, &c.c);
                    self.emit(&format!("if (!{ok}) {{"));
                    self.contract("assertion failed:", x, &site, None);
                    self.emit("}");
                    self.rel(&c);
                }
            }
        }
        self.rs_pop();
        self.cleanup(mark, smark);
        last
    }

    fn bind_pat(&mut self, p: &Pattern, src: &str) {
        match &p.kind {
            PatKind::Bind(n) => {
                if let Some(t) = self.pat_sty(p) {
                    let l = self.new_scalar(n, t.clone());
                    self.emit(&format!("{l} = {};", Self::retag(Some(&t), src.to_string())));
                    return;
                }
                if self.fx.lend && !self.own_res().owners.contains(&p.id) {
                    let l = self.var(n);
                    let _ = writeln!(self.fx.decls, "    V {l} = MZ_UNIT;");
                    self.emit(&format!("{l} = {src};"));
                    self.fx.env.push((n.clone(), l.clone()));
                    self.fx.borrowed.push(l);
                    return;
                }
                let l = self.new_local(n);
                self.emit(&format!("mz_drop({l}); {l} = mz_dup({src});"));
                if self.own_res().owners.contains(&p.id) {
                    self.add_owner(&l);
                }
            }
            PatKind::Tuple(ps) => {
                for (i, sp) in ps.iter().enumerate() {
                    self.bind_pat(sp, &format!("VEC({src})->a[{i}]"));
                }
            }
            PatKind::Or(alts) => {
                // Borrow each name's value from the first alternative that matches, then bind it.
                let to: Vec<(&Pattern, String)> = p.binders().into_iter().map(|b| (b, self.tmp())).collect();
                if to.is_empty() {
                    return;
                }
                let mut code = String::new();
                for (i, a) in alts.iter().enumerate() {
                    let cond = self.pat_cond(a, src);
                    if i > 0 {
                        code += " else ";
                    }
                    if i + 1 < alts.len() {
                        code += &format!("if ({cond}) ");
                    }
                    code += "{ ";
                    self.pat_sources(a, src, &to, &mut code);
                    code += "}";
                }
                self.emit(&code);
                for (b, t) in &to {
                    self.bind_pat(b, t);
                }
            }
            PatKind::Variant { name, fields, positional, .. } => {
                for (i, sp) in positional.iter().enumerate() {
                    self.bind_pat(sp, &format!("mz_vf({src}, {i})"));
                }
                for pf in fields {
                    let field = self.field_of(src, name, &pf.name);
                    self.bind_pat(&pf.pat, &field);
                }
            }
            _ => {}
        }
    }

    /// Code that sets each variable of `to` to the value that `p`, which matches `src`, binds to
    /// its name.
    fn pat_sources(&mut self, p: &Pattern, src: &str, to: &[(&Pattern, String)], code: &mut String) {
        match &p.kind {
            PatKind::Bind(n) => {
                if let Some((_, t)) = to.iter().find(|(b, _)| matches!(&b.kind, PatKind::Bind(m) if m == n)) {
                    *code += &format!("{t} = {src}; ");
                }
            }
            PatKind::Tuple(ps) => {
                for (i, sp) in ps.iter().enumerate() {
                    self.pat_sources(sp, &format!("VEC({src})->a[{i}]"), to, code);
                }
            }
            PatKind::Variant { name, fields, positional, .. } => {
                for (i, sp) in positional.iter().enumerate() {
                    self.pat_sources(sp, &format!("mz_vf({src}, {i})"), to, code);
                }
                for pf in fields {
                    let field = self.field_of(src, name, &pf.name);
                    self.pat_sources(&pf.pat, &field, to, code);
                }
            }
            PatKind::Or(alts) if !p.binders().is_empty() => {
                for (i, a) in alts.iter().enumerate() {
                    if i > 0 {
                        *code += "else ";
                    }
                    if i + 1 < alts.len() {
                        *code += &format!("if ({}) ", self.pat_cond(a, src));
                    }
                    *code += "{ ";
                    self.pat_sources(a, src, to, code);
                    *code += "} ";
                }
            }
            _ => {}
        }
    }

    /// The field `field` of the variant `name` that `src` is known to hold.
    fn field_of(&mut self, src: &str, name: &str, field: &str) -> String {
        match self.field_places.get(&(name.to_string(), field.to_string())) {
            Some(Some(i)) => format!("mz_vf({src}, {i})"),
            _ => format!("mz_var_fld({src}, {})", self.fid(field)),
        }
    }

    fn pat_cond(&mut self, p: &Pattern, src: &str) -> String {
        match &p.kind {
            PatKind::Or(alts) => {
                let c: Vec<String> = alts.iter().map(|a| self.pat_cond(a, src)).collect();
                format!("({})", c.join(" || "))
            }
            PatKind::Wild | PatKind::Bind(_) | PatKind::Macro(_) => "1".into(),
            PatKind::Int(n) => format!("(MZ_ISINT({src}.t) && {src}.u.i == {})", int_lit(*n)),
            // A UInt64 value above Int's range is stored with the sign bit set, so the `>= 0` of
            // a pattern's lower bound (always in Int range) excludes it, as it should.
            PatKind::Range(a, b) => format!("(MZ_ISINT({src}.t) && {src}.u.i >= {} && {src}.u.i <= {})", int_lit(*a), int_lit(*b)),
            PatKind::Str(s) => format!("mz_streq({src}, {})", self.kstr(s)),
            PatKind::Bool(b) => format!("({src}.t == T_BOOL && {src}.u.i == {})", *b as i32),
            PatKind::Tuple(ps) => {
                let mut c = vec![format!("{src}.t == T_TUPLE && VEC({src})->len >= {}", ps.len())];
                for (i, sp) in ps.iter().enumerate() {
                    c.push(self.pat_cond(sp, &format!("VEC({src})->a[{i}]")));
                }
                format!("({})", c.join(" && "))
            }
            PatKind::Variant { name, fields, positional, .. } => {
                let vid = self.vid(name);
                let mut c = vec![match &self.fx.match_id {
                    Some((of, id)) if of == src => format!("{id} == {vid}"),
                    _ => format!("mz_is_var({src}, {vid})"),
                }];
                for (i, sp) in positional.iter().enumerate() {
                    c.push(format!("mz_var_has_at({src}, {i})"));
                    c.push(self.pat_cond(sp, &format!("mz_vf({src}, {i})")));
                }
                for pf in fields {
                    // The variant's name has matched, so a field with one known place is there.
                    let field = match self.field_places.get(&(name.to_string(), pf.name.to_string())) {
                        Some(Some(i)) => format!("mz_vf({src}, {i})"),
                        _ => {
                            let fid = self.fid(&pf.name);
                            c.push(format!("mz_var_has({src}, {fid})"));
                            format!("mz_var_fld({src}, {fid})")
                        }
                    };
                    c.push(self.pat_cond(&pf.pat, &field));
                }
                format!("({})", c.join(" && "))
            }
        }
    }

    fn match_expr(&mut self, e: &'a Expr, scrut: &'a Expr, arms: &'a [Arm]) -> CV {
        let mut s = self.expr(scrut);
        // A temporary scrutinee is held for the whole match, where nothing can change it.
        let held = s.k == K::Own;
        if held {
            // Released at the end of the match, or later when a jump leaves the arm.
            let h = self.tmp();
            self.emit(&format!("mz_drop({h}); {h} = {};", s.c));
            self.fx.owned.push(h.clone());
            s.c = h;
        }
        let t = self.tmp();
        let end = self.label();
        // With many variant arms the variant is read once, so the arms become a jump table.
        let outer_id = self.fx.match_id.take();
        if arms.iter().flat_map(|a| a.pat.alternatives()).filter(|p| matches!(p.kind, PatKind::Variant { .. })).count() >= 3 && !arms.iter().any(|a| a.guard.as_ref().is_some_and(|g| self.has_mut(g))) {
            let id = format!("mz_vid{}", self.next());
            let _ = writeln!(self.fx.decls, "    int {id} = 0;");
            self.emit(&format!("{id} = mz_vid({});", s.c));
            self.fx.match_id = Some((s.c.clone(), id));
        }
        for arm in arms {
            let next = self.label();
            let cond = self.pat_cond(&arm.pat, &s.c);
            if cond != "1" {
                self.emit(&format!("if (!{cond}) goto {next};"));
            }
            let (mark, smark) = (self.fx.env.len(), self.fx.scope.len());
            self.rs_push(RK::Block);
            self.fx.lend = held || self.keeps_still(arm);
            self.bind_pat(&arm.pat, &s.c);
            self.fx.lend = false;
            if let Some(g) = &arm.guard {
                let gv = self.expr(g);
                // A failed guard hands the value on to the next arm: forget the bindings' owners.
                let n = self.fx.rs.last().map(|(_, os)| os.len()).unwrap_or(0);
                let un = if n > 0 { format!("mz_disown({n}); ") } else { String::new() };
                let ok = self.truth(g, &gv.c);
                self.emit(&format!("if (!{ok}) {{ {un}goto {next}; }}"));
            }
            let v = self.statement(&arm.body);
            let tv = self.take(&v);
            self.emit(&format!("{t} = {tv};"));
            self.rs_pop();
            self.cleanup(mark, smark);
            self.emit(&format!("goto {end};\n{next}: ;"));
        }
        self.fx.match_id = outer_id;
        let site = self.site(e.span);
        self.emit(&format!("mz_panic_v({site}, \"no match arm matched \", {});\n{end}: ;", s.c));
        if s.k == K::Own {
            self.emit(&format!("mz_drop({0}); {0} = MZ_UNIT;", s.c));
        }
        self.result(e, t)
    }

    // ===== places =====
    fn place(&mut self, e: &'a Expr, own_keys: bool) -> Option<Place> {
        match &e.kind {
            ExprKind::Ident(n) => match self.lookup(n) {
                Some(root) => {
                    let t = self.fx.scalars.get(&root).cloned().or_else(|| self.ety(e));
                    Some(Place { id: e.id, root, segs: Vec::new(), tys: vec![t] })
                }
                None => {
                    self.unsup("M1009", e.span, &format!("assignment to `{n}`"));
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
                let k = if own_keys { self.pin(k) } else { k };
                self.hold(&k);
                p.segs.push(PSeg::Key(k));
                p.tys.push(self.ety(e));
                Some(p)
            }
            _ => {
                self.unsup("M1009", e.span, "this assignment target");
                None
            }
        }
    }

    /// Pointers to the root and to the first `upto` children of a place, made unique on the way.
    fn chain(&mut self, pl: &Place, upto: usize, site: &str) -> Vec<String> {
        let p0 = self.ptmp();
        self.emit(&format!("{p0} = &{};", pl.root));
        let mut ps = vec![p0];
        for (seg, t) in pl.segs[..upto].iter().zip(&pl.tys) {
            let prev = ps.last().unwrap().clone();
            let p = self.ptmp();
            let code = self.seg_ref(seg, t.as_ref(), &prev, site);
            self.emit(&format!("{p} = {code};"));
            ps.push(p);
        }
        ps
    }

    /// A pointer to the child `seg` of the place `*prev` (of type `t`), made unique.
    fn seg_ref(&self, seg: &PSeg, t: Option<&Ty>, prev: &str, site: &str) -> String {
        match (seg, t) {
            (PSeg::Field(fid), _) => match self.field_pos(t, &self.fnames[*fid]) {
                Some(i) => format!("&mz_agg_own({prev})->f[{i}]"),
                None => format!("mz_mut_field({prev}, {fid}, {site})"),
            },
            (PSeg::Tup(i), Some(Ty::Tuple(_))) => format!("&mz_vec_own({prev})->a[{i}]"),
            (PSeg::Tup(i), _) => format!("mz_mut_tup({prev}, {i}, {site})"),
            (PSeg::Key(k), Some(Ty::List(_))) => format!("mz_list_ref({prev}, {}.u.i, {site})", k.c),
            (PSeg::Key(k), _) => format!("mz_mut_index({prev}, {}, {site})", k.c),
        }
    }

    /// `r[k]` for a receiver of type `t`.
    fn index_code(t: Option<&Ty>, r: &str, k: &str, site: &str) -> String {
        match t {
            Some(Ty::List(_)) => format!("(*mz_list_at({r}, {k}.u.i, {site}))"),
            Some(Ty::Named(n, _)) if n == "Bytes" => format!("mz_int(mz_byte_at({r}, {k}.u.i, {site}))"),
            _ => format!("mz_index({r}, {k}, {site})"),
        }
    }

    /// After a change of `pl`: check the invariants of the records around it and the refinements
    /// of its parts (`Annotations::recheck`), innermost first. `ps` points to the parts of the
    /// place, from its variable; `result` is the unowned value of the call that changed it.
    fn recheck(&mut self, pl: &Place, ps: &[String], result: Option<(&'a Expr, &str)>, site: &str) {
        let n = pl.segs.len();
        let info = self.info;
        let parts = info.ann.recheck.get(&pl.id).map_or(&[][..], |v| v);
        // A resource that nobody owns yet drops when a check panics.
        let owned = result.filter(|(e, _)| (n > 0 || !parts.is_empty()) && self.own_res().results.contains(&e.id));
        if let Some((_, t)) = owned {
            self.emit(&format!("mz_own(&{t}, site);"));
        }
        for k in (0..=n).rev() {
            if k < n && self.has_inv(pl.tys[k].as_ref()) {
                self.emit(&format!("mz_recheck(*{}, {site});", ps[k]));
            }
            for (_, t) in parts.iter().filter(|(d, _)| *d == k) {
                let Ty::Named(alias, targs) = self.ty_now(t) else { continue };
                if !info.refined.contains_key(&alias) {
                    continue;
                }
                let rf = self.refine(&alias, &targs);
                self.emit(&format!("{{ V mz_m; if (!{rf}(*{}, &mz_m)) mz_panic_refine({site}, mz_m); }}", ps[k]));
            }
        }
        if owned.is_some() {
            self.emit("mz_disown(1);");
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

    fn is_str(&self, e: &Expr) -> bool {
        self.ety(e) == Some(Ty::Str)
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
            let vals: Vec<CV> = self.eval_list(&xs).into_iter().map(|v| self.own(v)).collect();
            let ps = (!pl.segs.is_empty()).then(|| self.chain(&pl, pl.segs.len(), &tsite));
            let at = ps.as_ref().map_or_else(|| pl.root.clone(), |ps| format!("*{}", ps[ps.len() - 1]));
            for v in &vals {
                self.emit(&format!("{at} = mz_append({at}, {});", v.c));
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
            let mut vals = vals.iter().map(|v| self.take(v)).collect::<Vec<_>>().into_iter().map(|c| {
                let t = self.tmp();
                self.emit(&format!("{t} = {c};"));
                t
            }).collect::<Vec<_>>().into_iter();
            for u in us {
                let v = vals.next().unwrap();
                match u {
                    Update::Field(f, _, _) => {
                        let fid = self.fid(f);
                        match self.field_pos(ty.as_ref(), f) {
                            Some(i) => self.emit(&format!("{{ V *mz_s = &mz_agg_own(&{})->f[{i}]; mz_drop(*mz_s); *mz_s = {v}; }}", pl.root)),
                            None => self.emit(&format!("mz_with_field(&{}, {fid}, {v});", pl.root)),
                        }
                    }
                    Update::Key(..) => {
                        let x = vals.next().unwrap();
                        self.emit(&format!("mz_with_key(&{}, {v}, {x});", pl.root));
                    }
                }
            }
            return;
        }
        let nv = match op {
            None => {
                let v = self.expr(value);
                let t = self.tmp();
                let tv = self.take(&v);
                self.emit(&format!("{t} = {tv};"));
                t
            }
            Some(op) => {
                let mut cur = pl.root.clone();
                for (i, seg) in pl.segs.iter().enumerate() {
                    let t = self.tmp();
                    let ty = pl.tys[i].as_ref();
                    let code = match seg {
                        PSeg::Field(fid) => match self.field_pos(ty, &self.fnames[*fid]) {
                            Some(i) => format!("AGG({cur})->f[{i}]"),
                            None => format!("mz_field({cur}, {fid}, {tsite})"),
                        },
                        PSeg::Tup(i) => format!("mz_tup({cur}, {i}, {tsite})"),
                        PSeg::Key(k) => Self::index_code(ty, &cur, &k.c, &tsite),
                    };
                    let code = Self::retag(pl.tys[i + 1].as_ref(), code);
                    self.emit(&format!("{t} = {code};"));
                    cur = t;
                }
                // The value may change the target (`n += bump(inout n)`): the old one was read first.
                let kept = self.has_mut(value);
                if kept {
                    let t = self.tmp();
                    self.emit(&format!("{t} = mz_dup({cur});"));
                    cur = t;
                    self.hold(&CV { c: cur.clone(), k: K::Own });
                }
                let rv = self.expr(value);
                if op == BinOp::Add && self.is_str(value) && !kept {
                    let rv = self.own(rv);
                    let ps = self.chain(&pl, pl.segs.len(), &tsite);
                    let p = ps.last().unwrap();
                    self.emit(&format!("*{p} = mz_append(*{p}, {});", rv.c));
                    self.rel(&rv);
                    self.recheck(&pl, &ps, None, &tsite);
                    self.rel_keys(&pl);
                    return;
                }
                let t = self.tmp();
                let ssite = self.site(span);
                let ty = self.ety(value).filter(|t| pl.tys.last().unwrap().as_ref() == Some(t));
                self.emit(&format!("{t} = {};", Self::arith(op, ty.as_ref(), &cur, &rv.c, &ssite)));
                self.rel(&rv);
                if kept {
                    self.emit(&format!("mz_drop({cur});"));
                }
                t
            }
        };
        let n = pl.segs.len();
        let drop_old = self.own_res().drop_old.contains(&target.id);
        if n == 0 {
            if drop_old {
                // The new value is in place before the old one drops: a `drop` block that panics
                // leaves each of them to be dropped once (docs/resources.md).
                self.emit(&format!("{{ V mz_o = {0}; {0} = {nv}; mz_rdrop(mz_o, site); mz_drop(mz_o); }}", pl.root));
            } else if self.fx.scalars.contains_key(&pl.root) {
                self.emit(&format!("{} = {nv};", pl.root));
            } else {
                self.emit(&format!("mz_drop({0}); {0} = {nv};", pl.root));
            }
            self.recheck(&pl, &[format!("(&{})", pl.root)], None, &tsite);
            return;
        }
        let ps = self.chain(&pl, n - 1, &tsite);
        let last = ps.last().unwrap().clone();
        let holds_scalar = pl.tys[n].as_ref().is_some_and(unboxed);
        let code = match (&pl.segs[n - 1], pl.tys[n - 1].as_ref()) {
            (PSeg::Key(k), Some(Ty::Named(b, _))) if b == "Bytes" => format!("mz_byte_set({last}, {}.u.i, {nv}.u.i, {tsite});", k.c),
            (PSeg::Key(k), t) if !drop_old && !matches!(t, Some(Ty::List(_))) => format!("mz_set_index({last}, {}, {nv}, {tsite});", k.c),
            (seg, t) => {
                let s = self.seg_ref(seg, t, &last, &tsite);
                if drop_old {
                    // A resource element: stored first, then the old one drops, as above.
                    format!("{{ V *mz_s = {s}; V mz_o = *mz_s; *mz_s = {nv}; mz_rdrop(mz_o, site); mz_drop(mz_o); }}")
                } else {
                    let old = if holds_scalar { "" } else { "mz_drop(*mz_s); " };
                    format!("{{ V *mz_s = {s}; {old}*mz_s = {nv}; }}")
                }
            }
        };
        self.emit(&code);
        let whole = self.info.ann.recheck.get(&pl.id).is_some_and(|v| v.iter().any(|(d, _)| *d == n));
        let ps = if whole { self.chain(&pl, n, &tsite) } else { ps };
        self.recheck(&pl, &ps, None, &tsite);
        self.rel_keys(&pl);
    }

    // ===== calls =====
    fn call(&mut self, e: &'a Expr, callee: &'a Expr, args: &'a [Arg]) -> CV {
        if matches!(self.res(e.id), Some(Res::Builtin(b)) if b == "old") {
            if let Some(c) = self.lookup(&format!("old@{:?}", e.id)) {
                return CV { c, k: K::Imm }; // computed at entry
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
                let Some(d) = self.fns.get(name.as_str()).copied() else { return self.unsup("M1009", e.span, "this call") };
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                let tyenv = self.generic_env(d, &targs, None, &[]);
                if mizan_check::is_literal_const(d) {
                    return self.expr(d.body.as_ref().expect("a constant has a body"));
                }
                let mut c = self.inst(d, tyenv);
                if mizan_check::is_const(d) {
                    c = self.kept_const(d, &c);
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

    /// The function that returns constant `d` (compiled as `c`), evaluating it only once.
    fn kept_const(&mut self, d: &'a FnDecl, c: &str) -> String {
        let k = format!("k_{c}");
        if self.consts.insert(k.clone()) {
            let _ = writeln!(self.globals, "static V mz_v{k}; static int mz_s{k};");
            let sig = Self::sig(d, &k, &Sig::default(), None);
            let _ = writeln!(self.protos, "{sig};");
            let _ = write!(self.bodies, "{sig} {{\n    if (mz_const_ready(&mz_s{k})) return mz_dup(mz_v{k});\n    return mz_const_keep(&mz_v{k}, &mz_s{k}, {});\n}}\n", self.call_expr(c, &[], "site"));
        }
        k
    }

    /// Call the function value `f`.
    /// A call of a function value with `inout` arguments: each is passed as the address of its
    /// place, in the integer of a `V`, and the callee reads and writes through it.
    fn call_lending(&mut self, e: &'a Expr, f: CV, args: &'a [Arg]) -> CV {
        let f = self.pin(f);
        let mark = self.fx.rs.len();
        self.hold(&f);
        let mut slots = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let later = args[i + 1..].iter().any(|b| b.inout || self.has_mut(&b.value));
            if a.inout {
                match self.place(&a.value, later) {
                    Some(p) => slots.push(Slot::Place(p)),
                    None => return imm("MZ_UNIT"),
                }
            } else {
                let v = self.expr(&a.value);
                let v = if later { self.pin(v) } else { v };
                self.hold(&v);
                slots.push(Slot::Val(v));
            }
        }
        self.fx.rs.truncate(mark);
        // The other arguments are taken before the places are made unique (`call_decl`).
        let slots: Vec<Slot> = slots
            .into_iter()
            .map(|s| match s {
                Slot::Val(v) => Slot::Val(self.own(v)),
                x => x,
            })
            .collect();
        let site = self.site(e.span);
        let mut argv = Vec::new();
        let mut places = Vec::new();
        for slot in slots {
            match slot {
                Slot::Place(pl) => {
                    let n = pl.segs.len();
                    let ps = self.chain(&pl, n, &site);
                    argv.push(format!("mz_int((int64_t)(intptr_t)({}))", ps.last().unwrap()));
                    places.push((pl, ps));
                }
                Slot::Val(v) => argv.push(self.take(&v)),
            }
        }
        let t = self.tmp();
        self.emit(&format!("{{ V mz_av[] = {{{}}}; {t} = mz_call({}, mz_av, {site}); }}", argv.join(", "), f.c));
        for (pl, ps) in places {
            self.recheck(&pl, &ps, Some((e, &t)), &site);
            self.rel_keys(&pl);
        }
        self.rel(&f);
        self.result(e, t)
    }

    fn call_value(&mut self, e: &'a Expr, f: CV, args: &'a [Arg]) -> CV {
        if args.iter().any(|a| a.inout) {
            return self.call_lending(e, f, args);
        }
        let xs: Vec<&'a Expr> = args.iter().map(|a| &a.value).collect();
        let f = if xs.iter().any(|x| self.has_mut(x)) { self.pin(f) } else { f };
        let mark = self.fx.rs.len();
        self.hold(&f);
        let vals = self.eval_list(&xs);
        self.fx.rs.truncate(mark);
        let t = self.tmp();
        let site = self.site(e.span);
        if vals.is_empty() {
            self.emit(&format!("{t} = mz_call({}, NULL, {site});", f.c));
        } else {
            let taken: Vec<String> = vals.iter().map(|v| self.take(v)).collect();
            self.emit(&format!("{{ V mz_av[] = {{{}}}; {t} = mz_call({}, mz_av, {site}); }}", taken.join(", "), f.c));
        }
        self.rel(&f);
        self.result(e, t)
    }

    /// Call a compiled function instance with the interpreter's argument rules: written order,
    /// named arguments placed by name. `inout` arguments (and an `inout self` receiver) are
    /// passed as pointers to their places, which are looked up after every argument has been
    /// evaluated; the invariants of the records around them are rechecked after the call.
    /// `recv`: the receiver of a method call.
    fn call_decl(&mut self, e: &'a Expr, d: &'a FnDecl, cname: &str, recv: Option<&'a Expr>, args: &'a [Arg]) -> CV {
        let offset = usize::from(recv.is_some());
        let mut self_slot = None;
        let mark = self.fx.rs.len();
        if let Some(r) = recv {
            let later = args.iter().any(|a| a.inout || self.has_mut(&a.value));
            self_slot = Some(if d.params.first().is_some_and(|p| p.inout) || self.info.ann.inout_self.contains(&e.id) {
                match self.place(r, later) {
                    Some(p) => Slot::Place(p),
                    None => return imm("MZ_UNIT"),
                }
            } else {
                let sv = self.expr(r);
                let sv = if later { self.pin(sv) } else { sv };
                self.hold(&sv);
                Slot::Val(sv)
            });
        }
        let params = &d.params[offset..];
        let mut slots: Vec<Option<Slot>> = (0..params.len().max(args.len())).map(|_| None).collect();
        for (i, a) in args.iter().enumerate() {
            let pi = match &a.name {
                Some((n, _)) => params.iter().position(|p| p.name == *n).unwrap_or(i),
                None => i,
            };
            let later = args[i + 1..].iter().any(|b| b.inout || self.has_mut(&b.value));
            if a.inout {
                match self.place(&a.value, later) {
                    Some(p) => slots[pi] = Some(Slot::Place(p)),
                    None => return imm("MZ_UNIT"),
                }
            } else {
                let v = self.expr(&a.value);
                let v = if later { self.pin(v) } else { v };
                self.hold(&v);
                slots[pi] = Some(Slot::Val(v));
            }
        }
        self.fx.rs.truncate(mark);
        let site = self.site(e.span);
        let mut argv = Vec::new();
        let mut after = Vec::new();
        let mut lent = Vec::new();
        let mut places = Vec::new();
        let mut slots: Vec<Option<Slot>> = self_slot.into_iter().map(Some).chain(slots).collect();
        if d.params.iter().any(|p| p.inout) {
            // Take the other arguments before the places are made unique: a value that shares
            // storage with a place must count as a reference to it by then.
            for s in slots.iter_mut() {
                *s = match s.take() {
                    Some(Slot::Val(v)) => Some(Slot::Val(self.own(v))),
                    x => x,
                };
            }
        }
        for (j, p) in d.params.iter().enumerate() {
            let slot = slots.get_mut(j).and_then(|s| s.take());
            match (p.inout, slot) {
                (true, Some(Slot::Place(pl))) => {
                    let n = pl.segs.len();
                    let ps = self.chain(&pl, n, &site);
                    argv.push(ps.last().unwrap().clone());
                    places.push((pl, ps));
                }
                (true, other) => {
                    let t = self.tmp();
                    if let Some(Slot::Val(v)) = other {
                        let tv = self.take(&v);
                        self.emit(&format!("{t} = {tv};"));
                    }
                    argv.push(format!("&{t}"));
                    after.push(format!("mz_drop({t}); {t} = MZ_UNIT;"));
                }
                (false, Some(Slot::Val(v))) if borrows_param(d, p) => {
                    argv.push(v.c.clone());
                    lent.push(v);
                }
                (false, Some(Slot::Val(v))) => argv.push(self.take(&v)),
                (false, _) => argv.push("MZ_UNIT".into()),
            }
        }
        let t = self.tmp();
        self.emit(&format!("{t} = {};", self.call_expr(cname, &argv, &site)));
        for v in &lent {
            self.rel(v);
        }
        for (pl, ps) in places {
            self.recheck(&pl, &ps, Some((e, &t)), &site);
            self.rel_keys(&pl);
        }
        for a in after {
            self.emit(&a);
        }
        self.result(e, t)
    }

    /// Built-ins on receivers of known type that need no call into the runtime.
    fn inline_builtin(m: &str, tys: &[Option<Ty>], vals: &[CV], site: &str) -> Option<String> {
        let r = &vals[0].c;
        let a = vals.get(1).map(|v| v.c.as_str()).unwrap_or("");
        let same = tys.len() < 2 || tys[0] == tys[1];
        Some(match (m, tys[0].as_ref()?) {
            ("len", Ty::List(_)) => format!("mz_int(VEC({r})->len)"),
            ("len", Ty::Map(..)) => format!("mz_int(MAP({r})->len)"),
            ("set_len", _) => format!("mz_int(MAP({r})->len)"),
            ("bytes_len", _) => format!("mz_int(BYT({r})->len)"),
            ("is_empty", Ty::List(_)) => format!("mz_bool(VEC({r})->len == 0)"),
            ("is_empty", Ty::Map(..)) => format!("mz_bool(MAP({r})->len == 0)"),
            ("is_empty", Ty::Str) => format!("mz_bool(STR({r})->len == 0)"),
            ("bytes_is_empty", _) => format!("mz_bool(BYT({r})->len == 0)"),
            ("bytes_u16_le", _) => format!("mz_bytes_word({r}, {a}.u.i, 2, 0)"),
            ("bytes_u16_be", _) => format!("mz_bytes_word({r}, {a}.u.i, 2, 1)"),
            ("bytes_u32_le", _) => format!("mz_bytes_word({r}, {a}.u.i, 4, 0)"),
            ("bytes_u32_be", _) => format!("mz_bytes_word({r}, {a}.u.i, 4, 1)"),
            ("bytes_i64_le", _) => format!("mz_bytes_word({r}, {a}.u.i, 8, 0)"),
            ("bytes_i64_be", _) => format!("mz_bytes_word({r}, {a}.u.i, 8, 1)"),
            ("or", _) => format!("mz_or({r}, {a}, {site})"),
            ("bit_and", Ty::Int) if same => format!("mz_int({r}.u.i & {a}.u.i)"),
            ("bit_or", Ty::Int) if same => format!("mz_int({r}.u.i | {a}.u.i)"),
            ("bit_xor", Ty::Int) if same => format!("mz_int({r}.u.i ^ {a}.u.i)"),
            ("bit_not", Ty::Int) => format!("mz_int(~{r}.u.i)"),
            ("wrapping_add", Ty::Int) if same => format!("mz_int(mz_iop(OP_ADDW, {r}.u.i, {a}.u.i, {site}))"),
            ("wrapping_sub", Ty::Int) if same => format!("mz_int(mz_iop(OP_SUBW, {r}.u.i, {a}.u.i, {site}))"),
            ("wrapping_mul", Ty::Int) if same => format!("mz_int(mz_iop(OP_MULW, {r}.u.i, {a}.u.i, {site}))"),
            ("shift_left", Ty::Int) => format!("mz_int(mz_ishl({r}.u.i, {a}.u.i, {site}))"),
            ("shift_right", Ty::Int) => format!("mz_int(mz_ishr({r}.u.i, {a}.u.i, {site}))"),
            ("bit_and" | "bit_or" | "bit_xor", Ty::Sized(_)) if same => {
                let o = match m {
                    "bit_and" => "&",
                    "bit_or" => "|",
                    _ => "^",
                };
                format!("mz_bits({r}, (uint64_t){r}.u.i {o} (uint64_t){a}.u.i)")
            }
            ("shift_left", Ty::Sized(_)) => format!("mz_shift({r}, {a}, {site}, 1)"),
            ("shift_right", Ty::Sized(_)) => format!("mz_shift({r}, {a}, {site}, 0)"),
            ("min", Ty::Int) if same => format!("mz_int({r}.u.i < {a}.u.i ? {r}.u.i : {a}.u.i)"),
            ("max", Ty::Int) if same => format!("mz_int({r}.u.i > {a}.u.i ? {r}.u.i : {a}.u.i)"),
            ("to_float", Ty::Int) => format!("mz_float((double){r}.u.i)"),
            _ => return None,
        })
    }

    fn method_like(&mut self, e: &'a Expr, recv: &'a Expr, args: &'a [Arg], is_static: bool) -> CV {
        let Some(res) = self.res(e.id) else { return self.unsup("M1009", e.span, "this call") };
        if self.wasm {
            let name = match &res {
                Res::Builtin(m) | Res::StaticBuiltin(m) => Some(m.clone()),
                _ => None,
            };
            if name.as_deref().is_some_and(wasm_task_builtin) {
                self.wasm_tasks = true;
            }
            if let Some((code, what)) = name.as_deref().and_then(wasm_rejected_builtin) {
                return self.wasm_unsup(code, e.span, what);
            }
        }
        if cfg!(windows) && !self.wasm {
            let name = match res {
                Res::Builtin(m) | Res::StaticBuiltin(m) => Some(m.as_str()),
                _ => None,
            };
            if let Some(what) = name.and_then(windows_missing) {
                return self.unsup("M1004", e.span, what);
            }
        }
        // A built-in written in Mizan over an OS capability is rejected as that built-in where
        // the capability does not exist.
        let missing = matches!(res, Res::Builtin(m) if cfg!(windows) && windows_os_missing(m).is_some());
        if let Some((name, targs)) = self.info.ann.core_calls.get(&e.id).filter(|_| !missing) {
            let Some(d) = self.fns.get(name.as_str()).copied() else { return self.unsup("M1009", e.span, "this call") };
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
                let ExprKind::MethodCall { name, .. } = &e.kind else { return self.unsup("M1009", e.span, "this call") };
                let r = self.expr(recv);
                let access = format!("mz_field({}, {}, {site})", r.c, self.fid(name));
                let f = self.child_of(false, r, access);
                self.call_value(e, f, args)
            }
            Res::StaticBuiltin(m) => {
                if !STATIC_BUILTINS.contains(&m.as_str()) || (cfg!(windows) && windows_os_missing(m.as_str()).is_some()) {
                    return self.unsup("M1004", e.span, &format!("the built-in function `{m}`"));
                }
                // The bytes of a literal are part of the program, made once.
                if let Some(bytes) = literal_bytes(m, args) {
                    let next = self.kbytes_v.len();
                    let i = *self.kbytes.entry(bytes.clone()).or_insert(next);
                    if i == next {
                        self.kbytes_v.push(bytes);
                    }
                    return CV { c: format!("mz_kb[{i}]"), k: K::Bor };
                }
                let xs: Vec<&'a Expr> = args.iter().map(|a| &a.value).collect();
                let vals = self.eval_list(&xs);
                let a0 = vals.first().map(|v| v.c.clone()).unwrap_or_else(|| "MZ_UNIT".into());
                let a1 = vals.get(1).map(|v| v.c.clone()).unwrap_or_else(|| "MZ_UNIT".into());
                let t = self.tmp();
                self.emit(&format!("{t} = mz_s_{m}({a0}, {a1}, {site});"));
                for v in &vals {
                    self.rel(v);
                }
                self.result(e, t)
            }
            Res::Builtin(m) => {
                if !has_builtin(m) {
                    return self.unsup("M1004", e.span, &format!("the built-in method `{m}`"));
                }
                if TLS_BUILTINS.contains(&m.as_str()) {
                    self.uses_tls = true;
                }
                let mut xs: Vec<&'a Expr> = vec![recv];
                xs.extend(args.iter().map(|a| &a.value));
                let vals = self.eval_list(&xs);
                let a0 = vals.get(1).map(|v| v.c.clone()).unwrap_or_else(|| "MZ_UNIT".into());
                let a1 = vals.get(2).map(|v| v.c.clone()).unwrap_or_else(|| "MZ_UNIT".into());
                let t = self.tmp();
                let tys: Vec<Option<Ty>> = xs.iter().map(|x| self.ety(x)).collect();
                // Built-ins take two arguments after the receiver; `net.tls_upgrade` takes three.
                let a2 = vals.get(3).map(|v| format!("{}, ", v.c)).unwrap_or_default();
                let code = Self::inline_builtin(m, &tys, &vals, &site).unwrap_or_else(|| format!("mz_b_{m}({}, {a0}, {a1}, {a2}{site})", vals[0].c));
                self.emit(&format!("{t} = {code};"));
                for v in &vals {
                    self.rel(v);
                }
                self.result(e, t)
            }
            Res::BuiltinMut(m) => {
                if !BUILTINS_MUT.contains(&m.as_str()) {
                    return self.unsup("M1004", e.span, &format!("the built-in method `{m}`"));
                }
                let later = args.iter().any(|a| self.has_mut(&a.value));
                let mark = self.fx.rs.len();
                let Some(pl) = self.place(recv, later) else { return imm("MZ_UNIT") };
                let xs: Vec<&'a Expr> = args.iter().map(|a| &a.value).collect();
                let vals = self.eval_list(&xs);
                self.fx.rs.truncate(mark);
                let n = pl.segs.len();
                // Taken before the place is made unique, as in `call_decl`.
                let vals: Vec<CV> = vals.into_iter().map(|v| if n > 0 { self.own(v) } else { v }).collect();
                let mut cargs: Vec<String> = vals.iter().map(|v| self.take(v)).collect();
                while cargs.len() < 2 {
                    cargs.push("MZ_UNIT".into());
                }
                let ps = self.chain(&pl, n, &site);
                let t = self.tmp();
                let code = match (m.as_str(), pl.tys[n].as_ref()) {
                    ("push", Some(Ty::List(_))) => format!("mz_list_push({}, {});", ps[n], cargs[0]),
                    ("bytes_push", Some(Ty::Named(..))) => format!("mz_byte_push({}, {}.u.i, {site});", ps[n], cargs[0]),
                    ("bytes_set_u32_le", Some(Ty::Named(..))) => format!("mz_bytes_set_word({}, {}.u.i, {}.u.i, {site});", ps[n], cargs[0], cargs[1]),
                    _ => format!("{t} = mz_bm_{m}({}, {}, {site});", ps[n], cargs.join(", ")),
                };
                self.emit(&code);
                self.recheck(&pl, &ps, Some((e, &t)), &site);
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
                    return self.unsup("M1009", e.span, &format!("the method `{name}` for `{st}`"));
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
                let xo = self.tmp();
                let tx = self.take(&x);
                let t = self.tmp();
                self.emit(&format!("{xo} = {tx};\n{{ V mz_m; if ({rf}({xo}, &mz_m)) {t} = mz_ok({xo}); else {{ {t} = mz_err(mz_m); mz_drop({xo}); }} {xo} = MZ_UNIT; }}"));
                CV { c: t, k: K::Own }
            }
            Res::Parse { alias } => {
                let s = self.expr(&args[0].value);
                let t = self.tmp();
                let ok = match alias {
                    Some(al) => {
                        let rf = self.refine(al, &[]);
                        format!("{{ V mz_m; if ({rf}(mz_int(mz_p), &mz_m)) {t} = mz_ok(mz_int(mz_p)); else {t} = mz_err(mz_m); }}")
                    }
                    None => format!("{t} = mz_ok(mz_int(mz_p));"),
                };
                self.emit(&format!("{{ int64_t mz_p; if (!mz_parse_i64({0}, &mz_p)) {t} = mz_parse_err({0}); else {ok} }}", s.c));
                self.rel(&s);
                CV { c: t, k: K::Own }
            }
            Res::From => {
                let x = self.expr(&args[0].value);
                let t = self.tmp();
                let tx = self.take(&x);
                self.emit(&format!("{t} = {tx};"));
                self.result(e, t)
            }
            Res::IntConv { to, mode } => {
                let x = self.expr(&args[0].value);
                let t = self.tmp();
                let site = self.site(e.span);
                self.emit(&format!("{t} = mz_int_conv({}, {}, {}, {site});", x.c, int_tag(*to), conv_code(*mode)));
                self.rel(&x);
                if *mode == ConvMode::Try {
                    CV { c: t, k: K::Own }
                } else {
                    imm(t)
                }
            }
            Res::IntParse(k) => {
                let s = self.expr(&args[0].value);
                let t = self.tmp();
                self.emit(&format!("{t} = mz_sz_parse({}, {});", int_tag(Some(*k)), s.c));
                self.rel(&s);
                CV { c: t, k: K::Own }
            }
            Res::MapEmpty | Res::ListEmpty => {
                let t = self.tmp();
                self.emit(&format!("{t} = {};", if *res == Res::MapEmpty { "mz_map_empty()" } else { "mz_list_empty()" }));
                CV { c: t, k: K::Own }
            }
            Res::ArgsFrom => {
                let l = self.expr(&args[0].value);
                let t = self.tmp();
                self.emit(&format!("{t} = mz_args_from({});", l.c));
                self.rel(&l);
                CV { c: t, k: K::Own }
            }
            Res::Send(h) => self.actor_msg(e, recv, args, h, false),
            Res::Ask(h) => self.actor_msg(e, recv, args, h, true),
            Res::ActorNew(n) => self.actor_new(n, e.span),
            _ => self.unsup("M1009", e.span, "this call"),
        }
    }

    fn construct_record(&mut self, e: &'a Expr, name: &str, args: &'a [Arg]) -> CV {
        let Some(decl) = self.records.get(name).copied() else { return self.unsup("M1009", e.span, &format!("the record `{name}`")) };
        let desc = self.descs[&format!("R:{name}")].clone();
        let vals = self.ordered(args, &decl.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>());
        let t = self.tmp();
        let site = self.site(e.span);
        if vals.is_empty() {
            self.emit(&format!("{t} = mz_agg(T_REC, &{desc}, NULL);"));
        } else {
            self.emit(&format!("{{ V mz_fs[] = {{{}}}; {t} = mz_agg(T_REC, &{desc}, mz_fs); }}", vals.join(", ")));
        }
        if !decl.invariants.is_empty() {
            self.emit(&format!("mz_recheck({t}, {site});"));
        }
        CV { c: t, k: K::Own }
    }

    /// Evaluate arguments in written order and return them (taken) in field order.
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
                    self.emit(&format!("mz_drop({old});"));
                }
            }
        }
        slots.into_iter().map(|s| s.unwrap_or_else(|| "MZ_UNIT".into())).collect()
    }

    fn construct_variant(&mut self, e: &'a Expr, enum_name: &str, variant: &str, args: &'a [Arg]) -> CV {
        if matches!(enum_name, "Option" | "Result") && !args.is_empty() {
            let x = self.expr(&args[0].value);
            let tx = self.take(&x);
            let t = self.tmp();
            let f = match variant {
                "Err" => "mz_err",
                "Ok" => "mz_ok",
                _ => "mz_some",
            };
            self.emit(&format!("{t} = {f}({tx});"));
            return CV { c: t, k: K::Own };
        }
        let Some(desc) = self.desc(enum_name, variant, e.span) else { return imm("MZ_UNIT") };
        let names = self.variants.get(&(enum_name.to_string(), variant.to_string())).cloned().unwrap_or_default();
        let vals = self.ordered(args, &names);
        if vals.is_empty() {
            return imm(format!("mz_obj(T_VAR, {desc}_v)"));
        }
        let t = self.tmp();
        self.emit(&format!("{{ V mz_fs[] = {{{}}}; {t} = mz_agg(T_VAR, {desc}, mz_fs); }}", vals.join(", ")));
        CV { c: t, k: K::Own }
    }

    fn field(&mut self, e: &'a Expr, recv: &'a Expr, name: &str) -> CV {
        match self.res(e.id) {
            Some(Res::FloatPi) => return imm(format!("mz_fbits(0x{:016x}ULL)", std::f64::consts::PI.to_bits())),
            Some(Res::FloatE) => return imm(format!("mz_fbits(0x{:016x}ULL)", std::f64::consts::E.to_bits())),
            Some(Res::IntLimit { kind, max }) => {
                let (lo, hi) = kind.map_or((i128::from(i64::MIN), i128::from(i64::MAX)), |k| (k.min(), k.max()));
                let v = if *max { hi } else { lo };
                return imm(if kind.is_some() { int_bits(*kind, v) } else { format!("mz_int({})", int_lit(v as i64)) });
            }
            Some(Res::Unwrap) => return self.expr(recv),
            Some(Res::Builtin(b)) if b == "sys_foreign" => return imm("MZ_UNIT"),
            Some(Res::Builtin(b)) if b == "sys_net" && self.wasm => return self.wasm_unsup("M1205", e.span, "networking (WASI preview1 cannot open sockets)"),
            Some(Res::Builtin(b)) if b == "sys_net" => {
                let t = self.tmp();
                self.emit(&format!("{t} = mz_net_sys();"));
                return CV { c: t, k: K::Own };
            }
            Some(Res::Builtin(b)) if matches!(b.as_str(), "sys_stdin" | "sys_clock" | "sys_rng" | "sys_random" | "sys_env" | "sys_process" | "sys_signals") => {
                if self.wasm {
                    return self.wasm_unsup("M1004", e.span, &format!("the capability `sys.{}`", &b[4..]));
                }
                if cfg!(windows) && matches!(b.as_str(), "sys_stdin" | "sys_process") {
                    return self.unsup("M1004", e.span, &format!("the capability `sys.{}`", &b[4..]));
                }
                let t = self.tmp();
                self.emit(&format!("{t} = mz_{b}();"));
                return CV { c: t, k: K::Own };
            }
            Some(Res::Builtin(b)) if b.starts_with("sys_") => return self.unsup("M1004", e.span, &format!("the capability `sys.{}`", &b[4..])),
            Some(Res::Builtin(b)) => {
                let v = self.expr(recv);
                let t = self.tmp();
                let site = self.site(e.span);
                self.emit(&format!("{t} = mz_prop({}, {}, {site});", cstr(b), v.c));
                self.rel(&v);
                return self.result(e, t);
            }
            Some(Res::Method { self_ty, trait_name, trait_args, name, targs }) => {
                let st = self.ty_now(self_ty);
                if let Ty::Dyn(tr) = &st {
                    return self.dyn_fn_value(e, &tr.name, name);
                }
                let trait_args: Vec<Ty> = trait_args.iter().map(|t| self.ty_now(t)).collect();
                let Some(d) = self.find_impl(&st, trait_name, &trait_args, name) else {
                    return self.unsup("M1009", e.span, &format!("the method `{name}` for `{st}`"));
                };
                let targs: Vec<Ty> = targs.iter().map(|t| self.ty_now(t)).collect();
                let tyenv = self.generic_env(d, &targs, Some(&st), &trait_args);
                let c = self.inst(d, tyenv);
                return self.fn_value(d, &c);
            }
            Some(Res::Variant { enum_name, variant }) => return self.nullary(enum_name, variant, e.span),
            Some(r @ (Res::Check { .. } | Res::Parse { .. } | Res::From)) => return self.static_value(r, e.span),
            _ => {}
        }
        let v = self.expr(recv);
        let site = self.site(e.span);
        let access = match name.parse::<usize>() {
            Ok(i) => format!("mz_tup({}, {i}, {site})", v.c),
            Err(_) => match self.field_pos(self.ety(recv).as_ref(), name) {
                Some(i) => format!("AGG({})->f[{i}]", v.c),
                None => format!("mz_field({}, {}, {site})", v.c, self.fid(name)),
            },
        };
        let access = Self::retag(self.sty(e).as_ref(), access);
        self.borrow_from(e, v, access)
    }
}

#[cfg(test)]
mod mark_tests {
    #[test]
    fn a_mark_counts_after_the_defines_of_the_command_line() {
        assert!(super::uses_tls(&format!("#define MZ_SCHED_DEFAULT 0\n{}int x;\n", super::TLS_MARK)));
        assert!(!super::uses_tls("int x;\n"));
    }
}
