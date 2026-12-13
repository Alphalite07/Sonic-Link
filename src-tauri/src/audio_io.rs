use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use soniclink_core::engine::SonicEngine;
use std::cell::UnsafeCell;
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

pub enum AudioCommand {
    SetDevices { input: Option<String>, output: Option<String> },
    PlayPcm(Vec<f32>),
    StopTx,
    StartMic,
    StopMic,
    SetLoopback(bool),
    SetAnalogMode(bool),
    RunCalibrationProbe,
    RunBandSweep,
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

    pub fn enqueue_tx(&self, pcm: Vec<f32>) {
        let _ = self.send(AudioCommand::PlayPcm(pcm));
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

    let tx_active_flag = Arc::new(AtomicBool::new(false));
    let play_queue: Arc<LockFreeRing> = Arc::new(LockFreeRing::new(48_000 * 32, tx_active_flag));
    let mut want_in: Option<String> = None;
    let mut want_out: Option<String> = None;
    let mut _out_stream = start_output_stream(&host, play_queue.clone(), &want_out);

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
    let mut sweep_until: Option<Instant> = None;
    let mut sweep_buf: Vec<f32> = Vec::new();

    loop {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                AudioCommand::PlayPcm(samples) => {
                    play_queue.push_all(&samples);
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
                AudioCommand::SetDevices { input, output } => {
                    want_in = input; want_out = output;
                    // Restart output on the new device; restart input if running.
                    _out_stream = start_output_stream(&host, play_queue.clone(), &want_out);
                    if in_stream.is_some() {
                        in_stream = None;
                        while mic_rx.try_recv().is_ok() {}
                        if let Some((stream, sr)) = start_input_stream(&host, mic_tx.clone(), &want_in) {
                            in_sr = sr;
                            if let Ok(mut eng) = engine.lock() { eng.set_rx_sample_rate(sr); }
                            in_stream = Some(stream);
                        }
                    }
                }
                AudioCommand::StartMic => {
                    if in_stream.is_none() {
                        if let Some((stream, sr)) = start_input_stream(&host, mic_tx.clone(), &want_in) {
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
                        if let Some((stream, sr)) = start_input_stream(&host, mic_tx.clone(), &want_in) {
                            in_sr = sr;
                            in_stream = Some(stream);
                            temp_mic_for_probe = true;
                        }
                    }
                    probe_buf.clear();
                    probe_until = Some(Instant::now() + Duration::from_millis(550));
                    let chirp = SonicEngine::generate_calibration_chirp(out_sr);
                    play_queue.push_all(&chirp);
                }
                AudioCommand::RunBandSweep => {
                    if in_stream.is_none() {
                        if let Some((stream, sr)) = start_input_stream(&host, mic_tx.clone(), &want_in) {
                            in_sr = sr;
                            in_stream = Some(stream);
                            temp_mic_for_probe = true;
                        }
                    }
                    sweep_buf.clear();
                    let sweep = SonicEngine::generate_band_sweep(out_sr);
                    sweep_until = Some(Instant::now() + Duration::from_millis((sweep.len() as f32 / out_sr as f32 * 1000.0) as u64 + 500));
                    play_queue.push_all(&sweep);
                }
                AudioCommand::StopTx => {
                    play_queue.clear();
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
        let tx_active = play_queue.is_active() || play_queue.len() > 0;
        if tx_active {
            last_tx_active = Some(Instant::now());
        }
        let self_muted = !loopback_mode
            && probe_until.is_none() && sweep_until.is_none()
            && last_tx_active.is_some_and(|t| t.elapsed() < Duration::from_millis(320));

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
            if let Some(deadline) = sweep_until {
                sweep_buf.extend_from_slice(&mono_samples);
                if Instant::now() >= deadline {
                    let pts = SonicEngine::analyze_band_sweep(&sweep_buf, in_sr);
                    let _ = app.emit("sweep-result", &pts);
                    sweep_buf.clear(); sweep_until = None;
                    if temp_mic_for_probe { in_stream = None; temp_mic_for_probe = false; }
                }
                continue;
            }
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

pub fn list_audio_devices(host: &cpal::Host) -> (Vec<String>, Vec<String>) {
    let ins: Vec<String> = host.input_devices().map(|it| it.map(|d| d.name().unwrap_or_else(|_| "input".into())).collect()).unwrap_or_default();
    let outs: Vec<String> = host.output_devices().map(|it| it.map(|d| d.name().unwrap_or_else(|_| "output".into())).collect()).unwrap_or_default();
    (ins, outs)
}


/// Single-producer/single-consumer lock-free ring used by the cpal output
/// callback. The callback never locks, allocates, or blocks: it only reads
/// atomically-published samples (silence on underrun).
// SAFETY: exactly one producer writes slots before publishing via Release tail;
// exactly one consumer reads slots after Acquire tail. No concurrent same-slot access.
unsafe impl Sync for LockFreeRing {}
unsafe impl Send for LockFreeRing {}
pub struct LockFreeRing {
    buf: Box<[UnsafeCell<f32>]>,
    _marker: std::marker::PhantomData<*mut ()>,
    head: std::sync::atomic::AtomicUsize, // consumer (audio callback)
    tail: std::sync::atomic::AtomicUsize, // producer (audio thread)
    mask: usize,
    active: Arc<AtomicBool>,
}
impl LockFreeRing {
    pub fn new(cap_pow2: usize, active: Arc<AtomicBool>) -> Self {
        let cap = cap_pow2.next_power_of_two();
        Self { buf: (0..cap).map(|_| UnsafeCell::new(0.0f32)).collect::<Vec<_>>().into_boxed_slice(), _marker: std::marker::PhantomData, head: std::sync::atomic::AtomicUsize::new(0), tail: std::sync::atomic::AtomicUsize::new(0), mask: cap - 1, active }
    }
    pub fn push_all(&self, samples: &[f32]) {
        let mut tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        for &s in samples {
            let next = (tail + 1) & self.mask;
            if next == head { break; } // full: drop remainder rather than block
            unsafe { *self.buf[tail].get() = s; } tail = next;
        }
        self.tail.store(tail, Ordering::Release);
    }
    pub fn pop(&self) -> f32 {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail { self.active.store(false, Ordering::Relaxed); return 0.0; }
        let v = unsafe { *self.buf[head].get() };
        self.active.store(true, Ordering::Relaxed);
        self.head.store((head + 1) & self.mask, Ordering::Release);
        v
    }
    pub fn is_active(&self) -> bool { self.active.load(Ordering::Relaxed) }
    pub fn clear(&self) {
        let tail = self.tail.load(Ordering::Relaxed);
        self.head.store(tail, Ordering::Release);
        self.active.store(false, Ordering::Relaxed);
    }
    pub fn len(&self) -> usize {
        let h = self.head.load(Ordering::Relaxed); let t = self.tail.load(Ordering::Relaxed);
        t.wrapping_sub(h) & self.mask
    }
}

fn pick_device(host: &cpal::Host, want: &Option<String>, input: bool) -> Option<cpal::Device> {
    let want_l = want.as_ref().map(|s| s.to_lowercase());
    let iter: Box<dyn Iterator<Item = cpal::Device>> = if input {
        match host.input_devices() { Ok(it) => Box::new(it), Err(_) => return host.default_input_device() }
    } else {
        match host.output_devices() { Ok(it) => Box::new(it), Err(_) => return host.default_output_device() }
    };
    if let Some(w) = &want_l {
        let mut fallback = None;
        for d in iter {
            let n = d.name().unwrap_or_default().to_lowercase();
            if n.contains(w.as_str()) { return Some(d); }
            if fallback.is_none() { fallback = Some(d); }
        }
        return fallback;
    }
    if input { host.default_input_device() } else { host.default_output_device() }
}

fn start_output_stream(
    host: &cpal::Host,
    queue: Arc<LockFreeRing>,
    want: &Option<String>,
) -> Option<cpal::Stream> {
    let device = pick_device(host, want, false)?;
    let config = device.default_output_config().ok()?;
    let channels = config.channels() as usize;

    let stream = match config.sample_format() {
        SampleFormat::F32 => device.build_output_stream(
            &config.into(),
            move |data: &mut [f32], _| {
                for frame in data.chunks_mut(channels) {
                    let s = queue.pop();
                    for ch in frame.iter_mut() { *ch = s; }
                }
            },
            |_err| {},
            None,
        ),
        SampleFormat::I16 => device.build_output_stream(
            &config.into(),
            move |data: &mut [i16], _| {
                for frame in data.chunks_mut(channels) {
                    let s = (queue.pop().clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                    for ch in frame.iter_mut() { *ch = s; }
                }
            },
            |_err| {},
            None,
        ),
        SampleFormat::U8 => device.build_output_stream(
            &config.into(),
            move |data: &mut [u8], _| {
                for frame in data.chunks_mut(channels) {
                    let s = ((queue.pop().clamp(-1.0, 1.0) * 127.0) + 128.0) as u8;
                    for ch in frame.iter_mut() { *ch = s; }
                }
            },
            |_err| {},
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
    want: &Option<String>,
) -> Option<(cpal::Stream, u32)> {
    let device = pick_device(host, want, true)?;
    let config = device.default_input_config().ok()?;
    let sr = config.sample_rate().0;
    let channels = config.channels() as usize;

    let stream = match config.sample_format() {
        SampleFormat::F32 => device.build_input_stream(
            &config.into(),
            move |data: &[f32], _| {
                let mono: Vec<f32> = data.chunks(channels).map(|f| f.iter().sum::<f32>() / channels as f32).collect();
                let _ = tx.send(mono);
            },
            |_err| {},
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            &config.into(),
            move |data: &[i16], _| {
                let mono: Vec<f32> = data
                    .chunks(channels)
                    .map(|f| f.iter().map(|s| *s as f32 / i16::MAX as f32).sum::<f32>() / channels as f32)
                    .collect();
                let _ = tx.send(mono);
            },
            |_err| {},
            None,
        ),
        SampleFormat::U8 => device.build_input_stream(
            &config.into(),
            move |data: &[u8], _| {
                let mono: Vec<f32> = data
                    .chunks(channels)
                    .map(|f| f.iter().map(|s| (*s as f32 - 128.0) / 128.0).sum::<f32>() / channels as f32)
                    .collect();
                let _ = tx.send(mono);
            },
            |_err| {},
            None,
        ),
        _ => return None,
    }
    .ok()?;

    stream.play().ok()?;
    Some((stream, sr))
}


#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ring_spsc_integrity_under_load() {
        let ring = Arc::new(LockFreeRing::new(1024, Arc::new(AtomicBool::new(false))));
        let prod = ring.clone();
        let total: usize = 200_000;
        // Values are i+1 so a real 0.0 sample (underrun) is distinguishable.
        let handle = thread::spawn(move || {
            let mut sent = 0usize;
            while sent < total {
                while prod.len() > 900 { std::hint::spin_loop(); }
                let end = (sent + 64).min(total);
                let chunk: Vec<f32> = (sent..end).map(|i| (i + 1) as f32).collect();
                prod.push_all(&chunk);
                sent = end;
            }
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        for expected in 1..=total {
            loop {
                let v = ring.pop();
                if v != 0.0 {
                    assert_eq!(v, expected as f32, "corruption/reorder at {expected}");
                    break;
                }
                assert!(Instant::now() < deadline, "timeout waiting for {expected}");
                std::hint::spin_loop();
            }
        }
        let _ = handle.join();
    }
    #[test]
    fn ring_wraparound_and_full_drop() {
        let ring = LockFreeRing::new(16, Arc::new(AtomicBool::new(false)));
        for i in 0..15 { ring.push_all(&[i as f32]); }
        ring.push_all(&[999.0]); // full: dropped, no overwrite
        assert_eq!(ring.len(), 15);
        for i in 0..15 { assert_eq!(ring.pop(), i as f32); }
        assert_eq!(ring.pop(), 0.0);
        ring.push_all(&[7.0, 8.0]);
        assert_eq!(ring.pop(), 7.0);
        assert_eq!(ring.pop(), 8.0);
    }
}
