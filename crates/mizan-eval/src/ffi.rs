//! Calling `foreign "C"` functions from the interpreter: the library is opened with `dlopen`,
//! the symbol found with `dlsym`, and the call goes through one of two fixed trampolines.
//!
//! On the SysV x86-64 ABI (and AAPCS64), integer/pointer arguments and `double` arguments are
//! assigned to two independent register sequences in order (rdi..r9 and xmm0..xmm7), so any
//! non-variadic signature with at most 6 integer-class and 8 `double` arguments can be called
//! as `fn(i64 x 6, f64 x 8)`: unused registers are ignored by the callee. The return value is
//! read from rax (integer class) or xmm0 (`double`). Variadic C functions are not supported.
// Where the trampolines are not built (see `call`), some of what they use is unused.
#![cfg_attr(not(all(unix, any(target_arch = "x86_64", target_arch = "aarch64"))), allow(unused_imports, dead_code))]
use crate::value::Value;
use mizan_check::IntKind;
use mizan_syntax::ast::{FnDecl, TypeExpr, TypeKind};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::rc::Rc;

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
/// Integer-class argument registers.
pub const MAX_INT_ARGS: usize = 6;
/// `double` argument registers.
pub const MAX_FLOAT_ARGS: usize = 8;

thread_local! {
    static SYMS: RefCell<HashMap<(String, String), usize>> = RefCell::new(HashMap::new());
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CKind {
    Int,
    /// A fixed-width C integer (`int8_t` .. `uint64_t`) for a sized integer type.
    Sized(IntKind),
    Long,
    Size,
    Double,
    Str,
    Ptr,
    Unit,
}

/// The C kind of a foreign parameter or result type.
pub fn kind(t: Option<&TypeExpr>) -> Option<CKind> {
    let Some(t) = t else { return Some(CKind::Unit) };
    match &t.kind {
        TypeKind::Tuple(ts) if ts.is_empty() => Some(CKind::Unit),
        TypeKind::Named(n, _) => match n.as_str() {
            "CInt" => Some(CKind::Int),
            "CLong" => Some(CKind::Long),
            "CSize" => Some(CKind::Size),
            "CDouble" => Some(CKind::Double),
            "CStr" => Some(CKind::Str),
            "Ptr" => Some(CKind::Ptr),
            "Unit" => Some(CKind::Unit),
            s => IntKind::from_name(s).map(CKind::Sized),
        },
        _ => None,
    }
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
        return Err(format!("the C library `{lib}` has no symbol `{name}`"));
    }
    SYMS.with(|s| s.borrow_mut().insert(key, a));
    Ok(a)
}

/// Check that `d`'s signature is one the trampolines support; the error is shown as M0129.
pub fn check_sig(d: &FnDecl) -> Result<(Vec<CKind>, CKind), String> {
    let mut ks = Vec::new();
    for p in &d.params {
        match kind(p.ty.as_ref()) {
            Some(CKind::Unit) | None => return Err(format!("parameter `{}` of foreign function `{}` must be CInt, CLong, CSize, CDouble, CStr, Ptr[T] or a sized integer", p.name, d.name)),
            Some(k) => ks.push(k),
        }
        if p.inout && !matches!(ks.last(), Some(CKind::Ptr | CKind::Long)) {
            return Err(format!("parameter `{}` of foreign function `{}` cannot be `inout` (only Ptr[T] and CLong)", p.name, d.name));
        }
    }
    let Some(r) = kind(d.ret.as_ref()) else { return Err(format!("foreign function `{}` must return CInt, CLong, CSize, CDouble, CStr, Ptr[T], a sized integer or Unit", d.name)) };
    let ni = ks.iter().filter(|k| **k != CKind::Double).count();
    let nf = ks.len() - ni;
    if ni > MAX_INT_ARGS || nf > MAX_FLOAT_ARGS {
        return Err(format!("foreign function `{}` takes {ni} integer/pointer and {nf} double argument(s); at most {MAX_INT_ARGS} and {MAX_FLOAT_ARGS} are supported", d.name));
    }
    Ok((ks, r))
}

type FnI = unsafe extern "C" fn(i64, i64, i64, i64, i64, i64, f64, f64, f64, f64, f64, f64, f64, f64) -> i64;
type FnF = unsafe extern "C" fn(i64, i64, i64, i64, i64, i64, f64, f64, f64, f64, f64, f64, f64, f64) -> f64;

