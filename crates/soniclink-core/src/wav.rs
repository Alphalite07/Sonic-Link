use std::f32::consts::PI;

/// Encodes mono f32 samples (-1.0..1.0) into a standard 16-bit PCM RIFF/WAVE file.
pub fn encode_wav_pcm16(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2;
    let block_align: u16 = 2;

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // Mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes()); // 16-bit
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for &s in samples {
        let clamped = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        out.extend_from_slice(&clamped.to_le_bytes());
    }
    out
}

/// Decodes PCM16 or IEEE Float32 WAV bytes into mono f32 samples and sample rate.
pub fn decode_wav(bytes: &[u8]) -> Result<(Vec<f32>, u32), String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("Invalid RIFF/WAVE header".into());
    }

    let mut pos = 12usize;
    let mut audio_format: u16 = 0;
    let mut channels: u16 = 0;
    let mut sample_rate: u32 = 0;
    let mut bits_per_sample: u16 = 0;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        if pos + size > bytes.len() {
            break;
        }
        let chunk = &bytes[pos..pos + size];

        if id == b"fmt " && chunk.len() >= 16 {
            audio_format = u16::from_le_bytes([chunk[0], chunk[1]]);
            channels = u16::from_le_bytes([chunk[2], chunk[3]]);
            sample_rate = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            bits_per_sample = u16::from_le_bytes([chunk[14], chunk[15]]);
        } else if id == b"data" {
            data_slice = Some(chunk);
        }

        pos += size + (size & 1);
    }

    let data = data_slice.ok_or("Missing WAVE data chunk")?;
    if channels == 0 || sample_rate == 0 {
        return Err("Invalid WAVE fmt metadata".into());
    }

    let ch = channels as usize;
    let samples = match (audio_format, bits_per_sample) {
        (1, 16) => {
            let mut out = Vec::with_capacity(data.len() / (2 * ch));
            for frame in data.chunks_exact(2 * ch) {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let s = i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]);
                    sum += s as f32 / 32768.0;
                }
                out.push(sum / ch as f32);
            }
            out
        }
        (1, 24) => {
            let mut out = Vec::with_capacity(data.len() / (3 * ch));
            for frame in data.chunks_exact(3 * ch) {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let b = &frame[c * 3..c * 3 + 3];
                    let v = (b[0] as i32) | ((b[1] as i32) << 8) | ((b[2] as i32) << 16);
                    let v = if v & 0x80_0000 != 0 { v | !0xFF_FFFF } else { v };
                    sum += v as f32 / 8_388_608.0;
                }
                out.push(sum / ch as f32);
            }
            out
        }
        (3, 32) => {
            let mut out = Vec::with_capacity(data.len() / (4 * ch));
            for frame in data.chunks_exact(4 * ch) {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let s = f32::from_le_bytes([
                        frame[c * 4],
                        frame[c * 4 + 1],
                        frame[c * 4 + 2],
                        frame[c * 4 + 3],
                    ]);
                    sum += s;
                }
                out.push(sum / ch as f32);
            }
            out
        }
        _ => {
            return Err(format!(
                "Unsupported WAV format={audio_format}, bits={bits_per_sample} (need PCM16, PCM24 or Float32)"
            ))
        }
    };

    Ok((samples, sample_rate))
}

/// Linear resampler so any 22.05/44.1/48 kHz carrier WAV cleanly aligns to target sample rate.
pub fn resample_linear(samples: &[f32], src_sr: u32, dst_sr: u32) -> Vec<f32> {
    if src_sr == dst_sr || samples.is_empty() {
        return samples.to_vec();
    }
    let ratio = src_sr as f64 / dst_sr as f64;
    let out_len = ((samples.len() as f64) / ratio).ceil() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos = i as f64 * ratio;
        let idx = src_pos.floor() as usize;
        let frac = (src_pos - idx as f64) as f32;
        let a = samples[idx.min(samples.len() - 1)];
        let b = samples[(idx + 1).min(samples.len() - 1)];
        out.push(a + (b - a) * frac);
    }
    out
}

/// 4th-order Butterworth-like cascaded biquad low-pass filter to clear the
/// ultrasonic spectrum (>15 kHz) in a carrier WAV without affecting audible speech/music.
fn lowpass_biquad_cascade(samples: &mut [f32], sample_rate: u32, cutoff_hz: f32) {
    let omega = 2.0 * PI * cutoff_hz / sample_rate as f32;
    let cos_w = omega.cos();
    let sin_w = omega.sin();
    let q = std::f32::consts::FRAC_1_SQRT_2;
    let alpha = sin_w / (2.0 * q);

    let b0 = (1.0 - cos_w) * 0.5;
    let b1 = 1.0 - cos_w;
    let b2 = (1.0 - cos_w) * 0.5;
    let a0 = 1.0 + alpha;
    let a1 = -2.0 * cos_w;
    let a2 = 1.0 - alpha;

    let (b0, b1, b2, a1, a2) = (b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0);

    for _pass in 0..2 {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for s in samples.iter_mut() {
            let x0 = *s;
            let y0 = b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
            x2 = x1;
            x1 = x0;
            y2 = y1;
            y1 = y0;
            *s = y0;
        }
    }
}

