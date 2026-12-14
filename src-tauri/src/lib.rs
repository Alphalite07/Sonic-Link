mod audio_io;

use audio_io::{AudioCommand, AudioEngineHandle};
use soniclink_core::drawing::StrokePoint;
use soniclink_core::engine::{SecurityAudit, SelfTestReport, SonicEngine, SonicEvent};
use std::sync::{Arc, Mutex};
use serde::Serialize;
use tauri::{Manager, State};

struct AppState {
    engine: Arc<Mutex<SonicEngine>>,
    audio: AudioEngineHandle,
}

#[tauri::command]
fn set_callsign(callsign: String, state: State<AppState>) {
    state.engine.lock().unwrap().set_callsign(&callsign);
}

#[tauri::command]
fn set_passphrase(passphrase: String, salt: String, state: State<AppState>) -> Result<String, String> {
    state.engine.lock().unwrap().set_passphrase(&passphrase, &salt)
}

#[tauri::command]
fn set_cover_passphrase(
    passphrase: String,
    salt: String,
    state: State<AppState>,
) -> Result<String, String> {
    state
        .engine
        .lock()
        .unwrap()
        .set_cover_passphrase(&passphrase, &salt)
}

#[tauri::command]
fn generate_psk(state: State<AppState>) -> String {
    state.engine.lock().unwrap().generate_psk()
}

#[tauri::command]
fn import_psk(hex_key: String, state: State<AppState>) -> Result<String, String> {
    state.engine.lock().unwrap().import_psk(&hex_key)
}

#[tauri::command]
fn init_x25519(state: State<AppState>) -> String {
    state.engine.lock().unwrap().init_x25519()
}

#[tauri::command]
fn complete_x25519(peer_qr: String, state: State<AppState>) -> Result<String, String> {
    state.engine.lock().unwrap().complete_x25519(&peer_qr)
}

#[tauri::command]
fn set_band(ultrasonic: bool, state: State<AppState>) {
    state.engine.lock().unwrap().set_band(ultrasonic);
}

#[tauri::command]
fn set_profile(turbo: bool, state: State<AppState>) {
    state.engine.lock().unwrap().set_profile(turbo);
}

#[tauri::command]
fn set_stealth_cloak(enabled: bool, state: State<AppState>) {
    state.engine.lock().unwrap().set_stealth_cloak(enabled);
}

#[tauri::command]
fn set_ratchet_enabled(enabled: bool, state: State<AppState>) {
    state.engine.lock().unwrap().set_ratchet_enabled(enabled);
}

#[tauri::command]
fn set_const_padding(enabled: bool, state: State<AppState>) {
    state.engine.lock().unwrap().set_const_padding(enabled);
}

#[tauri::command]
fn resync_ratchet(state: State<AppState>) {
    state.engine.lock().unwrap().resync_ratchet();
}


#[tauri::command]
fn export_psk_bech32(state: State<AppState>) -> String {
    state.engine.lock().unwrap().export_psk_bech32()
}

#[tauri::command]
fn set_mesh_relay(enabled: bool, state: State<AppState>) {
    state.engine.lock().unwrap().set_mesh_relay(enabled);
}

/// Plays a blind relay rebroadcast through the native audio engine.
/// Returns false when the frame was already relayed / seen (loop prevention).
#[tauri::command]
fn encode_relay_text(
    text: String,
    ttl_secs: u16,
    duress: bool,
    flash: bool,
    already_relayed: bool,
    app: tauri::AppHandle,
    state: State<AppState>,
) -> Result<bool, String> {
    let sr = state.audio.sample_rate;
    let pcm = {
        let mut eng = state.engine.lock().unwrap();
        eng.encode_relay_text(&text, ttl_secs, duress, flash, already_relayed, sr)?
    };
    match pcm {
        Some(pcm) => {
            let _ = app;
            state.audio.enqueue_tx(pcm);
            Ok(true)
        }
        None => Ok(false),
    }
}

#[tauri::command]
fn panic_zeroize(state: State<AppState>) -> Result<String, String> {
    state.audio.send(AudioCommand::StopTx)?;
    Ok(state.engine.lock().unwrap().panic_zeroize())
}

#[tauri::command]
fn set_rx_mode(mode: String, state: State<AppState>) -> Result<(), String> {
    state
        .audio
        .send(AudioCommand::SetAnalogMode(mode == "analog"))
}

#[tauri::command]
fn set_loopback(enabled: bool, state: State<AppState>) -> Result<(), String> {
    state.audio.send(AudioCommand::SetLoopback(enabled))
}

#[tauri::command]
fn toggle_mic(enable: bool, state: State<AppState>) -> Result<(), String> {
    let cmd = if enable {
        AudioCommand::StartMic
    } else {
        AudioCommand::StopMic
    };
    state.audio.send(cmd)
}

