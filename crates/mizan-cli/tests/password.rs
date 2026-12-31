//! `std.password` (docs/stdlib.md) in the interpreter and both native backends, which must agree.
//! The interpreter runs the memory-filling loop in Rust and the native builds run the Mizan one,
//! so each vector checks both. Vectors: RFC 9106, 5.3, and argon2-cffi 25.1.0 (the reference C
//! implementation of Argon2), which also wrote the stored hashes.
#[path = "support/tmp.rs"]
mod tmp;

#[path = "support/loopback.rs"]
mod loopback;

const PROGRAM: &str = r##"module main
import std.encoding.{Hex}
import std.password.{Argon2, Password}
import std.rand.{SecureRandom}

fn repeated(n: Int, byte: Int) -> Bytes {
  var b = Bytes.empty()
  for _ in 0..<n {
    b.push(byte)
  }
  b
}

fn raw(out: Out, pw: String, salt: String, cost: Argon2, want: String) {
  let got = cost.derive(
    Bytes.from_text(pw),
    salt: Bytes.from_text(salt),
    secret: Bytes.empty(),
    data: Bytes.empty(),
    length: want.len() / 2,
  )
  out.print_line("raw ${Hex.encode(got) == want}")
}

fn stored(out: Out, pw: String, hash: String) {
  out.print_line(
    "stored ${Password.verify(pw, hash: hash)} ${Password.verify(pw + "x", hash: hash)} ${Password.needs_rehash(hash)}",
  )
}

fn refused(out: Out, hash: String, want: String) {
  let got = match Password.verify("correct horse", hash: hash) {
    Ok(b) => "verified ${b}"
    Err(e) => e.code()
  }
  if got != want { out.print_line("WRONG ${hash}: ${got}") }
  out.print_line("refused ${got} ${Password.needs_rehash(hash)}")
}

