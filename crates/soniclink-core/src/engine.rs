use crate::crypto::{

    bech32_encode_psk, decrypt_packet, encrypt_packet, pairing_bootstrap_key, parse_psk_input,

    KeyExchangeSession, MasterKey, SessionCrypto, TacticalEnvelope, FLAG_DURESS, FLAG_FLASH, FLAG_RELAYED,

    PKT_ACK, PKT_BEACON, PKT_DRAWING, PKT_FILE, PKT_GRID, PKT_RGB_NONCE, PKT_TEXT, PKT_X25519_PUB,

};

use crate::drawing::StrokePoint;

use crate::fec::{fec_encode, interleave_wire_bytes};

use crate::modem::{

    goertzel_power, keyed_sync_slots, modulate_fsk_v2, AudioBand, ModulationProfile, TxConfig,

};

use crate::rx::{DecodedPacket, FskReceiver, RgbSstvReceiver, RxTelemetry};

use crate::sstv_rgb::{modulate_encrypted_rgb_sstv, RGB_HEIGHT, RGB_WIDTH};

use crate::wav::{decode_wav, embed_ultrasonic_in_wav_carrier, encode_wav_pcm16};

use rand::{rngs::OsRng, RngCore};

use flate2::{write::ZlibEncoder, Compression};

use serde::Serialize;

use sha2::{Digest, Sha256};

use std::io::Write;



#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", content = "data")]
pub enum SonicEvent {

    Text {

        text: String,

        callsign: String,

        seq: u32,

        ttl_secs: u16,

        flags: u8,

        is_cover_layer: bool,

        forward_secret: bool,

        fec_repaired: usize,

        snr_db: f32,

    },

    Drawing {

        strokes: Vec<StrokePoint>,

        callsign: String,

        seq: u32,

    },

    Beacon {

        code: String,

        callsign: String,

        seq: u32,

        flags: u8,

        ttl_secs: u16,

    },

    FileDrop {

        filename: String,

        bytes: Vec<u8>,

        sha256_short: String,

        callsign: String,

        seq: u32,

        ttl_secs: u16,

        fec_repaired: usize,

    },

    GridPin {

        lat: f64,

        lon: f64,

        alt_m: f32,

        label: String,

        callsign: String,

        seq: u32,

        ttl_secs: u16,

        flags: u8,

    },

    DeliveryAck {

        acked_seq: u32,

        from_callsign: String,

        seq: u32,

    },

    PeerPubKey {

        qr_payload: String,

        callsign: String,

    },

    Status(String),

    Error(String),

}



#[derive(Clone, Debug, Serialize)]
pub struct DiagnosticItem {

    pub name: String,

    pub passed: bool,

    pub detail: String,

}



#[derive(Clone, Debug, Serialize)]
pub struct SelfTestReport {

    pub all_passed: bool,

    pub turbo_bps: f32,

    pub items: Vec<DiagnosticItem>,

}



/// One frequency-response sweep point (1 kHz to 20 kHz).
#[derive(Clone, Debug, Serialize)]
pub struct SweepPoint { pub hz: f32, pub db: f32 }



#[derive(Clone, Debug, Serialize)]
pub struct CalibrationReport {

    pub audible_snr_db: f32,

    pub ultrasonic_snr_db: f32,

    pub ultrasonic_supported: bool,

    pub recommended_band: String,

}



#[derive(Clone, Debug, Default, Serialize)]
pub struct SessionStats {

    pub frames_tx: u64,

    pub frames_rx: u64,

    pub fec_corrected_bytes: u64,

    pub replay_rejections: u64,

    pub snr_history: Vec<f32>,

    pub last_snr_db: f32,

}



#[derive(Clone, Debug, Serialize)]
pub struct SecurityAudit {

    pub fingerprint: String,

    pub callsign: String,

    pub ratchet_enabled: bool,

    pub tx_seq: u32,

    pub has_cover_key: bool,

    pub const_padding: bool,

    pub stealth_cloak: bool,

    pub band: AudioBand,

    pub profile: ModulationProfile,

    pub keyed_sync_hz: [f32; 4],

    pub stats: SessionStats,

}



/// Unified AEGIS Acoustic COMSEC Engine shared identically by Tauri Native and WASM PWA.
pub struct SonicEngine {

    sample_rate: u32,

    crypto: SessionCrypto,

    kx: Option<KeyExchangeSession>,

    pair_crypto: SessionCrypto,

    pair_rx: FskReceiver,

    tx_cfg: TxConfig,

    callsign: String,

    const_padding: bool,

    analog_mode: bool,

    fsk_rx: FskReceiver,

    rgb_rx: RgbSstvReceiver,

    stats: SessionStats,

    mesh_relay_enabled: bool,

    mesh_seen: std::collections::VecDeque<[u8; 32]>,

    mesh_relayed: std::collections::VecDeque<[u8; 32]>,

}



impl SonicEngine {

    pub fn new(sample_rate: u32) -> Self {

        let key = MasterKey::from_passphrase("SONICLINK-DEFAULT", b"TACTICAL-ROOM-01")

            .expect("default key");

        let tx_cfg = TxConfig::default();

        let fsk_rx = FskReceiver::with_profile(sample_rate, tx_cfg.band, tx_cfg.profile);

        let rgb_rx = RgbSstvReceiver::new(sample_rate, &key);

        let mut pair_crypto = SessionCrypto::new(pairing_bootstrap_key());

        pair_crypto.set_ratchet_enabled(false);

        let pair_rx = FskReceiver::with_profile(sample_rate, tx_cfg.band, tx_cfg.profile);

        Self {

            sample_rate,

            crypto: SessionCrypto::new(key),

            kx: None,

            pair_crypto,

            pair_rx,

            tx_cfg,

            callsign: "VIPER-01".into(),

            const_padding: true,

            analog_mode: false,

            fsk_rx,

            rgb_rx,

            stats: SessionStats::default(),

            mesh_relay_enabled: false,

            mesh_seen: std::collections::VecDeque::new(),

            mesh_relayed: std::collections::VecDeque::new(),

        }

    }



    pub fn sample_rate(&self) -> u32 {

        self.sample_rate

    }



    pub fn set_rx_sample_rate(&mut self, sr: u32) {

        self.fsk_rx = FskReceiver::with_profile(sr, self.tx_cfg.band, self.tx_cfg.profile);

        self.pair_rx = FskReceiver::with_profile(sr, self.tx_cfg.band, self.tx_cfg.profile);

        self.rgb_rx = RgbSstvReceiver::new(sr, self.crypto.mission_key());

    }



    pub fn set_callsign(&mut self, callsign: &str) {

        let clean: String = callsign.trim().chars().take(8).collect();

        self.callsign = if clean.is_empty() {

            "ANON".into()

        } else {

            clean

        };

    }



    pub fn set_passphrase(&mut self, passphrase: &str, salt: &str) -> Result<String, String> {

        let k = MasterKey::from_passphrase(passphrase, salt.as_bytes()).map_err(|e| e.to_string())?;

        let fp = k.safety_fingerprint();

        self.crypto.set_mission_key(k.clone());

        self.rgb_rx = RgbSstvReceiver::new(self.sample_rate, &k);

        self.fsk_rx.reset_sync();

        Ok(fp)

    }



    pub fn generate_psk(&mut self) -> String {

        let k = MasterKey::generate_random();

        let hex_key = hex::encode(k.as_bytes());

        self.crypto.set_mission_key(k.clone());

        self.rgb_rx = RgbSstvReceiver::new(self.sample_rate, &k);

        self.fsk_rx.reset_sync();

        hex_key

    }



    pub fn import_psk(&mut self, hex_key: &str) -> Result<String, String> {

        let arr = parse_psk_input(hex_key).ok_or_else(|| "Key must be 64 hex chars, 44-char base64, or bech32 soniclink1... (256-bit)".to_string())?;

        let k = MasterKey::from_raw(arr);

        let fp = k.safety_fingerprint();

        self.crypto.set_mission_key(k.clone());

        self.rgb_rx = RgbSstvReceiver::new(self.sample_rate, &k);

        self.fsk_rx.reset_sync();

        Ok(fp)

    }



    pub fn set_cover_passphrase(&mut self, passphrase: &str, salt: &str) -> Result<String, String> {

        if passphrase.trim().is_empty() {

            self.crypto.set_cover_key(None);

            return Ok("CLEARED".into());

        }

        let k = MasterKey::from_passphrase(passphrase, salt.as_bytes()).map_err(|e| e.to_string())?;

        let fp = k.safety_fingerprint();

        self.crypto.set_cover_key(Some(k));

        Ok(fp)

    }



    pub fn init_x25519(&mut self) -> String {

        let session = KeyExchangeSession::new();

        let qr = session.qr_payload();

        self.kx = Some(session);

        qr

    }



