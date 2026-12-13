use crate::crypto::{
    DecryptedEnvelope, MasterKey, SessionCrypto, PKT_ACK, PKT_BEACON, PKT_DRAWING, PKT_FILE,
    PKT_GRID, PKT_RGB_NONCE, PKT_TEXT, PKT_X25519_PUB,
};
use sha2::{Digest, Sha256};
use crate::drawing::StrokePoint;
use crate::fec::{deinterleave_wire_bytes, fec_decode_with_stats};
use flate2::read::ZlibDecoder;
use std::io::Read;
use crate::modem::{
    dynamic_hop_table, goertzel_power, keyed_hop_table, keyed_sync_slots, AudioBand,
    ModulationProfile, DUAL_BAND_B_BASE, DUAL_REPEAT_A, DUAL_REPEAT_B, SINGLE_REPEAT,
};
use crate::sstv_rgb::{
    RgbScramblePlan, FREQ_BLACK, FREQ_FRAME_SYNC, FREQ_LINE_SYNC, FREQ_WHITE, RGB_HEIGHT, RGB_WIDTH,
};
use serde::Serialize;

pub const FHSS_HOP_NONCE: [u8; 12] = *b"SONICFHSS001";

#[derive(Debug, Clone, PartialEq)]
pub enum DecodedPacket {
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
    DrawingStrokes {
        strokes: Vec<StrokePoint>,
        callsign: String,
        seq: u32,
    },
    RgbFrameNonce {
        nonce: [u8; 12],
        callsign: String,
        seq: u32,
    },
    TacticalBeacon {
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
}

#[derive(Debug, Clone, Serialize)]
pub struct RxTelemetry {
    pub bins: Vec<f32>,
    pub snr_db: f32,
    pub state: String,
    pub receiving_bytes: usize,
    pub active_slots: Vec<usize>,
    pub band_start_hz: f32,
    pub band_step_hz: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CandidateKind {
    Start,
    End,
    Single(usize),
    Dual(usize, usize),
}

/// Stateful Overlapping Goertzel Dynamic-FHSS + Deinterleaver + RS-FEC + Forward-Secret Ratchet Receiver.
pub struct FskReceiver {
    sample_rate: u32,
    band: AudioBand,
    profile: ModulationProfile,
    buf: Vec<f32>,
    window_size: usize,
    hop_size: usize,

    receiving: bool,
    seed_bytes: Vec<u8>,
    hop_seed: Option<u16>,
    wire_bytes: Vec<u8>,
    pending_nibble: Option<u8>,
    nibble_idx: usize,

    last_phys_a: usize,
    last_phys_b: usize,

    last_committed: Option<CandidateKind>,
    candidate: Option<CandidateKind>,
    candidate_hits: u8,
    silence_hops: u32,

    last_snr_db: f32,
    telemetry: RxTelemetry,
}

impl FskReceiver {
    pub fn new(sample_rate: u32, band: AudioBand) -> Self {
        Self::with_profile(sample_rate, band, ModulationProfile::TurboDualBand)
    }

    pub fn with_profile(
        sample_rate: u32,
        band: AudioBand,
        profile: ModulationProfile,
    ) -> Self {
        let window_size = ((profile.window_sec() * sample_rate as f32).round() as usize).max(64);
        let hop_size = ((profile.hop_sec() * sample_rate as f32).round() as usize).max(32);
        let num_slots = profile.num_slots();
        Self {
            sample_rate,
            band,
            profile,
            buf: Vec::with_capacity(window_size * 2),
            window_size,
            hop_size,
            receiving: false,
            seed_bytes: Vec::with_capacity(2),
            hop_seed: None,
            wire_bytes: Vec::new(),
            pending_nibble: None,
            nibble_idx: 0,
            last_phys_a: 999,
            last_phys_b: 999,
            last_committed: None,
            candidate: None,
            candidate_hits: 0,
            silence_hops: 0,
            last_snr_db: 0.0,
            telemetry: RxTelemetry {
                bins: vec![0.0; num_slots],
                snr_db: 0.0,
                state: "IDLE".into(),
                receiving_bytes: 0,
                active_slots: Vec::new(),
                band_start_hz: band.base_freq(profile),
                band_step_hz: profile.spacing_hz(),
            },
        }
    }

