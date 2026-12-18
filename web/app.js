// Black Mesa UI. Plain JS, no build step. Talks to the local server at the same origin.
"use strict";

const $ = (s) => document.querySelector(s);
const $$ = (s) => [...document.querySelectorAll(s)];
const state = {
  models: [],
  settings: {},
  remote: false,
  messages: JSON.parse(localStorage.getItem("bm_chat") || "[]"),
  busy: false,
  voiceInstalled: false,
};

// ---------- helpers ----------
async function api(path, opts = {}) {
  const r = await fetch(path, {
    ...opts,
    headers: opts.body && !(opts.body instanceof Blob) ? { "Content-Type": "application/json" } : undefined,
    body: opts.body && !(opts.body instanceof Blob) ? JSON.stringify(opts.body) : opts.body,
  });
  const text = await r.text();
  let data; try { data = JSON.parse(text); } catch { data = text; }
  if (!r.ok) throw new Error(typeof data === "string" ? data : JSON.stringify(data));
  return data;
}
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
function toast(msg, ms = 4000) {
  const t = $("#toast"); t.textContent = msg; t.classList.remove("hidden");
  clearTimeout(toast._t); toast._t = setTimeout(() => t.classList.add("hidden"), ms);
}
function md(src) {
  // Small, safe markdown: code blocks, inline code, bold, italics, paragraphs.
  const parts = String(src).split(/```/);
  return parts.map((p, i) => {
    if (i % 2) return `<pre><code>${esc(p.replace(/^[\w+-]*\n/, ""))}</code></pre>`;
    return esc(p)
      .replace(/`([^`\n]+)`/g, "<code>$1</code>")
      .replace(/\*\*([^*\n]+)\*\*/g, "<strong>$1</strong>")
      .replace(/(^|[^*])\*([^*\n]+)\*/g, "$1<em>$2</em>")
      .split(/\n{2,}/).map((para) => para.trim() ? `<p>${para.replace(/\n/g, "<br>")}</p>` : "").join("");
  }).join("");
}
function plain(s) {
  return String(s).replace(/```[\s\S]*?```/g, " (code) ").replace(/[*_`#>]/g, "").replace(/\[(.*?)\]\(.*?\)/g, "$1");
}

// ---------- tabs ----------
function show(view) {
  $$("#tabs button").forEach((b) => b.classList.toggle("on", b.dataset.view === view));
  $$(".view").forEach((v) => v.classList.toggle("on", v.id === `view-${view}`));
  if (view === "memory") loadMemory();
  if (view === "reminders") loadReminders();
  if (view === "settings") loadSettingsView();
}
$$("#tabs button").forEach((b) => b.addEventListener("click", () => show(b.dataset.view)));

// ---------- status + models ----------
async function refreshStatus() {
  try {
    const s = await api("/api/status");
    state.remote = s.remote;
    state.voiceInstalled = s.voice_installed;
    $("#providers").innerHTML = s.providers.map((p) =>
      `<span class="${p.online ? "on" : ""}" title="${p.online ? `${p.models} model(s)` : "Not running"}">${esc(p.name)}</span>`).join("");
    $("#provider-detail").innerHTML = s.providers.map((p) =>
      `<div>${p.online ? "🟢" : "⚪"} <strong>${esc(p.name)}</strong>: ${p.online ? `${p.models} model(s) available` : "not running"}</div>`).join("");
    $("#about").textContent = `Black Mesa ${s.version}`;
    $("#pilot-remote").classList.toggle("hidden", !s.remote);
    $("#pilot-start").disabled = s.remote;
    $("#lan-card").classList.toggle("hidden", s.remote);
  } catch { /* server restarting */ }
}

async function loadModels() {
  const { models } = await api("/api/models");
  state.models = models;
  const fill = (sel, chosen) => {
    sel.innerHTML = models.length
      ? models.map((m) => `<option value="${esc(m.id)}">${esc(m.name)} · ${esc(m.provider)}</option>`).join("")
      : `<option value="">No models found: start Ollama or Magnitude and install one</option>`;
    if (chosen && models.some((m) => m.id === chosen)) sel.value = chosen;
  };
  fill($("#model"), state.settings.default_model);
  fill($("#pilot-model"), state.settings.pilot_model || state.settings.default_model);
}
$("#model").addEventListener("change", () => api("/api/settings", { method: "POST", body: { default_model: $("#model").value } }));
$("#refresh-models").addEventListener("click", async () => { await loadModels(); await refreshStatus(); toast(`${state.models.length} model(s) found`, 2000); });

// ---------- chat ----------
function saveChat() { localStorage.setItem("bm_chat", JSON.stringify(state.messages.slice(-200))); }
function msgEl(role, html) {
  const d = document.createElement("div");
  d.className = `msg ${role}`;
  d.innerHTML = `<div class="who">${role === "user" ? "You" : ""}</div><div class="body">${html}</div>`;
  $("#messages").appendChild(d);
  return d.querySelector(".body");
}
function renderChat() {
  $$("#messages .msg").forEach((m) => m.remove());
  $("#empty").classList.toggle("hidden", state.messages.length > 0);
  for (const m of state.messages) {
    const b = msgEl(m.role, md(m.content));
    (m.tools || []).forEach((t) => b.insertAdjacentHTML("afterbegin", `<div class="tool">${esc(t)}</div>`));
  }
  scrollDown();
}
function scrollDown() { const m = $("#messages"); m.scrollTop = m.scrollHeight; }

async function sendChat(text) {
  text = text.trim();
  if (!text || state.busy) return;
  const pilot = text.match(/^(?:ok(?:ay)?,?\s+)?pilot(?:\s+mode)?[\s,.:!-]+(.+)/i);
  if (pilot) { startPilotFromChat(pilot[1]); return; }
  const model = $("#model").value;
  if (!model) { toast("No model selected. Start Ollama or Magnitude and install a model."); return; }

  state.busy = true; $("#send").disabled = true;
  state.messages.push({ role: "user", content: text });
  saveChat(); renderChat();
  const body = msgEl("assistant", `<span class="thinking cursor">Thinking</span>`);
  scrollDown();
  let reply = ""; const tools = []; let thinking = false;

  try {
    const r = await fetch("/api/chat", {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ model, messages: state.messages.slice(-30) }),
    });
    const reader = r.body.getReader(); const dec = new TextDecoder(); let buf = "";
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      let i;
      while ((i = buf.indexOf("\n\n")) >= 0) {
        const chunk = buf.slice(0, i); buf = buf.slice(i + 2);
        const line = chunk.split("\n").find((l) => l.startsWith("data:"));
        if (!line) continue;
        const ev = JSON.parse(line.slice(5));
        if (ev.type === "token") { reply += ev.text; thinking = false; }
        else if (ev.type === "think") { thinking = true; }
        else if (ev.type === "tool") { tools.push(`${ev.name === "remember" ? "🧠" : ev.name === "set_reminder" ? "⏰" : "🔧"} ${ev.result}`); }
        else if (ev.type === "error") { reply += `\n\n<span class="err">${ev.message}</span>`; }
        body.innerHTML = tools.map((t) => `<div class="tool">${esc(t)}</div>`).join("") +
          (reply ? `<div class="cursor">${md(reply)}</div>` : `<span class="thinking cursor">${thinking ? "Reasoning" : "Thinking"}</span>`);
        scrollDown();
      }
    }
  } catch (e) {
    reply += `\n\nCould not reach Black Mesa: ${e.message}`;
  }
  body.innerHTML = tools.map((t) => `<div class="tool">${esc(t)}</div>`).join("") + md(reply || "(no reply)");
  state.messages.push({ role: "assistant", content: reply, tools });
  saveChat();
  state.busy = false; $("#send").disabled = false;
  if (state.settings.tts && reply) speak(reply);
}

$("#composer").addEventListener("submit", (e) => { e.preventDefault(); const t = $("#input").value; $("#input").value = ""; autosize(); sendChat(t); });
$("#input").addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); $("#composer").requestSubmit(); }
});
function autosize() { const t = $("#input"); t.style.height = "auto"; t.style.height = Math.min(t.scrollHeight, 200) + "px"; }
$("#input").addEventListener("input", autosize);
$("#new-chat").addEventListener("click", () => { state.messages = []; saveChat(); renderChat(); stopSpeaking(); });
$$(".chip").forEach((c) => c.addEventListener("click", () => sendChat(c.textContent)));

// ---------- speaking ----------
function voices() { return speechSynthesis.getVoices(); }
// Natural voice: the PC renders speech with Kokoro (or Voice Studio) and the phone plays it.
let currentAudio = null;
async function speak(text) {
  stopSpeaking();
  try {
    const r = await fetch("/api/tts", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ text: plain(text).slice(0, 2000) }) });
    if (r.ok) {
      const url = URL.createObjectURL(await r.blob());
      currentAudio = new Audio(url);
      currentAudio.onended = () => URL.revokeObjectURL(url);
      await currentAudio.play();
      return;
    }
  } catch (_) {}
  speakBrowser(text);
}
function stopSpeaking() {
  if (currentAudio) { currentAudio.pause(); currentAudio = null; }
  if ("speechSynthesis" in window) speechSynthesis.cancel();
}
function speakBrowser(text) {
  if (!("speechSynthesis" in window)) return;
  speechSynthesis.cancel();
  const u = new SpeechSynthesisUtterance(plain(text).slice(0, 1500));
  const v = voices().find((x) => x.name === state.settings.voice_name);
  if (v) u.voice = v;
  speechSynthesis.speak(u);
}
function fillVoices() {
  const sel = $("#voice-name");
  const vs = voices();
  sel.innerHTML = `<option value="">System default</option>` + vs.map((v) => `<option>${esc(v.name)}</option>`).join("");
  sel.value = state.settings.voice_name || "";
}
if ("speechSynthesis" in window) speechSynthesis.onvoiceschanged = fillVoices;

// ---------- listening (push to talk) ----------
let rec = null, chunks = [];
async function toggleMic() {
  const mic = $("#mic");
  if (rec && rec.state === "recording") { rec.stop(); return; }
  if (!state.voiceInstalled) { toast("Install the voice pack first: Settings → Voice."); show("settings"); return; }
  if (!navigator.mediaDevices?.getUserMedia) {
    toast("This browser blocks the microphone on plain http. Use your keyboard's mic button instead.", 6000); return;
  }
  try {
    stopSpeaking();
    const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
    chunks = [];
    rec = new MediaRecorder(stream);
    rec.ondataavailable = (e) => e.data.size && chunks.push(e.data);
    rec.onstop = async () => {
      stream.getTracks().forEach((t) => t.stop());
      mic.classList.remove("rec"); mic.classList.add("busy");
      try {
        const wav = await toWav16k(new Blob(chunks, { type: rec.mimeType }));
        const { text } = await api("/api/voice/transcribe", { method: "POST", body: wav });
        if (text) sendChat(text); else toast("I didn't catch that.");
      } catch (e) { toast(`Voice: ${e.message}`); }
      mic.classList.remove("busy");
    };
    rec.start();
    mic.classList.add("rec");
  } catch (e) { toast(`Microphone: ${e.message}`); }
}
$("#mic").addEventListener("click", toggleMic);
document.addEventListener("keydown", (e) => { if (e.ctrlKey && e.code === "Space") { e.preventDefault(); toggleMic(); } });

async function toWav16k(blob) {
  const ctx = new AudioContext();
  const audio = await ctx.decodeAudioData(await blob.arrayBuffer());
  ctx.close();
  const off = new OfflineAudioContext(1, Math.max(1, Math.ceil(audio.duration * 16000)), 16000);
  const src = off.createBufferSource(); src.buffer = audio; src.connect(off.destination); src.start();
  const pcm = (await off.startRendering()).getChannelData(0);
  const buf = new ArrayBuffer(44 + pcm.length * 2); const v = new DataView(buf);
  const str = (o, s) => [...s].forEach((c, i) => v.setUint8(o + i, c.charCodeAt(0)));
  str(0, "RIFF"); v.setUint32(4, 36 + pcm.length * 2, true); str(8, "WAVEfmt ");
  v.setUint32(16, 16, true); v.setUint16(20, 1, true); v.setUint16(22, 1, true);
  v.setUint32(24, 16000, true); v.setUint32(28, 32000, true); v.setUint16(32, 2, true); v.setUint16(34, 16, true);
  str(36, "data"); v.setUint32(40, pcm.length * 2, true);
  for (let i = 0; i < pcm.length; i++) v.setInt16(44 + i * 2, Math.max(-1, Math.min(1, pcm[i])) * 0x7fff, true);
  return new Blob([buf], { type: "audio/wav" });
}

// ---------- pilot ----------
function pilotLog(html, cls = "") {
  const li = document.createElement("li"); li.className = cls; li.innerHTML = html;
  $("#pilot-log").appendChild(li); li.scrollIntoView({ block: "nearest" });
}
async function startPilot(goal) {
  if (state.remote) { toast("Pilot only runs from the PC itself."); return; }
  const model = $("#pilot-model").value;
  if (!model) { toast("Pick a model for Pilot."); return; }
  $("#pilot-log").innerHTML = "";
  try { await api("/api/pilot/start", { method: "POST", body: { goal, model, auto: $("#pilot-auto").checked } }); }
  catch (e) { toast(e.message); }
}
function startPilotFromChat(goal) { show("pilot"); $("#pilot-goal").value = goal; startPilot(goal); }
$("#pilot-start").addEventListener("click", () => { const g = $("#pilot-goal").value.trim(); if (g) startPilot(g); else toast("Tell Pilot what to do."); });
$("#pilot-stop").addEventListener("click", () => api("/api/pilot/stop", { method: "POST", body: {} }));
$("#pilot-yes").addEventListener("click", () => { $("#pilot-approve").classList.add("hidden"); api("/api/pilot/approve", { method: "POST", body: { ok: true } }); });
$("#pilot-no").addEventListener("click", () => { $("#pilot-approve").classList.add("hidden"); api("/api/pilot/approve", { method: "POST", body: { ok: false } }); });

let lastStep = null;
function describe(s) {
  if (s.action === "type") return `type “${esc(s.text)}”`;
  if (s.action === "key") return `press ${esc(s.keys)}`;
  if (/click/.test(s.action)) return `${s.action.replace("_", " ")} at ${Math.round(s.x)}, ${Math.round(s.y)}`;
  return esc(s.action);
}
function onPilot(ev) {
  switch (ev.event) {
    case "started": pilotLog(`<strong>Started:</strong> ${esc(ev.goal)}`); $("#pilot-start").disabled = true; break;
    case "thinking": break;
    case "step": lastStep = ev; pilotLog(`<span class="what">${describe(ev)}</span><br>${esc(ev.thought)}`, "act"); break;
    case "note": pilotLog(`<span class="muted">${esc(ev.text)}</span>`); break;
    case "approve": {
      const box = $("#pilot-approve");
      box.classList.toggle("risky", !!ev.risky);
      $("#pilot-approve-text").innerHTML = `<strong>${ev.risky ? "⚠ This step may send, buy, delete or install something." : "Next step:"}</strong><br>` +
        `<span class="what">${lastStep ? describe(lastStep) : ""}</span><br><span class="muted">${esc(lastStep?.thought)}</span>`;
      box.classList.remove("hidden");
      if (state.remote) $("#pilot-yes").disabled = true;
      break;
    }
    default: // finished / stopped / error
      $("#pilot-approve").classList.add("hidden");
      $("#pilot-start").disabled = state.remote;
      pilotLog(`<strong>${ev.event === "finished" ? "Done" : ev.event === "error" ? "Problem" : "Stopped"}:</strong> ${esc(ev.summary)}`, ev.event === "error" ? "bad" : "end");
      if (state.settings.tts && ev.summary) speak(ev.summary);
  }
}

// ---------- memory ----------
async function loadMemory() {
  const list = await api("/api/memory");
  $("#memory-list").innerHTML = list.length ? list.slice().reverse().map((m) =>
    `<li><span class="grow">${esc(m.text)}</span><button class="x" data-id="${esc(m.id)}" title="Forget">×</button></li>`).join("")
    : `<li class="none">Nothing remembered yet.</li>`;
  $$("#memory-list .x").forEach((b) => b.addEventListener("click", () => api(`/api/memory/${b.dataset.id}`, { method: "DELETE" }).then(loadMemory)));
}
$("#memory-form").addEventListener("submit", async (e) => {
  e.preventDefault(); const t = $("#memory-text").value.trim(); if (!t) return;
  await api("/api/memory", { method: "POST", body: { text: t } }); $("#memory-text").value = ""; loadMemory();
});

// ---------- reminders ----------
function fmtWhen(iso) {
  const d = new Date(iso);
  return d.toLocaleString([], { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
}
async function loadReminders() {
  const list = await api("/api/reminders");
  $("#reminder-list").innerHTML = list.length ? list.map((r) =>
    `<li class="${r.fired ? "done" : ""}"><span class="when">${esc(fmtWhen(r.due))}</span><span class="grow">${esc(r.text)}</span>` +
    `<button class="x" data-id="${esc(r.id)}" title="Delete">×</button></li>`).join("")
    : `<li class="none">No reminders.</li>`;
  $$("#reminder-list .x").forEach((b) => b.addEventListener("click", () => api(`/api/reminders/${b.dataset.id}`, { method: "DELETE" }).then(loadReminders)));
}
$("#reminder-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const text = $("#reminder-text").value.trim(), when = $("#reminder-when").value;
  if (!text || !when) { toast("Add what and when."); return; }
  try { await api("/api/reminders", { method: "POST", body: { text, when } }); $("#reminder-text").value = ""; loadReminders(); }
  catch (err) { toast(err.message); }
});

// ---------- settings ----------
async function loadSettings() { state.settings = await api("/api/settings"); }
async function loadSettingsView() {
  await refreshStatus();
  $("#tts").checked = !!state.settings.tts;
  $("#system-prompt").value = state.settings.system_prompt || "";
  fillVoices();
  const vs = $("#voice-state");
  vs.textContent = state.voiceInstalled ? "Voice pack installed" : "Not installed";
  vs.classList.toggle("ok", state.voiceInstalled);
  $("#voice-install").classList.toggle("hidden", state.voiceInstalled || state.remote);
  if (!state.remote) {
    const lan = await api("/api/lan");
    renderLan(lan);
  }
}
function renderLan(lan) {
  $("#lan-on").checked = lan.enabled;
  $("#lan-details").classList.toggle("hidden", !lan.enabled);
  $("#lan-url").textContent = lan.url || "No network found";
  $("#lan-qr").innerHTML = lan.qr_svg || "";
}
$("#tts").addEventListener("change", async () => { state.settings.tts = $("#tts").checked; await api("/api/settings", { method: "POST", body: { tts: state.settings.tts } }); });
$("#voice-name").addEventListener("change", async () => { state.settings.voice_name = $("#voice-name").value || null; await api("/api/settings", { method: "POST", body: { voice_name: state.settings.voice_name } }); });
$("#voice-test").addEventListener("click", () => speak("Hello. I'm Black Mesa, running on your own computer."));
$("#voice-install").addEventListener("click", async () => {
  $("#voice-install").disabled = true; $("#voice-progress").classList.remove("hidden");
  try { await api("/api/voice/install", { method: "POST", body: {} }); } catch (e) { toast(e.message); }
});
$("#save-prompt").addEventListener("click", async () => {
  await api("/api/settings", { method: "POST", body: { system_prompt: $("#system-prompt").value } });
  state.settings.system_prompt = $("#system-prompt").value; $("#saved").textContent = "Saved"; setTimeout(() => ($("#saved").textContent = ""), 2000);
});
$("#lan-on").addEventListener("change", async () => {
  try { renderLan(await api("/api/lan", { method: "POST", body: { enabled: $("#lan-on").checked } })); }
  catch (e) { toast(e.message, 7000); $("#lan-on").checked = false; }
});
$("#lan-newkey").addEventListener("click", async () => renderLan(await api("/api/lan", { method: "POST", body: { enabled: true, new_key: true } })));
$("#lan-copy").addEventListener("click", () => navigator.clipboard?.writeText($("#lan-url").textContent).then(() => toast("Link copied", 1500)));

// ---------- live events ----------
function listen() {
  const es = new EventSource("/api/events");
  es.onmessage = (m) => {
    const ev = JSON.parse(m.data);
    if (ev.type === "pilot") onPilot(ev);
    else if (ev.type === "reminder") { toast(`⏰ ${ev.text}`, 15000); speak(`Reminder: ${ev.text}`); }
    else if (ev.type === "reminders_changed" && $("#view-reminders").classList.contains("on")) loadReminders();
    else if (ev.type === "memory_changed" && $("#view-memory").classList.contains("on")) loadMemory();
    else if (ev.type === "voice_install") {
      if (ev.error) { toast(`Voice pack: ${ev.error}`, 8000); $("#voice-install").disabled = false; return; }
      $("#voice-progress div").style.width = `${ev.percent}%`;
      $("#voice-state").textContent = ev.done ? "Voice pack installed" : `${ev.label}: ${ev.percent}%`;
      if (ev.done) { state.voiceInstalled = true; $("#voice-progress").classList.add("hidden"); $("#voice-install").classList.add("hidden"); $("#voice-state").classList.add("ok"); toast("Voice ready. Click the mic or press Ctrl+Space."); }
    }
  };
  es.onerror = () => { es.close(); setTimeout(listen, 3000); };
}

// ---------- start ----------
(async function init() {
  renderChat();
  try { await loadSettings(); } catch {}
  await refreshStatus();
  try { await loadModels(); } catch (e) { toast(e.message); }
  listen();
  setInterval(refreshStatus, 15000);
  $("#input").focus();
})();
