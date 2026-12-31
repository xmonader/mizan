//! `Float64.pow`: our own, so that every system and backend gives the same last digit. Native
//! and wasm programs have the same steps in C (`mz_pow` in `std.c`); change both together.
//! Within 0.52 units in the last place. ln x is computed as a sum of two doubles from a table
//! and a short series, multiplied by y, and the exponential of that from a second table. Rust
//! never fuses `a * b + c`, which this depends on. The tables were computed with mpmath.

const LN2_HI: f64 = f64::from_bits(0x3fe62e42fefa3800); // 0.6931471805598903
const LN2_LO: f64 = f64::from_bits(0x3d2ef35793c76730); // 5.497923018708371e-14
const INV_LN2N: f64 = f64::from_bits(0x40671547652b82fe); // 184.6649652337873
const LN2N_HI: f64 = f64::from_bits(0x3f762e42fef80000); // 0.005415212347998022
const LN2N_LO: f64 = f64::from_bits(0x3d41cf79abc9e3b4); // 1.2655086083325438e-13
/// 1/c, -ln(1/c) and the rest of it, for the 128 parts of [0x1.6955p-1, 0x1.6955p0).
#[rustfmt::skip]
const LOG: [u64; 384] = [
    0x3ff6980000000000, 0xbfd615ddb4bec000, 0xbd13c7ca90bc04b2,
    0x3ff6800000000000, 0xbfd5d1bdbf581000, 0x3d38d6bdc9c7c238,
    0x3ff6600000000000, 0xbfd5767717456000, 0x3d364ead9524d7ca,
    0x3ff6400000000000, 0xbfd51aad872e0000, 0x3d3f4bd8db0a7cc1,
    0x3ff6200000000000, 0xbfd4be5f95778000, 0x3d3d7c92cd9ad824,
    0x3ff6000000000000, 0xbfd4618bc21c6000, 0x3d13d82f484c84cc,
    0x3ff5e00000000000, 0xbfd404308686a000, 0xbd3f8ef43049f7d3,
    0x3ff5c80000000000, 0xbfd3bdd24eb15000, 0x3d3257b4970e6ed9,
    0x3ff5a80000000000, 0xbfd35f865c933000, 0x3d3b07de4ea1a54a,
    0x3ff5880000000000, 0xbfd300aead063000, 0xbd342f568b75fcac,
    0x3ff5700000000000, 0xbfd2b9303ab8a000, 0x3d26db12d6bfb0a5,
    0x3ff5500000000000, 0xbfd2596010df7000, 0xbd38e7bc224ea3e3,
    0x3ff5380000000000, 0xbfd2112559861000, 0xbd382e78ba2950c4,
    0x3ff5180000000000, 0xbfd1b05791f08000, 0x3d32dd466dc55e2d,
    0x3ff5000000000000, 0xbfd1675cababa000, 0xbd38380e731f55c4,
    0x3ff4e00000000000, 0xbfd1058bf9ae5000, 0x3d34ab9d817d52cd,
    0x3ff4c80000000000, 0xbfd0bbccdb0d2000, 0xbd32f32ccc5dcdfb,
    0x3ff4a80000000000, 0xbfd058f3c703f000, 0x3d30e866bcd236ad,
    0x3ff4900000000000, 0xbfd00e6c45ad5000, 0xbcdcc68d52e01203,
    0x3ff4780000000000, 0xbfcf871b28956000, 0x3d3f75fd6a526efe,
    0x3ff4600000000000, 0xbfcef0adcbdc6000, 0x3d2b26b79c86af24,
    0x3ff4400000000000, 0xbfce27076e2b0000, 0x3d3a342c2af0003c,
    0x3ff4280000000000, 0xbfcd8ef91af32000, 0x3d15105fc364c784,
    0x3ff4100000000000, 0xbfccf6354e09c000, 0xbd2771239a07d55b,
    0x3ff3f80000000000, 0xbfcc5cba543ae000, 0xbd20929decb454fc,
    0x3ff3e00000000000, 0xbfcbc286742d8000, 0xbd39ac53f39d121c,
    0x3ff3c80000000000, 0xbfcb2797ee464000, 0x3d3be88a906d00a9,
    0x3ff3b00000000000, 0xbfca8becfc882000, 0xbd3e3185cf21b9cf,
    0x3ff3980000000000, 0xbfc9ef83d276a000, 0x3d2730b7b3f9ce00,
    0x3ff3800000000000, 0xbfc9525a9cf46000, 0x3d3297137d9f158f,
    0x3ff3680000000000, 0xbfc8b46f82236000, 0xbd12d9f2102dd7c9,
    0x3ff3500000000000, 0xbfc815c0a1436000, 0x3d302a52f9201ce8,
    0x3ff3380000000000, 0xbfc7764c128f2000, 0xbd0274903479e3d1,
    0x3ff3200000000000, 0xbfc6d60fe719e000, 0x3d3bc6e557134767,
    0x3ff3080000000000, 0xbfc6350a28aaa000, 0xbd2d5ec0ab8163af,
    0x3ff2f00000000000, 0xbfc59338d9982000, 0xbcf0ba68b7555d4a,
    0x3ff2e00000000000, 0xbfc526e5e3a1c000, 0x3d3790ba37fc5238,
    0x3ff2c80000000000, 0xbfc483bccce6e000, 0xbd1eea52723f6369,
    0x3ff2b00000000000, 0xbfc3dfc2b0ecc000, 0xbd28a72a62b8c13f,
    0x3ff2980000000000, 0xbfc33af575770000, 0xbd3c9ecca2fe72a5,
    0x3ff2880000000000, 0xbfc2cca0f5f60000, 0x3d3b5ef191aff120,
    0x3ff2700000000000, 0xbfc2266f190a6000, 0x3d24d20ab840e7f6,
    0x3ff2580000000000, 0xbfc17f6458fca000, 0xbd2843fad093c8dc,
    0x3ff2480000000000, 0xbfc10f8e42254000, 0x3d293b3843396307,
    0x3ff2300000000000, 0xbfc0671512ca6000, 0x3d2a47579cdc0a3d,
    0x3ff2200000000000, 0xbfbfec9131dc0000, 0x3d354555d1ae6607,
    0x3ff2080000000000, 0xbfbe98b549670000, 0xbd34677489c50e97,
    0x3ff1f00000000000, 0xbfbd4313d66cc000, 0x3d29454379135713,
    0x3ff1e00000000000, 0xbfbc5e548f5bc000, 0xbd1d0c57585fbe06,
    0x3ff1c80000000000, 0xbfbb05b49bee4000, 0xbd0ff22c18f84a5e,
    0x3ff1b80000000000, 0xbfba1ef1d8060000, 0xbd3cd4176df97bcb,
    0x3ff1a80000000000, 0xbfb9375e55594000, 0xbd3eddc37380c364,
    0x3ff1900000000000, 0xbfb7da766d7b0000, 0xbd32cc844480c89b,
    0x3ff1800000000000, 0xbfb6f0d28ae58000, 0x3d34b4641b664613,
    0x3ff1680000000000, 0xbfb590cafdf00000, 0xbd3c284f5722abaa,
    0x3ff1580000000000, 0xbfb4a50d3aa1c000, 0x3d2f7fe1308973e2,
    0x3ff1480000000000, 0xbfb3b87598b1c000, 0x3d22241594aca313,
    0x3ff1300000000000, 0xbfb253f62f0a0000, 0xbd3416f8fb69a701,
    0x3ff1200000000000, 0xbfb16536eea38000, 0x3d147c5e768fa309,
    0x3ff1100000000000, 0xbfb0759835990000, 0x3d3b8ecfe4b59987,
    0x3ff0f80000000000, 0xbfae19070c278000, 0x3d2fea4664629e86,
    0x3ff0e80000000000, 0xbfac355dd0920000, 0xbd2f2ccc9abf8388,
    0x3ff0d80000000000, 0xbfaa4fe9ffa40000, 0x3d36e584a0402925,
    0x3ff0c80000000000, 0xbfa868a830840000, 0x3d12623a134ac693,
    0x3ff0b80000000000, 0xbfa67f94f0948000, 0xbd3ecc1f3e7e4ed7,
    0x3ff0a00000000000, 0xbfa39e87b9fe8000, 0xbd3eafd480ad9015,
    0x3ff0900000000000, 0xbfa1b0d989240000, 0x3d33401e9ae889bb,
    0x3ff0800000000000, 0xbf9f829b0e780000, 0xbd2980267c7e09e4,
    0x3ff0700000000000, 0xbf9b9fc027b00000, 0x3d3b9a010ae6922a,
    0x3ff0600000000000, 0xbf97b91b07d60000, 0x3d33b955b602ace4,
    0x3ff0500000000000, 0xbf93cea443470000, 0x3d36a2c432d6a40b,
    0x3ff0400000000000, 0xbf8fc0a8b0fc0000, 0xbcdf1e7cf6d3a69c,
    0x3ff0300000000000, 0xbf87dc475f820000, 0x3d3eb1245b5da1f5,
    0x3ff0000000000000, 0x0000000000000000, 0x0000000000000000,
    0x3ff0000000000000, 0x0000000000000000, 0x0000000000000000,
    0x3ff0000000000000, 0x0000000000000000, 0x0000000000000000,
    0x3ff0000000000000, 0x0000000000000000, 0x0000000000000000,
    0x3fef700000000000, 0x3f9228fb1fea0000, 0x3d2713e3284991fe,
    0x3fef400000000000, 0x3f98492528c90000, 0xbd2aa0ba325a0c34,
    0x3fef000000000000, 0x3fa0415d89e78000, 0xbd3dddc7f461c516,
    0x3feec00000000000, 0x3fa466aed42e0000, 0xbd2c167375bdfd28,
    0x3fee800000000000, 0x3fa894aa149f8000, 0x3d39a19a8be97661,
    0x3fee500000000000, 0x3fabbcebfc690000, 0xbd17bf868c317c2a,
    0x3fee100000000000, 0x3faffa6911ab8000, 0x3d23008c98381a8f,
    0x3fede00000000000, 0x3fb1973bd1464000, 0x3d3566d154f930b3,
    0x3feda00000000000, 0x3fb3bdf5a7d20000, 0xbd319bd0ad125895,
    0x3fed700000000000, 0x3fb55e10050e0000, 0x3d0c1d740c53c72e,
    0x3fed400000000000, 0x3fb700d30aeac000, 0x3cec1e8da99ded32,
    0x3fed000000000000, 0x3fb9335e5d594000, 0x3d23115c3abd47da,
    0x3fecd00000000000, 0x3fbadc77ee5b0000, 0xbd3573b209c31904,
    0x3feca00000000000, 0x3fbc885801bc4000, 0x3d2646d1c65aacd3,
    0x3fec700000000000, 0x3fbe3707ee304000, 0x3d20f684e6766abd,
    0x3fec300000000000, 0x3fc03cdc0a51e000, 0x3d381a9cf169fc5c,
    0x3fec000000000000, 0x3fc1178e8227e000, 0x3d21ef78ce2d07f2,
    0x3febd00000000000, 0x3fc1f3b925f26000, 0xbd15f74e9b083633,
    0x3feba00000000000, 0x3fc2d1610c868000, 0x3d039d6ccb81b4a1,
    0x3feb700000000000, 0x3fc3b08b67580000, 0xbd3aade8f29320fb,
    0x3feb400000000000, 0x3fc4913d8333c000, 0xbd353e43558124c4,
    0x3feb200000000000, 0x3fc527e5e4a1c000, 0xbd34e60b8d4b411d,
    0x3feaf00000000000, 0x3fc60b3100b0a000, 0xbd371456c988f814,
    0x3feac00000000000, 0x3fc6f0128b756000, 0x3d3577390d31ef0f,
    0x3fea900000000000, 0x3fc7d6903caf6000, 0xbd24c06b17c301d7,
    0x3fea600000000000, 0x3fc8beafeb390000, 0xbd073d54aae92cd1,
    0x3fea400000000000, 0x3fc95a5adcf70000, 0x3d07f22858a0ff6f,
    0x3fea100000000000, 0x3fca454082e6a000, 0x3d360a77c81f7171,
    0x3fe9e00000000000, 0x3fcb31d8575bc000, 0x3d3c794e562a63cb,
    0x3fe9c00000000000, 0x3fcbd087383be000, 0xbd2d4bc4595412b6,
    0x3fe9900000000000, 0x3fccc000c9db4000, 0xbd1d6d585d57aff9,
    0x3fe9700000000000, 0x3fcd60a17f904000, 0xbd35d6e06fc20d39,
    0x3fe9400000000000, 0x3fce530effe72000, 0xbd3fdbdbb13f7c18,
    0x3fe9200000000000, 0x3fcef5ade4dd0000, 0xbcca211565bb8e11,
    0x3fe8f00000000000, 0x3fcfeb2233ea0000, 0x3d2f3418de00938b,
    0x3fe8d00000000000, 0x3fd047e60cde8000, 0x3d2dbdf10d397f3c,
    0x3fe8a00000000000, 0x3fd0c42d67616000, 0x3d27188b163ceae9,
    0x3fe8800000000000, 0x3fd1178e8227e000, 0x3d31ef78ce2d07f2,
    0x3fe8600000000000, 0x3fd16b5ccbad0000, 0xbd323299042d74bf,
    0x3fe8300000000000, 0x3fd1e9e16788a000, 0xbd382eaed3c8b65e,
    0x3fe8100000000000, 0x3fd23ec5991ec000, 0xbd36dbe448a2e522,
    0x3fe7f00000000000, 0x3fd2941afb187000, 0xbd3210c2b730e28b,
    0x3fe7d00000000000, 0x3fd2e9e2bce12000, 0x3d24300c128d1dc2,
    0x3fe7a00000000000, 0x3fd36b6776be1000, 0x3d116ecdb0f177c8,
    0x3fe7800000000000, 0x3fd3c25277333000, 0x3d183b54b606bd5c,
    0x3fe7600000000000, 0x3fd419b423d5f000, 0xbd3ce379226de3ec,
    0x3fe7400000000000, 0x3fd4718dc271c000, 0x3d306c18fb4c14c5,
    0x3fe7200000000000, 0x3fd4c9e09e173000, 0xbd2e20891b0ad8a4,
    0x3fe7000000000000, 0x3fd522ae0738a000, 0x3d2ebe708164c759,
    0x3fe6e00000000000, 0x3fd57bf753c8d000, 0x3d1fadedee5d40ef,
    0x3fe6c00000000000, 0x3fd5d5bddf596000, 0xbd0a0b2a08a465dc,
];
/// 2^(j/128) and the rest of it.
#[rustfmt::skip]
const EXP: [u64; 256] = [
    0x3ff0000000000000, 0x0000000000000000, 0x3ff0163da9fb3335, 0x3c9b61299ab8cdb7,
    0x3ff02c9a3e778061, 0xbc719083535b085d, 0x3ff04315e86e7f85, 0xbc90a31c1977c96e,
    0x3ff059b0d3158574, 0x3c8d73e2a475b465, 0x3ff0706b29ddf6de, 0xbc8c91dfe2b13c27,
    0x3ff0874518759bc8, 0x3c6186be4bb284ff, 0x3ff09e3ecac6f383, 0x3c91487818316136,
    0x3ff0b5586cf9890f, 0x3c98a62e4adc610b, 0x3ff0cc922b7247f7, 0x3c901edc16e24f71,
    0x3ff0e3ec32d3d1a2, 0x3c403a1727c57b53, 0x3ff0fb66affed31b, 0xbc6b9bedc44ebd7b,
    0x3ff11301d0125b51, 0xbc96c51039449b3a, 0x3ff12abdc06c31cc, 0xbc51b514b36ca5c7,
    0x3ff1429aaea92de0, 0xbc932fbf9af1369e, 0x3ff15a98c8a58e51, 0x3c82406ab9eeab0a,
    0x3ff172b83c7d517b, 0xbc819041b9d78a76, 0x3ff18af9388c8dea, 0xbc911023d1970f6c,
    0x3ff1a35beb6fcb75, 0x3c8e5b4c7b4968e4, 0x3ff1bbe084045cd4, 0xbc995386352ef607,
    0x3ff1d4873168b9aa, 0x3c9e016e00a2643c, 0x3ff1ed5022fcd91d, 0xbc91df98027bb78c,
    0x3ff2063b88628cd6, 0x3c8dc775814a8495, 0x3ff21f49917ddc96, 0x3c82a97e9494a5ee,
    0x3ff2387a6e756238, 0x3c99b07eb6c70573, 0x3ff251ce4fb2a63f, 0x3c8ac155bef4f4a4,
    0x3ff26b4565e27cdd, 0x3c82bd339940e9d9, 0x3ff284dfe1f56381, 0xbc9a4c3a8c3f0d7e,
    0x3ff29e9df51fdee1, 0x3c8612e8afad1255, 0x3ff2b87fd0dad990, 0xbc410adcd6381aa4,
    0x3ff2d285a6e4030b, 0x3c90024754db41d5, 0x3ff2ecafa93e2f56, 0x3c71ca0f45d52383,
    0x3ff306fe0a31b715, 0x3c86f46ad23182e4, 0x3ff32170fc4cd831, 0x3c8a9ce78e18047c,
    0x3ff33c08b26416ff, 0x3c932721843659a6, 0x3ff356c55f929ff1, 0xbc8b5cee5c4e4628,
    0x3ff371a7373aa9cb, 0xbc963aeabf42eae2, 0x3ff38cae6d05d866, 0xbc9e958d3c9904bd,
    0x3ff3a7db34e59ff7, 0xbc75e436d661f5e3, 0x3ff3c32dc313a8e5, 0xbc9efff8375d29c3,
    0x3ff3dea64c123422, 0x3c8ada0911f09ebc, 0x3ff3fa4504ac801c, 0xbc97d023f956f9f3,
    0x3ff4160a21f72e2a, 0xbc5ef3691c309278, 0x3ff431f5d950a897, 0xbc81c7dde35f7999,
    0x3ff44e086061892d, 0x3c489b7a04ef80d0, 0x3ff46a41ed1d0057, 0x3c9c944bd1648a76,
    0x3ff486a2b5c13cd0, 0x3c73c1a3b69062f0, 0x3ff4a32af0d7d3de, 0x3c99cb62f3d1be56,
    0x3ff4bfdad5362a27, 0x3c7d4397afec42e2, 0x3ff4dcb299fddd0d, 0x3c98ecdbbc6a7833,
    0x3ff4f9b2769d2ca7, 0xbc94b309d25957e3, 0x3ff516daa2cf6642, 0xbc8f768569bd93ef,
    0x3ff5342b569d4f82, 0xbc807abe1db13cad, 0x3ff551a4ca5d920f, 0xbc8d689cefede59b,
    0x3ff56f4736b527da, 0x3c99bb2c011d93ad, 0x3ff58d12d497c7fd, 0x3c8295e15b9a1de8,
    0x3ff5ab07dd485429, 0x3c96324c054647ad, 0x3ff5c9268a5946b7, 0x3c3c4b1b816986a2,
    0x3ff5e76f15ad2148, 0x3c9ba6f93080e65e, 0x3ff605e1b976dc09, 0xbc93e2429b56de47,
    0x3ff6247eb03a5585, 0xbc9383c17e40b497, 0x3ff6434634ccc320, 0xbc8c483c759d8933,
    0x3ff6623882552225, 0xbc9bb60987591c34, 0x3ff68155d44ca973, 0x3c6038ae44f73e65,
    0x3ff6a09e667f3bcd, 0xbc9bdd3413b26456, 0x3ff6c012750bdabf, 0xbc72895667ff0b0d,
    0x3ff6dfb23c651a2f, 0xbc6bbe3a683c88ab, 0x3ff6ff7df9519484, 0xbc883c0f25860ef6,
    0x3ff71f75e8ec5f74, 0xbc816e4786887a99, 0x3ff73f9a48a58174, 0xbc90a8d96c65d53c,
    0x3ff75feb564267c9, 0xbc90245957316dd3, 0x3ff780694fde5d3f, 0x3c9866b80a02162d,
    0x3ff7a11473eb0187, 0xbc841577ee04992f, 0x3ff7c1ed0130c132, 0x3c9f124cd1164dd6,
    0x3ff7e2f336cf4e62, 0x3c705d02ba15797e, 0x3ff80427543e1a12, 0xbc927c86626d972b,
    0x3ff82589994cce13, 0xbc9d4c1dd41532d8, 0x3ff8471a4623c7ad, 0xbc88d684a341cdfb,
    0x3ff868d99b4492ed, 0xbc9fc6f89bd4f6ba, 0x3ff88ac7d98a6699, 0x3c9994c2f37cb53a,
    0x3ff8ace5422aa0db, 0x3c96e9f156864b27, 0x3ff8cf3216b5448c, 0xbc70d55e32e9e3aa,
    0x3ff8f1ae99157736, 0x3c85cc13a2e3976c, 0x3ff9145b0b91ffc6, 0xbc9dd6792e582524,
    0x3ff93737b0cdc5e5, 0xbc675fc781b57ebc, 0x3ff95a44cbc8520f, 0xbc764b7c96a5f039,
    0x3ff97d829fde4e50, 0xbc9d185b7c1b85d1, 0x3ff9a0f170ca07ba, 0xbc9173bd91cee632,
    0x3ff9c49182a3f090, 0x3c7c7c46b071f2be, 0x3ff9e86319e32323, 0x3c7824ca78e64c6e,
    0x3ffa0c667b5de565, 0xbc9359495d1cd533, 0x3ffa309bec4a2d33, 0x3c96305c7ddc36ab,
    0x3ffa5503b23e255d, 0xbc9d2f6edb8d41e1, 0x3ffa799e1330b358, 0x3c9bcb7ecac563c7,
    0x3ffa9e6b5579fdbf, 0x3c90fac90ef7fd31, 0x3ffac36bbfd3f37a, 0xbc8f9234cae76cd0,
    0x3ffae89f995ad3ad, 0x3c97a1cd345dcc81, 0x3ffb0e07298db666, 0xbc9bdef54c80e425,
    0x3ffb33a2b84f15fb, 0xbc62805e3084d708, 0x3ffb59728de5593a, 0xbc9c71dfbbba6de3,
    0x3ffb7f76f2fb5e47, 0xbc75584f7e54ac3b, 0x3ffba5b030a1064a, 0xbc9efcd30e54292e,
    0x3ffbcc1e904bc1d2, 0x3c823dd07a2d9e84, 0x3ffbf2c25bd71e09, 0xbc9efdca3f6b9c73,
    0x3ffc199bdd85529c, 0x3c811065895048dd, 0x3ffc40ab5fffd07a, 0x3c9b4537e083c60a,
    0x3ffc67f12e57d14b, 0x3c92884dff483cad, 0x3ffc8f6d9406e7b5, 0x3c71acbc48805c44,
    0x3ffcb720dcef9069, 0x3c7503cbd1e949db, 0x3ffcdf0b555dc3fa, 0xbc8dd83b53829d72,
    0x3ffd072d4a07897c, 0xbc9cbc3743797a9c, 0x3ffd2f87080d89f2, 0xbc9d487b719d8578,
    0x3ffd5818dcfba487, 0x3c82ed02d75b3707, 0x3ffd80e316c98398, 0xbc911ec18beddfe8,
    0x3ffda9e603db3285, 0x3c9c2300696db532, 0x3ffdd321f301b460, 0x3c92da5778f018c3,
    0x3ffdfc97337b9b5f, 0xbc91a5cd4f184b5c, 0x3ffe264614f5a129, 0xbc97b627817a1496,
    0x3ffe502ee78b3ff6, 0x3c839e8980a9cc8f, 0x3ffe7a51fbc74c83, 0x3c92d522ca0c8de2,
    0x3ffea4afa2a490da, 0xbc9e9c23179c2893, 0x3ffecf482d8e67f1, 0xbc9c93f3b411ad8c,
    0x3ffefa1bee615a27, 0x3c9dc7f486a4b6b0, 0x3fff252b376bba97, 0x3c93a1a5bf0d8e43,
    0x3fff50765b6e4540, 0x3c99d3e12dd8a18b, 0x3fff7bfdad9cbe14, 0xbc9dbb12d006350a,
    0x3fffa7c1819e90d8, 0x3c874853f3a5931e, 0x3fffd3c22b8f71f1, 0x3c62eb74966579e7,
];

