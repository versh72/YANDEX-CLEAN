//! ECDSA over the two NIST curves a TLS chain actually uses: P-256 and P-384.
//!
//! Every input here is public, so the arithmetic is written for clarity rather
//! than constant time. Jacobian coordinates keep the field inversions out of
//! the scalar multiplication; the only inversions are the two the algorithm
//! genuinely needs.
//!
//! Only uncompressed points (`0x04 || X || Y`) are accepted, which is what
//! every certificate authority emits.

use crate::crypto::{sha256, sha384};
use crate::rsa::{pow_mod, Big};

/// Which curve a point or key belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Curve {
    P256,
    P384,
}

impl Curve {
    /// Coordinate width in bytes, and therefore the length the digest is cut
    /// to before it becomes the signature's `e`.
    pub fn width(self) -> usize {
        match self {
            Curve::P256 => 32,
            Curve::P384 => 48,
        }
    }

    fn parameters(self) -> &'static Parameters {
        match self {
            Curve::P256 => {
                static P256: std::sync::OnceLock<Parameters> = std::sync::OnceLock::new();
                P256.get_or_init(|| {
                    Parameters::from_hex(
                        "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
                        "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
                        "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
                        "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
                        "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
                    )
                })
            }
            Curve::P384 => {
                static P384: std::sync::OnceLock<Parameters> = std::sync::OnceLock::new();
                P384.get_or_init(|| {
                    Parameters::from_hex("fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
                        "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
                        "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
                        "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
                        "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
                    )
                })
            }
        }
    }
}

struct Parameters {
    p: Big,
    n: Big,
    b: Big,
    gx: Big,
    gy: Big,
}

impl Parameters {
    fn from_hex(p: &str, n: &str, b: &str, gx: &str, gy: &str) -> Parameters {
        Parameters {
            p: big(p),
            n: big(n),
            b: big(b),
            gx: big(gx),
            gy: big(gy),
        }
    }

    fn base_point(&self) -> Point {
        Point {
            x: self.gx.clone(),
            y: self.gy.clone(),
            z: Big::from_be_bytes(&[1u8]),
        }
    }
}

fn big(text: &str) -> Big {
    Big::from_be_bytes(&hex(text))
}

fn hex(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut index = 0;
    while index + 1 < bytes.len() {
        let high = (bytes[index] as char).to_digit(16).unwrap_or(0) as u8;
        let low = (bytes[index + 1] as char).to_digit(16).unwrap_or(0) as u8;
        out.push((high << 4) | low);
        index += 2;
    }
    out
}

// ------------------------------------------------------------ field helpers

/// `a + b mod m`, for `a` and `b` already reduced.
fn add_mod(a: &Big, b: &Big, m: &Big) -> Big {
    let sum = a.add(b);
    if sum.less(m) {
        sum
    } else {
        let mut reduced = sum;
        reduced.subtract(m);
        reduced
    }
}

/// `a - b mod m`, for `a` and `b` already reduced. When `a < b` the answer is
/// `m - (b - a)`; adding the modulus first and then subtracting wraps into a
/// garbage high limb.
fn sub_mod(a: &Big, b: &Big, m: &Big) -> Big {
    if !a.less(b) {
        let mut value = a.clone();
        value.subtract(b);
        return value;
    }
    let mut excess = b.clone();
    excess.subtract(a);
    let mut value = m.clone();
    value.subtract(&excess);
    value
}

fn mul_mod(a: &Big, b: &Big, m: &Big) -> Big {
    a.multiply(b).modulo(m)
}

/// `a^-1 mod m` by Fermat's little theorem: both moduli are prime, so
/// `a^(m-2)` is the inverse.
fn invert(a: &Big, m: &Big) -> Big {
    let mut exponent = m.clone();
    exponent.subtract(&Big::from_be_bytes(&[2u8]));
    Big::from_be_bytes(&pow_mod(
        &a.to_be_bytes(),
        &exponent.to_be_bytes(),
        &m.to_be_bytes(),
    ))
}

// ------------------------------------------------------------------- points

#[derive(Clone)]
struct Point {
    x: Big,
    y: Big,
    z: Big,
}

impl Point {
    fn infinity() -> Point {
        Point {
            x: Big::empty(),
            y: Big::from_be_bytes(&[1u8]),
            z: Big::empty(),
        }
    }

