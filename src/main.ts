import QRCode from "qrcode";

import jsQR from "jsqr";

import {

  CalibrationReport,

  FLAG_DURESS,

  FLAG_FLASH,

  FLAG_RELAYED,

  isTauri,

  RxTelemetry,

  SonicAckEvent,

  SonicBackend,

  SonicBeaconEvent,

  SonicFileEvent,

  SonicGridEvent,

  SonicPeerPubKeyEvent,

  SonicTextEvent,

  StrokePoint,

} from "./backend";



const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;



function toast(msg: string, kind: "ok" | "err" | "" = ""): void {

  const box = document.getElementById("toasts");

  if (!box) return;

  const el = document.createElement("div");

  el.className = `toast ${kind}`;

  el.textContent = msg;

  box.appendChild(el);

  setTimeout(() => el.remove(), 4200);

}



/* ---------------- HiDPI canvas helpers + theme-aware palette ---------------- */

type CanvasTheme = { grid: string; text: string; cyan: string; violet: string; amber: string; ok: string; bg: string; active: string };

function isDaylight(): boolean { return document.body?.dataset.theme === "daylight"; }

function canvasTheme(): CanvasTheme {

  return isDaylight()

    ? { grid: "rgba(51,71,94,.35)", text: "#33475e", cyan: "#0891b2", violet: "#7c3aed", amber: "#b45309", ok: "#047857", bg: "#ffffff", active: "#0e7490" }

    : { grid: "rgba(120,140,160,.5)", text: "rgba(180,200,220,.95)", cyan: "#22d3ee", violet: "#a78bfa", amber: "#f59e0b", ok: "#34d399", bg: "#05070a", active: "#eceff4" };

}

function dprScale(): number { return Math.min(2, window.devicePixelRatio || 1); }

/** Fit backing store to CSS size x DPR; drawing coords stay in CSS pixels via setTransform. */

function fitCanvas(c: HTMLCanvasElement, fw: number, fh: number): { ctx: CanvasRenderingContext2D; w: number; h: number; dpr: number } {

  const dpr = dprScale();

  const w = Math.round(c.clientWidth) || fw;

  const h = Math.round(c.clientHeight) || fh;

  const bw = Math.max(1, Math.round(w * dpr)), bh = Math.max(1, Math.round(h * dpr));

  if (c.width !== bw || c.height !== bh) { c.width = bw; c.height = bh; }

  const ctx = c.getContext("2d")!;

  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

  return { ctx, w, h, dpr };

}

/** Fixed-logical-size canvases (SSTV 48, sketch 256): scale backing, keep logical coords. */

function fitFixedCanvas(c: HTMLCanvasElement, logicalW: number, logicalH: number): void {

  const dpr = dprScale();

  c.width = Math.round(logicalW * dpr); c.height = Math.round(logicalH * dpr);

  const ctx = c.getContext("2d")!;

  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

}

let lastTelemetry: RxTelemetry | null = null;

let lastSweepPts: { hz: number; db: number }[] = [];

let lastStegoWav: Uint8Array | null = null;

let pairedEcdh = false;

let userSetKey = false; // true only after explicit PSK/passphrase import in this session



const txRgbCanvas = $<HTMLCanvasElement>("txRgbCanvas");

const rxRgbCanvas = $<HTMLCanvasElement>("rxRgbCanvas");

const txRgbCtx = $<HTMLCanvasElement>("txRgbCanvas").getContext("2d")!;

const rxRgbCtx = $<HTMLCanvasElement>("rxRgbCanvas").getContext("2d")!;

const txDrawCanvas = $<HTMLCanvasElement>("txDrawCanvas");

const txDrawCtx = txDrawCanvas.getContext("2d")!;

const rxDrawCanvas = $<HTMLCanvasElement>("rxDrawCanvas");

const rxDrawCtx = rxDrawCanvas.getContext("2d")!;

const wfCanvas = $<HTMLCanvasElement>("waterfallCanvas");

const wfCtx = wfCanvas.getContext("2d")!;

fitFixedCanvas(txRgbCanvas, 48, 48);

fitFixedCanvas(rxRgbCanvas, 48, 48);

fitFixedCanvas(txDrawCanvas, 256, 256);

fitFixedCanvas(rxDrawCanvas, 256, 256);



const PALETTE = [

  "#eceff4",

  "#3b82f6",

  "#22c55e",

  "#eab308",

  "#ef4444",

  "#a855f7",

  "#f97316",

  "#090a0d",

];



let micOn = false;

let lastRxPt: { x: number; y: number } | null = null;

let pendingAcousticPeerQr = "";

let deadManSecs = 0;

let deadManRemaining = 0;

const missionLogEntries: { ts: string; kind: string; meta: string; body: string }[] = [];



function resetDeadMan() {

  if (deadManSecs > 0) deadManRemaining = deadManSecs;

}

["pointerdown", "keydown", "touchstart"].forEach((evt) =>

  window.addEventListener(evt, resetDeadMan, { passive: true })

);

const burnTimers: {

  card: HTMLElement;

  label: HTMLElement;

  bar: HTMLElement;

  expiresAt: number;

  totalMs: number;

}[] = [];



function clearRxRgbCanvas() {

  rxRgbCtx.fillStyle = "#000";

  rxRgbCtx.fillRect(0, 0, 48, 48);

  $("rgbProgressBar").style.width = "0%";

  $("rgbRowLabel").textContent = "Scanline Row: 0 / 48";

}

clearRxRgbCanvas();



/* ---------------- LIVE SIGINT WATERFALL + TELEMETRY ---------------- */

const wfOff = document.createElement("canvas");

wfOff.width = wfCanvas.width;

wfOff.height = wfCanvas.height - 18;

const wfOffCtx = wfOff.getContext("2d")!;

wfOffCtx.fillStyle = "#090a0d";

wfOffCtx.fillRect(0, 0, wfOff.width, wfOff.height);



function heatColor(v: number): string {

  const c = Math.max(0, Math.min(1, v));

  if (c < 0.25) return `rgb(12, 16, ${Math.round(24 + c * 180)})`;

  if (c < 0.65) {

    const t = (c - 0.25) / 0.4;

    return `rgb(${Math.round(18 + t * 40)}, ${Math.round(55 + t * 85)}, ${Math.round(120 + t * 120)})`;

  }

  const t = (c - 0.65) / 0.35;

  return `rgb(${Math.round(90 + t * 150)}, ${Math.round(150 + t * 90)}, ${Math.round(240 + t * 15)})`;

}



function drawTelemetry(t: RxTelemetry) {

  lastTelemetry = t;

  $("telState").textContent = t.state;

  $("telSnr").textContent = t.snr_db > 0 ? `SNR +${t.snr_db.toFixed(1)} dB` : "SNR -- dB";

  const snrTxt = t.snr_db > 0 ? `SNR +${t.snr_db.toFixed(1)} dB` : "SNR -- dB";

  const pill = $("snrPill"); if (pill) pill.textContent = snrTxt;

  const ls = $("liveState"); if (ls) ls.textContent = `${t.state} · ${snrTxt}`;

  const ld = $("liveDot"); if (ld) ld.className = "live-dot" + (/TX/.test(t.state) ? " tx" : /RX|LOCK|SYNC|CARRIER/.test(t.state) ? " rx" : "");

  const mini = $("liveMiniCanvas") as HTMLCanvasElement | null;

  if (mini) {

    const thm = canvasTheme();

    const fit = fitCanvas(mini, 300, 22);

    const mctx = fit.ctx;

    mctx.fillStyle = thm.bg; mctx.fillRect(0, 0, fit.w, fit.h);

    const bw = fit.w / Math.max(1, t.bins.length);

    for (let i = 0; i < t.bins.length; i++) {

      const v = t.bins[i] ?? 0;

      mctx.fillStyle = t.active_slots.includes(i) ? thm.active : thm.cyan;

      const h = Math.max(1, v * (fit.h - 2));

      mctx.fillRect(i * bw, fit.h - h, Math.max(1, bw - 1), h);

    }

    mctx.fillStyle = thm.grid; mctx.fillRect(0, fit.h - 1, fit.w, 1);

  }

  const endHz = t.band_start_hz + (t.bins.length - 1) * t.band_step_hz;

  $("telBand").textContent = `${Math.round(t.band_start_hz)}–${Math.round(endHz)} Hz`;



  $("rxLed").classList.toggle("locked", t.state !== "IDLE");



  const thm = canvasTheme();

  const fit = fitCanvas(wfCanvas, 840, 60);

  const w = fit.w;

  const specH = 18;

  const histH = Math.max(1, fit.h - specH);

  const n = Math.max(1, t.bins.length);

  const barW = w / n;

  const bw2 = Math.round(w * fit.dpr), bh2 = Math.round(histH * fit.dpr);

  if (wfOff.width !== bw2 || wfOff.height !== bh2) {

    wfOff.width = bw2; wfOff.height = bh2;

    wfOffCtx.setTransform(fit.dpr, 0, 0, fit.dpr, 0, 0);

    wfOffCtx.fillStyle = thm.bg; wfOffCtx.fillRect(0, 0, w, histH);

  }

  wfOffCtx.drawImage(wfOff, 0, 2, w, histH);

  for (let i = 0; i < n; i++) {

    const val = t.bins[i] ?? 0;

    const active = t.active_slots.includes(i);

    wfOffCtx.fillStyle = active ? thm.active : heatColor(val);

    wfOffCtx.fillRect(i * barW, 0, Math.ceil(barW), 2);

  }

  wfCtx.fillStyle = thm.bg;

  wfCtx.fillRect(0, 0, w, specH);

  for (let i = 0; i < n; i++) {

    const val = t.bins[i] ?? 0;

    const active = t.active_slots.includes(i);

    const bh = Math.max(1, val * (specH - 3));

    wfCtx.fillStyle = active ? thm.active : thm.cyan;

    wfCtx.fillRect(i * barW + 1, specH - bh, Math.max(2, barW - 2), bh);

  }

  wfCtx.fillStyle = thm.grid; wfCtx.fillRect(0, specH, w, 1);

  wfCtx.drawImage(wfOff, 0, specH, w, histH);

}





/* ---------------- VERIFIED RX FEED + BURN-AFTER-READ ---------------- */

function removeEmptyFeedPlaceholder() {

  const feed = $("rxFeed");

  const ph = feed.querySelector(".empty-feed");

  if (ph) ph.remove();

}



function appendRxCard(

  metaLeft: string,

  badges: { text: string; cls?: string }[],

  bodyText: string,

  cardCls: string,

  ttlSecs = 0,

  ackSeq?: number,

  extraBtn?: { label: string; onClick: () => void }

) {

  removeEmptyFeedPlaceholder();

  const feed = $("rxFeed");

  const card = document.createElement("div");

  card.className = `msg-card ${cardCls}`;



  const head = document.createElement("div");

  head.className = "msg-head";

  const left = document.createElement("span");

  left.textContent = metaLeft;

  const right = document.createElement("div");

  right.className = "row";



  for (const b of badges) {

    const sp = document.createElement("span");

    sp.className = `tag ${b.cls ?? ""}`;

    sp.textContent = b.text;

    right.appendChild(sp);

  }



  if (ackSeq && ackSeq > 0) {

    const ackBtn = document.createElement("button");

    ackBtn.className = "btn-sm";

    ackBtn.textContent = "ACK";

    ackBtn.onclick = async () => {

      ackBtn.disabled = true;

      ackBtn.textContent = "ACKed";

      await backend.sendAck(ackSeq);

    };

    right.appendChild(ackBtn);

  }



  if (extraBtn) {

    const eb = document.createElement("button");

    eb.className = "btn-sm btn-primary";

    eb.textContent = extraBtn.label;

    eb.onclick = extraBtn.onClick;

    right.appendChild(eb);

  }



  let ttlLabel: HTMLElement | null = null;

  let ttlBar: HTMLElement | null = null;

  if (ttlSecs > 0) {

    ttlLabel = document.createElement("span");

    ttlLabel.className = "tag tag-warn mono";

    ttlLabel.textContent = `${ttlSecs}s`;

    right.appendChild(ttlLabel);

  }



  head.appendChild(left);

  head.appendChild(right);

  card.appendChild(head);



  const pre = document.createElement("pre");

  pre.className = "msg-body";

  pre.textContent = bodyText;

  card.appendChild(pre);



  if (ttlSecs > 0 && ttlLabel) {

    ttlBar = document.createElement("div");

    ttlBar.className = "ttl-bar";

    ttlBar.style.width = "100%";

    card.appendChild(ttlBar);

    burnTimers.push({

      card,

      label: ttlLabel,

      bar: ttlBar,

      expiresAt: Date.now() + ttlSecs * 1000,

      totalMs: ttlSecs * 1000,

    });

  }



  feed.prepend(card);

}