/// a + b = s + e exactly (Knuth).
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let bb = s - a;
    (s, (a - (s - bb)) + (b - bb))
}

/// ln of the finite positive number with the bits `ix` (subnormals included), as hi + lo.
fn ln(mut ix: u64) -> (f64, f64) {
    let mut k0 = 0;
    if ix < 0x0010000000000000 {
        ix = (f64::from_bits(ix) * 4503599627370496.0).to_bits();
        k0 = -52;
    }
    let tmp = ix.wrapping_sub(0x3fe6955500000000);
    let i = ((tmp >> 45) & 127) as usize;
    let k = (tmp as i64 >> 52) + k0;
    let iz = ix.wrapping_sub(tmp & 0xfff0000000000000);
    let (z, kd) = (f64::from_bits(iz), k as f64);
    let [invc, logc, tail] = [0, 1, 2].map(|n| f64::from_bits(LOG[3 * i + n]));
    // r = z / c - 1, exactly, as rh + rl
    let zh = f64::from_bits(iz & 0xffffffff00000000);
    let zl = z - zh;
    let (rh, rl) = two_sum(zh * invc - 1.0, zl * invc);
    let t1 = kd * LN2_HI + logc;
    let (s, e1) = two_sum(t1, rh);
    // rh^2 = p + pe: the square of the upper half of rh is exact
    let rhh = f64::from_bits(rh.to_bits() & 0xfffffffff8000000);
    let (p, pe) = (rhh * rhh, (rh - rhh) * (rh + rhh));
    let (s2, e2) = two_sum(s, -0.5 * p);
    // r^3/3 - r^4/4 + ... + r^11/11, in pairs so that they are computed side by side
    let r = rh;
    let r2 = r * r;
    let r4 = r2 * r2;
    let poly = r2 * r * ((1.0 / 3.0 - r * (1.0 / 4.0)) + r2 * (1.0 / 5.0 - r * (1.0 / 6.0)) + r4 * ((1.0 / 7.0 - r * (1.0 / 8.0)) + r2 * (1.0 / 9.0 - r * (1.0 / 10.0)) + r4 * (1.0 / 11.0)));
    let low = kd * LN2_LO + tail + rl + e1 + e2 - 0.5 * pe - rh * rl + r2 * rl + poly;
    let hi = s2 + low;
    (hi, s2 - hi + low)
}

