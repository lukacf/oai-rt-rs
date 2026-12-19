// Instant Connect keeps the offer and answer on the same peer until Start.
const byId = id => document.getElementById(id);
const action = byId("action"), camera = byId("camera"), cancel = byId("cancel");
const status = byId("status"), timing = byId("timing"), play = byId("play");
const local = byId("local"), remote = byId("remote");
const unconfirmed = "Connection ended. Final usage is unconfirmed.";
let call = null;

function render(message) {
  const phase = call?.phase ?? "idle";
  const active = phase === "active";
  const sharing = Boolean(call?.camera);
  action.textContent = {
    idle: "Prepare call", preparing: "Preparing…", ready: "Start call",
    connecting: "Connecting…", active: "End call", closing: "Ending…",
  }[phase];
  action.disabled = !["idle", "ready", "active"].includes(phase);
  action.classList.toggle("end", active);
  cancel.hidden = !["preparing", "ready", "connecting"].includes(phase);
  timing.disabled = Boolean(call);
  camera.disabled = !active || call.video?.currentDirection !== "sendonly" || call.switching;
  camera.textContent = sharing ? "Stop sharing" : "Share camera";
  local.hidden = !sharing;
  byId("placeholder").hidden = sharing;
  for (const [id, label, on] of [["mic", "Mic", Boolean(call?.mic)], ["cam", "Camera", sharing]]) {
    byId(id).textContent = label + (on ? " on" : " off");
    byId(id).dataset.active = String(on);
  }
  if (message) status.textContent = message;
}

function stopMedia(c) {
  c.mic?.stop();
  c.camera?.stop();
  c.mic = c.camera = null;
  local.srcObject = null;
  remote.srcObject = null;
  play.hidden = true;
}

function release(c, message) {
  if (call !== c) return;
  call = null;
  clearTimeout(c.timer);
  c.controller.abort();
  stopMedia(c);
  c.peer.close();
  render(message);
}

function end(c, reason = "") {
  if (!c || call !== c || c.phase === "closing") return;
  if (!c.sessionId || c.channel.readyState !== "open") {
    release(c, reason || (c.phase === "connecting" ? unconfirmed : "Preparation cancelled."));
    return;
  }
  c.phase = "closing";
  c.reason = reason;
  clearTimeout(c.timer);
  stopMedia(c);
  render("Waiting for final usage…");
  c.timer = setTimeout(() => release(c, unconfirmed), 10000);
  try {
    c.channel.send(JSON.stringify({ type: "session.close" }));
  } catch {
    release(c, unconfirmed);
  }
}

function append(id, text) {
  const pane = byId(id);
  const atBottom = pane.scrollHeight - pane.clientHeight - pane.scrollTop < 30;
  pane.textContent = (pane.textContent + text).slice(-16000);
  if (atBottom) pane.scrollTop = pane.scrollHeight;
}

function ready(c) {
  if (call !== c || c.phase !== "connecting" || !c.micReady || !c.sessionId) return;
  clearTimeout(c.timer);
  c.phase = "active";
  render(c.video?.currentDirection === "sendonly"
    ? "Connected. Speak whenever you’re ready." : "Connected by voice. H.264 video is unavailable.");
}

function onMessage(c, data) {
  if (call !== c) return;
  let event;
  try { event = JSON.parse(data); } catch { return end(c, "Invalid session event."); }
  switch (event?.type) {
    case "session.started": {
      const session = event.session;
      if (typeof session?.id !== "string" || !session.id || session.model !== "gpt-live-1.2" ||
          (c.sessionId && session.id !== c.sessionId)) return release(c, unconfirmed);
      c.sessionId = session.id;
      ready(c);
      break;
    }
    case "session.input_transcript.delta":
    case "session.output_transcript.delta":
      if (typeof event.delta === "string") {
        append(event.type.startsWith("session.input") ? "input" : "output", event.delta);
      }
      break;
    case "session.closed":
      if (!c.sessionId || event.session?.id !== c.sessionId || event.session.model !== "gpt-live-1.2" ||
          !Number.isFinite(event.usage?.seconds) || event.usage.seconds < 0) {
        return release(c, unconfirmed);
      }
      release(c, (c.reason || "Call ended.") + " Final usage was " + event.usage.seconds + " s.");
      break;
    case "error":
      end(c, "OpenAI rejected a request. Check the session settings.");
      break;
  }
}

async function playAudio(c) {
  try {
    await remote.play();
    if (call === c) play.hidden = true;
  } catch {
    if (call === c && c.phase !== "closing") play.hidden = false;
  }
}