    fn is_infinity(&self) -> bool {
        self.z.is_zero()
    }
}

fn double(point: &Point, p: &Big) -> Point {
    if point.is_infinity() || point.y.is_zero() {
        return Point::infinity();
    }
    // dbl-2001-b for a = -3, which both curves satisfy.
    let delta = mul_mod(&point.z, &point.z, p);
    let gamma = mul_mod(&point.y, &point.y, p);
    let beta = mul_mod(&point.x, &gamma, p);
    let x_minus = sub_mod(&point.x, &delta, p);
    let x_plus = add_mod(&point.x, &delta, p);
    let alpha = add_mod(
        &add_mod(
            &mul_mod(&x_minus, &x_plus, p),
            &mul_mod(&x_minus, &x_plus, p),
            p,
        ),
        &mul_mod(&x_minus, &x_plus, p),
        p,
    );
    let two_beta = add_mod(&beta, &beta, p);
    let four_beta = add_mod(&two_beta, &two_beta, p);
    let eight_beta = add_mod(&four_beta, &four_beta, p);
    let x3 = sub_mod(&mul_mod(&alpha, &alpha, p), &eight_beta, p);
    let gamma2 = mul_mod(&gamma, &gamma, p);
    let two_gamma2 = add_mod(&gamma2, &gamma2, p);
    let four_gamma2 = add_mod(&two_gamma2, &two_gamma2, p);
    let eight_gamma2 = add_mod(&four_gamma2, &four_gamma2, p);
    let y3 = sub_mod(
        &mul_mod(&alpha, &sub_mod(&four_beta, &x3, p), p),
        &eight_gamma2,
        p,
    );
    let y_plus_z = add_mod(&point.y, &point.z, p);
    let z3 = sub_mod(
        &sub_mod(&mul_mod(&y_plus_z, &y_plus_z, p), &gamma, p),
        &delta,
        p,
    );
    Point {
        x: x3,
        y: y3,
        z: z3,
    }
}

fn add_points(left: &Point, right: &Point, p: &Big) -> Point {
    if left.is_infinity() {
        return right.clone();
    }
    if right.is_infinity() {
        return left.clone();
    }
    let z1z1 = mul_mod(&left.z, &left.z, p);
    let z2z2 = mul_mod(&right.z, &right.z, p);
    let u1 = mul_mod(&left.x, &z2z2, p);
    let u2 = mul_mod(&right.x, &z1z1, p);
    let s1 = mul_mod(&left.y, &mul_mod(&right.z, &z2z2, p), p);
    let s2 = mul_mod(&right.y, &mul_mod(&left.z, &z1z1, p), p);
    if u1 == u2 {
        if s1 == s2 {
            return double(left, p);
        }
        return Point::infinity();
    }
    let h = sub_mod(&u2, &u1, p);
    let r = sub_mod(&s2, &s1, p);
    let h2 = mul_mod(&h, &h, p);
    let h3 = mul_mod(&h2, &h, p);
    let u1h2 = mul_mod(&u1, &h2, p);
    let x3 = sub_mod(
        &sub_mod(&mul_mod(&r, &r, p), &h3, p),
        &add_mod(&u1h2, &u1h2, p),
        p,
    );
    let y3 = sub_mod(
        &mul_mod(&r, &sub_mod(&u1h2, &x3, p), p),
        &mul_mod(&s1, &h3, p),
        p,
    );
    let z3 = mul_mod(&mul_mod(&left.z, &right.z, p), &h, p);
    Point {
        x: x3,
        y: y3,
        z: z3,
    }
}

fn multiply_point(point: &Point, scalar: &Big, p: &Big) -> Point {
    let bits = scalar.bit_len();
    let mut acc = Point::infinity();
    for bit in (0..bits).rev() {
        acc = double(&acc, p);
        if scalar.bit(bit) {
            acc = add_points(&acc, point, p);
        }
    }
    acc
}

/// Affine coordinates of a Jacobian point, or `None` at infinity.
fn to_affine(point: &Point, p: &Big) -> Option<(Big, Big)> {
    if point.is_infinity() {
        return None;
    }
    let z_inv = invert(&point.z, p);
    let z_inv2 = mul_mod(&z_inv, &z_inv, p);
    let z_inv3 = mul_mod(&z_inv2, &z_inv, p);
    Some((mul_mod(&point.x, &z_inv2, p), mul_mod(&point.y, &z_inv3, p)))
}

