//! The cryptographic primitives TLS 1.3 needs, written for this crate and checked against
//! published test vectors (see `tests/vectors.rs` and docs/tls.md). Not independently audited.
// Limb arithmetic reads best with explicit indices.
#![allow(clippy::needless_range_loop, clippy::wrong_self_convention, clippy::len_without_is_empty)]
pub mod aead;
pub mod aes;
pub mod bignum;
pub mod chacha;
pub mod ct;
pub mod ec;
pub mod ed25519;
pub mod field;
pub mod random;
pub mod rsa;
pub mod rsagen;
pub mod sha2;
pub mod x25519;
