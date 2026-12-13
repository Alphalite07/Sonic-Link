//! SonicLink scriptable CLI backed directly by `soniclink-core`.
//! Commands: keygen / encode / decode / stego-embed / stego-extract / bench / cover.
use soniclink_core::crypto::{base64_encode, bech32_encode_psk, MasterKey};
use soniclink_core::engine::{SonicEngine, SonicEvent};
use soniclink_core::wav::{decode_wav, encode_wav_pcm16, generate_cover_wav, CoverPreset};
use std::io::Read;
use std::process::exit;

fn usage() -> ! {
    eprintln!(
        "SonicLink CLI (acoustic COMSEC, offline)\n\n\
USAGE:\n  soniclink keygen [--format hex|base64|bech32]\n  soniclink encode --key <hex|base64|bech32> --text \"...\" --out file.wav [--band aud|ult] [--profile turbo|robust] [--cloak] [--cover \"...\"]\n  soniclink decode --key <...> --in file.wav [--out text.txt]\n  soniclink stego-embed --key <...> --text \"...\" --in carrier.wav|--procedural rain|pad|vinyl --out stego.wav [--seconds N]\n  soniclink stego-extract --key <...> --in stego.wav [--out text.txt]\n  soniclink cover --preset rain|pad|vinyl --out cover.wav [--seconds N]\n  soniclink bench [--snr -5,0,5,10,20]\n"
    );
    exit(2);
}

struct Args {
    pos: Vec<String>,
    map: std::collections::HashMap<String, String>,
    flags: std::collections::HashSet<String>,
}
impl Args {
    fn parse() -> Self {
        let raw: Vec<String> = std::env::args().skip(1).collect();
        let mut pos = Vec::new();
        let mut map = std::collections::HashMap::new();
        let mut flags = std::collections::HashSet::new();
        let mut i = 0;
        while i < raw.len() {
            let a = &raw[i];
            if let Some(k) = a.strip_prefix("--") {
                if i + 1 < raw.len() && !raw[i + 1].starts_with("--") {
                    map.insert(k.to_string(), raw[i + 1].clone());
                    i += 2;
                    continue;
                }
                flags.insert(k.to_string());
            } else {
                pos.push(a.clone());
            }
            i += 1;
        }
        Self { pos, map, flags }
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.map.get(k).map(|s| s.as_str())
    }
    fn req(&self, k: &str) -> &str {
        self.get(k).unwrap_or_else(|| {
            eprintln!("missing required --{k}");
            exit(2);
        })
    }
    fn has(&self, k: &str) -> bool {
        self.flags.contains(k)
    }
}

fn engine_with(key: &str) -> SonicEngine {
    let mut e = SonicEngine::new(48_000);
    e.callsign_set("CLI");
    if let Err(err) = e.import_psk(key) {
        eprintln!("invalid --key: {err}");
        exit(2);
    }
    e
}

trait CallsignSet {
    fn callsign_set(&mut self, s: &str);
}
impl CallsignSet for SonicEngine {
    fn callsign_set(&mut self, s: &str) {
        self.set_callsign(s);
    }
}

fn read_file(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| {
        eprintln!("cannot read {path}: {e}");
        exit(2);
    })
}
fn write_file(path: &str, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap_or_else(|e| {
        eprintln!("cannot write {path}: {e}");
        exit(2);
    });
}
fn read_text_in(path: &str) -> String {
    if path == "-" {
        let mut s = String::new();
        let _ = std::io::stdin().read_to_string(&mut s);
        s.trim_end_matches(['\n', '\r']).to_string()
    } else {
        String::from_utf8_lossy(&read_file(path)).trim_end_matches(['\n', '\r']).to_string()
    }
}

