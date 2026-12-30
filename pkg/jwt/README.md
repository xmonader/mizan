# jwt

JSON Web Tokens (RFC 7519, RFC 7515 compact form): HS256 and HS512 are signed and verified,
RS256, ES256 and EdDSA are verified only. **Not independently audited**, neither this package nor
the cryptography of the standard library under it.

```toml
[dependencies]
jwt = { git = "https://...", rev = "<commit>", dir = "pkg/jwt" }
```

```mizan
module main

import jwt.token.{JwtAlg, JwtError, JwtVerifier, jwt_sign}
import std.json.{Json}
import std.time.{Instant}

fn issue(key: Bytes, user: String, now: Instant) -> Result[String, JwtError] {
  let exp = now.unix_millis / 1000 + 900
  let claims = JsonObj(fields: [("sub", JsonStr(s: user)), ("aud", JsonStr(s: "api")), ("exp", JsonInt(n: exp))])
  jwt_sign(claims, key: key, alg: HS256)
}

fn who(key: Bytes, token: String, now: Instant) -> Result[Option[String], JwtError] {
  let claims = JwtVerifier.new(HS256, key: key).with_audience("api").verify(token, now: now)?
  Ok(claims.get("sub").and_then(fn(s) => s.as_string()))
}
```

## Verifying

- The verifier fixes the algorithm. A header naming anything else, `none` included, is refused;
  so is `crit`. For HMAC `kid` is ignored; other header fields always are.
- The signature is compared in constant time, and claims are read only after it matches.
- `exp` is required (`without_expiry()` turns that off) and `nbf` is honoured, both with
  `with_leeway`.
- `with_issuer(x)` requires `iss == x`. `with_audience(x)` requires `aud` to be or contain `x`;
  without it a token that has an `aud` is refused.
- Keys have at least the hash size: 32 bytes for HS256, 64 for HS512. `with_key` adds a second
  accepted key for rotation.
- Tokens over 8192 characters, padding, and repeated names in the header or claims are refused.

Errors are `JwtError` with `code()` (`jwt.expired`, `jwt.signature`, ...) and `message()`.

## Public keys

```mizan fragment
let keys = JwtKeySet.from_jwks(jwks_text)?           // or JwtKeySet.new().with_key(k, kid: None)
let claims = JwtVerifier.public(RS256, keys: keys).with_audience("api").verify(token, now: now)?
```

- The verifier fixes one algorithm: RS256, ES256 or EdDSA. A token naming another, HS256 keyed
  with the public key included, is `jwt.algorithm`; an HMAC key on such a verifier is
  `jwt.bad_key`.
- Only keys of the right kind (and with a matching `alg`, if the JWK has one) are used. Among
  them the token's `kid` picks; a key without a `kid` serves any token, and a token without one
  is accepted only when a single key can be meant (else `jwt.unknown_key`).
- `from_jwks` takes at most 32 keys and 64 KiB. Encryption keys (`use`, `key_ops`) and other key
  types are left out. A malformed or weak signature key (RSA under 2048 bits or with an exponent
  below 65537), a repeated `kid` or a set with no usable key is an error.
- Keys come from your configuration or from your own fetch of the issuer's JWKS; nothing is
  taken from the token (`jwk`, `jku` and `x5c` headers are ignored).
- Public keys need native builds on Unix (they link `mizan-tls`); HMAC-only programs do not.

## Not supported

Signing with private keys, PS256/ES384 (the standard library can verify them; this package does
not), encrypted tokens (JWE). A token cannot be revoked before it expires; keep lifetimes short.

## Tests

`mizan pkg lock pkg/jwt/tests && mizan run pkg/jwt/tests`; example: `pkg/jwt/examples/issue_verify`.
