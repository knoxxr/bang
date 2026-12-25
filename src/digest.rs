//! 해시 함수 — SHA-1·SHA-256·SHA-512·MD5와 HMAC (Phase 70, 외부 의존성 없음).
//!
//! 상수는 정의(소수의 제곱근·세제곱근, 사인)에서 계산해 넣었고, 결과는 표준 시험값으로 확인한다.
//! MD5와 SHA-1은 이미 깨진 함수다 — 오래된 형식과 맞추는 용도로만 둔다.

const K256: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

const K512: [u64; 80] = [
    0x428a_2f98_d728_ae22,
    0x7137_4491_23ef_65cd,
    0xb5c0_fbcf_ec4d_3b2f,
    0xe9b5_dba5_8189_dbbc,
    0x3956_c25b_f348_b538,
    0x59f1_11f1_b605_d019,
    0x923f_82a4_af19_4f9b,
    0xab1c_5ed5_da6d_8118,
    0xd807_aa98_a303_0242,
    0x1283_5b01_4570_6fbe,
    0x2431_85be_4ee4_b28c,
    0x550c_7dc3_d5ff_b4e2,
    0x72be_5d74_f27b_896f,
    0x80de_b1fe_3b16_96b1,
    0x9bdc_06a7_25c7_1235,
    0xc19b_f174_cf69_2694,
    0xe49b_69c1_9ef1_4ad2,
    0xefbe_4786_384f_25e3,
    0x0fc1_9dc6_8b8c_d5b5,
    0x240c_a1cc_77ac_9c65,
    0x2de9_2c6f_592b_0275,
    0x4a74_84aa_6ea6_e483,
    0x5cb0_a9dc_bd41_fbd4,
    0x76f9_88da_8311_53b5,
    0x983e_5152_ee66_dfab,
    0xa831_c66d_2db4_3210,
    0xb003_27c8_98fb_213f,
    0xbf59_7fc7_beef_0ee4,
    0xc6e0_0bf3_3da8_8fc2,
    0xd5a7_9147_930a_a725,
    0x06ca_6351_e003_826f,
    0x1429_2967_0a0e_6e70,
    0x27b7_0a85_46d2_2ffc,
    0x2e1b_2138_5c26_c926,
    0x4d2c_6dfc_5ac4_2aed,
    0x5338_0d13_9d95_b3df,
    0x650a_7354_8baf_63de,
    0x766a_0abb_3c77_b2a8,
    0x81c2_c92e_47ed_aee6,
    0x9272_2c85_1482_353b,
    0xa2bf_e8a1_4cf1_0364,
    0xa81a_664b_bc42_3001,
    0xc24b_8b70_d0f8_9791,
    0xc76c_51a3_0654_be30,
    0xd192_e819_d6ef_5218,
    0xd699_0624_5565_a910,
    0xf40e_3585_5771_202a,
    0x106a_a070_32bb_d1b8,
    0x19a4_c116_b8d2_d0c8,
    0x1e37_6c08_5141_ab53,
    0x2748_774c_df8e_eb99,
    0x34b0_bcb5_e19b_48a8,
    0x391c_0cb3_c5c9_5a63,
    0x4ed8_aa4a_e341_8acb,
    0x5b9c_ca4f_7763_e373,
    0x682e_6ff3_d6b2_b8a3,
    0x748f_82ee_5def_b2fc,
    0x78a5_636f_4317_2f60,
    0x84c8_7814_a1f0_ab72,
    0x8cc7_0208_1a64_39ec,
    0x90be_fffa_2363_1e28,
    0xa450_6ceb_de82_bde9,
    0xbef9_a3f7_b2c6_7915,
    0xc671_78f2_e372_532b,
    0xca27_3ece_ea26_619c,
    0xd186_b8c7_21c0_c207,
    0xeada_7dd6_cde0_eb1e,
    0xf57d_4f7f_ee6e_d178,
    0x06f0_67aa_7217_6fba,
    0x0a63_7dc5_a2c8_98a6,
    0x113f_9804_bef9_0dae,
    0x1b71_0b35_131c_471b,
    0x28db_77f5_2304_7d84,
    0x32ca_ab7b_40c7_2493,
    0x3c9e_be0a_15c9_bebc,
    0x431d_67c4_9c10_0d4c,
    0x4cc5_d4be_cb3e_42b6,
    0x597f_299c_fc65_7e2a,
    0x5fcb_6fab_3ad6_faec,
    0x6c44_198c_4a47_5817,
];