setInterval(() => {

  const now = Date.now();

  for (let i = burnTimers.length - 1; i >= 0; i--) {

    const item = burnTimers[i];

    const rem = item.expiresAt - now;

    if (rem <= 0) {

      const pre = item.card.querySelector(".msg-body");

      if (pre) pre.textContent = "[SCRUBBED]";

      item.card.remove();

      burnTimers.splice(i, 1);

    } else {

      item.label.textContent = `${Math.ceil(rem / 1000)}s`;

      item.bar.style.width = `${Math.max(0, (rem / item.totalMs) * 100)}%`;

    }

  }

}, 250);



async function maybeAutoAck(seq: number) {

  if ($<HTMLInputElement>("chkAutoAck").checked && seq > 0) {

    setTimeout(() => {

      backend.sendAck(seq).catch(() => {});

    }, 350);

  }

}



function handleDecodedText(ev: SonicTextEvent) {

  const ts = new Date().toLocaleTimeString();

  const isDuress = (ev.flags & FLAG_DURESS) !== 0;

  const isFlash = (ev.flags & FLAG_FLASH) !== 0;



  const badges: { text: string; cls?: string }[] = [];

  if (isDuress) badges.push({ text: "Duress", cls: "tag-danger" });

  if (isFlash) badges.push({ text: "Priority", cls: "tag-warn" });

  if (ev.is_cover_layer) badges.push({ text: "Cover", cls: "tag-info" });

  if (ev.forward_secret) badges.push({ text: `#${ev.seq}`, cls: "tag-ok mono" });

  if (ev.fec_repaired > 0) badges.push({ text: `RS-FEC repaired ${ev.fec_repaired}B`, cls: "tag-warn" });

  if (ev.snr_db > 0) badges.push({ text: `+${ev.snr_db.toFixed(1)} dB`, cls: "mono" });



  const cls = isDuress ? "duress" : ev.is_cover_layer ? "cover" : isFlash ? "flash" : "";

  appendRxCard(`${ev.callsign || "Unit"} · ${ts}`, badges, ev.text, cls, ev.ttl_secs, ev.seq);

  missionLogEntries.push({ ts, kind: "TEXT", meta: ev.callsign, body: ev.text });

  resetDeadMan();

  maybeAutoAck(ev.seq);



  const isRelayed = (ev.flags & FLAG_RELAYED) !== 0;

  if (isRelayed) badges.push({ text: "Relayed", cls: "tag-info" });

  // Blind single-hop rebroadcast via core (FLAG_RELAYED + seen-cache + jitter).

  if (

    $<HTMLInputElement>("chkRelay").checked &&

    !ev.is_cover_layer &&

    !isRelayed

  ) {

    const delay = 550 + Math.random() * 350;

    setTimeout(() => {

      backend

        .relayTextOnce(ev.text, {

          ttlSecs: ev.ttl_secs,

          duress: isDuress,

          flash: isFlash,

          alreadyRelayed: false,

        })

        .catch(() => {});

    }, delay);

  }

  refreshAudit();

}



function handleDecodedBeacon(ev: SonicBeaconEvent) {

  const ts = new Date().toLocaleTimeString();

  const isDuress = (ev.flags & FLAG_DURESS) !== 0;

  const badges: { text: string; cls?: string }[] = [

    { text: "Preset", cls: "tag-warn" },

    { text: `#${ev.seq}`, cls: "tag-ok mono" },

  ];

  if (isDuress) badges.push({ text: "Duress", cls: "tag-danger" });

  appendRxCard(

    `${ev.callsign || "Unit"} · ${ts}`,

    badges,

    ev.code,

    isDuress ? "duress" : "flash",

    ev.ttl_secs,

    ev.seq

  );

  maybeAutoAck(ev.seq);

  refreshAudit();

}



function handleDecodedFile(ev: SonicFileEvent) {

  const ts = new Date().toLocaleTimeString();

  const badges: { text: string; cls?: string }[] = [

    { text: "File", cls: "tag-info" },

    { text: `${ev.bytes.length} B`, cls: "mono" },

    { text: ev.sha256_short, cls: "tag-ok mono" },

  ];

  if (ev.fec_repaired > 0) badges.push({ text: `RS-FEC repaired ${ev.fec_repaired}B`, cls: "tag-warn" });



  appendRxCard(

    `${ev.callsign || "Unit"} · ${ts}`,

    badges,

    `${ev.filename} (${ev.bytes.length} bytes)`,

    "cover",

    ev.ttl_secs,

    ev.seq,

    {

      label: "Download",

      onClick: () => {

        const blob = new Blob([new Uint8Array(ev.bytes)], { type: "application/octet-stream" });

        const url = URL.createObjectURL(blob);

        const a = document.createElement("a");

        a.href = url;

        a.download = ev.filename || "soniclink-drop.bin";

        a.click();

        URL.revokeObjectURL(url);

      },

    }

  );

  maybeAutoAck(ev.seq);

  refreshAudit();

}



function handleDecodedGrid(ev: SonicGridEvent) {

  const ts = new Date().toLocaleTimeString();

  const isDuress = (ev.flags & FLAG_DURESS) !== 0;

  const coords = `${ev.lat.toFixed(6)}, ${ev.lon.toFixed(6)}`;

  const badges: { text: string; cls?: string }[] = [

    { text: "Location", cls: "tag-warn" },

    { text: `#${ev.seq}`, cls: "tag-ok mono" },

  ];

  if (isDuress) badges.push({ text: "Duress", cls: "tag-danger" });



  appendRxCard(

    `${ev.callsign || "Unit"} · ${ts}`,

    badges,

    `${ev.label || "Waypoint"}: ${coords}${gridBearingInfo(ev.lat, ev.lon)}`,

    isDuress ? "duress" : "flash",

    ev.ttl_secs,

    ev.seq,

    {

      label: "Copy",

      onClick: () => navigator.clipboard.writeText(coords),

    }

  );

  addRadarPin(ev.lat, ev.lon, ev.label || "Waypoint", ev.callsign);

  maybeAutoAck(ev.seq);

  refreshAudit();

}



function handleDeliveryAck(ev: SonicAckEvent) {

  const ts = new Date().toLocaleTimeString();

  appendRxCard(

    `${ev.from_callsign} · ${ts}`,

    [{ text: `Confirmed #${ev.acked_seq}`, cls: "tag-ok" }],

    `Delivery confirmed for packet #${ev.acked_seq}.`,

    "",

    0

  );

}



function handlePeerPubKey(ev: SonicPeerPubKeyEvent) {

  pendingAcousticPeerQr = ev.qr_payload;

  $("qrDrawer").classList.remove("hidden");

  $("acousticPeerBanner").classList.remove("hidden");

  $("acousticPeerText").textContent = `Heard ${ev.callsign} X25519 PubKey!`;

  $("qrStatus").textContent = `Acoustic PubKey received from ${ev.callsign}. Click 'Accept Acoustic Pair'!`;

}



const backend = new SonicBackend({

  onMicStatus: (s) => {

    $("micBadge").textContent = s;

    $("rxLed").classList.toggle("active", s !== "Mic Off" && !s.includes("Error") && !s.includes("failed"));

  },

  onMuteState: (muted) => $("muteBadge").classList.toggle("hidden", !muted),

  onStatus: (s) => ($("rxRgbStatus").textContent = s),

  onError: (e) => {

    removeEmptyFeedPlaceholder();

    const div = document.createElement("div");

    div.className = "msg-card err";

    div.textContent = `[${new Date().toLocaleTimeString()} SHIELD] ${e}`;

    $("rxFeed").prepend(div);

  },

  onText: handleDecodedText,

  onBeacon: handleDecodedBeacon,

  onFileDrop: handleDecodedFile,

  onGridPin: handleDecodedGrid,

  onDeliveryAck: handleDeliveryAck,

  onPeerPubKey: handlePeerPubKey,

  onDrawing: (pts) => {

    for (const pt of pts) {

      if (pt.pen_down && lastRxPt) {

        rxDrawCtx.strokeStyle = PALETTE[pt.color_idx] ?? "#00f0a0";

        rxDrawCtx.lineWidth = 3;

        rxDrawCtx.lineCap = "round";

        rxDrawCtx.beginPath();

        rxDrawCtx.moveTo(lastRxPt.x, lastRxPt.y);

        rxDrawCtx.lineTo(pt.x, pt.y);

        rxDrawCtx.stroke();

      }

      lastRxPt = pt.pen_down ? { x: pt.x, y: pt.y } : null;

    }

  },

  onRgbFrame: (rgb, row) => {

    if (!micOn) return;

    const step = Math.max(1, Math.round(rxRgbCanvas.width / 48));

    const imgData = rxRgbCtx.createImageData(rxRgbCanvas.width, rxRgbCanvas.height);

    for (let p = 0; p * 3 < rgb.length; p++) {

      const px = p % 48, py = Math.floor(p / 48);

      for (let dy = 0; dy < step; dy++) for (let dx = 0; dx < step; dx++) {

        const j = (((py * step + dy) * rxRgbCanvas.width) + (px * step + dx)) * 4;

        imgData.data[j] = rgb[p * 3]; imgData.data[j + 1] = rgb[p * 3 + 1]; imgData.data[j + 2] = rgb[p * 3 + 2]; imgData.data[j + 3] = 255;

      }

    }

    rxRgbCtx.putImageData(imgData, 0, 0);

    if (typeof row === "number") {

      const pct = Math.min(100, Math.round(((row + 1) / 48) * 100));

      $("rgbProgressBar").style.width = `${pct}%`;

      $("rgbRowLabel").textContent = `Scanline Row: ${row + 1} / 48`;

    }

  },

  onTelemetry: drawTelemetry,

  onCalibration: (cal: CalibrationReport) => {

    const aud = `${cal.audible_snr_db >= 0 ? "+" : ""}${cal.audible_snr_db.toFixed(1)}dB`;

    const ult = `${cal.ultrasonic_snr_db >= 0 ? "+" : ""}${cal.ultrasonic_snr_db.toFixed(1)}dB`;

    $("telSyncHz").textContent = `HW PROBE: AUD ${aud} | ULT ${ult} -> ${cal.recommended_band}`;

    $("btnProbeHw").textContent = cal.ultrasonic_supported ? "Probe: ULT OK" : "Probe: AUD Only";

  },

});



async function refreshAudit() {

  try {

    const audit = await backend.getSecurityAudit();

    $("telRatchet").textContent = `Ratchet ${audit.ratchet_enabled ? "On" : "Off"} · TX #${audit.tx_seq}`;

    $("telSyncHz").textContent = `Sync ${audit.keyed_sync_hz.map((f) => `${Math.round(f)}Hz`).join(" / ")}`;

    $("auditDump").textContent = JSON.stringify(audit, null, 2);

    syncSessionStrip(audit.callsign, audit.fingerprint);

  } catch {

    // ignore before init

  }

}



backend.init().then(() => {

  $("runtimeSub").textContent =

    (isTauri() ? "Native Audio · " : "WebAssembly · ") +

    "XChaCha20-Poly1305 · Dynamic FHSS";

  refreshAudit();

});



