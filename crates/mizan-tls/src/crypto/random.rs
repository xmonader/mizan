//! Random bytes from the operating system (`/dev/urandom`).
use std::io::Read;

/// `n` random bytes. Panics if the system source cannot be read: TLS cannot run without it.
pub fn bytes(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    let mut f = std::fs::File::open("/dev/urandom").expect("cannot open /dev/urandom");
    f.read_exact(&mut b).expect("cannot read /dev/urandom");
    b
}

pub fn array<const N: usize>() -> [u8; N] {
    let mut a = [0u8; N];
    a.copy_from_slice(&bytes(N));
    a
}
