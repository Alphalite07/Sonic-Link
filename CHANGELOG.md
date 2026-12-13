# Changelog

All notable changes to SonicLink are documented here. Format follows [Keep a Changelog](https://keepachangelog.com/).

## [Unreleased]

### Added
- Flagship tactical UI: obsidian/slate design system with semantic accents (cyan RX, amber TX, violet ultrasonic/chameleon, crimson duress/wipe), tabular mono numerals, Daylight field theme toggle, sticky sidebar/bottom-tab navigation, top command bar (mode pill, AUD/ULT + TURBO/ROBUST toggles, SNR pill, SAS badge, dead-man, wipe), persistent live-signal bar, empty-state quick-action cards, burn countdown pills, delivery/FEC badges, toasts (no `alert()`), keyboard shortcuts modal (`?`).
- Virtual Air-Gap Sandbox: Node A → simulated AWGN/echo/burst channel → Node B with waterfall, RS-FEC repair count, decrypted output, audition toggle and four demo presets (chat, chameleon, SSTV, stego rain cloak).
- Procedural cover-audio generator in `soniclink-core` (Soft Rain / Ambient Pad / Vinyl Hum, deterministic, ≤14.2 kHz) plus a Stego-WAV studio with drag-and-drop, original-vs-stego players and a spectrum indicator for the 14.2 kHz low-pass and 17.3–19.9 kHz carrier.
- Offline tactical radar for GPS/grid pins (range rings, compass rose, distance/bearing callouts) and a 1–20 kHz band-sweep probe with dB curve and Pass/Warn/Fail verdict.
- `crates/soniclink-cli` (`soniclink` binary): `keygen`, `encode`/`decode`, `stego-embed`/`stego-extract` (custom or `--procedural rain|pad|vinyl`), `cover`, and `bench` (Markdown results across profiles/bands/SNR/drift/burst).
- `core::SonicEngine::generate_band_sweep` / `analyze_band_sweep` (`SweepPoint`), WASM + Tauri mirrors (`generate_cover_wav`, `run_band_sweep_probe`).
- SVG hero banner, README badges/Mermaid diagrams/benchmark table/comparison matrix/CLI quickstart, `CONTRIBUTING.md`.
- Release workflow now generates `SHA256SUMS.txt` for all artifacts.

## [0.1.0]
- Initial encrypted acoustic link: XChaCha20-Poly1305, ratcheted forward secrecy, FHSS modem (audible/ultrasonic), RS FEC, SSTV RGB, sketchpad, grid pins, mesh relay, sealed logs, Tauri + WASM PWA parity.