/// Call the foreign function `d` with Mizan arguments `args`; errors become panics. Returns
/// the result and, for each `inout` (out-argument) parameter, its index and new value.
pub fn call<'a>(d: &FnDecl, args: &[Value<'a>]) -> Result<(Value<'a>, Vec<(usize, Value<'a>)>), String> {
    let (ks, rk) = check_sig(d)?;
    let lib = d.foreign.as_deref().unwrap_or("c");
    let addr = symbol(lib, d.symbol.as_deref().unwrap_or(&d.name))?;
    let mut ints = [0i64; MAX_INT_ARGS];
    let mut flts = [0f64; MAX_FLOAT_ARGS];
    let (mut ni, mut nf) = (0, 0);
    let mut keep: Vec<CString> = Vec::new();
    // out-argument cells: C gets each one's address and may store a new value there
    let mut cells: Vec<(usize, Box<i64>)> = Vec::new();
    for (pi, ((p, k), v)) in d.params.iter().zip(&ks).zip(args).enumerate() {
        let bad = || format!("argument `{}` of foreign function `{}` has the wrong value", p.name, d.name);
        if p.inout {
            let Value::Int(x) = v else { return Err(bad()) };
            let cell = Box::new(*x);
            ints[ni] = &*cell as *const i64 as i64;
            cells.push((pi, cell));
            ni += 1;
            continue;
        }
        match (k, v) {
            (CKind::Double, Value::Float(f)) => {
                flts[nf] = *f;
                nf += 1;
                continue;
            }
            (CKind::Int, Value::Int(i)) => {
                if i32::try_from(*i).is_err() {
                    return Err(format!("argument `{}` of foreign function `{}` is {i}, which does not fit in a CInt (32 bits)", p.name, d.name));
                }
                ints[ni] = *i;
            }
            (CKind::Size, Value::Int(i)) => {
                if *i < 0 {
                    return Err(format!("argument `{}` of foreign function `{}` is {i}, but a CSize cannot be negative", p.name, d.name));
                }
                ints[ni] = *i;
            }
            (CKind::Long | CKind::Ptr, Value::Int(i)) => ints[ni] = *i,
            // The register holds the value extended to 64 bits, as the C ABI expects.
            (CKind::Sized(_), Value::Sized(_, b)) => ints[ni] = *b,
            (CKind::Str, Value::Str(s)) => {
                let c = CString::new(s.as_bytes()).map_err(|_| format!("argument `{}` of foreign function `{}` contains a NUL byte, so it cannot be passed as a CStr", p.name, d.name))?;
                ints[ni] = c.as_ptr() as i64;
                keep.push(c);
            }
            _ => return Err(bad()),
        }
        ni += 1;
    }
    let (i, f) = (ints, flts);
    // The trampolines rely on the SysV x86-64 and AAPCS64 register assignment; the Windows x64
    // convention numbers integer and `double` registers together, so it is not supported.
    #[cfg(not(all(unix, any(target_arch = "x86_64", target_arch = "aarch64"))))]
    {
        let _ = (addr, i, f, rk, keep, cells);
        Err("foreign calls in the interpreter are only supported on Unix systems on x86-64 and AArch64".into())
    }
    #[cfg(all(unix, any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        // SAFETY: the symbol was declared by a trusted module with this C signature; the
        // trampoline passes every argument register, which the callee reads by position.
        let r = unsafe {
            if rk == CKind::Double {
                let fp: FnF = std::mem::transmute::<usize, FnF>(addr);
                let x = fp(i[0], i[1], i[2], i[3], i[4], i[5], f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7]);
                return Ok((Value::Float(x), cells.into_iter().map(|(pi, c)| (pi, Value::Int(*c))).collect()));
            }
            let fp: FnI = std::mem::transmute::<usize, FnI>(addr);
            fp(i[0], i[1], i[2], i[3], i[4], i[5], f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7])
        };
        drop(keep);
        let outs = cells.into_iter().map(|(pi, c)| (pi, Value::Int(*c))).collect();
        let v = match rk {
            CKind::Int => Value::Int(r as i32 as i64),
            // Only the low bits of the result register are defined: read them at the width.
            CKind::Sized(k) => crate::value::sized(k, k.wrap(i128::from(r))),
            CKind::Long | CKind::Ptr => Value::Int(r),
            CKind::Size => {
                if r < 0 {
                    return Err(format!("foreign function `{}` returned a CSize too large for Int", d.name));
                }
                Value::Int(r)
            }
            CKind::Str => {
                if r == 0 {
                    return Err(format!("foreign function `{}` returned a null CStr", d.name));
                }
                // SAFETY: a non-null CStr result is a NUL-terminated string owned by C.
                let s = unsafe { CStr::from_ptr(r as *const c_char) };
                let s = s.to_str().map_err(|_| format!("foreign function `{}` returned a CStr that is not valid UTF-8", d.name))?;
                Value::Str(Rc::new(s.to_string()))
            }
            CKind::Unit | CKind::Double => Value::Unit,
        };
        Ok((v, outs))
    }
}