    pub fn set_band(&mut self, band: AudioBand) {
        self.band = band;
        self.telemetry.band_start_hz = band.base_freq(self.profile);
        self.reset_sync();
    }

    pub fn set_profile(&mut self, profile: ModulationProfile) {
        self.profile = profile;
        self.window_size = ((profile.window_sec() * self.sample_rate as f32).round() as usize).max(64);
        self.hop_size = ((profile.hop_sec() * self.sample_rate as f32).round() as usize).max(32);
        self.telemetry.bins = vec![0.0; profile.num_slots()];
        self.telemetry.band_start_hz = self.band.base_freq(profile);
        self.telemetry.band_step_hz = profile.spacing_hz();
        self.reset_sync();
    }

    pub fn reset_sync(&mut self) {
        self.receiving = false;
        self.seed_bytes.clear();
        self.hop_seed = None;
        self.wire_bytes.clear();
        self.pending_nibble = None;
        self.nibble_idx = 0;
        self.last_phys_a = 999;
        self.last_phys_b = 999;
        self.candidate = None;
        self.candidate_hits = 0;
        self.last_committed = None;
        self.silence_hops = 0;
        self.telemetry.state = "IDLE".into();
        self.telemetry.receiving_bytes = 0;
        self.telemetry.active_slots.clear();
    }

    pub fn telemetry(&self) -> &RxTelemetry {
        &self.telemetry
    }

    pub fn push_samples(
        &mut self,
        samples: &[f32],
        crypto: &mut SessionCrypto,
    ) -> Vec<Result<DecodedPacket, String>> {
        self.buf.extend_from_slice(samples);
        let mut results = Vec::new();

        while self.buf.len() >= self.window_size {
            let window: Vec<f32> = self.buf[..self.window_size].to_vec();
            self.buf.drain(..self.hop_size);
            if let Some(res) = self.process_window(&window, crypto) {
                results.push(res);
            }
        }
        results
    }

    /// Convenience helper for stateless/legacy tests using a raw MasterKey.
    pub fn push_samples_with_key(
        &mut self,
        samples: &[f32],
        key: &MasterKey,
    ) -> Vec<Result<DecodedPacket, String>> {
        let mut crypto = SessionCrypto::new(key.clone());
        crypto.set_ratchet_enabled(false);
        self.push_samples(samples, &mut crypto)
    }

