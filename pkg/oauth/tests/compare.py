#!/usr/bin/env python3
"""pkg/oauth against an authorization server written in Python, which checks the requests and
PKCE itself and signs ID tokens with the `cryptography` package (RS256, ES256, EdDSA).

usage: compare.py PROGRAM     (the built pkg/oauth/tests)
Listens on localhost only."""

import base64, hashlib, http.server, json, os, secrets, subprocess, sys, tempfile, threading, time, urllib.parse

import jwt

from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, ed25519, padding, rsa
from cryptography.hazmat.primitives.asymmetric.utils import decode_dss_signature

SECRET = "s3cr3t/+&="


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


KEYS = {"RS256": rsa.generate_private_key(public_exponent=65537, key_size=2048),
        "ES256": ec.generate_private_key(ec.SECP256R1()), "EdDSA": ed25519.Ed25519PrivateKey.generate()}


def jwk(alg):
    public = KEYS[alg].public_key()
    if alg == "RS256":
        n = public.public_numbers()
        fields = {"kty": "RSA", "n": b64(n.n.to_bytes(256, "big")), "e": b64(n.e.to_bytes(3, "big"))}
    elif alg == "ES256":
        n = public.public_numbers()
        fields = {"kty": "EC", "crv": "P-256", "x": b64(n.x.to_bytes(32, "big")), "y": b64(n.y.to_bytes(32, "big"))}
    else:
        fields = {"kty": "OKP", "crv": "Ed25519", "x": b64(public.public_bytes_raw())}
    return dict(fields, kid=alg, alg=alg, use="sig")


def sign(alg, claims):
    text = b64(json.dumps({"alg": alg, "kid": alg}).encode()) + "." + b64(json.dumps(claims).encode())
    key, data = KEYS[alg], text.encode()
    if alg == "RS256":
        signature = key.sign(data, padding.PKCS1v15(), hashes.SHA256())
    elif alg == "ES256":
        r, s = decode_dss_signature(key.sign(data, ec.ECDSA(hashes.SHA256())))
        signature = r.to_bytes(32, "big") + s.to_bytes(32, "big")
    else:
        signature = key.sign(data)
    return text + "." + b64(signature)


CODES, REFRESH, PROBLEMS = {}, {}, []


def expect(what, ok):
    if not ok:
        PROBLEMS.append(what)


