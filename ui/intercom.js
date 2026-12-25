(() => {
const listen = $("#listen"), speak = $("#speak"), siren = $("#alarm"), alarmBtn = $("#localTest");
const settings = $("#audioSettings");
const check = $("#checkAudio");
settings.onclick = () => $("#setup").click();
const status = $("#audioStatus"), meter = $("#level"), volume = $("#volume");
let active, local, gain;
const SIREN = 30;                // seconds, as in the V380 app
async function request(action, token, body, signal, mode) {
  const headers = {"X-V380Viewer":"audio"};
  if (mode) headers["X-V380Viewer-Mode"] = mode;
  if (token) headers["X-Talk-Token"] = token;
  const response = await fetch("/api/audio/"+action, {
    method:"POST", headers, body, signal, keepalive:action==="stop"
  });
  if (!response.ok) {
    const result = await response.json();
    const error = Error(result.error || "Audio request failed.");
    error.codeName = result.code;
    throw error;
  }
  return response;
}
function endSession(message="Audio off") {
  const session = active;
  active = null;
  if (session) {
    session.controller.abort();
    clearTimeout(session.timer);
    clearInterval(session.interval);
    $("#sirenLeft").hidden = true;
    session.stream?.getTracks().forEach(t => t.stop());
    session.context?.close().catch(()=>{});
    if (session.token) request("stop",session.token).catch(()=>{});
    session.button.setAttribute("aria-pressed","false");
    (session.button.querySelector("b") || session.button).textContent = session.name;
  }
  gain = null;
  meter.value = 0;
  settings.hidden = true;
  status.textContent = message;
}
function report(s,e) {
  if (s !== active) return;
  if (e.codeName==="lan_password") {
    endSession(e.message);
    settings.hidden = false;
    return;
  }
  const results = (e.message || "").split(". ").map(item=>item.replace(/\.$/,""));
  if (results.some(item=>/^ONVIF \d+:/.test(item)) &&
      results.every(item=>/^(Selected stream|Alternate stream|ONVIF \d+): no (speaker track|audio tracks)$/.test(item))) {
    endSession("ONVIF connected. None of the "+results.length+
      " streams offers a speaker channel.");
    return;
  }
  if (/speaker track|ONVIF|talkback|no audio tracks|speaker format|audio login/i.test(e.message)) {
    endSession("Camera speaker unavailable. " + e.message +
      " Check ONVIF in V380 Pro and the camera login. If the speaker is app-only, use V380 Pro.");
    settings.hidden = false;
    return;
  }
  endSession(e.name==="NotAllowedError" ? "Microphone blocked. Allow microphone access for v380 Viewer." :
    e.name==="NotFoundError" ? "No microphone found." : e.message || "Audio connection lost.");
}
check.onclick = async () => {
  if (active?.button===check) return endSession();
  endSession();
  stopLocal();
  const s = active = {button:check,controller:new AbortController(),name:"Check speaker"};
  check.textContent = "Cancel check";
  status.textContent = "Checking the camera speaker without playing sound…";
  try {
    const data = await (await request("check",null,null,s.controller.signal)).json();
    if (active===s) endSession(data.v380 ? "Camera speaker ready over your local network. No sound was sent." :
      "Speaker channel advertised ("+data.codec+"). No sound was sent.");
  } catch(e) { report(s,e); }
};
function showLevel(samples) {
  let peak = 0;
  for (const v of samples) peak = Math.max(peak,Math.abs(v));
  meter.value = peak/32768;
}
function send(s,samples) {
  if (s!==active) return;
  showLevel(samples);
  if (s.queue.length >= 4) s.queue.shift();
  s.queue.push(samples);
  if (s.sending) return;
  s.sending = true;
  (async () => {
    while (s===active && s.queue.length) {
      await request("send",s.token,s.queue.shift(),s.controller.signal);
      if (s===active) {
        const message = s.button===speak ? "Sending microphone audio" : "Sending camera siren";
        const label = message + " · " + s.codec;
        if (status.textContent!==label) status.textContent = label;
      }
    }
  })().catch(e=>report(s,e)).finally(()=>s.sending=false);
}
async function receive(s) {
  const ctx = s.context;
  gain = ctx.createGain();
  gain.gain.value = volume.value/100;
  gain.connect(ctx.destination);
  const response = await request("listen",null,null,s.controller.signal);
  const reader = response.body.getReader();
  let start = 0, leftover;
  while (s===active) {
    const {value,done} = await reader.read();
    if (done) throw Error("Camera audio ended. Check RTSP audio settings.");
    if (s!==active) return;
    const bytes = new Uint8Array(value.length+(leftover===undefined ? 0 : 1));
    if (leftover!==undefined) bytes[0]=leftover;
    bytes.set(value,bytes.length-value.length);
    leftover = bytes.length%2 ? bytes[bytes.length-1] : undefined;
    const samples = new Int16Array(bytes.buffer,0,Math.floor(bytes.length/2));
    if (!samples.length) continue;
    status.textContent = "Listening to camera";
    showLevel(samples);
    const buffer = ctx.createBuffer(1,samples.length,8000);
    const channel = buffer.getChannelData(0);
    for (let i=0;i<samples.length;i++) channel[i] = samples[i]/32768;
    if (start>ctx.currentTime+.6) continue;
    const source = ctx.createBufferSource();
    source.buffer = buffer;
    source.connect(gain);
    if (start<ctx.currentTime) start = ctx.currentTime+.07;
    source.start(start);
    start += buffer.duration;
  }
}
volume.oninput = () => {
  $("#volumeValue").textContent = volume.value+"%";
  if (gain) gain.gain.value = volume.value/100;
  if (local) local.gain.gain.value = volume.value/300;
};
async function connect(button) {
  if (active?.button === button) return endSession();
  endSession();
  stopLocal();
  const s = active = {button, name:button.querySelector("b").textContent,
    controller:new AbortController(),queue:[]};
  button.setAttribute("aria-pressed","true");
  button.querySelector("b").textContent = "Stop";
  status.textContent = button===listen ? "Connecting camera audio…" : "Checking camera speaker…";
  try {
    if (button===speak && (!window.isSecureContext || !navigator.mediaDevices?.getUserMedia))
      throw Error("The microphone is unavailable on this device.");
    if (button!==siren) {
      s.context = new AudioContext();
      await s.context.resume();
      if (s!==active) return;
    }
    if (button===listen) return await receive(s);
    async function startSpeaker() {
      status.textContent = "Connecting camera speaker…";
      const result = await (await request("start",null,null,undefined,button===siren ? "alarm" : "speak")).json();
      if (s!==active) { await request("stop",result.token); return false; }
      s.token = result.token;
      s.codec = result.codec;
      return true;
    }
    if (button===siren) {
      if (!await startSpeaker()) return;
      let phase=0;
      const ends = Date.now()+SIREN*1000, left = $("#sirenLeft"), seconds = left.querySelector("b");
      let count = 0;
      const pulse = () => {
        if (s!==active) return;
        if (Date.now()>=ends) return endSession("Camera siren ended");
        const data = new Int16Array(640);
        for (let i=0;i<data.length;i++) {
          phase += Math.PI*2*(count%10<5 ? 740 : 990)/8000;
          data[i] = 11500*Math.sin(phase);
        }
        send(s,data);
        count++;
        seconds.textContent = Math.max(0,Math.ceil((ends-Date.now())/1000))+"s";
        left.hidden = false;
      };
      s.interval = setInterval(pulse,80);
      pulse();
      return;
    }
    // Check support before asking for permission. Do not reserve the camera's
    // short-lived talk session while the permission prompt is open.
    await request("check",null,null,s.controller.signal);
    if (s!==active) return;
    status.textContent = "Allow microphone access";
    s.timer = setTimeout(()=>{if (s===active) endSession("Microphone request timed out. Tap Speak again.");},45000);
    const module = await fetch("/mic.js",{signal:s.controller.signal});
    if (!module.ok) throw Error("Microphone processor unavailable. Restart v380 Viewer.");
    const moduleURL = URL.createObjectURL(await module.blob());
    try { await s.context.audioWorklet.addModule(moduleURL); }
    finally { URL.revokeObjectURL(moduleURL); }
    if (s!==active) return;
    const stream = await navigator.mediaDevices.getUserMedia({audio:{
      echoCancellation:true,noiseSuppression:true,channelCount:1
    }});
    if (s!==active) { stream.getTracks().forEach(t=>t.stop()); return; }
    s.stream = stream;
    clearTimeout(s.timer);
    stream.getAudioTracks()[0].onended = ()=>{if (s===active) endSession("Microphone disconnected");};
    if (!await startSpeaker()) return;
    const node = new AudioWorkletNode(s.context,"mic-frames");
    node.onprocessorerror = ()=>{if (s===active) endSession("Microphone processor stopped. Tap Speak again.");};
    node.port.onmessage = event=>send(s,event.data);
    s.context.createMediaStreamSource(stream).connect(node);
    node.connect(s.context.destination); // worklet outputs silence
    s.timer = setTimeout(()=>{if (s===active) endSession("45-second talk limit reached. Tap Speak again.");},45000);
  } catch(e) { report(s,e); }
}
for (const button of [listen,speak,siren]) button.onclick = ()=>connect(button);
$("#audioMore").onclick = () => {
  const tools = $("#audioTools");
  tools.hidden = !tools.hidden;
  $("#audioMore").setAttribute("aria-expanded",!tools.hidden);
  if (tools.hidden) stopLocal();
};
function stopLocal() {
  if (!local) return;
  clearTimeout(local.timer);
  local.ctx.close().catch(()=>{});
  local = null;
  alarmBtn.setAttribute("aria-pressed","false");
  alarmBtn.querySelector("b").textContent = "Local test";
  status.textContent = "Local alarm off";
}
alarmBtn.onclick = async () => {
  if (local) return stopLocal();
  endSession();
  try {
    const ctx = new AudioContext();
    const tone = ctx.createOscillator(), level = ctx.createGain();
    local = {ctx,gain:level};
    level.gain.value = volume.value/300;
    tone.type = "triangle";
    for (let n=0;n<10;n++) tone.frequency.setValueAtTime(n%2 ? 990 : 740,ctx.currentTime+n*.4);
    tone.connect(level).connect(ctx.destination);
    tone.start();
    tone.stop(ctx.currentTime+4);
    alarmBtn.setAttribute("aria-pressed","true");
    alarmBtn.querySelector("b").textContent = "Stop";
    status.textContent = volume.value==="0" ? "Local alarm muted · raise volume" : "Alarm on this device";
    local.timer = setTimeout(stopLocal,4000);
    await ctx.resume();
  } catch { stopLocal(); status.textContent = "Browser audio unavailable."; }
};
function shutdown(){endSession();stopLocal();}
window.addEventListener("pagehide",shutdown);
document.addEventListener("camera-changed",shutdown);
document.addEventListener("visibilitychange",()=>{ if (document.hidden) shutdown(); });
document.addEventListener("keydown",e=>{if (e.key==="Escape") shutdown();});
window.addEventListener("hashchange",shutdown);
for (const id of ["#settingsBtn","#setup"]) $(id).addEventListener("click",shutdown,true);
})();