    fn process_window(
        &mut self,
        window: &[f32],
        crypto: &mut SessionCrypto,
    ) -> Option<Result<DecodedPacket, String>> {
        let key = crypto.carrier_key().clone();
        let base = self.band.base_freq(self.profile);
        let step = self.profile.spacing_hz();
        let num_slots = self.profile.num_slots();

        let mut powers = vec![0.0f32; num_slots];
        let mut max_p = 0.0f32;
        for (slot, p_slot) in powers.iter_mut().enumerate() {
            let p = goertzel_power(window, base + (slot as f32) * step, self.sample_rate);
            *p_slot = p;
            if p > max_p {
                max_p = p;
            }
        }

        // Update normalized spectrum bins for live tactical waterfall
        let scale = max_p.max(1e-6);
        for (i, &p) in powers.iter().enumerate() {
            self.telemetry.bins[i] = (p / scale).sqrt().clamp(0.0, 1.0);
        }

        let sync = keyed_sync_slots(&key, self.profile);

        let detected: Option<(CandidateKind, f32, Vec<usize>)> = match self.profile {
            ModulationProfile::TurboDualBand => {
                let total_all: f32 = powers.iter().sum();

                // Check dual-tone START chord
                let p_start = powers[sync.start_a].min(powers[sync.start_b]);
                let p_end = powers[sync.end_a].min(powers[sync.end_b]);

                let mut best_a = 0usize;
                let mut best_pa = 0.0f32;
                let mut sum_a = 0.0f32;
                for (s, &p_s) in powers.iter().enumerate().take(DUAL_REPEAT_A + 1) {
                    sum_a += p_s;
                    if p_s > best_pa {
                        best_pa = p_s;
                        best_a = s;
                    }
                }

                let mut best_b = DUAL_BAND_B_BASE;
                let mut best_pb = 0.0f32;
                let mut sum_b = 0.0f32;
                for (s, &p_s) in powers.iter().enumerate().skip(DUAL_BAND_B_BASE).take(DUAL_REPEAT_B + 1 - DUAL_BAND_B_BASE) {
                    sum_b += p_s;
                    if p_s > best_pb {
                        best_pb = p_s;
                        best_b = s;
                    }
                }

                let start_noise =
                    ((total_all - powers[sync.start_a] - powers[sync.start_b]) / 36.0).max(1e-12);
                let end_noise =
                    ((total_all - powers[sync.end_a] - powers[sync.end_b]) / 36.0).max(1e-12);

                if p_start > 1e-8
                    && p_start > start_noise * 5.0
                    && p_start > best_pa * 1.4
                    && p_start > best_pb * 1.4
                {
                    let snr = 10.0 * (p_start / start_noise).log10();
                    Some((CandidateKind::Start, snr, vec![sync.start_a, sync.start_b]))
                } else if p_end > 1e-8
                    && p_end > end_noise * 5.0
                    && p_end > best_pa * 1.4
                    && p_end > best_pb * 1.4
                {
                    let snr = 10.0 * (p_end / end_noise).log10();
                    Some((CandidateKind::End, snr, vec![sync.end_a, sync.end_b]))
                } else {
                    let avg_a = ((sum_a - best_pa) / 16.0).max(1e-12);
                    let avg_b = ((sum_b - best_pb) / 16.0).max(1e-12);
                    if best_pa > 1e-8
                        && best_pb > 1e-8
                        && best_pa > avg_a * 4.5
                        && best_pb > avg_b * 4.5
                    {
                        let snr = 10.0 * ((best_pa / avg_a).min(best_pb / avg_b)).log10();
                        Some((CandidateKind::Dual(best_a, best_b), snr, vec![best_a, best_b]))
                    } else {
                        None
                    }
                }
            }
            ModulationProfile::RobustSingleBand => {
                let mut best_slot = 0usize;
                let mut best_power = 0.0f32;
                let mut total_power = 0.0f32;
                for (slot, &p) in powers.iter().enumerate() {
                    total_power += p;
                    if p > best_power {
                        best_power = p;
                        best_slot = slot;
                    }
                }
                let avg = ((total_power - best_power) / (num_slots as f32 - 1.0)).max(1e-12);
                if best_power > 1e-8 && best_power > avg * 5.0 {
                    let snr = 10.0 * (best_power / avg).log10();
                    let kind = if best_slot == sync.start_a {
                        CandidateKind::Start
                    } else if best_slot == sync.end_a {
                        CandidateKind::End
                    } else if best_slot <= SINGLE_REPEAT {
                        CandidateKind::Single(best_slot)
                    } else {
                        return None;
                    };
                    Some((kind, snr, vec![best_slot]))
                } else {
                    None
                }
            }
        };

        let Some((kind, snr, slots)) = detected else {
            self.candidate_hits = 0;
            self.silence_hops = self.silence_hops.saturating_add(1);
            if self.silence_hops >= 30 {
                self.last_committed = None;
            }
            if self.receiving && self.silence_hops >= 160 {
                // Dead carrier timeout
                self.reset_sync();
            }
            self.telemetry.state = if self.receiving {
                "CARRIER GAP".into()
            } else {
                "IDLE".into()
            };
            self.telemetry.active_slots.clear();
            return None;
        };

        self.silence_hops = 0;
        self.last_snr_db = snr;
        self.telemetry.snr_db = snr;
        self.telemetry.active_slots = slots;

        if self.candidate == Some(kind) {
            self.candidate_hits = self.candidate_hits.saturating_add(1);
        } else {
            self.candidate = Some(kind);
            self.candidate_hits = 1;
        }

        if self.candidate_hits == 3 && self.last_committed != Some(kind) {
            self.last_committed = Some(kind);
            return self.on_symbol(kind, crypto);
        }
        None
    }