#[tauri::command]
fn stop_tx(state: State<AppState>) -> Result<(), String> {
    state.audio.send(AudioCommand::StopTx)
}

#[tauri::command]
fn clear_rgb_canvas(state: State<AppState>) {
    state.engine.lock().unwrap().clear_rgb_canvas();
}

#[tauri::command]
fn get_security_audit(state: State<AppState>) -> SecurityAudit {
    state.engine.lock().unwrap().security_audit()
}

#[tauri::command]
fn send_text_tactical(
    text: String,
    ttl_secs: u16,
    duress: bool,
    flash: bool,
    cover_text: String,
    state: State<AppState>,
) -> Result<usize, String> {
    let sr = state.audio.sample_rate;
    let cover = if cover_text.trim().is_empty() {
        None
    } else {
        Some(cover_text.as_str())
    };
    let (pcm, len) = state
        .engine
        .lock()
        .unwrap()
        .encode_text_tactical(&text, ttl_secs, duress, flash, cover, sr)?;
    state.audio.send(AudioCommand::PlayPcm(pcm))?;
    Ok(len)
}

#[tauri::command]
fn send_beacon(
    code: String,
    duress: bool,
    ttl_secs: u16,
    state: State<AppState>,
) -> Result<usize, String> {
    let sr = state.audio.sample_rate;
    let (pcm, len) = state
        .engine
        .lock()
        .unwrap()
        .encode_beacon(&code, duress, ttl_secs, sr)?;
    state.audio.send(AudioCommand::PlayPcm(pcm))?;
    Ok(len)
}

#[tauri::command]
fn send_drawing_strokes(
    strokes: Vec<StrokePoint>,
    state: State<AppState>,
) -> Result<usize, String> {
    let sr = state.audio.sample_rate;
    let (pcm, len) = state
        .engine
        .lock()
        .unwrap()
        .encode_strokes(&strokes, sr)?;
    state.audio.send(AudioCommand::PlayPcm(pcm))?;
    Ok(len)
}

#[tauri::command]
fn send_encrypted_rgb_image(
    rgb_bytes: Vec<u8>,
    state: State<AppState>,
) -> Result<(), String> {
    let sr = state.audio.sample_rate;
    let pcm = state
        .engine
        .lock()
        .unwrap()
        .encode_rgb_image(&rgb_bytes, sr)?;
    state.audio.send(AudioCommand::StopTx)?;
    state.audio.send(AudioCommand::PlayPcm(pcm))
}

#[tauri::command]
fn export_text_wav(
    text: String,
    ttl_secs: u16,
    duress: bool,
    flash: bool,
    cover_text: String,
    state: State<AppState>,
) -> Result<Vec<u8>, String> {
    let cover = if cover_text.trim().is_empty() {
        None
    } else {
        Some(cover_text.as_str())
    };
    state
        .engine
        .lock()
        .unwrap()
        .export_text_wav(&text, ttl_secs, duress, flash, cover)
}

#[tauri::command]
fn decode_wav_bytes(
    wav_bytes: Vec<u8>,
    state: State<AppState>,
) -> Result<Vec<SonicEvent>, String> {
    state.engine.lock().unwrap().decode_wav_bytes(&wav_bytes)
}

#[tauri::command]
fn reset_dedup_cache(state: State<AppState>) {
    state.engine.lock().unwrap().reset_dedup_cache();
}

#[tauri::command]
fn send_x25519_audio(state: State<AppState>) -> Result<String, String> {
    let sr = state.audio.sample_rate;
    let (pcm, qr) = state.engine.lock().unwrap().encode_x25519_audio(sr)?;
    state.audio.send(AudioCommand::PlayPcm(pcm))?;
    Ok(qr)
}

#[tauri::command]
fn send_file_drop(
    filename: String,
    bytes: Vec<u8>,
    ttl_secs: u16,
    state: State<AppState>,
) -> Result<usize, String> {
    let sr = state.audio.sample_rate;
    let (pcm, len) = state
        .engine
        .lock()
        .unwrap()
        .encode_file_drop(&filename, &bytes, ttl_secs, sr)?;
    state.audio.send(AudioCommand::PlayPcm(pcm))?;
    Ok(len)
}

#[tauri::command]
fn send_grid_pin(
    lat: f64,
    lon: f64,
    alt_m: f32,
    label: String,
    ttl_secs: u16,
    duress: bool,
    state: State<AppState>,
) -> Result<usize, String> {
    let sr = state.audio.sample_rate;
    let (pcm, len) = state
        .engine
        .lock()
        .unwrap()
        .encode_grid_pin(lat, lon, alt_m, &label, ttl_secs, duress, sr)?;
    state.audio.send(AudioCommand::PlayPcm(pcm))?;
    Ok(len)
}

