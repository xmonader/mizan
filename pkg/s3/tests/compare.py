#!/usr/bin/env python3
"""pkg/s3 against a small S3 server written in Python that checks every signature, in headers and
in presigned URLs, with `botocore`, the signer of the AWS SDK.

usage: compare.py PROGRAM     (the built pkg/s3/tests)
Listens on localhost only."""

import hashlib, hmac, http.server, os, subprocess, sys, tempfile, threading, urllib.parse
from xml.sax.saxutils import escape
import xml.etree.ElementTree as ET

from botocore.auth import S3SigV4Auth, S3SigV4QueryAuth
from botocore.awsrequest import AWSRequest
from botocore.credentials import Credentials

KEY, SECRET, TOKEN, REGION = "test-access", "test/secret+key", "session/token+=", "eu-test-1"
OBJECTS, UPLOADS, PROBLEMS, PARTS = {}, {}, [], []


def problem(text):
    PROBLEMS.append(text)


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body=b"", headers=()):
        self.send_response(status)
        for name, value in headers:
            self.send_header(name, value)
        if not any(n.lower() == "content-length" for n, _ in headers):
            self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def fail(self, status, code, message):
        self.reply(status, f"<Error><Code>{code}</Code><Message>{escape(message)}</Message></Error>".encode())

    def verified(self, body):
        """Signs the request again with botocore and compares."""
        url = f"http://{self.headers['Host']}{self.path}"
        split = urllib.parse.urlsplit(url)
        query = urllib.parse.parse_qsl(split.query, keep_blank_values=True)
        given = dict(query)
        credentials = Credentials(KEY, SECRET, TOKEN)
        if "X-Amz-Signature" in given:
            rest = [(k, v) for k, v in query if not k.startswith("X-Amz-")]
            bare = urllib.parse.urlunsplit(split._replace(query=urllib.parse.urlencode(rest)))
            signer = S3SigV4QueryAuth(credentials, "s3", REGION, expires=int(given["X-Amz-Expires"]))
            request = AWSRequest(self.command, bare)
            request.context["timestamp"] = given["X-Amz-Date"]
            signer._modify_request_before_signing(request)
            wanted = given["X-Amz-Signature"]
        else:
            parts = dict(p.strip().split("=", 1) for p in self.headers["Authorization"].split(" ", 1)[1].split(","))
            signed = parts["SignedHeaders"].split(";")
            signer = S3SigV4Auth(credentials, "s3", REGION)
            request = AWSRequest(self.command, url, headers={n: self.headers[n] for n in signed}, data=body)
            request.context["timestamp"] = self.headers["x-amz-date"]
            wanted = parts["Signature"]
            if self.headers["x-amz-content-sha256"] != hashlib.sha256(body).hexdigest():
                return problem("payload hash")
            must = {"host", "x-amz-date", "x-amz-content-sha256", "x-amz-security-token"}
            must |= {n.lower() for n in self.headers if n.lower().startswith("x-amz-") or n.lower() == "content-type"}
            if not must <= set(signed):
                return problem(f"not signed: {must - set(signed)}")
            if self.headers["x-amz-security-token"] != TOKEN:
                return problem("session token")
        canonical = signer.canonical_request(request)
        signature = signer.signature(signer.string_to_sign(request, canonical), request)
        if not hmac.compare_digest(signature, wanted):
            return problem(f"signature of {self.command} {self.path}\n{canonical}")
        return True

    def handle_any(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        if not self.verified(body):
            return self.fail(403, "SignatureDoesNotMatch", "no")
        split = urllib.parse.urlsplit(self.path)
        q = dict(urllib.parse.parse_qsl(split.query, keep_blank_values=True))
        bucket, _, key = urllib.parse.unquote(split.path[1:]).partition("/")
        if bucket != "bucket":
            return self.fail(404, "NoSuchBucket", bucket)
        m = self.command
        if m == "GET" and q.get("list-type") == "2":
            return self.list(q)
        if m == "POST" and "uploads" in q:
            UPLOADS["id/1+=" + key] = (key, self.headers["Content-Type"], {})
            return self.reply(200, f"<InitiateMultipartUploadResult><UploadId>id/1+={escape(key)}</UploadId></InitiateMultipartUploadResult>".encode())
        if "uploadId" in q:
            upload = UPLOADS.get(q["uploadId"])
            if upload is None:
                return self.fail(404, "NoSuchUpload", "gone")
            if m == "PUT":
                etag = f'"{hashlib.md5(body).hexdigest()}"'
                upload[2][int(q["partNumber"])] = (etag, body)
                return self.reply(200, headers=[("ETag", etag)])
            if m == "DELETE":
                del UPLOADS[q["uploadId"]]
                return self.reply(204)
            chosen = [(int(p.find("PartNumber").text), p.find("ETag").text) for p in ET.fromstring(body).findall("Part")]
            if [n for n, _ in chosen] != list(range(1, len(upload[2]) + 1)) or any(upload[2][n][0] != e for n, e in chosen):
                return self.fail(400, "InvalidPart", "parts")
            if any(len(upload[2][n][1]) < 5 * 1024 * 1024 for n, _ in chosen[:-1]):
                return self.fail(400, "EntityTooSmall", "parts")
            PARTS.append(len(chosen))
            OBJECTS[key] = (b"".join(upload[2][n][1] for n, _ in chosen), upload[1], {})
            del UPLOADS[q["uploadId"]]
            return self.reply(200, b'<CompleteMultipartUploadResult><ETag>"all-3"</ETag></CompleteMultipartUploadResult>')
        if m == "PUT":
            meta = {n.lower(): v for n, v in self.headers.items() if n.lower().startswith("x-amz-meta-")}
            OBJECTS[key] = (body, self.headers.get("Content-Type") or "binary/octet-stream", meta)
            return self.reply(200, headers=[("ETag", f'"{hashlib.md5(body).hexdigest()}"')])
        if m == "DELETE":
            OBJECTS.pop(key, None)
            return self.reply(204)
        if key not in OBJECTS:
            return self.fail(404, "NoSuchKey", "The specified key does not exist.")
        data, kind, meta = OBJECTS[key]
        headers = [("Content-Type", kind), ("ETag", f'"{hashlib.md5(data).hexdigest()}"'),
                   ("Last-Modified", "Thu, 01 Jan 2026 00:00:00 GMT"), *meta.items()]
        if m == "HEAD":
            return self.reply(200, headers=headers + [("Content-Length", str(len(data)))])
        if self.headers["Range"]:
            first, last = map(int, self.headers["Range"].removeprefix("bytes=").split("-"))
            return self.reply(206, data[first:last + 1], headers)
        return self.reply(200, data, headers)

    def list(self, q):
        prefix, delimiter = q.get("prefix", ""), q.get("delimiter", "")
        keys, folders = [], []
        for key in sorted(k for k in OBJECTS if k.startswith(prefix)):
            rest = key[len(prefix):]
            if delimiter and delimiter in rest:
                folder = prefix + rest.split(delimiter)[0] + delimiter
                if folder not in folders:
                    folders.append(folder)
            else:
                keys.append(key)
        keys = [k for k in keys if k > q.get("continuation-token", "")]
        most = int(q["max-keys"])
        out = "".join(f"<Contents><Key>{escape(k)}</Key><Size>{len(OBJECTS[k][0])}</Size><ETag>&quot;e&quot;</ETag>"
                      "<LastModified>2026-01-01T00:00:00.000Z</LastModified></Contents>" for k in keys[:most])
        out += "".join(f"<CommonPrefixes><Prefix>{escape(f)}</Prefix></CommonPrefixes>" for f in folders)
        if len(keys) > most:
            out += f"<IsTruncated>true</IsTruncated><NextContinuationToken>{escape(keys[most - 1])}</NextContinuationToken>"
        else:
            out += "<IsTruncated>false</IsTruncated>"
        self.reply(200, ('<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">'
                         + out + "</ListBucketResult>").encode())

    do_GET = do_PUT = do_POST = do_DELETE = do_HEAD = handle_any


WANT = """get: hello world
range: world
head: 11 text/plain [("color", "dark  blue")]
page: 2 true
all: ["many/0", "many/1", "many/2", "many/3", "many/4"]
folders: ["dir one/", "many/"]
download: 11534336 Some(11534336) true
presigned: 200 by link
deleted: true
missing: the server refused (404 NoSuchKey): The specified key does not exist.
missing: the server refused (404 NoSuchKey): The specified key does not exist."""


def main():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory() as directory:
        out = subprocess.run([os.path.abspath(sys.argv[1]), f"http://localhost:{server.server_port}", directory],
                             capture_output=True, text=True, timeout=120)
    server.shutdown()
    big = OBJECTS.get("big", (b"",))[0]
    ok = (out.stdout.strip() == WANT and not PROBLEMS and big == b"0123456789abcdef" * 720896
          and PARTS == [3] and OBJECTS.get("whole", (b"",))[0] == big and not UPLOADS and "signed/é file" in OBJECTS)
    print("ok the server agrees" if ok else f"FAIL {PROBLEMS} {PARTS}\n{out.stdout}{out.stderr}")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
