//! Published test vectors for every primitive (RFC 4231, RFC 5869, RFC 7748, RFC 8439,
//! FIPS 197, the GCM specification's test cases, RFC 6979 and the RFC 8448 key schedule),
//! plus RSA signatures made by OpenSSL with a fixed key.
use mizan_tls::crypto::aes::{Aes, AesGcm};
use mizan_tls::crypto::chacha::{self, ChaCha20Poly1305};
use mizan_tls::crypto::ec;
use mizan_tls::crypto::rsa;
use mizan_tls::crypto::sha2::{hkdf_expand, hkdf_extract, hmac, HashAlg, Hasher};
use mizan_tls::crypto::x25519::{x25519, BASE};

fn h(s: &str) -> Vec<u8> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn hx(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn a32(s: &str) -> [u8; 32] {
    h(s).try_into().unwrap()
}

#[test]
fn sha2() {
    assert_eq!(hx(&HashAlg::Sha256.hash(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(hx(&HashAlg::Sha384.hash(b"abc")), "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7");
    assert_eq!(hx(&HashAlg::Sha384.hash(b"")), "38b060a751ac96384cd9327eb1b1e36a21fdb71114be07434c0cc7bf63f6e1da274edebfe76f65fbd51ad2f14898b95b");
    assert_eq!(
        hx(&HashAlg::Sha512.hash(b"abc")),
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
    );
    // Incremental updates across block boundaries give the one-shot result.
    let data: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
    for alg in [HashAlg::Sha256, HashAlg::Sha384, HashAlg::Sha512] {
        for step in [1, 3, 63, 64, 65, 127, 128, 129] {
            let mut x = Hasher::new(alg);
            for c in data.chunks(step) {
                x.update(c);
            }
            assert_eq!(x.finish(), alg.hash(&data), "{alg:?} step {step}");
        }
    }
    assert_eq!(hx(&HashAlg::Sha256.hash(&vec![b'a'; 1_000_000])), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
}

#[test]
fn hmac_rfc4231_case1() {
    let key = [0x0bu8; 20];
    assert_eq!(hx(&hmac(HashAlg::Sha256, &key, &[b"Hi There"])), "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
    assert_eq!(hx(&hmac(HashAlg::Sha384, &key, &[b"Hi There"])), "afd03944d84895626b0825f4ab46907f15f9dadbe4101ec682aa034c7cebc59cfaea9ea9076ede7f4af152e8b2fa9cb6");
    assert_eq!(
        hx(&hmac(HashAlg::Sha512, &key, &[b"Hi There"])),
        "87aa7cdea5ef619d4ff0b4241a1d6cb02379f4e2ce4ec2787ad0b30545e17cdedaa833b7d6b8a702038b274eaea3f4e4be9d914eeb61f1702e696c203a126854"
    );
    // RFC 4231 case 2: a short key.
    assert_eq!(hx(&hmac(HashAlg::Sha256, b"Jefe", &[b"what do ya want ", b"for nothing?"])), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
}

#[test]
fn hkdf_rfc5869_case1() {
    let prk = hkdf_extract(HashAlg::Sha256, &h("000102030405060708090a0b0c"), &[0x0b; 22]);
    assert_eq!(hx(&prk), "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5");
    let okm = hkdf_expand(HashAlg::Sha256, &prk, &h("f0f1f2f3f4f5f6f7f8f9"), 42);
    assert_eq!(hx(&okm), "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865");
    // Case 3: empty salt and info.
    let prk = hkdf_extract(HashAlg::Sha256, &[], &[0x0b; 22]);
    assert_eq!(hx(&prk), "19ef24a32c717b167f33a91d6f648bdf96596776afdb6377ac434c1c293ccb04");
    assert_eq!(hx(&hkdf_expand(HashAlg::Sha256, &prk, &[], 42)), "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8");
}

#[test]
fn aes_fips197() {
    // Both the AES-NI path (when the CPU has it) and the constant-time software rounds.
    for soft in [false, true] {
        let mk = |k: &[u8]| if soft { Aes::new(k).software() } else { Aes::new(k) };
        let mut b: [u8; 16] = h("00112233445566778899aabbccddeeff").try_into().unwrap();
        mk(&h("000102030405060708090a0b0c0d0e0f")).encrypt(&mut b);
        assert_eq!(hx(&b), "69c4e0d86a7b0430d8cdb78070b4c55a");
        let mut b: [u8; 16] = h("00112233445566778899aabbccddeeff").try_into().unwrap();
        mk(&h("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f")).encrypt(&mut b);
        assert_eq!(hx(&b), "8ea2b7ca516745bfeafc49904b496089");
        let g = AesGcm::with(mk(&h("feffe9928665731c6d6a8f9467308308")));
        let iv: [u8; 12] = h("cafebabefacedbaddecaf888").try_into().unwrap();
        let aad = h("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let p = h("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255");
        assert_eq!(hx(&g.seal(&iv, &aad, &p[..60])[60..]), "5bc94fbc3221a5db94fae95ae7121a47");
    }
}

#[test]
fn aes_gcm_spec_cases() {
    let n0 = [0u8; 12];
    // Test cases 1 and 2 (AES-128, zero key and IV).
    assert_eq!(hx(&AesGcm::new(&[0; 16]).seal(&n0, &[], &[])), "58e2fccefa7e3061367f1d57a4e7455a");
    assert_eq!(hx(&AesGcm::new(&[0; 16]).seal(&n0, &[], &[0; 16])), "0388dace60b6a392f328c2b971b2fe78ab6e47d42cec13bdf53a67b21257bddf");
    // Test cases 3 and 4.
    let k = h("feffe9928665731c6d6a8f9467308308");
    let iv: [u8; 12] = h("cafebabefacedbaddecaf888").try_into().unwrap();
    let p = h("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255");
    let g = AesGcm::new(&k);
    let c3 = g.seal(&iv, &[], &p);
    assert_eq!(
        hx(&c3),
        "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091473f59854d5c2af327cd64a62cf35abd2ba6fab4"
    );
    let aad = h("feedfacedeadbeeffeedfacedeadbeefabaddad2");
    let c4 = g.seal(&iv, &aad, &p[..60]);
    assert_eq!(
        hx(&c4),
        "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e0915bc94fbc3221a5db94fae95ae7121a47"
    );
    assert_eq!(g.open(&iv, &aad, &c4).unwrap(), &p[..60]);
    // Any flipped bit in the ciphertext, tag or associated data is rejected.
    for i in 0..c4.len() {
        let mut bad = c4.clone();
        bad[i] ^= 0x01;
        assert!(g.open(&iv, &aad, &bad).is_none(), "byte {i}");
    }
    let mut bad_aad = aad.clone();
    bad_aad[0] ^= 0x80;
    assert!(g.open(&iv, &bad_aad, &c4).is_none());
    // Test cases 13 and 14 (AES-256).
    assert_eq!(hx(&AesGcm::new(&[0; 32]).seal(&n0, &[], &[])), "530f8afbc74536b9a963b4f1c4cb738b");
    assert_eq!(hx(&AesGcm::new(&[0; 32]).seal(&n0, &[], &[0; 16])), "cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919");
}

#[test]
fn chacha20_rfc8439() {
    // Section 2.3.2: the block function.
    let key: [u8; 32] = (0..32u8).collect::<Vec<_>>().try_into().unwrap();
    let nonce: [u8; 12] = h("000000090000004a00000000").try_into().unwrap();
    assert_eq!(
        hx(&chacha::block(&key, 1, &nonce)),
        "10f1e7e4d13b5915500fdd1fa32071c4c7d1f4c733c068030422aa9ac3d46c4ed2826446079faa0914c2d705d98b02a2b5129cd1de164eb9cbd083e8a2503c4e"
    );
    // Section 2.5.2: Poly1305.
    let pk = a32("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b");
    assert_eq!(hx(&chacha::poly1305(&pk, b"Cryptographic Forum Research Group")), "a8061dc1305136c6c22b8baf0c0127a9");
    // Section 2.8.2: the AEAD.
    let k: Vec<u8> = (0x80..0xa0u8).collect();
    let n: [u8; 12] = h("070000004041424344454647").try_into().unwrap();
    let aad = h("50515253c0c1c2c3c4c5c6c7");
    let pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
    let a = ChaCha20Poly1305::new(&k);
    let sealed = a.seal(&n, &aad, pt);
    assert_eq!(
        hx(&sealed),
        "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d63dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b3692ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc3ff4def08e4b7a9de576d26586cec64b61161ae10b594f09e26a7e902ecbd0600691"
    );
    assert_eq!(a.open(&n, &aad, &sealed).unwrap(), pt);
    let mut bad = sealed.clone();
    bad[5] ^= 4;
    assert!(a.open(&n, &aad, &bad).is_none());
}

#[test]
fn x25519_rfc7748() {
    // Section 5.2.
    let k = a32("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4");
    let u = a32("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c");
    assert_eq!(hx(&x25519(&k, &u)), "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552");
    // Iterated: k = u = 9, then k <- X25519(k, u), u <- old k.
    let (mut k, mut u) = (BASE, BASE);
    for i in 1..=1000 {
        let r = x25519(&k, &u);
        u = k;
        k = r;
        if i == 1 {
            assert_eq!(hx(&k), "422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079");
        }
    }
    assert_eq!(hx(&k), "684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51");
    // Section 6.1: Diffie-Hellman.
    let a = a32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
    let b = a32("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
    assert_eq!(hx(&x25519(&a, &BASE)), "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
    assert_eq!(hx(&x25519(&b, &BASE)), "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
    assert_eq!(hx(&x25519(&a, &x25519(&b, &BASE))), "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
}

fn label(alg: HashAlg, secret: &[u8], l: &str, ctx: &[u8], len: usize) -> Vec<u8> {
    let full = format!("tls13 {l}");
    let mut info = (len as u16).to_be_bytes().to_vec();
    info.push(full.len() as u8);
    info.extend_from_slice(full.as_bytes());
    info.push(ctx.len() as u8);
    info.extend_from_slice(ctx);
    hkdf_expand(alg, secret, &info, len)
}

#[test]
fn rfc8448_simple_handshake_key_schedule() {
    let s = HashAlg::Sha256;
    // The X25519 exchange of the trace.
    let cpriv = a32("49af42ba7f7994852d713ef2784bcbcaa7911de26adc5642cb634540e7ea5005");
    let spriv = a32("b1580eeadf6dd589b8ef4f2d5652578cc810e9980191ec8d058308cea216a21e");
    assert_eq!(hx(&x25519(&cpriv, &BASE)), "99381de560e4bd43d23d8e435a7dbafeb3c06e51c13cae4d5413691e529aaf2c");
    assert_eq!(hx(&x25519(&spriv, &BASE)), "c9828876112095fe66762bdbf7c672e156d6cc253b833df1dd69b1b04e751f0f");
    let shared = x25519(&spriv, &x25519(&cpriv, &BASE));
    assert_eq!(hx(&shared), "8bd4054fb55b9d63fdfbacf9f04b9f0d35e6d63f537563efd46272900f89492d");
    let early = hkdf_extract(s, &[], &[0; 32]);
    assert_eq!(hx(&early), "33ad0a1c607ec03b09e6cd9893680ce210adf300aa1f2660e1b22e10f170f92a");
    let derived = label(s, &early, "derived", &s.hash(b""), 32);
    assert_eq!(hx(&derived), "6f2615a108c702c5678f54fc9dbab69716c076189c48250cebeac3576c3611ba");
    let hs = hkdf_extract(s, &derived, &shared);
    assert_eq!(hx(&hs), "1dc826e93606aa6fdc0aadc12f741b01046aa6b99f691ed221a9f0ca043fbeac");
    let th = h("860c06edc07858ee8e78f0e7428c58edd6b43f2ca3e6e95f02ed063cf0e1cad8");
    let chs = label(s, &hs, "c hs traffic", &th, 32);
    let shs = label(s, &hs, "s hs traffic", &th, 32);
    assert_eq!(hx(&chs), "b3eddb126e067f35a780b3abf45e2d8f3b1a950738f52e9600746a0e27a55a21");
    assert_eq!(hx(&shs), "b67b7d690cc16c4e75e54213cb2d37b4e9c912bcded9105d42befd59d391ad38");
    assert_eq!(hx(&label(s, &shs, "key", &[], 16)), "3fce516009c21727d0f2e4e86ee403bc");
    assert_eq!(hx(&label(s, &shs, "iv", &[], 12)), "5d313eb2671276ee13000b30");
    assert_eq!(hx(&label(s, &chs, "key", &[], 16)), "dbfaa693d1762c5b666af5d950258d01");
    assert_eq!(hx(&label(s, &chs, "iv", &[], 12)), "5bd3c71b836e0b76bb73265f");
    let master = hkdf_extract(s, &label(s, &hs, "derived", &s.hash(b""), 32), &[0; 32]);
    assert_eq!(hx(&master), "18df06843d13a08bf2a449844c5f8a478001bc4d4c627984d5a41da8d0402919");
}

#[test]
fn ecdsa_rfc6979_vectors_verify() {
    let p256 = ec::p256();
    let d = h("c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721");
    let q = p256.public_key(&d);
    assert_eq!(hx(&q), "0460fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb67903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299");
    let hm = HashAlg::Sha256.hash(b"sample");
    let r = h("efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716");
    let sg = h("f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8");
    assert!(p256.verify(&q, &hm, &r, &sg));
    assert!(!p256.verify(&q, &HashAlg::Sha256.hash(b"samplf"), &r, &sg));
    let mut r2 = r.clone();
    r2[31] ^= 1;
    assert!(!p256.verify(&q, &hm, &r2, &sg));
    // Our own signatures verify, and tampering breaks them.
    for _ in 0..3 {
        let (r, s) = p256.sign(&d, &hm);
        assert!(p256.verify(&q, &hm, &r, &s));
        assert!(!p256.verify(&q, &HashAlg::Sha256.hash(b"other"), &r, &s));
    }
    let p384 = ec::p384();
    let d = h("6b9d3dad2e1b8c1c05b19875b6659f4de23c3b667bf297ba9aa47740787137d896d5724e4c70a825f872c9ea60d2edf5");
    let q = p384.public_key(&d);
    assert_eq!(
        hx(&q),
        "04ec3a4e415b4e19a4568618029f427fa5da9a8bc4ae92e02e06aae5286b300c64def8f0ea9055866064a254515480bc138015d9b72d7d57244ea8ef9ac0c621896708a59367f9dfb9f54ca84b3f1c9db1288b231c3ae0d4fe7344fd2533264720"
    );
    let hm = HashAlg::Sha384.hash(b"sample");
    let r = h("94edbb92a5ecb8aad4736e56c691916b3f88140666ce9fa73d64c4ea95ad133c81a648152e44acf96e36dd1e80fabe46");
    let sg = h("99ef4aeb15f178cea1fe40db2603138f130e740a19624526203b6351d0a3a94fa329c145786e679e7b82c71a38628ac8");
    assert!(p384.verify(&q, &hm, &r, &sg));
    let (r, s) = p384.sign(&d, &hm);
    assert!(p384.verify(&q, &hm, &r, &s));
}

#[test]
fn ecdh_agrees_and_rejects_bad_points() {
    for _ in 0..2 {
        let c = ec::p256();
        let (a, b) = (c.random_scalar(), c.random_scalar());
        let (pa, pb) = (c.public_key(&a), c.public_key(&b));
        assert_eq!(c.ecdh(&a, &pb), c.ecdh(&b, &pa));
        let mut off = pb.clone();
        off[40] ^= 1;
        assert!(c.ecdh(&a, &off).is_none(), "a point off the curve is refused");
        assert!(c.ecdh(&a, &pb[..64]).is_none());
    }
    let c = ec::p384();
    let (a, b) = (c.random_scalar(), c.random_scalar());
    assert_eq!(c.ecdh(&a, &c.public_key(&b)), c.ecdh(&b, &c.public_key(&a)));
}

// A 2048-bit key generated with OpenSSL, and its signatures of "mizan rsa vector" (SHA-256).
const RSA_N: &str = "d57212352fbef188d88eb31f7b8e6d59ef9f156f284eb171ead711d1489444cc14b98928863bc8fad516f69618078fa1f2a8c0e6f4fa64dfba9e61772b8f0223b01e547ed34b28ceee93eb21ea45c503cce05d5deab7c71968f74cc3530e0e579933eae3c427b1dba0c415953352a9d00fc6dcb13b2404447a0e1b199e2ef2c6322ca5bf2d3ed60ce136fc47d40f60f48667609993ad4a16c35f0882b7f645de44d47e33361db26a340b20cdfe0d1b75cdab4321d388988df874319d5cec0026261171ffc95408ca3cb21c37a06943e6de8db20c634e44c4e279aeb8fdf3157a2180fc9d0dc7356aaeacc5e8253a5fae5e81b0524572310718c95d1711d7fa75";
const RSA_D: &str = "2f4ef9f9a76441393554859fa1fd5abfdf1449c62a2f2cf5c49918362489d668cc642622210471c2a4c5d2f04811aef4746a125d6e696c3fc9676ecf60cc70eb338f3967a5d1e810db80d6121d908abf11a31e16a19e4ba716648fb3503e928fb861713bbbff97548860c5aedce202c8dea2534a8602f0de33965a4bd68b6ddbf7cda3c59b1cc1663f2d252f627152d07c60ec9eb11067fe6de85505826a8c00ceffd1fa6e4efc9b3a6c5dc1f3fa807ef4eb64c130e37a4fd013c8124df3c5784ffec6b62e5976a8ffddba6a747c2860b3337592b0273ab43dc9f31b17a171f754b2caa93fe821f27f385d3eaa480ea606aacbd4e4c467af78fe543eff918b11";
const RSA_PKCS1_SIG: &str = "584610b09d103fb01933f6fea99bacff72a04d3b7e39a12b328c39e5327fdd4d563f9382a54c47bf5123d5c3193364ea529f3f47bfcfa521b13764a4a34daed237b271d87f01d5012fde74f0a77c6db5bfd1fdac9a77af6a8d0f8c50928bb3f8e309f834f5d528da9708c4e3b6746eaff3f2234bd26ad4948b1b6136cd60baf30708b482b321ee82d4de4f399651f35b05c51cb506065d458a62130119745028c54f15b629274807a7774a186245ba868edf0c6260b6ecf8f79bf9a489176a3375e4ffbd7d15b73aeffdfc0ec8e71087625b3341a7403e8eca8aa75920d0d55330d23f6e3bf06ac68e5d9ea3d9c319805de1b301e38e338d74fbcc6f374a7096";
const RSA_PSS_SIG: &str = "1904d9ceba38790ef7e5edd84f8efb159b5afa7a07bdb83c6d130f3cbc01195c4c44856b1205c390c7200d5c73980d908420143933d37f732fecc61e21fa6cd576ac687d943bcb4721109cbabc81aca4cfe867b2cdacd05d9c060fdf2430a7925a8c0b8fb2591e912ccaa5839c3ae2d87ed3997e0e317716ecbe3221fd8206463650a61d805a9b43b43988223fd3d6f76358322a9098a11c7a0a82e6d5f0c9c329aaf3316e462662a45d4ed992fa58445e8faef0d6688b15d400408956f384d54c6dc8a1457adf85b5077de3e9d2d327d99f9afb3ad9df4d48b8bbf0d0f0ce5ed208da1f5354902efa7008e12a85a3b4922b5cf71b6278282eedb1445cfbbbdc";

#[test]
fn rsa_openssl_signatures() {
    let key = rsa::PublicKey { n: h(RSA_N), e: vec![1, 0, 1] };
    let m = HashAlg::Sha256.hash(b"mizan rsa vector");
    assert!(rsa::verify_pkcs1(&key, HashAlg::Sha256, &m, &h(RSA_PKCS1_SIG)));
    assert!(rsa::verify_pss(&key, HashAlg::Sha256, &m, &h(RSA_PSS_SIG)));
    assert!(!rsa::verify_pkcs1(&key, HashAlg::Sha256, &m, &h(RSA_PSS_SIG)));
    assert!(!rsa::verify_pss(&key, HashAlg::Sha256, &m, &h(RSA_PKCS1_SIG)));
    let other = HashAlg::Sha256.hash(b"mizan rsa vectoR");
    assert!(!rsa::verify_pkcs1(&key, HashAlg::Sha256, &other, &h(RSA_PKCS1_SIG)));
    assert!(!rsa::verify_pss(&key, HashAlg::Sha256, &other, &h(RSA_PSS_SIG)));
    let mut bad = h(RSA_PKCS1_SIG);
    bad[100] ^= 1;
    assert!(!rsa::verify_pkcs1(&key, HashAlg::Sha256, &m, &bad));
    let private = rsa::PrivateKey { n: h(RSA_N), e: vec![1, 0, 1], d: h(RSA_D) };
    for alg in [HashAlg::Sha256, HashAlg::Sha384, HashAlg::Sha512] {
        let mh = alg.hash(b"signed by mizan");
        let s = rsa::sign_pss(&private, alg, &mh).expect("signs");
        assert!(rsa::verify_pss(&key, alg, &mh, &s));
    }
}