async function refreshAudioDevices() {

  if (!isTauri()) return;

  try {

    const devs = await backend.listAudioDevices();

    const fill = (id: string, label: string, names: string[]) => {

      const sel = document.getElementById(id) as HTMLSelectElement | null;

      if (!sel) return;

      const cur = sel.value;

      sel.innerHTML = `<option value="">${label}</option>` + names.map((n) => `<option value="${n.replace(/"/g, "&quot;")}">${n}</option>`).join("");

      if (names.includes(cur)) sel.value = cur;

    };

    fill("selMicDevice", "Default microphone", devs.inputs);

    fill("selOutDevice", "Default speaker", devs.outputs);

  } catch { /* device enum unavailable */ }

}

async function applyAudioDevices() {

  if (!isTauri()) return;

  const mic = (document.getElementById("selMicDevice") as HTMLSelectElement | null)?.value || null;

  const out = (document.getElementById("selOutDevice") as HTMLSelectElement | null)?.value || null;

  try { await backend.setAudioDevices(mic, out); } catch { /* hot-switch failed; keep current stream */ }

}

document.getElementById("selMicDevice")?.addEventListener("change", () => void applyAudioDevices());

document.getElementById("selOutDevice")?.addEventListener("change", () => void applyAudioDevices());

void refreshAudioDevices();



$("btnToggleChannel").onclick = () => {

  $("channelDrawer").classList.toggle("hidden");

};



/* ---------------- TABS, MIC, STOP, PANIC ZEROIZE ---------------- */

document.querySelectorAll<HTMLButtonElement>(".tab").forEach((btn) => {

  btn.onclick = async () => {

    const tab = btn.dataset.tab!;

    document.querySelectorAll(".tab").forEach((b) => b.classList.remove("active"));

    btn.classList.add("active");

    ["digital", "sandbox", "cham", "rgb", "draw", "stego", "keys", "audit"].forEach((t) => {

      const el = document.getElementById(`panel-${t}`);

      if (el) el.classList.toggle("hidden", t !== tab);

    });

    await backend.setRxMode(tab === "rgb" ? "analog" : "digital");

    if (tab === "audit") refreshAudit();

  };

});



$("btnMic").onclick = async () => {

  const nextState = !micOn;

  try {

    micOn = nextState;

    await backend.toggleMic(nextState);

    $("btnMic").textContent = micOn ? "Stop Receiver" : "Start Receiver";

    $("btnMic").className = micOn ? "btn-danger" : "btn-primary";

  } catch (err) {

    micOn = false;

    $("btnMic").textContent = "Start Receiver";

    $("btnMic").className = "btn-primary";

    $("micBadge").textContent = "Mic Error";

    toast(`Mic error: ${err}`, "err");

  }

};



$("btnStopAll").onclick = async () => {

  pendingStrokes = [];

  drawing = false;

  lastTxPt = null;

  await backend.stopTx();

  if (micOn) {

    micOn = false;

    await backend.toggleMic(false);

    $("btnMic").textContent = "Start Receiver";

    $("btnMic").className = "btn-primary";

  }

  $("txTextStatus").textContent = "Stopped";

  $("txRgbStatus").textContent = "Stopped";

  $("txDrawStatus").textContent = "Stopped";

};



async function executePanicZeroize() {

  pendingStrokes = [];

  drawing = false;

  lastTxPt = null;

  pendingAcousticPeerQr = "";

  userSetKey = false; pairedEcdh = false; const fp = await backend.panicZeroize();

  $<HTMLInputElement>("inpPass").value = "";

  $<HTMLInputElement>("inpCoverPass").value = "";

  $<HTMLTextAreaElement>("txText").value = "";

  $<HTMLInputElement>("txCoverText").value = "";

  $("pskDisplay").classList.add("hidden");

  $("pskDisplay").textContent = "";

  $("coverBadge").textContent = "OFF";

  $("coverBadge").className = "tag mono";

  $("coverInputWrap").classList.add("hidden");

  $("acousticPeerBanner").classList.add("hidden");

  $("keyFp").textContent = `WIPED ${fp}`;

  $("keyFp").className = "tag tag-danger mono";

  $("rxFeed").innerHTML = `<div class="empty-feed">Session wiped from memory.</div>`;

  burnTimers.length = 0;

  missionLogEntries.length = 0;

  clearRxRgbCanvas();

  txDrawCtx.clearRect(0, 0, 256, 256);

  rxDrawCtx.clearRect(0, 0, 256, 256);

  refreshAudit();

}



$("btnPanic").onclick = executePanicZeroize;

window.addEventListener("keydown", (e) => {

  if (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === "x") {

    e.preventDefault();

    executePanicZeroize();

  }

});



$("chkUltrasonic").onchange = async (e) => {

  await backend.setBand((e.target as HTMLInputElement).checked);

  refreshAudit();

};

$("chkTurbo").onchange = async (e) => {

  await backend.setProfile((e.target as HTMLInputElement).checked);

  refreshAudit();

};

$("chkCloak").onchange = async (e) => {

  await backend.setStealthCloak((e.target as HTMLInputElement).checked);

  refreshAudit();

};

$("chkLoopback").onchange = (e) =>

  backend.setLoopback((e.target as HTMLInputElement).checked);



/* ---------------- SESSION STRIP ---------------- */

function syncSessionStrip(callsignArg?: string, fingerprintArg?: string): void {

  const cs = (callsignArg || $<HTMLInputElement>("inpCallsign")?.value || "VIPER-01").toUpperCase();

  const sc = $("sessionCallsign"); if (sc) sc.textContent = cs;

  const kc = $("keysCallsign"); if (kc) kc.textContent = cs;

  const fpText = fingerprintArg || $("keyFp")?.textContent || "DEFAULT";

  const badge = $("sessionKeyBadge");

  const kf = $("keysFingerprint");

  let label = "DEFAULT", cls = "tag tag-info mono";

  if (/^WIPED/.test(fpText)) { label = "WIPED"; cls = "tag tag-danger mono"; }

  else if (pairedEcdh) { label = "ECDH VERIFIED \u2713"; cls = "tag tag-ok mono"; }

  else if (userSetKey) { label = "PSK ACTIVE"; cls = "tag tag-ok mono"; }

  if (badge) { badge.textContent = label; badge.className = cls; }

  const kb = $("keysSessionBadge"); if (kb) kb.textContent = label;

  if (kf) kf.textContent = fpText;

  const cov = $("keysCoverStatus"); const cb = $("coverBadge");

  if (cov && cb) cov.textContent = cb.textContent || "OFF";

}

function openKeyDrawer(openQr: boolean): void {

  const d = $("keyDrawer");

  const willOpen = d.classList.contains("hidden");

  if (willOpen) {

    d.classList.remove("hidden");

    $("btnManageKeys")?.setAttribute("aria-expanded", "true");

    if (openQr) $("qrDrawer")?.classList.remove("hidden");

    document.querySelector(".session-strip")?.scrollIntoView({ behavior: "smooth", block: "start" });

  }

  if (!willOpen && openQr) $("qrDrawer")?.classList.remove("hidden");

}

$("btnManageKeys").onclick = () => {

  const d = $("keyDrawer");

  const opening = d.classList.contains("hidden");

  d.classList.toggle("hidden", !opening);

  $("btnManageKeys").setAttribute("aria-expanded", String(opening));

};

$("btnOpenKeyDrawerFromKeys").onclick = () => openKeyDrawer(false);

$("btnKeysPairTab").onclick = () => openKeyDrawer(true);

syncSessionStrip();



/* ---------------- KEY VAULT, CHAMELEON, X25519 QR & AUDIO PAIRING ---------------- */

$("inpCallsign").addEventListener("input", () => syncSessionStrip());

$("inpCallsign").onchange = async (e) => {

  await backend.setCallsign((e.target as HTMLInputElement).value);

  refreshAudit();

};



$("chkRatchet").onchange = async (e) => {

  await backend.setRatchetEnabled((e.target as HTMLInputElement).checked);

  refreshAudit();

};



$("chkPadding").onchange = async (e) => {

  await backend.setConstPadding((e.target as HTMLInputElement).checked);

  refreshAudit();

};



$("btnResync").onclick = async () => {

  await backend.resyncRatchet();

  refreshAudit();

};



$("btnDerive").onclick = async () => {

  const passphrase = $<HTMLInputElement>("inpPass").value;

  if (!passphrase) return;

  pairedEcdh = false; userSetKey = true; const fp = await backend.setPassphrase(passphrase, "SONICLINK-VAULT-V2");

  $("keyFp").textContent = fp;

  $("keyFp").className = "tag tag-ok mono";

  $("pskDisplay").classList.add("hidden");

  refreshAudit();

};



$("btnGenPsk").onclick = async () => {

  userSetKey = true; const hexKey = await backend.generatePsk();

  $("keyFp").textContent = "PSK-256";

  $("keyFp").className = "tag tag-ok mono";

  $("pskDisplay").textContent = `256-bit PSK: ${hexKey}`;

  $("pskDisplay").classList.remove("hidden");

  refreshAudit();

};



$("btnImportPsk").onclick = async () => {

  try {

    const fp = await backend.importPsk($<HTMLInputElement>("inpPass").value); userSetKey = true;

    $("keyFp").textContent = fp;

    $("keyFp").className = "tag tag-ok mono";

    refreshAudit();

  } catch (err) {

    toast(String(err), "err");

  }

};



$("btnToggleCover").onclick = () => {

  $("coverDrawer").classList.toggle("hidden");

};



$("btnSetCover").onclick = async () => {

  const coverPass = $<HTMLInputElement>("inpCoverPass").value;

  const res = await backend.setCoverPassphrase(coverPass, "SONICLINK-VAULT-V2");

  const armed = res !== "CLEARED";

  $("coverBadge").textContent = armed ? res : "OFF";

  $("coverBadge").className = armed ? "tag tag-info mono" : "tag mono";

  $("coverInputWrap").classList.toggle("hidden", !armed);

  refreshAudit();

};



let myQrPayload = "";

let camStream: MediaStream | null = null;

let scanRaf = 0;



async function rotateX25519() {

  myQrPayload = await backend.initX25519();

  await QRCode.toCanvas($<HTMLCanvasElement>("myQrCanvas"), myQrPayload, {

    width: 190,

    margin: 1,

  });

  $("qrStatus").textContent = "Ephemeral X25519 ready. Scan QR or Broadcast via Sound.";

}



function stopQrCamera() {

  cancelAnimationFrame(scanRaf);

  camStream?.getTracks().forEach((t) => t.stop());

  camStream = null;

}



$("btnOpenQr").onclick = async () => {

  const drawer = $("qrDrawer");

  const opening = drawer.classList.contains("hidden");

  drawer.classList.toggle("hidden");

  if (opening) {

    if (!myQrPayload) await rotateX25519();

  } else {

    stopQrCamera();

  }

};



$("btnNewX25519").onclick = rotateX25519;



$("btnCopyMyQr").onclick = () => {

  navigator.clipboard.writeText(myQrPayload);

  $("qrStatus").textContent = "Copied your X25519 Public Key!";

};



$("btnSendX25519Audio").onclick = async () => {

  if (!myQrPayload) await rotateX25519();

  $("qrStatus").textContent = "Broadcasting X25519 PubKey acoustically...";

  await backend.sendX25519Audio();

  $("qrStatus").textContent = "X25519 PubKey broadcast complete! Wait for peer or accept incoming.";

};



async function finalizePairing(peerPayload: string) {

  try {

    const fp = await backend.completeX25519(peerPayload);

    pairedEcdh = true;

    stopQrCamera();

    $("keyFp").textContent = fp;

    $("keyFp").className = "tag tag-ok mono";

    $("qrStatus").textContent = `Paired. Verify SAS: ${fp}`;

    $("sasBadge")?.classList.remove("hidden");

    const ks = $("keysSummary"); if (ks) ks.textContent = `SAS ${fp} — paired`;

    $("acousticPeerBanner").classList.add("hidden");

    pendingAcousticPeerQr = "";

    myQrPayload = "";

    refreshAudit();

  } catch (err) {

    $("qrStatus").textContent = `Pairing failed: ${err}`;

  }

}



