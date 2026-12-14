export type StrokePoint = {
  x: number;
  y: number;
  color_idx: number;
  pen_down: boolean;
};

export type RxTelemetry = {
  bins: number[];
  snr_db: number;
  state: string;
  receiving_bytes: number;
  active_slots: number[];
  band_start_hz: number;
  band_step_hz: number;
};

export type SessionStats = {
  frames_tx: number;
  frames_rx: number;
  fec_corrected_bytes: number;
  replay_rejections: number;
  last_snr_db: number;
  snr_history: number[];
};

export type SecurityAudit = {
  fingerprint: string;
  callsign: string;
  ratchet_enabled: boolean;
  tx_seq: number;
  has_cover_key: boolean;
  const_padding: boolean;
  stealth_cloak: boolean;
  band: "Audible" | "Ultrasonic";
  profile: "TurboDualBand" | "RobustSingleBand";
  keyed_sync_hz: [number, number, number, number];
  stats?: SessionStats;
};

export type DiagnosticItem = {
  name: string;
  passed: boolean;
  detail: string;
};

export type SelfTestReport = {
  all_passed: boolean;
  turbo_bps: number;
  items: DiagnosticItem[];
};

export type CalibrationReport = {
  audible_snr_db: number;
  ultrasonic_snr_db: number;
  ultrasonic_supported: boolean;
  recommended_band: string;
};

export type SweepPoint = { hz: number; db: number };

export type SonicTextEvent = {
  text: string;
  callsign: string;
  seq: number;
  ttl_secs: number;
  flags: number;
  is_cover_layer: boolean;
  forward_secret: boolean;
  fec_repaired: number;
  snr_db: number;
};

export type SonicBeaconEvent = {
  code: string;
  callsign: string;
  seq: number;
  flags: number;
  ttl_secs: number;
};

export type SonicFileEvent = {
  filename: string;
  bytes: number[];
  sha256_short: string;
  callsign: string;
  seq: number;
  ttl_secs: number;
  fec_repaired: number;
};

export type SonicGridEvent = {
  lat: number;
  lon: number;
  alt_m: number;
  label: string;
  callsign: string;
  seq: number;
  ttl_secs: number;
  flags: number;
};

export type SonicAckEvent = {
  acked_seq: number;
  from_callsign: string;
  seq: number;
};

export type SonicPeerPubKeyEvent = {
  qr_payload: string;
  callsign: string;
};

export type SonicEvent =
  | { kind: "Text"; data: SonicTextEvent }
  | { kind: "Drawing"; data: { strokes: StrokePoint[]; callsign: string; seq: number } }
  | { kind: "Beacon"; data: SonicBeaconEvent }
  | { kind: "FileDrop"; data: SonicFileEvent }
  | { kind: "GridPin"; data: SonicGridEvent }
  | { kind: "DeliveryAck"; data: SonicAckEvent }
  | { kind: "PeerPubKey"; data: SonicPeerPubKeyEvent }
  | { kind: "Status"; data: string }
  | { kind: "Error"; data: string };

export const FLAG_DURESS = 0x01;
export const FLAG_FLASH = 0x02;
export const FLAG_RELAYED = 0x10;

export interface SonicCallbacks {
  onMicStatus: (s: string) => void;
  onMuteState: (muted: boolean) => void;
  onStatus: (s: string) => void;
  onError: (s: string) => void;
  onText: (ev: SonicTextEvent) => void;
  onBeacon: (ev: SonicBeaconEvent) => void;
  onFileDrop: (ev: SonicFileEvent) => void;
  onGridPin: (ev: SonicGridEvent) => void;
  onDeliveryAck: (ev: SonicAckEvent) => void;
  onPeerPubKey: (ev: SonicPeerPubKeyEvent) => void;
  onDrawing: (pts: StrokePoint[], callsign: string, seq: number) => void;
  onRgbFrame: (rgb: Uint8Array | number[], row?: number) => void;
  onTelemetry: (t: RxTelemetry) => void;
  onCalibration?: (c: CalibrationReport) => void;
  onSweep?: (pts: SweepPoint[]) => void;
}

