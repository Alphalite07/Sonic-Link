use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use soniclink_core::engine::SonicEngine;
use std::collections::VecDeque;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

pub enum AudioCommand {
    PlayPcm(Vec<f32>),
    StopTx,
    StartMic,
    StopMic,
    SetLoopback(bool),
    SetAnalogMode(bool),
    RunCalibrationProbe,
}

#[derive(Clone)]
pub struct AudioEngineHandle {
    tx: mpsc::Sender<AudioCommand>,
    pub sample_rate: u32,
}

impl AudioEngineHandle {
    pub fn spawn(app: AppHandle, engine: Arc<Mutex<SonicEngine>>) -> Self {
        let host = cpal::default_host();
        let default_sr = host
            .default_output_device()
            .and_then(|d| d.default_output_config().ok())
            .map(|c| c.sample_rate().0)
            .unwrap_or(48_000);

        let (tx, rx) = mpsc::channel::<AudioCommand>();

        thread::spawn(move || {
            run_audio_thread(app, rx, engine, default_sr);
        });

        Self {
            tx,
            sample_rate: default_sr,
        }
    }

    pub fn send(&self, cmd: AudioCommand) -> Result<(), String> {
        self.tx
            .send(cmd)
            .map_err(|e| format!("Audio thread offline: {e}"))
    }
}

fn run_audio_thread(
    app: AppHandle,
    cmd_rx: mpsc::Receiver<AudioCommand>,
    engine: Arc<Mutex<SonicEngine>>,
    out_sr: u32,
) {
    let host = cpal::default_host();

    let play_queue: Arc<Mutex<VecDeque<f32>>> = Arc::new(Mutex::new(VecDeque::new()));
    let _out_stream = start_output_stream(&host, play_queue.clone());

    let mut in_stream: Option<cpal::Stream> = None;
    let mut in_sr: u32 = out_sr;
    let (mic_tx, mic_rx) = mpsc::channel::<Vec<f32>>();
    let mut last_rgb_emit = Instant::now();
    let mut last_tel_emit = Instant::now();
    let mut analog_mode = false;

    let mut loopback_mode = false;
    let mut last_tx_active: Option<Instant> = None;
    let mut was_self_muted = false;

    let mut probe_until: Option<Instant> = None;
    let mut probe_buf: Vec<f32> = Vec::new();
    let mut temp_mic_for_probe = false;

    loop {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                AudioCommand::PlayPcm(samples) => {
                    if let Ok(mut q) = play_queue.lock() {
                        q.extend(samples);
                    }
                }
                AudioCommand::SetLoopback(enabled) => {
                    loopback_mode = enabled;
                }
                AudioCommand::SetAnalogMode(enabled) => {
                    analog_mode = enabled;
                    if let Ok(mut eng) = engine.lock() {
                        eng.set_analog_mode(enabled);
                    }
                }
                AudioCommand::StartMic => {
                    if in_stream.is_none() {
                        if let Some((stream, sr)) = start_input_stream(&host, mic_tx.clone()) {
                            in_sr = sr;
                            if let Ok(mut eng) = engine.lock() {
                                eng.set_rx_sample_rate(sr);
                            }
                            in_stream = Some(stream);
                            temp_mic_for_probe = false;
                            let _ = app.emit("mic-status", format!("Listening ({sr} Hz)"));
                        } else {
                            let _ = app.emit("mic-status", "Mic failed to open");
                        }
                    }
                }
                AudioCommand::RunCalibrationProbe => {
                    if in_stream.is_none() {
                        if let Some((stream, sr)) = start_input_stream(&host, mic_tx.clone()) {
                            in_sr = sr;
                            in_stream = Some(stream);
                            temp_mic_for_probe = true;
                        }
                    }
                    probe_buf.clear();
                    probe_until = Some(Instant::now() + Duration::from_millis(550));
                    let chirp = SonicEngine::generate_calibration_chirp(out_sr);
                    if let Ok(mut q) = play_queue.lock() {
                        q.extend(chirp);
                    }
                }
                AudioCommand::StopTx => {
                    if let Ok(mut q) = play_queue.lock() {
                        q.clear();
                    }
                    last_tx_active = None;
                    was_self_muted = false;
                    let _ = app.emit("tx-mute-state", false);
                }
                AudioCommand::StopMic => {
                    in_stream = None;
                    temp_mic_for_probe = false;
                    while mic_rx.try_recv().is_ok() {}
                    let _ = app.emit("mic-status", "Mic Off");
                }
            }
        }

        // Acoustic Echo Self-Mute: pause mic while TX is playing + 320ms room reverb tail
        let tx_active = play_queue.lock().map(|q| !q.is_empty()).unwrap_or(false);
        if tx_active {
            last_tx_active = Some(Instant::now());
        }
        let self_muted = !loopback_mode
            && probe_until.is_none()
            && last_tx_active.map_or(false, |t| t.elapsed() < Duration::from_millis(320));

        if self_muted != was_self_muted {
            was_self_muted = self_muted;
            let _ = app.emit("tx-mute-state", self_muted);
            if self_muted {
                if let Ok(mut eng) = engine.lock() {
                    eng.reset_rx();
                }
            }
        }

        while let Ok(mono_samples) = mic_rx.try_recv() {
            if let Some(deadline) = probe_until {
                probe_buf.extend_from_slice(&mono_samples);
                if Instant::now() >= deadline {
                    let report = SonicEngine::analyze_calibration_samples(&probe_buf, in_sr);
                    let _ = app.emit("calibration-result", &report);
                    probe_buf.clear();
                    probe_until = None;
                    if temp_mic_for_probe {
                        in_stream = None;
                        temp_mic_for_probe = false;
                    }
                }
                continue;
            }

            if self_muted {
                continue;
            }
            if let Ok(mut eng) = engine.lock() {
                let events = eng.push_mic_samples(&mono_samples);
                if !events.is_empty() {
                    let _ = app.emit("rx-events", &events);
                }
                if last_tel_emit.elapsed() >= Duration::from_millis(50) {
                    let _ = app.emit("rx-telemetry", eng.telemetry());
                    last_tel_emit = Instant::now();
                }
                if last_rgb_emit.elapsed() >= Duration::from_millis(60) {
                    if analog_mode {
                        let _ = app.emit("rx-rgb-frame", eng.get_rgb_frame());
                    }
                    last_rgb_emit = Instant::now();
                }
            }
        }

        thread::sleep(Duration::from_millis(5));
    }
}