$("btnPairPasted").onclick = () =>

  finalizePairing($<HTMLInputElement>("inpPass").value);



$("btnAcceptAcousticPeer").onclick = () => {

  if (pendingAcousticPeerQr) finalizePairing(pendingAcousticPeerQr);

};



$("btnStartScan").onclick = async () => {

  if (camStream) {

    stopQrCamera();

    $("btnStartScan").textContent = "Camera Scan";

    return;

  }

  try {

    camStream = await navigator.mediaDevices.getUserMedia({

      video: { facingMode: "environment" },

    });

    const video = $<HTMLVideoElement>("qrVideo");

    video.srcObject = camStream;

    await video.play();

    $("btnStartScan").textContent = "Stop Camera";



    const off = document.createElement("canvas");

    const offCtx = off.getContext("2d", { willReadFrequently: true })!;

    const tick = () => {

      if (!camStream) return;

      if (video.readyState === video.HAVE_ENOUGH_DATA) {

        off.width = video.videoWidth;

        off.height = video.videoHeight;

        offCtx.drawImage(video, 0, 0);

        const img = offCtx.getImageData(0, 0, off.width, off.height);

        const code = jsQR(img.data, img.width, img.height);

        if (code?.data?.startsWith("soniclink://x25519/")) {

          finalizePairing(code.data);

          $("btnStartScan").textContent = "Camera Scan";

          return;

        }

      }

      scanRaf = requestAnimationFrame(tick);

    };

    tick();

  } catch (err) {

    $("qrStatus").textContent = `Camera unavailable (${err}). Use Audio Broadcast or Paste.`;

  }

};



/* ---------------- TAB 1: DIGITAL COMMS + STEGO WAV + FILE + GRID ---------------- */

function currentTxOpts() {

  return {

    ttlSecs: Number($<HTMLSelectElement>("selTtl").value) || 0,

    duress: $<HTMLInputElement>("chkDuress").checked,

    flash: $<HTMLInputElement>("chkFlash").checked,

    coverText: $<HTMLInputElement>("txCoverText").value,

  };

}



$("btnSendText").onclick = async () => {

  const text = $<HTMLTextAreaElement>("txText").value;

  if (!text) return;

  $("txTextStatus").textContent = "Ratcheting + Dynamic FHSS Modulating...";

  const metric = await backend.sendTextTactical(text, currentTxOpts());

  $("txTextStatus").textContent = `Modulating → Sent (${metric}${isTauri() ? "B" : "s burst"}) · awaiting ACK ✓`;

  refreshAudit();

};



document.querySelectorAll<HTMLButtonElement>(".brevity").forEach((btn) => {

  btn.onclick = async () => {

    const code = btn.dataset.code!;

    const opts = currentTxOpts();

    $("txTextStatus").textContent = `Sending flash brevity: ${code}`;

    await backend.sendBeacon(code, opts.duress || code.includes("ABORT"), opts.ttlSecs);

    refreshAudit();

  };

});



$("btnToggleGrid").onclick = () => $("gridDrawer").classList.toggle("hidden");



$("btnGpsFill").onclick = () => {

  if (!navigator.geolocation) {

    toast("Geolocation API unavailable on this device.", "err");

    return;

  }

  navigator.geolocation.getCurrentPosition(

    (pos) => {

      $<HTMLInputElement>("inpLat").value = pos.coords.latitude.toFixed(6);

      $<HTMLInputElement>("inpLon").value = pos.coords.longitude.toFixed(6);

    },

    (err) => toast(`GPS error: ${err.message}`, "err")

  );

};



$("btnSendGrid").onclick = async () => {

  const lat = parseFloat($<HTMLInputElement>("inpLat").value);

  const lon = parseFloat($<HTMLInputElement>("inpLon").value);

  if (Number.isNaN(lat) || Number.isNaN(lon)) {

    toast("Enter valid decimal Latitude and Longitude.", "err");

    return;

  }

  const label = $<HTMLInputElement>("inpGridLabel").value || "LZ ALPHA";

  const opts = currentTxOpts();

  $("txTextStatus").textContent = `Transmitting encrypted Grid Pin (${label})...`;

  await backend.sendGridPin(lat, lon, 0, label, opts.ttlSecs, opts.duress);

  $("txTextStatus").textContent = `Grid Pin transmitted (${label})`;

  refreshAudit();

};



function downloadBytes(bytes: Uint8Array, filename: string, mime: string) {

  const blob = new Blob([new Uint8Array(bytes)], { type: mime });

  const url = URL.createObjectURL(blob);

  const a = document.createElement("a");

  a.href = url;

  a.download = filename;

  a.click();

  URL.revokeObjectURL(url);

}



$("btnExportWav").onclick = async () => {

  const text = $<HTMLTextAreaElement>("txText").value || "SONICLINK TEST BURST";

  const wav = await backend.exportTextWav(text, currentTxOpts());

  downloadBytes(wav, `soniclink-aegis-${Date.now()}.wav`, "audio/wav");

  $("txTextStatus").textContent = `Exported ${(wav.length / 1024).toFixed(1)} KB WAV Dead-Drop`;

  refreshAudit();

};



$("fileStegoCarrier").onchange = async (e) => {

  const file = (e.target as HTMLInputElement).files?.[0];

  if (!file) return;

  try {

    const text = $<HTMLTextAreaElement>("txText").value || "COVERT STEGO MESSAGE";

    const carrierBytes = new Uint8Array(await file.arrayBuffer());

    $("txTextStatus").textContent = `Embedding ultrasonic FHSS into ${file.name}...`;

    const stegoWav = await backend.embedTextInWavCarrier(carrierBytes, text, currentTxOpts());

    downloadBytes(stegoWav, `stego-${file.name}`, "audio/wav");

    $("txTextStatus").textContent = `Stego-WAV ready (${(stegoWav.length / 1024).toFixed(1)} KB)`;

    refreshAudit();

  } catch (err) {

    toast(`Stego-WAV failed: ${err}`, "err");

  } finally {

    (e.target as HTMLInputElement).value = "";

  }

};



$("fileWav").onchange = async (e) => {

  const file = (e.target as HTMLInputElement).files?.[0];

  if (!file) return;

  try {

    const buf = await file.arrayBuffer();

    $("txTextStatus").textContent = `Decoding ${file.name}...`;

    await backend.decodeWavBytes(new Uint8Array(buf));

    $("txTextStatus").textContent = `Decoded ${file.name}`;

    refreshAudit();

  } catch (err) {

    toast(`WAV decode error: ${err}`, "err");

  } finally {

    (e.target as HTMLInputElement).value = "";

  }

};



$("fileDropTx").onchange = async (e) => {

  const file = (e.target as HTMLInputElement).files?.[0];

  if (!file) return;

  try {

    const bytes = new Uint8Array(await file.arrayBuffer());

    const ttl = Number($<HTMLSelectElement>("selTtl").value) || 0;

    $("txTextStatus").textContent = `Encrypting & transmitting ${file.name} (${bytes.length} B)...`;

    await backend.sendFileDrop(file.name, bytes, ttl);

    $("txTextStatus").textContent = `Transmitted file: ${file.name}`;

    refreshAudit();

  } catch (err) {

    toast(String(err), "err");

  } finally {

    (e.target as HTMLInputElement).value = "";

  }

};



$("btnProbeHw").onclick = async () => {

  $("btnProbeHw").textContent = "Probing...";

  try {

    await backend.runCalibrationProbe();

  } catch (err) {

    $("btnProbeHw").textContent = "Probe Hardware";

    toast(`Probe error: ${err}`, "err");

  }

};



$("selDeadMan").onchange = (e) => {

  deadManSecs = Number((e.target as HTMLSelectElement).value) || 0;

  deadManRemaining = deadManSecs;

  $("deadManBadge").classList.toggle("hidden", deadManSecs === 0);

};



setInterval(() => {

  if (deadManSecs <= 0) return;

  deadManRemaining = Math.max(0, deadManRemaining - 1);

  const mm = String(Math.floor(deadManRemaining / 60)).padStart(2, "0");

  const ss = String(deadManRemaining % 60).padStart(2, "0");

  $("deadManBadge").textContent = `Idle ${mm}:${ss}`;

  $("deadManBadge").className = deadManRemaining <= 15 ? "tag tag-danger mono" : "tag tag-warn mono";

  if (deadManRemaining === 0) {

    deadManSecs = 0;

    $<HTMLSelectElement>("selDeadMan").value = "0";

    $("deadManBadge").classList.add("hidden");

    executePanicZeroize();

  }

}, 1000);



$("btnSealLog").onclick = async () => {

  const payload = JSON.stringify({

    exportedAt: new Date().toISOString(),

    entries: missionLogEntries,

  });

  const sealed = await backend.sealMissionLog(payload);

  downloadBytes(sealed, `aegis-log-${Date.now()}.soniclog`, "application/octet-stream");

  $("txTextStatus").textContent = `Sealed ${missionLogEntries.length} log entries (.soniclog)`;

};



$("fileOpenLog").onchange = async (e) => {

  const file = (e.target as HTMLInputElement).files?.[0];

  if (!file) return;

  try {

    const raw = new Uint8Array(await file.arrayBuffer());

    const json = await backend.openMissionLog(raw);

    const parsed = JSON.parse(json) as {

      exportedAt: string;

      entries: { ts: string; kind: string; meta: string; body: string }[];

    };

    for (const entry of parsed.entries) {

      appendRxCard(

        `Archived ${entry.ts} · ${entry.meta}`,

        [{ text: "Sealed Log", cls: "tag-info" }],

        entry.body,

        "cover",

        0

      );

    }

    $("txTextStatus").textContent = `Opened ${parsed.entries.length} archived entries`;

  } catch (err) {

    toast(`Cannot open .soniclog: ${err}`, "err");

  } finally {

    (e.target as HTMLInputElement).value = "";

  }

};



$("btnClearTerm").onclick = () => {

  burnTimers.length = 0;

  missionLogEntries.length = 0;

  $("rxFeed").innerHTML = `<div class="empty-feed">No transmissions received yet.</div>`;

};



$("fileAscii").onchange = (e) => {

  const file = (e.target as HTMLInputElement).files?.[0];

  if (!file) return;

  const img = new Image();

  img.onload = () => {

    const cols = 20,

      rows = 10;

    const c = document.createElement("canvas");

    c.width = cols;

    c.height = rows;

    const ctx = c.getContext("2d")!;

    ctx.drawImage(img, 0, 0, cols, rows);

    const d = ctx.getImageData(0, 0, cols, rows).data;

    const ramp = " .:-=+*#%@";

    let out = "";

    for (let y = 0; y < rows; y++) {

      for (let x = 0; x < cols; x++) {

        const i = (y * cols + x) * 4;

        const lum = 0.299 * d[i] + 0.587 * d[i + 1] + 0.114 * d[i + 2];

        out += ramp[Math.floor((lum / 256) * ramp.length)];

      }

      if (y < rows - 1) out += "\n";

    }

    $<HTMLTextAreaElement>("txText").value = out;

  };

  img.src = URL.createObjectURL(file);

};



/* ---------------- TAB 2: ENCRYPTED COLOR RGB SSTV ---------------- */

function drawColorTestCard() {

  const bars = [

    "#ffffff",

    "#ffe600",

    "#00e5ff",

    "#00ff66",

    "#ff00dd",

    "#ff2233",

    "#0055ff",

  ];

  const bw = 48 / bars.length;

  bars.forEach((col, i) => {

    txRgbCtx.fillStyle = col;

    txRgbCtx.fillRect(i * bw, 0, Math.ceil(bw), 34);

  });

  txRgbCtx.fillStyle = "#111";

  txRgbCtx.fillRect(0, 34, 48, 14);

  txRgbCtx.fillStyle = "#00f0a0";

  txRgbCtx.fillRect(8, 38, 32, 6);

}

drawColorTestCard();

$("btnColorPattern").onclick = drawColorTestCard;

