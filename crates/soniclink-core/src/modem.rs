use crate::crypto::{CryptoScrambler, MasterKey};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioBand {
    /// Audible chirps (1.0–3.6 kHz): longest range, works on all speakers/mics.
    Audible,
    /// Near-silent Ultrasonic (17.3–19.9 kHz): requires 48kHz hardware.
    Ultrasonic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModulationProfile {
    /// Dual-band parallel 16-FSK (~140 bps, 1 full byte per 56ms symbol).
    TurboDualBand,
    /// Single-band 16-FSK (~62 bps, +6 dB per-tone SNR for noisy/long-range links).
    RobustSingleBand,
}

impl AudioBand {
    pub fn base_freq(&self, profile: ModulationProfile) -> f32 {
        match (self, profile) {
            (AudioBand::Audible, ModulationProfile::TurboDualBand) => 1000.0,
            (AudioBand::Ultrasonic, ModulationProfile::TurboDualBand) => 17300.0,
            (AudioBand::Audible, ModulationProfile::RobustSingleBand) => 1100.0,
            (AudioBand::Ultrasonic, ModulationProfile::RobustSingleBand) => 18000.0,
        }
    }
}

impl ModulationProfile {
    pub fn spacing_hz(&self) -> f32 {
        match self {
            ModulationProfile::TurboDualBand => 70.0,
            ModulationProfile::RobustSingleBand => 100.0,
        }
    }

    pub fn window_sec(&self) -> f32 {
        match self {
            ModulationProfile::TurboDualBand => 1.0 / 35.0, // ~28.57ms -> Hann null at ±70 Hz
            ModulationProfile::RobustSingleBand => 0.020,   // 20ms -> Hann null at ±100 Hz
        }
    }

    pub fn hop_sec(&self) -> f32 {
        match self {
            ModulationProfile::TurboDualBand => 0.0125,
            ModulationProfile::RobustSingleBand => 0.010,
        }
    }

    pub fn symbol_sec(&self, band: AudioBand) -> f32 {
        match (self, band) {
            (ModulationProfile::TurboDualBand, AudioBand::Audible) => 0.056,
            (ModulationProfile::TurboDualBand, AudioBand::Ultrasonic) => 0.064,
            (ModulationProfile::RobustSingleBand, AudioBand::Audible) => 0.068,
            (ModulationProfile::RobustSingleBand, AudioBand::Ultrasonic) => 0.080,
        }
    }

    pub fn num_slots(&self) -> usize {
        match self {
            ModulationProfile::TurboDualBand => 38,
            ModulationProfile::RobustSingleBand => 20,
        }
    }
}

// Single-band slot constants
pub const SINGLE_REPEAT: usize = 16;

// Dual-band slot constants
pub const DUAL_REPEAT_A: usize = 16;
pub const DUAL_SYNC_BASE: usize = 17; // 17..=20
pub const DUAL_BAND_B_BASE: usize = 21; // 21..=36
pub const DUAL_REPEAT_B: usize = 37;

#[derive(Clone, Copy, Debug)]
pub struct KeyedSyncSlots {
    pub start_a: usize,
    pub start_b: usize,
    pub end_a: usize,
    pub end_b: usize,
}

/// Derives keyed START/END sync slots from MasterKey so no fixed unencrypted
/// preamble tones betray the protocol on a spectrum analyzer.
pub fn keyed_sync_slots(key: &MasterKey, profile: ModulationProfile) -> KeyedSyncSlots {
    match profile {
        ModulationProfile::TurboDualBand => {
            let mut sc = CryptoScrambler::new(key, b"SYNC-DUAL-V2");
            let perm = sc.permutation(4);
            KeyedSyncSlots {
                start_a: DUAL_SYNC_BASE + perm[0],
                start_b: DUAL_SYNC_BASE + perm[1],
                end_a: DUAL_SYNC_BASE + perm[2],
                end_b: DUAL_SYNC_BASE + perm[3],
            }
        }
        ModulationProfile::RobustSingleBand => {
            let mut sc = CryptoScrambler::new(key, b"SYNC-SING-V2");
            let perm = sc.permutation(3);
            KeyedSyncSlots {
                start_a: 17 + perm[0],
                start_b: 17 + perm[0],
                end_a: 17 + perm[1],
                end_b: 17 + perm[1],
            }
        }
    }
}

/// Derives a secret, bijective 16-tone frequency map from MasterKey + nonce12.
pub fn keyed_hop_table(key: &MasterKey, hop_nonce: &[u8; 12]) -> [usize; 16] {
    let mut scrambler = CryptoScrambler::new(key, hop_nonce);
    let perm = scrambler.permutation(16);
    let mut table = [0usize; 16];
    table.copy_from_slice(&perm);
    table
}

/// Derives the per-symbol dynamic 16-tone permutation for step `sym_index`.
pub fn dynamic_hop_table(key: &MasterKey, hop_seed: u16, sym_index: usize) -> [usize; 16] {
    let mut nonce12 = [0u8; 12];
    nonce12[..6].copy_from_slice(b"DYNFHS");
    nonce12[6..8].copy_from_slice(&hop_seed.to_le_bytes());
    nonce12[8..12].copy_from_slice(&(sym_index as u32).to_le_bytes());
    keyed_hop_table(key, &nonce12)
}

#[derive(Clone, Copy, Debug)]
pub struct TxConfig {
    pub band: AudioBand,
    pub profile: ModulationProfile,
    pub stealth_cloak: bool,
}

impl Default for TxConfig {
    fn default() -> Self {
        Self {
            band: AudioBand::Audible,
            profile: ModulationProfile::TurboDualBand,
            stealth_cloak: false,
        }
    }
}

/// Generates continuous-phase FSK PCM samples (f32 in -1.0..1.0) with:
/// - Keyed START/END sync slots (no fixed signature frequencies)
/// - Ephemeral 16-bit `hop_seed` + per-symbol Dynamic FHSS
/// - Optional LPI Pink-Noise Acoustic Cloak
pub fn modulate_fsk_v2(
    wire_bytes: &[u8],
    key: &MasterKey,
    hop_seed: u16,
    cfg: TxConfig,
    sample_rate: u32,
) -> Vec<f32> {
    let sync = keyed_sync_slots(key, cfg.profile);
    let sym_samples = (cfg.profile.symbol_sec(cfg.band) * sample_rate as f32) as usize;
    let base = cfg.band.base_freq(cfg.profile);
    let step = cfg.profile.spacing_hz();
    let two_pi_over_sr = 2.0 * PI / sample_rate as f32;

    let seed_bytes = hop_seed.to_le_bytes();

    let mut pcm = match cfg.profile {
        ModulationProfile::TurboDualBand => {
            // Each symbol holds (slot_a, slot_b, duration_samples)
            let mut frames: Vec<(usize, usize, usize)> = Vec::with_capacity(wire_bytes.len() + 4);
            frames.push((sync.start_a, sync.start_b, (sym_samples * 5) / 2));

            let base_perm_a = keyed_hop_table(key, b"BASE-DUAL-A2");
            let base_perm_b = keyed_hop_table(key, b"BASE-DUAL-B2");

            let mut last_phys_a = 999usize;
            let mut last_phys_b = 999usize;

            for (idx, &byte) in seed_bytes.iter().chain(wire_bytes.iter()).enumerate() {
                let hi = ((byte >> 4) & 0x0F) as usize;
                let lo = (byte & 0x0F) as usize;

                let (perm_a, perm_b) = if idx < 2 {
                    (base_perm_a, base_perm_b)
                } else {
                    let data_idx = idx - 2;
                    (
                        dynamic_hop_table(key, hop_seed, data_idx * 2),
                        dynamic_hop_table(key, hop_seed, data_idx * 2 + 1),
                    )
                };

                let target_a = perm_a[hi];
                let slot_a = if target_a == last_phys_a {
                    last_phys_a = DUAL_REPEAT_A;
                    DUAL_REPEAT_A
                } else {
                    last_phys_a = target_a;
                    target_a
                };

                let target_b = DUAL_BAND_B_BASE + perm_b[lo];
                let slot_b = if target_b == last_phys_b {
                    last_phys_b = DUAL_REPEAT_B;
                    DUAL_REPEAT_B
                } else {
                    last_phys_b = target_b;
                    target_b
                };

                frames.push((slot_a, slot_b, sym_samples));
            }

            frames.push((sync.end_a, sync.end_b, sym_samples * 2));

            let total_samples: usize = frames.iter().map(|&(_, _, len)| len).sum();
            let mut out = Vec::with_capacity(total_samples);
            let mut phase_a: f32 = 0.0;
            let mut phase_b: f32 = 0.0;
            let tone_amp = if cfg.stealth_cloak { 0.24 } else { 0.37 };

            for (idx, &(sa, sb, count)) in frames.iter().enumerate() {
                let inc_a = (base + sa as f32 * step) * two_pi_over_sr;
                let inc_b = (base + sb as f32 * step) * two_pi_over_sr;
                for s in 0..count {
                    let mut env = tone_amp;
                    if idx == 0 && s < 200 {
                        env *= s as f32 / 200.0;
                    } else if idx == frames.len() - 1 && s > count.saturating_sub(200) {
                        env *= (count - s) as f32 / 200.0;
                    }
                    out.push((phase_a.sin() + phase_b.sin()) * env);
                    phase_a = (phase_a + inc_a) % (2.0 * PI);
                    phase_b = (phase_b + inc_b) % (2.0 * PI);
                }
            }
            out
        }
        ModulationProfile::RobustSingleBand => {
            let mut frames: Vec<(usize, usize)> = Vec::with_capacity(wire_bytes.len() * 2 + 6);
            frames.push((sync.start_a, (sym_samples * 5) / 2));

            let base_perm = keyed_hop_table(key, b"BASE-SING-V2");
            let mut last_phys = 999usize;
            let mut nibble_idx = 0usize;

            for &byte in seed_bytes.iter().chain(wire_bytes.iter()) {
                for nibble in [(byte >> 4) & 0x0F, byte & 0x0F] {
                    let perm = if nibble_idx < 4 {
                        base_perm
                    } else {
                        dynamic_hop_table(key, hop_seed, nibble_idx - 4)
                    };
                    nibble_idx += 1;

                    let target = perm[nibble as usize];
                    let slot = if target == last_phys {
                        last_phys = SINGLE_REPEAT;
                        SINGLE_REPEAT
                    } else {
                        last_phys = target;
                        target
                    };
                    frames.push((slot, sym_samples));
                }
            }

            frames.push((sync.end_a, sym_samples * 2));

            let total_samples: usize = frames.iter().map(|&(_, len)| len).sum();
            let mut out = Vec::with_capacity(total_samples);
            let mut phase: f32 = 0.0;
            let tone_amp = if cfg.stealth_cloak { 0.45 } else { 0.74 };

            for (idx, &(slot, count)) in frames.iter().enumerate() {
                let inc = (base + slot as f32 * step) * two_pi_over_sr;
                for s in 0..count {
                    let mut env = tone_amp;
                    if idx == 0 && s < 200 {
                        env *= s as f32 / 200.0;
                    } else if idx == frames.len() - 1 && s > count.saturating_sub(200) {
                        env *= (count - s) as f32 / 200.0;
                    }
                    out.push(phase.sin() * env);
                    phase = (phase + inc) % (2.0 * PI);
                }
            }
            out
        }
    };

    if cfg.stealth_cloak {
        apply_lpi_pink_cloak(&mut pcm, cfg.band, sample_rate);
    }

    pcm
}

/// Mixes gentle split-spectrum 1/f pink rain/HVAC camouflage noise that stays
/// outside the active signal passband so human ears hear ambient room static
/// while the Goertzel bins inside the signal band retain crisp SNR.
fn apply_lpi_pink_cloak(pcm: &mut [f32], band: AudioBand, sample_rate: u32) {
    if pcm.is_empty() {
        return;
    }
    let sr = sample_rate as f32;
    // Generate raw pink noise via Paul Kellet's 7-pole approximation
    let mut b0 = 0.0f32;
    let mut b1 = 0.0f32;
    let mut b2 = 0.0f32;
    let mut b3 = 0.0f32;
    let mut b4 = 0.0f32;
    let mut b5 = 0.0f32;
    let mut b6 = 0.0f32;

    // 1-pole lowpass (< 750 Hz warm rumble) + highpass (> 4200 Hz soft rain hiss)
    let lp_alpha = (2.0 * PI * 700.0 / sr).clamp(0.01, 0.9);
    let hp_alpha = (1.0 / (1.0 + 2.0 * PI * 4300.0 / sr)).clamp(0.05, 0.95);
    let mut lp_state = 0.0f32;
    let mut hp_state = 0.0f32;
    let mut prev_pink = 0.0f32;

    let mut rng_buf = vec![0u8; 256];
    let mut rng_idx = rng_buf.len();
    let mut next_white = || -> f32 {
        if rng_idx + 2 > rng_buf.len() {
            OsRng.fill_bytes(&mut rng_buf);
            rng_idx = 0;
        }
        let v = i16::from_le_bytes([rng_buf[rng_idx], rng_buf[rng_idx + 1]]);
        rng_idx += 2;
        v as f32 / 32768.0
    };

    let n = pcm.len();
    let fade = (0.04 * sr) as usize;

    for (i, sample) in pcm.iter_mut().enumerate() {
        let white = next_white();
        b0 = 0.99886 * b0 + white * 0.0555179;
        b1 = 0.99332 * b1 + white * 0.0750759;
        b2 = 0.96900 * b2 + white * 0.1538520;
        b3 = 0.86650 * b3 + white * 0.3104856;
        b4 = 0.55000 * b4 + white * 0.5329522;
        b5 = -0.7616 * b5 - white * 0.0168980;
        let pink = (b0 + b1 + b2 + b3 + b4 + b5 + b6 + white * 0.5362) * 0.11;
        b6 = white * 0.115926;

        // Low-frequency warm room hum + high-frequency soft rain hiss (leaves 950..3800 Hz clean!)
        lp_state += lp_alpha * (pink - lp_state);
        hp_state = hp_alpha * (hp_state + pink - prev_pink);
        prev_pink = pink;

        let mask = match band {
            AudioBand::Audible => (lp_state * 0.85 + hp_state * 0.55) * 0.45,
            AudioBand::Ultrasonic => (lp_state * 0.9 + hp_state * 0.35) * 0.30,
        };

        let mut env = 1.0f32;
        if fade > 0 && i < fade {
            env = i as f32 / fade as f32;
        } else if fade > 0 && i > n.saturating_sub(fade) {
            env = (n - i) as f32 / fade as f32;
        }

        *sample = (*sample + mask * env).clamp(-0.98, 0.98);
    }
}

/// Legacy single-band modulator kept for backwards-compatible callers/tests.
pub fn modulate_fsk(
    data: &[u8],
    key: &MasterKey,
    hop_nonce: &[u8; 12],
    band: AudioBand,
    sample_rate: u32,
) -> Vec<f32> {
    let mut seed_bytes = [0u8; 2];
    seed_bytes.copy_from_slice(&hop_nonce[..2]);
    let hop_seed = u16::from_le_bytes(seed_bytes);
    modulate_fsk_v2(
        data,
        key,
        hop_seed,
        TxConfig {
            band,
            profile: ModulationProfile::RobustSingleBand,
            stealth_cloak: false,
        },
        sample_rate,
    )
}

/// Exact Hann-windowed Goertzel power detector (clean sidelobe rejection at any sample rate).
pub fn goertzel_power(samples: &[f32], target_freq: f32, sample_rate: u32) -> f32 {
    let n = samples.len();
    if n == 0 {
        return 0.0;
    }
    let nf = n as f32;
    let omega = 2.0 * PI * target_freq / sample_rate as f32;
    let coeff = 2.0 * omega.cos();
    let hann_step = 2.0 * PI / (nf - 1.0).max(1.0);

    let (mut q1, mut q2) = (0.0f32, 0.0f32);
    for (i, &sample) in samples.iter().enumerate() {
        let w = 0.5 * (1.0 - (hann_step * i as f32).cos());
        let q0 = coeff * q1 - q2 + (sample * w);
        q2 = q1;
        q1 = q0;
    }
    (q1 * q1 + q2 * q2 - q1 * q2 * coeff).max(0.0) / (nf * nf)
}