    pub fn complete_x25519(&mut self, peer_qr: &str) -> Result<String, String> {

        let session = self

            .kx

            .take()

            .ok_or_else(|| "Generate your X25519 QR first".to_string())?;

        let (k, fp) = session

            .derive_session_key(peer_qr)

            .map_err(|e| e.to_string())?;

        self.crypto.set_mission_key(k.clone());

        self.rgb_rx = RgbSstvReceiver::new(self.sample_rate, &k);

        self.fsk_rx.reset_sync();

        Ok(fp)

    }



    pub fn set_band(&mut self, ultrasonic: bool) {

        self.tx_cfg.band = if ultrasonic {

            AudioBand::Ultrasonic

        } else {

            AudioBand::Audible

        };

        self.fsk_rx.set_band(self.tx_cfg.band);

        self.pair_rx.set_band(self.tx_cfg.band);

    }



    pub fn set_profile(&mut self, turbo: bool) {

        self.tx_cfg.profile = if turbo {

            ModulationProfile::TurboDualBand

        } else {

            ModulationProfile::RobustSingleBand

        };

        self.fsk_rx.set_profile(self.tx_cfg.profile);

        self.pair_rx.set_profile(self.tx_cfg.profile);

    }



    pub fn set_stealth_cloak(&mut self, enabled: bool) {

        self.tx_cfg.stealth_cloak = enabled;

    }



    pub fn set_ratchet_enabled(&mut self, enabled: bool) {

        self.crypto.set_ratchet_enabled(enabled);

    }



    pub fn set_const_padding(&mut self, enabled: bool) {

        self.const_padding = enabled;

    }



    pub fn resync_ratchet(&mut self) {

        self.crypto.resync_ratchet();

        self.fsk_rx.reset_sync();

    }



    pub fn set_mesh_relay(&mut self, enabled: bool) { self.mesh_relay_enabled = enabled; }

    pub fn mesh_relay_enabled(&self) -> bool { self.mesh_relay_enabled }

    /// Content fingerprint seen-cache shared by relay TX and RX dedup (cap 256).
    pub fn record_content_seen(&mut self, text: &str) -> bool {

        let digest = Sha256::digest(text.as_bytes()); let mut fp = [0u8; 32]; fp.copy_from_slice(&digest);

        if self.mesh_seen.iter().any(|h| h == &fp) { return false; }

        self.mesh_seen.push_back(fp);

        if self.mesh_seen.len() > 256 { let _ = self.mesh_seen.pop_front(); }

        true

    }

    pub fn content_seen(&self, text: &str) -> bool {

        let digest = Sha256::digest(text.as_bytes());

        self.mesh_seen.iter().any(|h| h == digest.as_slice())

    }



    pub fn export_psk_bech32(&self) -> String { bech32_encode_psk(self.crypto.mission_key().as_bytes()) }



    /// Re-encodes a received text once as a relay hop (FLAG_RELAYED). Returns None if already relayed/seen.
    pub fn encode_relay_text(&mut self, text: &str, ttl_secs: u16, duress: bool, flash: bool, already_relayed: bool, sample_rate: u32) -> Result<Option<Vec<f32>>, String> {

        if already_relayed || !self.mesh_relay_enabled { return Ok(None); }

        let digest = Sha256::digest(text.as_bytes()); let mut fp = [0u8; 32]; fp.copy_from_slice(&digest);

        // RX already recorded this content in mesh_seen; relaying once is allowed.

        // A second relay of the same content is blocked by mesh_relayed (single hop).

        if self.mesh_relayed.iter().any(|h| h == &fp) { return Ok(None); }

        self.mesh_relayed.push_back(fp);

        if self.mesh_relayed.len() > 256 { let _ = self.mesh_relayed.pop_front(); }

        if !self.mesh_seen.iter().any(|h| h == &fp) { self.mesh_seen.push_back(fp); }

        let mut env = TacticalEnvelope::new(PKT_TEXT, &self.callsign, text.as_bytes().to_vec());

        env.ttl_secs = ttl_secs;

        env.flags = FLAG_RELAYED | if duress { FLAG_DURESS } else { 0 } | if flash { FLAG_FLASH } else { 0 };

        let encrypted = self.crypto.seal_envelope(&env, self.const_padding).map_err(|e| e.to_string())?;

        let (pcm, _) = self.modulate_encrypted_bytes(&encrypted, sample_rate)?;

        Ok(Some(pcm))

    }



    pub fn panic_zeroize(&mut self) -> String {

        self.stats = SessionStats::default();

        self.mesh_seen.clear();

        self.mesh_relayed.clear();

        self.mesh_relay_enabled = false;

        self.kx = None;

        self.crypto.panic_zeroize();

        self.rgb_rx = RgbSstvReceiver::new(self.sample_rate, self.crypto.mission_key());

        self.fsk_rx.reset_sync();

        self.crypto.mission_key().safety_fingerprint()

    }



    pub fn set_analog_mode(&mut self, enabled: bool) {

        self.analog_mode = enabled;

    }



    pub fn reset_rx(&mut self) {

        self.fsk_rx.reset_sync();

    }



    /// Clears only the content-dedup caches (mesh_seen / mesh_relayed).
    /// Used by capture-style WAV decodes (Sandbox verification) so repeated
    /// runs of identical text are not silently swallowed as mesh duplicates.
    /// Does not touch keys, ratchets, or encryption state.
    pub fn reset_dedup_cache(&mut self) {

        self.mesh_seen.clear();

        self.mesh_relayed.clear();

    }



    pub fn clear_rgb_canvas(&mut self) {

        self.rgb_rx.clear_canvas();

    }



    pub fn get_rgb_frame(&self) -> Vec<u8> {

        self.rgb_rx.canvas_rgb.clone()

    }



    pub fn rgb_row_progress(&self) -> usize {

        self.rgb_rx.current_row()

    }



    pub fn telemetry(&self) -> &RxTelemetry {

        self.fsk_rx.telemetry()

    }



    pub fn security_audit(&self) -> SecurityAudit {

        let carrier = self.crypto.carrier_key();

        let sync = keyed_sync_slots(carrier, self.tx_cfg.profile);

        let base = self.tx_cfg.band.base_freq(self.tx_cfg.profile);

        let step = self.tx_cfg.profile.spacing_hz();

        SecurityAudit {

            fingerprint: self.crypto.mission_key().safety_fingerprint(),

            callsign: self.callsign.clone(),

            ratchet_enabled: self.crypto.ratchet_enabled(),

            tx_seq: self.crypto.tx_seq(),

            has_cover_key: self.crypto.has_cover_key(),

            const_padding: self.const_padding,

            stealth_cloak: self.tx_cfg.stealth_cloak,

            band: self.tx_cfg.band,

            profile: self.tx_cfg.profile,

            keyed_sync_hz: [

                base + sync.start_a as f32 * step,

                base + sync.start_b as f32 * step,

                base + sync.end_a as f32 * step,

                base + sync.end_b as f32 * step,

            ],

            stats: self.stats.clone(),

        }

    }



    fn modulate_encrypted_bytes(

        &mut self,

        encrypted_bytes: &[u8],

        sample_rate: u32,

    ) -> Result<(Vec<f32>, usize), String> {

        let fec = fec_encode(encrypted_bytes).map_err(|e| e.to_string())?;

        let mut seed_buf = [0u8; 2];

        OsRng.fill_bytes(&mut seed_buf);

        let hop_seed = u16::from_le_bytes(seed_buf);

        let carrier = self.crypto.carrier_key();

        let wire = interleave_wire_bytes(&fec, carrier, hop_seed);

        let wire_len = wire.len();

        let pcm = modulate_fsk_v2(&wire, carrier, hop_seed, self.tx_cfg, sample_rate);

        self.stats.frames_tx += 1;

        Ok((pcm, wire_len))

    }



    pub fn encode_text_tactical(

        &mut self,

        text: &str,

        ttl_secs: u16,

        duress: bool,

        flash: bool,

        cover_text: Option<&str>,

        sample_rate: u32,

    ) -> Result<(Vec<f32>, usize), String> {

        let mut flags = 0u8;

        if duress {

            flags |= FLAG_DURESS;

        }

        if flash {

            flags |= FLAG_FLASH;

        }



        let mut env = TacticalEnvelope::new(PKT_TEXT, &self.callsign, text.as_bytes().to_vec());

        env.ttl_secs = ttl_secs;

        env.flags = flags;



        let encrypted = if let Some(cover) = cover_text {

            if !cover.trim().is_empty() && self.crypto.has_cover_key() {

                let cover_env = TacticalEnvelope::new(

                    PKT_TEXT,

                    &self.callsign,

                    cover.as_bytes().to_vec(),

                );

                self.crypto

                    .seal_chameleon(&env, &cover_env)

                    .map_err(|e| e.to_string())?

            } else {

                self.crypto

                    .seal_envelope(&env, self.const_padding)

                    .map_err(|e| e.to_string())?

            }

        } else {

            self.crypto

                .seal_envelope(&env, self.const_padding)

                .map_err(|e| e.to_string())?

        };



        self.modulate_encrypted_bytes(&encrypted, sample_rate)

    }



