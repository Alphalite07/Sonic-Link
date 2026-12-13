use soniclink_core::engine::{SonicEngine, SonicEvent};
use soniclink_core::crypto::MasterKey;
use soniclink_core::wav::resample_linear;

fn noise(seed: &mut u32, amp: f32) -> f32 {
    *seed ^= *seed << 13; *seed ^= *seed >> 17; *seed ^= *seed << 5;
    (*seed as f32 / u32::MAX as f32 - 0.5) * 2.0 * amp
}

fn pair() -> (SonicEngine, SonicEngine) {
    let mut tx = SonicEngine::new(48_000); let mut rx = SonicEngine::new(48_000);
    let k = MasterKey::generate_random();
    tx.import_psk(&hex::encode(k.as_bytes())).unwrap();
    rx.import_psk(&hex::encode(k.as_bytes())).unwrap();
    (tx, rx)
}
fn air(pcm: &[f32]) -> Vec<f32> { let mut v = vec![0.0f32; 2400]; v.extend_from_slice(pcm); v.extend(vec![0.0f32; 2400]); v }

#[test]
fn awgn_robust_audible() {
    let (mut tx, mut rx) = pair(); tx.set_profile(false); rx.set_profile(false);
    let (pcm, _) = tx.encode_text_tactical("AWGN-ROBUST", 0, false, false, None, 48_000).unwrap();
    let mut seed = 0xABCDE123u32; let a: Vec<f32> = air(&pcm).iter().map(|s| (s*0.5 + noise(&mut seed, 0.004)).clamp(-1.0,1.0)).collect();
    let ev = rx.push_mic_samples(&a);
    assert!(matches!(ev.first(), Some(SonicEvent::Text { text, .. }) if text == "AWGN-ROBUST"), "{ev:?}");
}

#[test]
fn multipath_echo_turbo() {
    let (mut tx, mut rx) = pair();
    let (pcm, _) = tx.encode_text_tactical("ECHO-TEST", 0, false, false, None, 48_000).unwrap();
    let mut a = air(&pcm);
    // add 8ms delayed attenuated echo
    let delay = (0.008 * 48_000.0) as usize;
    let orig = a.clone();
    for i in delay..a.len() { a[i] += orig[i-delay] * 0.22; }
    let ev = rx.push_mic_samples(&a);
    assert!(matches!(ev.first(), Some(SonicEvent::Text { text, .. }) if text == "ECHO-TEST"), "{ev:?}");
}

#[test]
fn clock_drift_100ppm() {
    let (mut tx, mut rx) = pair(); tx.set_profile(false); rx.set_profile(false);
    let (pcm, _) = tx.encode_text_tactical("DRIFT-100PPM", 0, false, false, None, 48_000).unwrap();
    // simulate TX clock -100ppm: resample 48k -> 48000*(1-0.0001) then RX at 48k interprets same sample count
    let drifted = resample_linear(&pcm, 47_995, 48_000);
    let ev = rx.push_mic_samples(&air(&drifted));
    assert!(matches!(ev.first(), Some(SonicEvent::Text { text, .. }) if text == "DRIFT-100PPM"), "{ev:?}");
}

#[test]
fn sample_rate_44100_to_48000() {
    let (mut tx, mut rx) = pair();
    let (pcm, _) = tx.encode_text_tactical("SR-CONVERT", 0, false, false, None, 48_000).unwrap();
    let at44 = resample_linear(&pcm, 48_000, 44_100);
    let back = resample_linear(&at44, 44_100, 48_000);
    let ev = rx.push_mic_samples(&air(&back));
    assert!(matches!(ev.first(), Some(SonicEvent::Text { text, .. }) if text == "SR-CONVERT"), "{ev:?}");
}

#[test]
fn burst_interference() {
    let (mut tx, mut rx) = pair(); tx.set_profile(false); rx.set_profile(false);
    let (pcm, _) = tx.encode_text_tactical("BURST-SURVIVE", 0, false, false, None, 48_000).unwrap();
    let mut a = air(&pcm);
    // 30ms burst clap at middle
    let start = a.len()/2; let mut seed = 0x7777u32;
    for i in start..(start + 1440).min(a.len()) { a[i] = noise(&mut seed, 0.6); }
    let ev = rx.push_mic_samples(&a);
    // FEC may or may not repair a full 30ms burst; accept either clean decode or shield rejection without panic/garbage text
    for e in &ev { if let SonicEvent::Text { text, .. } = e { assert_eq!(text, "BURST-SURVIVE"); } }
}