// ------------------------------------------------------------- public face

/// Checks that `point` is `0x04 || X || Y` with the length the curve expects.
pub fn point_length(curve: Curve) -> usize {
    curve.width() * 2 + 1
}

/// Verifies `signature` over `digest`. `digest` is cut to the curve's bit
/// length, which is what RFC 6979 specifies.
pub fn verify_digest(curve: Curve, point: &[u8], digest: &[u8], signature: &[u8]) -> bool {
    let width = curve.width();
    if point.len() != width * 2 + 1 || point[0] != 0x04 {
        return false;
    }
    let parameters = curve.parameters();
    let p = &parameters.p;
    let n = &parameters.n;

    let Some((r_bytes, s_bytes)) = parse_signature(signature) else {
        return false;
    };
    let r = Big::from_be_bytes(&r_bytes);
    let s = Big::from_be_bytes(&s_bytes);
    if r.is_zero() || s.is_zero() || !r.less(n) || !s.less(n) {
        return false;
    }

    let e = {
        let cut = if digest.len() > width {
            &digest[..width]
        } else {
            digest
        };
        let value = Big::from_be_bytes(cut);
        if value.less(n) {
            value
        } else {
            value.modulo(n)
        }
    };

    let public = Point {
        x: Big::from_be_bytes(&point[1..1 + width]),
        y: Big::from_be_bytes(&point[1 + width..]),
        z: Big::from_be_bytes(&[1u8]),
    };
    // A point not on the curve is not a key.
    if !on_curve(&public, parameters) {
        return false;
    }

    let w = invert(&s, n);
    let u1 = mul_mod(&e, &w, n);
    let u2 = mul_mod(&r, &w, n);

    let g = parameters.base_point();
    let left = multiply_point(&g, &u1, p);
    let right = multiply_point(&public, &u2, p);
    let sum = add_points(&left, &right, p);
    let Some((x, _)) = to_affine(&sum, p) else {
        return false;
    };
    let x_mod_n = if x.less(n) { x } else { x.modulo(n) };
    x_mod_n == r
}

pub fn verify_sha256(curve: Curve, point: &[u8], message: &[u8], signature: &[u8]) -> bool {
    verify_digest(curve, point, &sha256(message), signature)
}

pub fn verify_sha384(curve: Curve, point: &[u8], message: &[u8], signature: &[u8]) -> bool {
    verify_digest(curve, point, &sha384(message), signature)
}

fn on_curve(point: &Point, parameters: &Parameters) -> bool {
    if point.is_infinity() {
        return false;
    }
    let p = &parameters.p;
    let y2 = mul_mod(&point.y, &point.y, p);
    let x2 = mul_mod(&point.x, &point.x, p);
    let x3 = mul_mod(&x2, &point.x, p);
    // 3x, not 3x^2: the equation is y^2 = x^3 - 3x + b.
    let two_x = add_mod(&point.x, &point.x, p);
    let three_x = add_mod(&two_x, &point.x, p);
    let rhs = add_mod(&sub_mod(&x3, &three_x, p), &parameters.b, p);
    y2 == rhs
}

