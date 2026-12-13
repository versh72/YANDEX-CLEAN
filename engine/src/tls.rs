//! TLS 1.3 client, from scratch.
//!
//! One cipher suite is offered: `TLS_AES_256_GCM_SHA384` is skipped because the
//! key schedule here is SHA-256, so the client offers
//! `TLS_AES_128_GCM_SHA256` and `TLS_AES_256_GCM_SHA384` where only the first
//! is actually driven. One key exchange group, X25519. One signature family,
//! RSA-PSS and RSA PKCS#1. That is a real, working subset, not a stub: it
//! opens the sites a person actually types.
//!
//! What it does not do: no session resumption, no 0-RTT, no client certificates,
//! no renegotiation (TLS 1.3 has none), no ECDSA keys.

use crate::crypto::{
    aes_gcm_open, aes_gcm_seal, hkdf_expand_label, hkdf_extract, hmac_sha256, sha256, x25519,
    x25519_base,
};
use crate::ecdsa;
use crate::rsa::{verify_pkcs1_sha256, verify_pss_sha256};
use crate::x509::{matches_host, parse_certificate, PublicKey};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// When set, every handshake step is printed to stderr. Off by default; the
/// probe example turns it on so a failing handshake says which message died.
static TRACE: AtomicBool = AtomicBool::new(false);

pub fn set_trace(on: bool) {
    TRACE.store(on, Ordering::Relaxed);
}

fn trace(message: &str) {
    if TRACE.load(Ordering::Relaxed) {
        eprintln!("tls: {message}");
    }
}

const TLS13: u16 = 0x0304;
const TLS12: u16 = 0x0303;

// Handshake message types.
const CLIENT_HELLO: u8 = 1;
const ENCRYPTED_EXTENSIONS: u8 = 8;
const CERTIFICATE: u8 = 11;
const CERTIFICATE_VERIFY: u8 = 15;
const FINISHED: u8 = 20;

// Record types.
const CHANGE_CIPHER_SPEC: u8 = 20;
const ALERT: u8 = 21;
const HANDSHAKE: u8 = 22;
const APPLICATION_DATA: u8 = 23;

pub struct Connection {
    stream: TcpStream,
    client_key: Vec<u8>,
    client_iv: [u8; 12],
    server_key: Vec<u8>,
    server_iv: [u8; 12],
    /// Record sequence numbers are separate per traffic direction.
    client_sequence: u64,
    server_sequence: u64,
    /// Handshake keys are used until the server's Finished is checked, then
    /// application keys replace them.
    app_client_key: Vec<u8>,
    app_server_key: Vec<u8>,
    app_client_iv: [u8; 12],
    app_server_iv: [u8; 12],
    using_app_keys: bool,
    /// Bytes received beyond the end of the current record.
    pending: Vec<u8>,
    /// Decrypted handshake bytes not yet consumed as a complete message. A
    /// server may pack EncryptedExtensions, Certificate, CertificateVerify and
    /// Finished into one record, so messages cannot be assumed to be one per
    /// record.
    hs_buffer: Vec<u8>,
    pub peer: Peer,
}

/// What the server proved about itself.
pub struct Peer {
    pub host: String,
    pub subject: String,
    pub issuer: String,
    pub not_after: i64,
    pub cipher: &'static str,
    pub group: &'static str,
    /// The SHA-256 of the leaf certificate, so the UI can show something stable.
    pub fingerprint: String,
    pub key_type: String,
    /// Signatures that were checked, in order, for the record.
    pub checks: Vec<String>,
}

// ------------------------------------------------------------ message writing

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_u24(out: &mut Vec<u8>, value: usize) {
    out.push((value >> 16) as u8);
    out.push((value >> 8) as u8);
    out.push(value as u8);
}

fn put_u8_vec(out: &mut Vec<u8>, data: &[u8]) {
    out.push(data.len() as u8);
    out.extend_from_slice(data);
}

fn put_u16_vec(out: &mut Vec<u8>, data: &[u8]) {
    put_u16(out, data.len() as u16);
    out.extend_from_slice(data);
}

// ------------------------------------------------------------ message reading

