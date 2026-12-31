# TLS: `std.tls` and HTTPS

TLS 1.3 clients and servers on the `Net` capability, and `https://` in `std.http`. Like the rest
of networking this runs in the interpreter and in native builds (C and LLVM backends); see
[Backends](#backends).

**Status.** This is a new implementation of TLS 1.3 and of the cryptography under it, written for
this project with the Rust standard library only. It is checked against published test vectors
and against OpenSSL (see [Testing](#testing)), but it has not been independently audited. Treat
it as you would any young TLS stack: fine for tools, tests and internal services; think twice
before you put it in front of the Internet or rely on it for high-value secrets.

```mizan
import std.tls.{TlsError, TlsClientConfig, TlsStream}
import std.net.{Net}

fn banner(net: Net) -> Result[String, TlsError] {
  // The system trust store, SNI and hostname check for `example.com`.
  let c = net.tls_connect("example.com:443")?
  c.write_text("HEAD / HTTP/1.1\r\nhost: example.com\r\nconnection: close\r\n\r\n").map_err(fn(e) => TlsNet(error: e))?
  Ok(c.read_line().map_err(fn(e) => TlsNet(error: e))?.or(""))
}
```

```mizan
import std.http.{Response, HttpError, HttpClient, HttpCall, http_get}
import std.tls.{TlsClientConfig}
import std.net.{Net}

fn fetch(net: Net, ca_pem: String) -> Result[Response, HttpError] {
  // https:// checks the server against the system trust store ...
  let r = http_get(net, url: "https://example.com/")?
  // ... or against your own CA (for a private PKI or tests).
  let tls = TlsClientConfig.trusting(ca_pem).with_server_name("api.internal")
  HttpClient.new().with_tls(tls).send(net, call: HttpCall.get("https://10.0.0.5:8443/health"))
}
```

There is no option to skip certificate verification. To talk to a server with a private or
self-made certificate, trust the CA that signed it with `TlsClientConfig.trusting(pem)`.

## API

### Making connections and listeners

| Call | Result |
| --- | --- |
| `net.tls_connect("host:port")` | `Result[TlsStream, TlsError]`: TLS client, system trust store, server name = `host` |
| `net.tls_connect_with("host:port", config)` | the same with a `TlsClientConfig` |
| `net.tls_upgrade(stream, server_name, config)` | TLS on a connected `TcpStream` ([STARTTLS](#starttls-tls-on-an-open-connection)) |
| `net.tls_listen("addr:port", config)` | `Result[TlsListener, TlsError]` from a `TlsServerConfig` (port 0 picks a free port) |

The `Net` policy (`only(host)`, `only_port(p)`) applies exactly as for `connect` and `listen`, and
is checked first: a denied call returns `Err(TlsNet(error: NetDenied(..)))` without touching the
network or the configuration. The TCP connection has a 30 s connect timeout, and the handshake
must finish within 30 s. A client's `handshake_timeout` replaces both with one limit on the two
together.

### Configuration (records in `std.tls`)

| Record | Fields | Helpers |
| --- | --- | --- |
| `TlsClientConfig` | `ca_pem: Option[String]`, `server_name: Option[String]`, `alpn: List[String]`, `handshake_timeout: Option[Duration]` | `TlsClientConfig.system()`, `TlsClientConfig.trusting(ca_pem)`, `.with_server_name(name)`, `.with_alpn(protocols)`, `.with_handshake_timeout(d)` |
| `TlsServerConfig` | `cert_chain_pem: String`, `key_pem: String`, `alpn: List[String]` | `TlsServerConfig.new(cert_chain_pem, key_pem:)`, `.with_alpn(protocols)` |

- `ca_pem: None` uses the system trust store: the file named by `$SSL_CERT_FILE`, else the first of
  `/etc/ssl/certs/ca-certificates.crt`, `/etc/pki/tls/certs/ca-bundle.crt`, `/etc/ssl/cert.pem`
  (macOS, the BSDs), `/etc/ssl/ca-bundle.pem`, `/usr/local/share/certs/ca-root-nss.crt` (FreeBSD)
  and Homebrew's `/opt/homebrew/etc/openssl@3/cert.pem` or `/usr/local/etc/openssl@3/cert.pem`
  that exists. The macOS keychain is not read, so certificates added only to it are not trusted;
  Windows has no bundle file: without `SSL_CERT_FILE` the certificates of its `ROOT` system
  store are trusted (Windows fills that store on demand, so a rarely used authority can be
  missing). The store is read once per process; certificates in it that cannot be parsed are
  skipped. Reading it needs no `Fs` capability (it is part of what `Net`
  grants). `ca_pem: Some(pem)` trusts exactly the CA certificates in `pem` (every `CERTIFICATE`
  block; a block that does not parse is a `TlsConfig` error). Read the bundle with
  `sys.fs.read_text(...)`.
- `server_name: None` uses the host of the address. A DNS name is sent as SNI and matched against
  the certificate's DNS names; an IP address is not sent as SNI and is matched against the
  certificate's IP addresses. Set `server_name` when you connect by IP address to a certificate
  for a name.
- `cert_chain_pem` holds the server's certificate first, then any intermediates. `key_pem` is a
  `PRIVATE KEY` (PKCS#8), `RSA PRIVATE KEY` (PKCS#1) or `EC PRIVATE KEY` (SEC 1) block for RSA
  (2048 to 8192 bits), ECDSA P-256 or ECDSA P-384. Encrypted keys are refused. `tls_listen` checks
  that the key belongs to the certificate.

### `TlsStream` and `TlsListener`

`TlsStream` reads and writes like a `TcpStream` (docs/net.md), bytes as `Bytes`, and uses `NetError`: `read(n)`,
`read_exact(n)`, `read_line()`, `read_line_max(n)`, `read_rest(max)`, `write(data: Bytes)`,
`write_text(s)`, `peer_addr()`, `local_addr()`, `set_timeout(d)`, `clear_timeout()`, `set_deadline(d)`, `clear_deadline()`,
`time_left()`. Besides:

| Method | Result |
| --- | --- |
| `version()` | `"TLSv1.3"` |
| `cipher_suite()` | e.g. `"TLS_AES_128_GCM_SHA256"` |
| `alpn()` | `Option[String]`: the negotiated ALPN protocol |
| `server_name()` | `Option[String]`: on a client, the name the certificate was checked for; on a server, the SNI name the client sent |
| `shutdown()` | sends close_notify and closes the write half |
| `close()` | sends close_notify if the socket takes it at once, then closes (also when the last copy is dropped) |

`TlsListener` has `accept() -> Result[TlsStream, TlsError]`, `port()`, `local_addr()`,
`set_timeout(d)` (for waiting on `accept`), `clear_timeout()` and `close()`. When a client
connects but its handshake fails (it does not trust us, it speaks another protocol, it goes
silent), `accept` returns `Err(TlsClientFailed(peer:, message:))` and the listener stays usable;
servers normally log that and accept again.

`accept` does the handshake itself, so one slow client delays the next. A server that serves
connections in several tasks takes the two steps apart: `accept_tcp() -> Result[TcpStream,
NetError]`, then in the task that serves it `upgrade(stream) -> Result[TlsStream, TlsError]`.
`upgrade` takes the connection over (the `TcpStream` is closed afterwards) and keeps its timeout
and deadline; the handshake must end by that deadline, or within 30 s if it has none. Nothing
may have been read from the stream before (`TlsConfig` if it has).

### STARTTLS: TLS on an open connection

Some protocols start in the clear and switch to TLS once both sides agree (PostgreSQL's
`SSLRequest`, SMTP and IMAP `STARTTLS`). `net.tls_upgrade(stream, server_name, config)` does the
client side of that handshake on a connected `TcpStream` and returns `Result[TlsStream,
TlsError]`:

```mizan
import std.net.{Net, NetError, TcpStream}
import std.tls.{TlsError, TlsClientConfig, TlsStream}

fn start_tls(net: Net, plain: TcpStream) -> Result[TlsStream, TlsError] =
  net.tls_upgrade(plain, "mail.example.com", TlsClientConfig.system())
```

The certificate and the host name are verified exactly as by `tls_connect_with`: `server_name` is
the name to check for (`config.server_name` replaces it when set). The handshake ends within
`config.handshake_timeout` (30 s) and by the stream's deadline; the new stream keeps the old
one's timeout and deadline. The call takes the connection over whatever it returns: the
`TcpStream`, and every copy of it, is closed.

It fails with `TlsConfig` if the stream holds bytes that were received but not yet read, for
example a second line that arrived with the server's `OK`. They were sent outside TLS, so anyone
on the path could have added them, and a program that read them after the handshake would take
them for protected data (the STARTTLS injection attack). Read the answer you are waiting for and
nothing more before upgrading; do not discard the error and carry on.

### Errors

```mizan fragment
pub enum TlsError {
  TlsNet(error: NetError)                          // tls.net
  TlsCertificate(kind: String, detail: String)     // tls.certificate
  TlsAlert(alert: String)                          // tls.alert
  TlsProtocol(alert: String, message: String)      // tls.protocol
  TlsConfig(message: String)                       // tls.config
  TlsClientFailed(peer: String, message: String)   // tls.client_failed
}
```

`code()` gives the code in the comment and `message()` a sentence. `TlsCertificate.kind` is one
of `name_mismatch`, `unknown_issuer`, `expired`, `not_yet_valid`, `bad_signature`, `bad_encoding`,
`unsupported` and `not_allowed` (a key usage, extended key usage, basic constraint or name
constraint forbids the certificate). `TlsAlert` means the peer refused us (for example
`unknown_ca` when it does not trust our certificate); `TlsProtocol` means we refused the peer and
sent it that alert. A connection that closes during the handshake is `TlsNet(error: NetClosed)`.

After the handshake, failures are `NetError`s, so code written for `TcpStream` keeps working:
a record that fails authentication (tampering in transit) is
`NetOther("tls: a TLS record failed authentication (bad_record_mac)")`, a fatal alert from the
peer is `NetOther("tls: the peer sent the alert ...")`, and a connection that ends without
close_notify is `NetOther("tls: the connection closed without a TLS close_notify (the data may
be truncated)")`. The peer's close_notify is the end of the stream (`read` returns empty `Bytes`,
`read_line` returns `None`). A stream that failed stays failed.

### HTTPS in `std.http`

- `http_get`, `http_post` and `HttpClient` accept `https://host[:port]/path?query` (port 443 by
  default) and check the server against the system trust store, offering ALPN `http/1.1`.
  `HttpClient.new().with_tls(config)` uses your `TlsClientConfig`, for every redirect too. The
  client's `timeout` bounds connecting and the handshake (it replaces the configuration's
  `handshake_timeout`), and its `deadline` covers them.
- A redirect from `https://` to `http://` is refused (`HttpRedirect`).
- `https_serve(net, addr:, tls: TlsServerConfig, handler:, max_requests:)`, or
  `HttpServer.serve_tls(listener, handler:)` and `serve_stream_tls` ([net.md](net.md)). The
  handshake runs in the task that serves the connection and must end within `header_timeout`.
  A client whose handshake fails is skipped and not counted in `max_requests`.
- A TLS failure is `HttpTls(error: TlsError)`.

## What is checked

A client accepts the server only when all of these hold:

- A chain from the server's certificate to a trusted CA certificate can be built from the
  certificates the server sent (in any order, extra ones ignored; at most 8 CAs deep). Issuers are
  matched by the exact bytes of the distinguished name; every link's signature is verified.
- Signatures: RSA PKCS#1 v1.5 with SHA-256, SHA-384 or SHA-512; RSA-PSS (with MGF1 over the same
  hash and a salt as long as the hash); ECDSA P-256 and P-384 with SHA-256, SHA-384 or SHA-512.
  RSA keys must have 2048 to 8192 bits. SHA-1, MD5, P-521, Ed25519 and DSA are refused
  (`unsupported` or `bad_signature`).
- Every certificate in the chain, the trusted root included, is within its validity dates.
- CA certificates have `basicConstraints` with `cA` true, and their `pathLenConstraint` holds; if
  they have `keyUsage` it includes `keyCertSign`; if they have `extendedKeyUsage` it includes
  `serverAuth` or `anyExtendedKeyUsage`. The server's own certificate is not a CA; if it has
  `keyUsage` it includes `digitalSignature`; if it has `extendedKeyUsage` it includes `serverAuth`
  or `anyExtendedKeyUsage`.
- Name constraints (DNS names and IP ranges) of every CA in the chain are applied to the server's
  names. A constraint on another name form (for example a directory name) is not evaluated, so
  such a chain is refused (`unsupported`) rather than accepted unchecked.
- A critical extension other than basic constraints, key usage, extended key usage, subject
  alternative name, name constraints and certificate policies makes the certificate unusable.
  Certificate policies are read but not enforced, as in most TLS clients.
- The server's name is in its certificate's subject alternative names (RFC 6125): DNS names
  compare case-insensitively, ignoring a trailing dot; `*.example.com` matches exactly one
  leftmost label (`www.example.com`, not `example.com` or `a.b.example.com`); IP addresses
  compare as addresses. The subject's common name is not used.
- The server proves it holds the certificate's key (CertificateVerify, with the signature scheme
  tied to the key type and curve) and the handshake transcript (Finished).

Not checked: revocation (no CRL, OCSP or OCSP stapling), Certificate Transparency, and
certificate policies. A server does not ask clients for certificates.

## Protocol

TLS 1.3 only (RFC 8446). TLS 1.2 is not implemented: connecting to a server without TLS 1.3 fails
with `TlsProtocol(alert: "protocol_version", ...)`, and a TLS 1.2-only client gets the same alert
from a Mizan server. Most servers on the Internet have offered TLS 1.3 for years.

| Feature | Status |
| --- | --- |
| Cipher suites | `TLS_AES_128_GCM_SHA256`, `TLS_AES_256_GCM_SHA384`, `TLS_CHACHA20_POLY1305_SHA256` (AES-GCM preferred when the CPU has AES instructions, else ChaCha20) |
| Key exchange | X25519 (sent first), secp256r1 and secp384r1 through HelloRetryRequest, in both directions |
| Signatures in the handshake | `ecdsa_secp256r1_sha256`, `ecdsa_secp384r1_sha384`, `rsa_pss_rsae_sha256/384/512` |
| SNI, ALPN | yes (a server with an ALPN list and no protocol in common answers `no_application_protocol`) |
| HelloRetryRequest, cookies | yes |
| KeyUpdate | answered; our keys are also updated every 2^23 records |
| Middlebox compatibility (RFC 8446 D.4) | yes: a session id and a ChangeCipherSpec record |
| close_notify, truncation detection | yes |
| Session resumption, PSK, 0-RTT data | no: session tickets from a server are ignored, a Mizan server issues none |
| Client certificates | no: a client answers a CertificateRequest with an empty certificate list; a server never asks |
| Post-handshake authentication, record size limit, OCSP stapling, Encrypted Client Hello | no |

## Implementation

The code is in `crates/mizan-tls`: `crypto/` (primitives), `der.rs`, `pem.rs`, `x509.rs`,
`keys.rs` and `verify.rs` (certificates), `tls.rs` (record layer, key schedule, session),
`client.rs` and `server.rs` (handshakes). It runs over any byte stream through a small `Io`
trait; the interpreter (`crates/mizan-eval/src/tlscall.rs`) passes it the non-blocking socket, and
every read or write that would block parks the task in the scheduler as for TCP.

**Why not rustls.** The workspace uses the standard library only, and the brief allowed either
writing TLS here or using widely used crates behind a module boundary. rustls itself is a
good choice, but it needs a crypto provider (`ring` or `aws-lc-rs`), which brings C and assembly
code, a build-time C toolchain dependency and several more crates; that would have been the first
non-std dependency of the project. TLS 1.3 alone is small (one handshake shape, three AEADs, no
renegotiation, no CBC or RSA key exchange), so it was written here with the scope above, every
primitive was checked against published vectors (RSA against signatures made by OpenSSL), and the
whole stack against OpenSSL. The cost is
that this code lacks the review, fuzzing and field use that rustls has; that is why it is labeled
new and not independently audited. The `Io`-based boundary means a later switch to rustls would
change `mizan-tls` and leave the language API alone.

**Side channels.** Effort was made to keep secret-dependent work constant-time: X25519 uses a
Montgomery ladder with masked swaps; P-256 and P-384 use complete addition formulas (Renes,
Costello and Batina 2016) with a fixed 4-bit window and table reads that touch every entry; RSA
signing uses a fixed-window exponentiation with masked table reads and checks each signature with
the public key before sending it; AES uses AES-NI when the CPU has it, and otherwise S-box reads
that scan the whole table; GHASH and Poly1305 use masks, not table lookups; tags and Finished
values are compared without early exit. ECDSA nonces are derived from the key, the message hash
and fresh randomness, so a weak random source alone does not reveal the key. Random numbers come
from `/dev/urandom` (if it cannot be read, the program panics rather than run TLS without
randomness). No claim is made beyond this: the compiler can undo such care, and there has been no
timing analysis of the built code.

**Speed.** Nothing is in assembly. On the x86-64 test machine, AES-128-GCM seals about 70 MB/s
with AES-NI (GHASH is computed in software), about 4.5 MB/s without it, and ChaCha20-Poly1305
about 200 MB/s; a P-256 scalar multiplication takes about 0.3 ms. This is ample for the
interpreter, slow next to OpenSSL.

## Testing

- Published test vectors (`crates/mizan-tls/tests/vectors.rs`): SHA-256/384/512 (FIPS 180-4
  examples), HMAC (RFC 4231 cases 1 and 2), HKDF (RFC 5869 cases 1 and 3), AES-128 and AES-256
  (FIPS 197 appendix C, with and without AES-NI), AES-GCM (the GCM specification's test cases 1-4,
  13 and 14), ChaCha20, Poly1305 and ChaCha20-Poly1305 (RFC 8439 sections 2.3.2, 2.5.2 and
  2.8.2), X25519 (RFC 7748 sections 5.2, including 1000 iterations, and 6.1), the RFC 8448 simple
  1-RTT handshake's key schedule (X25519 keys, early, handshake and master secrets, handshake
  traffic keys and IVs), ECDSA P-256 and P-384 (RFC 6979 A.2.5 and A.2.6 keys and signatures),
  and RSA PKCS#1 v1.5 and PSS signatures made by OpenSSL with a fixed 2048-bit key. Every flipped
  byte of an AES-GCM ciphertext or tag is rejected.
- X.509 (`tests/x509.rs`): every certificate in the system bundle parses; DER strictness.
- Malformed input (`tests/robust.rs`): mutated and truncated certificates, chains, recorded
  handshake flights replayed to a client and to a server, and random bytes return errors and
  never panic. This is a short seeded run, not a fuzzing campaign.
- Interop with OpenSSL 3 (`tests/openssl.rs`, `crates/mizan-cli/tests/tls.rs`), offline on
  127.0.0.1 with a CA made by the tests: the Mizan client against `openssl s_server` with P-256,
  P-384 and RSA (with an intermediate) certificates, each cipher suite, HelloRetryRequest to
  P-256 and P-384, ALPN; `openssl s_client` against the Mizan server with the same keys, each
  cipher suite, groups P-256, P-384 and X448:P-256 (HelloRetryRequest from our side), and RSA-PSS
  with SHA-384. Negative cases: wrong host name, wildcard depth, untrusted CA, expired and
  not-yet-valid certificates, a missing intermediate, a client-auth-only certificate, a clock past
  the end of validity, and a record tampered with in transit (detected as `bad_record_mac`).
  These tests return early when `/usr/bin/openssl` is missing.
- Mizan client against Mizan server (`tests/loopback.rs`): 300 KB each way with key updates in
  both directions, ALPN agreement and refusal, tampering in each direction, a plaintext peer.
- Mizan programs: `tests/stdlib/90`-`92` (errors and configuration, TLS echo with certificate
  errors and policy checks, HTTPS client and server, with a test CA embedded in the source),
  `tests/conformance/200`-`201` (types and the `Net` policy).

## Backends

Native builds (the C and LLVM backends, on Unix) run the same TLS engine as the interpreter.

**How.** `crates/mizan-codegen-c/tls/capi.rs` is a C interface to `mizan-tls`: create a client or
server configuration, run a handshake, read, write, close, and query the ALPN protocol, server
name, version and cipher suite. The build script of `mizan-codegen-c` compiles `mizan-tls` and
that file with the same `rustc` (`-C opt-level=2 -C panic=abort`) into a static library, strips
its debug information when `strip` exists, and embeds it in the `mizan` binary. `mizan build`
writes it to the temporary directory once and links it only into programs that compile a TLS
built-in (`-lpthread -lm -ldl` for the Rust standard library). The C side is
`crates/mizan-codegen-c/src/tls.c`, a port of the interpreter's `tlscall.rs`.

**Why this way.** The other option was to keep TLS interpreter-only; but `std.http` reaches
`tls_connect_with` for `https://` URLs, so an interpreter-only TLS would have kept every HTTP
program out of native builds, or forced native HTTPS to fail at run time. Writing TLS again in C
would have doubled the code that most needs review. Linking the one engine keeps one
implementation to audit and gives byte-identical behaviour (same handshake, same errors, same
alert names) in every backend. The costs: the `mizan` binary grows by about 14 MB (the Rust
standard library is in the archive; a program that uses TLS grows by about 1.5 MB after linking),
building `mizan-codegen-c` compiles `mizan-tls` a second time, and the archive is built for the
target `mizan` itself is built for, so cross-compiling a TLS program needs a `mizan` built for that
target.

**Blocking without jumping over Rust frames.** The engine runs over the program's non-blocking
socket through two callbacks. When the socket would block, a callback parks the task in the
scheduler (other tasks run meanwhile), exactly like the interpreter's `TaskIo`. A cancellation, a
deadlock report or an actor handler's attempt to block must become a panic, and a panic in the C
runtime is a `longjmp`, which must not cross the engine's frames. So the callback only records it
and fails; the engine returns an error; the runtime then raises the panic.

**One reader and one writer at once.** Once the handshake is done no engine call waits: a read
that would block returns to the runtime, which parks the task and calls again (the engine keeps
what it has of a record), and what the engine writes goes to a buffer that is sent afterwards.
So one task may read a stream while another writes it, as with a `TcpStream`. A second reader or
a second writer gets `NetOther("the TLS stream is in use by another task")`, and `close()` does
nothing while a task reads or writes. Both backends work this way.

**Where it is not available.** On non-Unix hosts, or when the library could not be built (the
build script then prints a warning; `MIZAN_NO_NATIVE_TLS=1` turns it off), native builds reject
the TLS built-ins with `M1004` / `M1304`, as before. `--lib` builds reject TLS. The wasm32-wasi
target rejects all networking with `M1205` ([wasm.md](wasm.md#networking)).

The native differential tests (`crates/mizan-cli/tests/native.rs`, `llvm.rs`) run
`tests/stdlib/90`-`92` (a TLS server and client and HTTPS in one program, with certificate
errors and policy checks) and `tests/conformance/201` as C and LLVM executables and compare them
with `mizan run`. `crates/mizan-cli/tests/tls.rs`, against OpenSSL, still runs the interpreter
only: its programs read their CA with `std.fs`, which native builds do not have yet.
