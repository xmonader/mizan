//! `std.secret` (docs/stdlib.md): a `Secret` shows as `***` in every place values are displayed,
//! the same in the interpreter and both native backends.
#[path = "support/tmp.rs"]
mod tmp;

#[path = "support/loopback.rs"]
mod loopback;

const HEADER: &str = r#"module main
import std.secret.{Secret}
import std.tls.{TlsServerConfig}

record Config { user: String, password: Secret[String], key: Option[Secret[Bytes]] }

enum Holder { Has(s: Secret[String]) }

@derive(Json)
record Stored { user: String, password: Secret[String] }

fn config() -> Config = Config(
  user: "u",
  password: Secret.new("hunter2"),
  key: Some(Secret.new(Bytes.from_text("kk"))),
)
"#;

fn run(name: &str, body: &str) -> (i32, String, String) {
    loopback::run(name, &format!("{HEADER}{body}"))
}

fn no_leak(text: &str) {
    for secret in ["hunter2", "6b 6b", "107, 107", "PRIVATE"] {
        assert!(!text.contains(secret), "`{secret}` is in:\n{text}");
    }
}

#[test]
fn a_secret_does_not_print() {
    let (code, out, err) = run(
        "secret_show",
        r#"
fn main(sys: System) {
  let s = Secret.new("hunter2")
  sys.out.print_line("${s} ${config()}")
  sys.out.print_line("${[s]} ${Some(s)} ${(s, 1)} ${Has(s: s)} ${Secret.new(5)} ${Secret.new(s)}")
  let stored = Stored(user: "u", password: s)
  sys.out.print_line(stored.to_json() + " ${stored} " + s.to_json())
  sys.out.print_line("${Stored.from_json(stored.to_json()).is_err()} ${Stored.from_json("{\"user\":\"a\",\"password\":\"hunter2\"}")}")
  sys.out.print_line("${TlsServerConfig.new("CHAIN", key_pem: "PRIVATE")}")
  sys.out.print_line("${s.expose().len()} ${s == Secret.new("hunter2")}")
}
"#,
    );
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let want = [
        r#"*** Config(user: "u", password: ***, key: Some(***))"#,
        "[***] Some(***) (***, 1) Has(s: ***) *** ***",
        r#"{"user":"u","password":"***"} Stored(user: "u", password: ***) "***""#,
        r#"true Ok(Stored(user: "a", password: ***))"#,
        r#"TlsServerConfig(cert_chain_pem: "CHAIN", key_pem: ***, alpn: [])"#,
        "7 true",
    ];
    assert_eq!(out.lines().collect::<Vec<_>>(), want);
}

#[test]
fn failure_messages_do_not_print_a_secret() {
    let cases = [
        ("secret_requires", "fn check(c: Config) -> Int\n  requires c.user == \"x\"\n{\n  1\n}\n\nfn main(sys: System) {\n  let _ = check(config())\n}\n"),
        ("secret_exposed", "fn check(c: Config) -> Int\n  requires c.password.expose().len() > 100\n{\n  1\n}\n\nfn main(sys: System) {\n  let _ = check(config())\n}\n"),
        ("secret_ensures", "fn check(c: Config) -> Int\n  ensures result > c.user.len()\n{\n  0\n}\n\nfn main(sys: System) {\n  let _ = check(config())\n}\n"),
        ("secret_assert", "fn main(sys: System) {\n  let c = config()\n  assert c.password == Secret.new(\"other\")\n}\n"),
    ];
    for (name, body) in cases {
        let (code, out, err) = run(name, body);
        assert!(code != 0 && err.contains("***"), "{name}: {code} {out}{err}");
        // The source lines quoted in the message are the program's own text.
        let values: String = err.lines().filter(|l| l.trim_start().starts_with("= ")).collect();
        no_leak(&values);
    }
}
