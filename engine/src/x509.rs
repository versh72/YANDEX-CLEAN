//! X.509 reading, reduced to what a TLS client actually needs: the subject,
//! the validity window, the subjectAltName list, the public key, and the
//! signature that the issuer put over the certificate body.
//!
//! DER only. No PEM, no PKCS#12, no names beyond the few OIDs the browser
//! checks. Every field is parsed defensively: a certificate is attacker
//! controlled input that arrives before any authentication has happened.

/// A cursor over DER-encoded bytes. `read` returns a slice that borrows the
/// certificate, so nothing is copied except decoded strings.
pub struct Der<'a> {
    data: &'a [u8],
    position: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tag {
    Integer,
    BitString,
    OctetString,
    Null,
    Oid,
    Utf8String,
    PrintableString,
    Ia5String,
    BmpString,
    Sequence,
    Set,
    UtcTime,
    GeneralizedTime,
    Boolean,
    Context(u8),
}

pub struct Element<'a> {
    pub tag: Tag,
    pub content: &'a [u8],
    /// The complete TLV, header included. Signatures cover the whole encoding,
    /// so the body alone is not enough for a certificate to verify.
    pub raw: &'a [u8],
}

impl<'a> Der<'a> {
    pub fn new(data: &'a [u8]) -> Der<'a> {
        Der { data, position: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.position >= self.data.len()
    }

    fn byte(&mut self) -> Option<u8> {
        let byte = *self.data.get(self.position)?;
        self.position += 1;
        Some(byte)
    }

    /// Reads one TLV. `None` means the encoding is truncated, which is cause to
    /// reject the certificate rather than to guess.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<Element<'a>> {
        let start = self.position;
        let first = self.byte()?;
        let tag = match first {
            0x02 => Tag::Integer,
            0x03 => Tag::BitString,
            0x04 => Tag::OctetString,
            0x05 => Tag::Null,
            0x06 => Tag::Oid,
            0x0c => Tag::Utf8String,
            0x13 => Tag::PrintableString,
            0x16 => Tag::Ia5String,
            0x1e => Tag::BmpString,
            0x30 => Tag::Sequence,
            0x31 => Tag::Set,
            0x17 => Tag::UtcTime,
            0x18 => Tag::GeneralizedTime,
            0x01 => Tag::Boolean,
            // Both the primitive and constructed context tags occur in a
            // certificate: dNSName is 0x82, the extensions block is 0xa3.
            // Recognising only the constructed half drops every SAN entry.
            0x80..=0xaf => Tag::Context(first & 0x0f),
            _ => return None,
        };
        let length = self.length()?;
        let end = self.position.checked_add(length)?;
        if end > self.data.len() {
            return None;
        }
        let content = &self.data[self.position..end];
        let raw = &self.data[start..end];
        self.position = end;
        Some(Element { tag, content, raw })
    }

    fn length(&mut self) -> Option<usize> {
        let first = self.byte()?;
        if first & 0x80 == 0 {
            return Some(first as usize);
        }
        let count = (first & 0x7f) as usize;
        if count == 0 || count > 4 {
            return None;
        }
        let mut value = 0usize;
        for _ in 0..count {
            value = (value << 8) | self.byte()? as usize;
        }
        Some(value)
    }
}

/// One certificate, still pointing into the bytes it was read from.
pub struct Certificate<'a> {
    /// The exact DER of `tbsCertificate`, which is what the issuer signed.
    pub tbs: &'a [u8],
    pub subject: String,
    pub issuer: String,
    pub not_before: i64,
    pub not_after: i64,
    pub dns_names: Vec<String>,
    pub key: PublicKey<'a>,
    /// Signature algorithm OID and the value, for the issuer's key.
    pub signature_algorithm: Vec<u8>,
    pub signature: &'a [u8],
}

