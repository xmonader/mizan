# oauth

An OAuth 2.0 and OpenID Connect client: the authorization code grant with PKCE, client
credentials, refresh, discovery and ID tokens. Written in Mizan, with [jwt](../jwt) for the
signatures. **Not independently audited.**

```toml
[dependencies]
oauth = { git = "https://...", rev = "<commit>", dir = "pkg/oauth", allow = ["Clock", "Net", "SecureRandom"] }
jwt = { git = "https://...", rev = "<commit>", dir = "pkg/jwt" }
```

```mizan
module main

import oauth.client.{ClientBasic, OAuthConfig, client_credentials}
import oauth.error.{OAuthError}
import std.secret.{Secret}

fn token(sys: System, secret: Secret[String]) -> Result[Secret[String], OAuthError] {
  let config = OAuthConfig(
    auth: ClientBasic,
    client_id: "reports",
    client_secret: Some(secret),
    token_endpoint: "https://id.example.com/token",
    scopes: ["read"],
  )
  Ok(client_credentials(sys.net, clock: sys.clock, config: config)?.access_token)
}

fn main(sys: System) {}
```

## Signing a user in

```mizan fragment
let provider = discover(sys.net, issuer: "https://id.example.com", tls: None)?   // oauth.oidc
let pending = authorization(config, random: sys.random, extra: [])?
// Redirect the browser to pending.url; keep pending.state, .nonce and .verifier in its session.
let code = callback_code(config, pending: pending, callback: request.target)?
let tokens = exchange_code(sys.net, clock: sys.clock, config: config, pending: pending, code: code)?
let keys = fetch_keys(sys.net, jwks_uri: provider.jwks_uri, tls: None)?
let claims = verify_id_token(config, id_token: id_token, check: IdTokenCheck(keys: keys, nonce: Some(pending.nonce)), now: sys.clock.now())?
```

[`examples/login`](examples/login) does this from the command line.

## Interface

| Call | Gives |
| --- | --- |
| `OAuthConfig(client_id:, token_endpoint:, client_secret: None, authorization_endpoint: "", redirect_uri: "", scopes: [], issuer: "", auth:, tls: None, timeout: 30.seconds)` | the client |
| `authorization(config, random:, extra:)` | `OAuthPending { url, state, nonce, verifier }` |
| `callback_code(config, pending:, callback:)` | the code, once the callback matches |
| `exchange_code(net, clock:, config:, pending:, code:)` | `OAuthTokens { access_token, token_type, expires_at, refresh_token, granted, id_token }` |
| `client_credentials(net, clock:, config:)`, `refresh(net, clock:, config:, refresh_token:)` | `OAuthTokens` |
| `discover(net, issuer:, tls:)`, `fetch_keys(net, jwks_uri:, tls:)` | `OidcProvider`, `JwtKeySet` |
| `verify_id_token(config, id_token:, check: IdTokenCheck(keys:, nonce:, alg: RS256, leeway: 60.seconds), now:)` | the claims |

Secrets and tokens are `Secret[String]`. Errors are `oauth.error.OAuthError` with `message()`.

## Client authentication

`auth` is `ClientBasic`, `ClientPost` or `ClientKeyJwt(key:, random:, kid:)`. The last is
`private_key_jwt` (RFC 7523): instead of a secret, a JWT signed with the client's
`std.crypto.PrivateKey`, valid for a minute at the token endpoint (RSA signs RS256, P-256 ES256,
Ed25519 EdDSA). A server that wants the issuer as its audience is not supported.

## What is checked

- Endpoints must be `https`, or `http` on this machine. Redirects are not followed, so a secret
  goes only where the configuration says.
- PKCE (S256) is always used; `state`, `nonce` and the verifier are 32 random bytes each.
- `state` is compared in constant time before anything else in the callback is believed; an `iss`
  parameter (RFC 9207) must be the issuer.
- An ID token must be signed with the one algorithm of `IdTokenCheck` (RS256, ES256 or EdDSA;
  `none` and HMAC cannot be chosen), carry the right `iss`, `aud`, `azp`, `sub`, `iat`, an
  unexpired `exp` and the `nonce`, which is compared in constant time.
- A server's error text is shortened, and secrets, codes and tokens that it repeats are blanked.

## Not supported

Serving as an authorization server; the implicit and password grants; the device grant; token
revocation and introspection; encrypted ID tokens; the userinfo endpoint. Public keys need native builds on Unix.

## Tests

`mizan run pkg/oauth/tests` checks the package, with a token endpoint on a network in memory and
ID tokens signed elsewhere. `tests/compare.py` runs the built tests against an authorization
server in Python on this machine (it needs the `cryptography` package).
