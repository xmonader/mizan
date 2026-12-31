# smtp

Sending mail: SMTP with STARTTLS or TLS, AUTH PLAIN, LOGIN and XOAUTH2, and MIME messages with
text, HTML, attachments and headers in any language. Written in Mizan.

```toml
[dependencies]
smtp = { git = "https://...", rev = "<commit>", dir = "pkg/smtp", allow = ["Clock", "Net", "SecureRandom"] }
```

```mizan
module main

import smtp.client.{SmtpConfig, SmtpPassword, smtp_send}
import smtp.error.{SmtpError}
import smtp.mime.{Email, Mailbox, Attachment}
import std.secret.{Secret}

fn report(sys: System, password: Secret[String], pdf: Bytes) -> Result[String, SmtpError] {
  let config = SmtpConfig(
    host: "mail.example.com",
    port: 587,
    auth: SmtpPassword(user: "reports", password: password),
  )
  let email = Email(
    sender: Mailbox(address: "reports@example.com", name: "Reports"),
    to: [Mailbox(address: "ada@example.com", name: "Ada")],
    subject: "Monthly report",
    text: Some("The report is attached."),
    attachments: [Attachment(name: "report.pdf", data: pdf, content_type: "application/pdf")],
  )
  smtp_send(sys.net, clock: sys.clock, random: sys.random, config: config, email: email)
}

fn main(sys: System) {}
```

[`examples/send`](examples/send) is a command-line
program.

## Interface

| Call | Gives |
| --- | --- |
| `SmtpConfig(host:, port:, security: SmtpStartTls, auth: SmtpNoAuth, tls: None, client_name: "localhost", timeout: 30.seconds)` | how to reach the server |
| `smtp_send(net, clock:, random:, config:, email:)` | connect, send one message, leave |
| `SmtpClient.connect(net, clock:, random:, config:)`, `send(email)`, `quit()` | several messages on one connection |
| `send_raw(from, to:, data:)` | a message that is already in its final form |
| `render(email, at:, unique:)` (`smtp.mime`) | the bytes of a message |

`security` is `SmtpStartTls` (port 587), `SmtpImplicitTls` (465) or `SmtpPlaintext`. `auth` is
`SmtpNoAuth`, `SmtpPassword(user:, password:)` or `SmtpXOauth2(user:, token:)`; passwords and
tokens are `Secret[String]`. `SmtpError.is_temporary()` says whether trying again may help.

## What is guarded

- A password or token is sent only inside TLS with a checked certificate. With `SmtpPlaintext`
  and an `auth` nothing is opened; a server that does not offer STARTTLS gets nothing. Bytes that
  arrive between the server's answer to STARTTLS and the handshake end the connection.
- CR, LF and other control characters are refused in addresses, names, the subject, extra
  headers and file names, so text from a form cannot add a header or a recipient. Addresses are
  `local@domain` without spaces, quotes or brackets.
- `send_raw` refuses a CR or LF that is not part of CRLF ("SMTP smuggling").
- No error repeats what was sent while signing in.
- At most 100 recipients, about 39 MB of content, 100 lines of 4 KB in an answer.

## DKIM

`SmtpConfig(dkim: Some(DkimKey(domain: "example.com", selector: "mail", key: key)))` makes `send`
sign each message (RFC 6376, `relaxed/relaxed`) with an RSA key (`rsa-sha256`) or an Ed25519 one
(`ed25519-sha256`, which fewer receivers check). `smtp.dkim.dkim_sign(message, key:, at:)` signs
bytes for `send_raw`. Publish the public key in DNS as a TXT record at
`selector._domainkey.domain`.

## Not supported

Receiving mail; CRAM-MD5 and other AUTH methods; pipelining; quoted local parts;
domain names outside ASCII on a server without SMTPUTF8; inline images (`cid:`); partial
delivery (one refused recipient fails the whole message).

## Tests

`mizan run pkg/smtp/tests` checks the messages and the protocol against a scripted server on a
network in memory. `tests/compare.py` runs the built tests against a server in Python on this
machine, with TLS, and reads the messages with Python's `email` package.