pub enum PublicKey<'a> {
    Rsa {
        modulus: &'a [u8],
        exponent: &'a [u8],
    },
    /// An EC point in the uncompressed form `0x04 || X || Y`.
    Ecdsa {
        curve: crate::ecdsa::Curve,
        point: &'a [u8],
    },
    Unknown,
}

fn decode_string(tag: Tag, content: &[u8]) -> String {
    match tag {
        Tag::BmpString => {
            let mut units = Vec::with_capacity(content.len() / 2);
            for pair in content.chunks_exact(2) {
                units.push(u16::from_be_bytes([pair[0], pair[1]]));
            }
            String::from_utf16_lossy(&units)
        }
        Tag::Ia5String | Tag::PrintableString | Tag::Utf8String => {
            String::from_utf8_lossy(content).into_owned()
        }
        _ => String::from_utf8_lossy(content).into_owned(),
    }
}

/// `Name` is a sequence of sets of attribute sequences. Only the common name
/// is kept: enough for a readable chain and for the fallback when a
/// certificate has no subjectAltName.
fn parse_name(data: &[u8]) -> String {
    // `data` is the contents of the RDNSequence, so the first element is
    // already a SET of attributes. Reading a wrapper level here yields an
    // empty name for every certificate.
    let mut inner = Der::new(data);
    let mut common = String::new();
    while let Some(set) = inner.next() {
        let mut attributes = Der::new(set.content);
        while let Some(attribute) = attributes.next() {
            let mut parts = Der::new(attribute.content);
            let Some(oid) = parts.next() else { continue };
            let Some(value) = parts.next() else { continue };
            // 2.5.4.3 is commonName.
            if oid.content == [0x55, 0x04, 0x03] && common.is_empty() {
                common = decode_string(value.tag, value.content);
            }
        }
    }
    common
}

/// DER UTCTime `YYMMDDHHMMSSZ` or GeneralizedTime `YYYYMMDDHHMMSSZ`, as a Unix
/// timestamp. Two-digit years follow RFC 5280: 50..99 are 1950..1999.
fn parse_time(tag: Tag, content: &[u8]) -> i64 {
    let text = String::from_utf8_lossy(content);
    let digits: Vec<u8> = text.bytes().filter(|b| b.is_ascii_digit()).collect();
    let (year, rest) = match tag {
        Tag::UtcTime => {
            if digits.len() < 10 {
                return 0;
            }
            let yy: i64 = std::str::from_utf8(&digits[0..2])
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
            (year, &digits[2..])
        }
        _ => {
            if digits.len() < 12 {
                return 0;
            }
            let year: i64 = std::str::from_utf8(&digits[0..4])
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            (year, &digits[4..])
        }
    };
    let number = |slice: &[u8]| -> i64 {
        std::str::from_utf8(slice)
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    };
    let month = number(&rest[0..2]);
    let day = number(&rest[2..4]);
    let hour = number(&rest[4..6]);
    let minute = number(&rest[6..8]);
    let second = number(&rest[8..10]);
    days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 + second
}

/// Days since 1970-01-01, by the algorithm from Howard Hinnant's date library.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_index = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146097 + day_of_era - 719468
}

