use soniclink_core::drawing::StrokePoint;
use soniclink_core::engine::SonicEngine;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct WasmSonicEngine {
    inner: SonicEngine,
}

#[wasm_bindgen]
impl WasmSonicEngine {
    #[wasm_bindgen(constructor)]
    pub fn new(sample_rate: u32) -> Self {
        Self {
            inner: SonicEngine::new(sample_rate),
        }
    }

    pub fn set_callsign(&mut self, callsign: &str) {
        self.inner.set_callsign(callsign);
    }

    pub fn set_passphrase(&mut self, passphrase: &str, salt: &str) -> Result<String, JsValue> {
        self.inner
            .set_passphrase(passphrase, salt)
            .map_err(|e| JsValue::from_str(&e))
    }

    pub fn set_cover_passphrase(&mut self, passphrase: &str, salt: &str) -> Result<String, JsValue> {
        self.inner
            .set_cover_passphrase(passphrase, salt)
            .map_err(|e| JsValue::from_str(&e))
    }

    pub fn generate_psk(&mut self) -> String {
        self.inner.generate_psk()
    }

    pub fn import_psk(&mut self, hex_key: &str) -> Result<String, JsValue> {
        self.inner
            .import_psk(hex_key)
            .map_err(|e| JsValue::from_str(&e))
    }

    pub fn init_x25519(&mut self) -> String {
        self.inner.init_x25519()
    }

    pub fn complete_x25519(&mut self, peer_qr: &str) -> Result<String, JsValue> {
        self.inner
            .complete_x25519(peer_qr)
            .map_err(|e| JsValue::from_str(&e))
    }

    pub fn set_band(&mut self, ultrasonic: bool) {
        self.inner.set_band(ultrasonic);
    }

    pub fn set_profile(&mut self, turbo: bool) {
        self.inner.set_profile(turbo);
    }

    pub fn set_stealth_cloak(&mut self, enabled: bool) {
        self.inner.set_stealth_cloak(enabled);
    }

    pub fn set_ratchet_enabled(&mut self, enabled: bool) {
        self.inner.set_ratchet_enabled(enabled);
    }

    pub fn set_const_padding(&mut self, enabled: bool) {
        self.inner.set_const_padding(enabled);
    }

    pub fn resync_ratchet(&mut self) {
        self.inner.resync_ratchet();
    }

    pub fn export_psk_bech32(&self) -> String { self.inner.export_psk_bech32() }
    pub fn set_mesh_relay(&mut self, enabled: bool) { self.inner.set_mesh_relay(enabled); }
    pub fn encode_relay_text(&mut self, text: &str, ttl_secs: u16, duress: bool, flash: bool, already_relayed: bool, sample_rate: u32) -> Result<Vec<f32>, JsValue> {
        match self.inner.encode_relay_text(text, ttl_secs, duress, flash, already_relayed, sample_rate).map_err(|e| JsValue::from_str(&e))? {
            Some(pcm) => Ok(pcm), None => Ok(Vec::new())
        }
    }
    pub fn panic_zeroize(&mut self) -> String {
        self.inner.panic_zeroize()
    }

    pub fn set_analog_mode(&mut self, enabled: bool) {
        self.inner.set_analog_mode(enabled);
    }

    pub fn reset_rx(&mut self) {
        self.inner.reset_rx();
    }

    pub fn reset_dedup_cache(&mut self) {
        self.inner.reset_dedup_cache();
    }

    pub fn clear_rgb_canvas(&mut self) {
        self.inner.clear_rgb_canvas();
    }

    pub fn encode_text_tactical(
        &mut self,
        text: &str,
        ttl_secs: u16,
        duress: bool,
        flash: bool,
        cover_text: &str,
        sample_rate: u32,
    ) -> Result<Vec<f32>, JsValue> {
        let cover = if cover_text.trim().is_empty() {
            None
        } else {
            Some(cover_text)
        };
        let (pcm, _) = self
            .inner
            .encode_text_tactical(text, ttl_secs, duress, flash, cover, sample_rate)
            .map_err(|e| JsValue::from_str(&e))?;
        Ok(pcm)
    }

    pub fn encode_beacon(
        &mut self,
        code: &str,
        duress: bool,
        ttl_secs: u16,
        sample_rate: u32,
    ) -> Result<Vec<f32>, JsValue> {
        let (pcm, _) = self
            .inner
            .encode_beacon(code, duress, ttl_secs, sample_rate)
            .map_err(|e| JsValue::from_str(&e))?;
        Ok(pcm)
    }

    pub fn encode_strokes(
        &mut self,
        strokes_json: &str,
        sample_rate: u32,
    ) -> Result<Vec<f32>, JsValue> {
        let strokes: Vec<StrokePoint> =
            serde_json::from_str(strokes_json).map_err(|e| JsValue::from_str(&e.to_string()))?;
        let (pcm, _) = self
            .inner
            .encode_strokes(&strokes, sample_rate)
            .map_err(|e| JsValue::from_str(&e))?;
        Ok(pcm)
    }

    pub fn encode_rgb_image(
        &mut self,
        rgb_bytes: &[u8],
        sample_rate: u32,
    ) -> Result<Vec<f32>, JsValue> {
        self.inner
            .encode_rgb_image(rgb_bytes, sample_rate)
            .map_err(|e| JsValue::from_str(&e))
    }

