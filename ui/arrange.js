// The user's own arrangement of the grid: which camera comes first, and which are bigger.
const SIZES = [{value:1,label:"S",name:"Small"},{value:2,label:"M",name:"Medium"},{value:3,label:"L",name:"Large"}];
/** What was kept, as {order:[ids],sizes:{id:2 or 3}}. Anything that does not look like it is left out. */
function readArrangement(text) {
  let kept = null;
  try { kept = JSON.parse(text); } catch {}
  const order = Array.isArray(kept?.order) ? [...new Set(kept.order.filter(id => typeof id==="string"))] : [];
  const sizes = kept?.sizes && typeof kept.sizes==="object" ? Object.fromEntries(Object.entries(kept.sizes).filter(([,size]) => size===2 || size===3)) : {};
  return {order,sizes};
}
/** The ids in the user's order. Cameras that came later stand at the end. */
const inOrder = (ids,order) => [...order.filter(id => ids.includes(id)),...ids.filter(id => !order.includes(id))];
/** The same list with one id at another place. */
function movedTo(ids,id,at) {
  const rest = ids.filter(other => other!==id);
  return [...rest.slice(0,at),id,...rest.slice(at)];
}
/** Put `moved`, the cameras on screen in their new order, back between the ones that are hidden or away just now. */
function mergeOrder(order,ids,moved) {
  const all = [...order,...ids.filter(id => !order.includes(id))], next = moved.values();
  return all.map(id => moved.includes(id) ? next.next().value : id);
}
const NEARER = 2;
/** Which of these places has its middle nearest to a point. `now` stays when another is hardly nearer. */
function nearestSpot(spots,x,y,now=0) {
  const far = p => Math.hypot(p.left+p.width/2-x,p.top+p.height/2-y);
  return spots.reduce((best,p,i) => far(p)<far(spots[best])-NEARER ? i : best,now);
}

/**
 * Arrange mode: drag a camera to another place, or move it with the arrow keys, and choose its size.
 * `page` holds the grid and `box` its tiles. `ids()` are the cameras on screen in their order, `place(order)` gives where each would stand,
 * `preview(order)` shows an order for now and `preview(null)` the kept one, `moved(order)` and `sized(id,size)` keep a change.
 */