    fn on_symbol(
        &mut self,
        kind: CandidateKind,
        crypto: &mut SessionCrypto,
    ) -> Option<Result<DecodedPacket, String>> {
        match kind {
            CandidateKind::Start => {
                self.receiving = true;
                self.seed_bytes.clear();
                self.hop_seed = None;
                self.wire_bytes.clear();
                self.pending_nibble = None;
                self.nibble_idx = 0;
                self.last_phys_a = 999;
                self.last_phys_b = 999;
                self.telemetry.state = "SYNC LOCKED".into();
                self.telemetry.receiving_bytes = 0;
                return None;
            }
            CandidateKind::End => {
                if !self.receiving {
                    return None;
                }
                self.receiving = false;
                let hop_seed = match self.hop_seed {
                    Some(s) => s,
                    None => {
                        self.telemetry.state = "IDLE".into();
                        return Some(Err("Truncated packet (missing hop seed)".into()));
                    }
                };
                let raw_wire = std::mem::take(&mut self.wire_bytes);
                self.telemetry.state = "DECODING".into();
                let res = Self::decode_and_decrypt(&raw_wire, hop_seed, self.last_snr_db, crypto);
                self.telemetry.state = "IDLE".into();
                self.telemetry.receiving_bytes = 0;
                return Some(res);
            }
            CandidateKind::Dual(slot_a, slot_b) => {
                if !self.receiving {
                    return None;
                }
                let key = crypto.carrier_key();

                let (perm_a, perm_b) = if let Some(hs) = self.hop_seed {
                    let byte_idx = self.wire_bytes.len();
                    (
                        dynamic_hop_table(key, hs, byte_idx * 2),
                        dynamic_hop_table(key, hs, byte_idx * 2 + 1),
                    )
                } else {
                    (
                        keyed_hop_table(key, b"BASE-DUAL-A2"),
                        keyed_hop_table(key, b"BASE-DUAL-B2"),
                    )
                };

                let target_a = if slot_a == DUAL_REPEAT_A {
                    let prev = self.last_phys_a;
                    self.last_phys_a = DUAL_REPEAT_A;
                    prev
                } else {
                    self.last_phys_a = slot_a;
                    slot_a
                };

                let target_b = if slot_b == DUAL_REPEAT_B {
                    let prev = self.last_phys_b;
                    self.last_phys_b = DUAL_REPEAT_B;
                    prev
                } else {
                    self.last_phys_b = slot_b;
                    slot_b
                };

                let hi = perm_a.iter().position(|&m| m == target_a)?;
                let rel_b = target_b.checked_sub(DUAL_BAND_B_BASE)?;
                let lo = perm_b.iter().position(|&m| m == rel_b)?;

                let byte = ((hi as u8) << 4) | (lo as u8);
                if self.hop_seed.is_none() {
                    self.seed_bytes.push(byte);
                    if self.seed_bytes.len() == 2 {
                        self.hop_seed = Some(u16::from_le_bytes([
                            self.seed_bytes[0],
                            self.seed_bytes[1],
                        ]));
                    }
                } else {
                    self.wire_bytes.push(byte);
                }
                self.telemetry.state = "RX FHSS".into();
                self.telemetry.receiving_bytes = self.wire_bytes.len();
            }
            CandidateKind::Single(slot) => {
                if !self.receiving {
                    return None;
                }
                let key = crypto.carrier_key();
                let perm = if let Some(hs) = self.hop_seed {
                    dynamic_hop_table(key, hs, self.nibble_idx)
                } else {
                    keyed_hop_table(key, b"BASE-SING-V2")
                };

                let target = if slot == SINGLE_REPEAT {
                    let prev = self.last_phys_a;
                    self.last_phys_a = SINGLE_REPEAT;
                    prev
                } else {
                    self.last_phys_a = slot;
                    slot
                };

                let nibble = perm.iter().position(|&m| m == target).map(|p| p as u8)?;

                if self.hop_seed.is_some() {
                    self.nibble_idx += 1;
                }

                match self.pending_nibble {
                    None => self.pending_nibble = Some(nibble),
                    Some(hi) => {
                        let byte = (hi << 4) | nibble;
                        self.pending_nibble = None;
                        if self.hop_seed.is_none() {
                            self.seed_bytes.push(byte);
                            if self.seed_bytes.len() == 2 {
                                self.hop_seed = Some(u16::from_le_bytes([
                                    self.seed_bytes[0],
                                    self.seed_bytes[1],
                                ]));
                            }
                        } else {
                            self.wire_bytes.push(byte);
                        }
                    }
                }
                self.telemetry.state = "RX FHSS".into();
                self.telemetry.receiving_bytes = self.wire_bytes.len();
            }
        }
        None
    }