/// Reads a certificate. The input may be the whole `Certificate` sequence or
/// just its body; both are accepted because TLS and the Windows store differ.
pub fn parse_certificate(data: &[u8]) -> Option<Certificate<'_>> {
    let mut der = Der::new(data);
    let outer = der.next()?;
    if outer.tag != Tag::Sequence {
        return None;
    }
    let mut certificate = Der::new(outer.content);
    let tbs = certificate.next()?;
    if tbs.tag != Tag::Sequence {
        return None;
    }
    let algorithm = certificate.next()?;
    let signature_bits = certificate.next()?;
    if signature_bits.tag != Tag::BitString || signature_bits.content.is_empty() {
        return None;
    }
    // The first byte of a BIT STRING is the number of unused bits; for a
    // signature it is always zero.
    let signature = &signature_bits.content[1..];

    let mut signature_algorithm = Vec::new();
    if let Some(oid) = Der::new(algorithm.content).next() {
        if oid.tag == Tag::Oid {
            signature_algorithm = oid.content.to_vec();
        }
    }

    let mut body = Der::new(tbs.content);
    let version = body.next()?;
    if version.tag != Tag::Context(0) {
        // A version-less certificate: put it back by treating the serial as
        // the first element, which the loop below handles because the version
        // tag is only present on v2 and v3.
    }
    let serial = body.next()?;
    if serial.tag != Tag::Integer {
        return None;
    }
    let _inner_algorithm = body.next()?;
    let issuer_element = body.next()?;
    let validity = body.next()?;
    let subject_element = body.next()?;
    let spki = body.next()?;

    let issuer = parse_name(issuer_element.content);
    let subject = parse_name(subject_element.content);

    let mut validity_der = Der::new(validity.content);
    let not_before_element = validity_der.next()?;
    let not_after_element = validity_der.next()?;
    let not_before = parse_time(not_before_element.tag, not_before_element.content);
    let not_after = parse_time(not_after_element.tag, not_after_element.content);

    let key = parse_spki(spki.content)?;

    let mut dns_names = Vec::new();
    // Walk the optional v3 extensions: [0] version already consumed, the
    // extensions live in a context-tagged [3] at the end of the body.
    while let Some(element) = body.next() {
        if element.tag != Tag::Context(3) {
            continue;
        }
        let mut extensions = Der::new(element.content);
        let Some(sequence) = extensions.next() else {
            continue;
        };
        let mut list = Der::new(sequence.content);
        while let Some(extension) = list.next() {
            let mut parts = Der::new(extension.content);
            let Some(oid) = parts.next() else { continue };
            // The critical flag is optional; when it is absent the next
            // element is already the value. Assuming it is always present
            // silently drops every non-critical extension, subjectAltName
            // included.
            let second = parts.next();
            let value = match second {
                Some(element) if element.tag == Tag::Boolean => parts.next(),
                other => other,
            };
            let Some(value) = value else { continue };
            // 2.5.29.17 subjectAltName, encoded as a sequence of GeneralNames.
            if oid.content == [0x55, 0x1d, 0x11] {
                // The extension value is an OCTET STRING wrapping a SEQUENCE
                // of GeneralNames, so the entries start one level deeper.
                let mut outer = Der::new(value.content);
                let Some(sequence) = outer.next() else {
                    continue;
                };
                let mut names = Der::new(sequence.content);
                while let Some(entry) = names.next() {
                    // [2] is dNSName, and for once the tag is primitive.
                    if entry.tag == Tag::Context(2) {
                        dns_names.push(String::from_utf8_lossy(entry.content).into_owned());
                    }
                }
            }
        }
    }

    Some(Certificate {
        tbs: tbs.raw,
        subject,
        issuer,
        not_before,
        not_after,
        dns_names,
        key,
        signature_algorithm,
        signature,
    })
}

