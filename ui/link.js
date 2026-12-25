// The two ways to watch from another network, each with its own popup: PC Pair, through the v380 Viewer that is
// open on the home PC, and V380 Servers.
(() => {
const box = $("#away"), body = $("#awayBody");
const make = (tag,props={},...children) => { const e = Object.assign(document.createElement(tag),props); e.append(...children); return e; };
const note = text => make("p",{className:"note",textContent:text});
const button = (textContent,onclick,className="") => make("button",{type:"button",textContent,onclick,className});
const line = (title,detail,...right) => make("div",{className:"setRow"},
  make("div",{className:"rowText"},make("b",{textContent:title}),make("small",{className:"note",textContent:detail})),...right);
let status = null, code = null, until = 0, watching = 0, joining = false;
let wanted = "";       // the server the user chose before it was set up

async function run(b,job) {
  b.disabled = true; b.setAttribute("aria-busy","true");
  try { return await job(); }
  catch (e) { toast(e.message); }
  finally { b.disabled = false; b.removeAttribute("aria-busy"); }
}
function hostPart() {
  const power = make("input",{type:"checkbox",className:"switch"});
  power.setAttribute("aria-label","Let paired phones connect");
  power.checked = status.host;
  power.onchange = () => run(power,async () => {
    try { status = await api("/api/link/host",{on:power.checked}); if (!status.host) code = null; }
    finally { draw(); }
  });
  const out = [line("Let paired phones connect","Phones you pair can watch and control your cameras from any network. Keep this PC on, with v380 Viewer open.",power)];
  for (const d of status.devices) out.push(line(d.name,d.connected ? "Connected now" : "Paired",
    button("Remove",e => confirm("Remove "+d.name+"? It can no longer connect until you pair it again.") &&
      run(e.currentTarget,async () => { status = await api("/api/link/remove",{id:d.id}); draw(); }),"danger")));
  if (code) {
    const picture = make("div",{className:"qr"});
    picture.innerHTML = code.picture;                  // drawn by this app itself
    const text = make("input",{type:"text",readOnly:true,value:code.code,onclick:e => e.target.select()});
    text.setAttribute("aria-label","Pairing code");
    out.push(make("div",{className:"pairing"},picture,make("div",{className:"steps"},
      make("p",{textContent:"On your phone, open v380 Viewer, tap Local Network at the top, then PC Pair."}),
      make("p",{textContent:"Enter this code there, or scan the picture with the phone’s camera."}),
      text,button("Copy code",async () => {
        try { await navigator.clipboard.writeText(code.code); toast("Code copied"); }
        catch { text.select(); document.execCommand("copy"); toast("Code copied"); }
      }),make("small",{className:"note",textContent:"Works once, for 10 minutes. Only share it with someone you want to see your cameras."}))));
  } else out.push(make("div",{className:"actions"},button("Pair a phone",e => run(e.currentTarget,async () => {
    code = await api("/api/link/code",{});
    until = Date.now()+600000;
    status = await api("/api/link");
    draw();
  }),"btn")));
  return out;
}
function guestPart(given) {
  if (status.home) return [line("Paired with "+status.home,"When the camera isn’t on this network, v380 Viewer connects through that PC.",
    button("Unpair",e => confirm("Unpair from "+status.home+"? v380 Viewer will only work on your home network.") &&
      run(e.currentTarget,async () => { status = await api("/api/link/leave",{}); draw(); reconnect(); }),"danger"))];
  const text = make("input",{type:"text",autocomplete:"off",autocapitalize:"characters",spellcheck:false,value:given||"",placeholder:"Code from your home PC"});
  text.setAttribute("aria-label","Pairing code");
  const go = button("Pair with home PC",() => run(go,async () => {
    if (!text.value.trim()) { text.focus(); throw new Error("Enter the code shown on your home PC."); }
    go.textContent = "Pairing…";
    try { status = await api("/api/link/join",{code:text.value,name:window.phone?.model?.() || ""}); }
    finally { go.textContent = "Pair with home PC"; }
    toast("Paired with "+status.home); draw(); current = null; reconnect();
    if (wanted==="home") { box.close(); await window.useServer("home"); }
  }),"btn");
  return [make("p",{textContent:"Open v380 Viewer on your home PC, click Local Network at the top, then the gear next to PC Pair. Press Pair a phone there and enter its code here."}),
    text,make("div",{className:"actions"},go)];
}
function draw(given) {
  if (given) joining = true;
  // A PC is normally the one at home, but a laptop can also be the one that is away.
  const guest = !status.can_host || joining || status.home;
  const swap = !status.can_host || status.home ? [] : [button(joining ? "This is my home PC" : "This PC is the one away from home",() => { joining = !joining; draw(); },"swap")];
  body.replaceChildren(...(guest ? guestPart(given) : hostPart()),...swap,
    note(status.can_host || status.home ? "The connection is encrypted between your devices. If they can’t reach each other directly, a public relay passes the encrypted data on and can’t read it."
      : "Pairing uses the internet but no V380 servers."));
}

// ---------- V380's servers: only after the user signs in ----------
const cloud = $("#v380"), last = $("#v380Body");
let v380 = null;
const system = window.phone ? "this phone" : /Macintosh/.test(navigator.userAgent) ? "your Mac’s Keychain" : "your Windows account";
const send = (path,body) => async () => { v380 = await api("/api/v380/"+path,body); drawV380(); };
async function signedIn() {
  drawV380(); toast("Signed in to V380");
  if (wanted==="v380") { cloud.close(); await window.useServer("v380"); }
  document.dispatchEvent(new Event("v380"));
}
function signIn() {
  const field = (label,props) => { const input = make("input",{required:true,spellcheck:false,...props}); return [input,make("label",{},label,input)]; };
  const [account,a] = field("V380 account",{type:"text",autocapitalize:"none",autocomplete:"username",placeholder:"Email, phone or username"});
  const [password,p] = field("V380 password",{type:"password",autocomplete:"current-password"});
  const keep = make("input",{type:"checkbox",checked:true}), go = make("button",{type:"submit",className:"btn",textContent:"Sign in to V380"});
  const form = make("form",{},a,p,make("label",{className:"check"},keep,"Remember email and password on this device"),
    make("div",{className:"actions"},go),
    note("Your password goes only to V380, over HTTPS. If remembered, it is stored encrypted and tied to "+system+", and v380 Viewer signs in by itself when V380 ends the session."),
    note("V380 has no HTTPS for some later steps. Someone watching the network you are on, such as public Wi-Fi, could copy your sign-in token and use your V380 account. Signing in here may also sign you out of the V380 app."));
  form.onsubmit = e => {
    e.preventDefault();
    run(go,async () => {
      go.textContent = "Signing in…";
      try { v380 = await api("/api/v380/sign-in",{account:account.value,password:password.value,remember:keep.checked}); }
      finally { password.value = ""; go.textContent = "Sign in to V380"; }
      if (keep.checked && !v380.remembered) toast("Signed in, but this device could not store the password");
      await signedIn();
    });
  };
  return form;
}
function forget() {
  return button("Forget",e => confirm("Forget the saved V380 email and password?") && run(e.currentTarget,async () => { await send("forget",{})(); toast("Saved sign-in removed"); }),"danger");
}
/** One press when the login is saved, else the form. */
function enter() {
  if (!v380.remembered) return [signIn()];
  const go = button("Sign in",() => run(go,async () => {
    go.textContent = "Signing in…";
    try { v380 = await api("/api/v380/sign-in-saved",{}); } finally { go.textContent = "Sign in"; }
    await signedIn();
  }),"btn");
  const other = button("Use another account",() => { last.replaceChildren(signIn()); last.querySelector("input").focus(); });
  return [line(v380.account,"Email and password are saved on this device.",forget()),make("div",{className:"actions"},other,go)];
}
function drawV380() {
  if (v380.ended) return last.replaceChildren(note("V380 ended the sign-in for "+v380.account+". This happens when the account signs in on another device."),...enter());
  if (!v380.signed_in) return last.replaceChildren(make("p",{textContent:"Watch your cameras and their cloud videos through V380’s own servers, with your V380 account."}),...enter());
  const power = make("input",{type:"checkbox",className:"switch",checked:v380.on});
  power.setAttribute("aria-label","Use V380’s servers when nothing else works");
  power.onchange = () => run(power,async () => { try { await send("on",{on:power.checked})(); } finally { drawV380(); } });
  const pick = make("select",{},make("option",{value:"",textContent:"Not set"}),...v380.devices.map(d =>
    make("option",{value:d.id,textContent:d.name+" ("+d.id+")"+(d.old ? ", older model" : "")})));
  pick.value = v380.chosen || "";
  pick.setAttribute("aria-label","V380 camera");
  pick.onchange = () => run(pick,async () => { try { await send("choose",{id:+pick.value || null})(); document.dispatchEvent(new Event("v380")); } finally { drawV380(); } });
  const test = button("Test",() => run(test,async () => {
    test.textContent = "Testing…"; result.textContent = "This can take up to half a minute.";
    try {
      const r = await api("/api/v380/test",{});
      result.textContent = `Works: got a ${r.width} × ${r.height} picture${r.sound ? " and sound" : ""} in ${r.seconds} s.`;
    } catch (e) { result.textContent = "Did not work. "+e.message; }
    finally { test.textContent = "Test"; }
  }));
  test.disabled = !v380.chosen;
  const result = note(v380.chosen ? "Test fetches one picture through V380 right now, even while you are at home." : "Choose which V380 camera is the one you are viewing.");
  result.setAttribute("role","status");
  const add = button("Save",() => { last.replaceChildren(note("Enter your V380 login once more to save it."),signIn()); last.querySelector("input").focus(); });
  last.replaceChildren(
    line("Signed in as "+v380.account,"Signing out removes the camera list from this device.",
      button("Sign out",e => run(e.currentTarget,async () => { await send("sign-out",{})(); toast("Signed out of V380"); current = null; reconnect(); document.dispatchEvent(new Event("v380")); }),"danger")),
    v380.remembered ? line("Email and password","Saved. v380 Viewer signs in by itself when V380 ends the session.",forget())
      : line("Email and password","Not saved. V380 will ask again when it ends the session.",add),
    line("Use when nothing else works",v380.active ? "In use now" : "With Local Network selected, V380 steps in if the camera can’t be reached",power),
    line("Same camera on V380","The V380 camera that stands in for the one saved here",pick),
    ...v380.devices.some(d => d.old) ? [note("Older models show video, sound and turning here, but not settings, Speak or Alarm. V380 protects their video less than that of newer cameras.")] : [],
    line("Test this route","",test),result,
    line("Cloud videos","Watch what your cameras saved on V380’s cloud",button("Open",() => { cloud.close(); window.showCloud(); })));
}
function closeOthers() { for (const d of document.querySelectorAll("dialog[open]")) d.close(); }
async function openV380(server="") {
  wanted = server;
  closeOthers();
  last.replaceChildren(note("Loading…"));
  cloud.showModal();
  try { v380 = await api("/api/v380"); drawV380(); last.querySelector("form input")?.focus(); }
  catch (e) { last.replaceChildren(note(e.message)); }
}
async function open(given,server="") {
  joining = false; wanted = server;
  closeOthers();
  body.replaceChildren(note("Loading…"));
  if (!box.open) box.showModal();
  try { status = await api("/api/link"); draw(given); } catch (e) { body.replaceChildren(note(e.message)); }
  clearInterval(watching);
  // Shows a phone arriving, and takes away a used or old code.
  watching = setInterval(async () => {
    if (!box.open) return clearInterval(watching);
    if (!status?.can_host || joining || status.home || document.hidden) return;
    try {
      const next = await api("/api/link"), before = JSON.stringify(status);
      if (code && (!next.waiting || Date.now()>until)) {
        if (next.devices.length>status.devices.length || JSON.stringify(next.devices.map(d => d.id))!==JSON.stringify(status.devices.map(d => d.id))) toast("Phone paired");
        code = null; status = next; draw();
      } else if (JSON.stringify(next)!==before && !body.querySelector("[aria-busy]")) { status = next; draw(); }
    } catch {}
  },2000);
}
$("#pairBtn").onclick = () => open();
$("#v380Btn").onclick = () => openV380();
$("#closeV380").onclick = () => cloud.close();
/** Open the popup of a server. With `use`, it becomes the server once it is set up. */
window.setUpServer = (server,use=true) => server==="v380" ? openV380(use ? server : "") : open(undefined,use ? server : "");
$("#closeAway").onclick = () => box.close();
// A scanned code: shown for the user to confirm, never used by itself.
window.pairWith = text => { open(text); };
})();
