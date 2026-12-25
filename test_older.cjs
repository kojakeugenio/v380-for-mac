// The settings of an older camera: only pages with something on them, offering only what the camera takes.
const assert = require("node:assert/strict"), fs = require("node:fs"), vm = require("node:vm");
const js = fs.readFileSync(__dirname+"/ui/camera.js","utf8");
class Node {
  constructor(tag) { Object.assign(this,{tag,children:[],attributes:{},dataset:{},hidden:false,disabled:false,textContent:"",className:"",type:"",value:"",checked:false,onclick:null,onchange:null,oninput:null,title:""});
    this.style = {setProperty(){}}; this.classList = {toggle(){},remove(){}}; }
  append(...parts) { this.children.push(...parts.filter(p => p instanceof Node || p)); }
  replaceChildren(...parts) { this.children = parts; }
  setAttribute(k,v) { this.attributes[k] = String(v); }
  removeAttribute(k) { delete this.attributes[k]; }
  matches(list) { return list.split(",").includes(this.tag); }
  all() { return this.children.filter(c => c instanceof Node).flatMap(c => [c,...c.all()]); }
  querySelectorAll(list) { return this.all().filter(n => n.matches(list)); }
  querySelector(list) { return this.querySelectorAll(list)[0] || null; }
  scrollIntoView() {}
  get text() { return [this.textContent,...this.children.map(c => c instanceof Node ? c.text : String(c))].filter(Boolean).join(" "); }
}
const nodes = {}, calls = [];
let fail = null, answer = {older:true,light:null,night_vision:null};
const listeners = {};
const ctx = vm.createContext({console,setTimeout,Error,Object,JSON,Math,Date,
  $:id => nodes[id] ??= Object.assign(new Node("div"),{addEventListener(){},showModal(){this.open=true},close(){this.open=false},lastChild:new Node("span")}),
  document:{createElement:tag => { const n = new Node(tag); if (tag==="span") Object.defineProperty(n,"innerHTML",{set(){ n.firstChild = new Node("svg"); }}); return n; },
    querySelectorAll:() => [],addEventListener:(name,f) => (listeners[name] ??= []).push(f)},
  navigator:{userAgent:"Macintosh"},window:{},confirm:() => true,toast:t => calls.push(["toast",t]),motion:{on:true},motionSwitch:() => new Node("label"),
  api:async () => ({background:null}),configured:true,current:{id:"5"},live:true,hasFrame:false,img:{},
  fetch:async (path,{body}) => { const action = path.split("/").pop(); calls.push([action,JSON.parse(body)]);
    return fail ? {ok:false,json:async () => ({error:fail})} : {ok:true,json:async () => action==="set" ? {[JSON.parse(body).name]:JSON.parse(body).value} : action==="do" ? {} : {...answer}}; }});
vm.runInContext(js,ctx);
const wait = () => new Promise(r => setTimeout(r,5));
const nav = nodes["#hubNav"], pane = nodes["#hubPane"];
const page = async title => { nav.children.find(b => b.text===title).onclick(); await wait(); return pane; };
const button = (root,text) => root.querySelectorAll("button").find(b => b.text===text);
const pages = () => nav.children.filter(b => !b.hidden).map(b => b.text);
const EVERY = ["Alarm","Lights","Picture","Movement","Patrol","Sound","Recording","Device","App","Connection"];
(async () => {
  await nodes["#settingsBtn"].onclick(); await wait();
  // Opens where there is something to set, and leaves out the pages with nothing on them.
  assert.deepEqual(pages(),["Lights","Picture","Recording","App","Connection"]);
  assert.equal(nodes["#hubTitle"].textContent,"Lights");
  for (const title of ["Lights","Picture","Recording"]) {
    const shown = (await page(title)).text;
    assert(shown.includes("older V380 camera"),title+" says what kind of camera this is");
    assert(!/undefined|Unknown|NaN/.test(shown),title+": "+shown);
    for (const word of ["Try again","Restart","Set clock","Format","Calibrate now"]) assert(!button(pane,word),title+" does not offer "+word);
  }
  // What works: nothing is marked as chosen before the user picks, because the camera does not say.
  const light = await page("Lights");
  assert(["Auto","On","Off"].every(t => button(light,t).attributes["aria-pressed"]==="false"));
  button(light,"On").onclick(); await wait();
  assert.deepEqual(calls.at(-1),["set",{name:"light",value:1,camera:"5"}],"says which camera is meant");
  assert.equal(button(await page("Lights"),"On").attributes["aria-pressed"],"true");
  const picture = await page("Picture");
  button(picture,"Colour").onclick(); await wait();
  assert.deepEqual(calls.at(-1),["set",{name:"night_vision",value:2,camera:"5"}]);
  // It may have been changed in the V380 app since, so the same choice can be sent again.
  const sent = calls.length;
  button(picture,"Colour").onclick(); await wait();
  assert.equal(calls.length,sent+1);
  button(picture,"Flip").onclick(); await wait();
  assert(calls.some(c => c[0]==="do" && c[1].name==="flip"));
  // A command that did not go out leaves the choice as it was, and says why.
  fail = "The camera's live video has to be on for this.";
  button(await page("Lights"),"Off").onclick(); await wait();
  assert.deepEqual(calls.at(-1),["toast",fail]);
  assert.equal(button(pane,"On").attributes["aria-pressed"],"true");
  // The camera changes while a command is on its way: the answer is not put on the next one.
  fail = null;
  button(pane,"Off").onclick(); listeners["camera-changed"][0](); await wait();
  assert(!calls.some(c => c[0]==="toast" && c[1]!=="The camera's live video has to be on for this." && c[1]!=="Picture flipped"),JSON.stringify(calls.filter(c => c[0]==="toast")));
  await nodes["#settingsBtn"].onclick(); await wait();
  const next = await page("Lights");
  assert(["Auto","On","Off"].every(t => button(next,t).attributes["aria-pressed"]==="false"));
  // Beside the picture.
  assert(button(nodes["#quick"],"Flip picture") && !button(nodes["#quick"],"Calibrate"));
  // A later camera keeps everything it had.
  fail = null; answer = {light:0,night_vision:0,tracking:true,sd_status:5,time:1,timezone:0};
  listeners["camera-changed"][0](); await nodes["#settingsBtn"].onclick(); await wait();
  assert.deepEqual(pages(),EVERY,"a later camera has every page again");
  const before = calls.length;
  button(await page("Lights"),"Auto").onclick(); await wait();
  assert.equal(calls.length,before,"a later camera says what is chosen, so that is not sent again");
  assert(button(await page("Device"),"Restart") && !pane.text.includes("older V380"));
  assert(button(await page("Movement"),"Calibrate now") && button(nodes["#quick"],"Calibrate"));
  console.log("Older camera settings pages, commands, failures and later cameras passed");
})().catch(e => { console.error(e); process.exit(1); });