/// DER: `SEQUENCE { r INTEGER, s INTEGER }`, both possibly with a leading zero.
fn parse_signature(data: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    if data.len() < 8 || data[0] != 0x30 {
        return None;
    }
    let mut index = 2;
    if data[1] & 0x80 != 0 {
        let count = (data[1] & 0x7f) as usize;
        if count == 0 || count > 2 {
            return None;
        }
        index = 2 + count;
    }
    let read_integer = |index: &mut usize| -> Option<Vec<u8>> {
        if data.get(*index) != Some(&0x02) {
            return None;
        }
        let length = *data.get(*index + 1)? as usize;
        let start = *index + 2;
        let end = start + length;
        if end > data.len() {
            return None;
        }
        let mut value = data[start..end].to_vec();
        while value.len() > 1 && value[0] == 0 {
            value.remove(0);
        }
        *index = end;
        Some(value)
    };
    let r = read_integer(&mut index)?;
    let s = read_integer(&mut index)?;
    Some((r, s))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Published multiples of the generator on both curves, and signatures made
    // by OpenSSL, so the verifier is checked against something that is not this
    // module.
    const P256_G2: &str = "047cf27b188d034f7e8a52380304b51ac3c08969e277f21b35a60b48fc4766997807775510db8ed040293d9ac69f7430dbba7dade63ce982299e04b79d227873d1";
    const P256_G3: &str = "045ecbe4d1a6330a44c8f7ef951d4bf165e6c6b721efada985fb41661bc6e7fd6c8734640c4998ff7e374b06ce1a64a2ecd82ab036384fb83d9a79b127a27d5032";
    const P256_POINT: &str = "04a618e7baaa4190ea129647c7fd71e94e80a51934f6ba3fab9bd5a0d4cd22adca064c725592c60cf5e13ed0001ccffa0b8b7dc3ad05dacf5a9a9ef952ca7807f3";
    const P256_SIG: &str = "304402202ea50f15fb8af0fd60d33af11e9dc32165dd04fd2e389e7b5598723c403a277702207dfca8577f2d32c6e34bb2e777b2e252a1755c7e1e9aa72408dc7687aac4f392";
    const P256_MSG: &[u8] = b"ticket 6767 - the bench signs nothing it has not read";

    const P384_G2: &str = "0408d999057ba3d2d969260045c55b97f089025959a6f434d651d207d19fb96e9e4fe0e86ebe0e64f85b96a9c75295df618e80f1fa5b1b3cedb7bfe8dffd6dba74b275d875bc6cc43e904e505f256ab4255ffd43e94d39e22d61501e700a940e80";
    const P384_G3: &str = "04077a41d4606ffa1464793c7e5fdc7d98cb9d3910202dcd06bea4f240d3566da6b408bbae5026580d02d7e5c70500c831c995f7ca0b0c42837d0bbe9602a9fc998520b41c85115aa5f7684c0edc111eacc24abd6be4b5d298b65f28600a2f1df1";
    const P384_POINT: &str = "0480e47247725265fe95f2d0f6ee2d75857d2efefb2602c7ab117724ae7c230f9b89ca3f49a563242923db44dd211cc7e9bf2540719fa7c449fc955bdcb7cb0bacdcfbc1b197a3d4dd7619d14548b95ab5494b0dd6bc2dacc31fb42ccebda082b8";
    const P384_SIG: &str = "3065023100c2ff1ce28876930a8008aa344c82d08dc870b6884e679b3bd455e765a54e1ad844ee7f8322cce936db520478fbc4730802301209fbefa6ee3a772540d04743c886088b650d877cf1b46e50390583693f107d989322cbaf56e4c9a9e28bedbee46a51";
    const P384_MSG: &[u8] = b"ticket 6767 - p384 link";

    fn affine_hex(curve: Curve, point: &Point) -> String {
        let parameters = curve.parameters();
        let (x, y) = to_affine(point, &parameters.p).unwrap();
        let mut out = String::from("04");
        for value in [x, y] {
            let bytes = value.to_be_bytes();
            out.push_str(&"00".repeat(curve.width().saturating_sub(bytes.len())));
            for byte in bytes {
                out.push_str(&format!("{byte:02x}"));
            }
        }
        out
    }

    #[test]
    fn field_arithmetic_behaves() {
        for curve in [Curve::P256, Curve::P384] {
            let p = curve.parameters().p.clone();
            let three = Big::from_be_bytes(&[3u8]);
            assert_eq!(mul_mod(&three, &three, &p).to_be_bytes(), vec![9u8]);
            // (p - 1) + 1 wraps to zero, and (p-1)^2 = 1.
            let minus_one = sub_mod(&Big::empty(), &Big::from_be_bytes(&[1u8]), &p);
            assert_eq!(
                add_mod(&minus_one, &Big::from_be_bytes(&[1u8]), &p),
                Big::empty()
            );
            assert_eq!(
                mul_mod(&minus_one, &minus_one, &p),
                Big::from_be_bytes(&[1u8])
            );
            let inverse = invert(&three, &p);
            assert_eq!(mul_mod(&three, &inverse, &p), Big::from_be_bytes(&[1u8]));
        }
    }

    #[test]
    fn base_points_are_on_their_curves() {
        for curve in [Curve::P256, Curve::P384] {
            let parameters = curve.parameters();
            assert!(on_curve(&parameters.base_point(), parameters));
            assert!(!on_curve(&Point::infinity(), parameters));
        }
    }

    #[test]
    fn doubling_and_adding_match_published_multiples() {
        let cases = [
            (Curve::P256, P256_G2, P256_G3),
            (Curve::P384, P384_G2, P384_G3),
        ];
        for (curve, two_hex, three_hex) in cases {
            let parameters = curve.parameters();
            let g = parameters.base_point();
            let two = double(&g, &parameters.p);
            assert_eq!(affine_hex(curve, &two), two_hex);
            let three = add_points(&two, &g, &parameters.p);
            assert_eq!(affine_hex(curve, &three), three_hex);
        }
    }

    #[test]
    fn scalar_multiplication_agrees_with_repeated_addition() {
        for curve in [Curve::P256, Curve::P384] {
            let parameters = curve.parameters();
            let g = parameters.base_point();
            let five = multiply_point(&g, &Big::from_be_bytes(&[5u8]), &parameters.p);
            let mut step = g.clone();
            for _ in 0..4 {
                step = add_points(&step, &g, &parameters.p);
            }
            assert_eq!(affine_hex(curve, &five), affine_hex(curve, &step));
        }
    }

    #[test]
    fn verifies_signatures_made_by_openssl() {
        assert!(verify_sha256(
            Curve::P256,
            &hex(P256_POINT),
            P256_MSG,
            &hex(P256_SIG)
        ));
        assert!(verify_sha384(
            Curve::P384,
            &hex(P384_POINT),
            P384_MSG,
            &hex(P384_SIG)
        ));
    }

    #[test]
    fn refuses_a_tampered_message() {
        let mut altered = P256_MSG.to_vec();
        altered[0] ^= 0x01;
        assert!(!verify_sha256(
            Curve::P256,
            &hex(P256_POINT),
            &altered,
            &hex(P256_SIG)
        ));
        let mut altered = P384_MSG.to_vec();
        altered[0] ^= 0x01;
        assert!(!verify_sha384(
            Curve::P384,
            &hex(P384_POINT),
            &altered,
            &hex(P384_SIG)
        ));
    }

    #[test]
    fn refuses_a_tampered_signature_and_a_foreign_key() {
        let mut signature = hex(P256_SIG);
        let last = signature.len() - 1;
        signature[last] ^= 0x01;
        assert!(!verify_sha256(
            Curve::P256,
            &hex(P256_POINT),
            P256_MSG,
            &signature
        ));

        // The right signature against a point that is not on the curve.
        let mut other = hex(P256_POINT);
        other[1] ^= 0x01;
        assert!(!verify_sha256(
            Curve::P256,
            &other,
            P256_MSG,
            &hex(P256_SIG)
        ));
    }

    #[test]
    fn wrong_curve_length_and_compressed_points_are_refused() {
        assert!(!verify_sha256(
            Curve::P256,
            &[0x04u8; 33],
            P256_MSG,
            &hex(P256_SIG)
        ));
        assert!(!verify_sha384(
            Curve::P384,
            &hex(P256_POINT),
            P384_MSG,
            &hex(P384_SIG)
        ));
        // A compressed encoding is not a valid uncompressed point.
        let mut compressed = hex(P256_POINT);
        compressed[0] = 0x02;
        assert!(!verify_sha256(
            Curve::P256,
            &compressed,
            P256_MSG,
            &hex(P256_SIG)
        ));
    }

    #[test]
    fn malformed_signature_is_refused() {
        assert!(parse_signature(&[0x30, 0x00]).is_none());
        assert!(parse_signature(&[0x31, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01]).is_none());
    }

    #[test]
    fn signature_components_are_stripped_of_padding() {
        let der = [0x30, 0x08, 0x02, 0x02, 0x00, 0x81, 0x02, 0x02, 0x00, 0x7f];
        let (r, s) = parse_signature(&der).unwrap();
        assert_eq!(r, vec![0x81]);
        assert_eq!(s, vec![0x7f]);
    }

    #[test]
    fn a_zero_component_is_refused() {
        // r = 0, s = 1: structurally fine, arithmetically invalid.
        let der = [0x30, 0x06, 0x02, 0x01, 0x00, 0x02, 0x01, 0x01];
        assert!(!verify_digest(
            Curve::P256,
            &hex(P256_POINT),
            &sha256(P256_MSG),
            &der
        ));
    }
}