function arranger({page,box,ids,name,place,preview,moved,sized,changed}) {
  const START = 5, EDGE = 64, FASTEST = 16, KEYS = {ArrowLeft:-1,ArrowUp:-1,ArrowRight:1,ArrowDown:1};
  const say = text => { $("#gridSay").textContent = text; };
  let on = false, drag = null;

  function toggle(to) {
    if (to===on) return;
    cancel();
    on = to;
    page.classList.toggle("arranging",on);
    changed(on);
  }
  /** The grip and the sizes that go on a tile. */
  function controls(id,title) {
    const part = (tag,props,...children) => { const n = Object.assign(document.createElement(tag),props); n.append(...children); return n; };
    const grip = part("span",{className:"tileGrip",innerHTML:'<svg aria-hidden="true"><use href="#i-grip"/></svg>'});
    const buttons = SIZES.map(size => {
      const b = part("button",{textContent:size.label,title:size.name,value:size.value,onclick:() => { sized(id,size.value); say(title+": "+size.name.toLowerCase()); }});
      b.setAttribute("aria-label",size.name+" tile");
      return b;
    });
    const sizes = part("div",{className:"seg tileSizes"},...buttons);
    sizes.setAttribute("role","group");
    sizes.setAttribute("aria-label","Size of "+title);
    return {nodes:[grip,sizes],show:size => { for (const b of buttons) b.setAttribute("aria-pressed",+b.value===size); }};
  }

  // ---------- dragging ----------
  const scroller = () => page.scrollHeight>page.clientHeight+1 && getComputedStyle(page).overflowY!=="visible" ? page : document.scrollingElement;
  function begin() {
    const list = ids(), at = list.indexOf(drag.id), r = drag.node.getBoundingClientRect();
    // Where it would stand at each place in the order. The pointer only chooses between these, so nothing jumps back and forth.
    Object.assign(drag,{on:true,list,at,grabX:(drag.x-r.left)/r.width,grabY:(drag.y-r.top)/r.height,width:r.width,height:r.height,
      spots:list.map((_,i) => place(movedTo(list,drag.id,i))[i]),slot:Object.assign(document.createElement("div"),{className:"tileSlot"})});
    box.append(drag.slot);
    box.setPointerCapture(drag.pointer);
    drag.node.classList.add("held");
    page.classList.add("dragging");
    drag.frame = requestAnimationFrame(roll);
  }
  function follow() {
    const around = box.getBoundingClientRect(), x = drag.x-around.left, y = drag.y-around.top;
    const at = nearestSpot(drag.spots,x+(.5-drag.grabX)*drag.width,y+(.5-drag.grabY)*drag.height,drag.at);
    if (at!==drag.at) { drag.at = at; preview(movedTo(drag.list,drag.id,at)); }
    const spot = drag.spots[at];
    for (const side of ["left","top","width","height"]) drag.slot.style[side] = spot[side]+"px";
    // It stays on the grid: past the edge it would give the page scroll bars.
    const within = (value,most) => Math.max(0,Math.min(most,value));
    const left = within(x-drag.grabX*spot.width,around.width-spot.width), top = within(y-drag.grabY*spot.height,around.height-spot.height);
    drag.node.style.translate = (left-spot.left)+"px "+(top-spot.top)+"px";
  }
  /** Near the upper or lower edge the page moves along. */
  function roll() {
    if (!drag?.on) return;
    const over = scroller(), top = Math.max(0,page.getBoundingClientRect().top), low = Math.min(innerHeight,page.getBoundingClientRect().bottom);
    const near = drag.y<top+EDGE ? (drag.y-top-EDGE)/EDGE : drag.y>low-EDGE ? (drag.y-low+EDGE)/EDGE : 0;
    if (near) { const was = over.scrollTop; over.scrollTop += Math.max(-1,Math.min(1,near))*FASTEST; if (over.scrollTop!==was) follow(); }
    drag.frame = requestAnimationFrame(roll);
  }
  /** Let go. The tile glides to its place; `keep` decides whether that is the new one. */
  function end(keep) {
    const was = drag;
    drag = null;
    if (!was?.on) return;
    cancelAnimationFrame(was.frame);
    was.slot.remove();
    was.node.classList.remove("held");
    was.node.style.translate = "";
    page.classList.remove("dragging");
    if (box.hasPointerCapture(was.pointer)) box.releasePointerCapture(was.pointer);
    const order = movedTo(was.list,was.id,was.at);
    if (!keep || order.join()===was.list.join()) return preview(null);
    moved(order);
    tell(was.id);
  }
  const cancel = () => end(false);
  const tell = id => { const list = ids(); say(name(id)+", "+(list.indexOf(id)+1)+" of "+list.length); };

  box.addEventListener("pointerdown",e => {
    const node = e.target.closest(".gridTile");
    if (!on || drag || !node || e.button || e.target.closest(".tileSizes,.tileHide")) return;
    // A finger on the picture scrolls the page. Only the grip moves the tile.
    if (e.pointerType==="touch" && !e.target.closest(".tileGrip")) return;
    drag = {id:node.dataset.id,node,pointer:e.pointerId,x:e.clientX,y:e.clientY,on:false};
  });
  window.addEventListener("pointermove",e => {
    if (!drag || e.pointerId!==drag.pointer) return;
    if (!drag.on) { if (Math.hypot(e.clientX-drag.x,e.clientY-drag.y)<START) return; begin(); }
    drag.x = e.clientX; drag.y = e.clientY;
    follow();
  });
  window.addEventListener("pointerup",e => { if (e.pointerId===drag?.pointer) end(true); });
  window.addEventListener("pointercancel",e => { if (e.pointerId===drag?.pointer) cancel(); });
  window.addEventListener("resize",cancel);
  // Escape first lets go of the tile, then leaves full screen, then arranging.
  window.addEventListener("keydown",e => {
    if (e.key!=="Escape" || !on || $("dialog[open]")) return;
    if (drag) cancel(); else if (page.classList.contains("full")) return; else toggle(false);
    e.preventDefault(); e.stopPropagation();
  },true);
  box.addEventListener("keydown",e => {
    const step = KEYS[e.key], id = e.target.closest(".tileOpen")?.parentElement.dataset.id;
    if (!on || drag || !step || !id) return;
    e.preventDefault();
    const list = ids(), at = list.indexOf(id)+step;
    if (at>=0 && at<list.length) moved(movedTo(list,id,at));
    tell(id);
  });
  return {toggle,cancel,controls,get on() { return on; }};
}