const KMD5: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee,
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501,
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be,
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821,
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa,
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8,
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed,
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a,
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c,
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70,
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05,
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665,
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039,
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1,
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1,
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391,
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Algo {
    Md5,
    Sha1,
    Sha256,
    Sha512,
}

impl Algo {
    pub fn parse(name: &str) -> Option<Algo> {
        Some(match name {
            "md5" => Algo::Md5,
            "sha1" => Algo::Sha1,
            "sha256" => Algo::Sha256,
            "sha512" => Algo::Sha512,
            _ => return None,
        })
    }

    fn block(self) -> usize {
        if self == Algo::Sha512 {
            128
        } else {
            64
        }
    }

    pub fn hash(self, data: &[u8]) -> Vec<u8> {
        match self {
            Algo::Md5 => md5(data),
            Algo::Sha1 => sha1(data),
            Algo::Sha256 => sha256(data),
            Algo::Sha512 => sha512(data),
        }
    }

    pub fn hmac(self, key: &[u8], data: &[u8]) -> Vec<u8> {
        let mut k = if key.len() > self.block() { self.hash(key) } else { key.to_vec() };
        k.resize(self.block(), 0);
        let pad = |x: u8| k.iter().map(|b| b ^ x).collect::<Vec<u8>>();
        let inner = self.hash(&[&pad(0x36), data].concat());
        self.hash(&[pad(0x5c), inner].concat())
    }
}

/// 글을 블록 단위로 넘긴다. 끝에는 1비트·0·길이(비트 수)를 채운다.
fn blocks(data: &[u8], size: usize, big_endian: bool, mut f: impl FnMut(&[u8])) {
    let whole = data.chunks_exact(size);
    let rest = whole.remainder();
    whole.for_each(&mut f);
    let len_at = size / 8;
    let mut tail = rest.to_vec();
    tail.push(0x80);
    while tail.len() % size != size - len_at {
        tail.push(0);
    }
    let bits = (data.len() as u128) * 8;
    if big_endian {
        tail.extend_from_slice(&bits.to_be_bytes()[16 - len_at..]);
    } else {
        tail.extend_from_slice(&bits.to_le_bytes()[..len_at]);
    }
    tail.chunks_exact(size).for_each(f);
}

fn be32(b: &[u8]) -> u32 {
    b.iter().fold(0, |n, &x| n << 8 | x as u32)
}

fn be64(b: &[u8]) -> u64 {
    b.iter().fold(0, |n, &x| n << 8 | x as u64)
}

fn sha256(data: &[u8]) -> Vec<u8> {
    let mut h = H256;
    blocks(data, 64, true, |b| {
        let mut w = [0u32; 16];
        for (x, c) in w.iter_mut().zip(b.chunks_exact(4)) {
            *x = be32(c);
        }
        block256(&mut h, &w);
    });
    h.iter().flat_map(|x| x.to_be_bytes()).collect()
}

const H256: [u32; 8] =
    [0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a, 0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19];

/// SHA-256의 한 블록.
fn block256(h: &mut [u32; 8], b: &[u32; 16]) {
    let mut w = [0u32; 64];
    w[..16].copy_from_slice(b);
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let mut v = *h;
    for i in 0..64 {
        let [a, b, c, d, e, f, g, hh] = v;
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ (!e & g);
        let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K256[i]).wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        v = [t1.wrapping_add(s0).wrapping_add(maj), a, b, c, d.wrapping_add(t1), e, f, g];
    }
    for (x, y) in h.iter_mut().zip(v) {
        *x = x.wrapping_add(y);
    }
}

