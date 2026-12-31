//! Callbacks from C into the interpreter (docs/ffi.md). C gets the address of one of a fixed set of
//! functions, which find the closure to run in thread-local state. Like the trampolines of
//! `ffi.rs` this relies on the SysV x86-64 and AAPCS64 conventions: integer and floating
//! parameters arrive in two independent register sequences, so one function that takes the most
//! of each serves every signature.
use crate::interp::{Ctrl, Interp, Panic};
use crate::value::Value;
use mizan_check::ffi::{CType, MAX_CALLBACK_FLOATS, MAX_CALLBACK_INTS};
use mizan_check::names::plain;
use mizan_syntax::ast::CCallback;
use mizan_syntax::Span;
use std::cell::Cell;
use std::sync::{Arc, Mutex};

/// The most callback parameters of one foreign function, and the most kinds of kept callbacks.
pub(crate) const SLOTS: usize = 4;
pub(crate) const KEPT: usize = 8;
/// The functions there are for callbacks that live for a call. Every call takes the next ones, so
/// that one which C kept from an earlier call finds its own place empty and ends the program,
/// instead of running the closure of a later call.
const POOL: usize = 256;

/// A closure and the signature that C calls it with.
#[derive(Clone, Copy)]
pub(crate) struct Active {
    /// The `Interp` that runs the foreign call, type erased (`Interp<'a>`).
    interp: *mut (),
    /// The closure (`Value<'a>`).
    closure: *const (),
    callback: *const CCallback,
    span: Span,
}

thread_local! {
    /// The callbacks of the foreign call in progress on this thread.
    static DURING: [Cell<Option<Active>>; POOL] = const { [const { Cell::new(None) }; POOL] };
    /// Where in `DURING` to look for a free place next.
    static NEXT: Cell<usize> = const { Cell::new(0) };
    /// The interpreter that is inside a foreign call on this thread.
    static CALLER: Cell<Option<(*mut (), Span)>> = const { Cell::new(None) };
}

/// What a kept callback's `void *` points to.
pub(crate) struct Kept<'a> {
    pub closure: Value<'a>,
}

/// The kinds of kept callbacks, in the order of their trampolines, each with the address of the
/// function that gets the `void *` from a parameter (0 when the parameter is the `void *`).
static KINDS: Mutex<Vec<(Arc<CCallback>, usize)>> = Mutex::new(Vec::new());

/// Run the closure with what C passed, and give what C gets back. A panic is left in the
/// interpreter, which raises it when the C function returns: it cannot unwind through C frames.
/// Once there is one, later callbacks return zero without running.
fn run<'a>(it: &mut Interp<'a>, closure: &Value<'a>, c: &CCallback, ints: &[i64; MAX_CALLBACK_INTS], floats: &[f64; MAX_CALLBACK_FLOATS], span: Span) -> i64 {
    if it.callback_panic.is_some() {
        return 0;
    }
    let name = plain(&c.name);
    let fail = |it: &mut Interp<'a>, message: String| {
        it.callback_panic = Some(Ctrl::Panic(Box::new(Panic { message, span, notes: Vec::new() })));
        0
    };
    let state = c.user_data.as_ref().filter(|u| u.0.is_none()).map(|u| u.1.as_str());
    let (mut ni, mut nf) = (0, 0);
    let mut args = Vec::with_capacity(c.params.len());
    for p in &c.params {
        let Some(k) = CType::of(Some(&p.ty)) else { return fail(it, "internal error: a callback parameter".into()) };
        let bits = if k.is_float() {
            nf += 1;
            floats[nf - 1].to_bits() as i64
        } else {
            ni += 1;
            ints[ni - 1]
        };
        if Some(p.name.as_str()) == state {
            continue;
        }
        match crate::ffi::result(k, bits, &format!("parameter `{}` of callback `{name}`: C", p.name)) {
            Ok(v) => args.push(v),
            Err(m) => return fail(it, m),
        }
    }
    let r = match it.call_value(closure, args, span) {
        Ok(v) => v,
        Err(e) => {
            it.callback_panic = Some(e);
            return 0;
        }
    };
    let k = c.ret.as_ref().and_then(|t| CType::of(Some(t))).unwrap_or(CType::Unit);
    if k == CType::Unit {
        return 0;
    }
    match crate::ffi::argument(k, &r, &format!("the result of callback `{name}`")) {
        Ok(bits) => bits,
        Err(m) => fail(it, m),
    }
}