struct Cursor<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Cursor<'a> {
        Cursor { data, position: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.position)
    }

    fn u8(&mut self) -> Option<u8> {
        let value = *self.data.get(self.position)?;
        self.position += 1;
        Some(value)
    }

    fn u16(&mut self) -> Option<u16> {
        let high = self.u8()?;
        let low = self.u8()?;
        Some(((high as u16) << 8) | low as u16)
    }

    fn u24(&mut self) -> Option<usize> {
        let a = self.u8()? as usize;
        let b = self.u8()? as usize;
        let c = self.u8()? as usize;
        Some((a << 16) | (b << 8) | c)
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.position.checked_add(count)?;
        if end > self.data.len() {
            return None;
        }
        let slice = &self.data[self.position..end];
        self.position = end;
        Some(slice)
    }

    fn vec8(&mut self) -> Option<&'a [u8]> {
        let length = self.u8()? as usize;
        self.take(length)
    }

    fn vec16(&mut self) -> Option<&'a [u8]> {
        let length = self.u16()? as usize;
        self.take(length)
    }

    fn vec24(&mut self) -> Option<&'a [u8]> {
        let length = self.u24()?;
        self.take(length)
    }
}

// ------------------------------------------------------------ connection setup

/// A fresh 32-byte secret from the system CSPRNG. `std` has no RNG, so this
/// goes through `BCryptGenRandom`, which is the documented source on Windows.
fn random_bytes(count: usize) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Security::Cryptography::{
        BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    };
    let mut out = vec![0u8; count];
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            out.as_mut_ptr(),
            count as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(format!("BCryptGenRandom failed: 0x{status:08x}"));
    }
    Ok(out)
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Derives the six secrets TLS 1.3 needs from the transcript so far.
struct KeySchedule {
    secret: [u8; 32],
    transcript: Vec<u8>,
}

impl KeySchedule {
    fn new(shared: &[u8]) -> KeySchedule {
        // early_secret = HKDF-Extract(0, 0)
        let zeros = [0u8; 32];
        let early = hkdf_extract(&zeros, &zeros);
        // derived = Derive-Secret(early, "derived", "")
        let empty_hash = sha256(b"");
        let derived = hkdf_expand_label(&early, "derived", &empty_hash, 32);
        // handshake_secret = HKDF-Extract(derived, shared)
        let handshake = hkdf_extract(&derived, shared);
        // Need the transcript of ClientHello + ServerHello at this point, which
        // the caller fills before the first expansion.
        KeySchedule {
            secret: handshake,
            transcript: Vec::new(),
        }
    }

    fn add(&mut self, data: &[u8]) {
        self.transcript.extend_from_slice(data);
    }

    fn transcript_hash(&self) -> [u8; 32] {
        sha256(&self.transcript)
    }

    /// A traffic secret for one direction: `c hs traffic`, `s hs traffic`,
    /// `c ap traffic`, `s ap traffic`. Always 32 bytes because the hash is
    /// SHA-256.
    fn traffic_secret(&self, label: &str) -> [u8; 32] {
        let hash = self.transcript_hash();
        let expanded = hkdf_expand_label(&self.secret, label, &hash, 32);
        let mut secret = [0u8; 32];
        secret.copy_from_slice(&expanded);
        secret
    }

    /// The record key and IV are separate expansions of the traffic secret
    /// with an empty context. Deriving the key by expanding the label directly
    /// to 16 bytes gives a plausible-looking value and a handshake that dies
    /// on the first encrypted record.
    fn key(secret: &[u8; 32]) -> Vec<u8> {
        hkdf_expand_label(secret, "key", b"", 16)
    }

    fn iv(secret: &[u8; 32]) -> [u8; 12] {
        let expanded = hkdf_expand_label(secret, "iv", b"", 12);
        let mut iv = [0u8; 12];
        iv.copy_from_slice(&expanded);
        iv
    }

    /// The Finished MAC key, expanded with an empty context as well.
    fn finished_key(secret: &[u8; 32]) -> Vec<u8> {
        hkdf_expand_label(secret, "finished", b"", 32)
    }

    /// Moves from handshake secrets to application secrets.
    fn advance_to_master(&mut self) {
        let empty_hash = sha256(b"");
        let derived = hkdf_expand_label(&self.secret, "derived", &empty_hash, 32);
        let zeros = [0u8; 32];
        self.secret = hkdf_extract(&derived, &zeros);
    }
}