async function prepare() {
  if (!window.RTCPeerConnection || !navigator.mediaDevices?.getUserMedia) {
    render("Voice calls require a WebRTC browser on localhost or HTTPS.");
    return;
  }
  const peer = new RTCPeerConnection();
  const c = call = {
    peer, channel: peer.createDataChannel("oai-events"), phase: "preparing",
    controller: new AbortController(), audio: peer.addTransceiver("audio"),
  };
  byId("input").textContent = byId("output").textContent = "";
  render("Preparing a private WebRTC connection…");
  c.timer = setTimeout(() => release(c, "Preparation timed out. Try again."), 30000);
  c.channel.onmessage = event => onMessage(c, event.data);
  c.channel.onclose = c.channel.onerror = () => release(c, unconfirmed);
  peer.onconnectionstatechange = () => {
    if (peer.connectionState === "failed") release(c, unconfirmed);
  };
  peer.ontrack = ({ track }) => {
    if (call !== c || c.phase === "closing" || track.kind !== "audio") return;
    remote.srcObject = new MediaStream([track]);
    playAudio(c);
  };
  try {
    const codecs = RTCRtpSender.getCapabilities?.("video")?.codecs ?? [];
    if (codecs.some(codec => codec.mimeType.toLowerCase() === "video/h264")) {
      c.video = peer.addTransceiver("video", { direction: "sendonly" });
    }
    await peer.setLocalDescription(await peer.createOffer());
    if (call !== c) return;
    if (peer.iceGatheringState !== "complete") {
      await new Promise(resolve => {
        peer.onicegatheringstatechange = () => {
          if (peer.iceGatheringState === "complete") resolve();
        };
        c.controller.signal.addEventListener("abort", resolve, { once: true });
      });
    }
    if (call !== c) return;
    const response = await fetch("/live/prepare", {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ sdp: peer.localDescription.sdp, speech_eagerness: timing.value }),
      signal: c.controller.signal, cache: "no-store",
    });
    if (!response.ok) throw new Error();
    const { sdp } = await response.json();
    if (call !== c) return;
    if (!sdp) throw new Error();
    clearTimeout(c.timer);
    c.answer = { type: "answer", sdp };
    c.phase = "ready";
    render("Ready. Start the call to activate audio and request microphone access.");
  } catch {
    release(c, "Couldn’t prepare the call. Check the server and try again.");
  }
}

async function start(c) {
  c.phase = "connecting";
  render("Connecting and waiting for microphone access…");
  c.timer = setTimeout(() => end(c, "Startup timed out. Prepare a new call."), 25000);
  try {
    // No HTTP round trip here. Audio stays live even during assistant speech.
    const microphone = navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: true } });
    const attach = microphone.then(async stream => {
      const [track] = stream.getAudioTracks();
      if (call !== c || c.phase !== "connecting") return track.stop();
      c.mic = track;
      track.onended = () => end(c, "Microphone disconnected.");
      await c.audio.sender.replaceTrack(track);
    });
    await Promise.all([attach, c.peer.setRemoteDescription(c.answer)]);
    c.micReady = true;
    ready(c);
  } catch {
    end(c, "Couldn’t start. Check microphone access and prepare a new call.");
  }
}

async function toggleCamera(c) {
  if (!c || call !== c || c.phase !== "active" || c.switching) return;
  c.switching = true;
  render();
  try {
    if (c.camera) {
      c.camera.stop();
      c.camera = null;
      local.srcObject = null;
      await c.video.sender.replaceTrack(null);
    } else {
      const stream = await navigator.mediaDevices.getUserMedia({ video: true });
      const [track] = stream.getVideoTracks();
      if (call !== c || c.phase !== "active") return track.stop();
      c.camera = track;
      await c.video.sender.replaceTrack(track);
      if (call !== c || c.phase !== "active") return track.stop();
      if (track.readyState !== "live") throw new Error();
      track.onended = () => { if (c.camera === track) toggleCamera(c); };
      local.srcObject = stream;
    }
    if (call !== c || c.phase !== "active") return;
    c.channel.send(JSON.stringify({
      type: "session.thinking.append", event_id: crypto.randomUUID(), delegation_id: null,
      content: c.camera ? "Camera sharing started. Use new frames for the current view."
                        : "Camera sharing stopped. Earlier images are history.",
    }));
    render(c.camera ? "Sharing your camera. Voice is still on." : "Camera off. You can keep talking.");
  } catch {
    if (call !== c || c.phase !== "active") return;
    c.camera?.stop();
    c.camera = null;
    local.srcObject = null;
    render("Camera unavailable. You can keep talking.");
  } finally {
    c.switching = false;
    if (call === c) render();
  }
}

action.onclick = () => {
  if (!call) prepare();
  else if (call.phase === "ready") start(call);
  else if (call.phase === "active") end(call);
};
cancel.onclick = () => end(call);
camera.onclick = () => toggleCamera(call);
play.onclick = () => playAudio(call);
window.addEventListener("pagehide", () => {
  if (!call) return;
  const c = call;
  end(c);
  release(c, unconfirmed);
});