    fn decode_and_decrypt(
        raw_wire: &[u8],
        hop_seed: u16,
        snr_db: f32,
        crypto: &mut SessionCrypto,
    ) -> Result<DecodedPacket, String> {
        let fec_payload = deinterleave_wire_bytes(raw_wire, crypto.carrier_key(), hop_seed);
        let (encrypted, fec_repaired) = fec_decode_with_stats(&fec_payload)
            .map_err(|e| format!("FEC failed ({} raw bytes): {e}", raw_wire.len()))?;

        let DecryptedEnvelope {
            envelope,
            seq,
            is_cover_layer,
            forward_secret,
        } = crypto
            .open_envelope(&encrypted)
            .map_err(|e| format!("Crypto failed: {e}"))?;

        match envelope.pkt_type {
            PKT_TEXT => Ok(DecodedPacket::Text {
                text: String::from_utf8_lossy(&envelope.body).to_string(),
                callsign: envelope.callsign,
                seq,
                ttl_secs: envelope.ttl_secs,
                flags: envelope.flags,
                is_cover_layer,
                forward_secret,
                fec_repaired,
                snr_db,
            }),
            PKT_DRAWING => {
                let mut pts = Vec::new();
                for chunk in envelope.body.as_chunks::<3>().0 {
                    pts.push(StrokePoint::unpack([chunk[0], chunk[1], chunk[2]]));
                }
                Ok(DecodedPacket::DrawingStrokes {
                    strokes: pts,
                    callsign: envelope.callsign,
                    seq,
                })
            }
            PKT_RGB_NONCE if envelope.body.len() == 12 => {
                let mut nonce = [0u8; 12];
                nonce.copy_from_slice(&envelope.body);
                Ok(DecodedPacket::RgbFrameNonce {
                    nonce,
                    callsign: envelope.callsign,
                    seq,
                })
            }
            PKT_BEACON => Ok(DecodedPacket::TacticalBeacon {
                code: String::from_utf8_lossy(&envelope.body).to_string(),
                callsign: envelope.callsign,
                seq,
                flags: envelope.flags,
                ttl_secs: envelope.ttl_secs,
            }),
            PKT_FILE if !envelope.body.is_empty() => {
                let name_len = envelope.body[0] as usize;
                if envelope.body.len() < 1 + name_len {
                    return Err("Corrupt file envelope".into());
                }
                let filename =
                    String::from_utf8_lossy(&envelope.body[1..1 + name_len]).to_string();
                let rest = &envelope.body[1 + name_len..];
                let bytes: Vec<u8> = if rest.len() >= 5 {
                    let orig_len = u32::from_le_bytes(rest[0..4].try_into().unwrap()) as usize;
                    let is_zlib = rest[4] & 1 == 1;
                    let raw = &rest[5..];
                    if orig_len > 4096 { return Err("FileDrop exceeds 4 KiB cap".into()); }
                    if is_zlib {
                        let mut dec = ZlibDecoder::new(raw);
                        let mut out = Vec::with_capacity(orig_len);
                        dec.read_to_end(&mut out).map_err(|_| "Corrupt compressed file payload".to_string())?;
                        if out.len() != orig_len { return Err("Decompressed file size mismatch".into()); }
                        out
                    } else { raw.to_vec() }
                } else { rest.to_vec() };
                let digest = Sha256::digest(&bytes);
                let sha256_short = hex::encode(&digest[..6]).to_uppercase();
                Ok(DecodedPacket::FileDrop {
                    filename,
                    bytes,
                    sha256_short,
                    callsign: envelope.callsign,
                    seq,
                    ttl_secs: envelope.ttl_secs,
                    fec_repaired,
                })
            }
            PKT_GRID if envelope.body.len() >= 21 => {
                let lat = f64::from_le_bytes(envelope.body[0..8].try_into().unwrap());
                let lon = f64::from_le_bytes(envelope.body[8..16].try_into().unwrap());
                let alt_m = f32::from_le_bytes(envelope.body[16..20].try_into().unwrap());
                let lbl_len = envelope.body[20] as usize;
                let end = (21 + lbl_len).min(envelope.body.len());
                let label = String::from_utf8_lossy(&envelope.body[21..end]).to_string();
                Ok(DecodedPacket::GridPin {
                    lat,
                    lon,
                    alt_m,
                    label,
                    callsign: envelope.callsign,
                    seq,
                    ttl_secs: envelope.ttl_secs,
                    flags: envelope.flags,
                })
            }
            PKT_ACK if envelope.body.len() >= 4 => {
                let acked_seq = u32::from_le_bytes(envelope.body[0..4].try_into().unwrap());
                Ok(DecodedPacket::DeliveryAck {
                    acked_seq,
                    from_callsign: envelope.callsign,
                    seq,
                })
            }
            PKT_X25519_PUB if envelope.body.len() == 32 => {
                let qr_payload = format!(
                    "{}{}",
                    crate::crypto::QR_PREFIX,
                    hex::encode(&envelope.body)
                );
                Ok(DecodedPacket::PeerPubKey {
                    qr_payload,
                    callsign: envelope.callsign,
                })
            }
            _ => Err("Unknown tactical packet type".into()),
        }
    }
}

/// Stateful Encrypted RGB SSTV Receiver.
pub struct RgbSstvReceiver {
    sample_rate: u32,
    px_samples: usize,
    buf: Vec<f32>,