/// (+-) e^(x + xtail), for |x| <= 746.
fn exp_of(x: f64, xtail: f64, sign: u64) -> f64 {
    // n = round(x * 128 / ln 2), and r = x - n * ln 2 / 128
    let shift = 6755399441055744.0;
    let mut kd = x * INV_LN2N + shift;
    let n = kd.to_bits().wrapping_sub(f64::to_bits(shift)) as i64;
    kd -= shift;
    let rr = x - kd * LN2N_HI;
    let tail = xtail - kd * LN2N_LO;
    let r = rr + tail;
    let tmp = rr + (tail + r * r * ((0.5 + r * (1.0 / 6.0)) + r * r * (1.0 / 24.0 + r * (1.0 / 120.0))));
    let j = (n & 127) as usize;
    let e = (n - j as i64) / 128;
    let (th, tl) = (f64::from_bits(EXP[2 * j]), f64::from_bits(EXP[2 * j + 1]));
    let corr = tl + th * tmp;
    let pow2 = |e: i64| f64::from_bits(((e + 1023) as u64) << 52);
    let v = if e < -1021 {
        // the result may be subnormal: round once, at its precision (ARM's way)
        let scale = pow2(e + 1022);
        let (sh, sc) = (scale * th, scale * corr);
        let mut y = sh + sc;
        if y < 1.0 {
            let mut l = sh - y + sc;
            let h = 1.0 + y;
            l += 1.0 - h + y;
            y = (h + l) - 1.0;
        }
        y * f64::from_bits(0x0010000000000000)
    } else if e > 1022 {
        (th + corr) * pow2(e - 2) * 4.0
    } else {
        (th + corr) * pow2(e)
    };
    f64::from_bits(v.to_bits() | sign)
}

