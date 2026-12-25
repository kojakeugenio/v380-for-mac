// Additional controls for the live viewer. Motion history stays in this tab.
(() => {
const dialog = $("#features"), body = $("#featureBody");
let cleanup, generation = 0;
function clear() {
  generation++;
  cleanup?.();
  cleanup = null;
  body.replaceChildren();
}
function panel(title, html) {
  clear();
  $("#featureTitle").textContent = title;
  body.innerHTML = html;
  if (!dialog.open) dialog.showModal();
  dialog.scrollTop = 0;
  return generation;
}
function note(text) {
  const p = document.createElement("p");
  p.className = "note";
  p.textContent = text;
  body.append(p);
  return p;
}
$("#dismiss").onclick = () => dialog.close();
// The close event can arrive after another panel has already opened.
dialog.onclose = () => { if (!dialog.open) clear(); };
const focusView = $("#focusView"), controls = $("#controls"), toggleControls = $("#ptzLink");
focusView.onclick = () => {
  const focused = document.body.classList.toggle("focusView");
  focusView.setAttribute("aria-pressed",focused);
  if (focused) stop();
};
toggleControls.onclick = () => {
  const expanded = controls.classList.toggle("expanded");
  toggleControls.setAttribute("aria-expanded",expanded);
  if (!expanded) { stop(); return; }
  const target = matchMedia("(max-width:720px)").matches ? $("#ptzCard") : controls;
  target.scrollIntoView({block:"start", behavior:matchMedia("(prefers-reduced-motion: reduce)").matches ? "instant" : "smooth"});
};
$("#home").onclick = () => {
  const id = panel("PTZ home", '<p class="note">Use the camera&rsquo;s home position as a reference point. This does not recalibrate the motors.</p>');
  if (!ptzReady) return note("Connect a camera with ONVIF pan and tilt controls first.");
  const result = note("Your camera must support ONVIF home commands.");
  for (const save of [false,true]) {
    const b = document.createElement("button");
    b.textContent = save ? "Set current view as home" : "Move camera to home";
    b.onclick = async () => {
      if (save && !confirm("Replace the camera’s home position with this view?")) return;
      body.querySelectorAll("button").forEach(btn => btn.disabled = true);
      try {
        await api("/api/ptz/home",{save});
        result.textContent = save ? "Home position saved." : "Home command sent.";
      } catch(e) { result.textContent = e.message; }
      if (id === generation) body.querySelectorAll("button").forEach(btn => btn.disabled = false);
    };
    body.append(b);
  }
};
async function lighting(mode) {
  const id = panel("Day / night", '<p class="note">Checking the camera&rsquo;s infrared filter…</p>');
  try {
    const data = await api("/api/day-night",mode ? {mode} : undefined);
    if (id !== generation) return;
    body.replaceChildren();
    note("Switch the camera’s infrared filter. This affects all viewers.");
    for (const value of data.modes) {
      const b = document.createElement("button");
      b.textContent = {ON:"Day",OFF:"Night",AUTO:"Automatic"}[value];
      b.classList.toggle("selected",data.mode === value);
      b.onclick = () => lighting(value);
      body.append(b);
    }
  } catch(e) { if (id === generation) body.textContent = e.message; }
}
$("#light").onclick = () => lighting();

const defaults = {brightness:100,contrast:100,saturation:100,mirror:false,invert:false};
let settings = {...defaults};
try { Object.assign(settings,JSON.parse(localStorage.getItem("cam-image"))); } catch {}
let tracking = false, alarm = false, sensitivity = 50;
let target = [50,50], lastMotion = 0;

// Zoom happens on this screen: the picture is enlarged, the camera keeps still.
const MAX_ZOOM = 8, video = $("#video");
let zoom = 1, panX = 0, panY = 0;
const limit = (v,size,scale) => Math.max(-size*(scale-1)/2,Math.min(size*(scale-1)/2,v));
/** Zoom while keeping the spot under (x, y) in place. Defaults to the middle. */
function zoomTo(next,x,y) {
  const box = video.getBoundingClientRect();
  const px = x===undefined ? 0 : x-box.left-box.width/2, py = y===undefined ? 0 : y-box.top-box.height/2;
  next = Math.max(1,Math.min(MAX_ZOOM,next));
  if (next < 1.02) next = 1;
  panX = limit(px-(px-panX)*next/zoom,box.width,next);
  panY = limit(py-(py-panY)*next/zoom,box.height,next);
  zoom = next;
  render();
}
$("#zoomReset").onclick = () => zoomTo(1);
document.addEventListener("lens",() => { previous = null; zoomTo(1); });
let zoomFrame;
function endZoom() {
  cancelAnimationFrame(zoomFrame);
  document.querySelectorAll("[data-zoom]").forEach(b => b.classList.remove("held"));
}
for (const button of document.querySelectorAll("[data-zoom]")) {
  const way = +button.dataset.zoom;
  button.addEventListener("pointerdown",e => {
    if (e.button) return;
    button.setPointerCapture(e.pointerId);
    button.classList.add("held");
    zoomTo(zoom*(way>0 ? 1.2 : 1/1.2));
    let last = performance.now();
    const began = last;
    const step = now => {
      if (now-began > 250) zoomTo(zoom*Math.exp(way*(now-last)/900));
      last = now;
      zoomFrame = requestAnimationFrame(step);
    };
    zoomFrame = requestAnimationFrame(step);
  });
  for (const type of ["pointerup","pointercancel","lostpointercapture"]) button.addEventListener(type,endZoom);
  button.addEventListener("keydown",e => {
    if (e.key==="Enter" || e.key===" ") { e.preventDefault(); zoomTo(zoom*(way>0 ? 1.4 : 1/1.4)); }
  });
}
window.addEventListener("blur",endZoom);
video.addEventListener("wheel",e => {
  if (!live || !hasFrame) return;
  if (zoom===1 && e.deltaY>0) return;      // let the page scroll
  e.preventDefault();
  zoomTo(zoom*Math.exp(-Math.max(-120,Math.min(120,e.deltaY))/300),e.clientX,e.clientY);
},{passive:false});
const fingers = new Map();
let spread = 0;
const gap = () => { const [a,b] = [...fingers.values()]; return Math.hypot(a.x-b.x,a.y-b.y); };
video.addEventListener("pointerdown",e => {
  if (e.button || e.target.closest("button")) return;
  fingers.set(e.pointerId,{x:e.clientX,y:e.clientY});
  if (fingers.size===2) spread = gap();
  if (zoom>1 || fingers.size===2) video.setPointerCapture(e.pointerId);
  video.classList.add("dragging");
});
video.addEventListener("pointermove",e => {
  const was = fingers.get(e.pointerId);
  if (!was) return;
  fingers.set(e.pointerId,{x:e.clientX,y:e.clientY});
  const share = fingers.size;
  panX += (e.clientX-was.x)/share;
  panY += (e.clientY-was.y)/share;
  if (share===2) {
    const now = gap(), [a,b] = [...fingers.values()];
    zoomTo(zoom*now/(spread || now),(a.x+b.x)/2,(a.y+b.y)/2);
    spread = now;
  } else zoomTo(zoom);
});
for (const type of ["pointerup","pointercancel"]) video.addEventListener(type,e => {
  fingers.delete(e.pointerId);
  if (!fingers.size) video.classList.remove("dragging");
});
video.addEventListener("dblclick",e => {
  if (live && hasFrame && !e.target.closest("button")) zoomTo(zoom>1 ? 1 : 2.5,e.clientX,e.clientY);
});
document.addEventListener("keydown",e => {
  if (document.body.dataset.page!=="live" || $("dialog[open]") || /INPUT|SELECT/.test(e.target.tagName) || e.ctrlKey || e.metaKey) return;
  if (e.key==="+" || e.key==="=") zoomTo(zoom*1.4);
  else if (e.key==="-") zoomTo(zoom/1.4);
  else if (e.key==="0") zoomTo(1);
});
new ResizeObserver(() => zoomTo(zoom)).observe(video);
function render() {
  const {brightness,contrast,saturation,mirror,invert} = settings;
  const filter = 'brightness('+brightness+'%) contrast('+contrast+'%) saturate('+saturation+'%)';
  const x = (mirror ? -1 : 1)*(invert ? -1 : 1), y = invert ? -1 : 1;
  const following = tracking && Date.now()-lastMotion < 3500;
  const scale = following ? Math.max(1.65,zoom) : zoom;
  const w = video.clientWidth, h = video.clientHeight;
  const left = following ? limit(x*(50-target[0])/100*w*scale,w,scale) : panX;
  const top = following ? limit(y*(50-target[1])/100*h*scale,h,scale) : panY;
  video.classList.toggle("zoomed",zoom>1);
  video.classList.toggle("following",following);
  $("#zoomReset").hidden = zoom===1 || !live;
  $("#zoomLevel").textContent = zoom.toFixed(1)+"×";
  for (const node of [img,$("#lensView")]) {
    node.style.filter = filter;
    node.style.transform = 'translate('+left+'px,'+top+'px) scale('+x*scale+','+y*scale+')';
  }
  if ($("#preview")) {
    $("#preview").style.filter = filter;
    $("#preview").style.transform = 'scale('+x+','+y+')';
  }
  $("#invert").setAttribute("aria-pressed",!!invert);
  $("#track").setAttribute("aria-pressed",tracking || alarm);
  const badge = $("#monitor");
  badge.hidden = !live || (!alarm && !tracking);
  badge.textContent = Date.now()-lastMotion < 1500 ? "Motion detected" :
    [alarm && "Alarm on",tracking && "Tracking"].filter(Boolean).join(" · ");
}
function saveImage() {
  try { localStorage.setItem("cam-image",JSON.stringify(settings)); } catch {}
  render();
}
$("#invert").onclick = () => { settings.invert = !settings.invert; saveImage(); };
function adjust() {
  panel("Image settings",'<p class="note">Changes apply to this browser. Recordings and snapshots keep the original picture.</p>');
  if (live && hasFrame) {
    const canvas = document.createElement("canvas");
    canvas.id = "preview";
    canvas.width = 480;
    const {width,height} = shownPicture();
    canvas.height = Math.round(480*height/width) || 270;
    body.prepend(canvas);
    const draw = () => canvas.getContext("2d").drawImage(shownPicture().node,0,0,canvas.width,canvas.height);
    draw();
    const timer = setInterval(draw,250);
    cleanup = () => clearInterval(timer);
  }
  for (const key of ["brightness","contrast","saturation"]) {
    const label = document.createElement("label");
    label.innerHTML = '<span></span><input type="range" min="0" max="200">';
    const slider = label.lastChild;
    slider.value = settings[key];
    slider.oninput = () => {
      settings[key] = +slider.value;
      label.firstChild.textContent = key[0].toUpperCase()+key.slice(1)+" · "+slider.value+"%";
      saveImage();
    };
    body.append(label);
    slider.oninput();
  }
  const options = document.createElement("div");
  options.className = "options";
  options.innerHTML = '<label><input type="checkbox"> Mirror horizontally</label><button>Reset image</button>';
  body.append(options);
  const check = options.querySelector("input");
  check.checked = settings.mirror;
  check.onchange = () => { settings.mirror = check.checked; saveImage(); };
  options.querySelector("button").onclick = () => { settings = {...defaults}; saveImage(); adjust(); };
}
$("#adjust").onclick = adjust;

const history = window.motionHistory = [], sample = document.createElement("canvas");
sample.width = 160; sample.height = 90;
const ctx = sample.getContext("2d",{willReadFrequently:true});
let previous, audio, lastAlert = 0, lastEvent = 0;
function chime() {
  if (!audio) return;
  const tone = audio.createOscillator(), volume = audio.createGain();
  tone.frequency.value = 780;
  volume.gain.value = .15;
  volume.gain.exponentialRampToValueAtTime(.001,audio.currentTime+.45);
  tone.connect(volume).connect(audio.destination);
  tone.start(); tone.stop(audio.currentTime+.45);
}
function motionOptions() {
  panel("Motion alerts",'<label><input type="checkbox" id="sound"> Sound an alarm on this device</label>'+
    '<label><input type="checkbox" id="follow"> Follow motion with digital zoom</label>'+
    '<label>Sensitivity<input type="range" min="1" max="100" id="sensitivity"></label>');
  note("Keep this tab visible. Changes in light or camera movement can trigger alerts. Tracking crops the live view without moving the camera.");
  $("#sound").checked = alarm;
  $("#follow").checked = tracking;
  $("#sensitivity").value = sensitivity;
  $("#sensitivity").oninput = e => sensitivity = +e.target.value;
  $("#sound").onchange = async e => {
    alarm = e.target.checked;
    if (alarm) {
      try {
        audio ||= new AudioContext();
        await audio.resume();
        chime();
      } catch {
        alarm = false;
        e.target.checked = false;
        note("Audio is unavailable in this browser.");
      }
    }
    render();
  };
  $("#follow").onchange = e => { tracking = e.target.checked; render(); };
}
$("#track").onclick = motionOptions;
setInterval(() => {
  if (!live || !hasFrame || !(tracking || alarm) || document.hidden) {
    previous = null;
    if (lastMotion || !$("#monitor").hidden) { lastMotion = 0; render(); }
    return;
  }
  ctx.drawImage(shownPicture().node,0,0,160,90);
  const pixels = ctx.getImageData(0,0,160,90).data;
  let count = 0, sx = 0, sy = 0;
  if (previous) {
    for (let i=0;i<pixels.length;i+=4) {
      if (Math.abs(pixels[i+1]-previous[i+1]) < 50-sensitivity*.32) continue;
      count++;
      sx += (i/4)%160;
      sy += Math.floor(i/640);
    }
  }
  previous = pixels;
  const now = Date.now(), area = count/144;
  if (area > 4.1-sensitivity*.039 && area < 70) {
    lastMotion = now;
    target = [sx/count/1.6,sy/count/.9];
    if (now-lastEvent > 5000) {
      history.unshift({image:sample.toDataURL("image/jpeg"),area:area.toFixed(1),time:new Date().toLocaleTimeString("en-US")});
      if (history.length>30) history.pop();
      lastEvent = now;
    }
    if (alarm && now-lastAlert>8000) { chime(); lastAlert = now; }
  }
  render();
},300);
render();

// ---------- cameras ----------
const coverKey = id => "cam-cover-"+id;
function keepCover() {
  if (!live || !hasFrame || !current) return;
  try {
    const c = document.createElement("canvas");
    c.width = 192; c.height = 108;
    c.getContext("2d").drawImage(shownPicture().node,0,0,192,108);
    localStorage.setItem(coverKey(current.id),c.toDataURL("image/jpeg",.7));
  } catch {}
}
async function cameras() {
  keepCover();
  const id = panel("Cameras","");
  try {
    const {cameras:list,server} = await api("/api/cameras"), v380 = server==="v380";
    if (id!==generation) return;
    if (v380) $("#featureTitle").textContent = "Cameras on V380";
    for (const camera of list) {
      const row = document.createElement("div"), pick = document.createElement("button");
      row.className = "cameraRow";
      const cover = localStorage.getItem(coverKey(camera.cover || camera.id));
      const picture = document.createElement(cover ? "img" : "div"), text = document.createElement("span"), small = document.createElement("small");
      picture.className = "cover";
      if (cover) { picture.src = cover; picture.alt = ""; }
      text.textContent = camera.name;
      small.textContent = v380 ? camera.ip+(camera.old ? " · Older model" : "")+(camera.active ? " · Viewing now" : "") : camera.active ? "Viewing now" : camera.ip || "Custom address";
      text.append(small);
      pick.append(picture,text);
      pick.classList.toggle("selected",camera.active);
      pick.onclick = async () => {
        if (camera.active) return dialog.close();
        if (recording && !confirm("Switching cameras stops the recording. Continue?")) return;
        try {
          await api("/api/cameras/select",{id:camera.id});
          dialog.close();
          current = null; reconnect();
        } catch(e) { toast(e.message); }
      };
      row.append(pick);
      if (!v380) {
        const tool = (icon,what,onclick) => {
          const b = document.createElement("button");
          b.innerHTML = '<svg aria-hidden="true"><use href="#i-'+icon+'"/></svg>';
          b.setAttribute("aria-label",what+" "+camera.name);
          b.title = what;
          b.onclick = onclick;
          row.append(b);
          return b;
        };
        if (camera.active) tool("settings","Edit",() => { dialog.close(); $("#setup").click(); });
        const remove = tool("trash","Remove",async () => {
          if (!confirm('Remove "'+camera.name+'" from v380 Viewer? Its address and password are deleted. Its recordings stay on this device.')) return;
          remove.disabled = true;
          try { await api("/api/cameras/remove",{id:camera.id}); }
          catch(e) { remove.disabled = false; return toast(e.message); }
          localStorage.removeItem(coverKey(camera.id));
          toast(camera.name+" removed");
          if (camera.active) { hasFrame = false; current = null; reconnect(); }
          if (list.length>1) cameras(); else dialog.close();
        });
        remove.classList.add("danger");
      }
      body.append(row);
    }
    if (v380) {
      const again = document.createElement("button");
      again.textContent = "Refresh list";
      again.onclick = async () => {
        again.disabled = true;
        try { await api("/api/v380/refresh",{}); if (id===generation) cameras(); }
        catch(e) { toast(e.message); again.disabled = false; }
      };
      body.append(again);
      note("These are the cameras on your V380 account.");
      return;
    }
    const add = document.createElement("button");
    add.className = "btn";
    add.textContent = "Add camera";
    add.onclick = () => { dialog.close(); openSettings(true); };
    body.append(add);
    if (list.length>1) note("Only the camera you are viewing saves motion clips. Switching changes it on every open device.");
  } catch(e) { if (id===generation) body.textContent = e.message; }
}
$("#cameraMenu").onclick = cameras;

// ---------- server ----------
window.useServer = async to => {
  const r = await api("/api/server",{to});
  if (dialog.open) dialog.close();
  current = null; reconnect(); refresh();
  if (!r.picked) cameras();
};
async function servers() {
  const id = panel("Server","");
  try {
    const [s,pair,v380] = await Promise.all([api("/api/status"),api("/api/link"),api("/api/v380")]);
    if (id!==generation) return;
    const spare = [pair.home && "your home PC",v380.on && v380.chosen && "V380"].filter(Boolean).join(", then ");
    const rows = [
      ["local","link","Directly to the camera on your network"+(spare ? ". If it can’t be reached: "+spare : ""),true],
      ["home","home",pair.home ? "Through "+pair.home : pair.can_host ? "Not paired. Pair a phone, or connect this PC to the one at home" : "Not paired. Set up with a code from your home PC",!!pair.home],
      ["v380","image",v380.ended ? "V380 ended the sign-in. Sign in again" : v380.signed_in ? "Signed in as "+v380.account+". Shows the smaller picture" : "Not signed in. Set up with your V380 account",v380.signed_in && !v380.ended]];
    for (const [to,icon,detail,ready] of rows) {
      const row = document.createElement("button"), text = document.createElement("span"), small = document.createElement("small");
      row.className = "serverRow";
      row.classList.toggle("selected",s.server===to);
      if (s.server===to) row.setAttribute("aria-current","true");
      row.innerHTML = '<svg aria-hidden="true"><use href="#i-'+icon+'"/></svg>';
      text.textContent = SERVERS[to]+(to==="local" ? " (default)" : "");
      small.textContent = detail;
      text.append(small); row.append(text);
      row.onclick = async () => {
        if (s.server===to && ready) return dialog.close();
        if (!ready) { dialog.close(); return window.setUpServer(to); }
        if (recording && !confirm("Switching servers stops the recording. Continue?")) return;
        row.disabled = true;
        try { await window.useServer(to); } catch(e) { toast(e.message); row.disabled = false; }
      };
      const line = document.createElement("div");
      line.className = "cameraRow";
      line.append(row);
      if (to!=="local") {
        const gear = document.createElement("button");
        gear.title = SERVERS[to]+" settings";
        gear.setAttribute("aria-label",gear.title);
        gear.innerHTML = '<svg aria-hidden="true"><use href="#i-settings"/></svg>';
        gear.onclick = () => { dialog.close(); window.setUpServer(to,false); };
        line.append(gear);
      }
      body.append(line);
    }
  } catch(e) { if (id===generation) body.textContent = e.message; }
}
$("#serverMenu").onclick = servers;
})();
