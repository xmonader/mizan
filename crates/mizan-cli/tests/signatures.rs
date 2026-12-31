//! Signature verification of `std.crypto` (docs/stdlib.md) in the interpreter and both native
//! backends. Keys and signatures were made with Python's `cryptography` 51 (OpenSSL); the last
//! two lines are RFC 8032, 7.1.
#[path = "support/tmp.rs"]
mod tmp;

#[path = "support/loopback.rs"]
mod loopback;

const PROGRAM: &str = r##"module main

import std.crypto.{PublicKey, KeyError, KeyKind, SignatureAlgorithm}
import std.encoding.{Hex}
import std.json.{Json}

fn json(text: String) -> Json = match Json.parse(text) {
  Ok(j) => j
  Err(_) => JsonNull
}

fn hex(text: String) -> Bytes = match Hex.decode(text) {
  Ok(b) => b
  Err(_) => Bytes.empty()
}

fn flipped(b: Bytes, at: Int) -> Bytes {
  var out = b
  out[at] = out[at].bit_xor(1)
  out
}

// The signature verifies; changed in any place, cut, for another message or read as another
// algorithm it does not.
fn check(out: Out, key: PublicKey, alg: SignatureAlgorithm, msg: Bytes, sig: String) {
  let s = hex(sig)
  let good = key.verify(alg, message: msg, signature: s)
  var bad = 0
  for at in [0, s.len() / 2, s.len() - 1] {
    if key.verify(alg, message: msg, signature: flipped(s, at: at)) { bad += 1 }
  }
  if key.verify(alg, message: flipped(msg, at: 0), signature: s) { bad += 1 }
  if key.verify(alg, message: msg, signature: s.take(s.len() - 1)) { bad += 1 }
  if key.verify(alg, message: msg, signature: s.concat(Bytes.zeros(1))) { bad += 1 }
  if key.verify(alg, message: msg, signature: Bytes.empty()) { bad += 1 }
  for other in [RsaPkcs1Sha256, RsaPssSha256, EcdsaP256Sha256Raw, Ed25519Signature] {
    if other != alg and key.verify(other, message: msg, signature: s) { bad += 1 }
  }
  out.print_line("sig ${alg} ${good} ${bad}")
}

fn refused(out: Out, r: Result[PublicKey, KeyError]) {
  match r {
    Ok(k) => out.print_line("ACCEPTED ${k.kind()}")
    Err(e) => out.print_line("refused ${e.code()}")
  }
}