fn texts(ev: &[SonicEvent]) -> Vec<String> {
    ev.iter()
        .filter_map(|e| match e {
            SonicEvent::Text { text, .. } => Some(text.clone()),
            SonicEvent::Beacon { code, .. } => Some(code.clone()),
            _ => None,
        })
        .collect()
}
fn emit_texts(ev: &[SonicEvent], out: Option<&str>) {
    let t = texts(ev);
    if t.is_empty() {
        eprintln!("(no authenticated message decoded — wrong key, band/profile, or too much noise)");
        exit(1);
    }
    let joined = t.join("\n");
    if let Some(p) = out {
        write_file(p, joined.as_bytes());
        println!("wrote {} message(s) to {p}", t.len());
    } else {
        println!("{joined}");
    }
}
fn apply_modem(e: &mut SonicEngine, a: &Args) {
    let band = a.get("band").unwrap_or("aud");
    e.set_band(band.eq_ignore_ascii_case("ult") || band.eq_ignore_ascii_case("ultrasonic"));
    let prof = a.get("profile").unwrap_or("turbo");
    e.set_profile(!prof.eq_ignore_ascii_case("robust"));
    if a.has("cloak") {
        e.set_stealth_cloak(true);
    }
}

fn snr_noise(snr_db: f32, seed: &mut u32) -> f32 {
    // Signal RMS is roughly 0.3 for the modem tones; noise amp from target SNR.
    let sig_rms = 0.3f32;
    let ratio = 10f32.powf(-snr_db / 20.0);
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    ((*seed as f32 / u32::MAX as f32) - 0.5) * 2.0 * sig_rms * ratio
}

fn bench() -> ! {
    println!("# SonicLink benchmark — simulated acoustic channel (48 kHz, loopback PCM)\n");
    println!("| Profile | Band | SNR dB | Drift ppm | Burst ms | Result | Time (s) |");
    println!("|---|---|---:|---:|---:|---|---:|");
    let msg = "BENCH-MSG";
    let cases: &[(bool, bool, f32, i32, usize)] = &[
        (false, true, 20.0, 0, 0),
        (false, true, 0.0, 0, 0),
        (false, false, 0.0, 0, 0),
        (true, true, 10.0, 0, 0),
        (true, false, 0.0, 0, 0),
        (false, true, 10.0, 100, 0),
        (false, false, 10.0, -100, 0),
        (false, false, 10.0, 0, 30),
        (true, false, 10.0, 100, 0),
    ];
    for &(ult, turbo, snr, drift, burst_ms) in cases {
        let key = MasterKey::generate_random();
        let hexk = hex::encode(key.as_bytes());
        let mut tx = engine_with(&hexk);
        let mut rx = engine_with(&hexk);
        tx.set_band(ult);
        rx.set_band(ult);
        tx.set_profile(turbo);
        rx.set_profile(turbo);
        let t0 = std::time::Instant::now();
        let ok = match tx.encode_text_tactical(msg, 0, false, false, None, 48_000) {
            Ok((mut pcm, _)) => {
                if drift != 0 {
                    let dst = 48_000f64 * (1.0 + drift as f64 / 1_000_000.0);
                    pcm = soniclink_core::wav::resample_linear(&pcm, 48_000, dst as u32);
                }
                let mut air = vec![0.0f32; 2400];
                let mut seed = 0xBEEF_u32.wrapping_add(snr as u32 * 7919);
                for s in &pcm {
                    air.push((s * 0.5 + snr_noise(snr, &mut seed)).clamp(-1.0, 1.0));
                }
                if burst_ms > 0 {
                    let start = air.len() / 2;
                    let n = ((burst_ms as f32 / 1000.0) * 48_000.0) as usize;
                    for i in start..(start + n).min(air.len()) {
                        air[i] = snr_noise(-6.0, &mut seed);
                    }
                }
                air.extend(vec![0.0f32; 2400]);
                let ev = rx.push_mic_samples(&air);
                texts(&ev).iter().any(|t| t == msg)
            }
            Err(_) => false,
        };
        let elapsed = t0.elapsed().as_secs_f32();
        println!(
            "| {} | {} | {} | {} | {} | {} | {:.3} |",
            if turbo { "Turbo" } else { "Robust" },
            if ult { "Ultrasonic" } else { "Audible" },
            snr as i32,
            drift,
            burst_ms,
            if ok { "PASS" } else { "FAIL" },
            elapsed
        );
    }
    exit(0);
}

