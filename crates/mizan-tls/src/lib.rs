//! TLS 1.3 for Mizan (docs/tls.md): a client and a server over any byte transport, X.509
//! certificate verification against a set of trust anchors, and the cryptography they need.
//!
//! Everything is written for this crate with the standard library only. It is new code that has
//! not been independently audited.
pub mod client;
pub mod codec;
pub mod crypto;
pub mod der;
pub mod keys;
pub mod kx;
pub mod pem;
pub mod primitives;
pub mod server;
pub mod sigverify;
pub mod tls;
pub mod verify;
pub mod x509;

pub use client::{connect, ClientConfig};
pub use server::{accept, ServerConfig};
pub use tls::{Error, Io, Session, TlsError};
pub use verify::{CertError, TrustStore};
