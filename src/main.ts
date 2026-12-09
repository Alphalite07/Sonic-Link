import QRCode from "qrcode";
import jsQR from "jsqr";
import {
  CalibrationReport,
  FLAG_DURESS,
  FLAG_FLASH,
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

const txRgbCtx = $<HTMLCanvasElement>("txRgbCanvas").getContext("2d")!;
const rxRgbCtx = $<HTMLCanvasElement>("rxRgbCanvas").getContext("2d")!;
const txDrawCanvas = $<HTMLCanvasElement>("txDrawCanvas");
const txDrawCtx = txDrawCanvas.getContext("2d")!;
const rxDrawCanvas = $<HTMLCanvasElement>("rxDrawCanvas");
const rxDrawCtx = rxDrawCanvas.getContext("2d")!;
const wfCanvas = $<HTMLCanvasElement>("waterfallCanvas");
const wfCtx = wfCanvas.getContext("2d")!;

const PALETTE = [
  "#00f0a0",
  "#00c2ff",
  "#ff4769",
  "#ffe600",
  "#c77dff",
  "#ff8800",
  "#ffffff",
  "#05080b",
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
wfOff.height = wfCanvas.height - 24;
const wfOffCtx = wfOff.getContext("2d")!;
wfOffCtx.fillStyle = "#03060a";
wfOffCtx.fillRect(0, 0, wfOff.width, wfOff.height);

function heatColor(v: number): string {
  const c = Math.max(0, Math.min(1, v));
  if (c < 0.2) return `rgb(4, ${Math.round(12 + c * 200)}, ${Math.round(24 + c * 320)})`;
  if (c < 0.55) return `rgb(0, ${Math.round(110 + (c - 0.2) * 350)}, 255)`;
  if (c < 0.85)
    return `rgb(${Math.round((c - 0.55) * 300)}, 240, ${Math.round(255 - (c - 0.55) * 400)})`;
  return `rgb(255, ${Math.round(230 - (c - 0.85) * 300)}, 40)`;
}

function drawTelemetry(t: RxTelemetry) {
  $("telState").textContent = `RX: ${t.state}`;
  $("telSnr").textContent = t.snr_db > 0 ? `SNR: +${t.snr_db.toFixed(1)} dB` : "SNR: -- dB";
  const endHz = t.band_start_hz + (t.bins.length - 1) * t.band_step_hz;
  $("telBand").textContent = `${Math.round(t.band_start_hz)}–${Math.round(endHz)} Hz`;

  $("rxLed").classList.toggle("locked", t.state !== "IDLE");

  const n = Math.max(1, t.bins.length);
  const w = wfCanvas.width;
  const specH = 24;
  const barW = w / n;

  wfOffCtx.drawImage(wfOff, 0, 2);
  for (let i = 0; i < n; i++) {
    const val = t.bins[i] ?? 0;
    const active = t.active_slots.includes(i);
    wfOffCtx.fillStyle = active ? "#ffe600" : heatColor(val);
    wfOffCtx.fillRect(i * barW, 0, Math.ceil(barW), 2);
  }

  wfCtx.fillStyle = "#03060a";
  wfCtx.fillRect(0, 0, w, specH);
  for (let i = 0; i < n; i++) {
    const val = t.bins[i] ?? 0;
    const active = t.active_slots.includes(i);
    const bh = Math.max(1, val * (specH - 3));
    wfCtx.fillStyle = active ? "#ffe600" : "#00f0a0";
    wfCtx.fillRect(i * barW + 1, specH - bh, Math.max(2, barW - 2), bh);
  }
  wfCtx.drawImage(wfOff, 0, specH);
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
    sp.className = `pill ${b.cls ?? ""}`;
    sp.textContent = b.text;
    right.appendChild(sp);
  }

  if (ackSeq && ackSeq > 0) {
    const ackBtn = document.createElement("button");
    ackBtn.className = "mini";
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
    eb.className = "mini primary";
    eb.textContent = extraBtn.label;
    eb.onclick = extraBtn.onClick;
    right.appendChild(eb);
  }

  let ttlLabel: HTMLElement | null = null;
  let ttlBar: HTMLElement | null = null;
  if (ttlSecs > 0) {
    ttlLabel = document.createElement("span");
    ttlLabel.className = "pill amber";
    ttlLabel.textContent = `BURN ${ttlSecs}s`;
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
      item.label.textContent = `BURN ${Math.ceil(rem / 1000)}s`;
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
  if (isDuress) badges.push({ text: "⚠ SILENT DURESS", cls: "red" });
  if (isFlash) badges.push({ text: "FLASH", cls: "amber" });
  if (ev.is_cover_layer) badges.push({ text: "CHAMELEON COVER", cls: "cyan" });
  if (ev.forward_secret) badges.push({ text: `RATCHET #${ev.seq}`, cls: "green" });
  if (ev.fec_repaired > 0) badges.push({ text: `RS REPAIRED ${ev.fec_repaired}B`, cls: "amber" });
  if (ev.snr_db > 0) badges.push({ text: `+${ev.snr_db.toFixed(1)}dB`, cls: "" });

  const cls = isDuress ? "duress" : ev.is_cover_layer ? "cover" : isFlash ? "flash" : "";
  appendRxCard(`[${ts}] FROM ${ev.callsign || "UNIT"}`, badges, ev.text, cls, ev.ttl_secs, ev.seq);
  missionLogEntries.push({ ts, kind: "TEXT", meta: ev.callsign, body: ev.text });
  resetDeadMan();
  maybeAutoAck(ev.seq);

  if (
    $<HTMLInputElement>("chkRelay").checked &&
    !ev.is_cover_layer &&
    !ev.text.includes("[RELAYED BY")
  ) {
    const myCs = $<HTMLInputElement>("inpCallsign").value || "RELAY";
    const relayed = `${ev.text}\n[RELAYED BY ${myCs} from ${ev.callsign}]`;
    setTimeout(() => {
      backend
        .sendTextTactical(relayed, {
          ttlSecs: ev.ttl_secs,
          duress: isDuress,
          flash: isFlash,
          coverText: "",
        })
        .catch(() => {});
    }, 550 + Math.random() * 350);
  }
  refreshAudit();
}

function handleDecodedBeacon(ev: SonicBeaconEvent) {
  const ts = new Date().toLocaleTimeString();
  const isDuress = (ev.flags & FLAG_DURESS) !== 0;
  const badges: { text: string; cls?: string }[] = [
    { text: "BREVITY BEACON", cls: "amber" },
    { text: `SEQ #${ev.seq}`, cls: "green" },
  ];
  if (isDuress) badges.push({ text: "⚠ DURESS", cls: "red" });
  appendRxCard(
    `[${ts}] FLASH FROM ${ev.callsign || "UNIT"}`,
    badges,
    `>> ${ev.code} <<`,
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
    { text: "FILE DROP", cls: "cyan" },
    { text: `${ev.bytes.length} B`, cls: "" },
    { text: `SHA256:${ev.sha256_short}`, cls: "green" },
  ];
  if (ev.fec_repaired > 0) badges.push({ text: `RS ${ev.fec_repaired}B`, cls: "amber" });

  appendRxCard(
    `[${ts}] FILE FROM ${ev.callsign || "UNIT"}`,
    badges,
    `File: ${ev.filename} (${ev.bytes.length} bytes)`,
    "cover",
    ev.ttl_secs,
    ev.seq,
    {
      label: "Download File",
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
    { text: "GRID PIN", cls: "amber" },
    { text: `SEQ #${ev.seq}`, cls: "green" },
  ];
  if (isDuress) badges.push({ text: "⚠ DURESS", cls: "red" });

  appendRxCard(
    `[${ts}] GRID FROM ${ev.callsign || "UNIT"}`,
    badges,
    `LABEL: ${ev.label || "WAYPOINT"}\nCOORDS: ${coords}\nALT: ${ev.alt_m.toFixed(1)} m`,
    isDuress ? "duress" : "flash",
    ev.ttl_secs,
    ev.seq,
    {
      label: "Copy Coords",
      onClick: () => navigator.clipboard.writeText(coords),
    }
  );
  maybeAutoAck(ev.seq);
  refreshAudit();
}

function handleDeliveryAck(ev: SonicAckEvent) {
  const ts = new Date().toLocaleTimeString();
  appendRxCard(
    `[${ts}] RECEIPT FROM ${ev.from_callsign}`,
    [{ text: `✓ CONFIRMED #${ev.acked_seq}`, cls: "green" }],
    `Delivery verified by ${ev.from_callsign} for packet SEQ #${ev.acked_seq}.`,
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
    const imgData = rxRgbCtx.createImageData(48, 48);
    for (let i = 0, j = 0; i < rgb.length; i += 3, j += 4) {
      imgData.data[j] = rgb[i];
      imgData.data[j + 1] = rgb[i + 1];
      imgData.data[j + 2] = rgb[i + 2];
      imgData.data[j + 3] = 255;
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
    $("telRatchet").textContent = `RATCHET: ${audit.ratchet_enabled ? "ON" : "OFF"} • TX #${audit.tx_seq}`;
    $("telSyncHz").textContent = `KEYED SYNC: ${audit.keyed_sync_hz.map((f) => `${Math.round(f)}Hz`).join(" / ")}`;
    $("auditDump").textContent = JSON.stringify(audit, null, 2);
  } catch {
    // ignore before init
  }
}

backend.init().then(() => {
  $("runtimeSub").textContent =
    (isTauri() ? "[NATIVE CPAL] " : "[OFFLINE WASM PWA] ") +
    "XChaCha20-Poly1305 • Dynamic Per-Symbol FHSS • Forward-Secret Ratchet • RS(255,223)";
  refreshAudit();
});

/* ---------------- TABS, MIC, STOP, PANIC ZEROIZE ---------------- */
document.querySelectorAll<HTMLButtonElement>(".tab").forEach((btn) => {
  btn.onclick = async () => {
    const tab = btn.dataset.tab!;
    document.querySelectorAll(".tab").forEach((b) => b.classList.remove("active"));
    btn.classList.add("active");
    ["digital", "rgb", "draw", "audit"].forEach((t) =>
      $(`panel-${t}`).classList.toggle("hidden", t !== tab)
    );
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
    $("btnMic").className = micOn ? "danger" : "primary";
  } catch (err) {
    micOn = false;
    $("btnMic").textContent = "Start Receiver";
    $("btnMic").className = "primary";
    $("micBadge").textContent = "Mic Error";
    alert(`Mic error: ${err}`);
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
    $("btnMic").className = "primary";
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
  const fp = await backend.panicZeroize();
  $<HTMLInputElement>("inpPass").value = "";
  $<HTMLInputElement>("inpCoverPass").value = "";
  $<HTMLTextAreaElement>("txText").value = "";
  $<HTMLInputElement>("txCoverText").value = "";
  $("pskDisplay").classList.add("hidden");
  $("pskDisplay").textContent = "";
  $("coverBadge").textContent = "COVER: OFF";
  $("coverInputWrap").classList.add("hidden");
  $("acousticPeerBanner").classList.add("hidden");
  $("keyFp").textContent = `WIPED (${fp})`;
  $("keyFp").className = "badge red";
  $("rxFeed").innerHTML = `<div class="empty-feed">[PANIC ZEROIZE EXECUTED] All keys, ratchets, and logs wiped from RAM.</div>`;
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

/* ---------------- KEY VAULT, CHAMELEON, X25519 QR & AUDIO PAIRING ---------------- */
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
  const fp = await backend.setPassphrase(passphrase, "SONICLINK-VAULT-V2");
  $("keyFp").textContent = `KEY: ${fp}`;
  $("keyFp").className = "badge green";
  $("pskDisplay").classList.add("hidden");
  refreshAudit();
};

$("btnGenPsk").onclick = async () => {
  const hexKey = await backend.generatePsk();
  $("keyFp").textContent = "KEY: PSK-256";
  $("keyFp").className = "badge green";
  $("pskDisplay").textContent = `256-bit PSK: ${hexKey}`;
  $("pskDisplay").classList.remove("hidden");
  refreshAudit();
};

$("btnImportPsk").onclick = async () => {
  try {
    const fp = await backend.importPsk($<HTMLInputElement>("inpPass").value);
    $("keyFp").textContent = `KEY: ${fp}`;
    $("keyFp").className = "badge green";
    refreshAudit();
  } catch (err) {
    alert(String(err));
  }
};

$("btnToggleCover").onclick = () => {
  $("coverDrawer").classList.toggle("hidden");
};

$("btnSetCover").onclick = async () => {
  const coverPass = $<HTMLInputElement>("inpCoverPass").value;
  const res = await backend.setCoverPassphrase(coverPass, "SONICLINK-VAULT-V2");
  const armed = res !== "CLEARED";
  $("coverBadge").textContent = armed ? `COVER: ${res}` : "COVER: OFF";
  $("coverBadge").className = armed ? "badge cyan" : "badge";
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
    stopQrCamera();
    $("keyFp").textContent = `ECDH: ${fp}`;
    $("keyFp").className = "badge green";
    $("qrStatus").textContent = `PAIRED! Verify both devices show SAS: ${fp}`;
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
  $("txTextStatus").textContent = `Transmitted (${metric}${isTauri() ? "B" : "s burst"})`;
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
    alert("Geolocation API unavailable on this device.");
    return;
  }
  navigator.geolocation.getCurrentPosition(
    (pos) => {
      $<HTMLInputElement>("inpLat").value = pos.coords.latitude.toFixed(6);
      $<HTMLInputElement>("inpLon").value = pos.coords.longitude.toFixed(6);
    },
    (err) => alert(`GPS error: ${err.message}`)
  );
};

$("btnSendGrid").onclick = async () => {
  const lat = parseFloat($<HTMLInputElement>("inpLat").value);
  const lon = parseFloat($<HTMLInputElement>("inpLon").value);
  if (Number.isNaN(lat) || Number.isNaN(lon)) {
    alert("Enter valid decimal Latitude and Longitude.");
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
    alert(`Stego-WAV failed: ${err}`);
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
    alert(`WAV decode error: ${err}`);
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
    alert(String(err));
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
    alert(`Probe error: ${err}`);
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
  $("deadManBadge").textContent = `IDLE WIPE: ${mm}:${ss}`;
  $("deadManBadge").className = deadManRemaining <= 15 ? "badge red" : "badge warn";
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
        `[ARCHIVED ${entry.ts}] ${entry.meta}`,
        [{ text: "SEALED LOG", cls: "cyan" }],
        entry.body,
        "cover",
        0
      );
    }
    $("txTextStatus").textContent = `Opened ${parsed.entries.length} archived entries`;
  } catch (err) {
    alert(`Cannot open .soniclog: ${err}`);
  } finally {
    (e.target as HTMLInputElement).value = "";
  }
};

$("btnClearTerm").onclick = () => {
  burnTimers.length = 0;
  missionLogEntries.length = 0;
  $("rxFeed").innerHTML = `<div class="empty-feed">Terminal scrubbed. Listening...</div>`;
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
  const imgData = rxRgbCtx.createImageData(48, 48);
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
  const rgba = txRgbCtx.getImageData(0, 0, 48, 48).data;
  const rgb: number[] = [];
  for (let i = 0; i < rgba.length; i += 4) {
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
  ctx.strokeStyle = "rgba(0, 194, 255, 0.24)";
  ctx.fillStyle = "rgba(0, 240, 160, 0.55)";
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
  drawHistory.push(txDrawCtx.getImageData(0, 0, 256, 256));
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
  box.innerHTML = `<div class="empty-feed">Running AEGIS Crypto + DSP + Stego-WAV diagnostics...</div>`;
  const report = await backend.runSelfDiagnostics();
  box.innerHTML = "";
  const hdr = document.createElement("div");
  hdr.className = `msg-card ${report.all_passed ? "" : "err"}`;
  hdr.innerHTML = `<div class="msg-head"><b>${
    report.all_passed ? "ALL AEGIS SUBSYSTEMS VERIFIED" : "DIAGNOSTIC FAILURE"
  }</b><span class="pill green">TURBO: ${Math.round(report.turbo_bps)} bps</span></div>`;
  box.appendChild(hdr);

  for (const item of report.items) {
    const row = document.createElement("div");
    row.className = `msg-card ${item.passed ? "" : "err"}`;
    row.innerHTML = `<div class="msg-head"><span>${item.name}</span><span class="pill ${
      item.passed ? "green" : "red"
    }">${item.passed ? "PASS" : "FAIL"}</span></div><pre class="msg-body">${item.detail}</pre>`;
    box.appendChild(row);
  }
};
