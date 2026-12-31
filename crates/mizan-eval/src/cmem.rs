//! The memory of the `struct`s of `foreign` blocks (docs/ffi.md): a block of zeroed memory laid
//! out as C does it, followed by the buffers that its pointer fields own, and the reads and
//! writes of the generated accessors. The C backend does the same in `cffi.rs`.
use crate::value::Value;
use mizan_check::ffi::{layout, scalar_size, CType, Layout};
use mizan_check::names::plain;
use mizan_syntax::ast::{CStruct, MemKind};
use std::alloc::{alloc_zeroed, dealloc, Layout as Alloc};
use std::ffi::{c_long, c_void};

pub(crate) fn host_layout(s: &CStruct) -> Layout {
    layout(s, std::mem::size_of::<c_long>() as u64, std::mem::size_of::<*const c_void>() as u64)
}

/// Memory is aligned for any C type.
const ALIGN: usize = 16;

/// Where the (pointer, length) of each field's buffer is, after the struct itself.
fn owned_at(l: &Layout) -> usize {
    (l.size as usize).next_multiple_of(ALIGN)
}

fn block(l: &Layout) -> Alloc {
    let n = owned_at(l) + l.fields.len() * 16;
    Alloc::from_size_align(n.max(1), ALIGN).expect("the size of a struct")
}

/// `n` zeroed bytes, or null when there is no memory for them.
fn zeroed(n: usize) -> *mut u8 {
    match Alloc::from_size_align(n.max(1), ALIGN) {
        // SAFETY: the size is not zero.
        Ok(a) => unsafe { alloc_zeroed(a) },
        Err(_) => std::ptr::null_mut(),
    }
}

/// # Safety
/// `p` came from `zeroed(n)`.
unsafe fn free(p: *mut u8, n: usize) {
    if !p.is_null() {
        if let Ok(a) = Alloc::from_size_align(n.max(1), ALIGN) {
            // SAFETY: the same size and alignment as at allocation.
            unsafe { dealloc(p, a) }
        }
    }
}

/// The buffer that field `i` of the block at `p` owns.
unsafe fn owned(p: *mut u8, l: &Layout, i: usize) -> *mut (usize, usize) {
    // SAFETY: the block has one pair for each field after the struct.
    unsafe { p.add(owned_at(l) + i * 16).cast() }
}

/// The `n` low bytes of `bits`, written at `at` (little-endian, as every target of the
/// interpreter is).
unsafe fn write(at: *mut u8, bits: i64, n: usize) {
    // SAFETY: the caller's `at` has room for `n` <= 8 bytes.
    unsafe { std::ptr::copy_nonoverlapping(bits.to_le_bytes().as_ptr(), at, n) }
}

unsafe fn read(at: *const u8, n: usize) -> i64 {
    let mut b = [0u8; 8];
    // SAFETY: the caller's `at` has `n` <= 8 bytes.
    unsafe { std::ptr::copy_nonoverlapping(at, b.as_mut_ptr(), n) };
    i64::from_le_bytes(b)
}

