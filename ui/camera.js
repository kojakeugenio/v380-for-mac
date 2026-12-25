// Settings stored in the camera itself: light, night vision, alarm, patrol and more.
(() => {
let cam = null;                 // latest values, or null while unavailable
let problem = "Waiting for the camera…";
let loading = null, turn = 0;

async function call(action, body={}) {
  const r = await fetch("/api/camera/"+action,{method:"POST",
    headers:{"Content-Type":"application/json","X-V380Viewer":"camera"},body:JSON.stringify(body)});
  const data = await r.json().catch(() => ({}));
  if (!r.ok) throw Object.assign(Error(data.error || "The camera did not answer."),{codeName:data.code});
  return data;
}
function load() {
  if (loading) return loading;
  const mine = turn;           // ignore the answer if the camera changes meanwhile
  return loading = call("read").then(data => { if (mine===turn) { cam = data; problem = ""; } },e => {
    if (mine!==turn) return;
    cam = null;
    problem = e.message;
  }).finally(() => { if (mine===turn) { loading = null; quick(); } });
}
/** One change, for the camera in view. The answer is dropped if another camera is in view by then. */
async function change(action, body) {
  const mine = turn;
  const data = await call(action,{...body,camera:current?.id});
  if (mine!==turn || !cam) return;
  Object.assign(cam,data);
  quick();
}
const save = (name, value) => change("set",{name,value});
const act = (name, position) => change("do",{name,position});

// ---------- small building blocks ----------
function el(tag, props={}, ...children) {
  const node = document.createElement(tag);
  for (const [k,v] of Object.entries(props)) k in node ? node[k] = v : node.setAttribute(k,v);
  node.append(...children);
  return node;
}
const icon = name => {
  const box = el("span");
  box.innerHTML = '<svg aria-hidden="true"><use href="#i-'+name+'"/></svg>';
  return box.firstChild;
};
/** Run one change with its control disabled; put the old value back if it fails. */
async function attempt(control, work, undo, done) {
  const parts = control.matches("button,input,select") ? [control] : [...control.querySelectorAll("button,input,select")];
  const free = parts.filter(p => !p.disabled);
  free.forEach(p => p.disabled = true);
  control.setAttribute("aria-busy","true");
  try { await work(); if (done) toast(done); return true; }
  catch(e) { undo?.(); toast(e.message); return false; }
  finally { free.forEach(p => p.disabled = false); control.removeAttribute("aria-busy"); }
}
function row(title, hint, control) {
  const id = "r"+Math.random().toString(36).slice(2);
  const text = el("span",{className:"rowText"},el("b",{id,textContent:title}));
  if (hint) text.append(el("small",{textContent:hint}));
  (control.matches("input,select,button,[role]") ? control : control.querySelector("input") || control).setAttribute("aria-labelledby",id);
  return el("div",{className:"setRow"},text,control);
}
const needs = (name, make) => name in cam ? [make()] : [];
// An older camera takes only a few commands, and does not say how its light and night vision are set.
const newer = make => cam.older ? [] : [make()];
function toggle(name, title, hint, sure) {
  const input = el("input",{type:"checkbox",className:"switch",checked:cam[name]});
  input.setAttribute("role","switch");
  input.onchange = () => {
    const on = input.checked;
    if (!on && sure && !confirm(sure)) { input.checked = true; return; }
    attempt(input,() => save(name,on),() => input.checked = !on);
  };
  return row(title,hint,input);
}
function choices(options, value, pick, label) {
  const box = el("div",{className:"seg"});
  box.setAttribute("role","group");
  if (label) box.setAttribute("aria-label",label);
  const paint = v => [...box.children].forEach((b,i) => b.setAttribute("aria-pressed",options[i][0]===v));
  for (const [v,text] of options) box.append(el("button",{type:"button",textContent:text,onclick:() => {
    const before = value;
    if (v===value && !cam?.older) return;   // an older camera may have been changed elsewhere since
    paint(value = v);
    pick(v,box,() => paint(value = before));
  }}));
  paint(value);
  return box;
}
const choose = (name, options, label) =>
  choices(options,cam[name],(v,box,undo) => attempt(box,() => save(name,v),undo),label);
function slider(name, title, min, max, hint) {
  const input = el("input",{type:"range",min,max,step:1,value:cam[name]});
  const value = el("output",{textContent:cam[name]});
  const paint = () => {
    value.textContent = input.value;
    input.style.setProperty("--progress",100*(input.value-min)/(max-min)+"%");
  };
  input.oninput = paint;
  input.onchange = () => attempt(input,() => save(name,+input.value),() => { input.value = cam[name]; paint(); });
  paint();
  return row(title,hint,el("div",{className:"slide"},input,value));
}
function action(title, hint, text, run, props={}) {
  const button = el("button",{type:"button",textContent:text,...props});
  button.onclick = () => run(button);
  return row(title,hint,button);
}
const group = (title, ...children) => el("section",{className:"group"},...(title ? [el("h4",{textContent:title})] : []),...children.flat());
/** The same, but nothing at all when there is nothing to put in it. */
const filled = (title, ...children) => children.flat().length ? [group(title,...children)] : [];
const time = value => el("input",{type:"time",required:true,value});
const hm = (s, fallback) => /^\d+:\d+/.test(s || "") ? s.split(":").slice(0,2).map(n => n.padStart(2,"0")).join(":") : fallback;
const small = text => el("p",{className:"note",textContent:text});

const LIGHT = [[0,"Auto"],[1,"On"],[2,"Off"]], NIGHT = [[0,"Auto"],[2,"Colour"],[1,"B&W"]];
const guardButton = () => {
  const r = action("Guard position","Turn on motion track to set it. The camera returns to this view after following someone.","Set to this view",
    b => confirm("Replace the guard position with the current view?") && attempt(b,() => act("guard"),null,"Guard position saved"));
  const b = r.querySelector("button");
  b.dataset.guard = "";
  b.disabled = !cam.tracking;
  return r;
};
const calibrateButton = () => action("Calibrate movement","The camera turns fully both ways, then returns.","Calibrate now",
  b => attempt(b,() => act("calibrate"),null,"Calibrating. Wait until the camera stops moving."));
const flipButton = () => action("Flip picture","For a camera mounted upside down. Changes recordings too.","Flip",
  b => attempt(b,() => act("flip"),null,"Picture flipped"));

// ---------- saved positions ----------
const spots = () => cam.patrol?.ptz_position_total_cnt || 6;
const saved = () => cam.positions?.pos_mark_details || [];
const pictureAddress = id => cam.position_pictures?.[id] ?
  "/api/position-picture?id="+id+"&camera="+encodeURIComponent(current.id)+"&v="+cam.position_pictures[id] : null;
let watching = 0, pending = null;
function cancelPicture() {
  watching++;
  pending = null;
  document.querySelectorAll(".tileBox.capturing").forEach(box => box.classList.remove("capturing"));
}
function frameReady() {
  return live && hasFrame && img.readyState>=2 && img.videoWidth>0 && img.videoHeight>0;
}
async function keepPicture(id, mine) {
  if (mine!==watching || !cam || !saved().includes(id)) return;
  if (!frameReady()) throw Error("No live picture yet. Tap the camera icon when video resumes.");
  const c = el("canvas",{width:320,height:180});
  c.getContext("2d").drawImage(img,0,0,320,180);
  const image = c.toDataURL("image/jpeg",.84).split(",")[1];
  const {pictures} = await call("picture",{camera:current.id,position:id,image});
  if (mine!==watching || !cam) return;
  if (!pictures?.[id]) throw Error("Preview unavailable. Tap the camera icon to retry.");
  cam.position_pictures = pictures;
  quick();
}
// Wait for fresh frames after movement. A busy scene may never become still.
async function capturePosition(id, mine, moved) {
  if (mine!==watching) return;
  pending = id;
  quick();
  try {
    const ctx = el("canvas",{width:64,height:36}).getContext("2d",{willReadFrequently:true});
    const start = img.currentTime;
    let before, calm = 0;
    for (let i=0; i<=24; i++) {
      if (i) await new Promise(r => setTimeout(r,500));
      if (mine!==watching) return;
      if (!frameReady() || (moved && img.currentTime===start)) continue;
      if (!moved || i>=20) return await keepPicture(id,mine);
      ctx.drawImage(img,0,0,64,36);
      const now = ctx.getImageData(0,0,64,36).data;
      if (before) {
        let changed = 0;
        for (let p=1; p<now.length; p+=4) if (Math.abs(now[p]-before[p])>24) changed++;
        calm = changed<120 ? calm+1 : 0;
      }
      before = now;
      if (i>=7 && calm>=3) return await keepPicture(id,mine);
    }
    throw Error("Waiting for live video. Tap the camera icon to retry.");
  } catch(e) {
    if (mine===watching) toast("Position "+(id+1)+" preview: "+e.message);
  } finally {
    if (mine===watching) { pending=null; quick(); }
  }
}
$("#pad").addEventListener("pointerdown",cancelPicture,true);
document.addEventListener("keydown",e => { if (e.key.startsWith("Arrow")) cancelPicture(); });
function positionTiles() {
  const grid = el("div",{className:"tiles"});
  for (let id=0; id<spots(); id++) {
    const used = saved().includes(id), name = "Position "+(id+1);
    const main = el("button",{type:"button",className:used ? "tile used" : "tile"});
    if (used) {
      const picture = pictureAddress(id);
      if (picture) {
        const preview = el("img",{alt:""});
        preview.onerror = () => {
          preview.replaceWith(icon("pin"));
          main.title = "Preview unavailable. Open the position to refresh.";
        };
        preview.src = picture;
        main.append(preview);
      } else main.append(icon("pin"));
      if (!picture) main.title = "Open this position once to add its picture";
      main.append(el("span",{textContent:name}));
      main.onclick = () => attempt(main,async () => { cancelPicture(); const mine=watching; await act("go",id); capturePosition(id,mine,true); },null,"Moving to "+name.toLowerCase());
      const more = el("button",{type:"button",className:"tileDel",title:"Delete "+name.toLowerCase()},icon("close"));
      more.setAttribute("aria-label","Delete "+name.toLowerCase());
      more.onclick = () => confirm("Delete "+name.toLowerCase()+"?") && attempt(more,() => { cancelPicture(); return act("delete",id); },null,name+" deleted");
      const refresh = el("button",{type:"button",className:"tilePhoto",title:"Use current view for "+name},icon("snap"));
      refresh.setAttribute("aria-label",refresh.title);
      refresh.onclick = () => {
        cancelPicture();
        capturePosition(id,watching,false);
      };
      grid.append(el("div",{className:"tileBox"+(pending===id ? " capturing" : "")},main,refresh,more));
    } else {
      main.append(icon("pin"),el("span",{textContent:"Save here"}));
      main.setAttribute("aria-label","Save this view as "+name.toLowerCase());
      main.onclick = () => attempt(main,async () => { cancelPicture(); const mine=watching; await act("save",id); capturePosition(id,mine,false); },null,name+" saved");
      grid.append(el("div",{className:"tileBox"},main));
    }
  }
  return grid;
}

// ---------- quick controls beside the picture ----------
function quick() {
  const box = $("#quick"), native = cam && "positions" in cam;
  const armed = $("#armed");
  armed.hidden = !cam || !("alarm" in cam);
  armed.classList.toggle("on",!!cam?.alarm);
  armed.lastChild.textContent = cam?.alarm ? "Armed" : "Disarmed";
  armed.title = armed.lastChild.textContent+". Open alarm settings";
  armed.setAttribute("aria-label",armed.title);
  document.querySelectorAll("[data-guard]").forEach(b => b.disabled = !cam?.tracking);
  $("#slots").hidden = !native;
  $("#onvifPresets").hidden = !!native;
  $("#light").hidden = !!cam && "night_vision" in cam;
  if (native) $("#slots").replaceChildren(positionTiles(),small(saved().some(id => !pictureAddress(id)) ? "Open a position to capture its view. The camera icon uses the current picture." : "Save up to "+spots()+" views. Tap the camera icon to update a preview."));
  if (!cam) {
    const retry = el("button",{type:"button",textContent:"Try again"});
    retry.onclick = () => attempt(retry,load);
    return box.replaceChildren(small(problem),retry);
  }
  box.replaceChildren(
    ...needs("light",() => row("Light","",choose("light",LIGHT))),
    ...needs("night_vision",() => row("Night vision","",choose("night_vision",NIGHT))),
    ...needs("tracking",() => toggle("tracking","Motion track","Camera follows movement")),
    ...(cam.tracking ? [action("Guard position","Where it returns afterwards","Use this view",
      b => confirm("Replace the guard position with the current view?") && attempt(b,() => act("guard"),null,"Guard position saved"))] : []),
    ...needs("alarm",() => toggle("alarm","Alarm","Detect motion at the camera")),
    el("div",{className:"pair"},
      el("button",{type:"button",onclick:e => attempt(e.currentTarget,() => act("flip"),null,"Picture flipped")},icon("flip"),"Flip picture"),
      ...newer(() => el("button",{type:"button",onclick:e => attempt(e.currentTarget,() => act("calibrate"),null,"Calibrating. Wait until the camera stops moving.")},icon("target"),"Calibrate"))));
}

// ---------- side tabs ----------
const tabs = [...document.querySelectorAll("#sideTabs button")];
function openTab(tab) {
  for (const t of tabs) {
    const on = t===tab;
    t.setAttribute("aria-selected",on);
    t.tabIndex = on ? 0 : -1;
    $("#"+t.getAttribute("aria-controls")).hidden = !on;
  }
}
tabs.forEach((t,i) => {
  t.onclick = () => openTab(t);
  t.onkeydown = e => {
    const step = {ArrowRight:1,ArrowLeft:-1}[e.key];
    if (!step) return;
    e.preventDefault(); e.stopPropagation();
    const next = tabs[(i+step+tabs.length)%tabs.length];
    openTab(next); next.focus();
  };
});

// ---------- settings screens ----------
const hub = $("#hub"), pane = $("#hubPane"), nav = $("#hubNav");
const DAYS = ["Mon","Tue","Wed","Thu","Fri","Sat","Sun"];
const PERIODS = {
  all:[{start:"00:00",end:"23:59"}],
  day:[{start:"08:00",end:"20:00"}],
  night:[{start:"00:00",end:"08:00"},{start:"20:00",end:"23:59"}]};

function alarmTimes() {
  const now = Object.fromEntries(DAYS.map(d => [d,(cam.alarm_schedule[d]?.sche || []).filter(p => p.enable)
    .map(p => ({start:hm(p.s_time,"00:00"),end:hm(p.e_time,"23:59")}))]));
  const same = (a,b) => JSON.stringify(a)===JSON.stringify(b);
  const kind = Object.keys(PERIODS).find(k => DAYS.every(d => same(now[d],PERIODS[k]))) || "custom";
  const editor = el("div",{className:"editor"}), first = DAYS.find(d => now[d].length);
  const start = time(first ? now[first][0].start : "08:00"), end = time(first ? now[first][0].end : "20:00");
  const chosen = new Set(DAYS.filter(d => now[d].length));
  const days = el("div",{className:"days"});
  for (const d of DAYS) {
    const b = el("button",{type:"button",textContent:d});
    b.setAttribute("aria-pressed",chosen.has(d));
    b.onclick = () => { chosen.delete(d) || chosen.add(d); b.setAttribute("aria-pressed",chosen.has(d)); };
    days.append(b);
  }
  const apply = el("button",{type:"button",className:"btn",textContent:"Save times",onclick:() => attempt(editor,
    () => save("alarm_schedule",Object.fromEntries(DAYS.map(d => [d,chosen.has(d) ? [{start:start.value,end:end.value}] : []]))),null,"Alarm times saved")});
  editor.append(days,el("div",{className:"times"},el("label",{},"From",start),el("label",{},"To",end),apply));
  if (DAYS.some(d => now[d].length>1) && kind==="custom") editor.append(small("Some days have more than one period now. Saving replaces them with this one."));
  editor.hidden = kind!=="custom";
  const pick = choices([["all","All day"],["day","8:00–20:00"],["night","20:00–8:00"],["custom","Custom"]],kind,(v,box,undo) => {
    editor.hidden = v!=="custom";
    if (v!=="custom") attempt(box,() => save("alarm_schedule",Object.fromEntries(DAYS.map(d => [d,PERIODS[v]]))),undo,"Alarm times saved");
  });
  return group("Alarm times",row("Active period","",pick),editor);
}
function alarmArea() {
  const {alarm_area_row_cnt:rows,alarm_area_line_cnt:cols,alarm_area:cells} = cam.alarm_area;
  const next = [...cells], box = el("div",{className:"area"}), grid = el("div",{className:"cells"});
  const picture = el("canvas",{width:640,height:360});
  if (live && hasFrame) picture.getContext("2d").drawImage(img,0,0,640,360);
  grid.style.gridTemplate = "repeat("+rows+",1fr)/repeat("+cols+",1fr)";
  let brush = null;
  const paint = (i,v) => {
    next[i] = v;
    const c = grid.children[i];
    c.setAttribute("aria-pressed",!!v);
    send.disabled = next.every((v,i) => v===cam.alarm_area.alarm_area[i]);
  };
  next.forEach((v,i) => {
    const c = el("button",{type:"button"});
    c.setAttribute("aria-label","Row "+(Math.floor(i/cols)+1)+", column "+(i%cols+1));
    c.setAttribute("aria-pressed",!!v);
    c.onkeydown = e => { if (e.key===" " || e.key==="Enter") { e.preventDefault(); paint(i,next[i] ? 0 : 1); } };
    grid.append(c);
  });
  const at = e => {
    const r = grid.getBoundingClientRect(), x = Math.floor((e.clientX-r.x)/r.width*cols), y = Math.floor((e.clientY-r.y)/r.height*rows);
    return x<0 || y<0 || x>=cols || y>=rows ? -1 : y*cols+x;
  };
  let last;
  grid.onpointerdown = e => {
    const i = at(e);
    if (i<0) return;
    e.preventDefault();
    grid.setPointerCapture(e.pointerId);
    last = e;
    paint(i,brush = next[i] ? 0 : 1);
  };
  grid.onpointermove = e => {
    if (brush===null) return;
    // Fill in the squares a quick stroke jumped over.
    const steps = Math.ceil(Math.hypot(e.clientX-last.clientX,e.clientY-last.clientY)/10) || 1;
    for (let n=1; n<=steps; n++) {
      const i = at({clientX:last.clientX+(e.clientX-last.clientX)*n/steps,clientY:last.clientY+(e.clientY-last.clientY)*n/steps});
      if (i>=0) paint(i,brush);
    }
    last = e;
  };
  grid.onpointerup = grid.onpointercancel = () => brush = null;
  box.append(picture,grid);
  const send = el("button",{type:"button",className:"btn",textContent:"Save area",disabled:true});
  send.onclick = async () => {
    if (!next.some(Boolean)) return toast("Keep at least one square, or turn motion detection off.");
    if (await attempt(send,() => save("alarm_area",[...next]),null,"Alarm area saved")) send.disabled = true;
  };
  return group("Alarm area",small("Motion counts only in the red squares. Tap or drag to change them."),box,
    el("div",{className:"actions"},
      el("button",{type:"button",textContent:"Select all",onclick:() => next.forEach((_,i) => paint(i,1))}),
      el("button",{type:"button",textContent:"Clear",onclick:() => next.forEach((_,i) => paint(i,0))}),
      send));
}
function timed(name, title, hint, values, done) {
  const input = el("input",{type:"checkbox",className:"switch",checked:values.on});
  input.setAttribute("role","switch");
  const fields = Object.entries(values.times).map(([key,[label,value]]) => [key,label,time(value)]);
  const button = el("button",{type:"button",className:"btn",textContent:"Save"});
  const editor = el("div",{className:"editor times"},...fields.map(([,label,f]) => el("label",{},label,f)),button);
  const send = undo => attempt(editor,() => save(name,{on:input.checked,...Object.fromEntries(fields.map(([k,,f]) => [k,f.value]))}),undo,done);
  input.onchange = () => { editor.hidden = !input.checked; send(() => { input.checked = !input.checked; editor.hidden = !input.checked; }); };
  button.onclick = () => send();
  editor.hidden = !values.on;
  return [row(title,hint,input),editor];
}
function patrolRoute() {
  const p = cam.patrol, r = p.ptz_auto_route_info[0], used = saved();
  if (used.length<2) return group("Patrol route",small("Save at least two positions first. You can do that beside the live picture."));
  let stops = r ? r.auto_position.map(s => s.id) : [...used];
  const list = el("ol",{className:"stops"});
  const draw = () => {
    list.replaceChildren(...stops.map((id,i) => {
      const del = el("button",{type:"button",className:"del",title:"Remove stop",onclick:() => { stops.splice(i,1); draw(); }},icon("close"));
      del.setAttribute("aria-label","Remove stop "+(i+1));
      return el("li",{},el("span",{textContent:"Position "+(id+1)}),del);
    }));
    add.hidden = stops.length>=p.ptz_cruise_route_position_max;
  };
  const add = el("select",{},el("option",{value:"",textContent:"Add a stop…"}),...used.map(id => el("option",{value:id,textContent:"Position "+(id+1)})));
  add.setAttribute("aria-label","Add a stop");
  add.onchange = () => { stops.push(+add.value); add.value = ""; draw(); };
  const start = time(hm(r?.s_time,"00:00")), end = time(hm(r?.e_time,"23:59"));
  const minutes = el("input",{type:"number",min:1,max:720,value:Math.max(1,Math.round((r?.auto_position[0]?.stay_sec || 300)/60))});
  const on = el("input",{type:"checkbox",className:"switch",checked:p.ptz_auto_enable});
  on.setAttribute("role","switch");
  const box = el("div",{className:"editor"},list,add,
    el("div",{className:"times"},el("label",{},"From",start),el("label",{},"To",end),el("label",{},"Minutes at each stop",minutes)));
  const send = undo => attempt(box,() => save("patrol",{route:{on:on.checked,stops,minutes:+minutes.value,start:start.value,end:end.value}}),undo,"Patrol route saved");
  box.append(el("div",{className:"actions"},el("button",{type:"button",className:"btn",textContent:"Save route",onclick:() => send()})));
  on.onchange = () => send(() => on.checked = !on.checked);
  draw();
  return group("Patrol route",row("Patrol automatically","The camera visits each stop in order.",on),box);
}
function guardTimes() {
  const p = cam.patrol, used = saved();
  if (!used.length) return [];
  const on = el("input",{type:"checkbox",className:"switch",checked:p.ptz_timer_enable});
  on.setAttribute("role","switch");
  const lines = used.map(id => {
    const now = p.ptz_timer_schedule.find(t => t.id===id);
    const use = el("input",{type:"checkbox",checked:!!now}), start = time(hm(now?.s_time,"08:00")), end = time(hm(now?.e_time,"20:00"));
    const line = el("div",{className:"guardLine"},el("label",{},use,"Position "+(id+1)),start,el("span",{textContent:"to"}),end);
    start.setAttribute("aria-label","Position "+(id+1)+" from");
    end.setAttribute("aria-label","Position "+(id+1)+" to");
    return {id,use,start,end,line};
  });
  const box = el("div",{className:"editor"},...lines.map(l => l.line));
  const send = undo => attempt(box,() => save("patrol",{guard:{on:on.checked,times:lines.filter(l => l.use.checked)
    .map(l => ({id:l.id,start:l.start.value,end:l.end.value}))}}),undo,"Timed positions saved");
  box.append(el("div",{className:"actions"},el("button",{type:"button",className:"btn",textContent:"Save times",onclick:() => send()})));
  on.onchange = () => send(() => on.checked = !on.checked);
  return group("Timed positions",row("Hold a position at set times","Takes priority over the patrol route.",on),box);
}
const info = pairs => {
  const list = el("dl",{className:"facts"});
  for (const [k,v] of pairs) if (v!==undefined && v!=="") list.append(el("dt",{textContent:k}),el("dd",{textContent:v}));
  return list;
};
const SD = {1:"Working",2:"Needs attention",3:"Full",4:"Formatting…",5:"No memory card in the camera",8:"Needs formatting"};
const FORMATS = {1:"PCM",2:"ADPCM",4:"AAC",8:"G.711 A-law",16:"G.711 µ-law"};
const zone = z => "UTC"+(z<0 ? "−" : "+")+Math.floor(Math.abs(z)/100)+":"+String(Math.abs(z)%100).padStart(2,"0");
const shift = z => Math.sign(z)*(Math.floor(Math.abs(z)/100)*60+Math.abs(z)%100)*60000;

const SECTIONS = {
  alarm:["Alarm","bell",() => [
    group("",...needs("alarm",() => toggle("alarm","Alarm","Main switch for every camera alarm")),
      ...needs("motion",() => toggle("motion","Motion detection","Raise an alarm when something moves")),
      ...needs("alarm_sound",() => toggle("alarm_sound","Sound at the camera","The camera plays its alarm sound when triggered"))),
    ...needs("alarm_schedule",alarmTimes),...needs("alarm_area",alarmArea)]],
  lights:["Lights","light",() => [
    group("",...needs("light",() => row("Floodlight",cam.older ? "For cameras that have one. Auto turns it on in the dark" : "Auto turns it on in the dark",choose("light",LIGHT))),
      ...needs("light_sensitivity",() => row("Light sensitivity","How easily motion turns it on",choose("light_sensitivity",[[1,"Low"],[2,"Medium"],[3,"High"]])))),
    ...needs("light_schedule",() => { const s = cam.light_schedule.time_schedule?.[0] || {}, set = cam.light_schedule.total>0;
      return group("",timed("light_schedule","Timed light","Turn the light on between set times",
        {on:set && !!s.enable,times:{start:["On at",set ? hm(s.s_time,"18:00") : "18:00"],end:["Off at",set ? hm(s.e_time,"06:00") : "06:00"]}},"Timed light saved")); })]],
  picture:["Picture","image",() => [group("",
    ...needs("night_vision",() => row("Night vision","B&W uses infrared in the dark",choose("night_vision",NIGHT))),
    flipButton(),
    ...needs("anti_flicker",() => row("Anti-flicker","Use 50 Hz if room lights flicker in the picture",choose("anti_flicker",[[0,"Off"],[1,"50 Hz"],[2,"60 Hz"]]))))]],
  movement:["Movement","pan",() => [
    group("",...needs("tracking",() => toggle("tracking","Motion track","The camera turns to follow movement")),...needs("tracking",guardButton)),
    group("Turning speed",...needs("speed_h",() => slider("speed_h","Left and right",1,10)),...needs("speed_v",() => slider("speed_v","Up and down",1,10))),
    group("Calibration",calibrateButton(),...needs("calibration",() => timed("calibration","Calibrate every day","",
      {on:cam.calibration.enable,times:{at:["Time",hm(cam.calibration.timespot,"03:00")]}},"Daily calibration saved")).flat())]],
  patrol:["Patrol","route",() => cam.patrol ? [patrolRoute(),guardTimes()].flat() : [small("This camera does not offer patrols.")]],
  sound:["Sound","listen",() => [
    group("",...needs("volume",() => slider("volume","Speaker volume",1,100)),...needs("mic_volume",() => slider("mic_volume","Microphone volume",1,100)),
      ...needs("voice_prompt",() => toggle("voice_prompt","Spoken messages","Announcements such as “connected”"))),
    group("Camera audio",...needs("rtsp_audio",() => toggle("rtsp_audio","Send audio with video","Listen needs this","Turning this off stops Listen in v380 Viewer. Continue?")),
      ...needs("audio_format",() => row("Audio format","Leave on AAC unless Listen does not work",(() => {
        const s = el("select",{},...cam.audio_formats.map(f => el("option",{value:f,textContent:FORMATS[f]})));
        s.value = cam.audio_format;
        s.onchange = () => attempt(s,() => save("audio_format",+s.value),() => s.value = cam.audio_format,"Audio format changed");
        return s; })())))]],
  recording:["Recording","sd",() => {
    const [total,,free] = String(cam.sd_capacity || "").split("|"), card = cam.sd_status!==5;
    return [group("On this device",motionSwitch()),...(cam.older ? [] : [group("Memory card",info([["Status",SD[cam.sd_status] || "Unknown"],...(card ? [["Size",total+" MB"],["Free",free+" MB"]] : [])]),
      small("Recordings you start in v380 Viewer are saved on this device and do not need a card."),
      ...(card ? [action("Format card","Permanently erases every recording on the card.","Format",
        b => confirm("Erase the memory card in the camera? Every recording on it will be deleted. This cannot be undone.") &&
          attempt(b,() => act("format_sd"),null,"Formatting started"),{className:"danger"})] : []))]),
    ...filled("Recording on the card",
      ...needs("record_mode",() => row("Record","",choose("record_mode",[[1,"All day"],[2,"Alarms"],[3,"Both"],[0,"Off"]]))),
      ...needs("record_quality",() => row("Quality","",choose("record_quality",[[1,"Low"],[2,"Medium"],[3,"High"]]))),
      ...needs("record_audio",() => toggle("record_audio","Record sound","")),
      ...needs("record_loop",() => toggle("record_loop","Replace oldest when full","")))]; }],
  device:["Device","device",() => [
    group("Clock",info([["Camera time",cam.time===undefined ? "" : new Date(cam.time*1000+shift(cam.timezone||0)).toLocaleString("en-US",{timeZone:"UTC",dateStyle:"medium",timeStyle:"short"})],["Time zone",cam.timezone===undefined ? "" : zone(cam.timezone)]]),
      action("Match this device","Copies this device’s time and time zone to the camera.","Set clock",
        async b => { if (await attempt(b,() => act("sync_clock"),null,"Clock set")) show("device"); })),
    group("Network",info([["Wi-Fi",cam.wifi],["Signal",cam.signal ? cam.signal.signal_level+"%" : ""],["IP address",cam.ip?.network_ip],["Address type",cam.ip ? cam.ip.network_ip_sw ? "Fixed" : "Automatic" : ""]])),
    group("Access",...needs("onvif",() => toggle("onvif","ONVIF","v380 Viewer uses this to move the camera and find its video",
      "Turning ONVIF off can stop video and movement in v380 Viewer. You would need the V380 app to turn it back on. Continue?"))),
    group("About",info([["Model",cam.model],["Firmware",cam.firmware],["Hardware",cam.hardware]])),
    group("Restart",action("Restart camera","Video returns after about a minute.","Restart",
      b => confirm("Restart the camera now?") && attempt(b,() => act("reboot"),null,"Camera is restarting"),{className:"danger"}))]],
};
// Settings of v380 Viewer itself. They work without the camera.
const mac = /Macintosh/.test(navigator.userAgent);
let background = null;
function appSwitch(title,hint,on,change) {
  const input = el("input",{type:"checkbox",className:"switch",checked:on});
  input.setAttribute("role","switch");
  input.onchange = () => { const want = input.checked; attempt(input,() => change(want),() => input.checked = !want); };
  return row(title,hint,input);
}
function appSettings() {
  const out = [];
  if (background) out.push(group("In the background",
    appSwitch("Picture-in-picture on minimize","Minimize v380 Viewer to keep the live camera above other windows. Press Esc to return.",background.pip_on_minimize===true,
      async on => { ({background} = await api("/api/app",{pip_on_minimize:on})); }),
    appSwitch("Keep running after closing",mac ? "v380 Viewer stays in the menu bar and goes on recording. To quit, click its icon there" : "v380 Viewer stays next to the clock and goes on recording. To quit, right-click its icon",background.keep_running,
      async on => { ({background} = await api("/api/app",{keep_running:on})); }),
    appSwitch(mac ? "Open at login" : "Start with Windows","Opens quietly in the background when you sign in",background.start_with_windows,
      async on => { ({background} = await api("/api/app",{start_with_windows:on})); }),
    motionSwitch(),
    ...(motion.on ? [] : [small("Motion clips are off, so nothing is recorded in the background.")])));
  if (window.phone?.canPip() && window.phone.autoPip) out.push(group("In the background",
    appSwitch("Picture-in-picture on minimize","Keep the live camera in a floating window when you go Home.",window.phone.autoPip(),
      on => window.phone.setAutoPip(on))));
  if (window.phone?.canLock) out.push(group("Privacy",
    appSwitch("App lock","Ask for your fingerprint, face or phone PIN when v380 Viewer opens. Screenshots of v380 Viewer are blocked while this is on",window.phone.locks(),
      on => new Promise((done,fail) => {
        window.phoneLock = (ok,why) => { delete window.phoneLock; ok ? done() : fail(Error(why)); };
        window.phone.setLock(on);
      }))));
  return out.length ? out : [small("Nothing to set here. Open the v380 Viewer app for its own settings.")];
}
SECTIONS.app = ["App","home",appSettings];
// The pages with something on them for an older camera.
const OLDER = ["lights","picture","recording","app"];
const OLDER_NOTE = "This is an older V380 camera. Use the V380 app for its other settings.";
let section = "alarm";
function show(name) {
  if (cam?.older && !OLDER.includes(name)) name = OLDER[0];
  section = name;
  for (const b of nav.children) {
    b.hidden = !!cam?.older && !!b.dataset.section && !OLDER.includes(b.dataset.section);
    if (b.dataset.section!==name) { b.removeAttribute("aria-current"); continue; }
    b.setAttribute("aria-current","true");
    b.scrollIntoView({block:"nearest",inline:"center"});
  }
  $("#hubTitle").textContent = SECTIONS[name][0];
  pane.scrollTop = 0;
  if (name==="app") api("/api/app").then(a => { background = a.background; if (hub.open && section==="app") pane.replaceChildren(...appSettings()); },() => {});
  if (cam || name==="app") {
    const parts = SECTIONS[name][2]().flat();
    if (cam?.older && name!=="app") parts.push(group("",small(OLDER_NOTE)));
    return pane.replaceChildren(...parts);
  }
  const retry = el("button",{type:"button",className:"btn",textContent:"Try again"});
  retry.onclick = async () => { await attempt(retry,load); show(section); };
  pane.replaceChildren(el("div",{className:"empty"},el("p",{textContent:problem}),retry,
    el("button",{type:"button",textContent:"Connection settings",onclick:connection})));
}
for (const [name,[title,symbol]] of Object.entries(SECTIONS)) {
  const b = el("button",{type:"button",onclick:() => show(name)},icon(symbol),el("span",{textContent:title}));
  b.dataset.section = name;
  nav.append(b);
}
function connection() { hub.close(); $("#setup").click(); }
nav.append(el("button",{type:"button",onclick:connection},icon("link"),el("span",{textContent:"Connection"})));
$("#closeHub").onclick = () => hub.close();
$("#armed").onclick = () => { section = "alarm"; $("#settingsBtn").click(); };
$("#settingsBtn").onclick = async () => {
  if (!configured) return $("#setup").click();
  hub.showModal();
  $("#hubTitle").textContent = "Camera settings";
  pane.replaceChildren(small("Reading settings from the camera…"));
  await load();
  if (hub.open) show(section);
};

// Load once the camera is known, and again after it reconnects.
let loadedFor = null;
document.addEventListener("camera-changed",() => {
  turn++;
  cancelPicture();
  cam = loading = null;
  problem = "Waiting for the camera…";
  hub.close();
  quick();
});
document.addEventListener("camera-ready",e => {
  if (loadedFor===e.detail) return;
  loadedFor = e.detail;
  load();
});
quick();
})();