    pub fn encode_beacon(

        &mut self,

        code: &str,

        duress: bool,

        ttl_secs: u16,

        sample_rate: u32,

    ) -> Result<(Vec<f32>, usize), String> {

        let mut env = TacticalEnvelope::new(PKT_BEACON, &self.callsign, code.as_bytes().to_vec());

        env.ttl_secs = ttl_secs;

        env.flags = FLAG_FLASH | if duress { FLAG_DURESS } else { 0 };

        let encrypted = self

            .crypto

            .seal_envelope(&env, self.const_padding)

            .map_err(|e| e.to_string())?;

        self.modulate_encrypted_bytes(&encrypted, sample_rate)

    }



    pub fn encode_strokes(

        &mut self,

        strokes: &[StrokePoint],

        sample_rate: u32,

    ) -> Result<(Vec<f32>, usize), String> {

        let mut body = Vec::with_capacity(strokes.len() * 3);

        for pt in strokes {

            body.extend_from_slice(&pt.pack());

        }

        let env = TacticalEnvelope::new(PKT_DRAWING, &self.callsign, body);

        let encrypted = self

            .crypto

            .seal_envelope(&env, false)

            .map_err(|e| e.to_string())?;

        self.modulate_encrypted_bytes(&encrypted, sample_rate)

    }



    pub fn encode_rgb_image(

        &mut self,

        rgb_bytes: &[u8],

        sample_rate: u32,

    ) -> Result<Vec<f32>, String> {

        let mut frame_nonce = [0u8; 12];

        OsRng.fill_bytes(&mut frame_nonce);

        let env = TacticalEnvelope::new(PKT_RGB_NONCE, &self.callsign, frame_nonce.to_vec());

        let encrypted = self

            .crypto

            .seal_envelope(&env, false)

            .map_err(|e| e.to_string())?;

        let (mut pcm, _) = self.modulate_encrypted_bytes(&encrypted, sample_rate)?;

        pcm.extend(vec![0.0f32; (0.120 * sample_rate as f32) as usize]);

        pcm.extend(modulate_encrypted_rgb_sstv(

            rgb_bytes,

            self.crypto.mission_key(),

            &frame_nonce,

            sample_rate,

        ));

        Ok(pcm)

    }



    /// Encodes the current ephemeral X25519 public key over the bootstrap acoustic
    /// pairing channel so two devices can pair purely via sound (zero camera/QR needed).
    pub fn encode_x25519_audio(&mut self, sample_rate: u32) -> Result<(Vec<f32>, String), String> {

        if self.kx.is_none() {

            self.kx = Some(KeyExchangeSession::new());

        }

        let kx_ref = self.kx.as_ref().unwrap();

        let qr = kx_ref.qr_payload();

        let pub_bytes = kx_ref.public_bytes();

        let env = TacticalEnvelope::new(PKT_X25519_PUB, &self.callsign, pub_bytes.to_vec());

        let encrypted = self

            .pair_crypto

            .seal_envelope(&env, false)

            .map_err(|e| e.to_string())?;

        let fec = fec_encode(&encrypted).map_err(|e| e.to_string())?;

        let mut seed_buf = [0u8; 2];

        OsRng.fill_bytes(&mut seed_buf);

        let hop_seed = u16::from_le_bytes(seed_buf);

        let carrier = self.pair_crypto.carrier_key();

        let wire = interleave_wire_bytes(&fec, carrier, hop_seed);

        let pcm = modulate_fsk_v2(&wire, carrier, hop_seed, self.tx_cfg, sample_rate);

        Ok((pcm, qr))

    }



    /// Encodes a small file (<= 4096 bytes) for acoustic or WAV dead-drop transfer.
    pub fn encode_file_drop(

        &mut self,

        filename: &str,

        bytes: &[u8],

        ttl_secs: u16,

        sample_rate: u32,

    ) -> Result<(Vec<f32>, usize), String> {

        if bytes.len() > 4096 {

            return Err("File exceeds 4096-byte acoustic dead-drop limit".into());

        }

        let clean_name: String = filename.chars().take(64).collect();

        let name_bytes = clean_name.as_bytes();

        let name_len = name_bytes.len().min(255) as u8;

        let (payload, compressed_flag): (Vec<u8>, u8) = {

            let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());

            let _ = enc.write_all(bytes);

            match enc.finish() { Ok(c) if c.len() < bytes.len() => (c, 1), _ => (bytes.to_vec(), 0) }

        };

        let mut body = Vec::with_capacity(1 + name_len as usize + 5 + payload.len());

        body.push(name_len);

        body.extend_from_slice(&name_bytes[..name_len as usize]);

        body.extend_from_slice(&(bytes.len() as u32).to_le_bytes());

        body.push(compressed_flag);

        body.extend_from_slice(&payload);



        let mut env = TacticalEnvelope::new(PKT_FILE, &self.callsign, body);

        env.ttl_secs = ttl_secs;

        let encrypted = self

            .crypto

            .seal_envelope(&env, false)

            .map_err(|e| e.to_string())?;