#[tauri::command]
fn send_ack(acked_seq: u32, state: State<AppState>) -> Result<(), String> {
    let sr = state.audio.sample_rate;
    let pcm = state.engine.lock().unwrap().encode_ack(acked_seq, sr)?;
    state.audio.send(AudioCommand::PlayPcm(pcm))
}

#[tauri::command]
fn embed_text_in_wav_carrier(
    carrier_wav: Vec<u8>,
    text: String,
    ttl_secs: u16,
    duress: bool,
    flash: bool,
    cover_text: String,
    state: State<AppState>,
) -> Result<Vec<u8>, String> {
    let cover = if cover_text.trim().is_empty() {
        None
    } else {
        Some(cover_text.as_str())
    };
    state
        .engine
        .lock()
        .unwrap()
        .embed_text_in_wav_carrier(&carrier_wav, &text, ttl_secs, duress, flash, cover)
}

#[tauri::command]
fn rgb_row_progress(state: State<AppState>) -> usize {
    state.engine.lock().unwrap().rgb_row_progress()
}

#[tauri::command]
fn run_self_diagnostics(state: State<AppState>) -> SelfTestReport {
    state.engine.lock().unwrap().run_self_diagnostics()
}

#[tauri::command]
fn run_calibration_probe(state: State<AppState>) -> Result<(), String> {
    state.audio.send(AudioCommand::RunCalibrationProbe)
}

#[tauri::command]
fn run_band_sweep_probe(state: State<AppState>) -> Result<(), String> {
    state.audio.send(AudioCommand::RunBandSweep)
}

#[tauri::command]
fn generate_cover_wav(preset: String, seconds: f32) -> Result<Vec<u8>, String> {
    let preset = soniclink_core::wav::CoverPreset::parse(&preset).ok_or_else(|| "preset must be rain|pad|vinyl".to_string())?;
    Ok(soniclink_core::wav::generate_cover_wav(preset, 48_000, seconds))
}

#[tauri::command]
fn seal_mission_log(log_json: String, state: State<AppState>) -> Result<Vec<u8>, String> {
    state.engine.lock().unwrap().seal_mission_log(&log_json)
}

#[tauri::command]
fn open_mission_log(sealed: Vec<u8>, state: State<AppState>) -> Result<String, String> {
    state.engine.lock().unwrap().open_mission_log(&sealed)
}


#[derive(Serialize)]
struct DeviceLists { inputs: Vec<String>, outputs: Vec<String> }

#[tauri::command]
fn list_audio_devices() -> DeviceLists {
    let host = cpal::default_host();
    let (inputs, outputs) = audio_io::list_audio_devices(&host);
    DeviceLists { inputs, outputs }
}

#[tauri::command]
fn set_audio_devices(input: Option<String>, output: Option<String>, state: State<AppState>) -> Result<(), String> {
    let norm = |s: Option<String>| s.filter(|x| !x.trim().is_empty() && !x.eq_ignore_ascii_case("default"));
    state.audio.send(AudioCommand::SetDevices { input: norm(input), output: norm(output) })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let engine = Arc::new(Mutex::new(SonicEngine::new(48_000)));
            let audio = AudioEngineHandle::spawn(app.handle().clone(), engine.clone());
            if audio.sample_rate != 48_000 {
                *engine.lock().unwrap() = SonicEngine::new(audio.sample_rate);
            }
            app.manage(AppState { engine, audio });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            set_callsign,
            set_passphrase,
            set_cover_passphrase,
            generate_psk,
            import_psk,
            init_x25519,
            complete_x25519,
            set_band,
            set_profile,
            set_stealth_cloak,
            set_ratchet_enabled,
            set_const_padding,
            resync_ratchet,
            export_psk_bech32,
            set_mesh_relay,
            encode_relay_text,
            panic_zeroize,
            set_rx_mode,
            set_loopback,
            toggle_mic,
            stop_tx,
            clear_rgb_canvas,
            get_security_audit,
            send_text_tactical,
            send_beacon,
            send_drawing_strokes,
            send_encrypted_rgb_image,
            export_text_wav,
            decode_wav_bytes,
            reset_dedup_cache,
            send_x25519_audio,
            send_file_drop,
            send_grid_pin,
            send_ack,
            embed_text_in_wav_carrier,
            rgb_row_progress,
            run_self_diagnostics,
            run_calibration_probe,
            run_band_sweep_probe,
            generate_cover_wav,
            list_audio_devices,
            set_audio_devices,
            seal_mission_log,
            open_mission_log,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
