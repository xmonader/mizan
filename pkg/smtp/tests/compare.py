#!/usr/bin/env python3
"""pkg/smtp against a mail server written with Python's `ssl`, whose `email` package reads what
arrived: STARTTLS, TLS from the start, AUTH PLAIN, LOGIN and XOAUTH2, encoded headers and
attachments, a wrong certificate and the STARTTLS injection attack.

usage: compare.py PROGRAM     (the built pkg/smtp/tests; `openssl` makes the certificates)
Listens on localhost only."""

import base64, email, email.header, email.policy, hashlib, os, re, socket, ssl, subprocess, sys, tempfile, threading

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ed25519, padding, rsa

SECRET = "pässword with spaces"


def certificate(directory, name):
    key, cert = os.path.join(directory, name + ".key"), os.path.join(directory, name + ".pem")
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-keyout", key,
         "-out", cert, "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost",
         "-addext", "basicConstraints=critical,CA:FALSE"],
        check=True, capture_output=True)
    return key, cert


class Server:
    """One connection. `seen` keeps every line with whether TLS protected it."""

    def __init__(self, context, mode, auth, inject=False):
        self.context, self.mode, self.auth, self.inject = context, mode, auth, inject
        self.seen, self.message, self.envelope, self.who = [], None, [], None
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.listener.settimeout(20)
        self.port = self.listener.getsockname()[1]
        self.thread = threading.Thread(target=self.run)
        self.thread.start()

    def run(self):
        try:
            conn, _ = self.listener.accept()
            conn.settimeout(20)
            self.serve(conn)
        except (OSError, ssl.SSLError):
            pass
        finally:
            self.listener.close()

    def serve(self, conn):
        secure = self.mode == "tls"
        if secure:
            conn = self.context.wrap_socket(conn, server_side=True)
        stream = conn.makefile("rb")
        def say(text):
            conn.sendall(text.encode() + b"\r\n")
        def line():
            raw = stream.readline()
            assert raw.endswith(b"\r\n") or not raw, raw
            text = raw.decode().removesuffix("\r\n")
            self.seen.append((secure, text))
            return text if raw else None
        say("220 localhost ESMTP")
        while (text := line()) is not None:
            verb = text.split(" ")[0].upper()
            if verb == "EHLO":
                offers = ["localhost", "SIZE 10000000", "8BITMIME"]
                if self.mode == "starttls" and not secure:
                    offers.append("STARTTLS")
                elif self.auth:
                    offers.append("AUTH " + self.auth)
                for offer in offers[:-1]:
                    say("250-" + offer)
                say("250 " + offers[-1])
            elif verb == "STARTTLS":
                if self.inject:
                    # A line that somebody on the path added before TLS began.
                    conn.sendall(b"220 go ahead\r\n250 injected\r\n")
                else:
                    say("220 go ahead")
                stream.close()
                conn = self.context.wrap_socket(conn, server_side=True)
                stream, secure = conn.makefile("rb"), True
            elif verb == "AUTH":
                words = text.split(" ")
                if words[1] == "PLAIN":
                    _, user, password = base64.b64decode(words[2]).decode().split("\0")
                    good = password == SECRET
                elif words[1] == "LOGIN":
                    say("334 VXNlcm5hbWU6")
                    user = base64.b64decode(line()).decode()
                    say("334 UGFzc3dvcmQ6")
                    good = base64.b64decode(line()).decode() == SECRET
                else:
                    fields = base64.b64decode(words[2]).decode().split("\1")
                    user = fields[0].removeprefix("user=")
                    good = fields[1] == "auth=Bearer " + SECRET
                    if not good:
                        say("334 eyJzdGF0dXMiOiI0MDEifQ==")
                        line()
                self.who = user if good else None
                # A careless server repeats what it was sent.
                say("235 ok" if good else "535 5.7.8 bad credentials: " + text)
            elif verb in ("MAIL", "RCPT"):
                self.envelope.append(text)
                say("250 ok")
            elif verb == "DATA":
                say("354 go on")
                data = b""
                while (raw := stream.readline()) != b".\r\n":
                    assert raw.endswith(b"\r\n")
                    data += raw[1:] if raw.startswith(b".") else raw
                self.message = data
                say("250 2.0.0 queued as 1")
            elif verb == "QUIT":
                say("221 bye")
                return
            else:
                say("502 no")