        self.modulate_encrypted_bytes(&encrypted, sample_rate)

    }



    /// Encodes an encrypted GPS / Tactical Grid Pin.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_grid_pin(

        &mut self,

        lat: f64,

        lon: f64,

        alt_m: f32,

        label: &str,

        ttl_secs: u16,

        duress: bool,

        sample_rate: u32,

    ) -> Result<(Vec<f32>, usize), String> {

        let lbl: String = label.trim().chars().take(48).collect();

        let lbl_bytes = lbl.as_bytes();

        let mut body = Vec::with_capacity(21 + lbl_bytes.len());

        body.extend_from_slice(&lat.to_le_bytes());

        body.extend_from_slice(&lon.to_le_bytes());

        body.extend_from_slice(&alt_m.to_le_bytes());

        body.push(lbl_bytes.len() as u8);

        body.extend_from_slice(lbl_bytes);



        let mut env = TacticalEnvelope::new(PKT_GRID, &self.callsign, body);

        env.ttl_secs = ttl_secs;

        env.flags = FLAG_FLASH | if duress { FLAG_DURESS } else { 0 };

        let encrypted = self

            .crypto

            .seal_envelope(&env, self.const_padding)

            .map_err(|e| e.to_string())?;

        self.modulate_encrypted_bytes(&encrypted, sample_rate)

    }



    /// Encodes an encrypted delivery confirmation (ACK) for `acked_seq`.
    pub fn encode_ack(&mut self, acked_seq: u32, sample_rate: u32) -> Result<Vec<f32>, String> {

        let env = TacticalEnvelope::new(PKT_ACK, &self.callsign, acked_seq.to_le_bytes().to_vec());

        let encrypted = self

            .crypto

            .seal_envelope(&env, false)

            .map_err(|e| e.to_string())?;

        let (pcm, _) = self.modulate_encrypted_bytes(&encrypted, sample_rate)?;

        Ok(pcm)

    }



    pub fn export_text_wav(

        &mut self,

        text: &str,

        ttl_secs: u16,

        duress: bool,

        flash: bool,

        cover_text: Option<&str>,

    ) -> Result<Vec<u8>, String> {

        let (mut pcm, _) =

            self.encode_text_tactical(text, ttl_secs, duress, flash, cover_text, self.sample_rate)?;

        let pad = vec![0.0f32; (0.08 * self.sample_rate as f32) as usize];

        let mut padded = pad.clone();

        padded.append(&mut pcm);

        padded.extend(pad);

        Ok(encode_wav_pcm16(&padded, self.sample_rate))

    }



    /// Steganographically hides an encrypted Ultrasonic Dynamic-FHSS message
    /// inside an ordinary carrier WAV file (music, voice memo, ambient sound).
    pub fn embed_text_in_wav_carrier(

        &mut self,

        carrier_wav: &[u8],

        text: &str,

        ttl_secs: u16,

        duress: bool,

        flash: bool,

        cover_text: Option<&str>,

    ) -> Result<Vec<u8>, String> {

        let prev_band = self.tx_cfg.band;

        let prev_cloak = self.tx_cfg.stealth_cloak;

        self.tx_cfg.band = AudioBand::Ultrasonic;

        self.tx_cfg.stealth_cloak = false;

        let res = self.encode_text_tactical(text, ttl_secs, duress, flash, cover_text, 48_000);

        self.tx_cfg.band = prev_band;

        self.tx_cfg.stealth_cloak = prev_cloak;



        let (ultrasonic_pcm, _) = res?;

        embed_ultrasonic_in_wav_carrier(carrier_wav, &ultrasonic_pcm)

    }



    pub fn decode_wav_bytes(&mut self, wav_bytes: &[u8]) -> Result<Vec<SonicEvent>, String> {

        let (mut samples, sr) = decode_wav(wav_bytes)?;

        samples.extend(vec![0.0f32; (0.08 * sr as f32) as usize]);



        let candidates = [

            (self.tx_cfg.band, self.tx_cfg.profile),

            (AudioBand::Ultrasonic, self.tx_cfg.profile),

            (AudioBand::Audible, ModulationProfile::TurboDualBand),

            (AudioBand::Ultrasonic, ModulationProfile::TurboDualBand),

            (AudioBand::Audible, ModulationProfile::RobustSingleBand),

            (AudioBand::Ultrasonic, ModulationProfile::RobustSingleBand),

        ];



        for (i, &(band, prof)) in candidates.iter().enumerate() {

            if i > 0 && band == candidates[0].0 && prof == candidates[0].1 {

                continue;

            }

            let mut temp_rx = FskReceiver::with_profile(sr, band, prof);

            let packets = temp_rx.push_samples(&samples, &mut self.crypto);

            if !packets.is_empty() {

                // Mirror push_mic_samples: arm the SSTV plan from the nonce

                // packet BEFORE feeding analog samples (map_decoded_packets

                // re-arms identically afterwards), so a file/Sandbox decode

                // populates get_rgb_frame() on the correct scramble plan.

                if self.analog_mode {

                    for pkt in &packets {

                        if let Ok(DecodedPacket::RgbFrameNonce { nonce, .. }) = pkt {

                            self.rgb_rx.arm_with_nonce(self.crypto.mission_key(), nonce);

                        }

                    }

                    let gap = (0.050 * sr as f32) as usize;

                    let mut quiet = 0usize;

                    let mut img_start: Option<usize> = None;

                    for (i, &s) in samples.iter().enumerate() {

                        if s.abs() < 0.01 { quiet += 1; } else {

                            if quiet >= gap { img_start = Some(i); break; }

                            quiet = 0;

                        }

                    }

                    // Fallback: under AWGN the lead-in/frame gap never goes
                    // truly quiet (|s| < 0.01), so img_start stays None and
                    // nothing would be fed. Then start from the last 75% of
                    // the capture -- the digital nonce frame is short and the
                    // SSTV image occupies the bulk of the tail; the receiver's
                    // frame-sync lock locks onto the image either way.
                    let feed_from = img_start.unwrap_or(samples.len() * 3 / 4);
                    self.rgb_rx.push_samples(&samples[feed_from..]);

                }

                return Ok(self.map_decoded_packets(packets));

            }

        }

        Ok(Vec::new())

    }



    pub fn push_mic_samples(&mut self, samples: &[f32]) -> Vec<SonicEvent> {

        let mut packets = self.fsk_rx.push_samples(samples, &mut self.crypto);

        if self.kx.is_some() {

            let pair_pkts = self.pair_rx.push_samples(samples, &mut self.pair_crypto);

            packets.extend(pair_pkts);

        }

        // Arm SSTV plan BEFORE feeding analog samples when this chunk carried an RGB nonce

        let mut early_nonce: Option<[u8; 12]> = None;

        for pkt in &packets {

            if let Ok(DecodedPacket::RgbFrameNonce { nonce, .. }) = pkt { early_nonce = Some(*nonce); }

        }

        if self.analog_mode {

            if let Some(nonce) = early_nonce {

                self.rgb_rx.arm_with_nonce(self.crypto.mission_key(), &nonce);

                // TX layout: [digital nonce frame][120ms silence][SSTV]. Feed only post-gap

                // samples so digital FHSS tones never pollute the analog canvas.

                let gap = (0.050 * self.sample_rate as f32) as usize;

                let mut quiet = 0usize; let mut img_start: Option<usize> = None;

                for (i, &s) in samples.iter().enumerate() {

                    if s.abs() < 0.01 { quiet += 1; } else {

                        if quiet >= gap { img_start = Some(i); break; }

                        quiet = 0;

                    }

                }

                match img_start {

                    Some(start) => { self.rgb_rx.push_samples(&samples[start..]); }

                    None => { /* image not in this chunk yet; streaming chunks will follow */ }

                }

            } else {

                self.rgb_rx.push_samples(samples);

            }

        }

        let events = self.map_decoded_packets(packets);

        for ev in &events {

            match ev {

                SonicEvent::Error(m) if m.contains("Replay") => self.stats.replay_rejections += 1,

                SonicEvent::Error(_) => {}

                _ => {

                    self.stats.frames_rx += 1;

                    let tel = self.fsk_rx.telemetry();

                    self.stats.last_snr_db = tel.snr_db;

                    if tel.snr_db != 0.0 { self.stats.snr_history.push(tel.snr_db); if self.stats.snr_history.len() > 256 { self.stats.snr_history.remove(0); } }

                    match ev {

                        SonicEvent::Text { fec_repaired, .. } | SonicEvent::FileDrop { fec_repaired, .. } => self.stats.fec_corrected_bytes += *fec_repaired as u64,

                        _ => {}

                    }

                }

            }

        }

        events

    }



    fn map_decoded_packets(&mut self, packets: Vec<Result<DecodedPacket, String>>) -> Vec<SonicEvent> {

        let mut events = Vec::new();

        for res in packets {

            match res {

                Ok(DecodedPacket::Text {

                    text,

                    callsign,

                    seq,

                    ttl_secs,

                    flags,

                    is_cover_layer,

                    forward_secret,

                    fec_repaired,

                    snr_db,

                }) => {

                    if !is_cover_layer {

                        let digest = Sha256::digest(text.as_bytes());

                        let mut fp = [0u8; 32];

                        fp.copy_from_slice(&digest);

                        if self.mesh_seen.iter().any(|h| h == &fp) { return events; }

                        self.mesh_seen.push_back(fp);

                        if self.mesh_seen.len() > 256 { let _ = self.mesh_seen.pop_front(); }

                    }

                    events.push(SonicEvent::Text {

                    text,

                    callsign,

                    seq,

                    ttl_secs,

                    flags,

                    is_cover_layer,

                    forward_secret,

                    fec_repaired,

                    snr_db,

                })

                },

                Ok(DecodedPacket::DrawingStrokes {

                    strokes,

                    callsign,

                    seq,

                }) => events.push(SonicEvent::Drawing {

                    strokes,

                    callsign,

                    seq,

                }),

                Ok(DecodedPacket::RgbFrameNonce {

                    nonce,

                    callsign,

                    seq,

                }) => {

                    self.rgb_rx.arm_with_nonce(self.crypto.mission_key(), &nonce);

                    events.push(SonicEvent::Status(format!(

                        "Encrypted RGB Nonce Authenticated ({callsign} #{seq})!"

                    )));

                }

                Ok(DecodedPacket::TacticalBeacon {

                    code,

                    callsign,

                    seq,

                    flags,

                    ttl_secs,

                }) => events.push(SonicEvent::Beacon {

                    code,

                    callsign,

                    seq,

                    flags,

                    ttl_secs,

                }),

                Ok(DecodedPacket::FileDrop {

                    filename,

                    bytes,

                    sha256_short,

                    callsign,

                    seq,

                    ttl_secs,

                    fec_repaired,

                }) => events.push(SonicEvent::FileDrop {

                    filename,

                    bytes,

                    sha256_short,

                    callsign,

                    seq,

                    ttl_secs,

                    fec_repaired,

                }),

                Ok(DecodedPacket::GridPin {

                    lat,

                    lon,

                    alt_m,

                    label,

                    callsign,

                    seq,

                    ttl_secs,

                    flags,

                }) => events.push(SonicEvent::GridPin {

                    lat,

                    lon,

                    alt_m,

                    label,

                    callsign,

                    seq,

                    ttl_secs,

                    flags,

                }),

                Ok(DecodedPacket::DeliveryAck {

                    acked_seq,

                    from_callsign,

                    seq,

                }) => events.push(SonicEvent::DeliveryAck {

                    acked_seq,

                    from_callsign,

                    seq,

                }),

                Ok(DecodedPacket::PeerPubKey {

                    qr_payload,

                    callsign,

                }) => events.push(SonicEvent::PeerPubKey {

                    qr_payload,

                    callsign,

                }),

                Err(e) => events.push(SonicEvent::Error(e)),

            }

        }

        events

    }



    /// Runs an in-memory cryptographic + DSP self-diagnostic suite across all
    /// AEGIS subsystems without modifying the active session keys.
    pub fn run_self_diagnostics(&self) -> SelfTestReport {

        let mut items = Vec::new();

        let mut turbo_bps = 0.0f32;



        // 1. Turbo Dual-Band + Quiet Mic + Ratchet + Replay Shield

        let t1 = {

            let mut tx = SonicEngine::new(48_000);

            let mut rx = SonicEngine::new(48_000);

            let k = MasterKey::generate_random();

            tx.crypto.set_mission_key(k.clone());

            rx.crypto.set_mission_key(k);

            let msg = "DIAGNOSTIC-TURBO-FHSS";

            match tx.encode_text_tactical(msg, 15, false, true, None, 48_000) {

                Ok((pcm, wire_bytes)) => {

                    let dur_s = pcm.len() as f32 / 48_000.0;

                    turbo_bps = (wire_bytes as f32 * 8.0) / dur_s.max(0.001);

                    let mut air = vec![0.0f32; 2400];

                    air.extend(pcm.iter().map(|s| s * 0.025));

                    air.extend(vec![0.0f32; 2400]);

                    let ev = rx.push_mic_samples(&air);

                    let replay = rx.push_mic_samples(&air);

                    let ok_msg = matches!(&ev.first(), Some(SonicEvent::Text { text, .. }) if text == msg);

                    let ok_rep = matches!(&replay.first(), Some(SonicEvent::Error(e)) if e.contains("Replay"));

                    DiagnosticItem {

                        name: "Turbo Dual-FHSS + 2.5% Mic + Replay Shield".into(),

                        passed: ok_msg && ok_rep,

                        detail: format!("{wire_bytes}B in {dur_s:.2}s ({turbo_bps:.0} wire bps)"),

                    }

                }

                Err(e) => DiagnosticItem {

                    name: "Turbo Dual-FHSS + 2.5% Mic + Replay Shield".into(),

                    passed: false,

                    detail: e,

                },

            }

        };

        items.push(t1);



        // 2. Chameleon Dual-Layer Plausible Deniability

        let t2 = {

            let mut tx = SonicEngine::new(48_000);

            let mut rx_m = SonicEngine::new(48_000);

            let mut rx_c = SonicEngine::new(48_000);

            let mk = MasterKey::generate_random();

            let ck = MasterKey::generate_random();

            tx.crypto.set_mission_key(mk.clone());

            tx.crypto.set_cover_key(Some(ck.clone()));

            rx_m.crypto.set_mission_key(mk);

            rx_m.crypto.set_cover_key(Some(ck.clone()));

            rx_c.crypto.set_mission_key(ck);



            let res = tx

                .export_text_wav("REAL-ORDER", 30, false, false, Some("INNOCENT-COVER"))

                .and_then(|wav| Ok((rx_m.decode_wav_bytes(&wav)?, rx_c.decode_wav_bytes(&wav)?)));

            match res {

                Ok((em, ec)) => {

                    let ok_m = matches!(em.first(), Some(SonicEvent::Text { text, .. }) if text == "REAL-ORDER");

                    let ok_c = matches!(ec.first(), Some(SonicEvent::Text { text, .. }) if text == "INNOCENT-COVER");

                    DiagnosticItem {

                        name: "Chameleon Dual-Layer Plausible Deniability".into(),

                        passed: ok_m && ok_c,

                        detail: "Mission key -> secret, Cover key -> innocent".into(),

                    }

                }

                Err(e) => DiagnosticItem {

                    name: "Chameleon Dual-Layer Plausible Deniability".into(),

                    passed: false,

                    detail: e,

                },

            }

        };

        items.push(t2);



        // 3. Ultrasonic Stego-WAV Carrier Embedding

        let t3 = {

            let mut tx = SonicEngine::new(48_000);

            let mut rx = SonicEngine::new(48_000);

            let k = MasterKey::generate_random();

            tx.crypto.set_mission_key(k.clone());

            rx.crypto.set_mission_key(k);

            // Synthesize 440Hz+1200Hz dummy audible carrier WAV at 44.1 kHz

            let carrier_samples: Vec<f32> = (0..44_100 * 6)

                .map(|i| {

                    let t = i as f32 / 44_100.0;

                    0.35 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()

                        + 0.20 * (2.0 * std::f32::consts::PI * 1200.0 * t).sin()

                })

                .collect();

            let carrier_wav = encode_wav_pcm16(&carrier_samples, 44_100);

            match tx

                .embed_text_in_wav_carrier(&carrier_wav, "STEGO-HIDDEN", 0, false, false, None)

                .and_then(|stego| rx.decode_wav_bytes(&stego))

            {

                Ok(ev) => {

                    let passed = matches!(ev.first(), Some(SonicEvent::Text { text, .. }) if text == "STEGO-HIDDEN");

                    DiagnosticItem {

                        name: "Stego-WAV Ultrasonic Carrier Embedding".into(),

                        passed,

                        detail: "44.1 kHz carrier -> LPF 14.2 kHz -> 17.3–19.9 kHz hidden FHSS".into(),

                    }

                }

                Err(e) => DiagnosticItem {

                    name: "Stego-WAV Ultrasonic Carrier Embedding".into(),

                    passed: false,

                    detail: e,

                },

            }

        };

        items.push(t3);



        // 4. Acoustic X25519 Pairing & RGB Scramble

        let t4 = {

            let mut a = SonicEngine::new(48_000);

            let mut b = SonicEngine::new(48_000);

            let qr_b = b.init_x25519();

            let res = a.encode_x25519_audio(48_000).and_then(|(pcm, qr_a)| {

                let mut air = vec![0.0f32; 2400];

                air.extend(pcm);

                air.extend(vec![0.0f32; 2400]);

                let ev = b.push_mic_samples(&air);

                let heard_a = matches!(ev.first(), Some(SonicEvent::PeerPubKey { qr_payload, .. }) if qr_payload == &qr_a);

                let fp_a = a.complete_x25519(&qr_b)?;

                let fp_b = b.complete_x25519(&qr_a)?;

                Ok((heard_a && fp_a == fp_b, fp_a))

            });

            match res {

                Ok((ok, fp)) => DiagnosticItem {

                    name: "Acoustic X25519 Key Exchange (Camera-Free)".into(),

                    passed: ok,

                    detail: format!("Matched SAS Fingerprint: {fp}"),

                },

                Err(e) => DiagnosticItem {

                    name: "Acoustic X25519 Key Exchange (Camera-Free)".into(),

                    passed: false,

                    detail: e,

                },

            }

        };

        items.push(t4);



        // 5. RGB SSTV Scramble/Unscramble check

        let t5 = {

            let mut tx = SonicEngine::new(48_000);

            let k = MasterKey::generate_random();

            tx.crypto.set_mission_key(k);

            let rgb = vec![128u8; RGB_WIDTH * RGB_HEIGHT * 3];

            let sstv_ok = tx.encode_rgb_image(&rgb, 48_000).map(|p| !p.is_empty()).unwrap_or(false);

            DiagnosticItem {

                name: "Encrypted RGB SSTV Scanline Scrambler".into(),

                passed: sstv_ok,

                detail: "48x48 keyed row/channel/pixel/polarity cipher".into(),

            }

        };

        items.push(t5);





        // 6. AEAD + ratchet forward secrecy + skip-ahead + anti-replay (crypto level)

        let t6 = {

            use crate::crypto::{SessionCrypto, TacticalEnvelope, PKT_TEXT};

            let k = MasterKey::generate_random();

            let mut txc = SessionCrypto::new(k.clone());

            let mut rxc = SessionCrypto::new(k);

            let mk = |s: &str| TacticalEnvelope::new(PKT_TEXT, "DIAG-01", s.as_bytes().to_vec());

            let p1 = txc.seal_envelope(&mk("lost-one"), false).unwrap();

            let p2 = txc.seal_envelope(&mk("lost-two"), false).unwrap();

            let p3 = txc.seal_envelope(&mk("arrived-three"), false).unwrap();

            let _ = p1;

            let ok3 = rxc.open_envelope(&p3).is_ok();

            let replay = rxc.open_envelope(&p3).is_err();

            // skipped key for seq2 must still open out-of-order, then be consumed

            let ok2_late = rxc.open_envelope(&p2).is_ok();

            let replay2 = rxc.open_envelope(&p2).is_err();

            let passed = ok3 && replay && ok2_late && replay2;

            DiagnosticItem { name: "AEAD Ratchet Skip-Ahead + Anti-Replay".into(), passed, detail: format!("skip ok={ok3}, replay blocked={replay}, late skipped ok={ok2_late}") }

        };

        items.push(t6);



        // 7. RS-FEC burst repair (16 bytes/block)

        let t7 = {

            use crate::fec::{fec_decode, fec_encode};

            let payload: Vec<u8> = (0..200u32).map(|i| (i * 37 % 251) as u8).collect();

            let mut fec = fec_encode(&payload).unwrap();

            for idx in (0..fec.len()).step_by(15).take(16) { fec[idx] ^= 0xA5; }

            let passed = fec_decode(&fec).map(|d| d == payload).unwrap_or(false);

            DiagnosticItem { name: "RS(255,223) Burst Repair (16B)".into(), passed, detail: "injected 16 corrupted bytes".into() }

        };

        items.push(t7);



        // 8. Robust + Turbo ultrasonic & audible loopback with AWGN

        let t8 = {

            let mut all = true; let mut detail = String::new();

            for (ultra, turbo) in [(false, true), (false, false), (true, true), (true, false)] {

                let mut tx = SonicEngine::new(48_000); let mut rx = SonicEngine::new(48_000);

                let k = MasterKey::generate_random();

                tx.crypto.set_mission_key(k.clone()); rx.crypto.set_mission_key(k);

                tx.set_band(ultra); rx.set_band(ultra); tx.set_profile(turbo); rx.set_profile(turbo);

                let msg = "CHANNEL-CHECK";

                let step = match tx.encode_text_tactical(msg, 0, false, false, None, 48_000) {

                    Ok((pcm, _)) => {

                        let mut seed: u32 = 0x1234_5678;

                        let mut air = vec![0.0f32; 2400];

                        for s in pcm { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; let n = (seed as f32 / u32::MAX as f32 - 0.5) * 0.012; air.push((s * 0.4 + n).clamp(-1.0, 1.0)); }

                        air.extend(vec![0.0f32; 2400]);

                        let ev = rx.push_mic_samples(&air);

                        matches!(ev.first(), Some(SonicEvent::Text { text, .. }) if text == msg)

                    }

                    Err(_) => false,

                };

                if !step { all = false; }

                detail.push_str(&format!("{}{}={} ", if ultra {"U"} else {"A"}, if turbo {"T"} else {"R"}, if step {"OK"} else {"FAIL"}));

            }

            DiagnosticItem { name: "FHSS Loopback Aud/Ult x Turbo/Robust + AWGN".into(), passed: all, detail }

        };

        items.push(t8);



        // 9. SSTV scrambled round-trip (modulate -> receiver canvas)

        let t9 = {

            use crate::sstv_rgb::{RGB_HEIGHT as H, RGB_WIDTH as Wd};

            let k = MasterKey::generate_random();

            let rgb: Vec<u8> = (0..Wd*H*3).map(|i| ((i * 13) % 256) as u8).collect();

            let mut tx = SonicEngine::new(48_000); tx.crypto.set_mission_key(k.clone());

            let mut rx = SonicEngine::new(48_000); rx.crypto.set_mission_key(k.clone()); rx.set_analog_mode(true);

            let res = tx.encode_rgb_image(&rgb, 48_000).map(|pcm| {

                let ev = rx.push_mic_samples(&pcm);

                let _ = ev;

                rx.get_rgb_frame()

            });

            let mut detail_mean = 999.0f64;

            let passed = match res { Ok(frame) => {

                let mut diff = 0usize; let mut tot = 0usize;

                for (&a, &b) in frame.iter().zip(rgb.iter()) { let d = (a as i32 - b as i32).abs(); diff += d as usize; tot += 1; }

                let mean = diff as f64 / tot.max(1) as f64;

                detail_mean = mean;

                mean < 25.0

            }, Err(_) => false };

            DiagnosticItem { name: "Scrambled 48x48 RGB SSTV Round-Trip".into(), passed, detail: format!("mean abs err {detail_mean:.1} (threshold 25)") }

        };

        items.push(t9);



        // 10. Sealed log tamper rejection + RAM wipe verification

        let t10 = {

            let mut eng = SonicEngine::new(48_000);

            let k = MasterKey::generate_random(); eng.crypto.set_mission_key(k);

            let sealed = eng.seal_mission_log("{\"events\":[\"x\"]}").unwrap();

            let ok = eng.open_mission_log(&sealed).is_ok();

            let mut tampered = sealed.clone(); if tampered.len() > 8 { tampered[8] ^= 0xFF; }

            let tamper_rejected = eng.open_mission_log(&tampered).is_err();

            eng.panic_zeroize();

            let wipe_ok = eng.open_mission_log(&sealed).is_err();

            DiagnosticItem { name: "Sealed .soniclog Tamper + RAM Wipe".into(), passed: ok && tamper_rejected && wipe_ok, detail: format!("open={ok} tamper_rejected={tamper_rejected} wipe={wipe_ok}") }

        };

        items.push(t10);



        // 11. LPI pink cloak loopback

        let t11 = {

            let mut tx = SonicEngine::new(48_000); let mut rx = SonicEngine::new(48_000);

            let k = MasterKey::generate_random(); tx.crypto.set_mission_key(k.clone()); rx.crypto.set_mission_key(k);

            tx.set_stealth_cloak(true);

            let msg = "CLOAKED-BURST";

            let passed = match tx.encode_text_tactical(msg, 0, false, false, None, 48_000) {

                Ok((pcm, _)) => { let mut air = vec![0.0f32; 2400]; air.extend(pcm); air.extend(vec![0.0f32; 2400]); matches!(rx.push_mic_samples(&air).first(), Some(SonicEvent::Text { text, .. }) if text == msg) }

                Err(_) => false,

            };

            DiagnosticItem { name: "LPI Pink-Noise Cloak Loopback".into(), passed, detail: "band-notched 1/f noise mixed".into() }

        };

        items.push(t11);



        let all_passed = items.iter().all(|i| i.passed);

        SelfTestReport {

            all_passed,

            turbo_bps,

            items,

        }

    }



    /// Generates a 0.42s dual-pilot hardware calibration chirp:
    /// 140ms @ 2000 Hz (Audible) + 80ms gap + 140ms @ 18500 Hz (Ultrasonic) + 60ms tail.
    pub fn generate_calibration_chirp(sample_rate: u32) -> Vec<f32> {

        let sr = sample_rate as f32;

        let aud_n = (0.140 * sr) as usize;

        let gap_n = (0.080 * sr) as usize;

        let ult_n = (0.140 * sr) as usize;

        let tail_n = (0.060 * sr) as usize;



        let mut pcm = Vec::with_capacity(aud_n + gap_n + ult_n + tail_n);

        for i in 0..aud_n {

            let env = (i as f32 / 150.0).min(1.0).min((aud_n - i) as f32 / 150.0);

            let t = i as f32 / sr;

            pcm.push((2.0 * std::f32::consts::PI * 2000.0 * t).sin() * 0.45 * env);

        }

        pcm.resize(aud_n + gap_n, 0.0);

        for i in 0..ult_n {

            let env = (i as f32 / 150.0).min(1.0).min((ult_n - i) as f32 / 150.0);

            let t = i as f32 / sr;

            pcm.push((2.0 * std::f32::consts::PI * 18500.0 * t).sin() * 0.55 * env);

        }

        pcm.resize(aud_n + gap_n + ult_n + tail_n, 0.0);

        pcm

    }



    /// Measures peak Goertzel SNR at 2.0 kHz vs 18.5 kHz against a 5.2 kHz baseline
    /// to determine whether the device's speaker/mic hardware supports Ultrasonic mode.
    pub fn analyze_calibration_samples(samples: &[f32], sample_rate: u32) -> CalibrationReport {

        let win = ((0.020 * sample_rate as f32) as usize).max(64);

        let hop = (win / 2).max(32);



        let mut peak_aud = 1e-12f32;

        let mut peak_ult = 1e-12f32;

        let mut noise_sum = 0.0f32;

        let mut windows = 0usize;



        let mut idx = 0;

        while idx + win <= samples.len() {

            let slice = &samples[idx..idx + win];

            let p_aud = goertzel_power(slice, 2000.0, sample_rate);

            let p_ult = goertzel_power(slice, 18500.0, sample_rate);

            let p_ref = goertzel_power(slice, 5200.0, sample_rate);

            if p_aud > peak_aud {

                peak_aud = p_aud;

            }

            if p_ult > peak_ult {

                peak_ult = p_ult;

            }

            noise_sum += p_ref;

            windows += 1;

            idx += hop;

        }



        let floor = if windows > 0 {

            (noise_sum / windows as f32).max(1e-10)

        } else {

            1e-10

        };

        let audible_snr_db = 10.0 * (peak_aud / floor).log10();

        let ultrasonic_snr_db = if sample_rate >= 44_100 {

            10.0 * (peak_ult / floor).log10()

        } else {

            -30.0

        };

        let ultrasonic_supported = sample_rate >= 44_100 && ultrasonic_snr_db >= 12.0;

        let recommended_band = if ultrasonic_supported {

            "Ultrasonic + Audible".into()

        } else {

            "Audible Only (Ultrasonic attenuated)".into()

        };



        CalibrationReport {

            audible_snr_db,

            ultrasonic_snr_db,

            ultrasonic_supported,

            recommended_band,

        }

    }





    /// Short 1-20 kHz stepped-tone sweep used to plot real speaker/mic roll-off.
    pub fn generate_band_sweep(sample_rate: u32) -> Vec<f32> {

        let sr = sample_rate as f32;

        let tone_n = (0.09 * sr) as usize;

        let gap_n = (0.02 * sr) as usize;

        let mut pcm = Vec::new();

        let mut f = 1000.0f32;

        while f <= 20_000.0 {

            for i in 0..tone_n {

                let env = (i as f32 / 200.0).min(1.0).min((tone_n - i) as f32 / 200.0);

                let tt = i as f32 / sr;

                pcm.push((2.0 * std::f32::consts::PI * f * tt).sin() * 0.45 * env.max(0.0));

            }

            pcm.resize(pcm.len() + gap_n, 0.0);

            f *= 1.059_463_1; // semitone steps

        }

        pcm

    }



    /// Goertzel power per sweep tone, returned as dB relative to the peak tone.
    pub fn analyze_band_sweep(samples: &[f32], sample_rate: u32) -> Vec<SweepPoint> {

        let win = ((0.060 * sample_rate as f32) as usize).max(64);

        let slot = (((0.09 + 0.02) * sample_rate as f32) as usize).max(win);

        let mut out = Vec::new();

        let mut f = 1000.0f32;

        while f <= 20_000.0 {

            let start = out.len() * slot;

            let end = (start + win).min(samples.len());

            let db = if end > start + 16 {

                10.0 * goertzel_power(&samples[start..end], f, sample_rate).max(1e-12).log10()

            } else { -120.0 };

            out.push(SweepPoint { hz: f, db });

            f *= 1.059_463_1;

        }

        let peak = out.iter().map(|p| p.db).fold(f32::NEG_INFINITY, f32::max);

        for p in &mut out { p.db -= peak; }

        out

    }



    /// Seals mission log JSON/UTF-8 bytes with XChaCha20-Poly1305 under the active MissionKey.
    pub fn seal_mission_log(&self, log_json: &str) -> Result<Vec<u8>, String> {

        let log_key = MasterKey::from_raw(self.crypto.mission_key().derive_subkey(b"SEALED-LOG-V2"));

        let enc = encrypt_packet(&log_key, log_json.as_bytes()).map_err(|e| e.to_string())?;

        let mut out = Vec::with_capacity(5 + enc.len());

        out.extend_from_slice(b"SLOG2");

        out.extend_from_slice(&enc);

        Ok(out)

    }



    /// Opens and authenticates an encrypted `.soniclog` file using the active MissionKey.
    pub fn open_mission_log(&self, sealed: &[u8]) -> Result<String, String> {

        if sealed.len() < 5 || &sealed[..5] != b"SLOG2" {

            return Err("Invalid .soniclog header".into());

        }

        let log_key = MasterKey::from_raw(self.crypto.mission_key().derive_subkey(b"SEALED-LOG-V2"));

        let pt = decrypt_packet(&log_key, &sealed[5..]).map_err(|e| e.to_string())?;

        String::from_utf8(pt).map_err(|e| e.to_string())

    }

}



