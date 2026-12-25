// All cameras on one page. They arrive together in one answer, because a browser opens only six at once.
(() => {
const box = $("#gridTiles"), note = $("#gridNote");
const layouts = [...document.querySelectorAll("#gridLayout button")], compact = matchMedia("(max-width:720px)");
const page = $("#gridPage"), full = $("#gridFull"), LAYOUT_KEY = "cam-grid-layout", GAP = 4;
let turn = 0, control = null, tiles = [], layout = "auto", answered = false;
// Cameras the user has hidden from the grid, by id. They keep their place in the server's stream (so it stays lined up); we just don't show or lay them out.
const HIDDEN_KEY = "cam-grid-hidden";
let hiddenCams = new Set();
try { hiddenCams = new Set(JSON.parse(localStorage.getItem(HIDDEN_KEY) || "[]")); } catch {}
// Which camera comes first and which are bigger, by id. `trial` is the order while one is being dragged.
const ARRANGED_KEY = "cam-grid-arranged";
let arranged = readArrangement(null), trial = null;
try { arranged = readArrangement(localStorage.getItem(ARRANGED_KEY)); } catch {}
const saveHidden = () => { try { localStorage.setItem(HIDDEN_KEY,JSON.stringify([...hiddenCams])); } catch {} };
const WIDE = 16/9, MOST_CUT = .15, NARROWEST = 150;
const UNEVEN = .12;
/** Rows of `room` units. Each row takes the next cameras that still fit in it, so a single one fills up next to a double one. */
function packRows(units,room) {
  const left = units.map((_,i) => i), rows = [];
  while (left.length) {
    const row = [];
    let free = room;
    for (let i=0; i<left.length && free;) {
      if (units[left[i]]>free) { i++; continue; }
      free -= units[left[i]];
      row.push(...left.splice(i,1));
    }
    rows.push(row);
  }
  return rows;
}
/** Places for all cameras that together fill width × height. A camera of two lenses takes two units. A row with fewer units is
    higher, so every picture gets the same shape. At most MOST_CUT of a picture falls outside; then a margin stays instead. */
function fillArea(units,width,height,gap) {
  let best = null;
  for (let room=Math.max(...units); room<=units.reduce((a,b) => a+b,0); room++) {
    const rows = packRows(units,room), sums = rows.map(r => r.reduce((all,i) => all+units[i],0)), free = height-gap*(rows.length-1);
    if (free<=0) continue;
    const shape = sums.reduce((all,u) => all+(width-gap*(u-1))/u,0)/free, seen = Math.min(shape/WIDE,WIDE/shape);
    // Prefer to show most of each picture, then rows of about the same height.
    const score = Math.min(seen,1-MOST_CUT/3)-UNEVEN*(Math.max(...sums)/Math.min(...sums)-1);
    if (!best || score>best.score) best = {rows,sums,free,shape,score};
  }
  if (!best) return null;
  const {rows,sums,free} = best, shape = Math.min(WIDE/(1-MOST_CUT),Math.max(WIDE*(1-MOST_CUT),best.shape));
  const wide = best.shape>shape ? (shape*free+sums.reduce((all,u) => all+gap*(u-1)/u,0))/sums.reduce((all,u) => all+1/u,0) : width;
  const ones = sums.map(u => (wide-gap*(u-1))/u);
  let top = Math.max(0,(free-ones.reduce((all,w) => all+w/shape,0))/2);
  const places = [];
  rows.forEach((row,i) => {
    let left = (width-wide)/2;
    for (const camera of row) {
      const w = ones[i]*units[camera]+gap*(units[camera]-1);
      places[camera] = {left,top,width:w,height:ones[i]/shape};
      left += w+gap;
    }
    top += ones[i]/shape+gap;
  });
  return {places,narrowest:Math.min(...ones)};
}
// ---------- tiles of different sizes ----------
// A size counts in cells: 2 is two cells wide and high. Two lenses are twice as wide.
const MOST_COLUMNS = 16, UNEVEN_BLOCK = .5, CLEARLY = 1.15, EMPTY = 2;
/** Sizes only mean something next to each other: when no tile is small, all of them step down. */
function cellsOf(tiles) {
  const least = Math.min(...tiles.map(t => t.size))-1;
  return tiles.map(({lenses,size}) => ({w:lenses*(size-least),h:size-least,lenses}));
}
/** The first free place for each, along the rows or (`down`) along the columns. Null when they need more than these rows. */
function packCells(cells,columns,rows,down=false) {
  const taken = new Set(), places = [];
  const free = (x,y,{w,h}) => {
    if (x+w>columns || y+h>rows) return false;
    for (let j=y; j<y+h; j++) for (let i=x; i<x+w; i++) if (taken.has(j*columns+i)) return false;
    return true;
  };
  for (const cell of cells) {
    let x = 0, y = 0;
    while (!free(x,y,cell)) {
      if (down) { if (++y>=rows) { y = 0; x++; } } else if (++x>=columns) { x = 0; y++; }
      if (x>=columns || y>=rows) return null;
    }
    for (let j=y; j<y+cell.h; j++) for (let i=x; i<x+cell.w; i++) taken.add(j*columns+i);
    places.push({x,y,...cell});
  }
  return places;
}
/** These cameras as one block over the whole width, as high as the biggest of them, with as few empty cells as can be. */
function blockOf(cells) {
  const rows = Math.max(...cells.map(c => c.h)), area = cells.reduce((all,c) => all+c.w*c.h,0);
  const least = Math.max(Math.ceil(area/rows),...cells.map(c => c.w));
  for (let columns=least; columns<=Math.min(least+1,MOST_COLUMNS*2); columns++) {
    const places = packCells(cells,columns,rows) || packCells(cells,columns,rows,true);
    if (places) return {places,columns,rows,empty:columns*rows-area};
  }
  return null;
}
/** Whether a bigger camera is really bigger than every smaller one, also when they stand in different blocks. */
function keepsSizes(list) {
  const all = list.flatMap(b => b.places.map(({h}) => ({h,wide:h/b.columns})));
  return all.every(big => all.every(small => small.h>=big.h || big.wide>small.wide*CLEARLY));
}
/** Cut the row of cameras into blocks of about `columns` columns, leaving the fewest cells empty. */
function cutBlocks(blocks,count,columns) {
  const best = Array(count+1).fill(null);
  best[count] = {cost:0,list:[]};
  for (let from=count-1; from>=0; from--) for (const [n,block] of blocks[from]) {
    const rest = best[from+n];
    if (!rest) continue;
    const cost = rest.cost+block.rows*Math.log(block.columns/columns)**2+block.empty/columns;
    if (!best[from] || cost<best[from].cost) best[from] = {cost,list:[block,...rest.list]};
  }
  return best[0]?.list;
}
/** As fillArea, for tiles of {lenses,size}: together they fill width × height, in their order, and a bigger one is bigger. */
function fillSized(tiles,width,height,gap) {
  const cells = cellsOf(tiles), blocks = cells.map((_,from) => {
    const list = [];
    for (let n=1; from+n<=cells.length; n++) { const block = blockOf(cells.slice(from,from+n)); if (block) list.push([n,block]); else break; }
    return list;
  });
  const cuts = [], area = cells.reduce((all,c) => all+c.w*c.h,0);
  for (let columns=Math.max(...cells.map(c => c.w)); columns<=MOST_COLUMNS; columns++) {
    // One wall with the same cells everywhere always keeps the sizes, but may leave more of them empty.
    const places = packCells(cells,columns,Infinity), rows = Math.max(...places.map(p => p.y+p.h));
    cuts.push(cutBlocks(blocks,cells.length,columns),[{places,columns,rows,empty:columns*rows-area}]);
  }
  let best = null;
  for (const list of cuts) {
    if (!list) continue;
    const rows = list.reduce((all,b) => all+b.rows,0), free = height-gap*(rows-1);
    if (free<=0) continue;
    const shape = list.reduce((all,b) => all+b.rows*(width-gap*(b.columns-1))/b.columns,0)/free, seen = Math.min(shape/WIDE,WIDE/shape);
    const each = list.map(b => b.columns), empty = list.reduce((all,b) => all+b.empty/b.columns**2,0)/list.reduce((all,b) => all+b.rows/b.columns,0);
    const score = Math.min(seen,1-MOST_CUT/3)-UNEVEN_BLOCK*(Math.max(...each)/Math.min(...each)-1)-EMPTY*empty-(keepsSizes(list) ? 0 : 1);
    if (!best || score>best.score) best = {list,free,shape,score};
  }
  if (!best) return null;
  const {list,free} = best, shape = Math.min(WIDE/(1-MOST_CUT),Math.max(WIDE*(1-MOST_CUT),best.shape));
  const wide = best.shape>shape ? (shape*free+list.reduce((all,b) => all+b.rows*gap*(b.columns-1)/b.columns,0))/list.reduce((all,b) => all+b.rows/b.columns,0) : width;
  const ones = list.map(b => (wide-gap*(b.columns-1))/b.columns), left = (width-wide)/2;
  let top = Math.max(0,(free-list.reduce((all,b,i) => all+b.rows*ones[i]/shape,0))/2);
  const places = list.flatMap((b,i) => {
    const w = ones[i], h = w/shape, from = top;
    top += b.rows*(h+gap);
    return b.places.map(c => ({left:left+c.x*(w+gap),top:from+c.y*(h+gap),width:c.w*w+(c.w-1)*gap,height:c.h*h+(c.h-1)*gap}));
  });
  return {places,narrowest:Math.min(...ones)};
}
/** Places in a page that scrolls: so many columns, and as high as it gets. */
function stackTiles(tiles,columns,width,gap) {
  const one = (width-gap*(columns-1))/columns, high = one/WIDE;
  if (columns===1) {
    let top = 0;
    const places = tiles.map(({lenses}) => { const height = high/lenses, place = {left:0,top,width,height}; top += height+gap; return place; });
    return {places,height:Math.max(0,top-gap)};
  }
  const fits = cellsOf(tiles).map(({w,h,lenses}) => { const wide = Math.min(w,columns); return {w:wide,h:lenses===2 ? Math.max(1,Math.round(wide/2)) : Math.min(h,columns)}; });
  const cells = packCells(fits,columns,Infinity), rows = Math.max(...cells.map(c => c.y+c.h));
  return {places:cells.map(c => ({left:c.x*(one+gap),top:c.y*(high+gap),width:c.w*one+(c.w-1)*gap,height:c.h*high+(c.h-1)*gap})),height:rows*high+(rows-1)*gap};
}
function applyLayout() {
  // A phone has room for two columns; the wider choice stays kept for a wider window.
  const wanted = compact.matches && Number(layout)>2 ? "2" : layout;
  for (const b of layouts) {
    b.hidden = compact.matches && Number(b.value)>2;
    b.setAttribute("aria-pressed",b.value===wanted);
  }
  // Only the cameras the user is keeping on the grid take part in the layout; the rest are tucked away.
  const vis = onScreen();
  tiles.forEach(t => { t.node.style.display = hiddenCams.has(t.id) ? "none" : ""; t.size(sizeOf(t)); });
  drawEmpty(vis.length);
  countLive();
  // In one column every camera is as wide as the page: sizes would do nothing.
  page.classList.toggle("oneColumn",wanted==="1");
  drawArrange(vis.length);
  if (page.hidden || !vis.length) return void box.style.removeProperty("height");
  const scrolled = page.scrollTop, room = measure(Number(wanted) || 0);
  let plan = placeIn(room,vis);
  box.toggleAttribute("data-fill",plan.fill);
  box.style.height = plan.height+"px";
  // A scroll bar takes some of the width.
  if (!plan.fill && box.clientWidth!==room.width) {
    plan = placeIn({...room,height:0,columns:plan.columns,width:box.clientWidth},vis);
    box.style.height = plan.height+"px";
  }
  page.scrollTop = scrolled;
  box.dataset.layout = plan.fill ? "" : plan.columns;
  vis.forEach((t,i) => put(t.node,plan.places[i]));
  drawBig(vis,plan.places);
}
const put = (node,place) => { for (const side of ["left","top","width","height"]) node.style[side] = place[side]+"px"; };

// ---------- one camera, held to look closer ----------
const GLIDE = 350;
let big = null, glide;      // {id,lens,x,y}: the camera, which of its lenses, and the spot in that picture as parts of 1
/** The part of the page where the grid is seen, as the tiles count: from the corner of the box. */
function seenArea() {
  const around = box.getBoundingClientRect(), seen = page.getBoundingClientRect(), rail = $(".rail").getBoundingClientRect(), {paddingBottom} = getComputedStyle(page);
  // On a phone the menu lies over the lower edge.
  const low = page.classList.contains("full") || rail.top<innerHeight/2 ? innerHeight : rail.top;
  const top = Math.max(around.top,seen.top,0), bottom = Math.min(seen.bottom-parseFloat(paddingBottom),low);
  return {left:0,top:top-around.top,width:around.width,height:Math.max(NARROWEST,bottom-top)};
}
function drawBig(vis,places) {
  const at = big ? vis.findIndex(t => t.id===big.id) : -1;
  if (at<0) big = null;
  page.classList.toggle("enlarged",!!big);
  tiles.forEach(t => t.grow(t.id===big?.id ? big : null));
  if (!big) return;
  const t = vis[at], {width,height} = places[at], one = (width-GAP*(t.lenses()-1))/t.lenses(), shape = t.shape();
  // An upright picture is shown whole, with room beside it. Any other covers its tile.
  const wide = t.node.classList.contains("tall") ? Math.min(one,height*shape) : Math.max(one,height*shape);
  const place = growTo(seenArea(),shape,wide);
  put(t.node,place);
  t.node.style.setProperty("--zoom",place.zoom);
}
/** Move to the next state instead of jumping there. */
function gliding() {
  page.classList.add("gliding");
  clearTimeout(glide);
  glide = setTimeout(() => page.classList.remove("gliding"),GLIDE);
}
function enlarge(t,spot) {
  big = {id:t.id,...spot};
  gliding();
  applyLayout();
  $("#gridSay").textContent = t.name+(t.lenses()>1 ? ", lens "+(spot.lens+1)+"," : "")+" enlarged. Press Escape to go back.";
}
function enlargeAt(node,x,y) {
  const t = tiles.find(t => t.node===node);
  // The tiles were made anew while it was held.
  if (!t) return;
  const r = node.getBoundingClientRect(), one = r.width/t.lenses(), lens = Math.min(t.lenses()-1,Math.floor((x-r.left)/one));
  enlarge(t,{lens,x:(x-r.left-lens*one)/one,y:(y-r.top)/r.height});
}
/** Z goes from the grid to the first lens, then to the second if there is one, and back. */
function enlargeNext(node) {
  const t = tiles.find(t => t.node===node), lens = big ? big.lens+1 : 0;
  if (arrange.on || !t) return;
  if (big && (big.id!==t.id || lens>=t.lenses())) return shrink();
  enlarge(t,{lens,x:.5,y:.5});
}
function shrink() {
  if (!big) return;
  big = null;
  gliding();
  applyLayout();
}
/** The cameras to show, in the user's order. `tiles` itself keeps the order in which the server sends them. */
function onScreen() {
  const order = inOrder(tiles.map(t => t.id),trial || arranged.order);
  return order.map(id => tiles.find(t => t.id===id)).filter(t => !hiddenCams.has(t.id));
}
const sizeOf = t => arranged.sizes[t.id] || 1;
/** The room there is: with a height when the cameras are to fill the window. */
function measure(columns) {
  const between = parseFloat(getComputedStyle(box).rowGap) || 0;
  if (columns || compact.matches) return {columns,between,height:0,width:box.clientWidth};
  const top = box.getBoundingClientRect().top+page.scrollTop+scrollY;
  // The line under the pictures takes room only when it says something.
  const {paddingBottom,rowGap} = getComputedStyle(page), below = parseFloat(paddingBottom)+(note.textContent ? (parseFloat(rowGap) || 0)+note.offsetHeight : 0);
  // Without a scroll bar while measuring: there is none once the cameras fit.
  box.toggleAttribute("data-fill",true);
  box.style.height = "0px";
  return {columns:0,between,height:innerHeight-top-below,width:box.clientWidth};
}
function placeIn({columns,between,height,width},list) {
  const sized = list.map(t => ({lenses:t.lenses(),size:sizeOf(t)})), mixed = new Set(sized.map(t => t.size)).size>1;
  if (height>0) {
    const filled = mixed ? fillSized(sized,width,height,GAP) : fillArea(sized.map(t => t.lenses),width,height,GAP);
    if (filled && filled.narrowest>=NARROWEST) return {...filled,height,fill:true};
    // Too many cameras for this window: scroll instead.
    columns = Math.max(1,Math.floor(width/(NARROWEST+GAP)));
  }
  // On a phone they stand below each other. With bigger ones among them, the small ones share a row.
  const count = columns || (mixed ? 2 : 1);
  return {...stackTiles(sized,count,width,between),columns:count,fill:false};
}
/** What stands on the page when no camera does. */
function drawEmpty(shown) {
  const empty = $("#gridEmpty"), all = tiles.length>0;
  empty.hidden = !answered || shown>0;
  $("#gridLayout").hidden = $("#gridFull").hidden = answered && !all;
  if (empty.hidden) return;
  $("#gridEmptyTitle").textContent = all ? "Every camera is hidden" : "No cameras yet";
  $("#gridEmptyText").textContent = all ? "They are still connected. Bring them back to see them here." : "Add your first camera to see it here.";
  $("#gridEmptyDo").textContent = all ? "Show all cameras" : "Add camera";
}
function countLive() {
  const seen = tiles.filter(t => !hiddenCams.has(t.id)), live = seen.filter(t => t.node.dataset.state==="live").length, count = $("#gridCount");
  count.hidden = !seen.length;
  count.className = "pill"+(live===seen.length ? " live" : "");
  count.lastChild.textContent = live===seen.length ? live+" live" : live+" of "+seen.length+" live";
}
function hideCamera(id) { hiddenCams.add(id); saveHidden(); applyLayout(); renderHidden(); }
function showCamera(...ids) { ids.forEach(id => hiddenCams.delete(id)); saveHidden(); applyLayout(); renderHidden(); }
const showAll = () => showCamera(...tiles.map(t => t.id));
function renderHidden() {
  const wrap = $("#gridHiddenWrap"), menu = $("#gridHiddenMenu"), btn = $("#gridHidden");
  if (!wrap) return;
  const list = tiles.filter(t => hiddenCams.has(t.id));
  wrap.hidden = !list.length;
  $("#gridHiddenCount").textContent = list.length+" hidden";
  if (!list.length) { menu.hidden = true; btn.setAttribute("aria-expanded","false"); }
  menu.replaceChildren(...list.map(t => make("div",{className:"hiddenRow"},
    make("b",{textContent:t.name}),
    make("button",{textContent:"Show",onclick:() => showCamera(t.id)}))),
    ...(list.length>1 ? [make("button",{className:"hiddenAll",textContent:"Show all",onclick:showAll})] : []));
}
try {
  const kept = localStorage.getItem(LAYOUT_KEY);
  if (layouts.some(b => b.value===kept)) layout = kept;
} catch {}
for (const b of layouts) b.onclick = () => {
  shrink();
  layout = b.value;
  try { localStorage.setItem(LAYOUT_KEY,layout); } catch {}
  applyLayout();
};
compact.addEventListener("change",applyLayout);
window.addEventListener("resize",applyLayout);
new ResizeObserver(applyLayout).observe(page);
const arrange = arranger({page,box,ids:() => onScreen().map(t => t.id),name:id => tiles.find(t => t.id===id)?.name || "",
  place(order) {
    const list = order.map(id => tiles.find(t => t.id===id)), fill = box.hasAttribute("data-fill");
    return placeIn({columns:fill ? 0 : Number(box.dataset.layout),between:parseFloat(getComputedStyle(box).rowGap) || 0,height:fill ? box.offsetHeight : 0,width:box.clientWidth},list).places;
  },
  preview(order) { trial = order; applyLayout(); if (!order) sortSoon(); },
  moved(order) { keep({...arranged,order:mergeOrder(arranged.order,tiles.map(t => t.id),order)}); },
  sized(id,size) {
    const {[id]:_,...others} = arranged.sizes;
    keep({...arranged,sizes:size>1 ? {...others,[id]:size} : others});
  },
  changed(on) {
    const b = $("#gridArrange");
    b.setAttribute("aria-pressed",on);
    b.lastChild.textContent = on ? "Done" : "Arrange";
    b.setAttribute("aria-label",on ? "Done arranging" : "Arrange cameras");
    b.querySelector("use").setAttribute("href",on ? "#i-check" : "#i-pan");
    tiles.forEach(t => t.describe());
    applyLayout();
  }});
function keep(next) {
  arranged = next;
  trial = null;
  try { localStorage.setItem(ARRANGED_KEY,JSON.stringify(arranged)); } catch {}
  applyLayout();
  sortSoon();
}
let sorting;
/** Only once the tiles have glided to their places: one that is put elsewhere in the page jumps instead. */
function sortSoon() {
  clearTimeout(sorting);
  sorting = setTimeout(() => { if (!page.classList.contains("dragging")) sortNodes(); },GLIDE);
}
/** Put the tiles in the page in the order they are seen, for the Tab key and screen readers. */
function sortNodes() {
  const nodes = inOrder(tiles.map(t => t.id),arranged.order).map(id => tiles.find(t => t.id===id).node), held = document.activeElement;
  if (nodes.every((n,i) => box.children[i]===n)) return;
  box.append(...nodes);
  if (box.contains(held)) held.focus({preventScroll:true});
}
function drawArrange(shown) {
  if (!shown && arrange.on) return arrange.toggle(false);
  $("#gridArrange").hidden = shown<2 && !arrange.on;
  $("#gridHint").hidden = $("#gridReset").hidden = !arrange.on;
  $("#gridHint").textContent = (matchMedia("(hover:none)").matches ? "Drag a camera by its dots to move it." : "Drag a camera to move it.")+(page.classList.contains("oneColumn") ? "" : " S, M and L set its size.");
  $("#gridReset").disabled = !arranged.order.length && !Object.keys(arranged.sizes).length;
}
$("#gridArrange").onclick = () => { shrink(); arrange.toggle(!arrange.on); };
holding(box,{ready:() => !arrange.on && !big,start:enlargeAt,key:enlargeNext});
// While one is large, a click anywhere on the grid puts it back. Only "Open live" does what it says.
box.addEventListener("click",e => {
  if (!big || e.target.closest(".big .tileGo")) return;
  e.preventDefault(); e.stopPropagation();
  shrink();
},true);
box.addEventListener("wheel",e => { if (big) e.preventDefault(); },{passive:false});
window.addEventListener("keydown",e => {
  if (e.key!=="Escape" || !big || $("dialog[open]")) return;
  e.preventDefault(); e.stopPropagation();
  shrink();
},true);
$("#gridReset").onclick = () => keep(readArrangement(null));
const goFull = fullScreen(page,on => {
  full.lastChild.textContent = on ? "Exit full screen" : "Full screen";
  full.setAttribute("aria-label",full.lastChild.textContent);
  applyLayout();
});
full.onclick = () => goFull(!page.classList.contains("full"));
applyLayout();
const make = (tag,props={},...children) => { const n = Object.assign(document.createElement(tag),props); n.append(...children); return n; };

const knownLenses = new Map();
const icon = name => '<svg aria-hidden="true"><use href="#i-'+name+'"/></svg>';
/** What a tile says while there is no picture, for what the camera's connection reports. */
const waits = text => /^(Connecting|Waiting|Stream lost)/.test(text);
function tile(camera) {
  const video = make("video",{muted:true,playsInline:true,autoplay:true}), reason = make("small"), headline = make("b");
  const sign = make("span",{className:"tileSign",innerHTML:icon("live")});
  const open = make("button",{className:"tileOpen",onclick:() => { if (!arrange.on) openCamera(camera,open); }});
  const hide = make("button",{className:"tileHide",title:"Hide from grid",innerHTML:icon("hide"),onclick:() => hideCamera(camera.id)});
  hide.setAttribute("aria-label","Hide "+camera.name+" from grid");
  const label = make("span",{className:"tileName"},make("i"),make("b",{textContent:camera.name}));
  if (camera.v380) label.append(make("small",{textContent:"V380"}));
  const go = make("button",{className:"tileGo",tabIndex:-1,onclick:() => openCamera(camera,go)},"Open live",make("small",{textContent:"Hold to enlarge"}));
  const back = make("button",{className:"tileBack",title:"Back to the grid (Esc)",innerHTML:icon("close")});
  back.setAttribute("aria-label","Back to the grid");
  const extra = arrange.controls(camera.id,camera.name);
  const node = make("div",{className:"gridTile"},video,make("span",{className:"tileState"},sign,headline,reason),open,label,
    go,back,hide,...extra.nodes);
  node.dataset.id = camera.id;
  let source = null, buffer = null, waiting = [], address = "", halves = [];
  /** Show the two lenses next to each other. They are drawn from the one video, which stays behind them. */
  function split(on) {
    if (on===!!halves.length) return;
    halves.forEach(c => c.remove());
    halves = on ? [0,1].map(() => make("canvas",{className:"lens"})) : [];
    video.after(...halves);
    node.classList.toggle("dual",on);
  }
  /** Large, on one spot of one lens; or back to normal with null. */
  function grow(spot) {
    node.classList.toggle("big",!!spot);
    go.tabIndex = spot ? 0 : -1;
    halves.forEach((c,i) => c.classList.toggle("other",!!spot && i!==spot.lens));
    if (!spot) return;
    node.style.setProperty("--x",spot.x*100+"%");
    node.style.setProperty("--y",spot.y*100+"%");
  }
  let ended = null, now = "";
  function draw(on) {
    ended?.();
    ended = on ? eachFrame(video,() => halves.forEach((c,i) => drawLenses(c,video,[i]))) : null;
  }
  function shape() {
    if (!video.videoWidth) return;
    const lenses = lensesOf(video), changed = knownLenses.get(camera.id)!==lenses;
    knownLenses.set(camera.id,lenses);
    split(lenses===2);
    node.classList.toggle("tall",lenses===1 && video.videoWidth/video.videoHeight<1.2);
    draw(lenses===2);
    if (changed) applyLayout();
  }
  video.onresize = video.onloadedmetadata = shape;
  /** Put the tile in a state: live, wait or bad. Without a picture it says why. */
  function say(state,text="") {
    const again = text.startsWith("Stream lost");
    node.dataset.state = state;
    headline.textContent = state==="bad" ? "No picture" : again ? "Reconnecting…" : "Connecting…";
    reason.textContent = state==="bad" ? text : again ? "The stream was interrupted." : /V380/.test(text) ? "Through V380’s servers" : "";
    now = state==="live" ? "live" : state==="bad" ? "no picture: "+text : "connecting";
    describe();
    countLive();
  }
  /** What the tile does when it is chosen: that differs while arranging. */
  function describe() { open.setAttribute("aria-label",arrange.on ? "Move "+camera.name+" with the arrow keys" : "Open "+camera.name+", "+now); }
  function drop() {
    source = buffer = null;
    waiting = [];
    node.classList.remove("on");
    draw(false);
    if (address) { URL.revokeObjectURL(address); address = ""; video.removeAttribute("src"); video.load(); }
  }
  function pump() {
    if (!buffer || buffer.updating) return;
    try {
      const ranges = buffer.buffered;
      if (ranges.length) {
        const end = ranges.end(ranges.length-1), behind = end-video.currentTime;
        if (behind>2 || behind<0) video.currentTime = Math.max(0,end-.2);
        video.playbackRate = behind>.6 ? 1.08 : 1;
        if (video.paused) video.play().catch(() => {});
        if (video.currentTime-12>ranges.start(0)+10) return buffer.remove(0,video.currentTime-12);
      }
      if (waiting.length) buffer.appendBuffer(waiting.shift());
    } catch { drop(); say("bad","Video error"); }
  }
  video.onplaying = video.onloadeddata = () => { node.classList.add("on"); say("live"); };
  split(knownLenses.get(camera.id)===2);
  say("wait");
  return {node,drop,grow,describe,size:extra.show,shape:() => !video.videoWidth ? WIDE : video.videoWidth/video.videoHeight*(halves.length || 1),id:camera.id,name:camera.name,lenses:() => knownLenses.get(camera.id) || 1,
    status(text) {
      if (text==="Live" || text==="Waiting for video" && source) return;
      if (source) drop();
      say(waits(text) ? "wait" : "bad",text.replace("Cannot open video stream - ",""));
    },
    format(codec) {
      drop();
      say("wait");
      const type = 'video/mp4; codecs="'+codec+'"';
      if (!window.MediaSource?.isTypeSupported(type)) return say("bad",type.includes("hvc1") ? "This device cannot play H.265 video" : "This device cannot play this camera’s video");
      const mine = source = new MediaSource();
      address = video.src = URL.createObjectURL(source);
      source.addEventListener("sourceopen",() => {
        if (mine!==source) return;
        buffer = source.addSourceBuffer(type);
        buffer.addEventListener("updateend",pump);
        pump();
      },{once:true});
    },
    video(data) {
      if (!source) return;
      waiting.push(data);
      if (waiting.length>200) { drop(); return say("bad","Too slow for this device"); }
      pump();
    }};
}

async function openCamera(camera,button) {
  if (!camera.active && recording && !confirm("Switching cameras stops the recording. Continue?")) return;
  button.disabled = true;
  try {
    goFull(false);
    if (camera.active) return location.hash = "#live";
    const status = await api("/api/status");
    if (camera.v380 && status.server!=="v380") await api("/api/server",{to:"v380"});
    await api("/api/cameras/select",{id:camera.v380 ? +camera.id.slice(5) : camera.id});
    current = null;
    location.hash = "#live";
    reconnect(); refresh();
  } catch(e) { toast(e.message); }
  finally { button.disabled = false; }
}

function show({cameras:list,twice}) {
  arrange.cancel();
  tiles.forEach(t => t.drop());
  tiles = list.map(tile);
  box.replaceChildren(...tiles.map(t => t.node));
  sortNodes();
  answered = true;
  note.textContent = list.length===1 ? "Add another camera to see them side by side." : "";
  if (twice) note.append("Is one of these cameras showing twice? Choose it under “Same camera on V380”. ",
    make("button",{textContent:"Open V380 Servers",onclick:() => window.setUpServer("v380",false)}));
  renderHidden();
  applyLayout();
}
$("#gridHidden").onclick = () => {
  const m = $("#gridHiddenMenu"), open = m.hidden;
  m.hidden = !open;
  $("#gridHidden").setAttribute("aria-expanded",String(open));
};
document.addEventListener("click",e => {
  const w = $("#gridHiddenWrap");
  if (w && !w.hidden && !w.contains(e.target)) { $("#gridHiddenMenu").hidden = true; $("#gridHidden").setAttribute("aria-expanded","false"); }
});
async function watch() {
  const mine = ++turn, decoder = new TextDecoder();
  control?.abort();
  control = new AbortController();
  const signal = control.signal;
  try {
    const response = await fetch("/api/grid",{signal});
    if (!response.ok) throw Error();
    const reader = response.body.getReader();
    // Parts can arrive cut anywhere: collect until one is whole.
    let have = new Uint8Array(0);
    while (mine===turn) {
      const {value,done} = await reader.read();
      if (done || mine!==turn) break;
      const all = new Uint8Array(have.length+value.length);
      all.set(have); all.set(value,have.length);
      let at = 0;
      while (all.length-at>=6) {
        const size = new DataView(all.buffer).getUint32(at+2);
        if (all.length-at-6<size) break;
        const camera = tiles[all[at]], kind = all[at+1], data = all.slice(at+6,at+6+size);
        at += 6+size;
        if (kind===0) show(JSON.parse(decoder.decode(data)));
        else if (kind===1) camera?.status(decoder.decode(data));
        else if (kind===2) camera?.format(decoder.decode(data));
        else if (kind===3) camera?.video(data);
      }
      have = all.slice(at);
    }
  } catch {}
  if (mine!==turn) return;
  // It ends when the cameras change. Ask again, but not in a rush when v380 Viewer itself is gone or there are none.
  setTimeout(() => { if (mine===turn) watch(); },tiles.length ? 1000 : 4000);
}
function stop() { turn++; control?.abort(); tiles.forEach(t => t.drop()); }
let on = false;
function follow() {
  const want = document.body.dataset.page==="grid" && !document.hidden;
  if (want===on) return;
  on = want;
  if (document.body.dataset.page!=="grid") { goFull(false); arrange.toggle(false); shrink(); }
  if (on) watch(); else stop();
}
document.addEventListener("page",follow);
document.addEventListener("v380",() => { if (on) watch(); });
document.addEventListener("visibilitychange",follow);
const addCamera = () => { goFull(false); openSettings(true); };
$("#gridAdd").onclick = addCamera;
$("#gridEmptyDo").onclick = () => tiles.length ? showAll() : addCamera();
follow();
})();