    pub fn export_text_wav(
        &mut self,
        text: &str,
        ttl_secs: u16,
        duress: bool,
        flash: bool,
        cover_text: &str,
    ) -> Result<Vec<u8>, JsValue> {
        let cover = if cover_text.trim().is_empty() {
            None
        } else {
            Some(cover_text)
        };
        self.inner
            .export_text_wav(text, ttl_secs, duress, flash, cover)
            .map_err(|e| JsValue::from_str(&e))
    }

    pub fn decode_wav_bytes(&mut self, wav_bytes: &[u8]) -> Result<String, JsValue> {
        let events = self
            .inner
            .decode_wav_bytes(wav_bytes)
            .map_err(|e| JsValue::from_str(&e))?;
        Ok(serde_json::to_string(&events).unwrap_or_else(|_| "[]".into()))
    }

    /// Feed raw mic PCM samples from Web Audio AudioWorklet; returns JSON array of SonicEvents.
    pub fn push_mic_samples(&mut self, samples: &[f32]) -> String {
        let events = self.inner.push_mic_samples(samples);
        serde_json::to_string(&events).unwrap_or_else(|_| "[]".into())
    }

    pub fn get_telemetry(&self) -> String {
        serde_json::to_string(self.inner.telemetry()).unwrap_or_else(|_| "{}".into())
    }

    pub fn get_security_audit(&self) -> String {
        serde_json::to_string(&self.inner.security_audit()).unwrap_or_else(|_| "{}".into())
    }

    pub fn get_rgb_frame(&self) -> Vec<u8> {
        self.inner.get_rgb_frame()
    }

    pub fn rgb_row_progress(&self) -> usize {
        self.inner.rgb_row_progress()
    }

    pub fn encode_x25519_audio(&mut self, sample_rate: u32) -> Result<Vec<f32>, JsValue> {
        let (pcm, _) = self
            .inner
            .encode_x25519_audio(sample_rate)
            .map_err(|e| JsValue::from_str(&e))?;
        Ok(pcm)
    }

    pub fn encode_file_drop(
        &mut self,
        filename: &str,
        bytes: &[u8],
        ttl_secs: u16,
        sample_rate: u32,
    ) -> Result<Vec<f32>, JsValue> {
        let (pcm, _) = self
            .inner
            .encode_file_drop(filename, bytes, ttl_secs, sample_rate)
            .map_err(|e| JsValue::from_str(&e))?;
        Ok(pcm)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn encode_grid_pin(
        &mut self,
        lat: f64,
        lon: f64,
        alt_m: f32,
        label: &str,
        ttl_secs: u16,
        duress: bool,
        sample_rate: u32,
    ) -> Result<Vec<f32>, JsValue> {
        let (pcm, _) = self
            .inner
            .encode_grid_pin(lat, lon, alt_m, label, ttl_secs, duress, sample_rate)
            .map_err(|e| JsValue::from_str(&e))?;
        Ok(pcm)
    }

    pub fn encode_ack(&mut self, acked_seq: u32, sample_rate: u32) -> Result<Vec<f32>, JsValue> {
        self.inner
            .encode_ack(acked_seq, sample_rate)
            .map_err(|e| JsValue::from_str(&e))
    }

    pub fn embed_text_in_wav_carrier(
        &mut self,
        carrier_wav: &[u8],
        text: &str,
        ttl_secs: u16,
        duress: bool,
        flash: bool,
        cover_text: &str,
    ) -> Result<Vec<u8>, JsValue> {
        let cover = if cover_text.trim().is_empty() {
            None
        } else {
            Some(cover_text)
        };
        self.inner
            .embed_text_in_wav_carrier(carrier_wav, text, ttl_secs, duress, flash, cover)
            .map_err(|e| JsValue::from_str(&e))
    }

    pub fn run_self_diagnostics(&self) -> String {
        serde_json::to_string(&self.inner.run_self_diagnostics()).unwrap_or_else(|_| "{}".into())
    }

    pub fn generate_calibration_chirp(&self, sample_rate: u32) -> Vec<f32> {
        SonicEngine::generate_calibration_chirp(sample_rate)
    }

    pub fn analyze_calibration_samples(&self, samples: &[f32], sample_rate: u32) -> String {
        serde_json::to_string(&SonicEngine::analyze_calibration_samples(
            samples,
            sample_rate,
        ))
        .unwrap_or_else(|_| "{}".into())
    }

    pub fn generate_cover_wav(&self, preset: &str, sample_rate: u32, seconds: f32) -> Vec<u8> {
        let preset = soniclink_core::wav::CoverPreset::parse(preset).unwrap_or(soniclink_core::wav::CoverPreset::Rain);
        soniclink_core::wav::generate_cover_wav(preset, sample_rate, seconds)
    }

    pub fn generate_band_sweep(&self, sample_rate: u32) -> Vec<f32> { SonicEngine::generate_band_sweep(sample_rate) }

    pub fn analyze_band_sweep(&self, samples: &[f32], sample_rate: u32) -> String {
        serde_json::to_string(&SonicEngine::analyze_band_sweep(samples, sample_rate)).unwrap_or_else(|_| "[]".into())
    }

    pub fn seal_mission_log(&self, log_json: &str) -> Result<Vec<u8>, JsValue> {
        self.inner
            .seal_mission_log(log_json)
            .map_err(|e| JsValue::from_str(&e))
    }

    pub fn open_mission_log(&self, sealed: &[u8]) -> Result<String, JsValue> {
        self.inner
            .open_mission_log(sealed)
            .map_err(|e| JsValue::from_str(&e))
    }
}