#[cfg(test)]
mod tests {

    use super::*;



    #[test]
    fn test_procedural_cover_audio_generated() {

        use crate::wav::{generate_cover_audio, CoverPreset};

        for preset in [CoverPreset::Rain, CoverPreset::Pad, CoverPreset::Vinyl] {

            let a = generate_cover_audio(preset, 48_000, 3.0);

            assert!(a.len() >= 100_000, "preset {:?}", preset);

            assert!(a.iter().all(|s| s.is_finite() && s.abs() <= 0.9));

            assert!(a.iter().map(|s| s.abs()).fold(0.0f32, f32::max) > 0.1);

        }

        assert_eq!(generate_cover_audio(CoverPreset::Rain, 48_000, 1.0), generate_cover_audio(CoverPreset::Rain, 48_000, 1.0));

    }



    #[test]
    fn test_band_sweep_generate_and_analyze() {

        let chirp = SonicEngine::generate_band_sweep(48_000);

        assert!(chirp.len() > 48_000);

        let pts = SonicEngine::analyze_band_sweep(&chirp, 48_000);

        assert!(pts.len() >= 20);

        assert!((pts.first().unwrap().hz - 1000.0).abs() < 1.0);

        let peak_db = pts.iter().map(|p| p.db).fold(f32::NEG_INFINITY, f32::max);

        assert!(peak_db.abs() < 0.01);

        assert_eq!(pts.iter().filter(|p| p.db < -30.0).count(), 0);

    }



