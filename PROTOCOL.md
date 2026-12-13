# SonicLink Wire Protocol

## Frame layout

```
[TacticalEnvelope plaintext] -> seal_envelope -> fec_encode (RS) -> interleave -> modulate_fsk_v2
plaintext: pkt_type(1) | callsign(len-prefixed) | flags(1) | ttl_secs u16 | body
```

Envelope flags: `0x01` duress, `0x02` flash, `0x08` padded, `0x10` relayed.
Packet types: TEXT, BEACON(flash preset), DRAWING, RGB_NONCE, FILE, GRID, ACK, X25519_PUB.

## Crypto

- AEAD: XChaCha20-Poly1305. Wire header (`node_id`, `seq`, flags) is ChaCha20-blinded with the carrier key so frames look like uniform random bytes.
- Ratchet: HKDF-SHA256 chain per node; spent message keys are zeroized on consume; 32-step skip-ahead tolerates dropped frames; per-node seen-seq window + stateless fingerprint cache (256) reject replays.
- Chameleon: two fixed-size AEAD slots. Cover slot uses the Cover Key (also keys outer FHSS carrier/preamble); Mission slot uses Mission Key, filled with CSPRNG noise when unused. Cover-only holders see a valid cover message with no evidence of the mission slot.
- PSK import accepts 32-byte hex, base64, or bech32 (`soniclink1...`, BIP-173 checksum).
- Stateless mode (ratchet off) uses a derived subkey + random nonce per packet; replayed ciphertexts are rejected by fingerprint cache.
- `.soniclog`: `SLSLOG01` header + version + salt(16) + XChaCha20-Poly1305 ciphertext; tamper fails AEAD verification.

## Modem

- Internal DSP rate 48 kHz; 44.1 kHz hardware is resampled (`resample_linear`) before DSP so ultrasonic tones never alias.
- Keyed START/END sync chords derived from carrier key (slots 17–20 dual / 17–19 single).
- Each symbol: fresh ChaCha20 permutation (`dynamic_hop_table(key, hop_seed, sym_idx)`) over 16 tones; hop seed (2 bytes, base permutation) precedes payload.
- Turbo Dual-Band: two simultaneous 16-FSK tones (14 ms windows, 70 Hz spacing), ~140 bps. Robust Single-Band: one 16-FSK tone (20 ms windows, 100 Hz spacing), +6 dB processing gain.
- Bands: Audible 1.0–3.6 kHz; Ultrasonic 17.3–19.9 kHz. Goertzel detectors with Hann window; 3-hit candidate lock rejects clicks.
- LPI cloak: Paul Kellet 7-pole pink noise, split low (<700 Hz) / high (>4.3 kHz) around the active passband, mixed under the tones.

## RS-FEC & interleaving

- RS(255,223) over the whole encrypted frame including length prefix; repairs ≤16 corrupted bytes per 255-byte block.
- Keyed byte interleaving across codewords (seeded by carrier key + hop seed) spreads burst errors so a clap damages ≤1 byte per block.

## Mesh relay & ACK

- Single-hop blind rebroadcast: receiver holding the key re-seals the same text once with `FLAG_RELAYED` (0x10); core seen-cache (SHA-256 of text, cap 256) + flag prevent loops; UI adds 550–900 ms jitter. Plaintext is never rewritten.
- ACK frames carry `acked_seq`; UI auto-ACK (optional toggle) and manual ACK button update delivery badges.

## Stego-WAV

- PCM16/24/float32, mono/stereo, any sample rate → resampled to 48 kHz; steep low-pass above 14.2 kHz clears ultrasonic headroom; FHSS payload (17.3–19.9 kHz) mixed in. Live acoustic decode of played-back stego WAVs uses the same RX path.

## Scrambled RGB SSTV (48×48)

- Sequential analog scanlines (Martin-M1 style): 156 ms frame sync (750 Hz), per-row 24 ms line sync (1000 Hz), 6 ms per sub-pixel, 1400–2800 Hz value tones.
- Scramble plan from (key, frame nonce): shuffled row order, per-row channel permutation, per-row pixel permutation, per-sub-pixel polarity inversion. `RgbSstvReceiver` unscrambles onto a live canvas; sync durations are exact multiples of the pixel slot so the receiver stays sample-aligned.
- TX sends an encrypted `PKT_RGB_NONCE` frame first; RX arms the plan from it, then decodes the analog image that follows the 120 ms gap.

## 3-byte vector sketch strokes

`StrokePoint::pack([x:u8][y:u8][flags])` — x/y on a 256×256 grid, flags byte = pen_down (bit 0) | color_idx (bits 1–3) | stroke-end marker. Batched (≤32 points per frame) and streamed.

## Micro-files (≤4 KB)

`[name_len][name][orig_len u32 LE][zlib_flag][payload]` — zlib (deflate) used only when smaller; receiver caps decompressed size at 4096 bytes (zip-bomb guard) and verifies length.

## GPS / grid pins

Binary: `lat f64 LE | lon f64 LE | alt_m f32 LE | label_len u8 | label`. UI shows distance/bearing/compass from optional local fix (browser geolocation or manual entry) — fully offline.