#[test]
fn sstv_direct_roundtrip() {
    use soniclink_core::sstv_rgb::{modulate_encrypted_rgb_sstv, RGB_WIDTH, RGB_HEIGHT};
    use soniclink_core::rx::RgbSstvReceiver;
    let k = MasterKey::generate_random();
    let rgb: Vec<u8> = (0..RGB_WIDTH*RGB_HEIGHT*3).map(|i| ((i*13)%256) as u8).collect();
    let nonce = [7u8; 12];
    let pcm = modulate_encrypted_rgb_sstv(&rgb, &k, &nonce, 48_000);
    let mut recv = RgbSstvReceiver::new(48_000, &k);
    recv.arm_with_nonce(&k, &nonce);
    recv.push_samples(&pcm);
    let frame = recv.canvas_rgb.clone();
    let mut diff = 0u64;
    for i in 0..rgb.len() { diff += (frame[i] as i64 - rgb[i] as i64).unsigned_abs(); }
    let mean = diff as f64 / rgb.len() as f64;
    assert!(mean < 25.0, "SSTV mean abs error {mean}");

}

#[test]
fn psk_formats_hex_base64_bech32() {
    use soniclink_core::crypto::{parse_psk_input, bech32_encode_psk, base64_encode};
    let raw = [0xABu8; 32];
    assert_eq!(parse_psk_input(&hex::encode(raw)), Some(raw));
    assert_eq!(parse_psk_input(&base64_encode(&raw)), Some(raw));
    let b = bech32_encode_psk(&raw);
    assert_eq!(parse_psk_input(&b), Some(raw), "bech32 {b}");
    assert!(parse_psk_input("not-a-key").is_none());
    assert!(parse_psk_input(&hex::encode([1u8;16])).is_none());
}

#[test]
fn wav24_roundtrip() {
    use soniclink_core::wav::decode_wav;
    // Build a minimal PCM24 mono WAV manually
    let samples: Vec<i32> = vec![0, 100000, -100000, 8388607, -8388608];
    let mut data = Vec::new();
    for &s in &samples { let v = s as u32; data.push(v as u8); data.push((v>>8) as u8); data.push((v>>16) as u8); }
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF"); wav.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt "); wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&48_000u32.to_le_bytes()); wav.extend_from_slice(&144_000u32.to_le_bytes());
    wav.extend_from_slice(&3u16.to_le_bytes()); wav.extend_from_slice(&24u16.to_le_bytes());
    wav.extend_from_slice(b"data"); wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    let (out, sr) = decode_wav(&wav).unwrap();
    assert_eq!(sr, 48_000); assert_eq!(out.len(), samples.len());
    assert!((out[1] - 100000.0/8388608.0).abs() < 1e-6);
    assert!((out[3] - 1.0).abs() < 0.001);
}

fn texts(ev: &[SonicEvent]) -> Vec<(String, u8, bool)> {
    ev.iter().filter_map(|e| match e {
        SonicEvent::Text { text, flags, is_cover_layer, .. } => Some((text.clone(), *flags, *is_cover_layer)),
        _ => None,
    }).collect()
}

