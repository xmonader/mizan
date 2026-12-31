//! Calling `foreign "C"` functions from the interpreter: the library is opened with `dlopen`,
//! the symbol found with `dlsym`, and the call goes through one of three fixed trampolines.
//!
//! On the SysV x86-64 ABI (and AAPCS64), integer/pointer arguments and floating arguments are
//! assigned to two independent register sequences in order, and the integer arguments that do
//! not fit in registers go on the stack in order, one 8-byte slot each. So any non-variadic
//! signature with at most 12 integer-class and 8 floating arguments can be called as
//! `fn(i64 x 12, f64 x 8)`: what is unused is ignored by the callee. A `float` is passed as a
//! `double` register whose low 32 bits are its bits. The return value is read from the integer
//! or the floating register. Variadic C functions are not supported.
// Where the trampolines are not built (see `call`), some of what they use is unused.
#![cfg_attr(not(all(unix, any(target_arch = "x86_64", target_arch = "aarch64"))), allow(unused_imports, dead_code))]
use crate::value::{none, some, string, Value};
use mizan_check::ffi::{CType, MAX_FLOAT_PARAMS, MAX_INT_PARAMS};
use mizan_check::names::plain;
use mizan_syntax::ast::{CSource, FnDecl};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};

#[cfg(unix)]
extern "C" {
    fn dlopen(file: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, sym: *const c_char) -> *mut c_void;
}

// Without `dlopen` (Windows) no library can be opened; `symbol` reports that.
#[cfg(not(unix))]
unsafe fn dlopen(_file: *const c_char, _flags: c_int) -> *mut c_void {
    std::ptr::null_mut()
}
#[cfg(not(unix))]
unsafe fn dlsym(_handle: *mut c_void, _sym: *const c_char) -> *mut c_void {
    std::ptr::null_mut()
}

const RTLD_NOW: c_int = 2;

thread_local! {
    static SYMS: RefCell<HashMap<(String, String), usize>> = RefCell::new(HashMap::new());
}

fn open(lib: &str) -> *mut c_void {
    let mut names: Vec<String> = Vec::new();
    if lib.contains('/') || lib.contains(".so") || lib.contains(".dylib") {
        names.push(lib.to_string());
    } else if cfg!(target_os = "macos") {
        names.push(format!("lib{lib}.dylib"));
    } else {
        names.push(format!("lib{lib}.so"));
        for v in ["6", "1", "0", "2", "3"] {
            names.push(format!("lib{lib}.so.{v}"));
        }
    }
    for n in names {
        let c = CString::new(n).unwrap_or_default();
        // SAFETY: dlopen with a valid NUL-terminated name.
        let h = unsafe { dlopen(c.as_ptr(), RTLD_NOW) };
        if !h.is_null() {
            return h;
        }
    }
    std::ptr::null_mut()
}

fn symbol(lib: &str, name: &str) -> Result<usize, String> {
    let key = (lib.to_string(), name.to_string());
    if let Some(a) = SYMS.with(|s| s.borrow().get(&key).copied()) {
        return Ok(a);
    }
    if cfg!(not(unix)) {
        return Err(format!("cannot load the C library `{lib}`: foreign calls in the interpreter need a Unix system (dlopen)"));
    }
    let sym = CString::new(name).map_err(|_| format!("bad symbol name `{name}`"))?;
    let mut h = open(lib);
    if h.is_null() {
        // The library may already be part of the process (libc, libm).
        // SAFETY: dlopen(NULL) returns the main program handle.
        h = unsafe { dlopen(std::ptr::null(), RTLD_NOW) };
        if h.is_null() {
            return Err(format!("cannot load the C library `{lib}` (tried lib{lib}.so)"));
        }
    }
    // SAFETY: valid handle and symbol name.
    let a = unsafe { dlsym(h, sym.as_ptr()) } as usize;
    if a == 0 {
        if open(lib).is_null() {
            return Err(format!("cannot load the C library `{lib}`, and the program has no symbol `{name}`"));
        }
        return Err(format!("the C library `{lib}` has no symbol `{name}`"));
    }
    SYMS.with(|s| s.borrow_mut().insert(key, a));
    Ok(a)
}