/// 0: not an integer; 1: odd; 2: even. `u` is finite and not zero.
fn integer_kind(u: u64) -> u8 {
    let e = (u >> 52) & 0x7ff;
    if e < 1023 {
        0
    } else if e > 1023 + 52 {
        2
    } else if u & ((1 << (1023 + 52 - e)) - 1) != 0 {
        0
    } else if u & (1 << (1023 + 52 - e)) != 0 {
        1
    } else {
        2
    }
}

/// `x` to the power `y`. The special cases are those of C99 Annex F; every NaN that comes out
/// is the same one.
pub fn pow(x: f64, y: f64) -> f64 {
    const INF: u64 = 0x7ff0000000000000;
    const ONE: u64 = 0x3ff0000000000000;
    const TOP: u64 = 0x8000000000000000;
    let nan = f64::from_bits(0x7ff8000000000000);
    let (mut ix, iy) = (x.to_bits(), y.to_bits());
    let (ax, ay) = (ix & !TOP, iy & !TOP);
    let negative_y = iy >> 63 != 0;
    if ay == 0 || ix == ONE {
        return 1.0;
    }
    if ax > INF || ay > INF {
        return nan;
    }
    if ay == INF {
        return match ax {
            ONE => 1.0,
            _ if (ax < ONE) == negative_y => f64::INFINITY,
            _ => 0.0,
        };
    }
    if ax == 0 || ax == INF {
        let mag = if (ax == 0) == negative_y { INF } else { 0 };
        return f64::from_bits(mag | if integer_kind(iy) == 1 { ix & TOP } else { 0 });
    }
    let mut sign = 0;
    if ix >> 63 != 0 {
        match integer_kind(iy) {
            0 => return nan,
            1 => sign = TOP,
            _ => {}
        }
        ix = ax;
    }
    // |y| so small that x^y rounds to 1, or so large that it overflows or vanishes
    if ay < 0x3be0000000000000 {
        return f64::from_bits(ONE | sign);
    }
    if ay > 0x43f0000000000000 {
        if ix == ONE {
            return f64::from_bits(ONE | sign);
        }
        return f64::from_bits(if (ix > ONE) != negative_y { INF | sign } else { sign });
    }
    let (hi, lo) = ln(ix);
    let yh = f64::from_bits(iy & 0xfffffffff8000000);
    let hh = f64::from_bits(hi.to_bits() & 0xfffffffff8000000);
    let (yl, hl) = (y - yh, hi - hh);
    let p = y * hi;
    let tail = ((yh * hh - p) + yh * hl + yl * hh) + yl * hl + y * lo;
    if p > 709.79 {
        return f64::from_bits(INF | sign);
    }
    if p < -745.2 {
        return f64::from_bits(sign);
    }
    exp_of(p, tail, sign)
}