// RFC 8032, 7.1, tests 1 and 2
fn rfc8032(out: Out) -> Result[Unit, KeyError] {
  let cases = [
    (
      "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
      "",
      "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    ),
    (
      "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
      "72",
      "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
    ),
  ]
  for c in cases {
    let key = PublicKey.from_der(hex("302a300506032b6570032100" + c.0))?
    out.print_line(
      "rfc8032 ${key.verify(Ed25519Signature, message: hex(c.1), signature: hex(c.2))}",
    )
  }
  Ok(())
}

fn main(sys: System) -> Result[Unit, KeyError] {
  let msg = Bytes.from_text("the message that was signed")
  let rsa_pem = PublicKey.from_pem("-----BEGIN PUBLIC KEY-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA2S5+qN+hRS5NUSlQc9VV\n2lQFoMVt0MZv0iCQwp995j0oiUiVKX6OB2u1LCdASZc9LKGKGLdE6ukR//NuF51S\nhXbEsmEKjRwmgCmv3CM2wSHqZXX9JVsjpSa7OUjQXwOgQfXZgbHq3EveWKqATlQ0\nwCkfMd8b1YqbETUppD63otp+5Al2DOlS+uc7M1n2deSZWtC3niMvYhBaFKofOSF/\nN38R47uSok6Fys+f9SR8007uEGsCMLZzYW8F8KJhTBcN8GtImsSLaQeEs7X60MNL\naI8eHNaEY6b/yuGYa8nymolpd7CSBselGFt2nM8/WODrBqZ/eCB5V4e35vi5Bqjg\nqQIDAQAB\n-----END PUBLIC KEY-----\n")?
  let rsa_jwk = PublicKey.from_jwk(json("{\"kty\": \"RSA\", \"n\": \"2S5-qN-hRS5NUSlQc9VV2lQFoMVt0MZv0iCQwp995j0oiUiVKX6OB2u1LCdASZc9LKGKGLdE6ukR__NuF51ShXbEsmEKjRwmgCmv3CM2wSHqZXX9JVsjpSa7OUjQXwOgQfXZgbHq3EveWKqATlQ0wCkfMd8b1YqbETUppD63otp-5Al2DOlS-uc7M1n2deSZWtC3niMvYhBaFKofOSF_N38R47uSok6Fys-f9SR8007uEGsCMLZzYW8F8KJhTBcN8GtImsSLaQeEs7X60MNLaI8eHNaEY6b_yuGYa8nymolpd7CSBselGFt2nM8_WODrBqZ_eCB5V4e35vi5BqjgqQ\", \"e\": \"AQAB\"}"))?
  sys.out.print_line("same rsa ${rsa_pem.to_der() == rsa_jwk.to_der()} ${rsa_pem.kind()}")
  let p256_pem = PublicKey.from_pem("-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE3kj+5k0D/tR6n9PFdt7Qj9sCykjB\nuaMQEzMMeF7xdNlr98M/YQdA0oDQ5oehMJs1lnvDfMxKvr2+2GskYVWBug==\n-----END PUBLIC KEY-----\n")?
  let p256_jwk = PublicKey.from_jwk(json("{\"kty\": \"EC\", \"crv\": \"P-256\", \"x\": \"3kj-5k0D_tR6n9PFdt7Qj9sCykjBuaMQEzMMeF7xdNk\", \"y\": \"a_fDP2EHQNKA0OaHoTCbNZZ7w3zMSr69vthrJGFVgbo\"}"))?
  sys.out.print_line("same p256 ${p256_pem.to_der() == p256_jwk.to_der()} ${p256_pem.kind()}")
  let p384_pem = PublicKey.from_pem("-----BEGIN PUBLIC KEY-----\nMHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEq3lVZbwYlflHwL0DUOsgdExQlb60dyQv\nTUu7DrPmaAJhLMryYxO8t6La/ndRMsSdhd3OXdOrePjrctUhomSJhnEnTD0l0lnH\nKlarty/j3ywwwQpGN5zMSFlVPwgGDpT3\n-----END PUBLIC KEY-----\n")?
  let p384_jwk = PublicKey.from_jwk(json("{\"kty\": \"EC\", \"crv\": \"P-384\", \"x\": \"q3lVZbwYlflHwL0DUOsgdExQlb60dyQvTUu7DrPmaAJhLMryYxO8t6La_ndRMsSd\", \"y\": \"hd3OXdOrePjrctUhomSJhnEnTD0l0lnHKlarty_j3ywwwQpGN5zMSFlVPwgGDpT3\"}"))?
  sys.out.print_line("same p384 ${p384_pem.to_der() == p384_jwk.to_der()} ${p384_pem.kind()}")
  let ed_pem = PublicKey.from_pem("-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAazSteM8F/RHKtDBA+U4fOmXeB5ZBE6bi50R7okDuTqE=\n-----END PUBLIC KEY-----\n")?
  let ed_jwk = PublicKey.from_jwk(json("{\"kty\": \"OKP\", \"crv\": \"Ed25519\", \"x\": \"azSteM8F_RHKtDBA-U4fOmXeB5ZBE6bi50R7okDuTqE\"}"))?
  sys.out.print_line("same ed ${ed_pem.to_der() == ed_jwk.to_der()} ${ed_pem.kind()}")
  check(sys.out, key: rsa_pem, alg: RsaPkcs1Sha256, msg: msg, sig: "9620af4029c2e179bea9dd11742790df31b496b2e94ea70925f6a5e081b6023831b805776d72b2dbbc897e73cbc1546dd4c658cf345f52d1fa5b89373c819fc6b1739f3418664607160372f207d5918289eeab440103a5d22b5c5564095ffe71650d73f56c0115577f997d42a0c552f20eb38786cc15934187d20ee7b281dc33d31789593d32d7d994243d2546bfb0d10349ff96b9923a39642e56fcd87821670f95655282393c8b2496f18b5ee7982d607b2657f9ebfd9f2c0209c5198ed0d82f7ef768a70bbae47fe7c51bee3be5057db17ac8de9d1240adf84e7b481b66923f2c009810e6153a689135b904012971fdacc960c5662f57788b99b457f8299f")
  check(sys.out, key: rsa_pem, alg: RsaPssSha256, msg: msg, sig: "af6a3b1b947cdd7d082847b719751780ba4cd937289695a6c25321eb0c6eb616e2ea912d504bddf2a7c7b2ce2145d3a3d3d323f0879d3c00bde59e86da8cfe9916e5d874511f0087823f172a43b5ad08339b95d4a31f428c71eb6c5a9dcc93bc28e6b3fd3f976b016699cd0f67de48a147f6274ea50e917a627967e41bd212c9ff425577463a28ee0e7839b3123b1d74dd4c2c20ea152c25ea5c22ae1d6575ee4e9ba270b13c66a8b51068d47f222971963bca1be06823a8eecdf2127804fc6584688da5417742db4732214b018df2b820f39f156e50d7acd24d8a8fbd20e43aa1e5c0a407605df9f0342f19c7102170ad86edf2d35b3aad02e7deb98d0d048d")
  check(sys.out, key: rsa_pem, alg: RsaPkcs1Sha384, msg: msg, sig: "1153d00028b7be26ca17bb35bed1fd19397338e786bd32909b8d5e3b289142c28d35435e7ec8614aef78940e57df9a28e1fb31ca82b3584240be538d28f7c3930234c0c5c3903f2118ced2f56dca5ded5fe63176beef8afc08b6dc249c07e26bf8f20f026c42056c5d7d22db66b13a6bd5f45b975e660d368e775f66c3c1f2abb078e0662bbacc19d5593614a15229417d15b7f63315150994faf4a8f41ce5f3b7cc27f497fa334d595c7a8b83ac86fbff1c84d1988c084d304e683fa9cd78670207856f093a87798be4f537d8678d1d173e9762a96e435844c842dd5af5a54b2d010742e32d1bc225629009b979848a41f597df4257d531dae9283bddf6d480")
  check(sys.out, key: rsa_pem, alg: RsaPssSha384, msg: msg, sig: "b41368224796ec6c7f19fa6b4be54820450127caac14a85e27ff0f56aca33b6c6bc76e54bf2ef467211e9e088cb01af5a4c1f026b94d9cb0f1675d20a0bed800c8952c1cbc27a55ddafe60d83f6fca15e67ce2fdf7bf96e08b9ae5aa0fad46463fc630eb5be72fe1f71ba0f187928bc202fb22f1ccdf98ba68344619e9ef613b45e94df2c8a297fd402b6f2808521c1542d6f4e5a51410b37110ac2a5aeb4d9b612aae71dfd29247ee4fb8e7e7b0643017af641da4a5e1ad4a3f6eb2ed1fb7d99e831cac27967b4d3e248bad202ddffe16727a53a975f30630f12cca07fad414ca8f1603b64f910617c4647408432c32f3c2be8580d00e5404e462244bac4351")
  check(sys.out, key: rsa_pem, alg: RsaPkcs1Sha512, msg: msg, sig: "3d97d6529626ea11c713849a213ebd3da72b07a434246fcc2b845ea58c3408b7f1738260903093903e6eb7aff7ad1c9a8fe9e9c6a78649ce190eb6d63d37a94c9adad7016e064ead50cbbbd8fa267fcaf328c2a7cb1c8977d120aad05864b7a2bbef4bc0be045c289a3db4afb9cebdba3dfa02284175e8a3194864afbf6b59b6524ab75d74b55ace39efafe5686c5b49b7cece997376141396d0f79b31edfe1ae48b0b844c6799274c83e17a3943167c6ff20e0622ff406e701b1c530c4ee03ef37846b38afecb358aff5741d6586a1b5c84e9eb26ec8cb0302a58bfc4cd3b3983525e038a4690ba2672b44ae3e6d613a1457f3cff55966f6d98928bd20d1e9c")
  check(sys.out, key: rsa_pem, alg: RsaPssSha512, msg: msg, sig: "02f60877a508ea929cb00d16fb0d9d015a882429c04246cfd8af2a442f1420ebd54abe668127ff4a1179a53f8af842ce1e4fb0a1f314a14f84475256344dde9e1f080e3eaace50f339698d7e6068b54ec64bc8b4b3bebd46bc2b30360a4268ccb014144728dce28e28dc51737d5f8fc96495ecb40f05d6c41ae78d96d1e53e7e8d738d6111aa419e2dd1458767571bcace4819cccc73bcec45c7ad28adbdf8ca104c90878fb63526a5990cc899c4e61a57cd8c94186fc688afaf8925e90e04135425f3b572922c93600d0f3055175dd437cf1e5a0fe72c8c416fe58ca3b44ca3a8b16ff676e1b4603620dcb0e20a24032168a0001041f91bf4855ca28e946390")
  check(sys.out, key: p256_pem, alg: EcdsaP256Sha256, msg: msg, sig: "3046022100f0cd7500f20c87a63fe02fea3fc64f01d2fc4700b70c43b622a72b71234a428b022100acfd82b72b0dbab584ccda3fb1ac014640ed5beb7b2b2a08f455e5774d73363e")
  check(sys.out, key: p256_pem, alg: EcdsaP256Sha256Raw, msg: msg, sig: "f0cd7500f20c87a63fe02fea3fc64f01d2fc4700b70c43b622a72b71234a428bacfd82b72b0dbab584ccda3fb1ac014640ed5beb7b2b2a08f455e5774d73363e")
  check(sys.out, key: p384_pem, alg: EcdsaP384Sha384, msg: msg, sig: "3065023100bc7ae94b3f1565814d9ba7a6dcd87c01e3e9db0357e160f004a7262faa6e6ba7e88997f002f61aeea71309d3e4b8f64e02305ee61b86e959d56f75d40326560f426066c111e66e5ddb2c2dad16b7c29f16af3de88538bc5a59067264bad942348acb")
  check(sys.out, key: p384_pem, alg: EcdsaP384Sha384Raw, msg: msg, sig: "bc7ae94b3f1565814d9ba7a6dcd87c01e3e9db0357e160f004a7262faa6e6ba7e88997f002f61aeea71309d3e4b8f64e5ee61b86e959d56f75d40326560f426066c111e66e5ddb2c2dad16b7c29f16af3de88538bc5a59067264bad942348acb")
  check(sys.out, key: ed_pem, alg: Ed25519Signature, msg: msg, sig: "269cbe67644a94382bf179a9e7391e5817a9bd40a493a499136b738f915dce89331a2b94e8e9ee660c247132a9553683d65fe30636297ca6c625e333eb8c4a0c")
  let p1 = PublicKey.from_pem("-----BEGIN RSA PUBLIC KEY-----\nMIIBCgKCAQEA2S5+qN+hRS5NUSlQc9VV2lQFoMVt0MZv0iCQwp995j0oiUiVKX6O\nB2u1LCdASZc9LKGKGLdE6ukR//NuF51ShXbEsmEKjRwmgCmv3CM2wSHqZXX9JVsj\npSa7OUjQXwOgQfXZgbHq3EveWKqATlQ0wCkfMd8b1YqbETUppD63otp+5Al2DOlS\n+uc7M1n2deSZWtC3niMvYhBaFKofOSF/N38R47uSok6Fys+f9SR8007uEGsCMLZz\nYW8F8KJhTBcN8GtImsSLaQeEs7X60MNLaI8eHNaEY6b/yuGYa8nymolpd7CSBsel\nGFt2nM8/WODrBqZ/eCB5V4e35vi5BqjgqQIDAQAB\n-----END RSA PUBLIC KEY-----\n")?
  sys.out.print_line("pkcs1 ${p1.to_der() == rsa_pem.to_der()}")
  refused(sys.out, r: PublicKey.from_pem("-----BEGIN PUBLIC KEY-----\nMIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQCwI14RtgBm+Dqs/gQo2uOhyFmU\nUgHsKrdBiAAXaJCMmLW8diLS9RSkXEdgKGq77BD56bf1wUGClsL++Pmif8R3MNLV\nsKKBPWNvtv6uf7VcJFPiWgu0Xzre0OOZr9GKmsezoUtNGCvihrYJVK/Ih+EPAWTZ\nqdyEF9M7cUrRr9i60wIDAQAB\n-----END PUBLIC KEY-----\n"))
  refused(sys.out, r: PublicKey.from_pem("-----BEGIN PUBLIC KEY-----\nMIIBIDANBgkqhkiG9w0BAQEFAAOCAQ0AMIIBCAKCAQEAsIw1HAIh398bipBvTB29\nyF2OWU/wXbgkeuhzVkj/iNED9EtwMdL+x6Ra5ci2dCJ7iMS9iwlk+SIA+P42x8TB\n84iUO0RUgcvLI3qK9HJIfJB0U5HBs8hwrRZjqmgGqEg5QpXd75ysAs6qI1VPULmD\nYG5T1XOPQ4aH8L4x/bMgZ6UmV8feeLfiGE2bpPqu/woHyBC4dZLjyyRAkYFSthrM\nRWFG/CD05tG2k7wTrEld2bteDetbotf0sKQFt4F7MliXs2Yq5QTWBjSTMGk0klnh\nnIviyx94fgKeX2G1+ADwoUAz3aVpwGuOjjVqeN/DruWigqwoONX1mqcYuRrd2+RH\nGwIBAw==\n-----END PUBLIC KEY-----\n"))
  refused(sys.out, r: PublicKey.from_jwk(json("{\"kty\": \"RSA\", \"n\": \"sCNeEbYAZvg6rP4EKNrjochZlFIB7Cq3QYgAF2iQjJi1vHYi0vUUpFxHYChqu-wQ-em39cFBgpbC_vj5on_EdzDS1bCigT1jb7b-rn-1XCRT4loLtF863tDjma_RiprHs6FLTRgr4oa2CVSvyIfhDwFk2anchBfTO3FK0a_YutM\", \"e\": \"AQAB\"}")))
  refused(sys.out, r: PublicKey.from_jwk(json("{\"kty\": \"RSA\", \"n\": \"sIw1HAIh398bipBvTB29yF2OWU_wXbgkeuhzVkj_iNED9EtwMdL-x6Ra5ci2dCJ7iMS9iwlk-SIA-P42x8TB84iUO0RUgcvLI3qK9HJIfJB0U5HBs8hwrRZjqmgGqEg5QpXd75ysAs6qI1VPULmDYG5T1XOPQ4aH8L4x_bMgZ6UmV8feeLfiGE2bpPqu_woHyBC4dZLjyyRAkYFSthrMRWFG_CD05tG2k7wTrEld2bteDetbotf0sKQFt4F7MliXs2Yq5QTWBjSTMGk0klnhnIviyx94fgKeX2G1-ADwoUAz3aVpwGuOjjVqeN_DruWigqwoONX1mqcYuRrd2-RHGw\", \"e\": \"Aw\"}")))
  refused(sys.out, r: PublicKey.from_pem("-----BEGIN PRIVATE KEY-----\nMIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgjS7Pzk2KZ5807Vhc\nloVIV/B3d4jwkJ1/i/P+7Pd9PCShRANCAATeSP7mTQP+1Hqf08V23tCP2wLKSMG5\noxATMwx4XvF02Wv3wz9hB0DSgNDmh6EwmzWWe8N8zEq+vb7YayRhVYG6\n-----END PRIVATE KEY-----\n"))
  refused(sys.out, r: PublicKey.from_jwk(json("{\"kty\": \"EC\", \"crv\": \"P-256\", \"x\": \"3kj-5k0D_tR6n9PFdt7Qj9sCykjBuaMQEzMMeF7xdNk\", \"y\": \"a_fDP2EHQNKA0OaHoTCbNZZ7w3zMSr69vthrJGFVgbo\", \"d\": \"jS7Pzk2KZ5807VhcloVIV_B3d4jwkJ1_i_P-7Pd9PCQ\"}")))
  refused(sys.out, r: PublicKey.from_jwk(json("{\"kty\": \"EC\", \"crv\": \"P-256\", \"x\": \"3kj-5k0D_tR6n9PFdt7Qj9sCykjBuaMQEzMMeF7xdNk\", \"y\": \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\"}")))
  refused(sys.out, r: PublicKey.from_jwk(json("{\"kty\":\"oct\",\"k\":\"c2VjcmV0\"}")))
  refused(sys.out, r: PublicKey.from_jwk(json("{\"kty\":\"OKP\",\"crv\":\"X25519\",\"x\":\"AAAA\"}")))
  refused(sys.out, r: PublicKey.from_jwk(json("{\"kty\":\"RSA\",\"n\":\"!!\",\"e\":\"AQAB\"}")))
  refused(sys.out, r: PublicKey.from_jwk(json("{}")))
  refused(sys.out, r: PublicKey.from_der(Bytes.zeros(40)))
  refused(sys.out, r: PublicKey.from_der(rsa_pem.to_der().concat(Bytes.zeros(1))))
  rfc8032(sys.out)
}
"##;

const WANT: &str = r##"same rsa true RsaKey
same p256 true EcP256Key
same p384 true EcP384Key
same ed true Ed25519Key
sig RsaPkcs1Sha256 true 0
sig RsaPssSha256 true 0
sig RsaPkcs1Sha384 true 0
sig RsaPssSha384 true 0
sig RsaPkcs1Sha512 true 0
sig RsaPssSha512 true 0
sig EcdsaP256Sha256 true 0
sig EcdsaP256Sha256Raw true 0
sig EcdsaP384Sha384 true 0
sig EcdsaP384Sha384Raw true 0
sig Ed25519Signature true 0
pkcs1 true
refused key.weak
refused key.weak
refused key.weak
refused key.weak
refused key.malformed
refused key.malformed
refused key.malformed
refused key.unsupported
refused key.unsupported
refused key.malformed
refused key.unsupported
refused key.malformed
refused key.malformed
rfc8032 true
rfc8032 true
"##;

#[test]
fn signatures_are_verified() {
    if !mizan_codegen_c::tls_available() {
        eprintln!("skipped: this build has no native TLS library");
        return;
    }
    let (code, out, err) = loopback::run("signatures", PROGRAM);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(out, WANT);
}