$("btnClearRgb").onclick = async () => {

  clearRxRgbCanvas();

  await backend.clearRgbCanvas();

};



$("btnSimulateWrongKey").onclick = () => {

  const imgData = rxRgbCtx.createImageData(rxRgbCanvas.width, rxRgbCanvas.height);

  for (let i = 0; i < imgData.data.length; i += 4) {

    imgData.data[i] = Math.floor(Math.random() * 256);

    imgData.data[i + 1] = Math.floor(Math.random() * 256);

    imgData.data[i + 2] = Math.floor(Math.random() * 256);

    imgData.data[i + 3] = 255;

  }

  rxRgbCtx.putImageData(imgData, 0, 0);

  $("rxRgbStatus").textContent = "Simulated Eavesdropper View (Wrong/Missing Key = Pure Rainbow Static)";

};



$("fileRgb").onchange = (e) => {

  const file = (e.target as HTMLInputElement).files?.[0];

  if (!file) return;

  const img = new Image();

  img.onload = () => txRgbCtx.drawImage(img, 0, 0, 48, 48);

  img.src = URL.createObjectURL(file);

};



$("btnSendRgb").onclick = async () => {

  const step = Math.max(1, Math.round(txRgbCanvas.width / 48));

  const rgba = txRgbCtx.getImageData(0, 0, txRgbCanvas.width, txRgbCanvas.height).data;

  const rgb: number[] = [];

  for (let y = 0; y < 48; y++) for (let x = 0; x < 48; x++) {

    const i = (((y * step) * txRgbCanvas.width) + (x * step)) * 4;

    rgb.push(rgba[i], rgba[i + 1], rgba[i + 2]);

  }

  $("txRgbStatus").textContent = "Sending ratcheted nonce + scrambled RGB scanlines...";

  await backend.sendRgbImage(rgb);

  refreshAudit();

};



/* ---------------- TAB 3: LIVE ACOUSTIC DRAWING PAD + TAC GRID + UNDO ---------------- */

let activeColorIdx = 0;

let drawing = false;

let pendingStrokes: StrokePoint[] = [];

let lastTxPt: { x: number; y: number } | null = null;

const drawHistory: ImageData[] = [];



function renderTacticalGrid(canvas: HTMLCanvasElement) {

  const ctx = canvas.getContext("2d")!;

  ctx.clearRect(0, 0, 256, 256);

  ctx.strokeStyle = isDaylight() ? "rgba(15,23,42,.18)" : "rgba(255, 255, 255, 0.10)";

  ctx.fillStyle = isDaylight() ? "rgba(15,23,42,.6)" : "rgba(255, 255, 255, 0.35)";

  ctx.font = "9px monospace";

  ctx.lineWidth = 1;

  const step = 32;

  for (let i = 0; i < 8; i++) {

    const p = i * step;

    if (i > 0) {

      ctx.beginPath();

      ctx.moveTo(p, 0);

      ctx.lineTo(p, 256);

      ctx.stroke();

      ctx.beginPath();

      ctx.moveTo(0, p);

      ctx.lineTo(256, p);

      ctx.stroke();

    }

    ctx.fillText(String.fromCharCode(65 + i), p + 3, 10);

    if (i > 0) ctx.fillText(String(i + 1), 3, p + 10);

  }

}

renderTacticalGrid($<HTMLCanvasElement>("txGridOverlay"));

renderTacticalGrid($<HTMLCanvasElement>("rxGridOverlay"));



$("chkTacGrid").onchange = (e) => {

  const show = (e.target as HTMLInputElement).checked;

  $("txGridOverlay").classList.toggle("hidden", !show);

  $("rxGridOverlay").classList.toggle("hidden", !show);

};



PALETTE.forEach((hex, idx) => {

  const s = document.createElement("div");

  s.className = "swatch" + (idx === 0 ? " active" : "");

  s.style.background = hex;

  s.onclick = () => {

    activeColorIdx = idx;

    document.querySelectorAll(".swatch").forEach((el) => el.classList.remove("active"));

    s.classList.add("active");

  };

  $("paletteRow").appendChild(s);

});



function pushPoint(x: number, y: number, penDown: boolean) {

  const pt: StrokePoint = {

    x: Math.max(0, Math.min(255, Math.round(x))),

    y: Math.max(0, Math.min(255, Math.round(y))),

    color_idx: activeColorIdx,

    pen_down: penDown,

  };

  pendingStrokes.push(pt);

  if (penDown && lastTxPt) {

    txDrawCtx.strokeStyle = PALETTE[activeColorIdx];

    txDrawCtx.lineWidth = 3;

    txDrawCtx.lineCap = "round";

    txDrawCtx.beginPath();

    txDrawCtx.moveTo(lastTxPt.x, lastTxPt.y);

    txDrawCtx.lineTo(pt.x, pt.y);

    txDrawCtx.stroke();

  }

  lastTxPt = penDown ? { x: pt.x, y: pt.y } : null;

}



async function flushStrokes() {

  if (pendingStrokes.length === 0) return;

  const batch = pendingStrokes.splice(0, 32);

  $("txDrawStatus").textContent = `Streaming ${batch.length} encrypted stroke pts...`;

  await backend.sendStrokes(batch);

  refreshAudit();

}



txDrawCanvas.onpointerdown = (e) => {

  drawHistory.push(txDrawCtx.getImageData(0, 0, txDrawCanvas.width, txDrawCanvas.height));

  if (drawHistory.length > 20) drawHistory.shift();

  drawing = true;

  const r = txDrawCanvas.getBoundingClientRect();

  pushPoint(

    ((e.clientX - r.left) / r.width) * 255,

    ((e.clientY - r.top) / r.height) * 255,

    true

  );

};



txDrawCanvas.onpointermove = (e) => {

  if (!drawing) return;

  const r = txDrawCanvas.getBoundingClientRect();

  const x = ((e.clientX - r.left) / r.width) * 255;

  const y = ((e.clientY - r.top) / r.height) * 255;

  if (!lastTxPt || Math.hypot(x - lastTxPt.x, y - lastTxPt.y) >= 6) {

    pushPoint(x, y, true);

  }

};



window.onpointerup = () => {

  if (drawing) {

    drawing = false;

    if (lastTxPt) pushPoint(lastTxPt.x, lastTxPt.y, false);

    flushStrokes();

  }

};



setInterval(flushStrokes, 900);



$("btnUndoDraw").onclick = () => {

  const prev = drawHistory.pop();

  if (prev) txDrawCtx.putImageData(prev, 0, 0);

};

$("btnClearTxDraw").onclick = () => txDrawCtx.clearRect(0, 0, 256, 256);

$("btnClearRxDraw").onclick = () => rxDrawCtx.clearRect(0, 0, 256, 256);

$("btnExportRxDraw").onclick = () => {

  const a = document.createElement("a");

  a.href = rxDrawCanvas.toDataURL("image/png");

  a.download = `soniclink-tacpad-${Date.now()}.png`;

  a.click();

};



/* ---------------- TAB 4: CRYPTO AUDIT & SELF-DIAGNOSTICS ---------------- */

$("btnRefreshAudit").onclick = refreshAudit;



$("btnRunSelfTest").onclick = async () => {

  const box = $("selfTestResults");

  box.classList.remove("hidden");

  box.innerHTML = `<div class="empty-feed">Running diagnostics...</div>`;

  const report = await backend.runSelfDiagnostics();

  box.innerHTML = "";

  const hdr = document.createElement("div");

  hdr.className = `msg-card ${report.all_passed ? "" : "err"}`;

  hdr.innerHTML = `<div class="msg-head"><strong>${

    report.all_passed ? "All Checks Passed" : "Diagnostic Failure"

  }</strong><span class="tag tag-ok mono">${Math.round(report.turbo_bps)} bps</span></div>`;

  box.appendChild(hdr);



  for (const item of report.items) {

    const row = document.createElement("div");

    row.className = `msg-card ${item.passed ? "" : "err"}`;

    row.innerHTML = `<div class="msg-head"><span>${item.name}</span><span class="tag ${

      item.passed ? "tag-ok" : "tag-danger"

    }">${item.passed ? "PASS" : "FAIL"}</span></div><pre class="msg-body muted-sm">${item.detail}</pre>`;

    box.appendChild(row);

  }

};



/* ---- Mesh relay toggle sync, audit export, PNG exports, grid bearing ---- */

$("chkRelay").onchange = async (e) => {

  await backend.setMeshRelay((e.target as HTMLInputElement).checked);

};



function downloadBytesLocal(bytes: Uint8Array, filename: string, mime: string) {

  const blob = new Blob([new Uint8Array(bytes)], { type: mime });

  const url = URL.createObjectURL(blob);

  const a = document.createElement("a");

  a.href = url; a.download = filename; a.click();

  URL.revokeObjectURL(url);

}



const btnExportAudit = document.createElement("button");

btnExportAudit.className = "btn-sm";

btnExportAudit.textContent = "Export Audit JSON";

btnExportAudit.onclick = async () => {

  const audit = await backend.getSecurityAudit();

  // Sanitized: stats + sync Hz only; no keys/passphrases/plaintexts in this struct.

  const sanitized = {

    exportedAt: new Date().toISOString(),

    fingerprint: audit.fingerprint,

    callsign: audit.callsign,

    ratchet_enabled: audit.ratchet_enabled,

    tx_seq: audit.tx_seq,

    has_cover_key: audit.has_cover_key,

    const_padding: audit.const_padding,

    stealth_cloak: audit.stealth_cloak,

    band: audit.band,

    profile: audit.profile,

    keyed_sync_hz: audit.keyed_sync_hz,

    stats: audit.stats ?? null,

  };

  downloadBytesLocal(new TextEncoder().encode(JSON.stringify(sanitized, null, 2)), `soniclink-audit-${Date.now()}.json`, "application/json");

};

const auditWrap = $("btnRefreshAudit")?.parentElement;

if (auditWrap) auditWrap.appendChild(btnExportAudit);



const btnExportRgb = document.createElement("button");

btnExportRgb.className = "btn-sm";

btnExportRgb.textContent = "Export RX PNG";

btnExportRgb.onclick = () => {

  const a = document.createElement("a");

  a.href = ($("rxRgbCanvas") as HTMLCanvasElement).toDataURL("image/png");

  a.download = `soniclink-sstv-rx-${Date.now()}.png`;

  a.click();

};

const rgbPanel = $("btnClearRgb")?.parentElement;

if (rgbPanel) rgbPanel.appendChild(btnExportRgb);



const btnExportTxDraw = document.createElement("button");

btnExportTxDraw.className = "btn-sm";

btnExportTxDraw.textContent = "Export TX PNG";

btnExportTxDraw.onclick = () => {

  const a = document.createElement("a");

  a.href = txDrawCanvas.toDataURL("image/png");

  a.download = `soniclink-sketch-tx-${Date.now()}.png`;

  a.click();

};

const drawPanel = $("btnClearTxDraw")?.parentElement;

if (drawPanel) drawPanel.appendChild(btnExportTxDraw);



/** Haversine distance + initial bearing from optional local fix inputs. */

function gridBearingInfo(lat: number, lon: number): string {

  const myLat = parseFloat(($("inpLat") as HTMLInputElement)?.value ?? "");

  const myLon = parseFloat(($("inpLon") as HTMLInputElement)?.value ?? "");

  if (Number.isNaN(myLat) || Number.isNaN(myLon)) return " (set own lat/lon above for distance/bearing)";

  const R = 6371000;

  const rad = Math.PI / 180;

  const dLat = (lat - myLat) * rad, dLon = (lon - myLon) * rad;

  const a = Math.sin(dLat / 2) ** 2 + Math.cos(myLat * rad) * Math.cos(lat * rad) * Math.sin(dLon / 2) ** 2;

  const dist = 2 * R * Math.asin(Math.sqrt(a));

  const y = Math.sin(dLon) * Math.cos(lat * rad);

  const x = Math.cos(myLat * rad) * Math.sin(lat * rad) - Math.sin(myLat * rad) * Math.cos(lat * rad) * Math.cos(dLon);

  const brg = ((Math.atan2(y, x) * 180 / Math.PI) + 360) % 360;

  const compass = ["N","NE","E","SE","S","SW","W","NW"][Math.round(brg / 45) % 8];

  return ` \u00b7 ${dist >= 1000 ? (dist/1000).toFixed(2)+" km" : Math.round(dist)+" m"} @ ${brg.toFixed(0)}\u00b0 ${compass}`;

}



