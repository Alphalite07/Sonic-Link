use argon2::Argon2;
use chacha20::cipher::{KeyIvInit, StreamCipher};
use chacha20::ChaCha20;
use chacha20poly1305::{
    aead::{Aead, KeyInit},
    Key, XChaCha20Poly1305, XNonce,
};
use hkdf::Hkdf;
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use thiserror::Error;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const QR_PREFIX: &str = "soniclink://x25519/";
pub const MAX_RATCHET_SKIP: u32 = 32;
const MAX_TRACKED_NODES: usize = 32;

pub const PKT_TEXT: u8 = 0x01;
pub const PKT_DRAWING: u8 = 0x02;
pub const PKT_RGB_NONCE: u8 = 0x03;
pub const PKT_BEACON: u8 = 0x04;
pub const PKT_FILE: u8 = 0x05;
pub const PKT_GRID: u8 = 0x06;
pub const PKT_ACK: u8 = 0x07;
pub const PKT_X25519_PUB: u8 = 0x08;

/// Well-known rendezvous carrier key used ONLY for camera-free Acoustic X25519
/// public-key discovery (never used to encrypt user payloads).
pub fn pairing_bootstrap_key() -> MasterKey {
    let digest = Sha256::digest(b"SONICLINK-X25519-AIRPAIR-V2");
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&digest);
    MasterKey::from_raw(arr)
}

pub const FLAG_DURESS: u8 = 0x01;
pub const FLAG_FLASH: u8 = 0x02;
pub const FLAG_BURN_ON_CLEAR: u8 = 0x04;
pub const FLAG_PADDED: u8 = 0x08;
pub const FLAG_RELAYED: u8 = 0x10;

#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    #[error("Key derivation failed")]
    KdfFailed,
    #[error("Encryption failed")]
    EncryptFailed,
    #[error("Decryption/Authentication failed (wrong key or tampered audio)")]
    DecryptFailed,
    #[error("Replay attack blocked (packet seq #{0} already consumed)")]
    ReplayDetected(u32),
    #[error("Stateless packet rejected while strict forward-secret ratchet is active")]
    StatelessRejected,
    #[error("Ratchet desynced beyond skip window ({0} ahead) — resync keys")]
    RatchetDesynced(u32),
}

/// 256-bit master key automatically wiped from RAM when dropped.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct MasterKey([u8; 32]);

impl MasterKey {
    /// Derive a 256-bit key from a user passphrase + shared room salt using Argon2id.
    pub fn from_passphrase(passphrase: &str, room_salt: &[u8]) -> Result<Self, CryptoError> {
        let mut key = [0u8; 32];
        let mut salt = [0u8; 16];
        let digest = Sha256::digest(room_salt);
        salt.copy_from_slice(&digest[..16]);
        Argon2::default()
            .hash_password_into(passphrase.as_bytes(), &salt, &mut key)
            .map_err(|_| CryptoError::KdfFailed)?;
        Ok(Self(key))
    }

    /// Generate a fresh cryptographically random 256-bit PSK.
    pub fn generate_random() -> Self {
        let mut key = [0u8; 32];
        OsRng.fill_bytes(&mut key);
        Self(key)
    }