type Regs = unsafe extern "C" fn(i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, f64, f64, f64, f64, f64, f64, f64, f64) -> i64;
type RegsF32 = unsafe extern "C" fn(i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, f64, f64, f64, f64, f64, f64, f64, f64) -> f32;
type RegsF64 = unsafe extern "C" fn(i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, f64, f64, f64, f64, f64, f64, f64, f64) -> f64;
// For variadic functions, by the number of integer parameters before the `...`.
type Var1 = unsafe extern "C" fn(i64, ...) -> i64;
type Var2 = unsafe extern "C" fn(i64, i64, ...) -> i64;
type Var3 = unsafe extern "C" fn(i64, i64, i64, ...) -> i64;
type Var4 = unsafe extern "C" fn(i64, i64, i64, i64, ...) -> i64;
type Var5 = unsafe extern "C" fn(i64, i64, i64, i64, i64, ...) -> i64;
type Var6 = unsafe extern "C" fn(i64, i64, i64, i64, i64, i64, ...) -> i64;

/// A panic unless `v` fits in the C integer type `k`; `length` for a `len(x)` parameter.
fn range_check(k: CType, v: i64, who: &str, length: bool) -> Result<(), String> {
    let why = match k {
        CType::Int if i32::try_from(v).is_err() => "which does not fit in a CInt (32 bits)",
        CType::UInt if u32::try_from(v).is_err() => "which does not fit in a CUInt (32 bits, not negative)",
        CType::Char if !(-128..=255).contains(&v) => "which does not fit in a CChar (one byte)",
        CType::Size if v < 0 => "but a CSize cannot be negative",
        CType::Sized(ik) if length && !ik.contains(i128::from(v)) => "which does not fit in the C length type",
        _ => return Ok(()),
    };
    Err(format!("{who} is {v}, {why}"))
}

/// The Mizan value of what C returned or wrote: `bits` is the register or the memory.
fn result<'a>(k: CType, bits: i64, what: &str) -> Result<Value<'a>, String> {
    Ok(match k {
        CType::Int => Value::Int(i64::from(bits as i32)),
        CType::UInt => Value::Int(i64::from(bits as u32)),
        CType::Char => Value::Int(i64::from(bits as u8)),
        CType::Float => Value::Float(f64::from(f32::from_bits(bits as u32))),
        CType::Double => Value::Float(f64::from_bits(bits as u64)),
        // Only the low bits are defined: read them at the width.
        CType::Sized(k) => crate::value::sized(k, k.wrap(i128::from(bits))),
        CType::Long | CType::Ptr => Value::Int(bits),
        CType::Size => {
            if bits < 0 {
                return Err(format!("{what} returned a CSize too large for Int"));
            }
            Value::Int(bits)
        }
        CType::Str { nullable } => {
            if bits == 0 {
                return if nullable { Ok(none()) } else { Err(format!("{what} returned a null CStr")) };
            }
            // SAFETY: a non-null CStr result is a NUL-terminated string owned by C.
            let s = unsafe { CStr::from_ptr(bits as usize as *const c_char) };
            let s = s.to_str().map_err(|_| format!("{what} returned a CStr that is not valid UTF-8"))?;
            if nullable { some(string(s)) } else { string(s) }
        }
        CType::Buf { .. } | CType::Unit => Value::Unit,
    })
}

