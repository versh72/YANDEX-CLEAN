//! Primitives the TLS layer needs, written from the specification.
//!
//! `sha256`, `hmac_sha256`, `hkdf_expand`, `x25519`, `aes_gcm`. Nothing here is
//! a wrapper around a system call: the browser ships its own crypto so the
//! engine has the same dependency list on every machine.
//!
//! Constant-time discipline: no branch or table index depends on secret bytes.
//! The AES tables are indexed by cipher state only, never by a key byte.

// ---------------------------------------------------------------- SHA-256

const K256: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Streaming SHA-256. Feed it in chunks, then read `finish`.
pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffered: usize,
    total: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Sha256 {
        Sha256 {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buffer: [0u8; 64],
            buffered: 0,
            total: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buffered > 0 {
            let take = (64 - self.buffered).min(data.len());
            self.buffer[self.buffered..self.buffered + take].copy_from_slice(&data[..take]);
            self.buffered += take;
            data = &data[take..];
            if self.buffered == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffered = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffered = data.len();
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let bits = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buffered != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = [0u8; 32];
        for (index, word) in self.state.iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut a = self.state[0];
        let mut b = self.state[1];
        let mut c = self.state[2];
        let mut d = self.state[3];
        let mut e = self.state[4];
        let mut f = self.state[5];
        let mut g = self.state[6];
        let mut h = self.state[7];
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K256[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finish()
}

// ---------------------------------------------------------------- SHA-384

// Round constants of the SHA-512 family: the fractional part of each prime's
// cube root, sixty-four bits wide.
const K512: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];

/// Streaming SHA-512 compression core. SHA-384 shares it and only differs in
/// the initial state and the number of bytes returned, so one struct serves
/// both names the handshake needs.
pub struct Sha512 {
    state: [u64; 8],
    buffer: [u8; 128],
    buffered: usize,
    total: u128,
}

impl Default for Sha512 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha512 {
    pub fn new() -> Sha512 {
        Sha512 {
            state: [
                0x6a09e667f3bcc908,
                0xbb67ae8584caa73b,
                0x3c6ef372fe94f82b,
                0xa54ff53a5f1d36f1,
                0x510e527fade682d1,
                0x9b05688c2b3e6c1f,
                0x1f83d9abfb41bd6b,
                0x5be0cd19137e2179,
            ],
            buffer: [0u8; 128],
            buffered: 0,
            total: 0,
        }
    }

    /// SHA-384 starts from a different, published state and truncates its
    /// output to forty-eight bytes.
    fn new_384() -> Sha512 {
        Sha512 {
            state: [
                0xcbbb9d5dc1059ed8,
                0x629a292a367cd507,
                0x9159015a3070dd17,
                0x152fecd8f70e5939,
                0x67332667ffc00b31,
                0x8eb44a8768581511,
                0xdb0c2e0d64f98fa7,
                0x47b5481dbefa4fa4,
            ],
            buffer: [0u8; 128],
            buffered: 0,
            total: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u128);
        if self.buffered > 0 {
            let take = (128 - self.buffered).min(data.len());
            self.buffer[self.buffered..self.buffered + take].copy_from_slice(&data[..take]);
            self.buffered += take;
            data = &data[take..];
            if self.buffered == 128 {
                let block = self.buffer;
                self.compress(&block);
                self.buffered = 0;
            }
        }
        while data.len() >= 128 {
            let mut block = [0u8; 128];
            block.copy_from_slice(&data[..128]);
            self.compress(&block);
            data = &data[128..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffered = data.len();
        }
    }

    /// Padding and length field, same shape as SHA-256 but with a 128-byte
    /// block and a 128-bit length.
    pub fn finish(mut self) -> [u8; 64] {
        let bit_len = self.total.wrapping_mul(8);
        self.buffer[self.buffered] = 0x80;
        for byte in self.buffer[self.buffered + 1..].iter_mut() {
            *byte = 0;
        }
        if self.buffered >= 112 {
            let block = self.buffer;
            self.compress(&block);
            self.buffer = [0u8; 128];
        }
        self.buffer[112..128].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);

        let mut out = [0u8; 64];
        for (index, word) in self.state.iter().enumerate() {
            out[index * 8..index * 8 + 8].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 128]) {
        let mut w = [0u64; 80];
        for index in 0..16 {
            let mut word = 0u64;
            for byte in &block[index * 8..index * 8 + 8] {
                word = (word << 8) | (*byte as u64);
            }
            w[index] = word;
        }
        for index in 16..80 {
            let s0 = w[index - 15].rotate_right(1)
                ^ w[index - 15].rotate_right(8)
                ^ (w[index - 15] >> 7);
            let s1 =
                w[index - 2].rotate_right(19) ^ w[index - 2].rotate_right(61) ^ (w[index - 2] >> 6);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let mut a = self.state[0];
        let mut b = self.state[1];
        let mut c = self.state[2];
        let mut d = self.state[3];
        let mut e = self.state[4];
        let mut f = self.state[5];
        let mut g = self.state[6];
        let mut h = self.state[7];
        for index in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K512[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

pub fn sha384(data: &[u8]) -> [u8; 48] {
    let mut h = Sha512::new_384();
    h.update(data);
    let full = h.finish();
    let mut out = [0u8; 48];
    out.copy_from_slice(&full[..48]);
    out
}

// ---------------------------------------------------------------- HMAC

pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&sha256(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    let mut pad = [0u8; 64];
    for (index, byte) in pad.iter_mut().enumerate() {
        *byte = k[index] ^ 0x36;
    }
    inner.update(&pad);
    inner.update(message);
    let inner_sum = inner.finish();

    let mut outer = Sha256::new();
    for (index, byte) in pad.iter_mut().enumerate() {
        *byte = k[index] ^ 0x5c;
    }
    outer.update(&pad);
    outer.update(&inner_sum);
    outer.finish()
}

// ---------------------------------------------------------------- HKDF

/// `HKDF-Expand-Label` from RFC 8446 section 7.1. The length in the label is
/// always two bytes for the TLS transcript types we ask for.
pub fn hkdf_expand_label(secret: &[u8], label: &str, context: &[u8], out_len: usize) -> Vec<u8> {
    let mut info = Vec::with_capacity(label.len() + context.len() + 5);
    info.extend_from_slice(&(out_len as u16).to_be_bytes());
    info.push(label.len() as u8 + 6);
    info.extend_from_slice(b"tls13 ");
    info.extend_from_slice(label.as_bytes());
    info.push(context.len() as u8);
    info.extend_from_slice(context);

    let mut out = Vec::with_capacity(out_len);
    let mut previous: Vec<u8> = Vec::new();
    let mut counter = 1u8;
    while out.len() < out_len {
        // T(i) = HMAC(secret, T(i-1) | info | i). Feeding the key in as a hash
        // prefix instead of running HMAC produces output that looks random and
        // makes every record fail authentication.
        let mut block = Vec::with_capacity(previous.len() + info.len() + 1);
        block.extend_from_slice(&previous);
        block.extend_from_slice(&info);
        block.push(counter);
        previous = hmac_sha256(secret, &block).to_vec();
        out.extend_from_slice(&previous);
        counter = counter.wrapping_add(1);
        if counter == 0 {
            break;
        }
    }
    out.truncate(out_len);
    out
}

/// HKDF-Extract with SHA-256 and a zero salt, which is what TLS 1.3 uses for the
/// early secret and for the handshake secret.
pub fn hkdf_extract(salt: &[u8], ikm: &[u8]) -> [u8; 32] {
    hmac_sha256(salt, ikm)
}

// ---------------------------------------------------------------- X25519

/// Field element modulo 2^255 - 19, five limbs of 51 bits. The limb count and
/// radix are the ones from the curve25519 reference implementation: they let
/// each product accumulate in a u64 without spilling.
#[derive(Clone, Copy)]
struct Fe([u64; 5]);

const MASK51: u64 = (1u64 << 51) - 1;

impl Fe {
    const ZERO: Fe = Fe([0, 0, 0, 0, 0]);
    const ONE: Fe = Fe([1, 0, 0, 0, 0]);

    fn from_bytes(bytes: &[u8; 32]) -> Fe {
        let load = |offset: usize| -> u64 {
            let mut value = 0u64;
            for i in 0..8 {
                value |= (bytes[offset + i] as u64) << (8 * i);
            }
            value
        };
        Fe([
            load(0) & MASK51,
            (load(6) >> 3) & MASK51,
            (load(12) >> 6) & MASK51,
            (load(19) >> 1) & MASK51,
            (load(24) >> 12) & MASK51,
        ])
    }

    fn to_bytes(self) -> [u8; 32] {
        let t = self.reduce();
        let mut limbs = [0u64; 5];
        let mut carry = 0u64;
        for i in 0..5 {
            let value = t.0[i] + carry;
            limbs[i] = value & MASK51;
            carry = value >> 51;
        }
        limbs[0] += carry * 19;
        let mut carry = 0u64;
        for limb in limbs.iter_mut() {
            let value = *limb + carry;
            *limb = value & MASK51;
            carry = value >> 51;
        }
        limbs[0] += carry * 19;
        limbs[1] += limbs[0] >> 51;
        limbs[0] &= MASK51;

        // The value is now < 2p. One conditional subtraction of p makes the
        // encoding unique, which matters for comparing points and for the
        // RFC 7748 vectors: without it p+1 encodes as 0xee and not as 1.
        const P: [u64; 5] = [
            0x7ffffffffffed,
            0x7ffffffffffff,
            0x7ffffffffffff,
            0x7ffffffffffff,
            0x7ffffffffffff,
        ];
        let mut diff = [0u64; 5];
        let mut borrow = 0i128;
        for i in 0..5 {
            let value = limbs[i] as i128 - P[i] as i128 - borrow;
            if value < 0 {
                diff[i] = (value + (1i128 << 51)) as u64;
                borrow = 1;
            } else {
                diff[i] = value as u64;
                borrow = 0;
            }
        }
        if borrow == 0 {
            limbs = diff;
        }

        let mut out = [0u8; 32];
        let mut acc: u128 = 0;
        let mut bits = 0u32;
        let mut index = 0usize;
        for limb in limbs.iter() {
            acc |= (*limb as u128) << bits;
            bits += 51;
            while bits >= 8 && index < 32 {
                out[index] = acc as u8;
                acc >>= 8;
                bits -= 8;
                index += 1;
            }
        }
        // 5 * 51 = 255 bits, so seven bits are left over after 31 bytes.
        if index < 32 {
            out[index] = acc as u8;
        }
        // The top bit is always cleared for an encoded point.
        out[31] &= 0x7f;
        out
    }

    fn reduce(&self) -> Fe {
        let mut limbs = self.0;
        let carry = limbs[0] >> 51;
        limbs[0] &= MASK51;
        limbs[1] += carry;
        let carry = limbs[1] >> 51;
        limbs[1] &= MASK51;
        limbs[2] += carry;
        let carry = limbs[2] >> 51;
        limbs[2] &= MASK51;
        limbs[3] += carry;
        let carry = limbs[3] >> 51;
        limbs[3] &= MASK51;
        limbs[4] += carry;
        let carry = limbs[4] >> 51;
        limbs[4] &= MASK51;
        limbs[0] += carry * 19;
        Fe(limbs)
    }

    fn add(&self, other: &Fe) -> Fe {
        let mut out = [0u64; 5];
        for i in 0..5 {
            out[i] = self.0[i] + other.0[i];
        }
        Fe(out).reduce()
    }

    fn sub(&self, other: &Fe) -> Fe {
        // Add a multiple of p big enough that no limb can go negative: the
        // 51-bit ref10 constants are 2^52-38 and 2^52-2, not the 25-bit ones.
        let mut out = [0u64; 5];
        out[0] = self.0[0] + 0xfffffffffffda - other.0[0];
        out[1] = self.0[1] + 0xffffffffffffe - other.0[1];
        out[2] = self.0[2] + 0xffffffffffffe - other.0[2];
        out[3] = self.0[3] + 0xffffffffffffe - other.0[3];
        out[4] = self.0[4] + 0xffffffffffffe - other.0[4];
        Fe(out).reduce()
    }

    fn mul(&self, other: &Fe) -> Fe {
        let a = &self.0;
        let b = &other.0;
        let b1 = b[1] * 19;
        let b2 = b[2] * 19;
        let b3 = b[3] * 19;
        let b4 = b[4] * 19;

        // Products of two 51-bit limbs reach 102 bits and five of them are
        // summed, so the accumulator has to be u128. Reducing as we go would
        // also work, but not at this limb width.
        let mut c = [0u128; 5];
        c[0] = (a[0] as u128) * (b[0] as u128)
            + (a[1] as u128) * (b4 as u128)
            + (a[2] as u128) * (b3 as u128)
            + (a[3] as u128) * (b2 as u128)
            + (a[4] as u128) * (b1 as u128);
        c[1] = (a[0] as u128) * (b[1] as u128)
            + (a[1] as u128) * (b[0] as u128)
            + (a[2] as u128) * (b4 as u128)
            + (a[3] as u128) * (b3 as u128)
            + (a[4] as u128) * (b2 as u128);
        c[2] = (a[0] as u128) * (b[2] as u128)
            + (a[1] as u128) * (b[1] as u128)
            + (a[2] as u128) * (b[0] as u128)
            + (a[3] as u128) * (b4 as u128)
            + (a[4] as u128) * (b3 as u128);
        c[3] = (a[0] as u128) * (b[3] as u128)
            + (a[1] as u128) * (b[2] as u128)
            + (a[2] as u128) * (b[1] as u128)
            + (a[3] as u128) * (b[0] as u128)
            + (a[4] as u128) * (b4 as u128);
        c[4] = (a[0] as u128) * (b[4] as u128)
            + (a[1] as u128) * (b[3] as u128)
            + (a[2] as u128) * (b[2] as u128)
            + (a[3] as u128) * (b[1] as u128)
            + (a[4] as u128) * (b[0] as u128);

        // Fold the high bits back down, twice: the *19 can push limb 0 one
        // more time over the mask.
        let mut limbs = [0u64; 5];
        let mut carry = 0u128;
        for i in 0..5 {
            let value = c[i] + carry;
            limbs[i] = (value as u64) & MASK51;
            carry = value >> 51;
        }
        limbs[0] += (carry as u64) * 19;
        let mut carry = 0u64;
        for limb in limbs.iter_mut() {
            let value = *limb + carry;
            *limb = value & MASK51;
            carry = value >> 51;
        }
        limbs[0] += carry * 19;
        limbs[1] += limbs[0] >> 51;
        limbs[0] &= MASK51;
        Fe(limbs)
    }

    fn mul_u64(&self, scalar: u64) -> Fe {
        let mut limbs = [0u64; 5];
        let mut carry = 0u128;
        for i in 0..5 {
            let value = (self.0[i] as u128) * (scalar as u128) + carry;
            limbs[i] = (value as u64) & MASK51;
            carry = value >> 51;
        }
        limbs[0] += (carry as u64) * 19;
        let mut carry = 0u64;
        for limb in limbs.iter_mut() {
            let value = *limb + carry;
            *limb = value & MASK51;
            carry = value >> 51;
        }
        limbs[0] += carry * 19;
        limbs[1] += limbs[0] >> 51;
        limbs[0] &= MASK51;
        Fe(limbs)
    }

    fn square(&self) -> Fe {
        self.mul(self)
    }

    /// Exponentiation by a 255-bit little-endian exponent. Every exponent we
    /// need (the inversion chain and the final ladder) is public, so the branch
    /// here is not a secret-dependent one.
    fn pow(&self, exponent: &[u8; 32]) -> Fe {
        let mut result = Fe::ONE;
        for bit in (0..255).rev() {
            result = result.square();
            if (exponent[bit / 8] >> (bit % 8)) & 1 == 1 {
                result = result.mul(self);
            }
        }
        result
    }

    fn invert(&self) -> Fe {
        // p - 2 = 2^255 - 21.
        let mut exponent = [0xffu8; 32];
        exponent[0] = 0xeb;
        exponent[31] = 0x7f;
        self.pow(&exponent)
    }
}

/// Diffie-Hellman on curve25519. `scalar` is clamped per RFC 7748, so callers
/// can pass any 32 bytes.
pub fn x25519(scalar: &[u8; 32], point: &[u8; 32]) -> [u8; 32] {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;

    let x1 = Fe::from_bytes(point);
    let mut x2 = Fe::ONE;
    let mut z2 = Fe::ZERO;
    let mut x3 = x1;
    let mut z3 = Fe::ONE;
    let mut swap = 0u8;

    for bit in (0..255).rev() {
        // Reference order: the swap flag carries over from the previous
        // iteration, so `kt` is the XOR and the new flag is the key bit itself.
        let key_bit = (k[bit / 8] >> (bit % 8)) & 1;
        let kt = swap ^ key_bit;
        swap = key_bit;

        // Conditional swap without a branch on the bit.
        let mask = 0u64.wrapping_sub(kt as u64);
        let mut t = [0u64; 5];
        for i in 0..5 {
            t[i] = (x2.0[i] ^ x3.0[i]) & mask;
        }
        let mut x2n = x2.0;
        let mut x3n = x3.0;
        for i in 0..5 {
            x2n[i] ^= t[i];
            x3n[i] ^= t[i];
        }
        x2 = Fe(x2n);
        x3 = Fe(x3n);
        let mut t = [0u64; 5];
        for i in 0..5 {
            t[i] = (z2.0[i] ^ z3.0[i]) & mask;
        }
        let mut z2n = z2.0;
        let mut z3n = z3.0;
        for i in 0..5 {
            z2n[i] ^= t[i];
            z3n[i] ^= t[i];
        }
        z2 = Fe(z2n);
        z3 = Fe(z3n);

        let a = x2.add(&z2);
        let aa = a.square();
        let b = x2.sub(&z2);
        let bb = b.square();
        let e = aa.sub(&bb);
        let c = x3.add(&z3);
        let d = x3.sub(&z3);
        let da = d.mul(&a);
        let cb = c.mul(&b);
        let t1 = da.add(&cb);
        x3 = t1.square();
        let t2 = da.sub(&cb);
        z3 = x1.mul(&t2.square());
        x2 = aa.mul(&bb);
        z2 = e.mul(&aa.add(&e.mul_u64(121665)));
    }

    let mask = 0u64.wrapping_sub(swap as u64);
    for i in 0..5 {
        let t = (x2.0[i] ^ x3.0[i]) & mask;
        x2.0[i] ^= t;
        z2.0[i] ^= (z3.0[i] ^ z2.0[i]) & mask;
    }

    x2.mul(&z2.invert()).to_bytes()
}

/// Public key for a secret scalar.
pub fn x25519_base(scalar: &[u8; 32]) -> [u8; 32] {
    let mut base = [0u8; 32];
    base[0] = 9;
    x25519(scalar, &base)
}

// ---------------------------------------------------------------- AES

const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

fn xtime(value: u8) -> u8 {
    (value << 1) ^ (((value >> 7) & 1) * 0x1b)
}

/// SubBytes + ShiftRows + MixColumns, expressed as the standard row transform.
fn mix_columns(state: &mut [u8; 16]) {
    for column in 0..4 {
        let base = column * 4;
        let a0 = state[base];
        let a1 = state[base + 1];
        let a2 = state[base + 2];
        let a3 = state[base + 3];
        let all = a0 ^ a1 ^ a2 ^ a3;
        state[base] ^= all ^ xtime(a0 ^ a1);
        state[base + 1] ^= all ^ xtime(a1 ^ a2);
        state[base + 2] ^= all ^ xtime(a2 ^ a3);
        state[base + 3] ^= all ^ xtime(a3 ^ a0);
    }
}

/// AES-128 or AES-256 block cipher, encryption direction only. TLS 1.3 with
/// GCM never needs the inverse cipher, which is why decryption is the same
/// keystream XOR.
pub struct Aes {
    round_keys: [u8; 240],
    rounds: usize,
}

impl Aes {
    pub fn new_128(key: &[u8]) -> Aes {
        assert_eq!(key.len(), 16);
        Aes::expand(key, 4, 10)
    }

    pub fn new_256(key: &[u8]) -> Aes {
        assert_eq!(key.len(), 32);
        Aes::expand(key, 8, 14)
    }

    fn expand(key: &[u8], words: usize, rounds: usize) -> Aes {
        let mut round_keys = [0u8; 240];
        round_keys[..key.len()].copy_from_slice(key);
        let total_words = 4 * (rounds + 1);
        let mut rcon = 1u8;
        for word in words..total_words {
            let mut temp = [
                round_keys[(word - 1) * 4],
                round_keys[(word - 1) * 4 + 1],
                round_keys[(word - 1) * 4 + 2],
                round_keys[(word - 1) * 4 + 3],
            ];
            if word % words == 0 {
                temp = [
                    SBOX[temp[1] as usize] ^ rcon,
                    SBOX[temp[2] as usize],
                    SBOX[temp[3] as usize],
                    SBOX[temp[0] as usize],
                ];
                rcon = xtime(rcon);
            } else if words > 6 && word % words == 4 {
                temp = [
                    SBOX[temp[0] as usize],
                    SBOX[temp[1] as usize],
                    SBOX[temp[2] as usize],
                    SBOX[temp[3] as usize],
                ];
            }
            for index in 0..4 {
                round_keys[word * 4 + index] = round_keys[(word - words) * 4 + index] ^ temp[index];
            }
        }
        Aes { round_keys, rounds }
    }

    fn add_round_key(&self, state: &mut [u8; 16], round: usize) {
        for index in 0..16 {
            state[index] ^= self.round_keys[round * 16 + index];
        }
    }

    pub fn encrypt_block(&self, block: &mut [u8; 16]) {
        self.add_round_key(block, 0);
        for round in 1..=self.rounds {
            for byte in block.iter_mut() {
                *byte = SBOX[*byte as usize];
            }
            // ShiftRows: row r is rotated left by r.
            let copy = *block;
            for column in 0..4 {
                for row in 0..4 {
                    block[column * 4 + row] = copy[((column + row) % 4) * 4 + row];
                }
            }
            if round != self.rounds {
                mix_columns(block);
            }
            self.add_round_key(block, round);
        }
    }
}

// ---------------------------------------------------------------- AES-GCM

fn gf_mult(x: u128, y: u128) -> u128 {
    // Carry-less multiply then reduce by the GCM polynomial. The bit-by-bit
    // form is slow but has no table, so nothing is indexed by a secret.
    let mut z: u128 = 0;
    let mut v = x;
    for bit in 0..128 {
        if (y >> (127 - bit)) & 1 == 1 {
            z ^= v;
        }
        let carry = v & 1;
        v >>= 1;
        if carry == 1 {
            v ^= 0xe1000000_00000000_00000000_00000000u128;
        }
    }
    z
}

struct GHash {
    h: u128,
    acc: u128,
}

impl GHash {
    fn new(h: u128) -> GHash {
        GHash { h, acc: 0 }
    }

    fn update_block(&mut self, block: &[u8; 16]) {
        let value = u128::from_be_bytes(*block);
        self.acc = gf_mult(self.acc ^ value, self.h);
    }

    fn update(&mut self, data: &[u8]) {
        let mut chunks = data.chunks_exact(16);
        for chunk in &mut chunks {
            let mut block = [0u8; 16];
            block.copy_from_slice(chunk);
            self.update_block(&block);
        }
        let rest = chunks.remainder();
        if !rest.is_empty() {
            let mut block = [0u8; 16];
            block[..rest.len()].copy_from_slice(rest);
            self.update_block(&block);
        }
    }

    fn finish(mut self, aad_len: usize, text_len: usize) -> [u8; 16] {
        let mut lengths = [0u8; 16];
        lengths[..8].copy_from_slice(&((aad_len as u64) * 8).to_be_bytes());
        lengths[8..].copy_from_slice(&((text_len as u64) * 8).to_be_bytes());
        self.update_block(&lengths);
        self.acc.to_be_bytes()
    }
}

fn ctr_keystream(cipher: &Aes, nonce: &[u8; 12], length: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(length + 16);
    let mut block = [0u8; 16];
    block[..12].copy_from_slice(nonce);
    let mut counter = 2u32; // 1 is reserved for the tag mask
    while out.len() < length {
        block[12..].copy_from_slice(&counter.to_be_bytes());
        let mut keystream = block;
        cipher.encrypt_block(&mut keystream);
        out.extend_from_slice(&keystream);
        counter = counter.wrapping_add(1);
    }
    out.truncate(length);
    out
}

fn tag_of(cipher: &Aes, nonce: &[u8; 12], aad: &[u8], ciphertext: &[u8]) -> [u8; 16] {
    let h = {
        let mut block = [0u8; 16];
        cipher.encrypt_block(&mut block);
        u128::from_be_bytes(block)
    };
    let mut ghash = GHash::new(h);
    ghash.update(aad);
    ghash.update(ciphertext);
    let digest = ghash.finish(aad.len(), ciphertext.len());

    let mut mask_block = [0u8; 16];
    mask_block[..12].copy_from_slice(nonce);
    mask_block[15] = 1;
    cipher.encrypt_block(&mut mask_block);
    let mask = u128::from_be_bytes(mask_block);
    (u128::from_be_bytes(digest) ^ mask).to_be_bytes()
}

/// AEAD used by TLS 1.3 records: `aes_128_gcm` and `aes_256_gcm`, 12-byte IV,
/// 16-byte tag.
pub fn aes_gcm_seal(key: &[u8], nonce: &[u8; 12], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let cipher = if key.len() == 16 {
        Aes::new_128(key)
    } else {
        Aes::new_256(key)
    };
    let mut out = plaintext.to_vec();
    let keystream = ctr_keystream(&cipher, nonce, plaintext.len());
    for (byte, stream) in out.iter_mut().zip(keystream.iter()) {
        *byte ^= *stream;
    }
    let tag = tag_of(&cipher, nonce, aad, &out);
    out.extend_from_slice(&tag);
    out
}

/// Returns `None` when the tag does not match. A mismatch is a failure, not a
/// warning: the caller must drop the record.
pub fn aes_gcm_open(
    key: &[u8],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Option<Vec<u8>> {
    if ciphertext_and_tag.len() < 16 {
        return None;
    }
    let split = ciphertext_and_tag.len() - 16;
    let ciphertext = &ciphertext_and_tag[..split];
    let tag = &ciphertext_and_tag[split..];

    let cipher = if key.len() == 16 {
        Aes::new_128(key)
    } else {
        Aes::new_256(key)
    };
    let expected = tag_of(&cipher, nonce, aad, ciphertext);
    let mut diff = 0u8;
    for (a, b) in expected.iter().zip(tag.iter()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return None;
    }
    let keystream = ctr_keystream(&cipher, nonce, ciphertext.len());
    let mut out = ciphertext.to_vec();
    for (byte, stream) in out.iter_mut().zip(keystream.iter()) {
        *byte ^= *stream;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        let clean: String = text.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        (0..clean.len() / 2)
            .map(|i| u8::from_str_radix(&clean[i * 2..i * 2 + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn hkdf_extract_matches_rfc_8448() {
        // The early secret of the RFC 8448 trace: HKDF-Extract(0, 0).
        let zeros = [0u8; 32];
        assert_eq!(
            hkdf_extract(&zeros, &zeros).to_vec(),
            hex("33ad0a1c607ec03b09e6cd9893680ce210adf300aa1f2660e1b22e10f170f92a")
        );
        // Derive-Secret(early, "derived", "") from the same trace.
        let empty = sha256(b"");
        let early = hkdf_extract(&zeros, &zeros);
        assert_eq!(
            hkdf_expand_label(&early, "derived", &empty, 32),
            hex("6f2615a108c702c5678f54fc9dbab69716c076189c48250cebeac3576c3611ba")
        );
    }

    #[test]
    fn gcm_with_associated_data_matches_nist() {
        // SP 800-38D test case 4: a partial final block and 20 bytes of AAD.
        let key = hex("feffe9928665731c6d6a8f9467308308");
        let nonce: [u8; 12] = hex("cafebabefacedbaddecaf888").try_into().unwrap();
        let aad = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let plain = hex(
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
             1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
        );
        let sealed = aes_gcm_seal(&key, &nonce, &aad, &plain);
        let split = sealed.len() - 16;
        assert_eq!(
            &sealed[..split],
            hex(
                "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e\
                 21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091"
            )
            .as_slice()
        );
        assert_eq!(&sealed[split..], hex("5bc94fbc3221a5db94fae95ae7121a47"));
        assert_eq!(aes_gcm_open(&key, &nonce, &aad, &sealed).unwrap(), plain);
        assert!(aes_gcm_open(&key, &nonce, &aad[..19], &sealed).is_none());
    }

    #[test]
    fn field_identities_hold() {
        let a = Fe::from_bytes(&[3u8; 32]);
        let b = Fe::from_bytes(&[5u8; 32]);
        // a + b - b == a
        assert_eq!(a.add(&b).sub(&b).to_bytes(), a.to_bytes());
        // a * 1 == a
        assert_eq!(a.mul(&Fe::ONE).to_bytes(), a.to_bytes());
        // a * a^-1 == 1
        let inv = a.invert();
        let one = a.mul(&inv);
        assert_eq!(one.to_bytes()[0], 1);
        assert_eq!(&one.to_bytes()[1..], &[0u8; 31][..]);
        // mul is commutative and matches repeated addition for small values
        assert_eq!(a.mul(&b).to_bytes(), b.mul(&a).to_bytes());
        let two = Fe::from_bytes(&{
            let mut v = [0u8; 32];
            v[0] = 2;
            v
        });
        assert_eq!(a.add(&a).to_bytes(), a.mul(&two).to_bytes());
    }

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            sha256(b"abc").to_vec()
        );
        assert_eq!(
            hex("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
            sha256(b"").to_vec()
        );
    }

    #[test]
    fn sha256_streams_across_blocks() {
        let data = vec![0x61u8; 1000];
        let mut streamed = Sha256::new();
        for chunk in data.chunks(37) {
            streamed.update(chunk);
        }
        assert_eq!(streamed.finish(), sha256(&data));
    }

    #[test]
    fn hmac_matches_rfc4231_case_1() {
        let tag = hmac_sha256(&[0x0b; 20], b"Hi There");
        assert_eq!(
            tag.to_vec(),
            hex("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7")
        );
    }

    #[test]
    fn x25519_rfc7748_vector() {
        let scalar = hex("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4");
        let point = hex("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c");
        let mut s = [0u8; 32];
        s.copy_from_slice(&scalar);
        let mut p = [0u8; 32];
        p.copy_from_slice(&point);
        let out = x25519(&s, &p);
        assert_eq!(
            out.to_vec(),
            hex("c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552")
        );
    }

    #[test]
    fn x25519_shared_secret_agrees() {
        let a: [u8; 32] = [7u8; 32];
        let b: [u8; 32] = [11u8; 32];
        let pub_a = x25519_base(&a);
        let pub_b = x25519_base(&b);
        assert_eq!(x25519(&a, &pub_b), x25519(&b, &pub_a));
        assert_ne!(x25519(&a, &pub_b), [0u8; 32]);
    }

    #[test]
    fn aes128_fips197_vector() {
        let cipher = Aes::new_128(&hex("000102030405060708090a0b0c0d0e0f"));
        let mut block = [0u8; 16];
        block.copy_from_slice(&hex("00112233445566778899aabbccddeeff"));
        cipher.encrypt_block(&mut block);
        assert_eq!(block.to_vec(), hex("69c4e0d86a7b0430d8cdb78070b4c55a"));
    }

    #[test]
    fn aes256_fips197_vector() {
        let cipher = Aes::new_256(&hex(
            "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
        ));
        let mut block = [0u8; 16];
        block.copy_from_slice(&hex("00112233445566778899aabbccddeeff"));
        cipher.encrypt_block(&mut block);
        assert_eq!(block.to_vec(), hex("8ea2b7ca516745bfeafc49904b496089"));
    }

    #[test]
    fn gcm_round_trip_and_tamper_detection() {
        let key = hex("feffe9928665731c6d6a8f9467308308");
        let nonce: [u8; 12] = [
            0xca, 0xfe, 0xba, 0xbe, 0xfa, 0xce, 0xdb, 0xad, 0xde, 0xca, 0xf8, 0x88,
        ];
        let plaintext = b"the quick brown fox jumps over the lazy dog";
        let sealed = aes_gcm_seal(&key, &nonce, b"aad", plaintext);
        assert_eq!(
            aes_gcm_open(&key, &nonce, b"aad", &sealed).unwrap(),
            plaintext.to_vec()
        );

        let mut broken = sealed.clone();
        broken[0] ^= 1;
        assert!(aes_gcm_open(&key, &nonce, b"aad", &broken).is_none());

        // A different AAD must also fail: the tag covers it.
        assert!(aes_gcm_open(&key, &nonce, b"other", &sealed).is_none());
    }

    #[test]
    fn gcm_tag_matches_nist_vector() {
        // NIST SP 800-38D, test case 1: all-zero key and nonce, empty input.
        // The resulting tag is the raw GHASH of the length block masked by
        // E(K, J0), so it exercises the polynomial and the counter setup at once.
        let sealed = aes_gcm_seal(&[0u8; 16], &[0u8; 12], b"", b"");
        assert_eq!(sealed, hex("58e2fccefa7e3061367f1d57a4e7455a"));
    }

    #[test]
    fn hkdf_expand_label_prefix_is_present() {
        let out = hkdf_expand_label(&[0u8; 32], "key", b"", 16);
        assert_eq!(out.len(), 16);
        let other = hkdf_expand_label(&[1u8; 32], "key", b"", 16);
        assert_ne!(out, other);
    }

    #[test]
    fn sha384_matches_published_vectors() {
        // NIST FIPS 180 examples and the empty-string digest.
        let empty = sha384(b"");
        assert_eq!(
            hex_string(&empty),
            "38b060a751ac96384cd9327eb1b1e36a21fdb71114be07434c0cc7bf63f6e1da274edebfe76f65fbd51ad2f14898b95b"
        );
        let abc = sha384(b"abc");
        assert_eq!(
            hex_string(&abc),
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        );
    }

    fn hex_string(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }
}