/* ---------------- FLAGSHIP: theme, toggles, shortcuts, live bar ---------------- */

const FLAGSHIP_TABS = ["digital", "sandbox", "cham", "rgb", "draw", "stego", "keys", "audit"];

function flagSwitchTab(tab: string): void {

  const btn = document.querySelector<HTMLButtonElement>(`.tab[data-tab="${tab}"]`);

  btn?.click();

}

document.querySelectorAll<HTMLButtonElement>(".quick-card").forEach((b) => {

  b.onclick = () => flagSwitchTab(b.dataset.goto || "sandbox");

});



$("btnTheme").onclick = () => {

  const dark = document.body.dataset.theme !== "daylight";

  document.body.dataset.theme = dark ? "daylight" : "tactical";

  $("btnTheme").textContent = dark ? "Tactical" : "Daylight";

  try { localStorage.setItem("soniclink-theme", document.body.dataset.theme); } catch { /* private mode */ }

  redrawThemedCanvases();

};

try {

  const saved = localStorage.getItem("soniclink-theme");

  if (saved === "daylight") { document.body.dataset.theme = "daylight"; $("btnTheme").textContent = "Tactical"; setTimeout(() => redrawThemedCanvases(), 0); }

} catch { /* ignore */ }



function syncBandProfileButtons(): void {

  const ult = $<HTMLInputElement>("chkUltrasonic").checked;

  const turbo = $<HTMLInputElement>("chkTurbo").checked;

  const bb = $("btnBandToggle"); bb.textContent = ult ? "ULT" : "AUD"; bb.classList.toggle("ult", ult);

  const pb = $("btnProfileToggle"); pb.textContent = turbo ? "TURBO" : "ROBUST";

}

$("btnBandToggle").onclick = () => {

  const c = $<HTMLInputElement>("chkUltrasonic");

  c.checked = !c.checked;

  c.dispatchEvent(new Event("change"));

  syncBandProfileButtons();

};

$("btnProfileToggle").onclick = () => {

  const c = $<HTMLInputElement>("chkTurbo");

  c.checked = !c.checked;

  c.dispatchEvent(new Event("change"));

  syncBandProfileButtons();

};

syncBandProfileButtons();



function redrawThemedCanvases(): void {

  if (lastTelemetry) drawTelemetry(lastTelemetry);

  drawRadar();

  drawStegoSpectrum(lastStegoWav);

  if (lastSweepPts.length) drawSweep(lastSweepPts);

  renderTacticalGrid($<HTMLCanvasElement>("txGridOverlay"));

  renderTacticalGrid($<HTMLCanvasElement>("rxGridOverlay"));

  updateStegoUI();

}

$("liveBar").onclick = () => {

  const spec = $("spectrumPanel");

  const opening = spec.classList.contains("hidden");

  spec.classList.toggle("hidden", !opening);

  $("liveBar").setAttribute("aria-expanded", String(opening));

  if (opening) {

    if (lastTelemetry) drawTelemetry(lastTelemetry);

    spec.scrollIntoView({ behavior: "smooth", block: "center" });

  }

};

const shortcutsModal = $("shortcutsModal") as HTMLDialogElement;

$("btnShortcuts").onclick = () => shortcutsModal.showModal();

$("btnCloseShortcuts").onclick = () => shortcutsModal.close();

window.addEventListener("keydown", (e) => {

  const tag = (e.target as HTMLElement)?.tagName;

  const typing = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";

  if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {

    e.preventDefault();

    document.getElementById("btnSendText")?.click();

    return;

  }

  if (typing) return;

  if (e.key === "?") { e.preventDefault(); shortcutsModal.showModal(); return; }

  const n = Number(e.key);

  if (n >= 1 && n <= FLAGSHIP_TABS.length) flagSwitchTab(FLAGSHIP_TABS[n - 1]);

});

backend.init().then(() => {

  $("modePill").textContent = isTauri() ? "NATIVE" : "WASM PWA";

}).catch(() => {});



/* ---------------- OFFLINE TACTICAL RADAR ---------------- */

type RadarPin = { lat: number; lon: number; label: string; from: string };

const radarPins: RadarPin[] = [];

function haversineM(lat1: number, lon1: number, lat2: number, lon2: number): number {

  const R = 6371000, rad = Math.PI / 180;

  const dLat = (lat2 - lat1) * rad, dLon = (lon2 - lon1) * rad;

  const a = Math.sin(dLat / 2) ** 2 + Math.cos(lat1 * rad) * Math.cos(lat2 * rad) * Math.sin(dLon / 2) ** 2;

  return 2 * R * Math.asin(Math.sqrt(a));

}

function bearingDeg(lat1: number, lon1: number, lat2: number, lon2: number): number {

  const rad = Math.PI / 180;

  const y = Math.sin((lon2 - lon1) * rad) * Math.cos(lat2 * rad);

  const x = Math.cos(lat1 * rad) * Math.sin(lat2 * rad) - Math.sin(lat1 * rad) * Math.cos(lat2 * rad) * Math.cos((lon2 - lon1) * rad);

  return ((Math.atan2(y, x) * 180 / Math.PI) + 360) % 360;

}

function fmtDist(m: number): string {

  return m >= 1000 ? `${(m / 1000).toFixed(2)} km` : `${Math.round(m)} m`;

}

function addRadarPin(lat: number, lon: number, label: string, from: string): void {

  radarPins.push({ lat, lon, label, from });

  if (radarPins.length > 24) radarPins.shift();

  drawRadar();

}

function drawRadar(): void {

  const c = $("radarCanvas") as HTMLCanvasElement | null;

  if (!c) return;

  const thm = canvasTheme();

  const fit = fitCanvas(c, 320, 320);

  const ctx = fit.ctx;

  if (!ctx) return;

  const W = fit.w, H = fit.h, cx = W / 2, cy = H / 2, R = Math.min(W, H) / 2 - 14;

  ctx.clearRect(0, 0, W, H);

  ctx.strokeStyle = thm.grid; ctx.fillStyle = thm.text;

  ctx.font = "10px ui-monospace, monospace"; ctx.lineWidth = 1;

  for (const f of [0.33, 0.66, 1]) {

    ctx.beginPath(); ctx.arc(cx, cy, R * f, 0, Math.PI * 2); ctx.stroke();

  }

  ctx.beginPath(); ctx.moveTo(cx, 4); ctx.lineTo(cx, H - 4); ctx.moveTo(4, cy); ctx.lineTo(W - 4, cy); ctx.stroke();

  ctx.fillText("N", cx - 3, 12); ctx.fillText("S", cx - 3, H - 4);

  ctx.fillText("E", W - 10, cy + 3); ctx.fillText("W", 4, cy + 3);

  const myLat = parseFloat($<HTMLInputElement>("inpLat")?.value ?? "");

  const myLon = parseFloat($<HTMLInputElement>("inpLon")?.value ?? "");

  const haveFix = !Number.isNaN(myLat) && !Number.isNaN(myLon);

  let maxD = 1;

  const rows: string[] = [];

  if (haveFix) {

    for (const pin of radarPins) maxD = Math.max(maxD, haversineM(myLat, myLon, pin.lat, pin.lon));

    ctx.fillStyle = thm.ok; ctx.beginPath(); ctx.arc(cx, cy, 4, 0, Math.PI * 2); ctx.fill();

    ctx.fillStyle = thm.text;

    ctx.fillText("YOU", cx + 7, cy + 3);

    for (const pin of radarPins) {

      const d = haversineM(myLat, myLon, pin.lat, pin.lon);

      const brg = bearingDeg(myLat, myLon, pin.lat, pin.lon);

      const a = (brg - 90) * Math.PI / 180;

      const rr = Math.max(6, (d / maxD) * R);

      const x = cx + rr * Math.cos(a), y = cy + rr * Math.sin(a);

      ctx.fillStyle = thm.amber; ctx.beginPath(); ctx.arc(x, y, 4, 0, Math.PI * 2); ctx.fill();

      ctx.fillStyle = thm.text;

      ctx.fillText(`${pin.label} ${fmtDist(d)}@${Math.round(brg)}°`, x + 7, y + 3);

      rows.push(`${pin.label} (${pin.from}) ${fmtDist(d)} @ ${Math.round(brg)}°`);

    }

  } else {

    ctx.fillStyle = thm.text;

    ctx.fillText("Set own lat/lon above, then GPS fill or send a pin.", 18, cy + 4);

    rows.push(...radarPins.map((pin) => `${pin.label} (${pin.from}) ${pin.lat.toFixed(5)}, ${pin.lon.toFixed(5)}`));

  }

  const rp = $("radarPins"); if (rp) rp.textContent = rows.join(" · ");

}

$("inpLat")?.addEventListener("change", drawRadar);

$("inpLon")?.addEventListener("change", drawRadar);

drawRadar();



/* ---------------- BAND SWEEP PROBE ---------------- */

function drawSweep(pts: { hz: number; db: number }[]): void {

  const c = $("sweepCanvas") as HTMLCanvasElement | null;

  if (!c || !pts.length) return;

  const ctx = c.getContext("2d");

  if (!ctx) return;

  const W = c.width, H = c.height, pad = 44;

  const xFor = (hz: number) => pad + ((Math.log10(hz) - 3) / (Math.log10(20000) - 3)) * (W - pad - 12);

  const yFor = (db: number) => 10 + ((0 - Math.max(-60, db)) / 60) * (H - 40);

  ctx.clearRect(0, 0, W, H);

  ctx.strokeStyle = "rgba(120,140,160,.5)"; ctx.fillStyle = "rgba(140,160,180,.95)";

  ctx.font = "10px ui-monospace, monospace"; ctx.lineWidth = 1;

  for (const db of [0, -20, -40, -60]) {

    ctx.beginPath(); ctx.moveTo(pad, yFor(db)); ctx.lineTo(W - 12, yFor(db)); ctx.stroke();

    ctx.fillText(`${db}dB`, 4, yFor(db) + 3);

  }

  for (const hz of [1000, 2000, 5000, 10000, 17300, 19900, 20000]) {

    ctx.fillText(hz >= 1000 ? `${hz / 1000}k` : `${hz}`, xFor(hz) - 8, H - 8);

  }

  ctx.strokeStyle = "#22d3ee"; ctx.lineWidth = 2;

  ctx.beginPath();

  pts.forEach((p, i) => {

    const x = xFor(p.hz), y = yFor(p.db);

    if (i === 0) ctx.moveTo(x, y); else ctx.lineTo(x, y);

  });

  ctx.stroke();

  const at = (hz: number) => pts.reduce((best, p) => Math.abs(Math.log10(p.hz / hz)) < Math.abs(Math.log10(best.hz / hz)) ? p : best, pts[0]).db;

  const aud = Math.max(at(2000), at(5000));

  const ult = Math.min(at(17300), at(19900));

  const verdict = ult >= -12 ? "PASS — ultrasonic supported (ULT ≥ -12 dB)" : ult >= -30 ? "WARN — ultrasonic weak; prefer Audible" : "FAIL — ultrasonic attenuated; use Audible band";

  const v = $("sweepVerdict");

  if (v) v.textContent = `${verdict} · AUD ${aud.toFixed(1)} dB · ULT ${ult.toFixed(1)} dB (relative to peak tone)`;

  toast(verdict, ult >= -12 ? "ok" : "err");

}

document.getElementById("sweepCanvas")?.addEventListener("click", () => {});



/* ---------------- VIRTUAL AIR-GAP SANDBOX ---------------- */

let sbSeed = 22222;