# The keys with which the client proves itself, by the `kid` it sends.
CLIENT_KEYS = {
    "RsaKey": ("rsa", "RS256", rsa.generate_private_key(public_exponent=65537, key_size=2048)),
    "EcP256Key": ("p256", "ES256", ec.generate_private_key(ec.SECP256R1())),
    "Ed25519Key": ("ed25519", "EdDSA", ed25519.Ed25519PrivateKey.generate()),
}
SEEN, USED = set(), set()


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send(self, status, body=None, headers=()):
        data = json.dumps(body).encode() if body is not None else b""
        self.send_response(status)
        for name, value in headers:
            self.send_header(name, value)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def issuer(self):
        return f"http://localhost:{self.server.server_port}"

    def do_GET(self):
        url = urllib.parse.urlsplit(self.path)
        if url.path == "/.well-known/openid-configuration":
            base = self.issuer()
            self.send(200, {"issuer": base, "authorization_endpoint": base + "/authorize",
                            "token_endpoint": base + "/token", "jwks_uri": base + "/keys"})
        elif url.path == "/keys":
            self.send(200, {"keys": [jwk(alg) for alg in KEYS]})
        elif url.path == "/authorize":
            q = dict(urllib.parse.parse_qsl(url.query, strict_parsing=True))
            expect("authorization request", q["response_type"] == "code" and q["client_id"] == "app"
                   and q["redirect_uri"] == "http://localhost/cb" and q["code_challenge_method"] == "S256"
                   and q["scope"] == "openid email" and len(q["state"]) == 43 and len(q["nonce"]) == 43)
            code = secrets.token_urlsafe(16) + "+/="
            CODES[code] = q
            back = urllib.parse.urlencode({"code": code, "state": q["state"], "iss": self.issuer()})
            self.send(302, headers=[("Location", q["redirect_uri"] + "?" + back)])
        else:
            self.send(404, {})

    def do_POST(self):
        expect("form", self.headers["Content-Type"] == "application/x-www-form-urlencoded")
        body = self.rfile.read(int(self.headers["Content-Length"])).decode()
        form = dict(urllib.parse.parse_qsl(body, strict_parsing=True))
        basic = self.headers["Authorization"]
        if basic:
            user, password = base64.b64decode(basic.removeprefix("Basic ")).decode().split(":")
            user, password = urllib.parse.unquote_plus(user), urllib.parse.unquote_plus(password)
        else:
            user, password = form.get("client_id"), form.get("client_secret")
        if "client_assertion" in form:
            expect("no secret beside an assertion", not basic and "client_secret" not in form
                   and form.get("client_id") == "app"
                   and form["client_assertion_type"] == "urn:ietf:params:oauth:client-assertion-type:jwt-bearer")
            try:
                header = jwt.get_unverified_header(form["client_assertion"])
                name, alg, key = CLIENT_KEYS[header["kid"]]
                claims = jwt.decode(form["client_assertion"], key.public_key(), algorithms=[alg],
                                    audience=self.issuer() + "/token", issuer="app")
                expect("claims", claims["sub"] == "app" and claims["exp"] - claims["iat"] == 60
                       and claims["jti"] not in SEEN)
                SEEN.add(claims["jti"])
                USED.add(name)
            except Exception as e:
                expect(f"assertion: {e!r}", False)
                return self.send(401, {"error": "invalid_client"})
        elif (user, password) != ("app", SECRET):
            return self.send(401, {"error": "invalid_client"})
        grant = form["grant_type"]
        answer = {"access_token": secrets.token_urlsafe(16), "token_type": "Bearer", "expires_in": 60}
        if grant == "authorization_code":
            q = CODES.pop(form["code"], None)
            if q is None or b64(hashlib.sha256(form["code_verifier"].encode()).digest()) != q["code_challenge"] \
                    or form["redirect_uri"] != q["redirect_uri"]:
                return self.send(400, {"error": "invalid_grant"})
            now = int(time.time())
            answer["id_token"] = sign(q["sign"], {"iss": self.issuer(), "sub": "ada", "aud": "app",
                                                  "iat": now, "exp": now + 300, "nonce": q["nonce"]})
            answer["refresh_token"] = secrets.token_urlsafe(16)
            REFRESH[answer["refresh_token"]] = True
        elif grant == "refresh_token":
            if form["refresh_token"] not in REFRESH:
                return self.send(400, {"error": "invalid_grant"})
        elif grant != "client_credentials":
            return self.send(400, {"error": "unsupported_grant_type"})
        self.send(200, answer)


def main():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory() as directory:
        files = []
        for name, _, key in CLIENT_KEYS.values():
            files.append(os.path.join(directory, name + ".pem"))
            with open(files[-1], "wb") as f:
                f.write(key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                                          serialization.NoEncryption()))
        out = subprocess.run([os.path.abspath(sys.argv[1]), f"http://localhost:{server.server_port}", *files],
                             capture_output=True, text=True, timeout=60)
    server.shutdown()
    want = []
    for alg in ("RS256", "ES256", "EdDSA"):
        want += [f"{alg} signed in ada", f"{alg} code again: server 400 invalid_grant", f"{alg} refreshed: true"]
    want.append("client: Bearer")
    for kind in CLIENT_KEYS:
        want += [f"{kind} first: Bearer", f"{kind} second: Bearer"]
    ok = out.stdout.splitlines() == want and not PROBLEMS and len(USED) == 3
    print("ok the flows agree" if ok else f"FAIL {PROBLEMS}\n{out.stdout}{out.stderr}")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
