


## Development & Verification

```bash
cargo test -p soniclink-core
cargo clippy --workspace --all-targets
cargo check -p soniclink
wasm-pack build crates/soniclink-wasm --target web --out-dir ../../src/wasm-pkg
npx tsc --noEmit
npm run build
```

Channel-sim tests cover AWGN, multipath echo, +/-100ppm drift, 44.1k<->48k resampling, burst interference, SSTV round-trip, WAV24, and PSK hex/base64/bech32 formats.

| Target | Build |
|---|---|
| Desktop (Windows/Linux) | `npm run tauri build` (exe/msi/NSIS, deb/AppImage) |
| Android | CI-only: `build-release.yml` installs JDK 17 + Android SDK 34 + NDK 27, then `npx tauri android build --apk` |
| GitHub Pages PWA | `deploy-pages.yml` builds with `--mode gh-pages` (base `/Sonic-Link/`) |

See [PROTOCOL.md](PROTOCOL.md) for wire format and [SECURITY.md](SECURITY.md) for the threat model.
