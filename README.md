# SonicLink MK-II // AEGIS Acoustic COMSEC Suite

**SonicLink MK-II** is an air-gapped, military-grade covert data-over-sound communicator built with **Rust**, **Tauri v2**, and **WebAssembly (Offline PWA)**. It transmits forward-secret encrypted tactical messages, GPS/grid pins, micro-files (`<= 4 KB`), flash brevity beacons, full-color scrambled RGB images, live tactical map sketches, and steganographic WAV dead-drops purely through everyday speakers and microphones—with zero Wi-Fi, Bluetooth, or cellular required.

## Core Military COMSEC / TRANSEC Features

- **AEGIS Forward-Secret Encryption & Anti-Replay:**
  - **XChaCha20-Poly1305** AEAD (256-bit key + 192-bit random nonce) with **HKDF-SHA256 Per-Packet Ratcheting** (instant zeroize-on-consume, 32-step skip-ahead window, and cryptographic **anti-replay shield**).
  - **Blinded Wire Headers:** Node ID and sequence counter are ChaCha20-blinded per-nonce so traffic looks uniform on the wire.
  - **Argon2id** passphrase KDF, **256-bit PSK**, and **X25519 Ephemeral ECDH + HKDF-SHA256** pairing via **QR Code** OR **Camera-Free Acoustic PubKey Broadcast** with 8-char SAS verification.
  - **Chameleon Dual-Layer Plausible Deniability:** Embeds two cryptographically indistinguishable fixed-size slots in one acoustic burst—an innocent cover story under a `Cover Key` (which also drives the outer FHSS carrier) and classified orders under the `Mission Key`.
  - **Traffic-Flow Padding, Burn-After-Read TTL, Silent Duress Flag, Delivery ACKs & Panic Zeroize (`Ctrl+Shift+X`).**
- **Dynamic Per-Symbol FHSS, Stego-WAV & Full-Block RS-FEC:**
  - **Keyed Preamble (`START`/`END` chords):** Derived from the active key so no fixed unencrypted sync tones reveal the protocol on a spectrum monitor.
  - **Per-Symbol Frequency Hopping + Keyed Byte Interleaving:** Every symbol dynamically permutes across tones via `ChaCha20(key, hop_seed, sym_idx)` with 100% RS-protected CCSDS **Reed-Solomon `RS(255, 223)`** error repair.
  - **Turbo Dual-Band (~140 bps)** & **Robust Long-Range (+6 dB SNR)** profiles across **Audible (`1.0–3.6 kHz`)** and **Ultrasonic (`17.3–19.9 kHz`)** carriers.
  - **LPI Pink-Noise Acoustic Cloak:** Mixes split-spectrum band-notched 1/f pink rain camouflage outside the signal passband.
  - **Stego-WAV Ultrasonic Carrier Embedding:** Clears `>14.2 kHz` harmonics in any ordinary `.wav` audio file (speech, music, ambient sound) and hides encrypted `17.3–19.9 kHz` FHSS bursts inside it.
- **Live SIGINT Waterfall, TAC-PAD & Built-In Self-Diagnostics:**
  - Real-time Goertzel spectrum + scrolling waterfall spectrogram, SNR dB meter, encrypted file/grid dead-drops, RGB SSTV scanline progress, `A1–H8` TAC-PAD tactical grid overlay, and an in-app **AEGIS Self-Test** suite.

## Architecture

```text
soniclink/
├── crates/
│   ├── soniclink-core/   # Pure Rust: AEGIS Crypto/Ratchet, RS FEC + Interleaver, Dynamic FHSS, RGB SSTV, Stego-WAV
│   └── soniclink-wasm/   # wasm-bindgen bridge for Browser / Offline PWA
├── src-tauri/            # Tauri v2 native backend + cpal low-latency audio I/O
├── public/               # PWA emblem & static assets
└── src/                  # Unified Tactical HUD TypeScript frontend (auto-switches Native vs WASM)
```