/// PBKDF2-HMAC-SHA256의 첫 32바이트 (RFC 8018). 일부러 느린 계산이라 `go_on`으로 가끔 물어 멈출 수 있게 한다.
pub fn pbkdf2<E>(
    password: &[u8],
    salt: &[u8],
    rounds: u32,
    mut go_on: impl FnMut() -> Result<(), E>,
) -> Result<[u8; 32], E> {
    let mut key = if password.len() > 64 { sha256(password) } else { password.to_vec() };
    key.resize(64, 0);
    let words = |b: &[u8]| {
        let mut w = [0u32; 16];
        w.iter_mut().zip(b.chunks_exact(4)).for_each(|(x, c)| *x = be32(c));
        w
    };
    // 키를 섞은 뒤의 상태는 늘 같다 — 한 번만 구해 둔다
    let pad = |x: u8| {
        let mut h = H256;
        block256(&mut h, &words(&key.iter().map(|b| b ^ x).collect::<Vec<u8>>()));
        h
    };
    let (inner, outer) = (pad(0x36), pad(0x5c));
    let mut u = words(&Algo::Sha256.hmac(password, &[salt, &1u32.to_be_bytes()].concat()));
    // 32바이트 글 뒤의 채움: 1비트와 길이(앞의 키 블록까지 96바이트)
    (u[8], u[15]) = (0x8000_0000, 768);
    let mut out = [0u32; 8];
    out.copy_from_slice(&u[..8]);
    for i in 1..rounds {
        if i % 8192 == 0 {
            go_on()?;
        }
        for start in [inner, outer] {
            let mut h = start;
            block256(&mut h, &u);
            u[..8].copy_from_slice(&h);
        }
        out.iter_mut().zip(&u).for_each(|(x, y)| *x ^= y);
    }
    let mut bytes = [0; 32];
    bytes.chunks_exact_mut(4).zip(out).for_each(|(b, x)| b.copy_from_slice(&x.to_be_bytes()));
    Ok(bytes)
}

