// Live video: the camera's own H.264 or H.265 pictures, played by the browser's video player.
function videoHelp(type) {
  if (!type.includes("hvc1")) return "This device cannot play the camera's video format.";
  return "The camera sends H.265 video, which this device cannot play yet. "+(/Windows/.test(navigator.userAgent) ? "Install “HEVC Video Extensions” from the Microsoft Store, then restart v380 Viewer." : /Android/.test(navigator.userAgent) ? "Update Android System WebView in the Play Store. Some phones have no H.265 support." : "Try another browser.");
}
(() => {
let attempt = 0;
async function connect() {
  // The grid has its own video. The page starts this one again when the user leaves the grid.
  if (document.body.dataset.page==="grid") { attempt++; return img.stop?.(); }
  const mine = ++attempt, control = new AbortController();
  img.stop?.();
  img.stop = () => control.abort();
  let source, address;
  try {
    const response = await fetch("/api/live",{signal:control.signal});
    if (!response.ok) throw Error("No video yet");
    const type = 'video/mp4; codecs="'+response.headers.get("X-Codec")+'"';
    if (!window.MediaSource?.isTypeSupported(type)) { videoProblem = videoHelp(type); throw Error(videoProblem); }
    source = new MediaSource();
    address = img.src = URL.createObjectURL(source);
    await new Promise(done => source.addEventListener("sourceopen",done,{once:true}));
    const buffer = source.addSourceBuffer(type), reader = response.body.getReader();
    const settled = () => new Promise((done,fail) => {
      buffer.addEventListener("updateend",done,{once:true});
      buffer.addEventListener("error",() => fail(Error("Video error")),{once:true});
    });
    while (mine===attempt) {
      const {value,done} = await reader.read();
      if (done) break;
      const ready = settled();
      buffer.appendBuffer(value);
      await ready;
      if (!buffer.buffered.length) continue;
      const end = buffer.buffered.end(buffer.buffered.length-1), behind = end-img.currentTime;
      // Stay close to now: jump when far behind, otherwise catch up gently.
      if (behind>1.5 || behind<0) img.currentTime = Math.max(0,end-.15);
      img.playbackRate = behind>.45 ? 1.08 : 1;
      if (img.paused && !document.hidden) img.play().catch(() => {});
      const old = img.currentTime-12;
      if (old>buffer.buffered.start(0)+10) { const cleared = settled(); buffer.remove(0,old); await cleared; }
    }
  } catch {}
  control.abort();
  if (address) URL.revokeObjectURL(address);
  if (mine!==attempt) return;
  hasFrame = false;
  updateVideo();
  setTimeout(() => { if (mine===attempt) connect(); },1000);
}
img.onplaying = img.onloadeddata = () => { hasFrame = true; updateVideo(); };

// ---------- two lenses ----------
const LENS_KEY = "cam-lens", LENSES = {both:[0,1],1:[0],2:[1]}, box = $("#video"), lensView = $("#lensView");
const picks = document.querySelectorAll("[data-lens]");
let lens = "both", ended = null;
try { const kept = localStorage.getItem(LENS_KEY); if (Object.hasOwn(LENSES,kept)) lens = kept; } catch {}
const paint = () => drawLenses(lensView,img,LENSES[lens]);
function mark() { for (const b of picks) b.setAttribute("aria-pressed",b.dataset.lens===lens); }
function shape() {
  if (!img.videoWidth) return;
  const dual = lensesOf(img)===2;
  box.classList.toggle("dual",dual);
  ended?.();
  ended = dual ? eachFrame(img,paint) : null;
}
for (const type of ["loadedmetadata","resize"]) img.addEventListener(type,shape);
for (const b of picks) b.onclick = () => {
  lens = b.dataset.lens;
  try { localStorage.setItem(LENS_KEY,lens); } catch {}
  mark(); paint();
  document.dispatchEvent(new Event("lens"));
};
mark();
/** What the user sees: the video itself, or its lenses next to each other. */
window.shownPicture = () => box.classList.contains("dual") ? {node:lensView,width:lensView.width,height:lensView.height} : {node:img,width:img.videoWidth,height:img.videoHeight};
window.startStream = connect;
connect();
})();