function sbNoise(amp: number): number {

  sbSeed ^= sbSeed << 13; sbSeed ^= sbSeed >> 17; sbSeed ^= sbSeed << 5;

  return (sbSeed / 4294967295 - 0.5) * 2 * amp;

}

function sbBandEnergy(pcm: Float32Array, sr: number): void {

  const c = $("sandboxWaterfall") as HTMLCanvasElement | null;

  if (!c) return;

  const thm = canvasTheme();

  const fit = fitCanvas(c, 840, 90);

  const ctx = fit.ctx;

  const bins = 128, win = 1024;

  ctx.fillStyle = thm.bg; ctx.fillRect(0, 0, fit.w, fit.h);

  const bw = fit.w / bins;

  for (let b = 0; b < bins; b++) {

    const hz = 800 + b * ((20000 - 800) / bins);

    const start = Math.floor((b / bins) * Math.max(0, pcm.length - win));

    let re = 0, im = 0;

    const w = 2 * Math.PI * hz / sr;

    for (let n = 0; n < win && start + n < pcm.length; n++) {

      const s = pcm[start + n] * (0.5 - 0.5 * Math.cos(2 * Math.PI * n / win));

      re += s * Math.cos(w * n); im -= s * Math.sin(w * n);

    }

    const mag = Math.min(1, Math.sqrt(re * re + im * im) / (win * 0.18));

    const h = Math.max(1, mag * (fit.h - 6));

    ctx.fillStyle = mag > 0.5 ? thm.active : thm.cyan;

    ctx.fillRect(b * bw, fit.h - h, Math.max(1, bw - 1), h);

  }

  ctx.fillStyle = thm.grid; ctx.fillRect(0, fit.h - 1, fit.w, 1);

}

function wavToPcm(bytes: Uint8Array): { pcm: Float32Array; sr: number } {

  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);

  const s16 = (o: number) => dv.getUint16(o, true);

  const s32 = (o: number) => dv.getUint32(o, true);

  let sr = 48000, bits = 16, pos = 12;

  let dataOff = -1, dataLen = 0;

  while (pos + 8 <= bytes.length) {

    const id = String.fromCharCode(bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]);

    const sz = s32(pos + 4);

    if (id === "fmt ") { sr = s32(pos + 12) || 48000; bits = s16(pos + 22); }

    if (id === "data") { dataOff = pos + 8; dataLen = sz; break; }

    pos += 8 + sz + (sz % 2);

  }

  const n = Math.max(0, Math.floor(dataLen / (bits / 8)));

  const pcm = new Float32Array(n);

  for (let i = 0; i < n; i++) {

    const o = dataOff + i * (bits / 8);

    if (bits === 16) pcm[i] = dv.getInt16(o, true) / 32768;

    else if (bits === 24) {

      const v = bytes[o] | (bytes[o + 1] << 8) | (bytes[o + 2] << 16);

      pcm[i] = (v & 0x800000 ? v - 0x1000000 : v) / 8388608;

    } else if (bits === 32) pcm[i] = dv.getFloat32(o, true);

  }

  return { pcm, sr };

}

function pcmToWav16(pcm: Float32Array, sr: number): Uint8Array {

  const buf = new ArrayBuffer(44 + pcm.length * 2);

  const dv = new DataView(buf);

  const wstr = (o: number, s: string) => { for (let i = 0; i < s.length; i++) dv.setUint8(o + i, s.charCodeAt(i)); };

  wstr(0, "RIFF"); dv.setUint32(4, 36 + pcm.length * 2, true); wstr(8, "WAVEfmt ");

  dv.setUint32(16, 16, true); dv.setUint16(20, 1, true); dv.setUint16(22, 1, true);

  dv.setUint32(24, sr, true); dv.setUint32(28, sr * 2, true); dv.setUint16(32, 2, true); dv.setUint16(34, 16, true);

  wstr(36, "data"); dv.setUint32(40, pcm.length * 2, true);

  for (let i = 0; i < pcm.length; i++) {

    const v = Math.max(-1, Math.min(1, pcm[i]));

    dv.setInt16(44 + i * 2, Math.round(v * 32767), true);

  }

  return new Uint8Array(buf);

}

async function sandboxRun(kind: string): Promise<void> {

  const status = $("sandboxStatus");

  status.textContent = "Encoding Node A…";

  const snrDb = Number(($("sbSnr") as HTMLInputElement).value);

  const echo = Number(($("sbEcho") as HTMLInputElement).value) / 100;

  const burstMs = Number(($("sbBurst") as HTMLInputElement).value);

  const ult = $<HTMLInputElement>("sbUlt").checked;

  const turbo = $<HTMLInputElement>("sbTurbo").checked;

  const savedUlt = $<HTMLInputElement>("chkUltrasonic").checked;

  const savedTurbo = $<HTMLInputElement>("chkTurbo").checked;

  try {

    await backend.setBand(ult);

    await backend.setProfile(turbo);

    let wav: Uint8Array;

    let note = "";

    if (kind === "stego") {

      const cover = $<HTMLTextAreaElement>("sandboxText").value || "STEGO SANDBOX";

      const carrier = await backend.generateCoverWav("rain", 30);

      wav = await backend.embedTextInWavCarrier(carrier, cover, { ttlSecs: 0, duress: false, flash: false, coverText: "" });

      note = "stego rain cloak";

    } else if (kind === "sstv") {

      const rgb: number[] = [];

      for (let y = 0; y < 48; y++) for (let x = 0; x < 48; x++) rgb.push((x * 5) % 256, (y * 5) % 256, ((x + y) * 3) % 256);

      const w = backend.wasmEngine();

      if (!w) throw new Error("WASM engine unavailable in this runtime for SSTV sandbox");

      const pcm = w.encode_rgb_image(rgb, backend.sampleRate()) as Float32Array;

      wav = pcmToWav16(new Float32Array(pcm), backend.sampleRate());

      note = "48x48 scrambled SSTV (analog RX)";

    } else if (kind === "cham") {

      const cover = $<HTMLInputElement>("inpChamCover").value || "Weather: rain, light winds.";

      wav = await backend.exportTextWav($<HTMLTextAreaElement>("sandboxText").value, { ttlSecs: 0, duress: false, flash: false, coverText: cover });

      note = "chameleon dual slot";

    } else {

      wav = await backend.exportTextWav($<HTMLTextAreaElement>("sandboxText").value || "SANDBOX DEMO", { ttlSecs: 0, duress: false, flash: false, coverText: "" });

      note = "encrypted chat";

    }

    status.textContent = `Through channel (${note})…`;

    const { pcm, sr } = wavToPcm(wav);

    const sigRms = 0.3;

    const noiseAmp = sigRms * Math.pow(10, -snrDb / 20);

    const air = new Float32Array(pcm.length + Math.floor(sr * 0.35) + 2048);

    const delay = Math.floor(sr * 0.05);

    sbSeed = 22222 + Math.floor(Math.random() * 100000);

    for (let i = 0; i < pcm.length; i++) {

      let v = pcm[i] * 0.55 + sbNoise(noiseAmp);

      if (echo > 0 && i >= delay) v += pcm[i - delay] * 0.55 * echo;

      air[1024 + i] = Math.max(-1, Math.min(1, v));

    }

    if (burstMs > 0) {

      const start = Math.floor(air.length / 2);

      const n = Math.floor(burstMs / 1000 * sr);

      for (let i = start; i < Math.min(air.length, start + n); i++) air[i] = sbNoise(0.6);

    }

    $("sandboxSstvWrap")?.classList.add("hidden");

    sbBandEnergy(air, sr);

    if ($<HTMLInputElement>("sbAudition").checked) backend.auditionPcm(air);

    const prevAnalog = kind === "sstv";

    if (prevAnalog) await backend.setRxMode("analog");

    const evs = await backend.decodeWavBytesCapture(pcmToWav16(air, sr));

    if (prevAnalog) await backend.setRxMode("digital");

    const msgs = evs.map((e) => {

      const x: any = sonicEventData(e);

      if (typeof x === "string") return x;

      if (x?.text) return kind === "cham" ? (x.is_cover_layer ? `[Cover slot] ${x.text}` : `[Mission slot] ${x.text}`) : x.text;

      if (x?.code) return x.code;

      if (x?.filename) return `[file ${x.filename} ${x.bytes?.length ?? 0}B]`;

      return JSON.stringify(x);

    });

    const fec = evs.reduce((a, e) => a + (((sonicEventData(e) as any)?.fec_repaired as number) || 0), 0);

    let sstvNote = "";

    if (kind === "sstv") {

      try {

        const frame = backend.wasmEngine()?.get_rgb_frame?.() as Uint8Array | number[] | undefined;

        if (frame && frame.length >= 48 * 48 * 3 && Array.from(frame).some((v) => v !== 0)) {

          const sc = $("sandboxSstvCanvas") as HTMLCanvasElement;

          const sctx = sc.getContext("2d")!;

          const img = sctx.createImageData(48, 48);

          for (let i = 0, j = 0; i + 2 < frame.length && j + 3 < img.data.length; i += 3, j += 4) {

            img.data[j] = frame[i]; img.data[j + 1] = frame[i + 1]; img.data[j + 2] = frame[i + 2]; img.data[j + 3] = 255;

          }

          sctx.putImageData(img, 0, 0);

          $("sandboxSstvWrap")?.classList.remove("hidden");

          sstvNote = "Decoded 48\u00d748 SSTV image shown on Node B.";

        } else {

          sstvNote = "SSTV nonce decoded but no scanline image yet \u2014 raise SNR / lower echo.";

        }

      } catch { sstvNote = "SSTV frame unavailable in this runtime."; }

    }

    $("sandboxRx").textContent = [msgs.length ? msgs.join("\n") : "(no authenticated decode \u2014 raise SNR, cut burst/echo, or check band/profile)", sstvNote].filter(Boolean).join("\n");

    $("sandboxFec").textContent = fec > 0 ? `RS-FEC repaired ${fec}B` : "";

    $("sandboxLog").textContent = `${note} · SNR ${snrDb}dB · echo ${Math.round(echo * 100)}% · burst ${burstMs}ms · ${ult ? "ULT" : "AUD"} · ${turbo ? "TURBO" : "ROBUST"} · ${msgs.length} message(s)`;

    status.textContent = msgs.length ? "Decoded on Node B ✓" : "No decode — adjust channel";

    toast(msgs.length ? "Sandbox: decrypted on Node B" : "Sandbox: no authenticated decode", msgs.length ? "ok" : "err");

  } catch (err) {

    status.textContent = `Sandbox error: ${err}`;

    toast(`Sandbox error: ${err}`, "err");

  } finally {

    await backend.setBand(savedUlt);

    await backend.setProfile(savedTurbo);

  }

}

$("btnSandboxSend").onclick = () => void sandboxRun("chat");

$("btnSandboxClear").onclick = () => {

  $("sandboxRx").textContent = "(nothing received yet — press Transmit)";

  $("sandboxSstvWrap")?.classList.add("hidden");

  $("sandboxFec").textContent = "";

  $("sandboxLog").textContent = "—";

};

document.querySelectorAll<HTMLButtonElement>(".preset").forEach((b) => {

  b.onclick = () => {

    const k = b.dataset.preset || "chat";

    if (k === "cham") {

      $<HTMLInputElement>("sbUlt").checked = false;

      $<HTMLInputElement>("sbTurbo").checked = true;

      $<HTMLTextAreaElement>("sandboxText").value = "CLASSIFIED RENDEZVOUS 04:00 NORTH RIDGE";

    } else if (k === "sstv") {

      $<HTMLInputElement>("sbUlt").checked = false;

      $<HTMLInputElement>("sbTurbo").checked = false;

    } else if (k === "stego") {

      $<HTMLTextAreaElement>("sandboxText").value = "STEGO DEAD DROP — RAIN CLOAK";

    } else {

      $<HTMLTextAreaElement>("sandboxText").value = "SANDBOX DEMO — encrypted acoustic link, no microphone required.";

    }

    void sandboxRun(k);

  };

});