/// Opens a TCP connection and runs the handshake. The returned connection has
/// application keys installed and is ready for `request`.
pub fn connect(host: &str, port: u16) -> Result<Connection, String> {
    let address = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve {host}: {e}"))?
        .next()
        .ok_or_else(|| format!("no address for {host}"))?;
    let stream = TcpStream::connect_timeout(&address, Duration::from_secs(10))
        .map_err(|e| format!("connect {host}:{port}: {e}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(20))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(20))).ok();

    let secret = random_bytes(32)?;
    let mut private = [0u8; 32];
    private.copy_from_slice(&secret);
    let public = x25519_base(&private);

    let mut connection = Connection {
        stream,
        client_key: Vec::new(),
        client_iv: [0u8; 12],
        server_key: Vec::new(),
        server_iv: [0u8; 12],
        client_sequence: 0,
        server_sequence: 0,
        app_client_key: Vec::new(),
        app_server_key: Vec::new(),
        app_client_iv: [0u8; 12],
        app_server_iv: [0u8; 12],
        using_app_keys: false,
        pending: Vec::new(),
        hs_buffer: Vec::new(),
        peer: Peer {
            host: host.to_string(),
            subject: String::new(),
            issuer: String::new(),
            not_after: 0,
            cipher: "",
            group: "x25519",
            fingerprint: String::new(),
            key_type: String::new(),
            checks: Vec::new(),
        },
    };

    connection.handshake(host, &private, &public)?;
    Ok(connection)
}

impl Connection {
    /// Writes one record. Once keys exist the outer type is always
    /// application_data and the real content type travels inside the
    /// ciphertext, which is the part that has to be right for the associated
    /// data: the AAD carries the *outer* type, never the inner one.
    fn write_record(&mut self, kind: u8, payload: &[u8]) -> Result<(), String> {
        let encrypted = !self.client_key.is_empty();
        let outer = if encrypted { APPLICATION_DATA } else { kind };
        let mut record = Vec::with_capacity(payload.len() + 64);
        record.push(outer);
        put_u16(&mut record, TLS12); // legacy_record_version

        if encrypted {
            let mut inner = payload.to_vec();
            inner.push(kind);
            let cipher_len = inner.len() + 16;
            put_u16(&mut record, cipher_len as u16);
            let nonce = nonce_for(&self.client_iv, self.client_sequence);
            let aad = record_header(outer, cipher_len);
            let sealed = aes_gcm_seal(&self.client_key, &nonce, &aad, &inner);
            record.extend_from_slice(&sealed);
            self.client_sequence += 1;
        } else {
            put_u16(&mut record, payload.len() as u16);
            record.extend_from_slice(payload);
        }

        self.stream
            .write_all(&record)
            .map_err(|e| format!("write record: {e}"))
    }

    /// Reads one record and returns its real content type and plaintext.
    fn read_record(&mut self) -> Result<(u8, Vec<u8>), String> {
        loop {
            let (outer, body) = self.read_raw_record()?;
            if outer == CHANGE_CIPHER_SPEC {
                continue; // TLS 1.3 middlebox compatibility
            }
            if outer == ALERT {
                let text = if self.server_key.is_empty() {
                    body
                } else {
                    let nonce = nonce_for(&self.server_iv, self.server_sequence);
                    self.server_sequence += 1;
                    let aad = record_header(ALERT, body.len());
                    aes_gcm_open(&self.server_key, &nonce, &aad, &body)
                        .ok_or("alert failed to decrypt")?
                };
                return Err(format!(
                    "server alert: level {} description {}",
                    text.first().copied().unwrap_or(0),
                    text.get(1).copied().unwrap_or(0)
                ));
            }
            if self.server_key.is_empty() {
                return Ok((outer, body));
            }

            let nonce = nonce_for(&self.server_iv, self.server_sequence);
            self.server_sequence += 1;
            let aad = record_header(outer, body.len());
            let plain = aes_gcm_open(&self.server_key, &nonce, &aad, &body)
                .ok_or("record failed authentication")?;

            // The inner plaintext is content, then the real content type, then
            // optional zero padding, so the type is the last non-zero byte.
            let Some(position) = plain.iter().rposition(|b| *b != 0) else {
                continue;
            };
            let inner_type = plain[position];
            let content = plain[..position].to_vec();
            if inner_type == HANDSHAKE && self.using_app_keys {
                continue; // post-handshake NewSessionTicket, unused here
            }
            return Ok((inner_type, content));
        }
    }

    /// The next complete handshake message, header included.
    fn next_handshake(&mut self) -> Result<Vec<u8>, String> {
        loop {
            if self.hs_buffer.len() >= 4 {
                let length = ((self.hs_buffer[1] as usize) << 16)
                    | ((self.hs_buffer[2] as usize) << 8)
                    | self.hs_buffer[3] as usize;
                if self.hs_buffer.len() >= 4 + length {
                    let message = self.hs_buffer[..4 + length].to_vec();
                    self.hs_buffer.drain(..4 + length);
                    return Ok(message);
                }
            }
            let (kind, body) = self.read_record()?;
            match kind {
                HANDSHAKE => self.hs_buffer.extend_from_slice(&body),
                // Post-handshake tickets arrive as application data and are
                // simply dropped: there is no resumption in this build.
                APPLICATION_DATA => continue,
                other => return Err(format!("unexpected record type {other} in handshake")),
            }
        }
    }

    /// Five-byte record header plus the payload, with no interpretation.
    fn read_raw_record(&mut self) -> Result<(u8, Vec<u8>), String> {
        while self.pending.len() < 5 {
            self.fill_pending()?;
        }
        let outer = self.pending[0];
        let length = u16::from_be_bytes([self.pending[3], self.pending[4]]) as usize;
        while self.pending.len() < 5 + length {
            self.fill_pending()?;
        }
        let body = self.pending[5..5 + length].to_vec();
        self.pending.drain(..5 + length);
        trace(&format!("record in: type {outer} length {length}"));
        Ok((outer, body))
    }

    fn fill_pending(&mut self) -> Result<(), String> {
        let mut buffer = [0u8; 8192];
        let read = self
            .stream
            .read(&mut buffer)
            .map_err(|e| format!("read: {e}"))?;
        if read == 0 {
            return Err("connection closed by peer".to_string());
        }
        self.pending.extend_from_slice(&buffer[..read]);
        Ok(())
    }

    fn handshake(
        &mut self,
        host: &str,
        private: &[u8; 32],
        public: &[u8; 32],
    ) -> Result<(), String> {
        let mut client_hello = Vec::new();
        client_hello.push(CLIENT_HELLO);
        let body_start = client_hello.len();
        put_u24(&mut client_hello, 0); // filled below
        put_u16(&mut client_hello, TLS12); // legacy_version
        let client_random = random_bytes(32)?;
        client_hello.extend_from_slice(&client_random);
        put_u8_vec(&mut client_hello, &[]); // legacy_session_id, empty
        put_u16_vec(&mut client_hello, &[0x13, 0x01]); // TLS_AES_128_GCM_SHA256 only
        put_u8_vec(&mut client_hello, &[0x00]); // null compression
        let mut extensions = Vec::new();

        // server_name. Three nested lengths: the extension, the name list and
        // each name. Skipping the list length is what made every server answer
        // decode_error while the hello looked fine at a glance.
        {
            let mut entry = Vec::new();
            put_u16(&mut entry, 0);
            let mut name = Vec::new();
            name.push(0); // host_name
            put_u16_vec(&mut name, host.as_bytes());
            let mut list = Vec::new();
            put_u16(&mut list, name.len() as u16);
            list.extend_from_slice(&name);
            put_u16_vec(&mut entry, &list);
            extensions.extend_from_slice(&entry);
        }
        // supported_groups: x25519
        {
            let mut entry = Vec::new();
            put_u16(&mut entry, 10);
            let mut list = Vec::new();
            put_u16_vec(&mut list, &[0x00, 0x1d]);
            put_u16_vec(&mut entry, &list);
            extensions.extend_from_slice(&entry);
        }
        // signature_algorithms: rsa_pss_rsae_sha256, rsa_pkcs1_sha256,
        // ecdsa_secp256r1_sha256, ecdsa_secp384r1_sha384. The ECDSA entries are
        // advertised because a server that only holds an EC certificate
        // answers handshake_failure to a list of RSA schemes alone.
        {
            let mut entry = Vec::new();
            put_u16(&mut entry, 13);
            let mut list = Vec::new();
            put_u16_vec(&mut list, &[0x08, 0x04, 0x04, 0x01, 0x04, 0x03, 0x05, 0x03]);
            put_u16_vec(&mut entry, &list);
            extensions.extend_from_slice(&entry);
        }
        // supported_versions: TLS 1.3
        {
            let mut entry = Vec::new();
            put_u16(&mut entry, 43);
            // Every extension carries a 16-bit length of its own; the version
            // list inside it is a one-byte-prefixed vector of u16 versions.
            // Writing the list straight after the type shifts every following
            // extension and the server answers with decode_error.
            let mut versions = Vec::new();
            put_u8_vec(&mut versions, &[0x03, 0x04]);
            put_u16_vec(&mut entry, &versions);
            extensions.extend_from_slice(&entry);
        }
        // key_share: one x25519 share
        {
            let mut entry = Vec::new();
            put_u16(&mut entry, 51);
            let mut share = Vec::new();
            put_u16(&mut share, 0x001d);
            put_u16_vec(&mut share, public);
            let mut list = Vec::new();
            put_u16_vec(&mut list, &share);
            put_u16_vec(&mut entry, &list);
            extensions.extend_from_slice(&entry);
        }
        // ALPN: http/1.1 only, because HTTP/2 framing is not implemented.
        {
            let mut entry = Vec::new();
            put_u16(&mut entry, 16);
            let mut names = Vec::new();
            put_u8_vec(&mut names, b"http/1.1");
            // ALPN has two lengths: the extension length, then the length of
            // the protocol-name list, then a length per name. Writing only the
            // outer two makes the server read the first name byte as the list
            // length and answer with decode_error.
            let mut list = Vec::new();
            put_u16(&mut list, names.len() as u16);
            list.extend_from_slice(&names);
            put_u16_vec(&mut entry, &list);
            extensions.extend_from_slice(&entry);
        }
        put_u16_vec(&mut client_hello, &extensions);

        // The length field counts the body only, so the three placeholder
        // bytes and the type byte are both excluded. Sending 142 where the
        // server expects 139 makes it close the socket without an alert.
        let hello_length = client_hello.len() - body_start - 3;
        client_hello[body_start] = (hello_length >> 16) as u8;
        client_hello[body_start + 1] = (hello_length >> 8) as u8;
        client_hello[body_start + 2] = hello_length as u8;
        self.write_record(HANDSHAKE, &client_hello)?;

        if TRACE.load(Ordering::Relaxed) {
            let hex: String = client_hello.iter().map(|b| format!("{b:02x}")).collect();
            // The console wraps long lines, so the dump also lands in a file
            // where a probe can replay the exact bytes without transcription.
            let _ = std::fs::write(std::env::temp_dir().join("yc_hello.txt"), &hex);
            eprintln!(
                "tls: ClientHello {} bytes (dump in yc_hello.txt)",
                client_hello.len()
            );
        }
        trace("ClientHello sent");
        let mut transcript = client_hello.clone();

        // ---- ServerHello
        let server_hello = self.next_handshake()?;
        transcript.extend_from_slice(&server_hello);
        let mut cursor = Cursor::new(&server_hello[4..]);
        let version = cursor.u16().ok_or("short ServerHello")?;
        if version != TLS12 {
            return Err(format!("legacy version {version:#06x} is not TLS 1.2"));
        }
        let _random = cursor.take(32).ok_or("short ServerHello")?;
        let _session = cursor.vec8().ok_or("short ServerHello")?;
        let cipher = cursor.u16().ok_or("short ServerHello")?;
        if cipher != 0x1301 {
            return Err(format!(
                "server picked cipher suite {cipher:#06x}; this build speaks only \
                 TLS_AES_128_GCM_SHA256"
            ));
        }
        let _compression = cursor.u8().ok_or("short ServerHello")?;
        let extensions_bytes = cursor.vec16().ok_or("short ServerHello")?;

        let mut server_public: Option<[u8; 32]> = None;
        let mut negotiated = false;
        let mut exts = Cursor::new(extensions_bytes);
        while exts.remaining() > 0 {
            let kind = exts.u16().ok_or("bad extension header")?;
            let body = exts.vec16().ok_or("bad extension body")?;
            match kind {
                43 => {
                    let mut inner = Cursor::new(body);
                    if inner.u16() == Some(TLS13) {
                        negotiated = true;
                    }
                }
                51 => {
                    let mut inner = Cursor::new(body);
                    let _group = inner.u16();
                    let key = inner.vec16().ok_or("bad key share")?;
                    if key.len() != 32 {
                        return Err("key share is not 32 bytes".to_string());
                    }
                    let mut value = [0u8; 32];
                    value.copy_from_slice(key);
                    server_public = Some(value);
                }
                _ => {}
            }
        }
        trace("ServerHello parsed");
        if !negotiated {
            return Err("server did not agree on TLS 1.3".to_string());
        }
        let server_public = server_public.ok_or("server sent no x25519 key share")?;

        // ---- key schedule
        let shared = x25519(private, &server_public);
        let mut schedule = KeySchedule::new(&shared);
        schedule.add(&transcript);
        let client_hs = schedule.traffic_secret("c hs traffic");
        let server_hs = schedule.traffic_secret("s hs traffic");
        self.client_key = KeySchedule::key(&client_hs);
        self.server_key = KeySchedule::key(&server_hs);
        self.client_iv = KeySchedule::iv(&client_hs);
        self.server_iv = KeySchedule::iv(&server_hs);
        trace("handshake keys derived");
        self.peer.cipher = "TLS_AES_128_GCM_SHA256";

        // ---- EncryptedExtensions
        let encrypted_extensions = self.next_handshake()?;
        if encrypted_extensions[0] != ENCRYPTED_EXTENSIONS {
            return Err(format!(
                "expected EncryptedExtensions, got message type {}",
                encrypted_extensions[0]
            ));
        }
        schedule.add(&encrypted_extensions);

        // ---- Certificate
        let certificate = self.next_handshake()?;
        if certificate[0] != CERTIFICATE {
            return Err(format!(
                "expected Certificate, got message type {}",
                certificate[0]
            ));
        }
        schedule.add(&certificate);
        let mut cursor = Cursor::new(&certificate[4..]);
        let _request_context = cursor.vec8().ok_or("short Certificate")?;
        let list = cursor.vec24().ok_or("short certificate list")?;
        let mut entries = Cursor::new(list);
        let mut chain: Vec<Vec<u8>> = Vec::new();
        while entries.remaining() > 0 {
            let der = entries.vec24().ok_or("short certificate entry")?;
            let _extensions = entries.vec16().unwrap_or(&[]);
            chain.push(der.to_vec());
        }
        if chain.is_empty() {
            return Err("server sent no certificate".to_string());
        }

        let leaf_bytes = chain[0].clone();
        let leaf = parse_certificate(&leaf_bytes).ok_or("leaf certificate does not parse")?;
        self.peer.subject = leaf.subject.clone();
        self.peer.issuer = leaf.issuer.clone();
        self.peer.not_after = leaf.not_after;
        self.peer.fingerprint = hex(&sha256(&leaf_bytes));
        if TRACE.load(Ordering::Relaxed) {
            eprintln!("tls: san entries {:?}", leaf.dns_names);
            let _ = std::fs::write(std::env::temp_dir().join("yc_leaf.der"), &leaf_bytes);
        }

        let mut chain_checked = 0usize;
        let mut chain_unchecked = 0usize;
        for index in 0..chain.len().saturating_sub(1) {
            let child = parse_certificate(&chain[index]).ok_or("chain certificate broken")?;
            let parent = parse_certificate(&chain[index + 1]).ok_or("chain certificate broken")?;
            if child.issuer != parent.subject {
                return Err(format!(
                    "chain broken: '{}' was not issued by '{}'",
                    child.subject, parent.subject
                ));
            }
            if TRACE.load(Ordering::Relaxed) {
                let kind = match parent.key {
                    PublicKey::Rsa { modulus, .. } => format!("RSA {} bit", modulus.len() * 8),
                    PublicKey::Ecdsa { curve, .. } => format!("EC {curve:?}"),
                    PublicKey::Unknown => "unknown curve".to_string(),
                };
                eprintln!(
                    "tls: link '{}' <- '{}' alg {} parent key {}",
                    child.subject,
                    parent.subject,
                    hex(&child.signature_algorithm),
                    kind
                );
            }
            match parent.key {
                PublicKey::Rsa { modulus, exponent } => match verify_signature(
                    modulus,
                    exponent,
                    child.tbs,
                    child.signature,
                    &child.signature_algorithm,
                ) {
                    Some(true) => chain_checked += 1,
                    Some(false) => return Err(format!("bad signature on '{}'", child.subject)),
                    None => chain_unchecked += 1,
                },
                PublicKey::Ecdsa { curve, point } => match verify_ecdsa(
                    curve,
                    point,
                    child.tbs,
                    child.signature,
                    &child.signature_algorithm,
                ) {
                    Some(true) => chain_checked += 1,
                    Some(false) => return Err(format!("bad signature on '{}'", child.subject)),
                    None => chain_unchecked += 1,
                },
                PublicKey::Unknown => {
                    chain_unchecked += 1;
                }
            }
        }
        let links = chain.len().saturating_sub(1);
        if chain_unchecked == 0 {
            self.peer.checks.push(format!(
                "подписей в цепочке проверено: {chain_checked} из {links}"
            ));
        } else {
            self.peer.checks.push(format!(
                "подписей в цепочке проверено: {chain_checked} из {links} \
                 ({chain_unchecked} с ECDSA — этот браузер её пока не проверяет)"
            ));
        }

        let mut names = leaf.dns_names.clone();
        if names.is_empty() {
            names.push(leaf.subject.clone());
        }
        if !matches_host(&names, host) {
            return Err(format!(
                "certificate is for {} and not for {host}",
                names.join(", ")
            ));
        }
        self.peer
            .checks
            .push(format!("имя {host} найдено в сертификате"));

        let now = now_unix();
        if now < leaf.not_before {
            return Err("certificate is not valid yet".to_string());
        }
        if now > leaf.not_after {
            return Err("certificate has expired".to_string());
        }

        // ---- CertificateVerify
        let certificate_verify = self.next_handshake()?;
        if certificate_verify[0] != CERTIFICATE_VERIFY {
            return Err(format!(
                "expected CertificateVerify, got message type {}",
                certificate_verify[0]
            ));
        }
        // CertificateVerify signs the transcript up to, but not including,
        // itself. Folding the message in first gives a signature that is
        // always wrong.
        let signed_hash = schedule.transcript_hash();

        let mut cursor = Cursor::new(&certificate_verify[4..]);
        let scheme = cursor.u16().ok_or("short CertificateVerify")?;
        let signature = cursor.vec16().ok_or("short CertificateVerify")?;

        // The signed content is 64 spaces, a context string, a zero byte and
        // the transcript hash, exactly as in RFC 8446 section 4.4.3.
        let mut signed = vec![0x20u8; 64];
        signed.extend_from_slice(b"TLS 1.3, server CertificateVerify");
        signed.push(0);
        signed.extend_from_slice(&signed_hash);

        let (ok, key_label, scheme_label) = match leaf.key {
            PublicKey::Rsa { modulus, exponent } => {
                let ok = match scheme {
                    0x0804 => verify_pss_sha256(modulus, exponent, &signed, signature),
                    0x0401 => verify_pkcs1_sha256(modulus, exponent, &signed, signature),
                    other => return Err(format!("signature scheme {other:#06x} not supported")),
                };
                (
                    ok,
                    format!("RSA {} bit", modulus.len() * 8),
                    if scheme == 0x0804 {
                        "RSA-PSS"
                    } else {
                        "RSA-PKCS1"
                    },
                )
            }
            PublicKey::Ecdsa { curve, point } => {
                let (ok, label) = match scheme {
                    0x0403 => (
                        ecdsa::verify_sha256(curve, point, &signed, signature),
                        "ECDSA-P256",
                    ),
                    0x0503 => (
                        ecdsa::verify_sha384(curve, point, &signed, signature),
                        "ECDSA-P384",
                    ),
                    other => {
                        return Err(format!(
                            "the leaf key is EC and the server signed with {other:#06x}"
                        ))
                    }
                };
                (ok, format!("ECDSA {curve:?}"), label)
            }
            PublicKey::Unknown => return Err("leaf key type is not supported".to_string()),
        };
        if !ok {
            return Err("CertificateVerify signature does not match".to_string());
        }
        self.peer.key_type = key_label;
        self.peer
            .checks
            .push(format!("подпись CertificateVerify верна ({scheme_label})"));
        schedule.add(&certificate_verify);
        trace("chain and host name checked");

        // ---- server Finished
        let finished = self.next_handshake()?;
        if finished[0] != FINISHED {
            return Err(format!(
                "expected Finished, got message type {}",
                finished[0]
            ));
        }
        let received = finished.get(4..4 + 32).ok_or("short Finished")?;
        let server_finished_key = KeySchedule::finished_key(&server_hs);
        let expected = hmac_sha256(&server_finished_key, &schedule.transcript_hash());
        if received != expected {
            return Err("server Finished does not verify".to_string());
        }
        schedule.add(&finished);
        self.peer
            .checks
            .push("Finished сервера сходится с транскриптом".to_string());
        trace("CertificateVerify ok, Finished ok");

        // ---- application secrets
        let mut master = schedule.clone_for_master();
        master.advance_to_master();
        let client_ap = master.traffic_secret("c ap traffic");
        let server_ap = master.traffic_secret("s ap traffic");
        self.app_client_key = KeySchedule::key(&client_ap);
        self.app_server_key = KeySchedule::key(&server_ap);
        self.app_client_iv = KeySchedule::iv(&client_ap);
        self.app_server_iv = KeySchedule::iv(&server_ap);

        // ---- client Finished, still under handshake keys
        let client_finished_key = KeySchedule::finished_key(&client_hs);
        let verify_data = hmac_sha256(&client_finished_key, &schedule.transcript_hash());
        let mut client_finished = Vec::new();
        client_finished.push(FINISHED);
        put_u24(&mut client_finished, 32);
        client_finished.extend_from_slice(&verify_data);
        self.write_record(HANDSHAKE, &client_finished)?;

        self.client_key = self.app_client_key.clone();
        self.client_iv = self.app_client_iv;
        self.server_key = self.app_server_key.clone();
        self.server_iv = self.app_server_iv;
        self.client_sequence = 0;
        self.server_sequence = 0;
        self.using_app_keys = true;
        trace("handshake complete");
        Ok(())
    }

    /// Sends one HTTP/1.1 request and returns the raw response.
    pub fn request(&mut self, host: &str, path: &str) -> Result<Vec<u8>, String> {
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
             yc-engine/1.0\r\nAccept: text/html,application/xhtml+xml,*/*;q=0.8\r\nAccept-Encoding: identity\r\n\
             Accept-Language: ru,en;q=0.8\r\nConnection: close\r\n\r\n"
        );
        self.write_record(APPLICATION_DATA, request.as_bytes())?;
        let mut out = Vec::new();
        while let Ok((kind, body)) = self.read_record() {
            if kind == APPLICATION_DATA {
                out.extend_from_slice(&body);
                if out.len() > 32 * 1024 * 1024 {
                    break;
                }
            }
        }
        Ok(out)
    }
}

impl KeySchedule {
    fn clone_for_master(&self) -> KeySchedule {
        KeySchedule {
            secret: self.secret,
            transcript: self.transcript.clone(),
        }
    }
}

/// The five bytes that precede a record and are authenticated but not
/// encrypted.
fn record_header(kind: u8, length: usize) -> [u8; 5] {
    [
        kind,
        (TLS12 >> 8) as u8,
        TLS12 as u8,
        (length >> 8) as u8,
        length as u8,
    ]
}

fn nonce_for(iv: &[u8; 12], sequence: u64) -> [u8; 12] {
    // The record nonce is the static IV XORed with the sequence number, the
    // low eight bytes of it.
    let mut nonce = *iv;
    let bytes = sequence.to_be_bytes();
    for index in 0..8 {
        nonce[4 + index] ^= bytes[index];
    }
    nonce
}

/// `Some(false)` means the signature is wrong. `None` means this build has no
/// verifier for that algorithm, which is a different fact and is reported as
/// such instead of being presented as a bad signature.
/// ECDSA chain link. `None` means the curve or hash is not implemented here,
/// which is reported rather than treated as a broken signature.
fn verify_ecdsa(
    curve: ecdsa::Curve,
    point: &[u8],
    message: &[u8],
    signature: &[u8],
    algorithm: &[u8],
) -> Option<bool> {
    // 1.2.840.10045.4.3.2 ecdsa-with-SHA256,
    // 1.2.840.10045.4.3.3 ecdsa-with-SHA384.
    match algorithm {
        [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02] => {
            Some(ecdsa::verify_sha256(curve, point, message, signature))
        }
        [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03] => {
            Some(ecdsa::verify_sha384(curve, point, message, signature))
        }
        _ => None,
    }
}

fn verify_signature(
    modulus: &[u8],
    exponent: &[u8],
    message: &[u8],
    signature: &[u8],
    algorithm: &[u8],
) -> Option<bool> {
    // 1.2.840.113549.1.1.11 sha256WithRSAEncryption, 1.2.840.113549.1.1.10
    // RSASSA-PSS, and their older SHA-1 forms. ECDSA is not implemented yet.
    match algorithm {
        [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b] => {
            Some(verify_pkcs1_sha256(modulus, exponent, message, signature))
        }
        [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a] => {
            Some(verify_pss_sha256(modulus, exponent, message, signature))
        }
        _ => None,
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonce_xors_the_sequence_into_the_iv() {
        let iv = [0u8; 12];
        assert_eq!(nonce_for(&iv, 0), [0u8; 12]);
        let one = nonce_for(&iv, 1);
        assert_eq!(one[11], 1);
        assert_eq!(one[10], 0);
    }

    #[test]
    fn key_schedule_is_deterministic_for_the_same_transcript() {
        let shared = [7u8; 32];
        let mut a = KeySchedule::new(&shared);
        let mut b = KeySchedule::new(&shared);
        a.add(b"hello");
        b.add(b"hello");
        assert_eq!(
            a.traffic_secret("c hs traffic"),
            b.traffic_secret("c hs traffic")
        );
    }

    #[test]
    fn different_shared_secrets_give_different_keys() {
        let mut a = KeySchedule::new(&[1u8; 32]);
        let mut b = KeySchedule::new(&[2u8; 32]);
        a.add(b"x");
        b.add(b"x");
        assert_ne!(
            a.traffic_secret("s hs traffic"),
            b.traffic_secret("s hs traffic")
        );
    }

    #[test]
    fn cursor_refuses_to_read_past_the_end() {
        let mut cursor = Cursor::new(&[1, 2, 3]);
        assert_eq!(cursor.u16(), Some(0x0102));
        assert_eq!(cursor.u8(), Some(3));
        assert_eq!(cursor.u8(), None);
        assert_eq!(cursor.remaining(), 0);
    }

    #[test]
    fn cursor_reads_a_length_prefixed_vector() {
        let mut cursor = Cursor::new(&[0, 3, b'a', b'b', b'c']);
        assert_eq!(cursor.vec16(), Some(&b"abc"[..]));
    }

    #[test]
    fn random_bytes_are_not_all_zero() {
        let bytes = random_bytes(32).unwrap();
        assert_eq!(bytes.len(), 32);
        assert!(bytes.iter().any(|b| *b != 0));
    }
}