/// `p.copy_bytes(n)` and `p.copy_cstr()`: a copy of memory that C owns, for trusted modules.
pub fn copy<'a>(p: &Value<'a>, len: Option<&Value<'a>>, cstr: bool) -> Result<Value<'a>, String> {
    let at = match p {
        Value::Int(a) => *a as usize as *const u8,
        _ => return Err("internal error: not a pointer".into()),
    };
    let n = match len {
        _ if cstr && at.is_null() => return Err("`copy_cstr` of a null pointer".into()),
        // SAFETY: the trusted module says that `p` is a NUL-terminated string.
        _ if cstr => unsafe { CStr::from_ptr(at.cast()) }.to_bytes().len(),
        Some(Value::Int(n)) => match usize::try_from(*n) {
            Err(_) => return Err(format!("`copy_bytes` of {n} bytes: a length cannot be negative")),
            Ok(n) if n > 0 && at.is_null() => return Err("`copy_bytes` of a null pointer".into()),
            Ok(n) => n,
        },
        _ => return Err("internal error: `copy_bytes` without a length".into()),
    };
    // SAFETY: the trusted module says that `p` points to at least `n` bytes.
    let v = if n == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(at, n) }.to_vec() };
    Ok(Value::Bytes(std::rc::Rc::new(v)))
}

