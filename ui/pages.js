// Playback and Events pages, the clip player, and the Recents strip on the live page.
(() => {
const make = (tag, props={}, ...children) => {
  const node = Object.assign(document.createElement(tag),props);
  node.append(...children);
  return node;
};
const isCloud = name => /^cloud_/.test(name);
const isSd = name => /^sd_/.test(name);
const pad2 = n => String(n).padStart(2,"0");
// SD recordings carry the camera's own clock as seconds "local as if UTC", so read them back in UTC.
const sdWhen = s => { const d = new Date(s*1000);
  return {day:[d.getUTCFullYear(),pad2(d.getUTCMonth()+1),pad2(d.getUTCDate())].join("-"),
    clock:[d.getUTCHours(),d.getUTCMinutes(),d.getUTCSeconds()].map(pad2).join(":"), hour:pad2(d.getUTCHours())}; };
const parts = name => {
  if (isCloud(name)) {
    const [,,,d,t] = name.split("_");
    return {day:[d.slice(0,4),d.slice(4,6),d.slice(6)].join("-"),clock:t.match(/../g).join(":")};
  }
  const [,day,clock] = name.replace(/\.\w+$/,"").split("_"); return {day,clock:clock.replaceAll("-",":")}; };
const iso = d => [d.getFullYear(),d.getMonth()+1,d.getDate()].map(n => String(n).padStart(2,"0")).join("-");
function dayName(day) {
  const now = new Date(), before = new Date(now.getFullYear(),now.getMonth(),now.getDate()-1);
  if (day===iso(now)) return "Today";
  if (day===iso(before)) return "Yesterday";
  const [y,m,d] = day.split("-").map(Number);
  return new Date(y,m-1,d).toLocaleDateString("en-GB",{weekday:"short",day:"numeric",month:"short",year:"numeric"});
}
const clipTitle = clip => dayName(parts(clip.name).day)+", "+clock12(parts(clip.name).clock);
const kind = clip => clip.motion ? "Motion" : "Recording";
const megabytes = clip => (clip.size/1048576).toFixed(1)+" MB";

// ---------- pages ----------
const PAGES = ["live","grid","playback","events"];
const PAGE_KEY = "cam-page";
let lastPage = "live";
// Open where the user left off, when that was the grid.
try { if (!location.hash && localStorage.getItem(PAGE_KEY)==="grid") history.replaceState(null,"","#grid"); } catch {}
let page = "live", clips = [], failure = "", chosen = null;
function route() {
  const [name,clip] = location.hash.slice(1).split("/");
  const next = PAGES.includes(name) ? name : "live";
  const moved = next!==page;
  page = next;
  document.body.dataset.page = page;
  try { localStorage.setItem(PAGE_KEY,page); } catch {}
  for (const p of ["grid","playback","events"]) $("#"+p+"Page").hidden = p!==page;
  for (const a of document.querySelectorAll(".rail a")) {
    a.hash==="#"+page ? a.setAttribute("aria-current","page") : a.removeAttribute("aria-current");
  }
  document.title = (page==="live" ? "" : page[0].toUpperCase()+page.slice(1)+" · ")+"v380 Viewer";
  if (moved) {
    scrollTo(0,0);
    if (page==="grid" || lastPage==="grid") { hasFrame = false; updateVideo(); startStream(); }
    lastPage = page;
    document.dispatchEvent(new Event("page"));
  }
  if (page==="playback") {
    const wanted = clip ? decodeURIComponent(clip) : null;
    if (wanted) showSourceOf(wanted);
    if (wanted!==chosen) { chosen = wanted; wanted ? play(wanted) : idle(); }
  } else { chosen = null; idle(); }
  if (page==="playback" || page==="events") load(); else drawRecents();
}
/** Turn the list to where this recording is, so that it is in it. */
function showSourceOf(name) {
  source = isCloud(name) ? "cloud" : isSd(name) ? "sd" : "device";
  if (source!=="device") return;
  const {day,motion} = namedEntry(name);
  if (deviceDay && deviceDay!==day) deviceDay = day;
  if (filter!=="all" && motion!==(filter==="motion")) filter = "all";
}
const open = clip => { location.hash = "#playback/"+encodeURIComponent(clip.name); };
window.addEventListener("hashchange",route);

// ---------- clips ----------
let asked = 0;
async function load() {
  const mine = ++asked;
  try {
    const response = await fetch("/api/clips"), data = await response.json();
    if (mine!==asked) return;
    failure = response.ok ? "" : data.error || "Recordings are unavailable.";
    clips = data.clips || [];
  } catch {
    if (mine!==asked) return;
    failure = "Recordings are unavailable. Is v380 Viewer still running?";
  }
  draw();
}
function draw() { drawRecents(); drawPlayback(); drawEvents(); }
function picture(clip) {
  const address = "/api/thumb?name="+encodeURIComponent(clip.name), image = make("img",{alt:"",loading:"lazy",src:address});
  image.onerror = async () => { image.onerror = () => image.remove(); if (await makeThumb(clip.name,address)) image.src = address+"&new"; else image.remove(); };
  return image;
}
/** Take a small picture from a recording once, one recording at a time, and keep it. */
let thumbs = Promise.resolve();
const made = new Map();
function makeThumb(name,address) {
  if (made.has(name)) return made.get(name);
  const job = thumbs.then(async () => {
    const v = make("video",{muted:true,preload:"auto",src:"/api/clip?name="+encodeURIComponent(name)});
    const event = type => new Promise((done,fail) => { v.addEventListener(type,done,{once:true}); v.addEventListener("error",fail,{once:true}); setTimeout(fail,6000); });
    try {
      await event("loadeddata");
      const there = event("seeked");
      v.currentTime = v.duration/3;
      await there;
      const c = make("canvas",{width:320,height:Math.round(320*v.videoHeight/v.videoWidth)});
      c.getContext("2d").drawImage(v,0,0,c.width,c.height);
      const picture = await new Promise(done => c.toBlob(done,"image/jpeg",.75));
      return (await fetch(address,{method:"POST",body:picture})).ok;
    } catch { return false; }
    finally { v.removeAttribute("src"); v.load(); }
  });
  thumbs = job;
  made.set(name,job);
  return job;
}
function card(clip) {
  const {day,clock} = parts(clip.name), b = make("button",{className:"clip"},picture(clip),
    make("span",{textContent:(page==="live" && day!==iso(new Date()) ? day.slice(5)+" " : "")+clock12(clock.slice(0,5))}));
  if (page==="live") {
    b.classList.toggle("motion",!!clip.motion);
    b.append(make("small",{textContent:kind(clip)}));
  }
  b.title = kind(clip)+" · "+clipTitle(clip)+(clip.camera ? " · "+clip.camera : "");
  b.setAttribute("aria-label",b.title);
  b.onclick = () => open(clip);
  return b;
}
/** What stands in for a list when there is nothing to show. */
function blocked() {
  if (failure) return [make("p",{className:"note",textContent:failure}),make("button",{textContent:"Try again",onclick:load})];
  return null;
}
function byDay(list, item, className) {
  const days = Map.groupBy ? Map.groupBy(list,c => parts(c.name).day) :
    list.reduce((m,c) => { const d = parts(c.name).day; return m.set(d,[...(m.get(d) || []),c]); },new Map());
  return [...days].map(([day,some]) => make("section",{className:"day"},
    make("h3",{textContent:dayName(day)}),make("div",{className},...some.map(item))));
}

// ---------- recents ----------
function drawRecents() {
  const box = $("#recentList"), message = (text,label,run) =>
    [make("p",{className:"note",textContent:text}),...(label ? [make("button",{textContent:label,onclick:run})] : [])];
  const cards = clips.slice(0,12).map(card);
  if (failure) return box.replaceChildren(...message(failure,"Try again",load));
  if (motion.error) return box.replaceChildren(...message(motion.error));
  if (!motion.on && !clips.some(c => c.motion)) return box.replaceChildren(...message("Save a clip on this device whenever something moves.","Turn on",
    () => saveMotion(true).then(() => toast("Motion clips on"),e => toast(e.message))),...cards);
  box.replaceChildren(...(cards.length ? cards : message("No clips yet. The next movement will appear here.")));
}
let shown = "";
document.addEventListener("motion",() => {
  const now = [motion.on,motion.saved,motion.error,recording,current?.id].join();
  $("#recentsTitle").textContent = motion.saving ? "Saving clip…" : "Recents";
  $("#eventsState").textContent = motion.saving ? "Saving a clip now" : "";
  if (now===shown) return;
  shown = now;
  load();
});

// ---------- playback page ----------
// Every source gives the same: its days, the chosen day, and that day's recordings, newest first. The list, the days and the timeline all draw from that.
let filter = "all", source = "device", deviceDay = "";
const lengths = new Map();      // seconds of the recordings opened so far, for files that do not say it themselves
const today = () => iso(new Date());
/** A recording of any source in one shape. */
function entry(name,{day,clock:at},{seconds=0,motion=false,label,camera="",size=0,still=""}) {
  return {name,day,clock:at,start:secondsOf(at),seconds:seconds || lengths.get(name) || 0,motion,label,camera,size,still};
}
const deviceEntry = c => entry(c.name,parts(c.name),{motion:c.motion,label:kind(c),camera:c.camera,size:c.size,still:"/api/thumb?name="+encodeURIComponent(c.name)});
const cloudEntry = c => entry(c.name,parts(c.name),{seconds:c.seconds,label:"Cloud video",size:c.size,still:"/api/cloud/thumb?name="+encodeURIComponent(c.name)});
const sdEntry = c => entry("sd_"+sd.camera+"_"+c.id+"_"+c.start,sdWhen(c.start),{seconds:Math.max(0,c.end-c.start),motion:c.kind===2,label:c.kind===2 ? "Motion" : "Recording"});
/** What is known from the name alone, before its list has arrived. */
const namedEntry = name => isSd(name) ? entry(name,sdWhen(+name.split("_")[3]),{label:"SD recording"}) :
  entry(name,parts(name),{motion:/^motion_/.test(name),label:isCloud(name) ? "Cloud video" : /^motion_/.test(name) ? "Motion" : "Recording"});
const signIn = {label:"Sign in to V380",run:() => window.setUpServer("v380",false)};

function deviceView() {
  const fits = clips.filter(c => filter==="all" || c.motion===(filter==="motion")).map(deviceEntry);
  const days = [...new Set(fits.map(c => c.day))].sort();
  if (!days.includes(deviceDay)) deviceDay = "";
  const items = fits.filter(c => !deviceDay || c.day===deviceDay);
  const note = failure ? {title:failure,label:"Try again",run:load,bad:true} : items.length ? null :
    clips.length ? {title:"Nothing matches this filter"} : {title:"No recordings yet",text:"Press Record on the Live page, or turn on motion clips in Events."};
  return {days,day:deviceDay,items,note,all:true};
}
function cloudView() {
  const hour = $("#cloudHour").value, items = cloud.clips.map(cloudEntry).filter(c => !hour || c.clock.startsWith(hour));
  const note = cloud.busy ? {title:"Getting the list from V380…",busy:true} :
    cloud.error ? {title:cloud.error,bad:!cloud.sign,...(cloud.sign ? signIn : {label:"Try again",run:() => openCloud()})} :
    items.length ? null : {title:"No cloud videos",text:"V380 has none for this camera."};
  return {days:cloud.sign ? [] : cloud.days,day:cloud.day,items:cloud.busy ? [] : items,note,hours:true};
}
function sdView() {
  const hour = $("#sdHour").value, items = sd.clips.map(sdEntry).filter(c => !hour || c.clock.startsWith(hour));
  const note = sd.busy ? {title:"Asking the camera for its recordings…",busy:true} :
    sd.error ? {title:sd.error,bad:!sd.sign,...(sd.sign ? signIn : {label:"Try again",run:() => openSd()})} :
    items.length ? null : {title:"No recordings",text:"This camera’s card has none for these days."};
  return {days:sd.sign ? [] : sd.days,day:sd.day,items:sd.busy || sd.error ? [] : items,note,hours:true};
}
let view = {days:[],day:"",items:[],note:null}, lineDay = "";
const listed = () => view.items.find(c => c.name===chosen);
const chosenEntry = () => chosen ? listed() || namedEntry(chosen) : null;

function drawPlayback() {
  if (page!=="playback") return;
  if (source==="cloud" && !cloud.ready) return void openCloud();
  if (source==="sd" && !sd.ready) return void openSd();
  for (const b of document.querySelectorAll("#clipSource button")) b.setAttribute("aria-pressed",b.value===source);
  for (const b of document.querySelectorAll("#clipFilter button")) b.setAttribute("aria-pressed",b.value===filter);
  $("#clipFilter").hidden = source!=="device";
  $("#cloudPick").hidden = source!=="cloud" || cloud.sign;
  $("#sdPick").hidden = source!=="sd" || sd.sign;
  $("#cloudCamera").hidden = $("#cloudAgain").hidden = !$("#cloudCamera").options.length;
  $("#cloudHour").hidden = $("#cloudHour").options.length<2;
  $("#sdHour").hidden = $("#sdHour").options.length<2;
  view = {device:deviceView,cloud:cloudView,sd:sdView}[source]();
  $("#clipCount").textContent = view.items.length ? view.items.length+(view.items.length===1 ? " recording" : " recordings") : "";
  drawDays();
  drawList();
  drawLine();
  drawPlayer();
}
function pickDay(day) {
  if (source==="cloud") { cloud.day = day; $("#cloudHour").value = ""; openCloud("day"); }
  else {
    if (source==="sd") { sd.day = day; $("#sdHour").value = ""; sdPickDay(); } else deviceDay = day;
    drawPlayback();
  }
  $("#clipList").scrollTop = 0;
}
$("#allDays").onclick = () => pickDay("");

let drawnDays = "";
function drawDays() {
  const strip = $("#dayStrip"), key = source+view.days.join();
  $("#clipDays").hidden = !view.days.length;
  $("#allDays").hidden = !view.all || view.days.length<2;
  const fresh = key!==drawnDays;
  drawnDays = key;
  if (fresh) strip.replaceChildren(...view.days.map(day => {
    const [y,m,d] = day.split("-").map(Number), date = new Date(y,m-1,d);
    const b = make("button",{className:"dayChip",value:day,title:dayName(day),onclick:() => pickDay(day)},
      day===today() ? "Today" : date.toLocaleDateString("en-GB",{weekday:"short"}),make("small",{textContent:date.toLocaleDateString("en-GB",{day:"numeric",month:"short"})}));
    b.setAttribute("aria-label",dayName(day));
    return b;
  }));
  let picked = null;
  for (const b of $("#clipDays").querySelectorAll("button")) { const on = b.value===view.day; b.setAttribute("aria-pressed",on); if (on && b.value) picked = b; }
  // The newest day is on the right, as on the timeline.
  if (fresh) strip.scrollLeft = strip.scrollWidth;
  if (!picked) return moreDays();
  const a = strip.getBoundingClientRect(), b = picked.getBoundingClientRect();
  if (b.left<a.left || b.right>a.right) strip.scrollLeft += b.left-a.left-(a.width-b.width)/2;
  moreDays();
}
/** Fade the side where more days are. */
function moreDays() {
  const strip = $("#dayStrip"), left = strip.scrollLeft;
  strip.classList.toggle("moreLeft",left>2);
  strip.classList.toggle("moreRight",left+strip.clientWidth<strip.scrollWidth-2);
}
$("#dayStrip").addEventListener("scroll",moreDays,{passive:true});
$("#dayStrip").addEventListener("wheel",e => {
  const strip = $("#dayStrip");
  if (strip.scrollWidth<=strip.clientWidth || Math.abs(e.deltaX)>Math.abs(e.deltaY)) return;
  e.preventDefault();
  strip.scrollLeft += e.deltaY;
},{passive:false});

/** The middle of an empty list or player: a sign, what is going on, and what to do about it. */
function nothing({title,text,label,run,busy,bad}) {
  const box = make("div",{className:"nothing"+(busy ? " busy" : "")});
  box.innerHTML = '<svg aria-hidden="true"><use href="#i-'+(bad ? "warn" : busy ? "again" : "play")+'"/></svg>';
  box.append(make("strong",{textContent:title}),...(text ? [make("p",{textContent:text})] : []),...(label ? [make("button",{className:"btn",textContent:label,onclick:run})] : []));
  return box;
}
function still(item) {
  if (!item.still) return "";
  if (source==="device") return picture(item);
  const image = make("img",{alt:"",loading:"lazy",src:item.still});
  image.onerror = () => image.remove();
  return image;
}
function row(item) {
  const length = item.seconds ? clock(item.seconds) : "", sort = make("small",{},make("i",{className:"kind"+(item.motion ? " motion" : "")}),item.label);
  const b = make("button",{className:"clipRow",onclick:() => open(item)}), time = make("b",{textContent:clock12(item.clock)});
  b.dataset.name = item.name;
  // The camera sends no pictures of what is on its card: a short line says as much.
  if (!item.still) {
    b.classList.add("slim");
    b.append(time,sort,make("em",{textContent:length}));
    return b;
  }
  const small = make("span",{className:"clip",innerHTML:'<svg aria-hidden="true"><use href="#i-play"/></svg>'});
  small.append(still(item),...(length && source!=="device" ? [make("em",{textContent:length})] : []));
  b.append(small,make("span",{className:"clipText"},time,sort,make("small",{textContent:[item.camera,item.size ? megabytes(item) : ""].filter(Boolean).join(" · ")})));
  return b;
}
/** The page draws again whenever a clip arrives. A list that did not change keeps its place, its pictures and the focus. */
const BUSY_HOUR = 3;
let drawnList = "";
function drawList() {
  const box = $("#clipList"), {items,note} = view, key = JSON.stringify([source,note?.title,items.map(c => c.name)]);
  if (key!==drawnList) {
    const at = box.scrollTop, groups = new Map(), hours = new Set(items.map(c => c.clock.slice(0,2))).size;
    // Hours help in a full day; with a clip here and there they would only be in the way.
    const byHour = view.hours && items.length>=hours*BUSY_HOUR;
    for (const c of items) { const g = byHour ? clock12(c.clock.slice(0,2)+":00") : dayName(c.day); groups.set(g,[...(groups.get(g) || []),c]); }
    box.replaceChildren(...(note ? [nothing(note)] : [...groups].map(([name,some]) => make("section",{className:"day"},
      make("h3",{},name,make("small",{textContent:some.length})),make("div",{className:"clipRows"},...some.map(row))))));
    box.scrollTop = at;
    drawnList = key;
  }
  markRow();
}
let marked = null;
function markRow() {
  const box = $("#clipList");
  let now = null;
  for (const b of box.querySelectorAll(".clipRow")) {
    if (b.dataset.name===chosen) { now = b; b.setAttribute("aria-current","true"); } else b.removeAttribute("aria-current");
  }
  if (!now || marked===chosen) { if (!chosen) marked = null; return; }
  marked = chosen;
  // Only the list itself moves. On a phone the whole page is the list: leave it where the user is.
  const a = now.getBoundingClientRect(), b = box.getBoundingClientRect();
  if (box.scrollHeight<=box.clientHeight) return;
  if (a.top<b.top+44) box.scrollTop += a.top-b.top-44;
  else if (a.bottom>b.bottom-12) box.scrollTop += a.bottom-b.bottom+12;
}

// The day under the player.
const line = dayTimeline($("#dayLine"),{pick:item => open(item),preview:item => still(item) || null});
function drawLine() {
  const picked = listed(), near = view.day || (picked || view.items[0])?.day || "";
  const items = view.items.filter(c => c.day===near), at = view.days.indexOf(near);
  lineDay = near;
  // Only a list that did arrive can say there is nothing.
  $("#lineDay").textContent = near ? dayName(near) : view.note?.busy || view.note?.run ? "Timeline" : "No recordings";
  $("#lineCount").textContent = items.length ? items.length+(items.length===1 ? " recording" : " recordings") : "";
  $("#dayBack").disabled = at<1;
  $("#dayOn").disabled = at<0 || at===view.days.length-1;
  line.show({items,chosen,day:source+near,now:near===today() ? secondsOf(new Date().toLocaleTimeString("en-GB")) : null});
  line.move(picked && picked.day===near ? picked.start+player.currentTime : null);
}
$("#dayBack").onclick = () => pickDay(view.days[view.days.indexOf(lineDay)-1]);
$("#dayOn").onclick = () => pickDay(view.days[view.days.indexOf(lineDay)+1]);

/** Older and newer than the one playing, in the list as it is shown. */
function beside(step) {
  const at = view.items.findIndex(c => c.name===chosen);
  return at<0 ? undefined : view.items[at+step];
}
function go(step) { const item = beside(step); if (item) open(item); }
function drawPlayer() {
  $("#older").disabled = !beside(1);
  $("#newer").disabled = !beside(-1);
  const item = chosenEntry();
  if (item) {
    $("#playerTitle").textContent = dayName(item.day)+", "+clock12(item.clock);
    $("#playerMeta").textContent = [item.label,item.camera,item.size ? megabytes(item) : ""].filter(Boolean).join(" · ");
    return;
  }
  const newest = view.items[0];
  if (newest) tell("empty","Pick a recording","Choose one from the list, or a moment on the timeline.",{label:"Play the latest",run:() => open(newest)});
  else tell("empty","Recordings play here");
}

for (const b of document.querySelectorAll("#clipSource button")) b.onclick = () => { source = b.value; $("#clipList").scrollTop = 0; drawPlayback(); };
for (const b of document.querySelectorAll("#clipFilter button")) b.onclick = () => { filter = b.value; $("#clipList").scrollTop = 0; drawPlayback(); };
window.showCloud = () => { source = "cloud"; location.hash==="#playback" ? drawPlayback() : location.hash = "#playback"; };
/** Offer the hours that have recordings, and keep the one that was picked. */
function fillHours(pick,items,every) {
  const before = pick.value, hours = [...new Set(items.map(c => c.clock.slice(0,2)))].sort();
  pick.replaceChildren(make("option",{value:"",textContent:every}),...hours.map(h => make("option",{value:h,textContent:clock12(h+":00")+" – "+clock12(h+":59")})));
  if (hours.includes(before)) pick.value = before;
}

// Videos the camera saved on V380's cloud.
const cloud = {asked:0,ready:false,busy:false,error:"",sign:false,days:[],day:"",clips:[]};
async function openCloud(fresh) {
  const mine = ++cloud.asked, now = () => mine===cloud.asked;
  Object.assign(cloud,{busy:true,ready:true,error:"",sign:false,clips:[]});
  drawPlayback();
  try {
    if (fresh!=="day") {
      const v = await api("/api/v380");
      if (!now()) return;
      if (!v.signed_in) { cloud.sign = true; throw new Error("Sign in to V380 to see your cloud videos."); }
      const pick = $("#cloudCamera"), live = v.devices.find(d => d.id.toString(16).padStart(8,"0")===current?.id);
      const before = +pick.value || (chosen && isCloud(chosen) ? +chosen.split("_")[1] : 0) || live?.id || v.chosen || v.viewing;
      pick.replaceChildren(...v.devices.map(d => make("option",{value:d.id,textContent:d.name+" ("+d.id+")"})));
      if (v.devices.some(d => d.id===before)) pick.value = before;
      const {days} = await api("/api/cloud/days?camera="+pick.value);
      if (!now()) return;
      cloud.days = [...days].sort();
      const wanted = chosen && isCloud(chosen) ? parts(chosen).day : cloud.day;
      cloud.day = cloud.days.includes(wanted) ? wanted : cloud.days.at(-1) || "";
    }
    if (cloud.day) {
      const {clips} = await api("/api/cloud/clips?camera="+$("#cloudCamera").value+"&day="+cloud.day);
      if (!now()) return;
      cloud.clips = clips;
      fillHours($("#cloudHour"),clips.map(cloudEntry),"Any time");
    }
  } catch(e) {
    if (!now()) return;
    cloud.error = e.message;
    if (/Sign in to V380/.test(e.message)) cloud.sign = true;
  }
  cloud.busy = false;
  if (source==="cloud") drawPlayback();
}
// The days on screen are the other camera's: they go at once, before anyone picks one.
$("#cloudCamera").onchange = () => { $("#cloudHour").value = ""; cloud.days = []; openCloud(); };
$("#cloudHour").onchange = () => { drawPlayback(); $("#clipList").scrollTop = 0; };
$("#cloudAgain").onclick = () => openCloud();

// ---------- SD-card recordings ----------
// The list and the video both come straight from the camera over V380's relay.
const sd = {asked:0,ready:false,busy:false,error:"",sign:false,days:[],day:"",all:[],clips:[],camera:0};
function sdPickDay() {
  sd.clips = sd.all.filter(c => sdWhen(c.start).day===sd.day);
  fillHours($("#sdHour"),sd.clips.map(sdEntry),"Any time");
}
async function openSd() {
  const mine = ++sd.asked, now = () => mine===sd.asked;
  Object.assign(sd,{busy:true,ready:true,error:"",sign:false});
  drawPlayback();
  try {
    const v = await api("/api/v380");
    if (!now()) return;
    if (!v.signed_in) { sd.sign = true; throw new Error("Sign in to V380 so v380 Viewer can reach your cameras."); }
    const pick = $("#sdCamera"), only = v.devices.filter(d => d.old);
    if (!only.length) throw new Error("None of your cameras use the older SD format v380 Viewer can read yet.");
    const here = v.devices.find(d => d.id.toString(16).padStart(8,"0")===current?.id);
    const before = +pick.value || (chosen && isSd(chosen) ? +chosen.split("_")[1] : 0) || here?.id || only[0].id;
    pick.replaceChildren(...only.map(d => make("option",{value:d.id,textContent:d.name+" ("+d.id+")"})));
    if (only.some(d => d.id===before)) pick.value = before;
    const {clips} = await api("/api/sd/clips?camera="+pick.value+"&days="+$("#sdBack").value);
    if (!now()) return;
    sd.all = [...clips].sort((a,b) => b.start-a.start);
    sd.camera = +pick.value;
    sd.days = [...new Set(clips.map(c => sdWhen(c.start).day))].sort();
    const wanted = chosen && isSd(chosen) ? sdWhen(+chosen.split("_")[3]).day : sd.day;
    sd.day = sd.days.includes(wanted) ? wanted : sd.days.at(-1) || "";
    sdPickDay();
  } catch(e) {
    if (!now()) return;
    sd.error = e.message;
    if (/Sign in to V380/.test(e.message)) sd.sign = true;
  }
  sd.busy = false;
  if (source==="sd") drawPlayback();
}
$("#sdCamera").onchange = () => { $("#sdHour").value = ""; Object.assign(sd,{days:[],all:[],clips:[]}); openSd(); };
$("#sdHour").onchange = () => { drawPlayback(); $("#clipList").scrollTop = 0; };
$("#sdBack").onchange = () => openSd();
$("#sdAgain").onclick = () => openSd();
document.addEventListener("v380",() => {
  Object.assign(cloud,{ready:false,days:[],clips:[]});
  Object.assign(sd,{ready:false,days:[],all:[],clips:[]});
  $("#cloudCamera").replaceChildren(); $("#sdCamera").replaceChildren();
  drawPlayback();
});

// The recording comes in while it plays: `sdPlayer` keeps what is here, and has the camera begin elsewhere for the rest.
let reel = null;                // the SD recording that is playing
const leaveReel = () => { reel?.stop(); reel = null; };
const sdPlace = name => { const [,camera,clip,from] = name.split("_"); return {camera:+camera,clip:+clip,from:+from}; };
const sdAddress = (what,name,more="") => "/api/sd/"+what+"?"+new URLSearchParams(sdPlace(name))+more;
function playSd(name) {
  tell("busy","Connecting to the camera…");
  reel = sdPlayer(player,{
    camera:sdPlace(name).camera,
    url:second => sdAddress("stream",name,"&at="+second.toFixed(2)),
    length:() => chosen===name && chosenEntry()?.seconds || 0,
    saving:() => getting.has(name),
    note:toast,
    bad(text,busy) {
      if (chosen!==name) return;
      const other = busy && [...getting.keys()].find(n => isSd(n) && sdPlace(n).camera===sdPlace(name).camera);
      if (!other) return tell("bad","This recording can’t be played",text,{label:"Try again",run:() => play(name)});
      waiting = name;
      tell("busy","The camera is reading your download","It plays one recording at a time. This one starts when the download is done.",
        {label:"Stop the download",run:() => giveUp(other)});
    }
  });
}

// ---------- downloads ----------
// Videos that are not on this device yet are fetched first, which the button shows. The browser then saves them at once.
const ASK_EVERY = 600;
const LOOKED_AFTER = 6000;      // by then the server knows which downloads no page asks about any more
const getting = new Map();      // the recordings on their way, each with {share}: how much is here, 0 to 1
let waiting = "";               // the recording that plays when the camera is free again
let letGo = Promise.resolve();  // the last download that was given up: the camera hears that before the next one
function drawDownload() {
  const button = $("#downloadClip"), share = getting.get(chosen)?.share, on = share!==undefined, text = on ? Math.floor(100*share)+"%" : "Download";
  button.classList.toggle("getting",on);
  button.style.setProperty("--share",on ? 100*share+"%" : "0%");
  button.title = on ? "Stop the download" : "Download";
  button.setAttribute("aria-label",on ? "Downloading, "+text+". Press to stop" : "Download");
  button.querySelector("use").setAttribute("href",on ? "#i-close" : "#i-download");
  $("#downloadText").textContent = text;
}
function hand(address) {
  const link = make("a",{href:address,download:"",hidden:true});
  document.body.append(link);
  link.click();
  link.remove();
}
/** The download is over, one way or another. */
function settle(name) {
  getting.delete(name);
  drawDownload();
  const next = waiting;
  waiting = "";
  if (next && next===chosen) play(next);
}
const forget = name => { letGo = api("/api/sd/forget",sdPlace(name)).catch(e => toast(e.message)); };
function giveUp(name) {
  if (isSd(name)) forget(name);
  settle(name);
}
/** The length of an SD recording, once its list is here. */
const sdLength = name => { const {camera,clip,from} = sdPlace(name), c = sd.camera===camera && sd.all.find(c => c.id===clip && c.start===from); return c ? c.end-c.start : 0; };
/** `wanted` tells whether this is still the download the user asked for: it can be stopped, and asked for again. */
async function getSd(name,wanted) {
  await letGo;
  if (!wanted()) return;
  await api("/api/sd/save",sdPlace(name));
  if (!getting.has(name)) return forget(name);              // stopped before the camera had begun
  for (let first=true;wanted();first=false) {
    const state = await api(sdAddress("state",name)), seconds = sdLength(name);
    if (!wanted()) return;
    if (state.done) {
      if (!state.usable) throw new Error(state.error || "The camera would not send that recording.");
      if (state.error && state.seconds<seconds-5) toast("The camera broke off: only the first "+clock(state.seconds)+" of "+clock(seconds)+" could be saved.");
      return hand(sdAddress("download",name));
    }
    if (first) toast("Downloading from the camera. That takes about as long as the recording"+(seconds ? ": "+clock(seconds) : "")+".");
    getting.get(name).share = seconds ? Math.min(.99,state.seconds/seconds) : 0;
    drawDownload();
    await new Promise(go => setTimeout(go,ASK_EVERY));
  }
}
async function get(name) {
  const job = {share:0}, wanted = () => getting.get(name)===job;
  getting.set(name,job);
  drawDownload();
  try {
    if (isSd(name)) await getSd(name,wanted);
    else {
      await api("/api/cloud/fetch",{name});
      if (wanted()) hand("/api/download?name="+encodeURIComponent(name));
    }
  } catch(e) {
    if (wanted() && isSd(name)) forget(name);
    if (wanted()) toast(e.message);
  }
  if (wanted()) settle(name);
}
/** The window was closed during a download: go on with it, or the camera would be busy for nobody. */
setTimeout(async () => {
  const {downloads} = await api("/api/sd/downloads").catch(() => ({downloads:[]}));
  for (const p of downloads) { const name = ["sd",p.camera,p.clip,p.from].join("_"); if (!getting.has(name)) get(name); }
},LOOKED_AFTER);
$("#downloadClip").onclick = e => {
  if (!chosen || !(isSd(chosen) || isCloud(chosen))) return;  // it is on this device: the link does it
  e.preventDefault();
  if (getting.has(chosen)) giveUp(chosen); else get(chosen);
};
window.fileSaved = () => toast("Saved to your Downloads folder");   // called by the Mac app, which shows nothing itself

// ---------- events page ----------
$("#eventsSwitch").append(motionSwitch());
document.addEventListener("motion",() => { $("#eventsSwitch input").checked = motion.on; });
function drawEvents() {
  if (page!=="events") return;
  const list = clips.filter(c => c.motion), stop = blocked();
  $("#eventList").replaceChildren(...(stop || (list.length ? byDay(list,card,"clipGrid") : [make("p",{className:"note",
    textContent:motion.on ? "No clips yet. Movement in the picture will appear here." : "Turn on motion clips to record movement automatically."})])));
  const alerts = window.motionHistory;
  $("#tabAlerts").hidden = !alerts.length;
  $("#alertList").replaceChildren(...alerts.map(a => make("figure",{},make("img",{src:a.image,alt:"Motion preview"}),
    make("figcaption",{textContent:a.time+" · "+a.area+"% changed"}))));
}
function motionSwitch() {
  const row = make("div",{className:"setRow"});
  row.innerHTML = '<span class="rowText"><b>Save motion clips</b><small>Saved on this device only. The oldest are deleted after 5 GB.</small></span><input type="checkbox" class="switch" role="switch" aria-label="Save motion clips">';
  const input = row.lastChild;
  input.checked = motion.on;
  input.onchange = () => saveMotion(input.checked).catch(e => { input.checked = !input.checked; toast(e.message); });
  return row;
}
window.motionSwitch = motionSwitch;

// ---------- player ----------
const player = $("#player"), seek = $("#seek"), button = $("#pause"), elapsed = $("#elapsed"), box = $("#playerBox");
const MUTE_KEY = "cam-clip-muted", SKIP = 5;
let resume;
function clock(s) {
  const all = Math.floor(s), rest = String(all%60).padStart(2,"0"), minutes = Math.floor(all/60);
  return minutes<60 ? minutes+":"+rest : Math.floor(minutes/60)+":"+pad2(minutes%60)+":"+rest;
}
/** Say something over the picture: "empty", "busy" or "bad". Nothing without a tone. */
function tell(tone,title="",text="",{label="",run=null}={}) {
  box.classList.toggle("noted",!!tone);
  if (!tone) return;
  const note = $("#playerNote");
  note.dataset.tone = tone;
  note.querySelector("use").setAttribute("href",tone==="bad" ? "#i-warn" : "#i-play");
  $("#noteTitle").textContent = title;
  $("#noteText").textContent = text;
  $("#noteDo").hidden = !run;
  $("#noteDo").textContent = label;
  $("#noteDo").onclick = run;
}
/** Seconds of the recording: from the video, or from the list while an SD recording still streams in. */
const wholeLength = () => Number.isFinite(player.duration) && player.duration>0 ? player.duration : 0;
const lengthNow = () => wholeLength() || chosenEntry()?.seconds || 0;
function empty() {
  player.pause();
  player.removeAttribute("src");
  player.removeAttribute("poster");
  player.load();
  box.classList.remove("buffering");
}
function idle() {
  leaveReel();
  goFull(false);
  empty();
  box.dataset.state = "empty";
}
function showAt(second) {
  const length = lengthNow(), item = chosenEntry(), done = length ? Math.min(100,100*second/length)+"%" : "0%";
  seek.style.setProperty("--progress",done);
  $("#clipList [aria-current]")?.style.setProperty("--at",done);
  elapsed.textContent = clock(second);
  $("#total").textContent = length ? clock(length) : "–:––";
  if (listed()?.day===lineDay) line.move(item.start+second);
}
function progress() {
  if (!chosen || resume!==undefined) return;
  seek.value = player.currentTime;
  showAt(player.currentTime);
}
function measure() {
  const whole = wholeLength();
  seek.max = lengthNow() || 1;
  seek.step = .01;
  seek.disabled = !whole;
  progress();
  if (!whole || lengths.has(chosen)) return;
  lengths.set(chosen,whole);
  if (page==="playback") drawPlayback();
}
function play(name) {
  leaveReel();
  empty();
  tell(null);
  resume = undefined;
  box.dataset.state = "open";
  seek.value = 0;
  seek.disabled = true;
  showAt(0);
  $("#downloadClip").href = "/api/download?name="+encodeURIComponent(name);
  $("#downloadClip").download = "";
  waiting = "";
  drawDownload();
  const keep = $("#keepClip"), query = "?name="+encodeURIComponent(name);
  keep.hidden = !isCloud(name);
  keep.disabled = false;
  keep.lastChild.textContent = "Save";
  if (isSd(name)) return playSd(name);
  player.poster = (isCloud(name) ? "/api/cloud/thumb" : "/api/thumb")+query;
  if (!isCloud(name)) {
    player.src = "/api/clip"+query;
    return player.play().catch(() => {});
  }
  // V380's servers are slow: say so, instead of a player that seems stuck.
  tell("busy","Getting the video from V380…");
  api("/api/cloud/fetch",{name}).then(() => {
    if (chosen!==name) return;
    player.src = "/api/clip"+query;
    player.play().catch(() => {});
  },e => { if (chosen===name) tell("bad","This video did not arrive",e.message,{label:"Try again",run:() => play(name)}); });
}
$("#keepClip").onclick = async () => {
  const b = $("#keepClip"), name = chosen;
  b.disabled = true;
  try { await api("/api/cloud/save",{name}); toast("Saved to this device"); if (chosen===name) b.lastChild.textContent = "Saved"; load(); }
  catch(e) { toast(e.message); if (chosen===name) b.disabled = false; }
};
player.onloadedmetadata = () => { player.playbackRate = +$("#rate").value; measure(); };
player.ondurationchange = () => { if (player.readyState) measure(); };
player.onloadeddata = () => tell(null);
player.ontimeupdate = progress;
player.onwaiting = () => box.classList.add("buffering");
for (const type of ["playing","canplay","seeked","pause"]) player.addEventListener(type,() => box.classList.remove("buffering"));
function showPlaying() {
  const still = player.paused, name = still ? "Play" : "Pause";
  box.classList.toggle("paused",still);
  button.querySelector("use").setAttribute("href",still ? "#i-start" : "#i-pause");
  button.setAttribute("aria-label",name);
  button.title = name+" (Space)";
}
player.onplay = player.onpause = showPlaying;
showPlaying();
player.onerror = () => { if (player.getAttribute("src")) tell("bad","This recording can’t be played here",
  (isCloud(chosen || "") || isSd(chosen || "") ? "" : "It was made by the older v380 Viewer. ")+"Press Download to watch it in your video player."); };
const toggle = () => { if (player.paused) player.play().catch(() => {}); else player.pause(); };
button.onclick = $("#bigPlay").onclick = toggle;
player.onclick = toggle;
$("#older").onclick = () => go(1);
$("#newer").onclick = () => go(-1);
$("#rate").onchange = () => { player.playbackRate = +$("#rate").value; };
function showSound() {
  $("#mute").setAttribute("aria-pressed",!player.muted);
  $("#mute use").setAttribute("href",player.muted ? "#i-mute" : "#i-sound");
}
$("#mute").onclick = () => {
  player.muted = !player.muted;
  try { localStorage.setItem(MUTE_KEY,player.muted); } catch {}
  showSound();
};
try { player.muted = localStorage.getItem(MUTE_KEY)==="true"; } catch {}
showSound();
const goFull = fullScreen(box,on => $("#playerFull").setAttribute("aria-label",on ? "Exit full screen" : "Full screen"));
const toggleFull = () => goFull(!box.classList.contains("full"));
$("#playerFull").onclick = toggleFull;
player.ondblclick = toggleFull;
seek.oninput = () => {
  resume ??= !player.paused;
  player.pause();
  player.currentTime = +seek.value;
  showAt(+seek.value);
};
seek.onchange = () => { const on = resume; resume = undefined; if (on) player.play().catch(() => {}); };
const skip = by => { if (!seek.disabled) player.currentTime = Math.max(0,Math.min(player.duration,player.currentTime+by)); };
const KEYS = {" ":toggle,k:toggle,ArrowLeft:() => skip(-SKIP),ArrowRight:() => skip(SKIP),p:() => go(1),n:() => go(-1),m:() => $("#mute").click(),f:toggleFull};
document.addEventListener("keydown",e => {
  const run = KEYS[e.key.length===1 ? e.key.toLowerCase() : e.key];
  if (!run || page!=="playback" || !chosen || $("dialog[open]") || e.ctrlKey || e.metaKey || e.altKey || /INPUT|SELECT/.test(e.target.tagName)) return;
  // Space presses the button that has the focus, except on the recording that is already open.
  if (e.key===" " && e.target.closest("button,a") && !e.target.closest(".clipRow[aria-current]")) return;
  e.preventDefault();
  run();
});
route();
})();