fn lost() -> ! {
    // What the program printed before this, when a foreign call of it is what C is in.
    if let Some((interp, _)) = CALLER.with(Cell::get) {
        // SAFETY: `interp` is the interpreter that is inside a foreign call on this thread.
        unsafe { &mut *interp.cast::<Interp<'_>>() }.flush();
    }
    eprintln!("fatal: C called a callback after the foreign call that passed it had returned, or from another thread; a function that keeps a callback needs `user_data` (docs/ffi.md)");
    std::process::abort()
}

fn during(slot: usize, ints: &[i64; MAX_CALLBACK_INTS], floats: &[f64; MAX_CALLBACK_FLOATS]) -> i64 {
    let Some(a) = DURING.with(|s| s[slot].get()) else { lost() };
    // SAFETY: the slot is set only while the foreign call that `invoke` makes is on the stack of
    // this thread, and the pointers are borrowed for that call; the interpreter does nothing else
    // meanwhile.
    let (it, closure, c) = unsafe { (&mut *a.interp.cast::<Interp<'_>>(), &*a.closure.cast::<Value<'_>>(), &*a.callback) };
    run(it, closure, c, ints, floats, a.span)
}

fn kept(kind: usize, ints: &[i64; MAX_CALLBACK_INTS], floats: &[f64; MAX_CALLBACK_FLOATS]) -> i64 {
    let Some((interp, span)) = CALLER.with(Cell::get) else { lost() };
    let c = KINDS.lock().ok().and_then(|k| k.get(kind).cloned());
    let Some((c, getter)) = c else { lost() };
    let Some((_, x)) = &c.user_data else { lost() };
    let at = c.params.iter().filter(|p| !CType::of(Some(&p.ty)).is_some_and(CType::is_float)).position(|p| p.name == *x);
    let Some(mut state) = at.map(|i| ints[i]) else { lost() };
    // SAFETY: `interp` is the interpreter that is inside a foreign call on this thread.
    let it = unsafe { &mut *interp.cast::<Interp<'_>>() };
    if getter != 0 {
        // SAFETY: the `user_data` function that the trusted module names takes a pointer and
        // returns one.
        state = unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(i64) -> i64>(getter)(state) };
    }
    if state == 0 {
        lost()
    }
    // SAFETY: the `void *` was registered with `keep`, and the resource that owns it lives as long
    // as C may call (the trusted module's promise).
    let k = unsafe { &*(state as usize as *const Kept<'_>) };
    let closure = k.closure.clone();
    run(it, &closure, &c, ints, floats, span)
}

/// The signature of the trampolines: every register that a callback may use.
macro_rules! trampolines {
    ($pick:ident, $pick32:ident, $pick64:ident, $run:ident) => {
        extern "C" fn $pick<const N: usize>(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: f64, h: f64, i: f64, j: f64) -> i64 {
            $run(N, &[a, b, c, d, e, f], &[g, h, i, j])
        }
        extern "C" fn $pick32<const N: usize>(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: f64, h: f64, i: f64, j: f64) -> f32 {
            f32::from_bits($run(N, &[a, b, c, d, e, f], &[g, h, i, j]) as u32)
        }
        extern "C" fn $pick64<const N: usize>(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: f64, h: f64, i: f64, j: f64) -> f64 {
            f64::from_bits($run(N, &[a, b, c, d, e, f], &[g, h, i, j]) as u64)
        }
    };
}
trampolines!(during_int, during_f32, during_f64, during);
trampolines!(kept_int, kept_f32, kept_f64, kept);

fn result_type(c: &CCallback) -> CType {
    c.ret.as_ref().and_then(|t| CType::of(Some(t))).unwrap_or(CType::Unit)
}

macro_rules! address {
    ($k:expr, $n:literal, $int:ident, $f32:ident, $f64:ident) => {
        match $k {
            CType::Float => $f32::<$n> as *const () as usize,
            CType::Double => $f64::<$n> as *const () as usize,
            _ => $int::<$n> as *const () as usize,
        }
    };
}

type Int = extern "C" fn(i64, i64, i64, i64, i64, i64, f64, f64, f64, f64) -> i64;
type F32 = extern "C" fn(i64, i64, i64, i64, i64, i64, f64, f64, f64, f64) -> f32;
type F64 = extern "C" fn(i64, i64, i64, i64, i64, i64, f64, f64, f64, f64) -> f64;

macro_rules! sixteen {
    ($f:ident, $b:literal) => {
        [
            $f::<{ $b }>, $f::<{ $b + 1 }>, $f::<{ $b + 2 }>, $f::<{ $b + 3 }>, $f::<{ $b + 4 }>, $f::<{ $b + 5 }>, $f::<{ $b + 6 }>, $f::<{ $b + 7 }>,
            $f::<{ $b + 8 }>, $f::<{ $b + 9 }>, $f::<{ $b + 10 }>, $f::<{ $b + 11 }>, $f::<{ $b + 12 }>, $f::<{ $b + 13 }>, $f::<{ $b + 14 }>, $f::<{ $b + 15 }>,
        ]
    };
}
macro_rules! pool {
    ($f:ident) => {
        [
            sixteen!($f, 0), sixteen!($f, 16), sixteen!($f, 32), sixteen!($f, 48), sixteen!($f, 64), sixteen!($f, 80), sixteen!($f, 96), sixteen!($f, 112),
            sixteen!($f, 128), sixteen!($f, 144), sixteen!($f, 160), sixteen!($f, 176), sixteen!($f, 192), sixteen!($f, 208), sixteen!($f, 224), sixteen!($f, 240),
        ]
    };
}
static DURING_INT: [[Int; 16]; 16] = pool!(during_int);
static DURING_F32: [[F32; 16]; 16] = pool!(during_f32);
static DURING_F64: [[F64; 16]; 16] = pool!(during_f64);

fn during_address(c: &CCallback, k: usize) -> usize {
    let (row, at) = (k / 16, k % 16);
    match result_type(c) {
        CType::Float => DURING_F32[row][at] as *const () as usize,
        CType::Double => DURING_F64[row][at] as *const () as usize,
        _ => DURING_INT[row][at] as *const () as usize,
    }
}

/// The function that C calls for the kept callback `c`, and its place in `KINDS`.
pub(crate) fn kept_address(c: &Arc<CCallback>, getter: Option<usize>) -> Result<usize, String> {
    let mut kinds = KINDS.lock().map_err(|_| "internal error: the callback table".to_string())?;
    let i = match kinds.iter().position(|(k, _)| k.name == c.name && k.span == c.span) {
        Some(i) => i,
        None => {
            kinds.push((c.clone(), 0));
            kinds.len() - 1
        }
    };
    if let Some(g) = getter {
        kinds[i].1 = g;
    }
    let k = result_type(c);
    Ok(match i {
        0 => address!(k, 0, kept_int, kept_f32, kept_f64),
        1 => address!(k, 1, kept_int, kept_f32, kept_f64),
        2 => address!(k, 2, kept_int, kept_f32, kept_f64),
        3 => address!(k, 3, kept_int, kept_f32, kept_f64),
        4 => address!(k, 4, kept_int, kept_f32, kept_f64),
        5 => address!(k, 5, kept_int, kept_f32, kept_f64),
        6 => address!(k, 6, kept_int, kept_f32, kept_f64),
        7 => address!(k, 7, kept_int, kept_f32, kept_f64),
        _ => return Err(format!("the interpreter keeps callbacks of at most {KEPT} declarations; build the program instead")),
    })
}

/// The state around one foreign call: the closures it passes, which stop being callable when it
/// ends. A callback may itself call C with callbacks: those take other places.
pub(crate) struct Call {
    taken: [Option<usize>; SLOTS],
    caller: Option<(*mut (), Span)>,
}

impl Call {
    pub fn enter(interp: *mut (), span: Span) -> Call {
        Call { taken: [None; SLOTS], caller: CALLER.with(|c| c.replace(Some((interp, span)))) }
    }

    /// The function pointer for the `slot`th callback of this call. `closure` must stay where it
    /// is until the call is over.
    pub fn pass<'a>(&mut self, slot: usize, closure: &Value<'a>, c: &CCallback) -> Result<usize, String> {
        let (interp, span) = CALLER.with(Cell::get).expect("set by `enter`");
        let active = Active { interp, closure: std::ptr::from_ref(closure).cast(), callback: std::ptr::from_ref(c), span };
        let next = NEXT.with(Cell::get);
        let free = DURING.with(|s| (0..POOL).map(|i| (next + i) % POOL).find(|&k| s[k].get().is_none()));
        let Some(k) = free else {
            return Err(format!("more than {POOL} foreign calls with a `{}` callback inside one another", plain(&c.name)));
        };
        NEXT.with(|n| n.set((k + 1) % POOL));
        DURING.with(|s| s[k].set(Some(active)));
        self.taken[slot] = Some(k);
        Ok(during_address(c, k))
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        DURING.with(|s| self.taken.iter().flatten().for_each(|&k| s[k].set(None)));
        CALLER.with(|c| c.set(self.caller));
    }
}
