# SonicLink Security Model

## Threat model

SonicLink protects message confidentiality and integrity against a passive acoustic eavesdropper (microphone in the room / recordings) and against active injection/replay on the acoustic channel. It does **not** protect against a compromised endpoint, a microphone covertly placed before encryption, or traffic analysis by an observer who can always record that a transmission occurred.

## Guarantees

- **Confidentiality/integrity:** XChaCha20-Poly1305 AEAD on every frame. Wire headers are ChaCha20-blinded; frames are indistinguishable from random bytes without the carrier key.
- **Forward secrecy:** HKDF-SHA256 ratchet; spent message keys are zeroized on consume; 32-step skip-ahead is bounded; replayed frames/sequences are rejected (ratchet window + stateless fingerprint cache).
- **Pairing:** X25519 ECDH + HKDF-SHA256; 8-character SAS derived from the shared secret and sorted public keys must be compared out-of-band (voice/in person) to defeat MITM.
- **Plausible deniability:** Chameleon dual slots — cover holder decrypts only the innocuous cover message; the mission slot is CSPRNG noise unless the mission key is held. Note: deniability fails if both keys are seized together.
- **Key handling:** PSK/passphrase keys live in Rust memory only (`zeroize` on wipe, `Ctrl+Shift+X`, dead-man timeout). Session Audit JSON exports counters/timings only — never keys, passphrases, or plaintexts.
- **Burn-after-read / duress:** TTL and duress flags are inside AEAD-authenticated metadata; UI countdowns scrub message text from the DOM/memory on expiry. Duress is silent to observers of the sender.
- **Platform hardening:** Tauri CSP restricts scripts to `'self'` (+wasm eval), no remote origins; capabilities limited to `core:default`; audio callbacks never allocate or lock (lock-free SPSC ring).

## Known limitations (acoustic channel)

- Ultrasonic requires speakers/mics flat to ~20 kHz and 48 kHz paths — many phones/laptops roll off above 17 kHz. Use the Hardware Band Probe.
- Air attenuation, multipath, and room noise bound range; Robust profile trades rate for ~6 dB gain. RS(255,223) + interleaving survives bursts but not sustained jamming.
- Constant-length padding is bucketed, not perfectly uniform; transmission timing/duration still leak approximate size classes.
- Acoustic pairing (X25519 broadcast) is unauthenticated until SAS comparison — always verify the 8-character string.
- Browser mic processing (echo cancellation / noise suppression / AGC) destroys FSK/ultrasonic signals, so SonicLink explicitly disables them; on platforms that ignore these constraints, use the native Tauri build.
- `.soniclog` files are only as strong as the session key/passphrase used to seal them; there is no key escrow or recovery.

## Responsible use

SonicLink is a defensive-privacy tool for lawful communication. The acoustic channel is observable by anyone in earshot — assume transmissions can be recorded and analyzed even when content cannot be read.
