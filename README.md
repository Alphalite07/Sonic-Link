<p align="center"><img src="assets/banner.svg" alt="SonicLink" width="100%"></p>

<p align="center">
  <a href="https://github.com/Alphalite07/Sonic-Link/actions/workflows/build-release.yml"><img src="https://img.shields.io/badge/CI-build--release-blue" alt="CI"></a>
  <a href="https://github.com/Alphalite07/Sonic-Link/releases"><img src="https://img.shields.io/github/v/release/Alphalite07/Sonic-Link" alt="Latest Release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green" alt="License: MIT"></a>
  <img src="https://img.shields.io/badge/Rust-core--wasm-orange" alt="Rust">
  <img src="https://img.shields.io/badge/WASM-PWA-purple" alt="WASM">
  <img src="https://img.shields.io/badge/Tauri-v2-blue" alt="Tauri v2">
  <a href="https://alphalite07.github.io/Sonic-Link/"><img src="https://img.shields.io/badge/Live%20Demo-offline%20PWA-brightgreen" alt="Live Demo"></a>
</p>

<p align="center"><strong><a href="https://alphalite07.github.io/Sonic-Link/">Launch Live Interactive Demo (Offline PWA)</a></strong> — try the Virtual Air-Gap Sandbox, no microphone required.</p>

SonicLink is an encrypted acoustic communication link that moves authenticated, forward-secret messages, grid pins, sketches and images through ordinary speakers and microphones — plus ultrasonic WAV dead-drops — with **zero network infrastructure**. Identical crypto core in the native Tauri app and the browser WASM PWA.

## Features

- **Crypto:** XChaCha20-Poly1305 AEAD, HKDF-SHA256 per-packet ratchet (forward secrecy), 32-step anti-replay window, stateless replay cache, blind single-hop mesh relay (`FLAG_RELAYED`).
- **Modem:** key-derived dynamic FHSS sync chords, Audible 1.0–3.6 kHz and Ultrasonic 17.3–19.9 kHz bands, Turbo and Robust profiles, LPI pink cloak, CCSDS Reed-Solomon RS(255,223) FEC with keyed interleaving.
- **Chameleon dual-slot:** mission text sealed under the mission key and a separate cover story under the cover key in the same packet — decrypts differently depending on which key you hold.
- **Media:** 48×48 scrambled RGB over SSTV-style scanlines, encrypted sketch strokes, ≤4 KB file drops, GPS/grid pins with an offline tactical radar, sealed mission logs (`.soniclog`).
- **Stego-WAV studio:** embed into a custom carrier WAV or a **procedural cover** (Soft Rain / Ambient Pad / Vinyl Hum, generated in pure Rust ≤14.2 kHz) with the payload at 17.3–19.9 kHz.
- **Virtual Air-Gap Sandbox:** Node A → simulated AWGN/echo/burst channel → Node B on one device, with waterfall, FEC repair count and decrypted output. Four one-click presets.
- **Band probe:** 1–20 kHz stepped sweep plotted as a dB roll-off curve with a Pass/Warn/Fail ultrasonic recommendation.
- **100% offline:** strict CSP, PWA precache (incl. WASM), no external fonts/CDNs/telemetry.

## TX / RX pipeline

```mermaid
flowchart LR
  A[Plaintext] --> B[HKDF ratchet<br/>per-packet key]
  B --> C[XChaCha20-Poly1305 AEAD<br/>192-bit nonce]
  C --> D[RS 255,223 FEC<br/>+ keyed interleave]
  D --> E[Dynamic FHSS modem<br/>AUD 1.0-3.6k / ULT 17.3-19.9k]
  E --> F((Speaker))
  F --> G((Microphone / WAV))
  G --> H[Goertzel demod<br/>sync chords]
  H --> I[FEC decode<br/>repair count]
  I --> J[AEAD verify<br/>anti-replay]
  J --> K[Inbox / ACK]
```

## Chameleon dual-slot

```mermaid
flowchart TD
  P[One acoustic packet] --> M[Mission slot<br/>mission key]
  P --> C[Cover slot<br/>cover key]
  M -.->|"decrypts with mission key"| R1[Secret mission text]
  C -.->|"decrypts with cover key"| R2[Cover story]
  P -.->|"wrong key"| X[Indistinguishable noise]
```

