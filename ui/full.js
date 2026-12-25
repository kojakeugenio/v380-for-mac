// One part of the page over the whole screen: the grid, or the player. The Mac app makes its own window full screen.
const ownWindow = window.ipc && /Macintosh/.test(navigator.userAgent);
const REST = 2600, TAP = 400;
let nowFull = null;     // the part that fills the screen: {show,go}
/** Gives `go(on)` for this part. `changed(on)` runs after each change, also when the user left with Escape or a window button. */
function fullScreen(node,changed) {
  let rest;
  // Its buttons go away while the mouse rests.
  function wake() {
    if (nowFull!==self) return;
    node.classList.remove("resting");
    clearTimeout(rest);
    rest = setTimeout(() => { if (nowFull===self) node.classList.add("resting"); },REST);
  }
  function show(on) {
    clearTimeout(rest);
    nowFull = on ? self : null;
    node.classList.toggle("full",on);
    node.classList.remove("resting");
    if (on) wake();
    changed(on);
  }
  function go(on) {
    if (on===(nowFull===self)) return;
    show(on);
    if (ownWindow) window.ipc.postMessage(on ? "full-on" : "full-off");
    else if (on) node.requestFullscreen?.().catch(() => {});
    else if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
  }
  const self = {show,go};
  for (const type of ["pointermove","keydown"]) node.addEventListener(type,wake);
  // On a touch screen the first tap only brings the buttons back, wherever it lands. A paused recording and a grid being arranged keep their buttons, so there it counts.
  node.addEventListener("click",e => { if (node.classList.contains("woken")) { e.preventDefault(); e.stopPropagation(); } },true);
  node.addEventListener("pointerdown",e => {
    if (e.pointerType==="touch" && node.classList.contains("resting") && !node.matches(".paused,.arranging")) {
      node.classList.add("woken");
      setTimeout(() => node.classList.remove("woken"),TAP);
    }
    wake();
  });
  return go;
}
window.leaveGridFull = () => nowFull?.show(false);     // called by the Mac app when its window left full screen
document.addEventListener("fullscreenchange",() => {
  if (document.fullscreenElement) return;
  window.leaveGridFull();
  // A message shown over it goes back to the page, unless a dialog has it by now.
  if (!$("#toast").closest("dialog")) document.body.append($("#toast"));
});
document.addEventListener("keydown",e => { if (e.key==="Escape" && nowFull) { e.preventDefault(); nowFull.go(false); } });
