# SonicLink

**SonicLink** is an air-gapped, cross-platform covert acoustic communication system built with **Rust**, **Tauri v2**, and **WebAssembly (Offline PWA)**. It transmits forward-secret encrypted messages, GPS/grid pins, micro-files (`<= 4 KB`), flash presets, scrambled RGB images, live vector sketches, and steganographic WAV dead-drops purely through everyday speakers and microphones—with zero Wi-Fi, Bluetooth, or cellular required.

## Features

### Cryptographic & OpSec Layer
- **XChaCha20-Poly1305 AEAD + Forward-Secret Ratchet:** HKDF-SHA256 per-node ratcheting with immediate zeroize-on-consume, 32-step skip-ahead window, ChaCha20-blinded wire headers (`node_id`, `seq`), and cryptographic **anti-replay protection**.
- **Key Management & Pairing:** Argon2id passphrase derivation, 256-bit random/imported PSK, and **X25519 ECDH + HKDF-SHA256** pairing via **QR Code** or **Camera-Free Acoustic PubKey Broadcast** with 8-character SAS verification.
- **Chameleon Dual-Layer Plausible Deniability:** Packs two cryptographically indistinguishable fixed-size slots into one transmission—an innocent cover message under a `Cover Key` (which also drives the outer FHSS carrier) and classified orders under the `Mission Key`.
- **Traffic-Flow & Session Controls:** Constant-length frame padding, authenticated **Burn-After-Read** retention timers (`15s`–`5m`), silent **Duress Flag**, **Dead-Man Auto-Wipe** inactivity timer (`2m`–`15m`), one-keystroke RAM **Wipe** (`Ctrl+Shift+X`), and encrypted **Sealed Mission Logs (`.soniclog`)**.

### Acoustic Modem & Signal Layer
- **Keyed Preamble & Dynamic Per-Symbol FHSS:** Key-derived `START`/`END` sync chords (no fixed signature frequencies) and fresh ChaCha20 tone permutations on every symbol.
- **Dual Waveform Profiles & Carriers:** **Turbo Dual-Band** (~140 bps) and **Robust Single-Band** (+6 dB SNR) across **Audible (`1.0–3.6 kHz`)** and **Ultrasonic (`17.3–19.9 kHz`)** bands.
- **Full-Block RS-FEC & Keyed Interleaving:** CCSDS **Reed-Solomon `RS(255, 223)`** (repairs up to 16 corrupted bytes anywhere in every 255-byte block, including length metadata) paired with keyed byte interleaving.
- **LPI Pink-Noise Cloak:** Mixes split-spectrum band-notched 1/f pink noise outside the active signal passband.
- **Stego-WAV Ultrasonic Carrier Embedding:** Low-pass filters ordinary `.wav` audio (`>14.2 kHz`) and embeds encrypted `17.3–19.9 kHz` Dynamic-FHSS payloads inside speech or music.
- **Hardware Band Probe, Mesh Relay & Delivery ACKs:** Built-in dual-pilot (`2.0 kHz` vs `18.5 kHz`) speaker/mic calibration probe, optional single-hop acoustic **Mesh Relay**, and **Auto-ACK** delivery receipts.

### Media, Diagnostics & Cross-Platform Targets
- **Image (SSTV):** 48×48 RGB scanline transmission with keyed row, channel, pixel, and polarity scrambling plus live row progress.
- **Sketchpad:** Real-time 3-byte vector strokes with optional `A1–H8` coordinate grid, undo, and PNG export.
- **Diagnostics:** Live spectrum/waterfall monitor, session audit JSON, and one-click in-app **Self-Test** suite.
- **Platforms:** Native Desktop via Tauri v2 (`soniclink.exe`, `.msi`, NSIS installer, Linux `.deb`/`.AppImage`), Offline Installable PWA (Android/iOS/Desktop browsers), and GitHub Actions Android `.apk` pipeline ([build-release.yml](.github/workflows/build-release.yml)).

## Architecture

```text
soniclink/
├── .github/workflows/    # GitHub Pages PWA deploy + Windows/Linux/Android APK release builds
├── crates/
│   ├── soniclink-core/   # Pure Rust: Crypto/Ratchet, RS-FEC, Dynamic FHSS, RGB SSTV, Stego-WAV, Diagnostics
│   └── soniclink-wasm/   # wasm-bindgen bridge for Browser / Offline PWA
├── src-tauri/            # Tauri v2 native backend + cpal low-latency audio I/O
├── public/               # PWA icon assets
└── src/                  # Minimalist TypeScript frontend (auto-switches Native vs WASM)
```

## Quick Start

```powershell
# Run local web dev server (http://localhost:1420)
npm run dev

# Build & serve offline PWA (http://localhost:4173)
npm run build
npm run preview

# Run or build native desktop app (.exe / .msi / setup.exe)
npm run tauri dev
npm run tauri build

# Run Rust core test suite
cargo test -p soniclink-core
```