## Benchmarks (measured, simulated channel)

Generated with `cargo run -p soniclink-cli -- bench` (48 kHz loopback PCM, seeded AWGN, optional drift/burst):

| Profile | Band | SNR dB | Drift ppm | Burst ms | Result | Time (s) |
|---|---|---:|---:|---:|---|---:|
| Turbo | Audible | 20 | 0 | 0 | PASS | 0.776 |
| Turbo | Audible | 0 | 0 | 0 | PASS | 0.773 |
| Robust | Audible | 0 | 0 | 0 | PASS | 1.505 |
| Turbo | Ultrasonic | 10 | 0 | 0 | PASS | 0.881 |
| Robust | Ultrasonic | 0 | 0 | 0 | PASS | 1.731 |
| Turbo | Audible | 10 | 100 | 0 | PASS | 0.783 |
| Robust | Audible | 10 | -100 | 0 | PASS | 1.410 |
| Robust | Audible | 10 | 0 | 30 | PASS | 1.488 |
| Robust | Ultrasonic | 10 | 100 | 0 | PASS | 1.782 |

## SonicLink vs plain acoustic modems

| Capability | SonicLink | ggwave | Quiet.js |
|---|---|---|---|
| AEAD encryption (XChaCha20-Poly1305) | ✅ | ❌ | ❌ |
| Forward-secret ratchet + anti-replay | ✅ | ❌ | ❌ |
| Key-derived FHSS hopping | ✅ | ❌ | ❌ |
| Reed-Solomon FEC with repair stats | ✅ | partial | partial |
| Chameleon dual-slot / cover key | ✅ | ❌ | ❌ |
| Ultrasonic WAV steganography + procedural covers | ✅ | ❌ | ❌ |
| Offline radar, band probe, sandbox demo | ✅ | ❌ | ❌ |
| Scriptable CLI (`bench`, `encode`, `stego-*`) | ✅ | ❌ | ❌ |

## CLI quickstart

```bash
cargo build -p soniclink-cli
KEY=$(./target/debug/soniclink keygen --format bech32)
./target/debug/soniclink encode --key "$KEY" --text "RENDEZVOUS 04:00" --out msg.wav --band ult --profile robust
./target/debug/soniclink decode --key "$KEY" --in msg.wav
./target/debug/soniclink stego-embed --key "$KEY" --text "DEAD DROP" --procedural rain --out stego.wav
./target/debug/soniclink stego-extract --key "$KEY" --in stego.wav
./target/debug/soniclink bench
```

## Air-gap use cases

- Two laptops in a room with Wi-Fi disabled: pair by QR, verify SAS, transmit.
- Field team with GPS denied: exchange grid pins, plot them on the offline radar.
- Dead-drop a WAV file by USB/email: carrier looks ordinary, payload is ultrasonic.
- Covert check-in where the cover story must survive a device search.

## Development & Verification

```bash
cargo test -p soniclink-core
cargo clippy --workspace --all-targets -- -D warnings
cargo check -p soniclink
wasm-pack build crates/soniclink-wasm --target web --out-dir ../../src/wasm-pkg
npx tsc --noEmit
npm run build
cargo run -p soniclink-cli -- bench
```

Channel-sim tests cover AWGN, multipath echo, ±100 ppm drift, 44.1k↔48k resampling, burst interference, SSTV round-trip, WAV24, mesh relay/dedup, procedural covers, band sweep and PSK hex/base64/bech32 formats.

| Target | Build |
|---|---|
| Desktop (Windows/Linux) | `npm run tauri build` (exe/msi/NSIS, deb/AppImage) |
| Android | CI-only: `build-release.yml` installs JDK 17 + Android SDK 34 + NDK 27, then `npx tauri android build --apk` |
| GitHub Pages PWA | `deploy-pages.yml` builds with `--mode gh-pages` (base `/Sonic-Link/`) |

See [PROTOCOL.md](PROTOCOL.md) for wire format, [SECURITY.md](SECURITY.md) for the threat model, and [CONTRIBUTING.md](CONTRIBUTING.md) / [CHANGELOG.md](CHANGELOG.md).
