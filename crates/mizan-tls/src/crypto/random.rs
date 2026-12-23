//! Random bytes from the operating system: `/dev/urandom` on Unix systems, `BCryptGenRandom`
//! (the system-preferred generator) on Windows.

/// `n` random bytes. Panics if the system source cannot be read: TLS cannot run without it.
pub fn bytes(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    fill(&mut b).expect("cannot read random bytes from the operating system");
    b
}

pub fn array<const N: usize>() -> [u8; N] {
    let mut a = [0u8; N];
    a.copy_from_slice(&bytes(N));
    a
}

/// Fill `buf` with random bytes from the operating system.
#[cfg(not(windows))]
pub fn fill(buf: &mut [u8]) -> Result<(), String> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(buf)).map_err(|e| format!("cannot read /dev/urandom: {e}"))
}

/// Fill `buf` with random bytes from the operating system.
#[cfg(windows)]
pub fn fill(buf: &mut [u8]) -> Result<(), String> {
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(alg: *mut std::ffi::c_void, buf: *mut u8, len: u32, flags: u32) -> i32;
    }
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 2;
    for chunk in buf.chunks_mut(u32::MAX as usize) {
        // SAFETY: `chunk` is a valid writable buffer of the given length; a null algorithm
        // handle is allowed with BCRYPT_USE_SYSTEM_PREFERRED_RNG.
        let st = unsafe { BCryptGenRandom(std::ptr::null_mut(), chunk.as_mut_ptr(), chunk.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        if st != 0 {
            return Err(format!("BCryptGenRandom failed with status {st:#x}"));
        }
    }
    Ok(())
}
