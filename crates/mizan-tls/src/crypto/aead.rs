//! The three TLS 1.3 AEADs behind one type.
use super::aes::AesGcm;
use super::chacha::ChaCha20Poly1305;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AeadAlg {
    Aes128Gcm,
    Aes256Gcm,
    ChaCha20Poly1305,
}

impl AeadAlg {
    pub fn key_len(self) -> usize {
        match self {
            AeadAlg::Aes128Gcm => 16,
            _ => 32,
        }
    }
}

#[derive(Clone)]
pub enum Aead {
    Gcm(AesGcm),
    ChaCha(ChaCha20Poly1305),
}

impl Aead {
    pub fn new(alg: AeadAlg, key: &[u8]) -> Aead {
        assert_eq!(key.len(), alg.key_len());
        match alg {
            AeadAlg::ChaCha20Poly1305 => Aead::ChaCha(ChaCha20Poly1305::new(key)),
            _ => Aead::Gcm(AesGcm::new(key)),
        }
    }

    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], pt: &[u8]) -> Vec<u8> {
        match self {
            Aead::Gcm(g) => g.seal(nonce, aad, pt),
            Aead::ChaCha(c) => c.seal(nonce, aad, pt),
        }
    }

    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], ct: &[u8]) -> Option<Vec<u8>> {
        match self {
            Aead::Gcm(g) => g.open(nonce, aad, ct),
            Aead::ChaCha(c) => c.open(nonce, aad, ct),
        }
    }
}