    #[test]
    fn test_stego_procedural_roundtrip() {

        use crate::wav::{generate_cover_wav, CoverPreset};

        let mut tx = SonicEngine::new(48_000);

        tx.set_callsign("TX");

        let hex = tx.export_psk_bech32();

        let mut rx = SonicEngine::new(48_000);

        rx.set_callsign("RX");

        rx.import_psk(&hex).unwrap();

        let carrier = generate_cover_wav(CoverPreset::Rain, 48_000, 12.0);

        let stego = tx.embed_text_in_wav_carrier(&carrier, "PROCEDURAL-RAIN-DEAD-DROP", 0, false, false, None).unwrap();

        let ev = rx.decode_wav_bytes(&stego).unwrap();

        assert!(ev.iter().any(|e| matches!(e, SonicEvent::Text { text, .. } if text.contains("PROCEDURAL-RAIN-DEAD-DROP"))));

    }



    #[test]
    fn turbo_dual_band_quiet_mic_ratchet_and_replay_shield() {

        let mut tx = SonicEngine::new(48_000);

        let mut rx = SonicEngine::new(48_000);

        tx.set_passphrase("ALPHA-BRAVO-9", "NET-01").unwrap();

        rx.set_passphrase("ALPHA-BRAVO-9", "NET-01").unwrap();

        tx.set_callsign("VIPER-01");



        let (pcm, _) = tx

            .encode_text_tactical("Extraction at Grid 48.12N 11.57E", 30, false, true, None, 48_000)

            .unwrap();



        // Simulate 2% quiet mic + leading/trailing silence

        let mut air = vec![0.0f32; 4800];

        air.extend(pcm.iter().map(|s| s * 0.02));

        air.extend(vec![0.0f32; 4800]);



        let ev1 = rx.push_mic_samples(&air);

        assert_eq!(ev1.len(), 1);

        match &ev1[0] {

            SonicEvent::Text {

                text,

                callsign,

                seq,

                ttl_secs,

                flags,

                forward_secret,

                ..

            } => {

                assert_eq!(text, "Extraction at Grid 48.12N 11.57E");

                assert_eq!(callsign, "VIPER-01");

                assert_eq!(*seq, 1);

                assert_eq!(*ttl_secs, 30);

                assert_eq!(*flags & FLAG_FLASH, FLAG_FLASH);

                assert!(*forward_secret);

            }

            other => panic!("Unexpected event: {other:?}"),

        }



        // Replaying exact same recorded audio MUST be cryptographically blocked!

        let replay = rx.push_mic_samples(&air);

        assert_eq!(replay.len(), 1);

        match &replay[0] {

            SonicEvent::Error(msg) => assert!(msg.contains("Replay"), "got: {msg}"),

            other => panic!("Expected replay block, got: {other:?}"),

        }

    }