/// One operation on the struct `s`. `args` are those of the generated foreign function: the
/// pointer, then an index for an array field, then the value.
pub(crate) fn operate<'a>(s: &CStruct, kind: MemKind, args: &[Value<'a>]) -> Result<Value<'a>, String> {
    let l = host_layout(s);
    let name = plain(&s.name);
    if kind == MemKind::Size {
        return Ok(Value::Int(l.size as i64));
    }
    if kind == MemKind::New {
        let p = zeroed(block(&l).size());
        if p.is_null() {
            return Err(format!("out of memory for a `{name}`"));
        }
        return Ok(Value::Int(p as i64));
    }
    let p = match args.first() {
        Some(Value::Int(p)) => *p as usize as *mut u8,
        _ => return Err("internal error: not a pointer".into()),
    };
    let int = |i: usize| match args.get(i) {
        Some(Value::Int(n)) => Ok(*n),
        _ => Err("internal error: not a number".to_string()),
    };
    if kind == MemKind::Free {
        if !p.is_null() {
            for i in 0..l.fields.len() {
                // SAFETY: `p` is a block of `New`, and each pair is empty or a buffer of `zeroed`.
                unsafe {
                    let (b, n) = *owned(p, &l, i);
                    free(b as *mut u8, n);
                }
            }
            // SAFETY: allocated by `New` with this layout.
            unsafe { dealloc(p, block(&l)) };
        }
        return Ok(Value::Unit);
    }
    let (MemKind::Get(i) | MemKind::Set(i) | MemKind::Addr(i) | MemKind::SetBytes(i) | MemKind::SetBuffer(i) | MemKind::Buffer(i)) = kind else {
        return Err("internal error: not a memory operation".into());
    };
    let f = &s.fields[i];
    let what = format!("`{name}.{}`", f.name);
    if p.is_null() {
        return Err(format!("{what} of a null pointer"));
    }
    let (mut at, size) = l.fields[i];
    let mut next = 1;
    if let Some(len) = f.len {
        let at_index = int(1)?;
        if at_index < 0 || at_index as u64 >= len {
            return Err(format!("index {at_index} out of bounds for {what} (length {len})"));
        }
        at += at_index as u64 * size;
        next = 2;
    }
    // SAFETY: the trusted module says that `p` points to a struct with this layout, and the index
    // was checked against the length of the field.
    let field = unsafe { p.add(at as usize) };
    let ptr = std::mem::size_of::<*const c_void>();
    Ok(match kind {
        MemKind::Addr(_) => Value::Int(field as i64),
        MemKind::Get(_) => {
            let k = CType::of(Some(&f.ty)).ok_or("internal error: a field without a C type")?;
            let n = scalar_size(k, std::mem::size_of::<c_long>() as u64, ptr as u64) as usize;
            // SAFETY: as above.
            let mut bits = unsafe { read(field, n) };
            // A `long` of 4 bytes is sign-extended.
            if k == CType::Long && n == 4 {
                bits = i64::from(bits as i32);
            }
            return crate::ffi::result(k, bits, &what);
        }
        MemKind::Set(_) => {
            let k = CType::of(Some(&f.ty)).ok_or("internal error: a field without a C type")?;
            let n = scalar_size(k, std::mem::size_of::<c_long>() as u64, ptr as u64) as usize;
            let bits = crate::ffi::argument(k, args.get(next).ok_or("internal error: no value")?, &format!("the value for {what}"))?;
            // SAFETY: as above.
            unsafe { write(field, bits, n) };
            Value::Unit
        }
        MemKind::SetBytes(_) | MemKind::SetBuffer(_) => {
            let bytes = match args.get(1) {
                Some(Value::Bytes(b)) => Some(b),
                _ => None,
            };
            let n = match bytes {
                Some(b) => b.len(),
                None => usize::try_from(int(1)?).map_err(|_| format!("a buffer for {what} cannot have {} bytes", int(1).unwrap_or(0)))?,
            };
            let new = zeroed(n);
            if new.is_null() {
                return Err(format!("out of memory for a buffer of {n} bytes for {what}"));
            }
            // SAFETY: `new` has `n` bytes; the pair is empty or the field's old buffer.
            unsafe {
                if let Some(b) = bytes {
                    std::ptr::copy_nonoverlapping(b.as_ptr(), new, n);
                }
                let slot = owned(p, &l, i);
                let (old, len) = *slot;
                free(old as *mut u8, len);
                *slot = (new as usize, n);
                write(field, new as i64, ptr);
            }
            Value::Unit
        }
        MemKind::Buffer(_) => {
            let n = int(1)?;
            // SAFETY: `p` is a block of `New`: only the methods of its owner ask for a buffer.
            let (b, len) = unsafe { *owned(p, &l, i) };
            if n < 0 || n as u64 > len as u64 {
                return Err(format!("`{name}.{}_bytes` asks for {n} bytes, but the buffer that the struct owns for it has {len}", f.name));
            }
            Value::Int(b as i64)
        }
        _ => return Err("internal error: not a memory operation".into()),
    })
}