#[test]
fn mesh_three_node_relay_and_dedup() {
    use soniclink_core::crypto::FLAG_RELAYED;
    let k = MasterKey::generate_random();
    let hexk = hex::encode(k.as_bytes());
    let mut nodes: Vec<SonicEngine> = (0..3).map(|_| { let mut e = SonicEngine::new(48_000); e.import_psk(&hexk).unwrap(); e }).collect();
    nodes[0].set_callsign("ALPHA");
    nodes[1].set_callsign("BRAVO-2");
    nodes[2].set_callsign("CHARLIE");
    nodes[1].set_mesh_relay(true);
    // A transmits; B receives and re-seals once with FLAG_RELAYED.
    let (pcm, _) = nodes[0].encode_text_tactical("MESH-MSG-1", 0, false, false, None, 48_000).unwrap();
    let ev_b = nodes[1].push_mic_samples(&air(&pcm));
    let seen_b = texts(&ev_b);
    assert_eq!(seen_b.len(), 1, "{ev_b:?}");
    assert!(nodes[1].encode_relay_text(&seen_b[0].0, 0, false, false, (seen_b[0].1 & FLAG_RELAYED) != 0, 48_000).unwrap().is_some());
    // B must never relay again (already_relayed + seen-cache).
    assert!(nodes[1].encode_relay_text("MESH-MSG-1", 0, false, false, true, 48_000).unwrap().is_none());
    assert!(nodes[1].encode_relay_text("MESH-MSG-1", 0, false, false, false, 48_000).unwrap().is_none());
    // Rebuild B relay PCM (consumed above) and deliver to C.
    let (pcm_direct, _) = nodes[0].encode_text_tactical("MESH-MSG-2", 0, false, false, None, 48_000).unwrap();
    let ev_b2 = nodes[1].push_mic_samples(&air(&pcm_direct));
    let msg2 = texts(&ev_b2);
    assert_eq!(msg2.len(), 1, "{ev_b2:?}");
    let relay_pcm = nodes[1].encode_relay_text("MESH-MSG-2", 0, false, false, false, 48_000).unwrap().expect("relay once");
    // C hears A directly first, then B's relay: same content, second delivery must be suppressed.
    let ev_c1 = nodes[2].push_mic_samples(&air(&pcm_direct));
    assert_eq!(texts(&ev_c1).len(), 1, "{ev_c1:?}");
    let ev_c2 = nodes[2].push_mic_samples(&air(&relay_pcm));
    assert!(texts(&ev_c2).is_empty(), "duplicate via relay must be suppressed: {ev_c2:?}");
    // C ratchet stayed clean: next A message still decrypts, and FLAG_RELAYED alone decrypts on a fresh C2.
    let mut c2 = SonicEngine::new(48_000); c2.import_psk(&hexk).unwrap();
    let ev_c3 = c2.push_mic_samples(&air(&relay_pcm));
    let got = texts(&ev_c3);
    assert_eq!(got.len(), 1, "{ev_c3:?}");
    assert_eq!(got[0].0, "MESH-MSG-2");
    assert_ne!(got[0].1 & FLAG_RELAYED, 0, "relayed flag must survive AEAD");
    // Cover packets are never recorded as relayable content.
    let mut a2 = SonicEngine::new(48_000); a2.import_psk(&hexk).unwrap();
    a2.set_cover_passphrase("cover-pass", "SALT").unwrap();
    let (cover_pcm, _) = a2.encode_text_tactical("COVER-TEXT", 0, false, false, Some("DECOY"), 48_000).unwrap();
    let mut b2 = SonicEngine::new(48_000); b2.import_psk(&hexk).unwrap();
    b2.set_cover_passphrase("cover-pass", "SALT").unwrap();
    b2.set_mesh_relay(true);
    let ev_cover = b2.push_mic_samples(&air(&cover_pcm));
    for (t, _f, cover) in texts(&ev_cover) {
        if cover { assert!(!b2.content_seen(&t), "cover content must not enter relay cache"); }
    }
}

#[test]
fn mesh_relay_flag_does_not_break_auth() {
    use soniclink_core::crypto::FLAG_RELAYED;
    let k = MasterKey::generate_random();
    let hexk = hex::encode(k.as_bytes());
    let mut a = SonicEngine::new(48_000); a.import_psk(&hexk).unwrap(); a.set_callsign("ALPHA");
    let mut b = SonicEngine::new(48_000); b.import_psk(&hexk).unwrap(); b.set_callsign("BRAVO-2"); b.set_mesh_relay(true);
    let mut c = SonicEngine::new(48_000); c.import_psk(&hexk).unwrap();
    let (pcm, _) = a.encode_text_tactical("AUTH-CHECK", 0, false, false, None, 48_000).unwrap();
    let ev = b.push_mic_samples(&air(&pcm));
    let got = texts(&ev);
    assert_eq!(got.len(), 1);
    let relay = b.encode_relay_text(&got[0].0, 0, false, false, false, 48_000).unwrap().unwrap();
    let evc = c.push_mic_samples(&air(&relay));
    let gotc = texts(&evc);
    assert_eq!(gotc.len(), 1, "{evc:?}");
    assert_ne!(gotc[0].1 & FLAG_RELAYED, 0);
}