    #[test]
    fn ultrasonic_robust_with_lpi_pink_cloak() {

        let mut tx = SonicEngine::new(48_000);

        let mut rx = SonicEngine::new(48_000);

        tx.set_passphrase("GHOST-FREQ", "ROOM-7").unwrap();

        rx.set_passphrase("GHOST-FREQ", "ROOM-7").unwrap();

        tx.set_band(true);

        rx.set_band(true);

        tx.set_profile(false); // RobustSingleBand

        rx.set_profile(false);

        tx.set_stealth_cloak(true);



        let (pcm, _) = tx

            .encode_text_tactical("SILENT VECTOR", 0, true, false, None, 48_000)

            .unwrap();



        let mut air = vec![0.0f32; 2400];

        air.extend(pcm);

        air.extend(vec![0.0f32; 2400]);



        let ev = rx.push_mic_samples(&air);

        assert_eq!(ev.len(), 1);

        match &ev[0] {

            SonicEvent::Text { text, flags, .. } => {

                assert_eq!(text, "SILENT VECTOR");

                assert_eq!(*flags & FLAG_DURESS, FLAG_DURESS);

            }

            other => panic!("Unexpected: {other:?}"),

        }

    }



    #[test]
    fn chameleon_dual_layer_plausible_deniability() {

        let mut tx = SonicEngine::new(48_000);

        tx.set_passphrase("REAL-MISSION-KEY", "OPS").unwrap();

        tx.set_cover_passphrase("INNOCENT-COVER-KEY", "OPS").unwrap();



        let wav = tx

            .export_text_wav(

                "Launch codes: DELTA-99",

                60,

                false,

                true,

                Some("Picking up milk and bread on the way home."),

            )

            .unwrap();



        // Operator with real mission key + cover carrier recovers real classified order

        let mut rx_mission = SonicEngine::new(48_000);

        rx_mission.set_passphrase("REAL-MISSION-KEY", "OPS").unwrap();

        rx_mission.set_cover_passphrase("INNOCENT-COVER-KEY", "OPS").unwrap();

        let ev_mission = rx_mission.decode_wav_bytes(&wav).unwrap();

        assert_eq!(ev_mission.len(), 1);

        match &ev_mission[0] {

            SonicEvent::Text { text, is_cover_layer, .. } => {

                assert_eq!(text, "Launch codes: DELTA-99");

                assert!(!is_cover_layer);

            }

            other => panic!("Expected mission text, got {other:?}"),

        }



        // Coerced operator entering ONLY the cover key directly recovers innocent cover story!

        let mut rx_cover = SonicEngine::new(48_000);

        rx_cover.set_passphrase("INNOCENT-COVER-KEY", "OPS").unwrap();

        let ev_cover_direct = rx_cover.decode_wav_bytes(&wav).unwrap();

        assert_eq!(ev_cover_direct.len(), 1);

        match &ev_cover_direct[0] {

            SonicEvent::Text { text, .. } => {

                assert_eq!(text, "Picking up milk and bread on the way home.");

            }

            other => panic!("Expected cover text directly, got {other:?}"),

        }



        // Secondary Cover Vault fallback also recovers innocent cover story!

        let mut rx_duress_vault = SonicEngine::new(48_000);

        rx_duress_vault.set_passphrase("WRONG-KEY-UNDER-DURESS", "OPS").unwrap();

        rx_duress_vault.set_cover_passphrase("INNOCENT-COVER-KEY", "OPS").unwrap();

        let ev_cover = rx_duress_vault.decode_wav_bytes(&wav).unwrap();

        assert_eq!(ev_cover.len(), 1);

        match &ev_cover[0] {

            SonicEvent::Text { text, is_cover_layer, .. } => {

                assert_eq!(text, "Picking up milk and bread on the way home.");

                assert!(*is_cover_layer);

            }

            other => panic!("Expected cover text, got {other:?}"),

        }



        // Adversary with wrong key sees cryptographic rejection!

        let mut rx_wrong = SonicEngine::new(48_000);

        rx_wrong.set_passphrase("ADVERSARY-GUESS", "OPS").unwrap();

        let ev_wrong = rx_wrong.decode_wav_bytes(&wav).unwrap();

        // Either keyed preamble never locks (0 events) or crypto rejects!

        assert!(ev_wrong.is_empty() || matches!(&ev_wrong[0], SonicEvent::Error(_)));

    }



