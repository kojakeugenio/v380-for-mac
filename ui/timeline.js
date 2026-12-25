// The day under the player: every recording at its own time, from midnight to midnight.
const DAY = 86400;
const LABEL_STEPS = [300,600,900,1800,3600,7200,10800,14400,21600], LABEL_ROOM = 64;
/** Seconds since midnight of "13:49:41". */
const secondsOf = clock => clock.split(":").reduce((all,part,i) => all+part*[3600,60,1][i],0);
/** "13:49:41" for seconds since midnight. */
function clockOf(second) {
  const s = Math.floor(Math.min(DAY-1,Math.max(0,second)));
  return [s/3600,s/60%60,s%60].map(n => String(Math.floor(n)).padStart(2,"0")).join(":");
}
/** How a time is shown: "1:49:41 PM" for "13:49:41", "1:49 PM" for "13:49". */
function clock12(clock) {
  const [hour,...rest] = clock.split(":");
  return [hour%12 || 12,...rest].join(":")+(hour<12 ? " AM" : " PM");
}
/** Seconds between two labels when the whole day is `width` pixels wide, so that they never touch. */
const labelStep = width => LABEL_STEPS.find(step => step/DAY*width>=LABEL_ROOM) ?? LABEL_STEPS.at(-1);
/** Which clip is meant at this second: the one that covers it (the later of two), otherwise the closest. -1 without clips. */
function nearestClip(items,second) {
  const away = c => Math.max(c.start-second,second-c.start-c.seconds,0);
  return items.reduce((best,c,i) => {
    if (best<0) return i;
    const closer = away(c)-away(items[best]);
    return closer<0 || !closer && c.start>items[best].start ? i : best;
  },-1);
}
/** Left and width in percent of the day. A clip that runs past midnight stops there. */
function placeOf({start,seconds}) {
  const left = Math.min(DAY,Math.max(0,start));
  return {left:left/DAY*100,width:(Math.min(DAY,left+seconds)-left)/DAY*100};
}
/**
 * Draw the day in `box`. `pick(item)` runs when the user chooses a clip, `preview(item)` gives its small picture.
 * An item is {start,seconds,motion,name}, with start in seconds since midnight.
 */
function dayTimeline(box,{pick,preview}) {
  const ZOOM_KEY = "cam-timeline-zoom", ZOOMS = ["1","4","24"];
  const part = (className,...children) => { const n = document.createElement("div"); n.className = className; n.append(...children); return n; };
  const labels = part("lineLabels"), later = part("lineLater"), marks = part("lineMarks"), head = part("lineHead");
  const lane = part("lineLane",later,marks), inner = part("lineInner",labels,lane,head), scroll = part("lineScroll",inner);
  const tipPicture = part("tipPicture"), tipText = part("tipText"), tip = part("lineTip",tipPicture,tipText);
  const zooms = [...document.querySelectorAll("#lineZoom button")];
  let items = [], chosen = null, at = null, zoom = "1", tipFor = null, shown = "";
  try { const kept = localStorage.getItem(ZOOM_KEY); if (ZOOMS.includes(kept)) zoom = kept; } catch {}
  tip.hidden = head.hidden = true;
  box.append(scroll,tip);

  const secondAt = x => { const r = inner.getBoundingClientRect(); return (x-r.left)/r.width*DAY; };
  const centre = second => { scroll.scrollLeft = second/DAY*inner.offsetWidth-scroll.clientWidth/2; };
  const inView = (second,edge=0) => { const x = second/DAY*inner.offsetWidth-scroll.scrollLeft; return x>=edge && x<=scroll.clientWidth-edge; };
  /** Bring a moment into view, only when it is outside. */
  const reveal = second => { if (!inView(second,24)) centre(second); };
  function drawLabels() {
    const step = labelStep(inner.offsetWidth || 1);
    if (labels.dataset.step===String(step)) return;
    labels.dataset.step = step;
    labels.replaceChildren(...Array.from({length:DAY/step},(_,i) => {
      const label = part("lineLabel",clock12(clockOf(i*step).slice(0,5)));
      label.style.left = i*step/DAY*100+"%";
      return label;
    }));
  }
  function drawZoom() {
    for (const b of zooms) b.setAttribute("aria-pressed",b.value===zoom);
    inner.style.width = zoom*100+"%";
    scroll.classList.toggle("zoomed",zoom!=="1");
    drawLabels();
  }
  for (const b of zooms) b.onclick = () => {
    const middle = at ?? items[chosen]?.start ?? (zoom==="1" ? items[0]?.start : null) ?? (scroll.scrollLeft+scroll.clientWidth/2)/inner.offsetWidth*DAY;
    zoom = b.value;
    try { localStorage.setItem(ZOOM_KEY,zoom); } catch {}
    drawZoom();
    centre(middle);
  };
  function hideTip() { tip.hidden = true; tipFor = null; }
  lane.addEventListener("pointermove",e => {
    const item = items[nearestClip(items,secondAt(e.clientX))];
    if (!item || e.pointerType==="touch") return hideTip();
    if (tipFor!==item) {
      tipFor = item;
      tipPicture.replaceChildren(...[preview(item)].filter(Boolean));
      tipText.textContent = clock12(clockOf(item.start));
      tip.classList.toggle("motion",item.motion);
    }
    tip.hidden = false;
    // Above the clip it stands for, and never past the edges.
    const around = box.getBoundingClientRect(), x = inner.getBoundingClientRect().left-around.left+placeOf(item).left/100*inner.offsetWidth;
    tip.style.left = Math.max(8,Math.min(around.width-tip.offsetWidth-8,x-tip.offsetWidth/2))+"px";
  });
  lane.addEventListener("pointerleave",hideTip);
  lane.addEventListener("click",e => {
    const item = items[nearestClip(items,secondAt(e.clientX))];
    hideTip();
    if (item) pick(item);
  });
  // A mouse wheel only goes up and down: let it move along the day.
  scroll.addEventListener("wheel",e => {
    if (zoom==="1" || Math.abs(e.deltaX)>Math.abs(e.deltaY)) return;
    e.preventDefault();
    scroll.scrollLeft += e.deltaY;
  },{passive:false});
  scroll.addEventListener("scroll",hideTip,{passive:true});
  new ResizeObserver(drawLabels).observe(inner);
  drawZoom();

  /** The moment being played, in seconds since midnight, or null. The view follows it until the user looks elsewhere. */
  function move(second) {
    const following = at===null || inView(at);
    at = second;
    head.hidden = second===null;
    if (second===null) return;
    head.style.left = Math.min(DAY,second)/DAY*100+"%";
    if (zoom!=="1" && following) reveal(second);
  }
  /** Show these clips of `day`. `now` is where today has got to, or null for a day that is over. */
  function show({items:list,chosen:name,day,now}) {
    items = list;
    chosen = list.findIndex(c => c.name===name);
    hideTip();
    later.hidden = now===null;
    if (now!==null) later.style.left = now/DAY*100+"%";
    marks.replaceChildren(...list.map((c,i) => {
      const mark = part("lineMark"+(c.motion ? " motion" : "")+(i===chosen ? " chosen" : "")), {left,width} = placeOf(c);
      mark.style.left = left+"%";
      mark.style.width = width+"%";
      return mark;
    }));
    // Drawing the same day again must not take the user away from where they scrolled to.
    const first = items[chosen] || list[0], key = first ? day+(items[chosen]?.name || "") : "";
    if (first && zoom!=="1" && key!==shown) reveal(first.start);
    shown = key;
  }
  return {show,move};
}
