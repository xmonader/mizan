# jwt

JSON Web Tokens signed with HMAC-SHA-256 or HMAC-SHA-512 (RFC 7519, RFC 7515 compact form).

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
  so is `crit`. `kid` and other header fields are ignored.
- The signature is compared in constant time, and claims are read only after it matches.
- `exp` is required (`without_expiry()` turns that off) and `nbf` is honoured, both with
  `with_leeway`.
- `with_issuer(x)` requires `iss == x`. `with_audience(x)` requires `aud` to be or contain `x`;
  without it a token that has an `aud` is refused.
- Keys have at least the hash size: 32 bytes for HS256, 64 for HS512. `with_key` adds a second
  accepted key for rotation.
- Tokens over 8192 characters, padding, and repeated names in the header or claims are refused.

Errors are `JwtError` with `code()` (`jwt.expired`, `jwt.signature`, ...) and `message()`.

## Not supported

RS256, ES256 and EdDSA: the standard library has no public signature API. Encrypted tokens (JWE).
A token cannot be revoked before it expires; keep lifetimes short.

## Tests

`mizan pkg lock pkg/jwt/tests && mizan run pkg/jwt/tests`; example: `pkg/jwt/examples/issue_verify`.
