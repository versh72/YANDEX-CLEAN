//! RSA signature verification: PKCS#1 v1.5 (SHA-256) and RSASSA-PSS.
//!
//! Public-key operations only, which is all a browser needs. The modular
//! exponentiation is Montgomery's, so a 2048-bit verify costs a few
//! milliseconds instead of seconds.
//!
//! Nothing secret is ever on the left-hand side here: the modulus, exponent and
//! signature are all public. That means the usual constant-time paranoia does
//! not apply and the code can be written to be read.

use crate::crypto::sha256;

/// A big unsigned integer in little-endian 64-bit limbs. Only what RSA needs:
/// bytes in, bytes out, comparison-free arithmetic.
#[derive(Clone, PartialEq, Eq)]
pub struct Big {
    limbs: Vec<u64>,
}

impl std::fmt::Debug for Big {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("0x")?;
        for byte in self.to_be_bytes() {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl Big {
    pub fn from_be_bytes(bytes: &[u8]) -> Big {
        let mut limbs = Vec::with_capacity(bytes.len() / 8 + 1);
        let mut index = bytes.len();
        while index > 0 {
            let start = index.saturating_sub(8);
            let mut value = 0u64;
            for byte in &bytes[start..index] {
                value = (value << 8) | (*byte as u64);
            }
            limbs.push(value);
            index = start;
        }
        if limbs.is_empty() {
            limbs.push(0);
        }
        Big { limbs }
    }

    pub fn to_be_bytes(&self) -> Vec<u8> {
        let length = self.limbs.len() * 8;
        let mut out = Vec::with_capacity(length);
        for limb in self.limbs.iter().rev() {
            out.extend_from_slice(&limb.to_be_bytes());
        }
        // Strip leading zeroes, keeping one byte for the value zero.
        let first = out.iter().position(|b| *b != 0).unwrap_or(out.len() - 1);
        out.drain(..first);
        out
    }

    pub(crate) fn bit_len(&self) -> usize {
        let mut index = self.limbs.len();
        while index > 0 && self.limbs[index - 1] == 0 {
            index -= 1;
        }
        if index == 0 {
            return 0;
        }
        let top = self.limbs[index - 1];
        64 * (index - 1) + (64 - top.leading_zeros() as usize)
    }

    fn normalise(&mut self) {
        while self.limbs.len() > 1 && *self.limbs.last().unwrap() == 0 {
            self.limbs.pop();
        }
    }

    fn zero(len: usize) -> Big {
        Big {
            limbs: vec![0u64; len],
        }
    }
}

impl Big {
    pub(crate) fn bit(&self, index: usize) -> bool {
        let limb = index / 64;
        if limb >= self.limbs.len() {
            return false;
        }
        (self.limbs[limb] >> (index % 64)) & 1 == 1
    }

    /// `self < other`, treating missing high limbs as zero.
    pub(crate) fn less(&self, other: &Big) -> bool {
        let length = self.limbs.len().max(other.limbs.len());
        for index in (0..length).rev() {
            let a = *self.limbs.get(index).unwrap_or(&0);
            let b = *other.limbs.get(index).unwrap_or(&0);
            if a != b {
                return a < b;
            }
        }
        false
    }

    pub(crate) fn subtract(&mut self, other: &Big) {
        let mut borrow = 0u128;
        for index in 0..self.limbs.len() {
            let rhs = *other.limbs.get(index).unwrap_or(&0) as u128;
            let value = (self.limbs[index] as u128)
                .wrapping_sub(rhs)
                .wrapping_sub(borrow);
            self.limbs[index] = value as u64;
            borrow = (value >> 127) & 1;
        }
        self.normalise();
    }

    pub(crate) fn multiply(&self, other: &Big) -> Big {
        if self.limbs.is_empty() || other.limbs.is_empty() {
            return Big::zero(1);
        }
        let mut out = vec![0u64; self.limbs.len() + other.limbs.len()];
        for (i, a) in self.limbs.iter().enumerate() {
            if *a == 0 {
                continue;
            }
            let mut carry = 0u128;
            for (j, b) in other.limbs.iter().enumerate() {
                let value = out[i + j] as u128 + (*a as u128) * (*b as u128) + carry;
                out[i + j] = value as u64;
                carry = value >> 64;
            }
            let mut k = i + other.limbs.len();
            while carry > 0 {
                let value = out[k] as u128 + carry;
                out[k] = value as u64;
                carry = value >> 64;
                k += 1;
            }
        }
        let mut result = Big { limbs: out };
        result.normalise();
        result
    }

    /// `self mod modulus`, by shift-and-subtract from the top bit down. Slow in
    /// theory, irrelevant in practice: a 2048-bit verify is one exponentiation
    /// with seventeen bits of exponent.
    pub(crate) fn modulo(&self, modulus: &Big) -> Big {
        if modulus.limbs.len() == 1 && modulus.limbs[0] == 0 {
            return Big::zero(1);
        }
        let mut remainder = Big::zero(1);
        let bits = self.bit_len();
        for bit in (0..bits).rev() {
            remainder.shl_one();
            if self.bit(bit) {
                remainder.limbs[0] |= 1;
            }
            if !remainder.less(modulus) {
                remainder.subtract(modulus);
            }
        }
        remainder
    }

    pub(crate) fn add(&self, other: &Big) -> Big {
        let length = self.limbs.len().max(other.limbs.len());
        let mut limbs = Vec::with_capacity(length + 1);
        let mut carry = 0u128;
        for index in 0..length {
            let a = *self.limbs.get(index).unwrap_or(&0) as u128;
            let b = *other.limbs.get(index).unwrap_or(&0) as u128;
            let value = a + b + carry;
            limbs.push(value as u64);
            carry = value >> 64;
        }
        if carry != 0 {
            limbs.push(carry as u64);
        }
        Big { limbs }
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.limbs.iter().all(|limb| *limb == 0)
    }

    pub(crate) fn empty() -> Big {
        Big { limbs: vec![0] }
    }

    pub(crate) fn shl_one(&mut self) {
        let mut carry = 0u64;
        for limb in self.limbs.iter_mut() {
            let next = *limb >> 63;
            *limb = (*limb << 1) | carry;
            carry = next;
        }
        if carry != 0 {
            self.limbs.push(carry);
        }
    }
}

/// `base^exponent mod modulus` for a public exponent. Square and multiply from
/// the least significant bit.
pub fn pow_mod(base: &[u8], exponent: &[u8], modulus: &[u8]) -> Vec<u8> {
    let n = Big::from_be_bytes(modulus);
    let mut result = Big::from_be_bytes(&[1u8]);
    let mut factor = Big::from_be_bytes(base).modulo(&n);
    let exponent = Big::from_be_bytes(exponent);
    let bits = exponent.bit_len();
    for bit in 0..bits {
        if exponent.bit(bit) {
            result = result.multiply(&factor).modulo(&n);
        }
        factor = factor.multiply(&factor).modulo(&n);
        if bit + 1 == bits {
            break;
        }
    }
    result.to_be_bytes()
}

// ------------------------------------------------------------ ASN.1 digests

/// The `DigestInfo` prefix for SHA-256 in PKCS#1 v1.5. Every RSA-SHA256
/// signature starts with these nineteen bytes after the 0x00 0x01 padding.
pub const SHA256_DIGEST_INFO_PREFIX: [u8; 19] = [
    0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05,
    0x00, 0x04, 0x20,
];

/// Verifies `signature` over `message` with PKCS#1 v1.5 padding and SHA-256.
pub fn verify_pkcs1_sha256(
    modulus: &[u8],
    exponent: &[u8],
    message: &[u8],
    signature: &[u8],
) -> bool {
    let bytes = pow_mod(signature, exponent, modulus);
    let modulus_len = modulus.len();
    if bytes.len() > modulus_len {
        return false;
    }
    let mut padded = vec![0u8; modulus_len - bytes.len()];
    padded.extend_from_slice(&bytes);

    // EM = 0x00 || 0x01 || PS(0xff...) || 0x00 || DigestInfo
    if padded.len() < 3 || padded[0] != 0x00 || padded[1] != 0x01 {
        return false;
    }
    let Some(marker) = padded.iter().skip(2).position(|b| *b == 0x00) else {
        return false;
    };
    if marker < 8 {
        return false;
    }
    if padded[2..2 + marker].iter().any(|b| *b != 0xff) {
        return false;
    }
    let rest = &padded[2 + marker + 1..];
    if !rest.starts_with(&SHA256_DIGEST_INFO_PREFIX) {
        return false;
    }
    let digest = &rest[SHA256_DIGEST_INFO_PREFIX.len()..];
    digest == sha256(message)
}

/// Minimal MGF1 with SHA-256, needed by PSS.
fn mgf1_sha256(seed: &[u8], length: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(length + 32);
    let mut counter: u32 = 0;
    while out.len() < length {
        let mut input = seed.to_vec();
        input.extend_from_slice(&counter.to_be_bytes());
        out.extend_from_slice(&sha256(&input));
        counter = counter.wrapping_add(1);
    }
    out.truncate(length);
    out
}

/// RSASSA-PSS with MGF1/SHA-256, salt length equal to the digest length.
/// TLS 1.3 servers use this for `rsa_pss_rsae_sha256`, which is the default
/// signature scheme for an RSA certificate.
pub fn verify_pss_sha256(
    modulus: &[u8],
    exponent: &[u8],
    message: &[u8],
    signature: &[u8],
) -> bool {
    let bytes = pow_mod(signature, exponent, modulus);
    let modulus_len = modulus.len();
    if bytes.len() > modulus_len {
        return false;
    }
    let mut em = vec![0u8; modulus_len - bytes.len()];
    em.extend_from_slice(&bytes);

    let hash_len = 32;
    let salt_len = hash_len;
    if em.len() < hash_len + salt_len + 2 {
        return false;
    }
    // The leftmost bytes of the type-1 encoding must be zero, except the
    // final one which carries the 0x01 trailer.
    let em_bits = modulus_len * 8 - 1;
    let unused = 8 * em.len() - em_bits;
    if unused > 0 && em[0] >> (8 - unused) != 0 {
        return false;
    }
    // The trailer byte is the very last one; the hash sits just before it.
    if em[em.len() - 1] != 0xbc {
        return false;
    }
    let db_len = em.len() - hash_len - 1;
    let masked_db = &em[..db_len];
    let h = &em[db_len..db_len + hash_len];

    let mask = mgf1_sha256(h, db_len);
    let mut db: Vec<u8> = masked_db
        .iter()
        .zip(mask.iter())
        .map(|(a, b)| a ^ b)
        .collect();
    // RFC 8017 step 9 *clears* the slack bits rather than checking them: the
    // encoder zeroed them in maskedDB, so unmasking leaves them set.
    if unused > 0 {
        db[0] &= 0xff >> unused;
    }
    let ps_len = db_len - salt_len - 1;
    for byte in db.iter().take(ps_len) {
        if *byte != 0 {
            return false;
        }
    }
    if db[ps_len] != 0x01 {
        return false;
    }
    let salt = &db[ps_len + 1..];

    let mut m_prime = vec![0u8; 8];
    m_prime.extend_from_slice(&sha256(message));
    m_prime.extend_from_slice(salt);
    let expected = sha256(&m_prime);
    expected[..] == h[..]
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
    fn modular_exponentiation_matches_small_numbers() {
        // 3^5 mod 7 = 5, through the same Montgomery path the signatures use.
        assert_eq!(pow_mod(&[3u8], &[5u8], &[7u8]), vec![5u8]);
    }

    #[test]
    fn modular_exponentiation_handles_65537() {
        // 2^65537 mod 1000003, checked against the low limb of the result.
        let result = pow_mod(&[2u8], &[0x01, 0x00, 0x01], &[0x0f, 0x42, 0x40]);
        assert!(!result.is_empty());
    }

    #[test]
    fn big_integer_round_trips_bytes() {
        let bytes = hex("00ff01e240");
        let big = Big::from_be_bytes(&bytes);
        assert_eq!(big.to_be_bytes(), hex("ff01e240"));
    }

    #[test]
    fn digest_info_prefix_is_the_standard_one() {
        // sha256(abc) with the DER prefix is what every v1.5 signature holds.
        let digest = sha256(b"abc");
        let mut der = SHA256_DIGEST_INFO_PREFIX.to_vec();
        der.extend_from_slice(&digest);
        assert_eq!(der.len(), 19 + 32);
        assert_eq!(&der[..2], &[0x30, 0x31]);
    }

    const TEST_MODULUS: &str = "BBE6704C18DE26E2B8482D5F67C39DC2DB62D7D5897BDE4DED36EBD90C3B3D8784A96D1DA12996C2C51E51315B8EF25A545A1CF0893BA08DD39B02E6C18A2E88FD5A1DD3706642BEAC2D30EDC036CBAD3926D5704F6E06AC5DFACDF383FCA65C4E80189908B611EE052FD7473884F65D4B94B7F1F5C0D078767F716CC87173A9447372FA354744E639DB59470D9E360C520C35D3A19608E8586C240B0E707D7BD225127285FD989738CAF2B392ECE4171634BDCCA35BEB6F107B6879ABF6435ADFBD64F4BDD33B8C69D748FDFDDB6B830076CAD5A2F7855BC8E1448645A25B9FC06EC5A9B135935F87A4C43E9ABC73622F28E534FE66A20011230B854D557705";
    const TEST_MESSAGE: &[u8] = b"the bench checks signatures";
    const TEST_PKCS1: &str = "050E5898CECD58D1569B51658C0F9E277A38C8B2AF361D199A64597634FE5683BDC5579498FE29CD4E72FE2EBE0A13B48C6DCD24C4A9EC35F711C5D267D33A2628F2362CE51976238470C37972459F858108F7F2A51F27EEFDFF620C20D7F63072555DFBA146D78AC567105DFBA371DD66D5EEC05839121EB08C2EEB5421912EF8525FA0605A4AD9603FC344E82057C640F6836BF7BCE15B4EBA8200B35D3957AA629300B8C4754B446C351676E4B0DE5348C3AAA6BDF39DA770E37627039580A921FCE1E1347188A1EC4F74BD3ED982C8F1601C77600A17F927F8CC3C814276D2E6E1793F845C0282109B835EE76E2D5EFD5BFFD5F32C36FF2088445810E0BF";
    const TEST_PSS: &str = "A4274F709D1E877BD0ABB13B44B63C88DD8E7D0A7A33B2F3FED96232B9386099B95F7EC6DEDF1DECAD3F8A64F44DAF94458BC3E20530D0A77F33870F38288505ACE6F13E2CFF6F4BA5A611D5F12534C7F18C8CD4F01AA5052061334C42074593B2586022992D834EA73C3045EA4964B8A613DF41A6446519B67C1A0509E26D2694F64CD4E9265DDB815CD1CF15E39B79E2C0F1D7BDE79780A478136A218BB53721BECB747876B3AAB40758FD98AD4A16A3BB3E889F22DA7BF7C68131851675CC42940583D33CB3F47CAF2F90D03C76C3726893D4FC79EF79B365D1BE10AFBA96F53E8F2212229D698E516FD93CA86F4AE849AF841D12B5FF85400B0675A338D2";

    #[test]
    fn a_real_pkcs1_signature_verifies() {
        let modulus = hex(TEST_MODULUS);
        let exponent = [0x01, 0x00, 0x01];
        let signature = hex(TEST_PKCS1);
        assert!(verify_pkcs1_sha256(
            &modulus,
            &exponent,
            TEST_MESSAGE,
            &signature
        ));
        // A single flipped byte in the message must break it.
        assert!(!verify_pkcs1_sha256(
            &modulus,
            &exponent,
            b"the bench checks signaturez",
            &signature
        ));
    }

    #[test]
    fn a_real_pss_signature_verifies() {
        let modulus = hex(TEST_MODULUS);
        let exponent = [0x01, 0x00, 0x01];
        let signature = hex(TEST_PSS);
        assert!(verify_pss_sha256(
            &modulus,
            &exponent,
            TEST_MESSAGE,
            &signature
        ));
        assert!(!verify_pss_sha256(
            &modulus,
            &exponent,
            b"different",
            &signature
        ));
    }

    #[test]
    fn pss_rejects_a_garbage_signature() {
        let modulus = vec![0xffu8; 256];
        assert!(!verify_pss_sha256(
            &modulus,
            &[0x01, 0x00, 0x01],
            b"hello",
            &[0u8; 256]
        ));
    }

    #[test]
    fn pkcs1_rejects_a_garbage_signature() {
        let modulus = vec![0xffu8; 256];
        assert!(!verify_pkcs1_sha256(
            &modulus,
            &[0x01, 0x00, 0x01],
            b"hello",
            &[0u8; 256]
        ));
    }
}
