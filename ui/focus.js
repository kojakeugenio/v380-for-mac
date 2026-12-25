// Hold a tile of the grid and it grows, to look closer at that spot without leaving the grid.
const ENOUGH = 1.5, TWICE = 2;
/**
 * Where a picture of this shape (width/height), now `width` wide, goes when it grows within `area`: the whole picture as large as it fits.
 * On a phone it may be as wide as the screen already. Then the tile grows in the other direction and `zoom` does the rest, until the picture is twice as large.
 */
function growTo(area,shape,width) {
  const whole = Math.min(area.width,area.height*shape);
  const centred = (w,h,zoom) => ({left:area.left+(area.width-w)/2,top:area.top+(area.height-h)/2,width:w,height:h,zoom});
  if (whole>=width*ENOUGH) return centred(whole,whole/shape,1);
  const w = Math.min(area.width,whole*TWICE), h = Math.min(area.height,whole/shape*TWICE);
  return centred(w,h,Math.max(1,TWICE*width/Math.max(w,h*shape)));
}

/** Call `start(tile,x,y)` when a tile of `box` is held with the mouse or a finger, and `key(tile)` for Z on the keyboard. `ready()` says whether one may be held now. */
function holding(box,{ready,start,key}) {
  const HOLD = 400, STILL = 8;
  let press = null, held = false;
  function drop() {
    if (!press) return;
    clearTimeout(press.timer);
    press.node.classList.remove("pressing");
    press = null;
  }
  box.addEventListener("pointerdown",e => {
    drop();
    held = false;
    const node = e.target.closest(".tileOpen")?.parentElement;
    if (!node || e.button || !e.isPrimary || !ready()) return;
    const timer = setTimeout(() => { drop(); held = true; start(node,e.clientX,e.clientY); },HOLD);
    press = {node,timer,pointer:e.pointerId,x:e.clientX,y:e.clientY};
    node.classList.add("pressing");
  });
  // Moving means scrolling, not holding.
  window.addEventListener("pointermove",e => { if (e.pointerId===press?.pointer && Math.hypot(e.clientX-press.x,e.clientY-press.y)>STILL) drop(); });
  for (const type of ["pointerup","pointercancel","blur"]) window.addEventListener(type,drop);
  // Letting go is no click.
  box.addEventListener("click",e => { if (held) { held = false; e.preventDefault(); e.stopImmediatePropagation(); } },true);
  // Nor does a finger that moves on after the hold scroll the page.
  box.addEventListener("touchmove",e => { if (held && e.cancelable) e.preventDefault(); },{passive:false});
  box.addEventListener("contextmenu",e => { if (press || held) e.preventDefault(); });
  box.addEventListener("keydown",e => {
    const node = e.target.closest(".tileOpen")?.parentElement;
    if (node && e.key.toLowerCase()==="z" && !e.ctrlKey && !e.metaKey && !e.altKey) key(node);
  });
}