fn sha512(data: &[u8]) -> Vec<u8> {
    let mut h: [u64; 8] = [
        0x6a09_e667_f3bc_c908,
        0xbb67_ae85_84ca_a73b,
        0x3c6e_f372_fe94_f82b,
        0xa54f_f53a_5f1d_36f1,
        0x510e_527f_ade6_82d1,
        0x9b05_688c_2b3e_6c1f,
        0x1f83_d9ab_fb41_bd6b,
        0x5be0_cd19_137e_2179,
    ];
    blocks(data, 128, true, |b| {
        let mut w = [0u64; 80];
        for (i, c) in b.chunks_exact(8).enumerate() {
            w[i] = be64(c);
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..80 {
            let [a, b, c, d, e, f, g, hh] = v;
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K512[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            v = [t1.wrapping_add(s0).wrapping_add(maj), a, b, c, d.wrapping_add(t1), e, f, g];
        }
        for (x, y) in h.iter_mut().zip(v) {
            *x = x.wrapping_add(y);
        }
    });
    h.iter().flat_map(|x| x.to_be_bytes()).collect()
}

fn sha1(data: &[u8]) -> Vec<u8> {
    let mut h: [u32; 5] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0];
    blocks(data, 64, true, |b| {
        let mut w = [0u32; 80];
        for (i, c) in b.chunks_exact(4).enumerate() {
            w[i] = be32(c);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let mut v = h;
        for (i, x) in w.iter().enumerate() {
            let [a, b, c, d, e] = v;
            let (f, k) = match i / 20 {
                0 => ((b & c) | (!b & d), 0x5a82_7999),
                1 => (b ^ c ^ d, 0x6ed9_eba1),
                2 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*x);
            v = [t, a, b.rotate_left(30), c, d];
        }
        for (x, y) in h.iter_mut().zip(v) {
            *x = x.wrapping_add(y);
        }
    });
    h.iter().flat_map(|x| x.to_be_bytes()).collect()
}

fn md5(data: &[u8]) -> Vec<u8> {
    const SHIFT: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let mut h: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    blocks(data, 64, false, |b| {
        let mut m = [0u32; 16];
        for (i, c) in b.chunks_exact(4).enumerate() {
            m[i] = be32(c).swap_bytes();
        }
        let mut v = h;
        for i in 0..64 {
            let [a, b, c, d] = v;
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let t = a.wrapping_add(f).wrapping_add(KMD5[i]).wrapping_add(m[g]);
            v = [d, b.wrapping_add(t.rotate_left(SHIFT[i / 16][i % 4])), b, c];
        }
        for (x, y) in h.iter_mut().zip(v) {
            *x = x.wrapping_add(y);
        }
    });
    h.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// 운영체제의 암호용 난수로 버퍼를 채운다.
#[cfg(unix)]
pub fn os_random(buf: &mut [u8]) -> std::io::Result<()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(buf)
}

#[cfg(windows)]
pub fn os_random(buf: &mut [u8]) -> std::io::Result<()> {
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(alg: *mut std::ffi::c_void, buf: *mut u8, len: u32, flags: u32) -> i32;
    }
    const USE_SYSTEM_PREFERRED_RNG: u32 = 2;
    for part in buf.chunks_mut(1 << 20) {
        // Safety: part는 len 바이트만큼 쓸 수 있는 버퍼다. alg가 null이고 위 플래그를 주면 시스템 난수기를 쓴다.
        let r = unsafe {
            BCryptGenRandom(std::ptr::null_mut(), part.as_mut_ptr(), part.len() as u32, USE_SYSTEM_PREFERRED_RNG)
        };
        if r != 0 {
            return Err(std::io::Error::other(format!("BCryptGenRandom 실패 ({r:#x})")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn pbkdf2_known_answers() {
        // Python hashlib.pbkdf2_hmac으로 만든 값
        for (password, salt, rounds, want) in [
            ("password", "salt", 1, "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"),
            ("password", "salt", 2, "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"),
            ("password", "salt", 4096, "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"),
            (
                &"x".repeat(70),
                &"NaCl".repeat(20),
                3,
                "5c586cdcb5d2bf90749cb89a741bc0226a18576c221e8e4f9e5d65bc8261cc35",
            ),
        ] {
            assert_eq!(hex(&pbkdf2::<()>(password.as_bytes(), salt.as_bytes(), rounds, || Ok(())).unwrap()), want);
        }
        assert_eq!(pbkdf2(b"a", b"b", 100_000, || Err(7)), Err(7));
    }

    #[test]
    fn known_answers() {
        // Python hashlib으로 만든 값 (블록 경계 앞뒤 길이를 포함)
        for (algo, len, want) in [
            (Algo::Md5, 0, "d41d8cd98f00b204e9800998ecf8427e"),
            (Algo::Md5, 3, "eb1c1c0a1baa4f725055e88c48ba44b6"),
            (Algo::Md5, 55, "8c3eb046bcdb1f0ffe75fdbaf890cf13"),
            (Algo::Md5, 56, "d5e0fa3122448ddd3d843a9c5ed9e839"),
            (Algo::Md5, 64, "7b412e00d38c31b0845a4f502d39d5e3"),
            (Algo::Md5, 111, "b349d017d9b95d354fced02f92fbcbe1"),
            (Algo::Md5, 112, "e6d16c6ccf0b598fcf4ec660cf186b95"),
            (Algo::Md5, 128, "912f49566518d1b4c883f811d86ddecc"),
            (Algo::Md5, 1000, "7874d3c13d4ed33f057def947e0621ef"),
            (Algo::Sha1, 0, "da39a3ee5e6b4b0d3255bfef95601890afd80709"),
            (Algo::Sha1, 3, "29c4bb974bf7a401e2e225f0f9d7ab5e498cc742"),
            (Algo::Sha1, 55, "04bb34aef4880b625e6b1564a014abd25fc02bfe"),
            (Algo::Sha1, 56, "83b9fcb6d3e3b20f376ab989a1b6353bcc6c0f44"),
            (Algo::Sha1, 64, "54305ee7e4c7bc5a96afc6d1994fc52d9bcb665f"),
            (Algo::Sha1, 111, "414108793894bbb9a18f912750410a0289258533"),
            (Algo::Sha1, 112, "17dfea8e215aefe4589a0bf3880d58ae70402c57"),
            (Algo::Sha1, 128, "22485dc0d1e1d6e9e93e4a2a4667b8e979456379"),
            (Algo::Sha1, 1000, "f50d11c8ae2b20fe2598e99a6a2cb859e302615c"),
            (Algo::Sha256, 0, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
            (Algo::Sha256, 3, "ce562c676ea7aba9812f54db146b0096011bf3e423edfb0a6f8fb2b02674a801"),
            (Algo::Sha256, 55, "16fa57a0a3423a715d594516339f36189d6b5f93754a9714fef202616a9fabfe"),
            (Algo::Sha256, 56, "c37b44e5f1b18554b36966f4f8e08bfbf3164c4b6c10374d12d89850892073c5"),
            (Algo::Sha256, 64, "66bd4633ed6f71c4ecfa4763bf7ba1c8ec7612de9aa6c0578a7b675207c71e0b"),
            (Algo::Sha256, 111, "1796402e8fc028fc1d3a61e3e4cac839872632c2d7b381cbd802d0768f5cfd13"),
            (Algo::Sha256, 112, "e19b57d2618b2898cb915bf2be9bf558f761faa651cd6c5f892610750714dea4"),
            (Algo::Sha256, 128, "e462c130fef8c97e34f7dc3ff3ad2f8b3533ab849af21c10531552a2852387a4"),
            (Algo::Sha256, 1000, "095ecb62e30793ab4b954cd6a0586d0cc91f7ea5b1332694d8da780e98676d78"),
            (Algo::Sha512, 0, "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"),
            (Algo::Sha512, 3, "e3e811b3993a662d9b9b625208626836ec682ab11e6b6691fec762b3a54aad3e08f3e7eaed4584327de1168621179af623bbe26acb907d3279c7ad14e1a4e97e"),
            (Algo::Sha512, 55, "44f6d40f3dc121a98043a1771d55650d64a6f196078beedd9c6ca6fe7301166688bf9b5cb4c5057df7345665ef7f1a4ffddd0743615d9ececca811d304e2afd3"),
            (Algo::Sha512, 56, "acf4d3a552c68dc641082395cf73955b7a496e67e4b7968e3d3154367f9ca548b7b90e82d35bdc63c5abba19a5d8cd24ac3626c55219f311afea1c3c164a891b"),
            (Algo::Sha512, 64, "1df51ad9960b51cd1d186dc402e9070ead3d517047225dee450a3d0a6a85c2e33759bea36f40ab8ef53360529e8a49fb83e9d9d2f03d49be1faa06c3054925f7"),
            (Algo::Sha512, 111, "3dfde1184fd99f233f98be4250f4edb9b535157909b668334370742204d97e047f1fd6a74bb5ba447f337286f421d9af957811f7ef62a458771457da126cb65e"),
            (Algo::Sha512, 112, "acc96c509e6d01787330a4c6a241e2cda9dcc2529dbe4288dbbcc3812133233c4698831127cf6ed0b333632b22715a5ce53a0a1002a684367b71c98aa6d1d900"),
            (Algo::Sha512, 128, "31f33a52b36dc2e70c83b604fa999a5cabf33bf70e4556fbed7bff10870c1b7b241dd3f15d1ade24599f068fc58ab51e0028b0f0c98895c23358e8dee032ce06"),
            (Algo::Sha512, 1000, "76f1e766ac03deff8c614780dc1f26825ad762f92fbba09e2552cd70b2d6333816e7edec5d8820e8460601ea18d55b4fb154528db99a0bf17670f15f74c82cb7"),
        ] {
            let data: Vec<u8> = (0..len).map(|i: usize| (i * 7 + 1) as u8).collect();
            assert_eq!(hex(&algo.hash(&data)), want, "{algo:?} {len}");
        }
        assert_eq!(hex(&Algo::Sha256.hash(b"abc"))[..16], *"ba7816bf8f01cfea");
    }

    #[test]
    fn hmac_known_answers() {
        assert_eq!(
            hex(&Algo::Sha256.hmac(&b"key"[..], b"hello")),
            "9307b3b915efb5171ff14d8cb55fbcc798c6c0ef1456d66ded1a6aa723a58b7b"
        );
        assert_eq!(hex(&Algo::Sha1.hmac(&[b'k'; 100], b"hello")), "43093d643d58f5665d256f47adaac024ed7ba08e");
        assert_eq!(
            hex(&Algo::Sha512.hmac(&[b'k'; 200], b"")),
            "25817dd748c9446b2b0201af68cec787d1732c0f570ef6803bf33a577080b794f706754f99214ec4606384f9c72131ea2f62d01d07eb2e0e7d7e4a75ab6e3f1c"
        );
        assert_eq!(hex(&Algo::Md5.hmac(&[b'k'; 0], b"x")), "5a470ef74cd7af75c375be99c6ef771f");
    }

    #[test]
    fn os_random_differs() {
        let (mut a, mut b) = ([0u8; 32], [0u8; 32]);
        os_random(&mut a).unwrap();
        os_random(&mut b).unwrap();
        assert_ne!(a, b);
    }
}