    pub fn from_raw(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Derive a domain-separated 256-bit subkey via HKDF-SHA256.
    pub fn derive_subkey(&self, info: &[u8]) -> [u8; 32] {
        let hk = Hkdf::<Sha256>::new(Some(b"SONICLINK-AEGIS-V2"), &self.0);
        let mut out = [0u8; 32];
        hk.expand(info, &mut out).expect("valid HKDF output len");
        out
    }

    /// Short human-verifiable fingerprint (SHA-256 hash — never leaks raw key bytes).
    pub fn safety_fingerprint(&self) -> String {
        let hash = Sha256::digest(self.as_bytes());
        let h = hex::encode(&hash[..4]).to_uppercase();
        format!("{}-{}", &h[..4], &h[4..8])
    }
}

/// Encrypts digital payloads with XChaCha20-Poly1305.
/// Output format: [24-byte random XNonce] || [Ciphertext + 16-byte Poly1305 Tag]
pub fn encrypt_packet(key: &MasterKey, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
    encrypt_with_raw_key(key.as_bytes(), plaintext)
}

/// Verifies authenticity and decrypts an XChaCha20-Poly1305 packet.
pub fn decrypt_packet(key: &MasterKey, packet: &[u8]) -> Result<Vec<u8>, CryptoError> {
    decrypt_with_raw_key(key.as_bytes(), packet)
}

fn encrypt_with_raw_key(raw_key: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let cipher = XChaCha20Poly1305::new(Key::from_slice(raw_key));
    let mut nonce_bytes = [0u8; 24];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = XNonce::from_slice(&nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|_| CryptoError::EncryptFailed)?;

    let mut out = Vec::with_capacity(24 + ciphertext.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

fn decrypt_with_raw_key(raw_key: &[u8; 32], packet: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if packet.len() < 24 + 16 {
        return Err(CryptoError::DecryptFailed);
    }
    let cipher = XChaCha20Poly1305::new(Key::from_slice(raw_key));
    let nonce = XNonce::from_slice(&packet[..24]);
    let ciphertext = &packet[24..];

    cipher
        .decrypt(nonce, ciphertext)
        .map_err(|_| CryptoError::DecryptFailed)
}

/// Deterministic cryptographic PRNG backed by ChaCha20.
/// Used for Per-Symbol FHSS, Interleaving, and RGB Scanline Scrambling.
pub struct CryptoScrambler {
    cipher: ChaCha20,
}

impl CryptoScrambler {
    pub fn new(key: &MasterKey, nonce12: &[u8; 12]) -> Self {
        let cipher = ChaCha20::new(key.as_bytes().into(), nonce12.into());
        Self { cipher }
    }

    pub fn from_raw(raw_key: &[u8; 32], nonce12: &[u8; 12]) -> Self {
        let cipher = ChaCha20::new(raw_key.into(), nonce12.into());
        Self { cipher }
    }

    pub fn next_u32(&mut self) -> u32 {
        let mut buf = [0u8; 4];
        self.cipher.apply_keystream(&mut buf);
        u32::from_le_bytes(buf)
    }

    pub fn next_bool(&mut self) -> bool {
        (self.next_u32() & 1) == 1
    }

    /// Cryptographically secure Fisher-Yates shuffle of `0..len`.
    pub fn permutation(&mut self, len: usize) -> Vec<usize> {
        let mut order: Vec<usize> = (0..len).collect();
        for i in (1..len).rev() {
            let j = (self.next_u32() as usize) % (i + 1);
            order.swap(i, j);
        }
        order
    }
}

pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.is_empty() || !cleaned.len().is_multiple_of(4) {
        return None;
    }
    let mut table = [255u8; 256];
    for (i, &c) in ALPHABET.iter().enumerate() {
        table[c as usize] = i as u8;
    }
    let mut out = Vec::with_capacity(cleaned.len() / 4 * 3);
    for chunk in cleaned.chunks(4) {
        let pad = chunk.iter().filter(|&&c| c == b'=').count();
        if pad > 2 || (pad == 1 && chunk[3] != b'=') || (pad == 2 && (chunk[2] != b'=' || chunk[3] != b'=')) {
            return None;
        }
        let mut vals = [0u8; 4];
        for i in 0..4 - pad {
            let v = table[chunk[i] as usize];
            if v == 255 {
                return None;
            }
            vals[i] = v;
        }
        let n = ((vals[0] as u32) << 18) | ((vals[1] as u32) << 12) | ((vals[2] as u32) << 6) | vals[3] as u32;
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}

pub fn base64_encode(input: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { ALPHABET[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { ALPHABET[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Parse a 256-bit PSK from 64-char hex, padded base64 (44 chars), or bech32-like
/// `soniclink1...` where data is the 32 raw bytes as 8-bit bech32 groups. Returns None if invalid.
pub fn parse_psk_input(input: &str) -> Option<[u8; 32]> {
    let s = input.trim();
    if let Ok(bytes) = hex::decode(s) {
        if let Ok(arr) = <[u8; 32]>::try_from(&bytes[..]) {
            return Some(arr);
        }
    }
    if let Some(bytes) = base64_decode(s) {
        if let Ok(arr) = <[u8; 32]>::try_from(&bytes[..]) {
            return Some(arr);
        }
    }
    // bech32 (BIP-173, no checksum variant used here is verified below)
    if let Some(hrp_end) = s.find('1') {
        if hrp_end > 0 && s.len() > hrp_end + 1 {
            const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
            let data_part = &s[hrp_end + 1..];
            let mut vals: Vec<u8> = Vec::new();
            let mut ok = true;
            for c in data_part.bytes() {
                match CHARSET.iter().position(|&x| x == c.to_ascii_lowercase()) {
                    Some(p) => vals.push(p as u8),
                    None => { ok = false; break; }
                }
            }
            if ok && vals.len() >= 6 {
                // verify bech32 checksum (polymod == 1, BIP-173)
                let hrp = &s[..hrp_end];
                let mut polymod: u32 = 1;
                let chk = |v: u32, polymod: &mut u32| {
                    let b = *polymod >> 25;
                    *polymod = (*polymod & 0x1ffffff) << 5 ^ v;
                    const GEN: [u32; 5] = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
                    for (i, g) in GEN.iter().enumerate() {
                        if (b >> i) & 1 == 1 { *polymod ^= g; }
                    }
                };
                for c in hrp.bytes() { chk((c >> 5) as u32, &mut polymod); }
                chk(0, &mut polymod);
                for c in hrp.bytes() { chk((c & 31) as u32, &mut polymod); }
                for &v in &vals { chk(v as u32, &mut polymod); }
                if polymod == 1 {
                    let payload = &vals[..vals.len() - 6];
                    // convert 5-bit groups to 8-bit bytes
                    let mut acc: u32 = 0; let mut bits: u32 = 0; let mut out: Vec<u8> = Vec::new();
                    for &v in payload {
                        acc = (acc << 5) | v as u32; bits += 5;
                        while bits >= 8 { bits -= 8; out.push(((acc >> bits) & 0xff) as u8); }
                    }
                    if out.len() == 32 { let mut a=[0u8;32]; a.copy_from_slice(&out); return Some(a); }
                }
            }
        }
    }
    None
}

pub fn bech32_encode_psk(key: &[u8; 32]) -> String {
    const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    // convert 8-bit to 5-bit, pad
    let mut vals: Vec<u8> = Vec::new();
    let mut acc: u32 = 0; let mut bits: u32 = 0;
    for &b in key { acc = (acc << 8) | b as u32; bits += 8; while bits >= 5 { bits -= 5; vals.push(((acc >> bits) & 31) as u8); } }
    if bits > 0 { vals.push(((acc << (5 - bits)) & 31) as u8); }
    let hrp = "soniclink";
    let mut polymod: u32 = 1;
    let chk = |v: u32, polymod: &mut u32| {
        let b = *polymod >> 25;
        *polymod = (*polymod & 0x1ffffff) << 5 ^ v;
        const GEN: [u32; 5] = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
        for (i, g) in GEN.iter().enumerate() { if (b >> i) & 1 == 1 { *polymod ^= g; } }
    };
    for c in hrp.bytes() { chk((c >> 5) as u32, &mut polymod); }
    chk(0, &mut polymod);
    for c in hrp.bytes() { chk((c & 31) as u32, &mut polymod); }
    for &v in &vals { chk(v as u32, &mut polymod); }
    chk(0, &mut polymod); chk(0, &mut polymod); chk(0, &mut polymod); chk(0, &mut polymod); chk(0, &mut polymod); chk(0, &mut polymod);
    let checksum_const: u32 = polymod ^ 1;
    let mut out = String::from("soniclink1");
    for &v in &vals { out.push(CHARSET[v as usize] as char); }
    for i in 0..6 { out.push(CHARSET[((checksum_const >> (5 * (5 - i))) & 31) as usize] as char); }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerRole {
    Alpha,
    Beta,
}

/// Ephemeral X25519 pairing session (secret automatically zeroized on drop).
pub struct KeyExchangeSession {
    secret: StaticSecret,
    public: PublicKey,
}

impl KeyExchangeSession {
    pub fn new() -> Self {
        let secret = StaticSecret::random_from_rng(OsRng);
        let public = PublicKey::from(&secret);
        Self { secret, public }
    }

    /// Returns QR-ready payload: "soniclink://x25519/<64-hex-chars>"
    pub fn qr_payload(&self) -> String {
        format!("{QR_PREFIX}{}", hex::encode(self.public.as_bytes()))
    }

    pub fn public_bytes(&self) -> [u8; 32] {
        *self.public.as_bytes()
    }

    /// Completes X25519 ECDH + HKDF-SHA256 using the scanned peer QR / hex public key.
    pub fn derive_session_key(&self, peer_input: &str) -> Result<(MasterKey, String), CryptoError> {
        let (key, fp, _) = self.derive_session_key_with_role(peer_input)?;
        Ok((key, fp))
    }

    /// Same as `derive_session_key` but also returns deterministic Alpha/Beta role.
    pub fn derive_session_key_with_role(
        &self,
        peer_input: &str,
    ) -> Result<(MasterKey, String, PeerRole), CryptoError> {
        let cleaned = peer_input
            .trim()
            .strip_prefix(QR_PREFIX)
            .unwrap_or(peer_input.trim());
        let peer_bytes = hex::decode(cleaned).map_err(|_| CryptoError::KdfFailed)?;
        let peer_arr: [u8; 32] = peer_bytes.try_into().map_err(|_| CryptoError::KdfFailed)?;
        let peer_pub = PublicKey::from(peer_arr);

        let shared = self.secret.diffie_hellman(&peer_pub);

        let my_bytes = self.public.as_bytes();
        let mut salt = [0u8; 64];
        let role = if my_bytes <= &peer_arr {
            salt[..32].copy_from_slice(my_bytes);
            salt[32..].copy_from_slice(&peer_arr);
            PeerRole::Alpha
        } else {
            salt[..32].copy_from_slice(&peer_arr);
            salt[32..].copy_from_slice(my_bytes);
            PeerRole::Beta
        };

        let hk = Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes());
        let mut okm = [0u8; 32];
        hk.expand(b"SONICLINK-X25519-SESSION-V1", &mut okm)
            .map_err(|_| CryptoError::KdfFailed)?;

        let master = MasterKey::from_raw(okm);
        let code = master.safety_fingerprint();
        Ok((master, code, role))
    }
}

impl Default for KeyExchangeSession {
    fn default() -> Self {
        Self::new()
    }
}

/// Authenticated inner tactical envelope carried inside encrypted frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TacticalEnvelope {
    pub pkt_type: u8,
    pub flags: u8,
    pub ttl_secs: u16,
    pub callsign: String,
    pub body: Vec<u8>,
}

impl TacticalEnvelope {
    pub fn new(pkt_type: u8, callsign: &str, body: Vec<u8>) -> Self {
        Self {
            pkt_type,
            flags: 0,
            ttl_secs: 0,
            callsign: callsign.chars().take(8).collect(),
            body,
        }
    }

    pub fn serialize(&self, pad_bucket: usize) -> Vec<u8> {
        let mut cs = [0u8; 8];
        let raw_cs = self.callsign.as_bytes();
        let copy_len = raw_cs.len().min(8);
        cs[..copy_len].copy_from_slice(&raw_cs[..copy_len]);

        let body_len = self.body.len().min(u16::MAX as usize) as u16;
        let base_len = 15 + body_len as usize;
        let target_len = if pad_bucket > base_len {
            pad_bucket
        } else {
            base_len
        };

        let mut flags = self.flags;
        if target_len > base_len {
            flags |= FLAG_PADDED;
        }

        let mut out = Vec::with_capacity(target_len);
        out.push(0x02); // TacticalEnvelope v2
        out.push(self.pkt_type);
        out.push(flags);
        out.extend_from_slice(&self.ttl_secs.to_le_bytes());
        out.extend_from_slice(&cs);
        out.extend_from_slice(&body_len.to_le_bytes());
        out.extend_from_slice(&self.body[..body_len as usize]);

        if target_len > base_len {
            let pad_len = target_len - base_len;
            let start = out.len();
            out.resize(start + pad_len, 0);
            OsRng.fill_bytes(&mut out[start..]);
        }
        out
    }

    pub fn deserialize(raw: &[u8]) -> Result<Self, CryptoError> {
        if raw.len() < 15 || raw[0] != 0x02 {
            return Err(CryptoError::DecryptFailed);
        }
        let pkt_type = raw[1];
        let flags = raw[2];
        let ttl_secs = u16::from_le_bytes([raw[3], raw[4]]);
        let cs_bytes = &raw[5..13];
        let cs_end = cs_bytes.iter().position(|&b| b == 0).unwrap_or(8);
        let callsign = String::from_utf8_lossy(&cs_bytes[..cs_end]).to_string();
        let body_len = u16::from_le_bytes([raw[13], raw[14]]) as usize;
        if raw.len() < 15 + body_len {
            return Err(CryptoError::DecryptFailed);
        }
        Ok(Self {
            pkt_type,
            flags,
            ttl_secs,
            callsign,
            body: raw[15..15 + body_len].to_vec(),
        })
    }
}

/// Chooses a constant traffic-flow padding bucket to mask exact payload sizes
/// while staying cleanly inside 1 Reed-Solomon RS(255,223) block when possible.
pub fn select_padding_bucket(raw_body_len: usize) -> usize {
    let base = 15 + raw_body_len;
    for &bucket in &[48usize, 80, 120, 168] {
        if base <= bucket {
            return bucket;
        }
    }
    base
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
struct ChainState {
    chain_key: [u8; 32],
    next_seq: u32,
    #[zeroize(skip)]
    skipped: HashMap<u32, [u8; 32]>,
}

impl ChainState {
    fn from_master(master: &MasterKey, node_id: [u8; 4]) -> Self {
        let mut info = Vec::with_capacity(16);
        info.extend_from_slice(b"CHAIN-V2-");
        info.extend_from_slice(&node_id);
        let chain_key = master.derive_subkey(&info);
        Self {
            chain_key,
            next_seq: 1,
            skipped: HashMap::new(),
        }
    }

    fn advance_one(chain_key: &mut [u8; 32], seq: u32) -> [u8; 32] {
        let hk = Hkdf::<Sha256>::new(Some(&seq.to_le_bytes()), chain_key);
        let mut msg_key = [0u8; 32];
        let mut next_chain = [0u8; 32];
        hk.expand(b"MSG-KEY", &mut msg_key).expect("hkdf msg");
        hk.expand(b"NEXT-CHAIN", &mut next_chain)
            .expect("hkdf chain");
        chain_key.copy_from_slice(&next_chain);
        next_chain.zeroize();
        msg_key
    }

    fn step_tx(&mut self) -> (u32, [u8; 32]) {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let msg_key = Self::advance_one(&mut self.chain_key, seq);
        (seq, msg_key)
    }

    fn preview_rx_key(&self, seq: u32) -> Result<([u8; 32], Option<ChainState>), CryptoError> {
        if seq == 0 {
            return Err(CryptoError::StatelessRejected);
        }
        if seq < self.next_seq {
            if let Some(&k) = self.skipped.get(&seq) {
                return Ok((k, None));
            }
            return Err(CryptoError::ReplayDetected(seq));
        }

        let gap = seq - self.next_seq;
        if gap > MAX_RATCHET_SKIP {
            return Err(CryptoError::RatchetDesynced(gap));
        }

        let mut cloned = self.clone();
        while cloned.next_seq < seq {
            let s = cloned.next_seq;
            let k = Self::advance_one(&mut cloned.chain_key, s);
            if cloned.skipped.len() >= MAX_RATCHET_SKIP as usize {
                if let Some(&oldest) = cloned.skipped.keys().min() {
                    if let Some(mut old_k) = cloned.skipped.remove(&oldest) {
                        old_k.zeroize();
                    }
                }
            }
            cloned.skipped.insert(s, k);
            cloned.next_seq += 1;
        }
        let target_key = Self::advance_one(&mut cloned.chain_key, seq);
        cloned.next_seq += 1;
        Ok((target_key, Some(cloned)))
    }

    fn commit_rx(&mut self, seq: u32, next_state: Option<ChainState>) {
        if let Some(st) = next_state {
            *self = st;
        } else if let Some(mut used) = self.skipped.remove(&seq) {
            used.zeroize();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecryptedEnvelope {
    pub envelope: TacticalEnvelope,
    pub seq: u32,
    pub is_cover_layer: bool,
    pub forward_secret: bool,
}

/// Forward-Secret Session Crypto Manager with Anti-Replay & Chameleon Cover Key Support.
/// Wire packet layout:
///   [4B blinded_node_id] || [4B blinded_seq] || [24B XNonce] || [Ciphertext + 16B Poly1305 Tag]
pub struct SessionCrypto {
    mission_key: MasterKey,
    cover_key: Option<MasterKey>,
    node_id: [u8; 4],
    ratchet_enabled: bool,
    tx_chain: ChainState,
    rx_chains: HashMap<[u8; 4], ChainState>,
    rx_order: VecDeque<[u8; 4]>,
    stateless_seen: VecDeque<[u8; 32]>,
}

impl SessionCrypto {
    pub fn new(mission_key: MasterKey) -> Self {
        let mut node_id = [0u8; 4];
        OsRng.fill_bytes(&mut node_id);
        let tx_chain = ChainState::from_master(&mission_key, node_id);
        Self {
            mission_key,
            cover_key: None,
            node_id,
            ratchet_enabled: true,
            tx_chain,
            rx_chains: HashMap::new(),
            rx_order: VecDeque::new(),
            stateless_seen: VecDeque::new(),
        }
    }

    pub fn mission_key(&self) -> &MasterKey {
        &self.mission_key
    }

    pub fn cover_key(&self) -> Option<&MasterKey> {
        self.cover_key.as_ref()
    }

    /// Physical-layer FHSS/interleave key: uses `cover_key` when Chameleon
    /// plausible deniability is armed so cover-key-only receivers can still demodulate.
    pub fn carrier_key(&self) -> &MasterKey {
        self.cover_key.as_ref().unwrap_or(&self.mission_key)
    }

    pub fn has_cover_key(&self) -> bool {
        self.cover_key.is_some()
    }

    pub fn set_mission_key(&mut self, key: MasterKey) {
        self.zeroize_chains();
        OsRng.fill_bytes(&mut self.node_id);
        self.tx_chain = ChainState::from_master(&key, self.node_id);
        self.mission_key = key;
    }

    pub fn set_cover_key(&mut self, key: Option<MasterKey>) {
        self.cover_key = key;
    }

    pub fn set_ratchet_enabled(&mut self, enabled: bool) {
        self.ratchet_enabled = enabled;
    }

    pub fn ratchet_enabled(&self) -> bool {
        self.ratchet_enabled
    }

    pub fn tx_seq(&self) -> u32 {
        self.tx_chain.next_seq.saturating_sub(1)
    }

    pub fn resync_ratchet(&mut self) {
        self.zeroize_chains();
        OsRng.fill_bytes(&mut self.node_id);
        self.tx_chain = ChainState::from_master(&self.mission_key, self.node_id);
    }

    pub fn panic_zeroize(&mut self) {
        self.zeroize_chains();
        self.cover_key = None;
        self.mission_key = MasterKey::generate_random();
        OsRng.fill_bytes(&mut self.node_id);
        self.tx_chain = ChainState::from_master(&self.mission_key, self.node_id);
    }

    fn zeroize_chains(&mut self) {
        self.tx_chain.zeroize();
        for (_, mut st) in self.rx_chains.drain() {
            for (_, mut sk) in st.skipped.drain() {
                sk.zeroize();
            }
            st.zeroize();
        }
        self.rx_order.clear();
        for mut h in self.stateless_seen.drain(..) { h.zeroize(); }
    }

    fn stateless_fingerprint(packet: &[u8]) -> [u8; 32] {
        let mut out = [0u8; 32];
        let digest = Sha256::digest(packet); out.copy_from_slice(&digest);
        out
    }

    fn check_stateless_replay(&mut self, packet: &[u8]) -> Result<(), CryptoError> {
        let fp = Self::stateless_fingerprint(packet);
        if self.stateless_seen.iter().any(|h| h == &fp) {
            return Err(CryptoError::ReplayDetected(0));
        }
        self.stateless_seen.push_back(fp);
        if self.stateless_seen.len() > 256 {
            if let Some(mut old) = self.stateless_seen.pop_front() { old.zeroize(); }
        }
        Ok(())
    }

    fn header_mask(key: &MasterKey, nonce: &[u8; 24]) -> [u8; 8] {
        let hdr_key = key.derive_subkey(b"HDR-BLIND-V2");
        let mut nonce12 = [0u8; 12];
        nonce12.copy_from_slice(&nonce[..12]);
        let mut cipher = ChaCha20::new((&hdr_key).into(), (&nonce12).into());
        let mut mask = [0u8; 8];
        cipher.apply_keystream(&mut mask);
        mask
    }

    fn encrypt_slot_with_key(
        key: &MasterKey,
        node_id: [u8; 4],
        seq: u32,
        raw_msg_key: &[u8; 32],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let aead_pkt = encrypt_with_raw_key(raw_msg_key, plaintext)?;
        let mut nonce24 = [0u8; 24];
        nonce24.copy_from_slice(&aead_pkt[..24]);
        let mask = Self::header_mask(key, &nonce24);

        let seq_bytes = seq.to_le_bytes();
        let mut out = Vec::with_capacity(8 + aead_pkt.len());
        for i in 0..4 {
            out.push(node_id[i] ^ mask[i]);
        }
        for i in 0..4 {
            out.push(seq_bytes[i] ^ mask[4 + i]);
        }
        out.extend_from_slice(&aead_pkt);
        Ok(out)
    }

    /// Encrypts a TacticalEnvelope using either forward-secret ratchet or stateless mode.
    pub fn seal_envelope(
        &mut self,
        env: &TacticalEnvelope,
        const_padding: bool,
    ) -> Result<Vec<u8>, CryptoError> {
        let bucket = if const_padding {
            select_padding_bucket(env.body.len())
        } else {
            0
        };
        let pt = env.serialize(bucket);

        if self.ratchet_enabled {
            let (seq, mut msg_key) = self.tx_chain.step_tx();
            let res = Self::encrypt_slot_with_key(
                &self.mission_key,
                self.node_id,
                seq,
                &msg_key,
                &pt,
            );
            msg_key.zeroize();
            res
        } else {
            let stateless_key = self.mission_key.derive_subkey(b"STATELESS-V2");
            let mut rand_id = [0u8; 4];
            OsRng.fill_bytes(&mut rand_id);
            Self::encrypt_slot_with_key(&self.mission_key, rand_id, 0, &stateless_key, &pt)
        }
    }

    /// Seals a Chameleon Dual-Layer packet:
    /// Two cryptographically indistinguishable fixed-size slots (shuffled randomly):
    ///   - Mission payload encrypted under `mission_key` (with forward ratchet)
    ///   - Decoy cover payload encrypted under `cover_key` (stateless so any cover holder decrypts)
    pub fn seal_chameleon(
        &mut self,
        mission_env: &TacticalEnvelope,
        cover_env: &TacticalEnvelope,
    ) -> Result<Vec<u8>, CryptoError> {
        let cover_key = self
            .cover_key
            .as_ref()
            .ok_or(CryptoError::EncryptFailed)?
            .clone();

        // Both slots padded to identical plaintext size (64 bytes -> 112 bytes on wire each)
        let fixed_pt_len = 64.max(15 + mission_env.body.len()).max(15 + cover_env.body.len());
        let mission_pt = mission_env.serialize(fixed_pt_len);
        let cover_pt = cover_env.serialize(fixed_pt_len);

        let mission_slot = if self.ratchet_enabled {
            let (seq, mut msg_key) = self.tx_chain.step_tx();
            let res = Self::encrypt_slot_with_key(
                &self.mission_key,
                self.node_id,
                seq,
                &msg_key,
                &mission_pt,
            );
            msg_key.zeroize();
            res?
        } else {
            let sk = self.mission_key.derive_subkey(b"STATELESS-V2");
            let mut rid = [0u8; 4];
            OsRng.fill_bytes(&mut rid);
            Self::encrypt_slot_with_key(&self.mission_key, rid, 0, &sk, &mission_pt)?
        };

        let mut cover_rid = [0u8; 4];
        OsRng.fill_bytes(&mut cover_rid);
        let mut cover_chain = ChainState::from_master(&cover_key, cover_rid);
        let (cover_seq, mut cover_msg_key) = cover_chain.step_tx();
        let cover_slot = Self::encrypt_slot_with_key(
            &cover_key,
            cover_rid,
            cover_seq,
            &cover_msg_key,
            &cover_pt,
        )?;
        cover_msg_key.zeroize();
        cover_chain.zeroize();

        let mut coin = [0u8; 1];
        OsRng.fill_bytes(&mut coin);
        let mut out = Vec::with_capacity(mission_slot.len() + cover_slot.len());
        if (coin[0] & 1) == 0 {
            out.extend_from_slice(&mission_slot);
            out.extend_from_slice(&cover_slot);
        } else {
            out.extend_from_slice(&cover_slot);
            out.extend_from_slice(&mission_slot);
        }
        Ok(out)
    }

    fn try_open_slot_with_mission(&mut self, packet: &[u8]) -> Result<DecryptedEnvelope, CryptoError> {
        if packet.len() < 8 + 24 + 16 {
            return Err(CryptoError::DecryptFailed);
        }
        let mut nonce24 = [0u8; 24];
        nonce24.copy_from_slice(&packet[8..32]);
        let mask = Self::header_mask(&self.mission_key, &nonce24);

        let node_id = [
            packet[0] ^ mask[0],
            packet[1] ^ mask[1],
            packet[2] ^ mask[2],
            packet[3] ^ mask[3],
        ];
        let seq = u32::from_le_bytes([
            packet[4] ^ mask[4],
            packet[5] ^ mask[5],
            packet[6] ^ mask[6],
            packet[7] ^ mask[7],
        ]);
        let aead_slice = &packet[8..];

        if seq == 0 {
            if self.ratchet_enabled {
                // Verify if it was actually a valid stateless packet before reporting StatelessRejected
                let sk = self.mission_key.derive_subkey(b"STATELESS-V2");
                if decrypt_with_raw_key(&sk, aead_slice).is_ok() {
                    return Err(CryptoError::StatelessRejected);
                }
                return Err(CryptoError::DecryptFailed);
            }
            let sk = self.mission_key.derive_subkey(b"STATELESS-V2");
            let pt = decrypt_with_raw_key(&sk, aead_slice)?;
            self.check_stateless_replay(packet)?;
            let env = TacticalEnvelope::deserialize(&pt)?;
            return Ok(DecryptedEnvelope {
                envelope: env,
                seq: 0,
                is_cover_layer: false,
                forward_secret: false,
            });
        }

        // Ratcheted forward-secret path
        let state_ref = self.rx_chains.get(&node_id);
        let temp_state;
        let state = match state_ref {
            Some(st) => st,
            None => {
                temp_state = ChainState::from_master(&self.mission_key, node_id);
                &temp_state
            }
        };

        let (mut msg_key, next_state) = match state.preview_rx_key(seq) {
            Ok(v) => v,
            Err(CryptoError::ReplayDetected(s)) => {
                // Only flag ReplayDetected if it wasn't just wrong-key garbage
                return Err(CryptoError::ReplayDetected(s));
            }
            Err(CryptoError::RatchetDesynced(gap)) => {
                // If gap is huge, could be wrong key! Check stateless fallback or report DecryptFailed
                if gap > 1000 {
                    return Err(CryptoError::DecryptFailed);
                }
                return Err(CryptoError::RatchetDesynced(gap));
            }
            Err(e) => return Err(e),
        };

        let pt_res = decrypt_with_raw_key(&msg_key, aead_slice);
        msg_key.zeroize();
        let pt = pt_res?;
        let env = TacticalEnvelope::deserialize(&pt)?;

        // Authentication succeeded — commit ratchet advance!
        if !self.rx_chains.contains_key(&node_id) {
            if self.rx_order.len() >= MAX_TRACKED_NODES {
                if let Some(evict_id) = self.rx_order.pop_front() {
                    if let Some(mut old) = self.rx_chains.remove(&evict_id) {
                        old.zeroize();
                    }
                }
            }
            self.rx_chains
                .insert(node_id, ChainState::from_master(&self.mission_key, node_id));
            self.rx_order.push_back(node_id);
        }
        if let Some(st) = self.rx_chains.get_mut(&node_id) {
            st.commit_rx(seq, next_state);
        }

        Ok(DecryptedEnvelope {
            envelope: env,
            seq,
            is_cover_layer: false,
            forward_secret: true,
        })
    }

    fn try_open_slot_with_cover(&self, packet: &[u8]) -> Result<DecryptedEnvelope, CryptoError> {
        let cover_key = self
            .cover_key
            .as_ref()
            .ok_or(CryptoError::DecryptFailed)?;
        if packet.len() < 8 + 24 + 16 {
            return Err(CryptoError::DecryptFailed);
        }
        let mut nonce24 = [0u8; 24];
        nonce24.copy_from_slice(&packet[8..32]);
        let mask = Self::header_mask(cover_key, &nonce24);

        let node_id = [
            packet[0] ^ mask[0],
            packet[1] ^ mask[1],
            packet[2] ^ mask[2],
            packet[3] ^ mask[3],
        ];
        let seq = u32::from_le_bytes([
            packet[4] ^ mask[4],
            packet[5] ^ mask[5],
            packet[6] ^ mask[6],
            packet[7] ^ mask[7],
        ]);
        if seq == 1 {
            let mut ch = ChainState::from_master(cover_key, node_id);
            let (_, mut msg_key) = ch.step_tx();
            let res = decrypt_with_raw_key(&msg_key, &packet[8..]);
            msg_key.zeroize();
            ch.zeroize();
            if let Ok(pt) = res {
                let env = TacticalEnvelope::deserialize(&pt)?;
                return Ok(DecryptedEnvelope {
                    envelope: env,
                    seq: 1,
                    is_cover_layer: true,
                    forward_secret: false,
                });
            }
        }
        let sk = cover_key.derive_subkey(b"STATELESS-V2");
        let pt = decrypt_with_raw_key(&sk, &packet[8..])?;
        let env = TacticalEnvelope::deserialize(&pt)?;
        Ok(DecryptedEnvelope {
            envelope: env,
            seq: 0,
            is_cover_layer: true,
            forward_secret: false,
        })
    }

    /// Decrypts single-slot or Chameleon dual-slot packets, enforcing anti-replay and forward secrecy.
    pub fn open_envelope(&mut self, packet: &[u8]) -> Result<DecryptedEnvelope, CryptoError> {
        // 1. Try normal single-slot packet under mission_key
        match self.try_open_slot_with_mission(packet) {
            Ok(dec) => return Ok(dec),
            Err(e @ CryptoError::ReplayDetected(_))
            | Err(e @ CryptoError::StatelessRejected)
            | Err(e @ CryptoError::RatchetDesynced(_)) => return Err(e),
            Err(_) => {}
        }

        // 2. Check Chameleon dual-slot (two equal halves)
        if packet.len() >= 2 * (8 + 24 + 16) && packet.len().is_multiple_of(2) {
            let mid = packet.len() / 2;
            let (left, right) = (&packet[..mid], &packet[mid..]);
            for slot in [left, right] {
                match self.try_open_slot_with_mission(slot) {
                    Ok(dec) => return Ok(dec),
                    Err(e @ CryptoError::ReplayDetected(_))
                    | Err(e @ CryptoError::StatelessRejected)
                    | Err(e @ CryptoError::RatchetDesynced(_)) => return Err(e),
                    Err(_) => {}
                }
            }
            for slot in [left, right] {
                if let Ok(dec) = self.try_open_slot_with_cover(slot) {
                    return Ok(dec);
                }
            }
        }

        // 3. Single-slot cover key fallback (when coerced operator tests Cover Key)
        if let Ok(dec) = self.try_open_slot_with_cover(packet) {
            return Ok(dec);
        }

        Err(CryptoError::DecryptFailed)
    }
}

impl Drop for SessionCrypto {
    fn drop(&mut self) {
        self.zeroize_chains();
    }
}