/// Embeds an ultrasonic (17.3–19.9 kHz) 48 kHz encrypted payload invisibly inside
/// an ordinary audio WAV carrier (music, voice memo, ambient sound) by clearing >14.5 kHz
/// harmonics and mixing the ultrasonic FHSS signal at stealth amplitude.
pub fn embed_ultrasonic_in_wav_carrier(
    carrier_wav_bytes: &[u8],
    ultrasonic_pcm_48k: &[f32],
) -> Result<Vec<u8>, String> {
    let (raw_carrier, sr) = decode_wav(carrier_wav_bytes)?;
    let mut carrier = resample_linear(&raw_carrier, sr, 48_000);
    lowpass_biquad_cascade(&mut carrier, 48_000, 14_200.0);

    // Ensure carrier is long enough to hold a 0.15s lead-in + full ultrasonic burst + 0.15s tail
    let lead = (0.15 * 48_000.0) as usize;
    let needed = lead + ultrasonic_pcm_48k.len() + lead;
    if carrier.len() < needed {
        carrier.resize(needed, 0.0);
    }

    // Gentle carrier headroom scaling so ultrasonic tones never clip
    for s in carrier.iter_mut() {
        *s *= 0.68;
    }
    for (i, &u) in ultrasonic_pcm_48k.iter().enumerate() {
        carrier[lead + i] = (carrier[lead + i] + u * 0.35).clamp(-0.98, 0.98);
    }

    Ok(encode_wav_pcm16(&carrier, 48_000))
}

/// Procedural cover-audio preset kind for Stego-WAV dead drops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverPreset { Rain, Pad, Vinyl }

impl CoverPreset {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "rain" | "soft-rain" => Some(Self::Rain),
            "pad" | "ambient-pad" => Some(Self::Pad),
            "vinyl" | "vinyl-hum" => Some(Self::Vinyl),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self { Self::Rain => "Soft Rain", Self::Pad => "Ambient Pad", Self::Vinyl => "Vinyl Hum" }
    }
}

/// Deterministic (seeded) procedural cover audio at <=14.2 kHz only, so the
/// ultrasonic stego band 17.3-19.9 kHz stays empty and commits no clipping.
pub fn generate_cover_audio(preset: CoverPreset, sample_rate: u32, seconds: f32) -> Vec<f32> {
    let sr = sample_rate.max(8000);
    let n = ((seconds.max(0.5)) * sr as f32) as usize;
    let mut state: u32 = match preset {
        CoverPreset::Rain => 0x2545_F491,
        CoverPreset::Pad => 0x9E37_79B9,
        CoverPreset::Vinyl => 0x85EB_CA6B,
    };
    let mut next = move || -> f32 {
        state ^= state << 13; state ^= state >> 17; state ^= state << 5;
        (state as f32 / u32::MAX as f32) * 2.0 - 1.0
    };
    let mut out = Vec::with_capacity(n);
    let (mut b0, mut b1, mut b2, mut b3, mut b4, mut b5, mut lp, mut prev) =
        (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let lp_a = 0.55f32;
    for i in 0..n {
        let t = i as f32 / sr as f32;
        let env = ((i as f32 / (0.05 * sr as f32)).min(1.0)
            * ((n - i) as f32 / (0.05 * sr as f32)).min(1.0)).clamp(0.0, 1.0);
        let s = match preset {
            CoverPreset::Rain => {
                let w = next();
                b0 = 0.99886 * b0 + w * 0.0555179;
                b1 = 0.99332 * b1 + w * 0.0750759;
                b2 = 0.96900 * b2 + w * 0.153852;
                b3 = 0.86650 * b3 + w * 0.3104856;
                b4 = 0.55000 * b4 + w * 0.5329522;
                b5 = -0.7616 * b5 - w * 0.0168980;
                let pink = (b0 + b1 + b2 + b3 + b4 + b5 + w * 0.5362) * 0.11;
                lp += lp_a * (pink - lp);
                lp * 1.4 + (w - prev) * 0.04
            }
            CoverPreset::Pad => {
                let chord = 0.30 * (2.0 * PI * 220.0 * t).sin()
                    + 0.22 * (2.0 * PI * 277.18 * t).sin()
                    + 0.18 * (2.0 * PI * 329.63 * t).sin()
                    + 0.10 * (2.0 * PI * 440.0 * t).sin();
                let drift = 0.85 + 0.15 * (2.0 * PI * 0.07 * t).sin();
                chord * drift + next() * 0.01
            }
            CoverPreset::Vinyl => {
                let hum = 0.10 * (2.0 * PI * 50.0 * t).sin() + 0.05 * (2.0 * PI * 150.0 * t).sin();
                let crackle = if next() > 0.998 { next() * 0.5 } else { 0.0 };
                hum + next() * 0.03 + crackle
            }
        };
        prev = s;
        out.push((s * env * 0.6).clamp(-0.9, 0.9));
    }
    lowpass_biquad_cascade(&mut out, sr, 14_200.0);
    out
}

/// Convenience: procedural cover preset encoded as a PCM16 WAV file.
pub fn generate_cover_wav(preset: CoverPreset, sample_rate: u32, seconds: f32) -> Vec<u8> {
    encode_wav_pcm16(&generate_cover_audio(preset, sample_rate, seconds), sample_rate)
}