fn start_output_stream(
    host: &cpal::Host,
    queue: Arc<Mutex<VecDeque<f32>>>,
) -> Option<cpal::Stream> {
    let device = host.default_output_device()?;
    let config = device.default_output_config().ok()?;
    let channels = config.channels() as usize;

    let stream = match config.sample_format() {
        SampleFormat::F32 => device.build_output_stream(
            &config.into(),
            move |data: &mut [f32], _| {
                if let Ok(mut q) = queue.lock() {
                    for frame in data.chunks_mut(channels) {
                        let s = q.pop_front().unwrap_or(0.0);
                        for ch in frame.iter_mut() {
                            *ch = s;
                        }
                    }
                }
            },
            |err| eprintln!("Audio output error: {err}"),
            None,
        ),
        SampleFormat::I16 => device.build_output_stream(
            &config.into(),
            move |data: &mut [i16], _| {
                if let Ok(mut q) = queue.lock() {
                    for frame in data.chunks_mut(channels) {
                        let s = (q.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0)
                            * i16::MAX as f32) as i16;
                        for ch in frame.iter_mut() {
                            *ch = s;
                        }
                    }
                }
            },
            |err| eprintln!("Audio output error: {err}"),
            None,
        ),
        SampleFormat::U8 => device.build_output_stream(
            &config.into(),
            move |data: &mut [u8], _| {
                if let Ok(mut q) = queue.lock() {
                    for frame in data.chunks_mut(channels) {
                        let s = ((q.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0) * 127.0) + 128.0)
                            as u8;
                        for ch in frame.iter_mut() {
                            *ch = s;
                        }
                    }
                }
            },
            |err| eprintln!("Audio output error: {err}"),
            None,
        ),
        _ => return None,
    }
    .ok()?;

    stream.play().ok()?;
    Some(stream)
}

fn start_input_stream(
    host: &cpal::Host,
    tx: mpsc::Sender<Vec<f32>>,
) -> Option<(cpal::Stream, u32)> {
    let device = host.default_input_device()?;
    let config = device.default_input_config().ok()?;
    let sr = config.sample_rate().0;
    let channels = config.channels() as usize;

    let stream = match config.sample_format() {
        SampleFormat::F32 => device.build_input_stream(
            &config.into(),
            move |data: &[f32], _| {
                let mono: Vec<f32> = data.chunks(channels).map(|f| f[0]).collect();
                let _ = tx.send(mono);
            },
            |err| eprintln!("Mic input error: {err}"),
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            &config.into(),
            move |data: &[i16], _| {
                let mono: Vec<f32> = data
                    .chunks(channels)
                    .map(|f| f[0] as f32 / i16::MAX as f32)
                    .collect();
                let _ = tx.send(mono);
            },
            |err| eprintln!("Mic input error: {err}"),
            None,
        ),
        SampleFormat::U8 => device.build_input_stream(
            &config.into(),
            move |data: &[u8], _| {
                let mono: Vec<f32> = data
                    .chunks(channels)
                    .map(|f| (f[0] as f32 - 128.0) / 128.0)
                    .collect();
                let _ = tx.send(mono);
            },
            |err| eprintln!("Mic input error: {err}"),
            None,
        ),
        _ => return None,
    }
    .ok()?;

    stream.play().ok()?;
    Some((stream, sr))
}