fn main(sys: System) {
  // RFC 9106, 5.3
  let rfc = Argon2(memory_kib: 32, passes: 3, lanes: 4).derive(
    repeated(32, byte: 1),
    salt: repeated(16, byte: 2),
    secret: repeated(8, byte: 3),
    data: repeated(12, byte: 4),
    length: 32,
  )
  sys.out.print_line(Hex.encode(rfc))
  raw(sys.out, pw: "password", salt: "somesalt", cost: Argon2(memory_kib: 8, passes: 1, lanes: 1), want: "f137f8e186a403a679ccd0606e5ab5dcdafe43c1640855ac8c6e33e9bd63eeb3")
  raw(sys.out, pw: "", salt: "12345678", cost: Argon2(memory_kib: 64, passes: 2, lanes: 1), want: "086b438f26276f9f4100f27f50814ea3")
  raw(sys.out, pw: "a".repeat(200), salt: "0123456789abcdef", cost: Argon2(memory_kib: 100, passes: 3, lanes: 3), want: "a530b5ea6d66d65a0e2e3c1a70eed18e251e828d4d48871d111fccf9e50231b1631ebbc25ec78e7107e7f46ded5e1f31b6ff18d3466d69df94c2dd98482f7001")
  raw(sys.out, pw: "password", salt: "somesalt", cost: Argon2(memory_kib: 1024, passes: 2, lanes: 4), want: "3da876e4f3901988549bc23710e895ce863e9f94cb14a5adcf2dc7b71f49aa9e8ff4545cf55cc8a7cc26c0fd9393b6a6d1947ce274576c40eedbb5fa2a88f77fa0")
  raw(sys.out, pw: "pw", salt: "somesalt", cost: Argon2(memory_kib: 2048, passes: 1, lanes: 1), want: "a21124c4806ef2381c9f00e188af6aa2ee7ee0481b4a784510a1d3562d0e9e5e622f891ffbdb0dfffc6e60d774a1087275e6059e0bca954843a33c608ffb00c9385d4afe70893a9adaa52aa437a041972d7cb899b52d2227cffe727bf29388c4134d175c072500912f346b415d4e5cab248eb3ab64399cd2a7f833ee39d62d0f50d003b040c86e833f07ee92a76c39c644c3657f67ff37fa40088610f0167c4ab9de58f4670e10a8d4909b740c258e4e8a87bf221f867d85552e9b1a8ccaac6e5bd61cac20ba1048")
  stored(sys.out, pw: "correct horse", hash: "$argon2id$v=19$m=64,t=2,p=1$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8")
  stored(sys.out, pw: "pässwörd ✓", hash: "$argon2id$v=19$m=256,t=1,p=2$YWJjZGVmZ2g$0tTjsUqt3Jt8Kg559CQyBw")
  stored(sys.out, pw: "password", hash: "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHQ$PL01amPyeUuxG7H0vIr5X+qHkZvWnHmGBGXFYvh8z2E")
  refused(sys.out, hash: "", want: "password.malformed")
  refused(sys.out, hash: "$argon2id$", want: "password.malformed")
  refused(sys.out, hash: "$argon2i$v=19$m=64,t=2,p=1$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8", want: "password.malformed")
  refused(sys.out, hash: "$argon2id$v=16$m=64,t=2,p=1$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8", want: "password.malformed")
  refused(sys.out, hash: "$argon2id$v=19$m=064,t=2,p=1$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8", want: "password.malformed")
  refused(sys.out, hash: "$argon2id$v=19$m=-64,t=2,p=1$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8", want: "password.malformed")
  refused(sys.out, hash: "$argon2id$v=19$m=64,t=99999999999999999999,p=1$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8", want: "password.malformed")
  refused(sys.out, hash: "$argon2id$v=19$m=4194304,t=2,p=1$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8", want: "password.too_costly")
  refused(sys.out, hash: "$argon2id$v=19$m=64,t=1000000,p=1$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8", want: "password.too_costly")
  refused(sys.out, hash: "$argon2id$v=19$m=64,t=2,p=0$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8", want: "password.too_costly")
  refused(sys.out, hash: "$argon2id$v=19$m=64,t=2,p=17$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8", want: "password.too_costly")
  refused(sys.out, hash: "$argon2id$v=19$m=262144,t=3,p=1$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8", want: "password.too_costly")
  refused(sys.out, hash: "$argon2id$v=19$m=64,t=2,p=1$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8=", want: "password.malformed")
  refused(sys.out, hash: "$argon2id$v=19$m=64,t=2,p=1$c29tZXNhbHQxMjM0NTY3OA$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8$x", want: "password.malformed")
  refused(sys.out, hash: "$argon2id$v=19$m=64,t=2,p=1$c29tZXNhbHQxMjM0NTY3OA$YWJj", want: "password.malformed")
  refused(sys.out, hash: "$argon2id$v=19$m=64,t=2,p=1$YWJj$poz2RbN5/EtUG8PRX3SAK2voWAiA06zZBqIdaVB/oI8", want: "password.malformed")
  // new hashes, with predictable salts so that the backends can be compared
  let random = SecureRandom.fake(7)
  let cheap = Argon2(memory_kib: 64, passes: 1, lanes: 1)
  let a = Password.hash_with("s3cret", params: cheap, random: random)
  let b = Password.hash_with("s3cret", params: cheap, random: random)
  sys.out.print_line(a)
  sys.out.print_line("${a != b} ${Password.verify("s3cret", hash: b)} ${Password.needs_rehash(a)}")
  let full = Password.hash("s3cret", random: random)
  sys.out.print_line(full)
  sys.out.print_line("${Password.verify("s3cret", hash: full)} ${Password.needs_rehash(full)}")
}
"##;

#[test]
fn argon2id_vectors_and_stored_hashes() {
    let (code, out, err) = loopback::run("password", PROGRAM);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659");
    assert_eq!(lines.iter().filter(|l| **l == "raw true").count(), 5, "{out}");
    let verified: Vec<&&str> = lines.iter().filter(|l| l.starts_with("stored ")).collect();
    // the last stored hash has the recommended cost but a short salt
    assert_eq!(verified, [&"stored Ok(true) Ok(false) true", &"stored Ok(true) Ok(false) true", &"stored Ok(true) Ok(false) true"], "{out}");
    assert!(!out.contains("WRONG"), "{out}");
    assert_eq!(lines.iter().filter(|l| l.starts_with("refused password.") && l.ends_with(" true")).count(), 16, "{out}");
    assert!(out.contains("true Ok(true) true") && out.ends_with("Ok(true) false\n"), "{out}");
    assert!(out.contains("$argon2id$v=19$m=19456,t=2,p=1$"), "{out}");
}