    #[test]
    fn skip_ahead_ratchet_and_rs_fec_burst_repair_and_panic_zeroize() {

        let mut tx = SonicEngine::new(48_000);

        let mut rx = SonicEngine::new(48_000);

        tx.set_passphrase("NET-DELTA-7", "SALT").unwrap();

        rx.set_passphrase("NET-DELTA-7", "SALT").unwrap();



        // Packet #1 is dropped/lost in transit!

        let _lost = tx

            .encode_text_tactical("Dropped packet", 0, false, false, None, 48_000)

            .unwrap();



        // Packet #2 arrives: RX must skip-ahead ratchet cleanly

        let wav2 = tx

            .export_text_wav("Second burst after drop", 15, false, false, None)

            .unwrap();

        let ev2 = rx.decode_wav_bytes(&wav2).unwrap();

        assert_eq!(ev2.len(), 1);

        match &ev2[0] {

            SonicEvent::Text { text, seq, .. } => {

                assert_eq!(text, "Second burst after drop");

                assert_eq!(*seq, 2);

            }

            other => panic!("Expected seq 2 text, got {other:?}"),

        }



        // Test drawing strokes roundtrip

        let pts = vec![

            StrokePoint { x: 10, y: 20, color_idx: 2, pen_down: true },

            StrokePoint { x: 80, y: 120, color_idx: 2, pen_down: false },

        ];

        let (draw_pcm, _) = tx.encode_strokes(&pts, 48_000).unwrap();

        let mut draw_air = vec![0.0f32; 2400];

        draw_air.extend(draw_pcm);

        draw_air.extend(vec![0.0f32; 2400]);

        let ev_draw = rx.push_mic_samples(&draw_air);

        assert_eq!(ev_draw.len(), 1);

        assert!(matches!(&ev_draw[0], SonicEvent::Drawing { strokes, .. } if strokes == &pts));



        // Panic zeroize wipes mission key -> previously valid TX can no longer decrypt on RX

        rx.panic_zeroize();

        let wav3 = tx

            .export_text_wav("After wipe", 0, false, false, None)

            .unwrap();

        let ev3 = rx.decode_wav_bytes(&wav3).unwrap();

        assert!(ev3.is_empty() || matches!(&ev3[0], SonicEvent::Error(_)));

    }



    #[test]
    fn rs_fec_repairs_corrupted_wire_bytes() {

        use crate::fec::{fec_decode_with_stats, fec_encode};

        let payload = b"0123456789ABCDEF-SECRET-AEAD-BLOCK-0123456789ABCDEF";

        let mut fec = fec_encode(payload).unwrap();

        // Corrupt 14 distinct bytes ANYWHERE including byte 0 (RS(255,223) repairs up to 16!)

        for idx in (0..fec.len()).step_by(17).take(14) {

            fec[idx] ^= 0xFF;

        }

        let (recovered, repaired) = fec_decode_with_stats(&fec).unwrap();

        assert_eq!(recovered.as_slice(), payload);

        assert_eq!(repaired, 14);

    }



    #[test]
    fn file_drop_grid_pin_ack_and_self_diagnostics() {

        let mut tx = SonicEngine::new(48_000);

        let mut rx = SonicEngine::new(48_000);

        tx.set_passphrase("SPEC-OPS-99", "Z").unwrap();

        rx.set_passphrase("SPEC-OPS-99", "Z").unwrap();

        tx.set_callsign("ALPHA-1");

        rx.set_callsign("BRAVO-2");



        // 1. File drop

        let file_bytes = b"#!/bin/sh\necho 'AEGIS-DROP-KEY'\n";

        let (f_pcm, _) = tx

            .encode_file_drop("mission.sh", file_bytes, 45, 48_000)

            .unwrap();

        let mut air = vec![0.0f32; 2400];

        air.extend(f_pcm);

        air.extend(vec![0.0f32; 2400]);

        let f_ev = rx.push_mic_samples(&air);

        assert!(matches!(

            f_ev.first(),

            Some(SonicEvent::FileDrop { filename, bytes, .. }) if filename == "mission.sh" && bytes == file_bytes

        ));



        // 2. Grid Pin + ACK back

        let (g_pcm, _) = tx

            .encode_grid_pin(37.7749, -122.4194, 42.5, "LZ HAWK", 60, false, 48_000)

            .unwrap();

        let mut g_air = vec![0.0f32; 2400];

        g_air.extend(g_pcm);

        g_air.extend(vec![0.0f32; 2400]);

        let g_ev = rx.push_mic_samples(&g_air);

        let rx_seq = match g_ev.first() {

            Some(SonicEvent::GridPin { lat, lon, label, seq, .. }) => {

                assert!((*lat - 37.7749).abs() < 1e-6);

                assert!((*lon + 122.4194).abs() < 1e-6);

                assert_eq!(label, "LZ HAWK");

                *seq

            }

            other => panic!("Expected GridPin, got {other:?}"),

        };



        let ack_pcm = rx.encode_ack(rx_seq, 48_000).unwrap();

        let mut a_air = vec![0.0f32; 2400];

        a_air.extend(ack_pcm);

        a_air.extend(vec![0.0f32; 2400]);

        let a_ev = tx.push_mic_samples(&a_air);

        assert!(matches!(

            a_ev.first(),

            Some(SonicEvent::DeliveryAck { acked_seq, from_callsign, .. })

                if *acked_seq == rx_seq && from_callsign == "BRAVO-2"

        ));



        // 3. Built-in self-diagnostics (includes Stego-WAV & Acoustic X25519)

        let report = tx.run_self_diagnostics();

        assert!(report.all_passed, "Self-diagnostics failed: {report:?}");



        // 4. Calibration chirp & sealed mission log

        let chirp = SonicEngine::generate_calibration_chirp(48_000);

        let cal = SonicEngine::analyze_calibration_samples(&chirp, 48_000);

        assert!(cal.ultrasonic_supported, "Expected ultrasonic pass: {cal:?}");

        assert!(cal.audible_snr_db > 20.0);



        let sealed = tx.seal_mission_log("{\"events\":[1,2,3]}").unwrap();

        assert_eq!(tx.open_mission_log(&sealed).unwrap(), "{\"events\":[1,2,3]}");

        assert!(rx.open_mission_log(&sealed).is_ok()); // same key opens log

        rx.panic_zeroize();

        assert!(rx.open_mission_log(&sealed).is_err()); // wiped key cannot open log

    }

}

