//! Exact Minecraft 1.18+ Xoroshiro128++ random generator, Stafford13 seed mixing,
//! and RFC 1321 MD5 hash-based positional seed derivation.

#[inline(always)]
pub fn mix_stafford13(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[derive(Clone, Copy, Debug)]
pub struct Seed128 {
    pub lo: u64,
    pub hi: u64,
}

impl Seed128 {
    /// Vanilla `RandomSupport.upgradeSeedTo128bit`
    #[inline(always)]
    pub fn from_i64(seed: i64) -> Self {
        let s = seed as u64;
        let lo = s ^ 0x6A09_E667_F3BC_C909;
        let hi = lo.wrapping_add(0x9E37_79B9_7F4A_7C15);
        Self {
            lo: mix_stafford13(lo),
            hi: mix_stafford13(hi),
        }
    }

    /// Vanilla `RandomSupport.seedFromHashOf` (first 16 bytes of MD5, big-endian u64 pair)
    pub fn from_hash_of(name: &str) -> Self {
        let digest = md5_digest(name.as_bytes());
        let lo = u64::from_be_bytes([
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
        ]);
        let hi = u64::from_be_bytes([
            digest[8], digest[9], digest[10], digest[11], digest[12], digest[13], digest[14],
            digest[15],
        ]);
        Self { lo, hi }
    }

    #[inline(always)]
    pub fn xor(self, other: Self) -> Self {
        Self {
            lo: self.lo ^ other.lo,
            hi: self.hi ^ other.hi,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Xoroshiro128PlusPlus {
    lo: u64,
    hi: u64,
}

impl Xoroshiro128PlusPlus {
    #[inline(always)]
    pub fn from_seed128(seed: Seed128) -> Self {
        let mut lo = seed.lo;
        let mut hi = seed.hi;
        if (lo | hi) == 0 {
            lo = 0x9E37_79B9_7F4A_7C15;
            hi = 0x6A09_E667_F3BC_C909;
        }
        Self { lo, hi }
    }

    #[inline(always)]
    pub fn from_i64(seed: i64) -> Self {
        Self::from_seed128(Seed128::from_i64(seed))
    }

    #[inline(always)]
    pub fn next_u64(&mut self) -> u64 {
        let s0 = self.lo;
        let mut s1 = self.hi;
        let result = s0.wrapping_add(s1).rotate_left(17).wrapping_add(s0);
        s1 ^= s0;
        self.lo = s0.rotate_left(49) ^ s1 ^ (s1 << 21);
        self.hi = s1.rotate_left(28);
        result
    }

    #[inline(always)]
    pub fn next_i32(&mut self) -> i32 {
        self.next_u64() as i32
    }

    #[inline(always)]
    pub fn next_i32_bound(&mut self, bound: u32) -> u32 {
        debug_assert!(bound > 0);
        let mut prod = (self.next_u64() as u32 as u64) * (bound as u64);
        let mut low = prod as u32;
        if low < bound {
            let threshold = bound.wrapping_neg() % bound;
            while low < threshold {
                prod = (self.next_u64() as u32 as u64) * (bound as u64);
                low = prod as u32;
            }
        }
        (prod >> 32) as u32
    }

    #[inline(always)]
    pub fn next_f64(&mut self) -> f64 {
        const SCALE: f64 = 1.0 / ((1u64 << 53) as f64);
        ((self.next_u64() >> 11) as f64) * SCALE
    }

    #[inline(always)]
    pub fn next_f32(&mut self) -> f32 {
        const SCALE: f32 = 1.0 / ((1u32 << 24) as f32);
        ((self.next_u64() >> 40) as f32) * SCALE
    }

    #[inline(always)]
    pub fn fork(&mut self) -> Self {
        let lo = self.next_u64();
        let hi = self.next_u64();
        Self::from_seed128(Seed128 { lo, hi })
    }

    #[inline(always)]
    pub fn fork_positional(&mut self) -> PositionalRandom {
        PositionalRandom {
            lo: self.next_u64(),
            hi: self.next_u64(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PositionalRandom {
    lo: u64,
    hi: u64,
}

impl PositionalRandom {
    #[inline(always)]
    pub fn from_hash_of(&self, name: &str) -> Xoroshiro128PlusPlus {
        let h = Seed128::from_hash_of(name);
        Xoroshiro128PlusPlus::from_seed128(Seed128 {
            lo: self.lo ^ h.lo,
            hi: self.hi ^ h.hi,
        })
    }

    #[inline(always)]
    pub fn at(&self, x: i32, y: i32, z: i32) -> Xoroshiro128PlusPlus {
        let pos_seed = get_seed(x, y, z) as u64;
        Xoroshiro128PlusPlus::from_seed128(Seed128 {
            lo: pos_seed ^ self.lo,
            hi: self.hi,
        })
    }
}

/// Vanilla `Mth.getSeed(x, y, z)`
#[inline(always)]
pub fn get_seed(x: i32, y: i32, z: i32) -> i64 {
    let mut i = (x.wrapping_mul(3129871) as i64) ^ ((z as i64).wrapping_mul(116129781)) ^ (y as i64);
    i = i
        .wrapping_mul(i)
        .wrapping_mul(42317861)
        .wrapping_add(i.wrapping_mul(11));
    i >> 16
}

/// Compact RFC 1321 MD5 implementation (zero dependencies).
pub fn md5_digest(input: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];

    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;

    let bit_len = (input.len() as u64) * 8;
    let mut msg = input.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut m = [0u32; 16];
    for chunk in msg.chunks_exact(64) {
        for i in 0..16 {
            let o = i * 4;
            m[i] = u32::from_le_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
        }
        let mut a = a0;
        let mut b = b0;
        let mut c = c0;
        let mut d = d0;
        for i in 0..64 {
            let (f, g) = if i < 16 {
                ((b & c) | ((!b) & d), i)
            } else if i < 32 {
                ((d & b) | ((!d) & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | (!d)), (7 * i) % 16)
            };
            let f = f.wrapping_add(a).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}
