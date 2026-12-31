# s3

A client for Amazon S3 and services that speak its protocol: put, get, head, delete, listing,
multipart upload, streaming and presigned URLs, signed with Signature Version 4. Written in
Mizan.

```toml
[dependencies]
s3 = { git = "https://...", rev = "<commit>", dir = "pkg/s3", allow = ["Clock", "Fs", "Net"] }
```

```mizan
module main

import s3.client.{S3Client, S3Config}
import s3.error.{S3Error}
import std.secret.{Secret}

fn copy(sys: System, secret: Secret[String], data: Bytes) -> Result[Bytes, S3Error] {
  let config = S3Config(
    endpoint: "https://s3.eu-west-1.amazonaws.com",
    region: "eu-west-1",
    access_key: "AKIAIOSFODNN7EXAMPLE",
    secret_key: secret,
  )
  let s3 = S3Client.new(sys.net, clock: sys.clock, config: config)?
  let _ = s3.put("my-bucket", key: "reports/june.pdf", data: data, content_type: "application/pdf")?
  s3.get("my-bucket", key: "reports/june.pdf")
}

fn main(sys: System) {}
```

[`examples/s3cp`](examples/s3cp) uploads files and makes links from the command line.

## Interface

| Call on an `S3Client` | Gives |
| --- | --- |
| `put(bucket, key:, data:, content_type:, metadata:)` | the ETag |
| `get(bucket, key:, bytes: None)` | the object, or a range of it, up to `max_object` |
| `head(bucket, key:)`, `delete(bucket, key:)` | `S3Info`; nothing |
| `list(bucket, prefix:, limit:)` | every `S3Object` under a prefix |
| `list_page(bucket, prefix:, delimiter:, token:, page_size:)` | one `S3Page`: objects, "folders", the next token |
| `download(bucket, key:, limit:)` | an `S3Download`: `read()` gives pieces of up to 64 KiB |
| `put_file(bucket, key:, fs:, path:, content_type:, part_size:)` | streams a file, in parts when large |
| `start_upload`, `upload_part`, `complete_upload`, `abort_upload` | multipart upload |
| `presign(method, bucket:, key:, expires:)` | a URL for one `GET`, `PUT`, `HEAD` or `DELETE` |

`S3Config(endpoint:, region:, access_key:, secret_key:, session_token: None, path_style: true,
allow_http: false, tls: None, timeout: 60.seconds, max_object: 67_108_864)`. The secret key and
token are `Secret[String]`. Errors are `s3.error.S3Error` with `message()` and `is_not_found()`.

A presigned URL is a capability: whoever has it can do that one thing until it expires.

## Not supported

Creating and configuring buckets, ACLs and policies; copying on the server; versions;
server-side encryption headers; conditional requests; chunked signing (`put_file` uses parts);
retries; parallel parts; reading credentials from the files of the AWS tools. Keys with control
characters that XML cannot hold are not listed correctly.

## Tests

`mizan run pkg/s3/tests` checks the signing against the examples of the S3 documentation and the
handling of answers. `tests/compare.py` runs the built tests against a small server in Python
that verifies every signature with `botocore`. Neither has been run against Amazon or MinIO.