for (const [id, val, fmt] of [

  ["sbSnr", "sbSnrVal", (v: string) => `${v} dB`],

  ["sbEcho", "sbEchoVal", (v: string) => `${v}%`],

  ["sbBurst", "sbBurstVal", (v: string) => `${v} ms`],

] as const) {

  const el = document.getElementById(id) as HTMLInputElement | null;

  el?.addEventListener("input", () => {

    const out = document.getElementById(val);

    if (out) out.textContent = fmt(el.value);

  });

}



/* ---------------- STEGO STUDIO ---------------- */

let stegoCarrier: Uint8Array | null = null;

function drawStegoSpectrum(wav: Uint8Array | null): void {

  lastStegoWav = wav;

  const c = $("stegoSpectrum") as HTMLCanvasElement | null;

  if (!c) return;

  const thm = canvasTheme();

  const fit = fitCanvas(c, 640, 90);

  const ctx = fit.ctx;

  const W = fit.w, H = fit.h;

  const padL = 34, padR = 30, topY = 16, baseY = H - 18;

  const plotW = Math.max(10, W - padL - padR);

  const xFor = (hz: number) => padL + (hz / 24000) * plotW;

  ctx.clearRect(0, 0, W, H);

  ctx.fillStyle = thm.bg; ctx.fillRect(0, 0, W, H);

  // stego band highlight first (under bars/labels)

  ctx.fillStyle = thm.violet + "40";

  ctx.fillRect(xFor(17300), topY - 4, Math.max(2, xFor(19900) - xFor(17300)), baseY - topY + 4);

  // gridlines + labels (labels anchored so they never clip)

  ctx.font = "10px ui-monospace, monospace";

  ctx.textAlign = "left";

  const grid = (hz: number, label: string, align: CanvasTextAlign, dy = 12) => {

    const x = xFor(hz);

    ctx.strokeStyle = thm.grid; ctx.lineWidth = 1;

    ctx.beginPath(); ctx.moveTo(x, topY - 4); ctx.lineTo(x, baseY); ctx.stroke();

    ctx.fillStyle = thm.text; ctx.textAlign = align;

    ctx.fillText(label, x, baseY + dy);

  };

  grid(0, "0", "left");

  grid(7000, "7k", "center");

  grid(14200, "14.2k LPF", "right");

  grid(24000, "24k", "right");

  // band label above highlight, right-aligned to band end so it cannot overlap bars

  ctx.fillStyle = thm.violet; ctx.textAlign = "right";

  ctx.fillText("17.3\u201319.9k", xFor(19900), topY - 6);

  ctx.fillStyle = thm.text; ctx.textAlign = "left";

  ctx.fillText("14.2k LPF", Math.min(xFor(14200) + 3, W - 58), topY - 6);

  // baseline

  ctx.strokeStyle = thm.grid;

  ctx.beginPath(); ctx.moveTo(padL, baseY); ctx.lineTo(padL + plotW, baseY); ctx.stroke();

  ctx.textAlign = "left";

  if (!wav) return;

  const { pcm, sr } = wavToPcm(wav);

  const bins = 96, win = 2048;

  const stepHz = 24000 / bins;

  for (let b = 0; b < bins; b++) {

    const hz = (b + 0.5) * stepHz;

    const w = 2 * Math.PI * hz / sr;

    let re = 0, im = 0;

    const start = Math.floor(pcm.length / 2);

    for (let n = 0; n < win && start + n < pcm.length; n++) {

      const s = pcm[start + n];

      re += s * Math.cos(w * n); im -= s * Math.sin(w * n);

    }

    const mag = Math.min(1, Math.sqrt(re * re + im * im) / (win * 0.35));

    const h = Math.max(1, mag * (baseY - topY));

    ctx.fillStyle = hz >= 17300 && hz <= 19900 ? thm.violet : thm.cyan;

    ctx.fillRect(xFor(b * stepHz), baseY - h, Math.max(1, plotW / bins - 1), h);

  }

}

function presetLabel(p: string): string {

  return p === "pad" ? "Ambient Pad" : p === "vinyl" ? "Vinyl Hum" : "Soft Rain";

}

function updateStegoUI(): void {

  const secretEl = $("inpStegoSecret") as HTMLTextAreaElement | null;

  const bytes = secretEl ? new TextEncoder().encode(secretEl.value).length : 0;

  const bc = $("stegoByteCount"); if (bc) bc.textContent = `${bytes} byte${bytes === 1 ? "" : "s"}`;

  const ss = $("stegoSecretStatus");

  if (ss) ss.textContent = bytes === 0 ? "No secret entered yet."

    : !stegoCarrier ? `${bytes} bytes ready \u2014 a procedural carrier will be generated on embed.`

    : `${bytes} bytes ready to embed.`;

  const btn = $("btnEmbedStego") as HTMLButtonElement | null;

  if (btn) btn.disabled = bytes === 0;

  if (!stegoCarrier) {

    const name = $("stegoCarrierName");

    if (name) name.textContent = "No carrier loaded \u2014 generate a cover or drop a .wav.";

  }

}

$("inpStegoSecret")?.addEventListener("input", updateStegoUI);

async function stegoTakeFile(file: File): Promise<void> {

  stegoCarrier = new Uint8Array(await file.arrayBuffer());

  $("stegoCarrierName").textContent = `Loaded: ${file.name}`;

  const url = URL.createObjectURL(new Blob([new Uint8Array(stegoCarrier)], { type: "audio/wav" }));

  ($("audioOrig") as HTMLAudioElement).src = url;

  drawStegoSpectrum(stegoCarrier);

  $("stegoStatus").textContent = `Carrier loaded: ${file.name}`;

  updateStegoUI();

}

/* SonicEvent wire shape: serde externally-tagged {kind, data} in WASM/Tauri JSON. */

function sonicEventData(e: any): any { return (e && typeof e === "object" && "data" in e) ? e.data : e; }

function sonicEventText(e: any): string {

  const d = sonicEventData(e);

  if (!d) return "";

  if (typeof d === "string") return d;

  return d.text || d.code || "";

}

function wireDrop(id: string, inputId: string, onFile: (f: File) => void): void {

  const zone = $(id);

  const input = $<HTMLInputElement>(inputId);

  zone.onclick = () => input.click();

  zone.addEventListener("keydown", (e) => { if (e.key === "Enter" || e.key === " ") input.click(); });

  zone.addEventListener("dragover", (e) => { e.preventDefault(); zone.classList.add("drag"); });

  zone.addEventListener("dragleave", () => zone.classList.remove("drag"));

  zone.addEventListener("drop", (e) => {

    e.preventDefault(); zone.classList.remove("drag");

    const f = e.dataTransfer?.files?.[0];

    if (f) onFile(f);

  });

  input.onchange = () => { const f = input.files?.[0]; if (f) onFile(f); };

}

wireDrop("stegoDrop", "fileStegoCarrier2", (f) => void stegoTakeFile(f));

wireDrop("stegoDropDecode", "fileStegoDecode", (f) => void (async () => {

  try {

    const bytes = new Uint8Array(await f.arrayBuffer());

    const evs = await backend.decodeWavBytesCapture(bytes);

    const txt = evs.map((e) => sonicEventText(e)).filter(Boolean).join("\n");

    $("stegoDecoded").textContent = txt || "(no authenticated payload — wrong key or not a SonicLink stego WAV)";

    drawStegoSpectrum(bytes);

  } catch (err) {

    $("stegoDecoded").textContent = `Decode failed: ${err}`;

  }

})());

$("btnGenCover").onclick = async () => {

  const preset = $<HTMLSelectElement>("selCoverPreset").value;

  const secs = Math.max(5, Math.min(120, Number($<HTMLInputElement>("inpCoverSecs").value) || 30));

  const wav = await backend.generateCoverWav(preset, secs);

  stegoCarrier = wav;

  $("stegoCarrierName").textContent = `Loaded: ${presetLabel(preset)} (${secs}s, ${Math.round(backend.sampleRate() / 1000)} kHz)`;

  ($("audioOrig") as HTMLAudioElement).src = URL.createObjectURL(new Blob([new Uint8Array(wav)], { type: "audio/wav" }));

  drawStegoSpectrum(wav);

  $("stegoStatus").textContent = `Procedural ${preset} cover generated (${(wav.length / 1024).toFixed(0)} KB)`;

  updateStegoUI();

};

$("btnEmbedStego").onclick = async () => {

  try {

    const text = ($("inpStegoSecret") as HTMLTextAreaElement)?.value ?? "";

    if (!text.trim()) {

      $("stegoStatus").textContent = "Enter a secret message first \u2014 type it in 'Secret Message to Embed'.";

      toast("Stego: secret message is empty", "err");

      ($("inpStegoSecret") as HTMLTextAreaElement)?.focus();

      return;

    }

    if (!stegoCarrier) {

      const preset = $<HTMLSelectElement>("selCoverPreset").value;

      const secs = Math.max(5, Math.min(120, Number($<HTMLInputElement>("inpCoverSecs").value) || 30));

      stegoCarrier = await backend.generateCoverWav(preset, secs);

      $("stegoCarrierName").textContent = `Loaded: ${presetLabel(preset)} (${secs}s, ${Math.round(backend.sampleRate() / 1000)} kHz)`;

    }

    const stego = await backend.embedTextInWavCarrier(stegoCarrier, text, currentTxOpts());

    downloadBytes(stego, "soniclink-stego.wav", "audio/wav");

    ($("audioStego") as HTMLAudioElement).src = URL.createObjectURL(new Blob([new Uint8Array(stego)], { type: "audio/wav" }));

    drawStegoSpectrum(stego);

    $("stegoStatus").textContent = "Stego-WAV embedded and downloaded";

    toast("Stego-WAV ready", "ok");

  } catch (err) {

    $("stegoStatus").textContent = `Stego failed: ${err}`;

    toast(`Stego failed: ${err}`, "err");

  }

};

drawStegoSpectrum(null);

updateStegoUI();



/* ---------------- CHAMELEON TAB ---------------- */

$("btnApplyCham").onclick = async () => {

  const on = $<HTMLInputElement>("chkChamEnable").checked;

  const cover = $<HTMLInputElement>("inpChamCover").value;

  const inp = $("txCoverText") as HTMLInputElement;

  inp.value = on ? cover : "";

  $("coverInputWrap").classList.toggle("hidden", !on);

  $("chamStatus").textContent = on ? `Chameleon armed — cover slot: "${cover || "(empty)"}" (needs Cover Key set above)` : "Chameleon off.";

  toast(on ? "Chameleon armed" : "Chameleon off", on ? "ok" : "");

};

$("btnChamSim").onclick = async () => {

  const cover = $<HTMLInputElement>("inpChamCover").value || "Weather: rain, light winds.";

  const secret = $<HTMLTextAreaElement>("sandboxText").value || "RENDEZVOUS 04:00";

  try {

    const wav = await backend.exportTextWav(secret, { ttlSecs: 0, duress: false, flash: false, coverText: cover });

    const evs = await backend.decodeWavBytesCapture(wav);

    const coverHit = evs.find((e) => (sonicEventData(e) as any)?.is_cover_layer);

    $("chamStatus").textContent = coverHit

      ? `Cover-key decode shows: "${sonicEventText(coverHit)}" · Mission decode shows: "${evs.map((e) => sonicEventText(e)).filter(Boolean).join(" / ")}"`

      : "No cover-layer payload decoded with the active keys (set a Cover Key first, then Transmit from Comms).";

  } catch (err) {

    $("chamStatus").textContent = `Chameleon sim failed: ${err}`;

  }

};



/* ---------------- BAND SWEEP BUTTON ---------------- */

document.getElementById("btnSweepProbe")?.addEventListener("click", async () => {

  const v = $("sweepVerdict");

  if (v) v.textContent = "Sweeping 1-20 kHz… keep the device in a quiet room.";

  try {

    await backend.runBandSweepProbe((pts) => drawSweep(pts));

  } catch (err) {

  if (v) v.textContent = "Sweeping 1-20 kHz… keep the device in a quiet room.";

    toast(`Sweep probe failed: ${err}`, "err");

  }

});