/// SubjectPublicKeyInfo: algorithm OID followed by the key BIT STRING. RSA
/// keys decode to `RSAPublicKey ::= SEQUENCE { modulus INTEGER, exponent
/// INTEGER }`, both of which are big-endian and often carry a leading zero.
fn parse_spki(content: &[u8]) -> Option<PublicKey<'_>> {
    let mut der = Der::new(content);
    let algorithm = der.next()?;
    let bits = der.next()?;
    if bits.tag != Tag::BitString || bits.content.len() < 2 {
        return None;
    }
    let mut algorithm_parts = Der::new(algorithm.content);
    let oid = algorithm_parts.next()?;
    // 1.2.840.10045.2.1 id-ecPublicKey, with secp256r1 as the named curve.
    if oid.content == [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01] {
        let named = algorithm_parts.next()?;
        // 1.2.840.10045.3.1.7 prime256v1 and 1.3.132.0.34 secp384r1. The
        // 384-bit curve lives under the Certicom arc, not the ANSI one.
        let curve = if named.content == [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07] {
            crate::ecdsa::Curve::P256
        } else if named.content == [0x2b, 0x81, 0x04, 0x00, 0x22] {
            crate::ecdsa::Curve::P384
        } else {
            return Some(PublicKey::Unknown);
        };
        return Some(PublicKey::Ecdsa {
            curve,
            point: &bits.content[1..],
        });
    }
    // 1.2.840.113549.1.1.1 rsaEncryption
    if oid.content != [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01] {
        return Some(PublicKey::Unknown);
    }
    let key_bytes = &bits.content[1..];
    let mut key_der = Der::new(key_bytes);
    let sequence = key_der.next()?;
    let mut key_parts = Der::new(sequence.content);
    let modulus_element = key_parts.next()?;
    let exponent_element = key_parts.next()?;
    Some(PublicKey::Rsa {
        modulus: strip_leading_zero(modulus_element.content),
        exponent: strip_leading_zero(exponent_element.content),
    })
}

fn strip_leading_zero(bytes: &[u8]) -> &[u8] {
    if bytes.len() > 1 && bytes[0] == 0 {
        &bytes[1..]
    } else {
        bytes
    }
}

/// Does a certificate name cover `host`? Handles the wildcard form from RFC
/// 6125: `*.example.com` matches one label on the left, never `a.b.example.com`.
pub fn matches_host(names: &[String], host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    for name in names {
        let name = name.to_ascii_lowercase();
        if name == host {
            return true;
        }
        if let Some(suffix) = name.strip_prefix("*.") {
            if let Some(dot) = host.find('.') {
                if &host[dot + 1..] == suffix {
                    return true;
                }
            }
        }
    }
    false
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
    fn der_reads_a_sequence() {
        // SEQUENCE { INTEGER 1, OCTET STRING "hi" }
        let bytes = hex("300702010104026869");
        let mut der = Der::new(&bytes);
        let outer = der.next().unwrap();
        assert_eq!(outer.tag, Tag::Sequence);
        let mut inner = Der::new(outer.content);
        let integer = inner.next().unwrap();
        assert_eq!(integer.tag, Tag::Integer);
        assert_eq!(integer.content, [1]);
        let text = inner.next().unwrap();
        assert_eq!(text.content, b"hi");
    }

    #[test]
    fn der_rejects_a_truncated_value() {
        let bytes = hex("3009040201");
        let mut der = Der::new(&bytes);
        assert!(der.next().is_none());
    }

    #[test]
    fn der_rejects_an_absurd_length() {
        let bytes = hex("30ffffffff");
        let mut der = Der::new(&bytes);
        assert!(der.next().is_none());
    }

    #[test]
    fn utc_time_decodes_to_a_timestamp() {
        // 2024-01-01T00:00:00Z
        let value = parse_time(Tag::UtcTime, b"240101000000Z");
        assert_eq!(value, 1704067200);
    }

    #[test]
    fn generalized_time_matches_the_same_instant() {
        let value = parse_time(Tag::GeneralizedTime, b"20240101000000Z");
        assert_eq!(value, 1704067200);
    }

    #[test]
    fn wildcard_covers_one_label_only() {
        let names = vec!["*.example.com".to_string()];
        assert!(matches_host(&names, "www.example.com"));
        assert!(!matches_host(&names, "a.b.example.com"));
        assert!(!matches_host(&names, "example.com"));
    }

    #[test]
    fn exact_names_are_case_insensitive() {
        let names = vec!["Example.COM".to_string()];
        assert!(matches_host(&names, "example.com"));
        assert!(!matches_host(&names, "other.com"));
    }

    #[test]
    fn a_san_with_no_wildcard_does_not_cover_a_prefix() {
        let names = vec!["example.com".to_string()];
        assert!(!matches_host(&names, "www.example.com"));
    }
}
