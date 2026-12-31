# Ciphers, keys and signatures (`std.crypto`)

Hashes, MACs, HKDF and the verification of signatures are described in
[stdlib.md](stdlib.md#stdcrypto-mizan-over-built-in-compression-functions-both-backends). This page
is about what uses secret keys.

**This code has not been independently audited.** It is the cryptography of Mizan's own TLS
([tls.md](tls.md)), written with constant-time care but not reviewed by others, and nothing wipes
keys from the memory of a Mizan program. Where that is not enough, use an audited library.

Keys are `Secret` values: they print as `***`. Randomness comes from a `SecureRandom`
(`sys.random`).

## Encryption

`SealKey` is authenticated encryption: what it gives cannot be read without the key, and any
change to it is noticed.

```mizan
import std.crypto.{SealKey, Cipher}

fn main(sys: System) -> Unit {
  let key = SealKey.generate(XChaCha20Poly1305, random: sys.random)
  let about = Bytes.from_text("user 7")
  let sealed = key.seal(sys.random, plaintext: Bytes.from_text("hello"), associated: about)
  match key.open(sealed, associated: about) {
    Ok(plain) => sys.out.print_line(plain.to_text_lossy())
    Err(e) => sys.out.print_line(e.message())
  }
}
```

`seal` makes a new random nonce every time and puts it in front of the result, so there is no
nonce to choose and none to repeat. `associated` is checked but neither encrypted nor stored: put
there what the message belongs to, so that it cannot be moved elsewhere. `open` gives
`Err(Unauthentic)` for a wrong key, wrong associated data and damaged input alike.

| Cipher | Nonce | With one key |
|---|---|---|
| `Aes256Gcm` | 12 bytes | at most 2^32 messages |
| `ChaCha20Poly1305` | 12 bytes | at most 2^32 messages |
| `XChaCha20Poly1305` | 24 bytes | no limit that matters |

The result is the nonce, the ciphertext and a tag of 16 bytes. `SealKey.new(cipher, secret:)`
takes a stored key of 32 bytes.

## Key agreement

`X25519Key.generate(random)` makes a key; `public_key()` goes to the other side and
`shared_secret(their_public_key)` gives the same 32 bytes on both sides. Derive keys from it with
`Hkdf`; and know who sent the public key, since X25519 alone does not say.

## Signatures

```mizan
import std.crypto.{PrivateKey, SignatureAlgorithm}

fn main(sys: System) -> Unit {
  let key = PrivateKey.generate_ed25519(sys.random)
  let message = Bytes.from_text("pay 5")
  match key.sign(Ed25519Signature, message: message) {
    Ok(signature) => sys.out.print_line(
      "${key.public_key().verify(Ed25519Signature, message: message, signature: signature)}",
    )
    Err(e) => sys.out.print_line(e.message())
  }
}
```

| Make | Read | Write |
|---|---|---|
| `generate_ed25519`, `generate_p256`, `generate_rsa(random, bits:)` (2048, 3072, 4096) | `from_pem`, `from_der`: PKCS#8, PKCS#1 (RSA) or SEC 1 (EC), not encrypted | `to_pem`, `to_der` (PKCS#8) |

`public_key()` gives a `PublicKey`, with `verify`, `to_pem` and `to_der`. The algorithm given to
`sign` must fit the key (`SignatureAlgorithm`: RSA PKCS#1 v1.5 and PSS, ECDSA on P-256 and P-384
as DER or raw, Ed25519). RSA keys made elsewhere must have 2048 to 8192 bits.

## MD5

`InsecureMd5.hash(data)` is for formats that demand MD5. It protects nothing.

## Targets

The ciphers and private keys run in the interpreter and in C and LLVM executables on Unix.
They are refused at build time (`M1004`) on Windows and WebAssembly; hashes, HMAC, HKDF and
`InsecureMd5` run everywhere.