FAILED = []


def check(name, ok):
    if not ok:
        FAILED.append(name)
    print(("ok " if ok else "FAIL ") + name, flush=True)


def relaxed_header(name, value):
    return name.lower().strip() + b":" + re.sub(rb"[ \t]+", b" ", value.replace(b"\r\n", b"")).strip()


def relaxed_body(body):
    lines = [re.sub(rb"[ \t]+", b" ", line.rstrip(b" \t")) for line in body.split(b"\r\n")]
    while lines and not lines[-1]:
        lines.pop()
    return b"".join(line + b"\r\n" for line in lines)


def dkim_verifies(data, public):
    """RFC 6376 with relaxed/relaxed, written here from the RFC: no DKIM library is at hand."""
    head, body = data.split(b"\r\n\r\n", 1)
    headers = [h.split(b":", 1) for h in re.split(rb"\r\n(?![ \t])", head)]
    name, value = headers[0]
    if name != b"DKIM-Signature":
        return False
    tags = dict((k.strip(), re.sub(rb"\s", b"", v)) for k, v in (t.split(b"=", 1) for t in value.split(b";")))
    if (tags[b"d"], tags[b"s"], tags[b"c"]) != (b"example.com", b"test-1", b"relaxed/relaxed"):
        return False
    if base64.b64decode(tags[b"bh"]) != hashlib.sha256(relaxed_body(body)).digest():
        return False
    left, signed = headers[1:], b""
    listed = tags[b"h"].split(b":")
    if listed.count(b"from") != 2:
        return False
    for wanted in listed:
        for i in range(len(left) - 1, -1, -1):
            if left[i][0].lower() == wanted:
                signed += relaxed_header(*left.pop(i)) + b"\r\n"
                break
    signed += relaxed_header(name, re.sub(rb"(;\s*b=)[^;]*$", rb"\1", value))
    signature = base64.b64decode(tags[b"b"])
    try:
        if tags[b"a"] == b"rsa-sha256":
            public.verify(signature, signed, padding.PKCS1v15(), hashes.SHA256())
        else:
            public.verify(signature, hashlib.sha256(signed).digest())
    except InvalidSignature:
        return False
    return True


def run(program, server, mode, ca, user, secret=SECRET, extra=()):
    out = subprocess.run([program, str(server.port), mode, ca, user, secret, *extra],
                         capture_output=True, text=True, timeout=60)
    server.thread.join()
    return out.stdout + out.stderr


def decoded(value):
    return str(email.header.make_header(email.header.decode_header(value)))


def check_message(data):
    check("lines are CRLF and short", all(len(l) <= 998 and b"\r" not in l and b"\n" not in l for l in data.split(b"\r\n")))
    check("only ASCII", data.isascii())
    m = email.message_from_bytes(data, policy=email.policy.default)
    check("subject", m["Subject"] == "Grüße: =?not an encoded word?= and " + "long " * 30)
    sender = m["From"].addresses[0]
    check("sender", (sender.addr_spec, sender.display_name) == ("ada@example.com", 'Ada Lovelace, "the first"'))
    # RFC 2047 joins adjacent encoded words; `policy.default` of Python 3.12 puts a space between
    # them in a name, so the older decoder reads this one.
    name = decoded(email.message_from_bytes(data)["To"]).replace("\n", "").replace("<bob@example.org>", "").strip()
    check("recipient name", name == "Bøb Ünicode 🦀 with a rather long name indeed")
    check("no Bcc header", m["Bcc"] is None and b"dave@" not in data)
    check("extra header", m["X-Test"] == "yes")
    check("structure", m.get_content_type() == "multipart/mixed" and [p.get_content_type() for p in m.walk()][1:4]
          == ["multipart/alternative", "text/plain", "text/html"])
    check("text", m.get_body(("plain",)).get_content().replace("\r\n", "\n") == ".starts with a dot\nhello wörld\n.\nend")
    check("html", m.get_body(("html",)).get_content().strip() == "<p>hello <b>wörld</b></p>")
    files = list(m.iter_attachments())
    check("attachment names", [f.get_filename() for f in files]
          == ['données très longues with spaces and "quotes".bin', "plain.txt"])
    check("attachment bytes", files[0].get_content() == b"\0\r\n.\r\nbinary" * 1000)
    check("no defects", not any(p.defects for p in m.walk()))