    pub canvas_rgb: Vec<u8>,
    plan: RgbScramblePlan,
    tx_row: usize,
    sub_col: usize,
    in_frame_sync: bool,
    in_line_sync: bool,
    just_reset_frame: bool,
    px_phase: usize,
    noise_seed: u32,
}

impl RgbSstvReceiver {
    pub fn new(sample_rate: u32, key: &MasterKey) -> Self {
        let px_samples = (0.006 * sample_rate as f32) as usize;
        Self {
            sample_rate,
            px_samples,
            buf: Vec::with_capacity(px_samples * 2),
            canvas_rgb: vec![0u8; RGB_WIDTH * RGB_HEIGHT * 3],
            plan: RgbScramblePlan::generate(key, &[0u8; 12]),
            tx_row: 0,
            sub_col: 0,
            in_frame_sync: false,
            in_line_sync: false,
            just_reset_frame: false,
            px_phase: 0,
            noise_seed: 0xA5A5_1337,
        }
    }

    pub fn arm_with_nonce(&mut self, key: &MasterKey, frame_nonce: &[u8; 12]) {
        self.plan = RgbScramblePlan::generate(key, frame_nonce);
        self.tx_row = 0;
        self.sub_col = 0;
        self.px_phase = 0;
        self.buf.clear();
        self.in_frame_sync = false; self.in_line_sync = false; self.just_reset_frame = false;
    }
    pub fn reset_alignment(&mut self) { self.px_phase = 0; self.buf.clear(); self.in_frame_sync = false; self.in_line_sync = false; self.just_reset_frame = false; self.tx_row = 0; self.sub_col = 0; }

    pub fn clear_canvas(&mut self) {
        self.canvas_rgb.fill(0);
        self.tx_row = 0;
        self.sub_col = 0;
        self.reset_alignment();
    }

    pub fn current_row(&self) -> usize {
        self.tx_row
    }

    pub fn push_samples(&mut self, samples: &[f32]) -> bool {
        self.buf.extend_from_slice(samples);
        let mut updated = false;
        loop {
            if self.px_phase > 0 {
                if self.buf.is_empty() { break; }
                let n = self.px_phase.min(self.buf.len());
                self.buf.drain(..n); self.px_phase -= n; updated = true;
                if self.px_phase > 0 { break; }
                continue;
            }
            if self.buf.len() < self.px_samples { break; }
            let chunk: Vec<f32> = self.buf.drain(..self.px_samples).collect();
            self.process_pixel_slot(&chunk);
            updated = true;
        }
        updated
    }