/// Call the foreign function `d` with Mizan arguments `args`; errors become panics.
pub fn call<'a>(d: &FnDecl, args: &[Value<'a>]) -> Result<Value<'a>, String> {
    let name = plain(&d.name);
    let bad_sig = || format!("foreign function `{name}` has a signature the interpreter cannot call");
    let sig = d.cabi.as_deref().ok_or_else(bad_sig)?;
    let lib = d.foreign.as_deref().unwrap_or("c");
    let addr = symbol(lib, d.c_symbol())?;
    let mut ints = [0i64; MAX_INT_PARAMS];
    let mut flts = [0f64; MAX_FLOAT_PARAMS];
    let (mut ni, mut nf) = (0, 0);
    let mut keep: Vec<CString> = Vec::new();
    // What C writes through `out` parameters: 8 zeroed bytes each, with its type and name.
    let mut outs: Vec<(CType, Box<std::cell::UnsafeCell<i64>>, &str)> = Vec::new();
    // The integer registers taken before the `...` of a variadic function.
    let mut fixed = 0;
    for (at, p) in sig.params.iter().enumerate() {
        if sig.variadic == Some(at) {
            fixed = ni;
        }
        let k = CType::of(Some(&p.ty)).ok_or_else(bad_sig)?;
        let bits = match p.source {
            CSource::Out => {
                let slot = Box::new(std::cell::UnsafeCell::new(0i64));
                let at = slot.get() as i64;
                outs.push((k, slot, &p.name));
                at
            }
            CSource::Len(x) => {
                let v = args.get(x).ok_or_else(bad_sig)?;
                let v = match v {
                    Value::Variant(o) => o.fields.first().map(|f| &f.1),
                    v => Some(v),
                };
                let n = match v {
                    Some(Value::Str(s)) => s.len() as i64,
                    Some(Value::Bytes(b)) => b.len() as i64,
                    _ => 0,
                };
                let of = sig.params.iter().find(|q| q.source == CSource::Arg(x)).ok_or_else(bad_sig)?;
                range_check(k, n, &format!("the length of argument `{}` of foreign function `{name}`", of.name), true)?;
                n
            }
            CSource::Arg(x) => {
                let v = args.get(x).ok_or_else(bad_sig)?;
                let who = format!("argument `{}` of foreign function `{name}`", p.name);
                let v = match (k, v) {
                    (CType::Str { nullable: true } | CType::Buf { nullable: true, .. }, Value::Variant(o)) => o.fields.first().map(|f| &f.1),
                    _ => Some(v),
                };
                match (k, v) {
                    (_, None) => 0,
                    (CType::Float | CType::Double, Some(Value::Float(f))) => {
                        // There the arguments after `...` are all on the stack, in order, which
                        // the trampoline does for integers only.
                        if cfg!(all(target_os = "macos", target_arch = "aarch64")) && sig.variadic.is_some_and(|v| at >= v) {
                            return Err(format!("foreign function `{name}`: the interpreter on macOS AArch64 passes no `double` after `...`; build the program instead"));
                        }
                        flts[nf] = if k == CType::Float { f64::from_bits(u64::from((*f as f32).to_bits())) } else { *f };
                        nf += 1;
                        continue;
                    }
                    (CType::Ptr, Some(Value::Int(i))) => *i,
                    (_, Some(Value::Int(i))) if k.is_integer() => {
                        range_check(k, *i, &who, false)?;
                        *i
                    }
                    // The register holds the value extended to 64 bits, as the C ABI expects.
                    (CType::Sized(_), Some(Value::Sized(_, b))) => *b,
                    (CType::Str { .. }, Some(Value::Str(s))) => {
                        let c = CString::new(s.as_bytes()).map_err(|_| format!("{who} contains a NUL byte, so it cannot be passed as a CStr"))?;
                        let at = c.as_ptr() as i64;
                        keep.push(c);
                        at
                    }
                    // Non-null also when empty; `args` owns the contents for the whole call.
                    (CType::Buf { text: true, .. }, Some(Value::Str(s))) => s.as_ptr() as i64,
                    (CType::Buf { text: false, .. }, Some(Value::Bytes(b))) => b.as_ptr() as i64,
                    _ => return Err(format!("{who} has the wrong value")),
                }
            }
        };
        // macOS on AArch64 packs narrow stack arguments, which the trampoline cannot do.
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) && sig.variadic.is_none() && ni >= 8 && !matches!(k, CType::Long | CType::Size | CType::Ptr | CType::Str { .. } | CType::Buf { .. }) && p.source != CSource::Out {
            return Err(format!("foreign function `{name}`: the interpreter on macOS AArch64 passes only 64-bit values after the eighth argument; build the program instead"));
        }
        ints[ni] = bits;
        ni += 1;
    }
    if sig.variadic == Some(sig.params.len()) {
        fixed = ni;
    }
    let rk = CType::of(sig.ret.as_ref()).ok_or_else(bad_sig)?;
    let (i, f) = (ints, flts);
    // The trampolines rely on the SysV x86-64 and AAPCS64 argument assignment; the Windows x64
    // convention numbers integer and `double` registers together, so it is not supported.
    #[cfg(not(all(unix, any(target_arch = "x86_64", target_arch = "aarch64"))))]
    {
        let _ = (addr, i, f, fixed, rk, keep, outs);
        Err("foreign calls in the interpreter are only supported on Unix systems on x86-64 and AArch64".into())
    }
    #[cfg(all(unix, any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        macro_rules! go {
            ($t:ty) => {{
                let fp: $t = std::mem::transmute::<usize, $t>(addr);
                fp(i[0], i[1], i[2], i[3], i[4], i[5], i[6], i[7], i[8], i[9], i[10], i[11], f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7])
            }};
        }
        // SAFETY: the symbol was declared by a trusted module with this C signature; the
        // trampoline passes every argument register, which the callee reads by position.
        let r = unsafe {
            match rk {
                _ if sig.variadic.is_some() => match fixed {
                    1 => go!(Var1),
                    2 => go!(Var2),
                    3 => go!(Var3),
                    4 => go!(Var4),
                    5 => go!(Var5),
                    6 => go!(Var6),
                    _ => return Err(bad_sig()),
                },
                CType::Float => i64::from(go!(RegsF32).to_bits()),
                CType::Double => go!(RegsF64).to_bits() as i64,
                _ => go!(Regs),
            }
        };
        drop(keep);
        let mut results = Vec::new();
        if rk != CType::Unit {
            results.push(result(rk, r, &format!("foreign function `{name}`"))?);
        }
        for (k, slot, p) in outs {
            results.push(result(k, slot.into_inner(), &format!("`out` parameter `{p}` of foreign function `{name}`"))?);
        }
        Ok(match results.len() {
            0 => Value::Unit,
            1 => results.pop().unwrap_or(Value::Unit),
            _ => Value::Tuple(results.into()),
        })
    }
}