def main():
    program = os.path.abspath(sys.argv[1])
    with tempfile.TemporaryDirectory() as directory:
        key, cert = certificate(directory, "server")
        _, other = certificate(directory, "other")
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(cert, key)

        for mode, auth, user in [("starttls", "PLAIN LOGIN", "ada"), ("tls", "LOGIN", "ada"), ("tls", "XOAUTH2", "oauth:ada")]:
            what = f"{mode} {auth}"
            server = Server(context, mode, auth)
            out = run(program, server, mode, cert, user)
            check(what + " sends", out.startswith("sent: 2.0.0 queued"))
            check(what + " signs in", server.who == "ada")
            secrets = [(secure, l) for secure, l in server.seen if l.startswith(("AUTH", "MAIL", "RCPT"))]
            check(what + " only inside TLS", bool(secrets) and all(secure for secure, _ in secrets))
        check("envelope", [e.split(" ")[1] for e in server.envelope]
              == ["FROM:<ada@example.com>", "TO:<bob@example.org>", "TO:<carol@example.org>", "TO:<dave@example.org>"])
        check_message(server.message)

        for kind, private in [("RSA", rsa.generate_private_key(public_exponent=65537, key_size=2048)),
                              ("Ed25519", ed25519.Ed25519PrivateKey.generate())]:
            path = os.path.join(directory, kind + ".dkim")
            with open(path, "wb") as f:
                f.write(private.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                                              serialization.NoEncryption()))
            server = Server(context, "tls", "PLAIN")
            out = run(program, server, "tls", cert, "ada", extra=[path])
            sent = server.message or b""
            check(f"DKIM {kind} verifies", out.startswith("sent:") and dkim_verifies(sent, private.public_key()))
            check(f"DKIM {kind} notices a change", not dkim_verifies(sent.replace(b"X-Test", b"X-Tesu").replace(
                b"Subject: ", b"Subject: x", 1), private.public_key()))

        for auth, user in [("PLAIN", "ada"), ("LOGIN", "ada"), ("XOAUTH2", "oauth:ada")]:
            server = Server(context, "tls", auth)
            out = run(program, server, "tls", cert, user, secret="wrong-s3cret")
            encoded = base64.b64encode(b"\0ada\0wrong-s3cret").decode()
            check(f"{auth}: a wrong password, not shown", "authentication failed (535)" in out
                  and "s3cret" not in out and encoded not in out and server.message is None)

        server = Server(context, "starttls", "PLAIN")
        out = run(program, server, "starttls", other, "ada")
        check("a certificate that is not trusted", "TLS failed" in out and not any("AUTH" in l for _, l in server.seen))

        server = Server(context, "starttls", "PLAIN", inject=True)
        out = run(program, server, "starttls", cert, "ada")
        check("injection before TLS is refused", "TLS failed" in out and not any("AUTH" in l for _, l in server.seen))

        server = Server(context, "plain", "PLAIN")
        out = run(program, server, "starttls", cert, "ada")
        check("a server without STARTTLS", "STARTTLS" in out and not any("AUTH" in l or "MAIL" in l for _, l in server.seen))


if __name__ == "__main__":
    main()
    sys.exit(1 if FAILED else 0)