    fn fast_rand_u8(&mut self) -> u8 {
        self.noise_seed ^= self.noise_seed << 13;
        self.noise_seed ^= self.noise_seed >> 17;
        self.noise_seed ^= self.noise_seed << 5;
        (self.noise_seed & 0xFF) as u8
    }

    fn process_pixel_slot(&mut self, chunk: &[f32]) {
        let p_frame = goertzel_power(chunk, FREQ_FRAME_SYNC, self.sample_rate);
        let p_line = goertzel_power(chunk, FREQ_LINE_SYNC, self.sample_rate);

        let mut powers = [0.0f32; 29];
        let mut best_i = 0usize;
        let mut best_p = 0.0f32;

        for (i, p_slot) in powers.iter_mut().enumerate() {
            let freq = FREQ_BLACK + (i as f32) * 50.0;
            let p = goertzel_power(chunk, freq, self.sample_rate);
            *p_slot = p;
            if p > best_p {
                best_p = p;
                best_i = i;
            }
        }

        if p_frame > 1e-6 && p_frame > best_p * 2.5 && p_frame > p_line * 1.8 {
            if !self.in_frame_sync {
                self.in_frame_sync = true;
                self.tx_row = 0;
                self.sub_col = 0;
                self.just_reset_frame = true;
                // frame sync duration is an exact multiple of pixel slots (TX side)
                self.px_phase = 0;
            }
            return;
        } else {
            self.in_frame_sync = false;
        }

        if p_line > 1e-6 && p_line > best_p * 2.5 {
            // line-sync rising edge only matters when we are not still inside the
            // frame-sync pulse (750 Hz and 1000 Hz leak into each other's Goertzel bins)
            let frame_leak = p_frame > best_p * 1.4;
            if !self.in_line_sync && !frame_leak {
                self.in_line_sync = true;
                self.sub_col = 0;
                self.px_phase = 0;
                if self.just_reset_frame {
                    self.just_reset_frame = false;
                } else {
                    self.tx_row = (self.tx_row + 1) % RGB_HEIGHT;
                }
            }
            return;
        } else {
            self.in_line_sync = false;
        }

        let norm_val: f32 = if best_p < 1e-7 {
            (self.fast_rand_u8() as f32 / 255.0) * 0.35
        } else {
            let refined_i = if best_i > 0 && best_i < 28 {
                let a = powers[best_i - 1].sqrt();
                let b = powers[best_i].sqrt();
                let c = powers[best_i + 1].sqrt();
                let denom = a - 2.0 * b + c;
                if denom.abs() > 1e-6 {
                    best_i as f32 + 0.5 * (a - c) / denom
                } else {
                    best_i as f32
                }
            } else {
                best_i as f32
            };
            let freq = FREQ_BLACK + refined_i * 50.0;
            ((freq - FREQ_BLACK) / (FREQ_WHITE - FREQ_BLACK)).clamp(0.0, 1.0)
        };

        let row_idx = self.tx_row % RGB_HEIGHT;
        let sub_idx = self.sub_col % (RGB_WIDTH * 3);
        let ch_slot = sub_idx / RGB_WIDTH;
        let px_slot = sub_idx % RGB_WIDTH;

        let actual_y = self.plan.row_order[row_idx];
        let actual_c = self.plan.channel_orders[row_idx][ch_slot];
        let actual_x = self.plan.pixel_orders[row_idx][px_slot];
        let inverted = self.plan.invert_mask[row_idx][sub_idx];

        let unscrambled = if inverted { 1.0 - norm_val } else { norm_val };
        self.canvas_rgb[(actual_y * RGB_WIDTH + actual_x) * 3 + actual_c] =
            (unscrambled.clamp(0.0, 1.0) * 255.0) as u8;

        self.sub_col += 1;
        if self.sub_col >= RGB_WIDTH * 3 {
            self.sub_col = 0;
            self.tx_row = (self.tx_row + 1) % RGB_HEIGHT;
        }
    }
}