fn main() {
    let a = Args::parse();
    let cmd = a.pos.first().map(|s| s.as_str()).unwrap_or("");
    match cmd {
        "keygen" => {
            let k = MasterKey::generate_random();
            let bytes = k.as_bytes();
            match a.get("format").unwrap_or("hex") {
                "base64" => println!("{}", base64_encode(bytes)),
                "bech32" => println!("{}", bech32_encode_psk(bytes)),
                "hex" => println!("{}", hex::encode(bytes)),
                other => {
                    eprintln!("unknown --format {other} (hex|base64|bech32)");
                    exit(2);
                }
            }
        }
        "encode" => {
            let mut e = engine_with(a.req("key"));
            apply_modem(&mut e, &a);
            let text_arg = a.req("text");
            let text = if std::path::Path::new(text_arg).exists() { read_text_in(text_arg) } else { text_arg.to_string() };
            let cover = a.get("cover").map(|s| s.to_string());
            match e.export_text_wav(&text, 0, false, false, cover.as_deref()) {
                Ok(wav) => {
                    write_file(a.req("out"), &wav);
                    println!("wrote {} bytes", wav.len());
                }
                Err(err) => {
                    eprintln!("encode failed: {err}");
                    exit(1);
                }
            }
        }
        "decode" | "stego-extract" => {
            let mut e = engine_with(a.req("key"));
            if cmd == "decode" {
                apply_modem(&mut e, &a);
            }
            let wav = read_file(a.req("in"));
            match e.decode_wav_bytes(&wav) {
                Ok(ev) => emit_texts(&ev, a.get("out")),
                Err(err) => {
                    eprintln!("decode failed: {err}");
                    exit(1);
                }
            }
        }
        "stego-embed" => {
            let mut e = engine_with(a.req("key"));
            let text_arg = a.req("text");
            let text = if std::path::Path::new(text_arg).exists() { read_text_in(text_arg) } else { text_arg.to_string() };
            let carrier: Vec<u8> = if let Some(p) = a.get("procedural") {
                let preset = CoverPreset::parse(p).unwrap_or_else(|| {
                    eprintln!("--procedural must be rain|pad|vinyl");
                    exit(2);
                });
                let secs: f32 = a.get("seconds").and_then(|s| s.parse().ok()).unwrap_or(30.0);
                generate_cover_wav(preset, 48_000, secs)
            } else {
                read_file(a.req("in"))
            };
            let covertext = a.get("cover").map(|s| s.to_string());
            match e.embed_text_in_wav_carrier(&carrier, &text, 0, false, false, covertext.as_deref()) {
                Ok(wav) => {
                    write_file(a.req("out"), &wav);
                    println!("wrote stego {} bytes", wav.len());
                }
                Err(err) => {
                    eprintln!("embed failed: {err}");
                    exit(1);
                }
            }
        }
        "cover" => {
            let preset = CoverPreset::parse(a.get("preset").unwrap_or("rain")).unwrap_or_else(|| {
                eprintln!("--preset must be rain|pad|vinyl");
                exit(2);
            });
            let secs: f32 = a.get("seconds").and_then(|s| s.parse().ok()).unwrap_or(30.0);
            let sr: u32 = a.get("sr").and_then(|s| s.parse().ok()).unwrap_or(48_000);
            let pcm = soniclink_core::wav::generate_cover_audio(preset, sr, secs);
            write_file(a.req("out"), &encode_wav_pcm16(&pcm, sr));
            println!("{} cover: {} samples @ {} Hz", preset.name(), pcm.len(), sr);
        }
        "bench" => bench(),
        _ => usage(),
    }
}

// Keep `decode_wav` referenced for documentation parity with the WAV path.
#[allow(dead_code)]
fn _wav_ref(b: &[u8]) -> Result<(Vec<f32>, u32), String> {
    decode_wav(b)
}
