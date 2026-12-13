# Contributing to SonicLink

Thanks for helping keep SonicLink offline-first, auditable, and free of network dependencies.

## Ground rules

- **No new network dependencies.** Fonts, CDNs, analytics and remote map tiles break the offline/CSP guarantee. Keep the UI self-contained (inline SVG icons only).
- **No crypto downgrades.** Never weaken AEAD, the ratchet, FEC parameters or anti-replay to make a test pass. Fix the test or the channel model instead.
- **Parity:** native Tauri and browser WASM must behave identically. Mirror every core change in `crates/soniclink-wasm` and `src/backend.ts`.
- **Core stays pure:** `soniclink-core` must remain deterministic and `wasm32`-compatible (no OS/time/network calls).

## Development

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
wasm-pack build crates/soniclink-wasm --target web --out-dir ../../src/wasm-pkg
npx tsc --noEmit
npm run build
cargo run -p soniclink-cli -- bench
```

Run the smallest check that covers your change (`cargo test -p soniclink-core <name>`), then the full list before opening a PR.

## Pull requests

1. One concern per PR; describe the threat-model impact if you touch crypto, modem or CSP.
2. Add/adjust a test for every behavior change (channel-sim tests live in `crates/soniclink-core/tests/channel_sim.rs`).
3. Update `CHANGELOG.md` under *Unreleased*.
4. Verify `cargo clippy --workspace --all-targets -- -D warnings` is clean and the PWA still builds with zero console errors.

## Security reports

Do not open a public issue for vulnerabilities. Follow the disclosure guidance in [SECURITY.md](SECURITY.md).