export const isTauri = () =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export class SonicBackend {
  private cb: SonicCallbacks;

  private audioCtx: AudioContext | null = null;
  private micStream: MediaStream | null = null;
  private micSource: MediaStreamAudioSourceNode | null = null;
  private workletNode: AudioWorkletNode | null = null;
  private silentGain: GainNode | null = null;
  private activeSources: AudioBufferSourceNode[] = [];
  private wasm: any = null;

  private loopback = false;
  private muteUntil = 0;
  private wasMuted = false;
  private rgbTimer: number | null = null;
  private analogMode = false;
  private lastTelMs = 0;
  private probeChunks: Float32Array[] | null = null;
  private sweepChunks: Float32Array[] | null = null;

  constructor(cb: SonicCallbacks) {
    this.cb = cb;
  }

  private dispatchEvents(events: SonicEvent[]) {
    for (const ev of events) {
      if (ev.kind === "Text") this.cb.onText(ev.data);
      else if (ev.kind === "Beacon") this.cb.onBeacon(ev.data);
      else if (ev.kind === "FileDrop") this.cb.onFileDrop(ev.data);
      else if (ev.kind === "GridPin") this.cb.onGridPin(ev.data);
      else if (ev.kind === "DeliveryAck") this.cb.onDeliveryAck(ev.data);
      else if (ev.kind === "PeerPubKey") this.cb.onPeerPubKey(ev.data);
      else if (ev.kind === "Drawing")
        this.cb.onDrawing(ev.data.strokes, ev.data.callsign, ev.data.seq);
      else if (ev.kind === "Status") this.cb.onStatus(ev.data);
      else if (ev.kind === "Error") this.cb.onError(ev.data);
    }
  }

  async init() {
    if (isTauri()) {
      const { listen } = await import("@tauri-apps/api/event");
      listen<string>("mic-status", (e) => this.cb.onMicStatus(e.payload));
      listen<boolean>("tx-mute-state", (e) => this.cb.onMuteState(e.payload));
      listen<SonicEvent[]>("rx-events", (e) => this.dispatchEvents(e.payload));
      listen<RxTelemetry>("rx-telemetry", (e) => this.cb.onTelemetry(e.payload));
      listen<CalibrationReport>("calibration-result", (e) =>
        this.cb.onCalibration?.(e.payload)
      );
      listen<SweepPoint[]>("sweep-result", (e) => this.cb.onSweep?.(e.payload));
      listen<number[]>("rx-rgb-frame", async (e) => {
        const row = await this.tauriInvoke<number>("rgb_row_progress").catch(() => undefined);
        this.cb.onRgbFrame(e.payload, row);
      });
    } else {
      const mod = await import("./wasm-pkg/soniclink_wasm.js");
      await mod.default();
      this.audioCtx = new (window.AudioContext ||
        (window as any).webkitAudioContext)({
        sampleRate: 48000,
      });
      this.wasm = new mod.WasmSonicEngine(this.audioCtx.sampleRate);
    }
  }

  private async tauriInvoke<T>(
    cmd: string,
    args?: Record<string, unknown>
  ): Promise<T> {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<T>(cmd, args);
  }

  private playWebPcm(pcm: Float32Array) {
    if (!this.audioCtx) return;
    if (this.audioCtx.state === "suspended") this.audioCtx.resume();

    const buf = this.audioCtx.createBuffer(1, pcm.length, this.audioCtx.sampleRate);
    buf.copyToChannel(new Float32Array(pcm), 0);

    const src = this.audioCtx.createBufferSource();
    src.buffer = buf;
    src.connect(this.audioCtx.destination);

    this.activeSources.push(src);
    src.onended = () => {
      this.activeSources = this.activeSources.filter((s) => s !== src);
    };

    const durMs = (pcm.length / this.audioCtx.sampleRate) * 1000;
    this.muteUntil = Math.max(this.muteUntil, performance.now() + durMs + 320);
    if (!this.loopback) {
      this.wasm?.reset_rx();
      this.cb.onMuteState(true);
      this.wasMuted = true;
    }

    src.start();
  }

  async stopTx() {
    if (isTauri()) return this.tauriInvoke<void>("stop_tx");

    for (const src of this.activeSources) {
      try {
        src.stop();
        src.disconnect();
      } catch {
        // already stopped
      }
    }
    this.activeSources = [];
    this.muteUntil = 0;
    this.wasMuted = false;
    this.cb.onMuteState(false);
  }

  async setCallsign(callsign: string) {
    if (isTauri()) return this.tauriInvoke<void>("set_callsign", { callsign });
    this.wasm.set_callsign(callsign);
  }

  async setPassphrase(passphrase: string, salt: string): Promise<string> {
    if (isTauri()) return this.tauriInvoke("set_passphrase", { passphrase, salt });
    return this.wasm.set_passphrase(passphrase, salt);
  }

  async setCoverPassphrase(passphrase: string, salt: string): Promise<string> {
    if (isTauri()) return this.tauriInvoke("set_cover_passphrase", { passphrase, salt });
    return this.wasm.set_cover_passphrase(passphrase, salt);
  }

  async exportPskBech32(): Promise<string> {
    if (isTauri()) return this.tauriInvoke("export_psk_bech32");
    return this.wasm.export_psk_bech32();
  }

  async setMeshRelay(enabled: boolean): Promise<void> {
    if (isTauri()) {
      await this.tauriInvoke("set_mesh_relay", { enabled });
      return;
    }
    this.wasm.set_mesh_relay(enabled);
  }

  /// Core-side blind rebroadcast (FLAG_RELAYED, seen-cache, no plaintext rewrite).
  /// Returns true when a relay PCM burst was actually transmitted.
  async relayTextOnce(
    text: string,
    opts: { ttlSecs: number; duress: boolean; flash: boolean; alreadyRelayed: boolean }
  ): Promise<boolean> {
    if (isTauri()) {
      const played = await this.tauriInvoke<boolean>("encode_relay_text", {
        text,
        ttlSecs: opts.ttlSecs,
        duress: opts.duress,
        flash: opts.flash,
        alreadyRelayed: opts.alreadyRelayed,
      });
      return played;
    }
    const pcm: Float32Array = this.wasm.encode_relay_text(
      text,
      opts.ttlSecs,
      opts.duress,
      opts.flash,
      opts.alreadyRelayed,
      this.audioCtx!.sampleRate
    );
    if (!pcm || pcm.length === 0) return false;
    this.playWebPcm(pcm);
    return true;
  }

  async generatePsk(): Promise<string> {
    if (isTauri()) return this.tauriInvoke("generate_psk");
    return this.wasm.generate_psk();
  }

  async importPsk(hexKey: string): Promise<string> {
    if (isTauri()) return this.tauriInvoke("import_psk", { hexKey });
    return this.wasm.import_psk(hexKey);
  }

  async initX25519(): Promise<string> {
    if (isTauri()) return this.tauriInvoke("init_x25519");
    return this.wasm.init_x25519();
  }

  async sendX25519Audio(): Promise<void> {
    if (isTauri()) {
      await this.tauriInvoke("send_x25519_audio");
      return;
    }
    const pcm: Float32Array = this.wasm.encode_x25519_audio(this.audioCtx!.sampleRate);
    this.playWebPcm(pcm);
  }

  async completeX25519(peerQr: string): Promise<string> {
    if (isTauri()) return this.tauriInvoke("complete_x25519", { peerQr });
    return this.wasm.complete_x25519(peerQr);
  }

  async setBand(ultrasonic: boolean) {
    if (isTauri()) return this.tauriInvoke<void>("set_band", { ultrasonic });
    this.wasm.set_band(ultrasonic);
  }

  async setProfile(turbo: boolean) {
    if (isTauri()) return this.tauriInvoke<void>("set_profile", { turbo });
    this.wasm.set_profile(turbo);
  }

  async setStealthCloak(enabled: boolean) {
    if (isTauri()) return this.tauriInvoke<void>("set_stealth_cloak", { enabled });
    this.wasm.set_stealth_cloak(enabled);
  }

  async setRatchetEnabled(enabled: boolean) {
    if (isTauri()) return this.tauriInvoke<void>("set_ratchet_enabled", { enabled });
    this.wasm.set_ratchet_enabled(enabled);
  }

  async setConstPadding(enabled: boolean) {
    if (isTauri()) return this.tauriInvoke<void>("set_const_padding", { enabled });
    this.wasm.set_const_padding(enabled);
  }

  async resyncRatchet() {
    if (isTauri()) return this.tauriInvoke<void>("resync_ratchet");
    this.wasm.resync_ratchet();
  }

  async panicZeroize(): Promise<string> {
    await this.stopTx();
    if (isTauri()) return this.tauriInvoke("panic_zeroize");
    return this.wasm.panic_zeroize();
  }

  async setRxMode(mode: "digital" | "analog") {
    this.analogMode = mode === "analog";
    if (isTauri()) return this.tauriInvoke<void>("set_rx_mode", { mode });
    this.wasm.set_analog_mode(this.analogMode);
  }

  async clearRgbCanvas() {
    if (isTauri()) return this.tauriInvoke<void>("clear_rgb_canvas");
    this.wasm.clear_rgb_canvas();
  }

  async setLoopback(enabled: boolean) {
    this.loopback = enabled;
    if (isTauri()) return this.tauriInvoke<void>("set_loopback", { enabled });
    if (enabled) {
      this.wasMuted = false;
      this.cb.onMuteState(false);
    }
  }

  async getSecurityAudit(): Promise<SecurityAudit> {
    if (isTauri()) return this.tauriInvoke("get_security_audit");
    return JSON.parse(this.wasm.get_security_audit()) as SecurityAudit;
  }

  async runSelfDiagnostics(): Promise<SelfTestReport> {
    if (isTauri()) return this.tauriInvoke("run_self_diagnostics");
    return JSON.parse(this.wasm.run_self_diagnostics()) as SelfTestReport;
  }

  async sealMissionLog(logJson: string): Promise<Uint8Array> {
    if (isTauri()) {
      const arr = await this.tauriInvoke<number[]>("seal_mission_log", { logJson });
      return new Uint8Array(arr);
    }
    return this.wasm.seal_mission_log(logJson);
  }

  async openMissionLog(sealed: Uint8Array): Promise<string> {
    if (isTauri()) {
      return this.tauriInvoke("open_mission_log", { sealed: Array.from(sealed) });
    }
    return this.wasm.open_mission_log(sealed);
  }

  async listAudioDevices(): Promise<{ inputs: string[]; outputs: string[] }> {
    if (isTauri()) return this.tauriInvoke("list_audio_devices");
    return { inputs: [], outputs: [] };
  }

  async setAudioDevices(input: string | null, output: string | null): Promise<void> {
    if (isTauri()) await this.tauriInvoke("set_audio_devices", { input, output });
  }

/** Sandbox plumbing: raw WASM engine access for the virtual channel loop. */
  wasmEngine(): any {
    return this.wasm;
  }
  sampleRate(): number {
    return this.audioCtx?.sampleRate ?? 48000;
  }
  auditionPcm(pcm: Float32Array): void {
    this.playWebPcm(pcm);
  }

  async generateCoverWav(preset: string, seconds: number): Promise<Uint8Array> {
    if (isTauri()) { return new Uint8Array(await this.tauriInvoke<number[]>("generate_cover_wav", { preset, seconds })); }
    const sr = this.audioCtx?.sampleRate ?? 48000;
    return new Uint8Array(this.wasm.generate_cover_wav(preset, sr, seconds));
  }

  async runBandSweepProbe(onDone: (pts: SweepPoint[]) => void): Promise<void> {
    if (isTauri()) { await this.tauriInvoke("run_band_sweep_probe"); const prev = this.cb.onSweep; this.cb.onSweep = (pts) => { prev?.(pts); onDone(pts); }; return; }
    const wasListening = Boolean(this.micStream);
    if (!wasListening) await this.toggleMic(true);
    const sr = this.audioCtx!.sampleRate;
    const sweep: Float32Array = this.wasm.generate_band_sweep(sr);
    this.sweepChunks = [];
    this.playWebPcm(sweep);
    await new Promise((r) => setTimeout(r, sweep.length / sr * 1000 + 400));
    const chunks: Float32Array[] = this.sweepChunks ?? [];
    this.sweepChunks = null;
    const total = chunks.reduce((acc: number, c: Float32Array) => acc + c.length, 0);
    const merged = new Float32Array(total); let offset = 0;
    for (const c of chunks) { merged.set(c, offset); offset += c.length; }
    onDone(JSON.parse(this.wasm.analyze_band_sweep(merged, sr)) as SweepPoint[]);
    if (!wasListening) await this.toggleMic(false);
  }

  async runCalibrationProbe(): Promise<void> {
    if (isTauri()) {
      await this.tauriInvoke("run_calibration_probe");
      return;
    }
    const wasListening = Boolean(this.micStream);
    if (!wasListening) {
      await this.toggleMic(true);
    }
    const sr = this.audioCtx!.sampleRate;
    const chirp: Float32Array = this.wasm.generate_calibration_chirp(sr);
    this.probeChunks = [];
    this.playWebPcm(chirp);
    await new Promise((r) => setTimeout(r, 600));
    const chunks = this.probeChunks ?? [];
    this.probeChunks = null;
    const total = chunks.reduce((acc, c) => acc + c.length, 0);
    const merged = new Float32Array(total);
    let offset = 0;
    for (const c of chunks) {
      merged.set(c, offset);
      offset += c.length;
    }
    const report = JSON.parse(
      this.wasm.analyze_calibration_samples(merged, sr)
    ) as CalibrationReport;
    this.cb.onCalibration?.(report);
    if (!wasListening) {
      await this.toggleMic(false);
    }
  }

  private cleanupWebMic() {
    if (this.silentGain) {
      this.silentGain.disconnect();
      this.silentGain = null;
    }
    if (this.workletNode) {
      this.workletNode.port.onmessage = null;
      this.workletNode.disconnect();
      this.workletNode = null;
    }
    if (this.micSource) {
      this.micSource.disconnect();
      this.micSource = null;
    }
    if (this.micStream) {
      this.micStream.getTracks().forEach((t) => t.stop());
      this.micStream = null;
    }
    if (this.rgbTimer !== null) {
      clearInterval(this.rgbTimer);
      this.rgbTimer = null;
    }
  }

  async toggleMic(enable: boolean) {
    if (isTauri()) return this.tauriInvoke<void>("toggle_mic", { enable });

    if (!enable) {
      this.cleanupWebMic();
      this.cb.onMicStatus("Mic Off");
      return;
    }

    this.cleanupWebMic();

    const ctx = this.audioCtx!;
    if (ctx.state === "suspended") await ctx.resume();

    this.micStream = await navigator.mediaDevices.getUserMedia({
      audio: {
        echoCancellation: false,
        noiseSuppression: false,
        autoGainControl: false,
      },
    });

    const workletCode = `
      class MicTap extends AudioWorkletProcessor {
        process(inputs) {
          const ch = inputs[0]?.[0];
          if (ch) this.port.postMessage(new Float32Array(ch));
          return true;
        }
      }
      registerProcessor('mic-tap', MicTap);
    `;
    const url = URL.createObjectURL(
      new Blob([workletCode], { type: "application/javascript" })
    );
    try {
      await ctx.audioWorklet.addModule(url);
    } finally {
      URL.revokeObjectURL(url);
    }

    this.micSource = ctx.createMediaStreamSource(this.micStream);
    this.workletNode = new AudioWorkletNode(ctx, "mic-tap");
    this.workletNode.port.onmessage = (e) => {
      const chunk = e.data as Float32Array;
      if (this.probeChunks) {
        this.sweepChunks?.push(new Float32Array(chunk));
        this.probeChunks.push(new Float32Array(chunk));
        return;
      }
      const muted = !this.loopback && performance.now() < this.muteUntil;
      if (muted !== this.wasMuted) {
        this.wasMuted = muted;
        this.cb.onMuteState(muted);
      }
      if (muted) return;

      const json = this.wasm.push_mic_samples(chunk);
      const events = JSON.parse(json) as SonicEvent[];
      if (events.length > 0) this.dispatchEvents(events);

      const now = performance.now();
      if (now - this.lastTelMs >= 50) {
        this.lastTelMs = now;
        this.cb.onTelemetry(JSON.parse(this.wasm.get_telemetry()) as RxTelemetry);
      }
    };

    this.silentGain = ctx.createGain();
    this.silentGain.gain.value = 0;
    this.micSource.connect(this.workletNode);
    this.workletNode.connect(this.silentGain);
    this.silentGain.connect(ctx.destination);
    this.cb.onMicStatus(`PWA Listening (${ctx.sampleRate} Hz)`);

    this.rgbTimer = window.setInterval(() => {
      if (this.analogMode && this.wasm) {
        this.cb.onRgbFrame(this.wasm.get_rgb_frame(), this.wasm.rgb_row_progress());
      }
    }, 60);
  }

  async sendTextTactical(
    text: string,
    opts: { ttlSecs: number; duress: boolean; flash: boolean; coverText: string }
  ): Promise<number> {
    if (isTauri()) {
      return this.tauriInvoke("send_text_tactical", {
        text,
        ttlSecs: opts.ttlSecs,
        duress: opts.duress,
        flash: opts.flash,
        coverText: opts.coverText,
      });
    }
    const pcm: Float32Array = this.wasm.encode_text_tactical(
      text,
      opts.ttlSecs,
      opts.duress,
      opts.flash,
      opts.coverText,
      this.audioCtx!.sampleRate
    );
    this.playWebPcm(pcm);
    return Math.round((pcm.length / this.audioCtx!.sampleRate) * 10) / 10;
  }

  async sendBeacon(code: string, duress: boolean, ttlSecs: number): Promise<void> {
    if (isTauri()) {
      await this.tauriInvoke("send_beacon", { code, duress, ttlSecs });
      return;
    }
    const pcm: Float32Array = this.wasm.encode_beacon(
      code,
      duress,
      ttlSecs,
      this.audioCtx!.sampleRate
    );
    this.playWebPcm(pcm);
  }

  async sendFileDrop(
    filename: string,
    bytes: Uint8Array,
    ttlSecs: number
  ): Promise<number> {
    if (isTauri()) {
      return this.tauriInvoke("send_file_drop", {
        filename,
        bytes: Array.from(bytes),
        ttlSecs,
      });
    }
    const pcm: Float32Array = this.wasm.encode_file_drop(
      filename,
      bytes,
      ttlSecs,
      this.audioCtx!.sampleRate
    );
    this.playWebPcm(pcm);
    return Math.round((pcm.length / this.audioCtx!.sampleRate) * 10) / 10;
  }

  async sendGridPin(
    lat: number,
    lon: number,
    altM: number,
    label: string,
    ttlSecs: number,
    duress: boolean
  ): Promise<number> {
    if (isTauri()) {
      return this.tauriInvoke("send_grid_pin", {
        lat,
        lon,
        altM,
        label,
        ttlSecs,
        duress,
      });
    }
    const pcm: Float32Array = this.wasm.encode_grid_pin(
      lat,
      lon,
      altM,
      label,
      ttlSecs,
      duress,
      this.audioCtx!.sampleRate
    );
    this.playWebPcm(pcm);
    return Math.round((pcm.length / this.audioCtx!.sampleRate) * 10) / 10;
  }

  async sendAck(ackedSeq: number): Promise<void> {
    if (isTauri()) {
      await this.tauriInvoke("send_ack", { ackedSeq });
      return;
    }
    const pcm: Float32Array = this.wasm.encode_ack(
      ackedSeq,
      this.audioCtx!.sampleRate
    );
    this.playWebPcm(pcm);
  }

  async sendStrokes(strokes: StrokePoint[]): Promise<void> {
    if (isTauri()) {
      await this.tauriInvoke("send_drawing_strokes", { strokes });
      return;
    }
    const pcm: Float32Array = this.wasm.encode_strokes(
      JSON.stringify(strokes),
      this.audioCtx!.sampleRate
    );
    this.playWebPcm(pcm);
  }

  async sendRgbImage(rgbBytes: number[]): Promise<void> {
    if (isTauri()) {
      await this.tauriInvoke("send_encrypted_rgb_image", { rgbBytes });
      return;
    }
    await this.stopTx();
    const pcm: Float32Array = this.wasm.encode_rgb_image(
      new Uint8Array(rgbBytes),
      this.audioCtx!.sampleRate
    );
    this.playWebPcm(pcm);
  }

  async exportTextWav(
    text: string,
    opts: { ttlSecs: number; duress: boolean; flash: boolean; coverText: string }
  ): Promise<Uint8Array> {
    if (isTauri()) {
      const arr = await this.tauriInvoke<number[]>("export_text_wav", {
        text,
        ttlSecs: opts.ttlSecs,
        duress: opts.duress,
        flash: opts.flash,
        coverText: opts.coverText,
      });
      return new Uint8Array(arr);
    }
    return this.wasm.export_text_wav(
      text,
      opts.ttlSecs,
      opts.duress,
      opts.flash,
      opts.coverText
    );
  }

  async embedTextInWavCarrier(
    carrierWav: Uint8Array,
    text: string,
    opts: { ttlSecs: number; duress: boolean; flash: boolean; coverText: string }
  ): Promise<Uint8Array> {
    if (isTauri()) {
      const arr = await this.tauriInvoke<number[]>("embed_text_in_wav_carrier", {
        carrierWav: Array.from(carrierWav),
        text,
        ttlSecs: opts.ttlSecs,
        duress: opts.duress,
        flash: opts.flash,
        coverText: opts.coverText,
      });
      return new Uint8Array(arr);
    }
    return this.wasm.embed_text_in_wav_carrier(
      carrierWav,
      text,
      opts.ttlSecs,
      opts.duress,
      opts.flash,
      opts.coverText
    );
  }

  async decodeWavBytesCapture(bytes: Uint8Array): Promise<SonicEvent[]> {
    // Force a fresh capture decode: clear the mesh content-dedup cache so
    // repeated sandbox/verification decodes of the same text don't collide
    // with the live mesh cache, keeping Node B honest on repeat runs.
    await this.resetDedupCache();
    if (isTauri()) {
      return this.tauriInvoke<SonicEvent[]>("decode_wav_bytes", { wavBytes: Array.from(bytes) });
    }
    return JSON.parse(this.wasm.decode_wav_bytes(bytes)) as SonicEvent[];
  }

  async resetDedupCache(): Promise<void> {
    try {
      if (isTauri()) { await this.tauriInvoke("reset_dedup_cache"); return; }
      this.wasm?.reset_dedup_cache?.();
    } catch { /* older runtime without dedup reset */ }
  }

  async decodeWavBytes(bytes: Uint8Array): Promise<void> {
    let events: SonicEvent[];
    if (isTauri()) {
      events = await this.tauriInvoke<SonicEvent[]>("decode_wav_bytes", {
        wavBytes: Array.from(bytes),
      });
    } else {
      events = JSON.parse(this.wasm.decode_wav_bytes(bytes)) as SonicEvent[];
    }
    if (events.length === 0) {
      this.cb.onError("WAV contained no matching keyed preamble/packet for active key.");
    } else {
      this.dispatchEvents(events);
    }
  }
}
