// The user's own arrangement: bigger tiles, their order, and where a dragged one lands. Nothing overlaps, and bigger is bigger at every width.
const assert = require("assert"), fs = require("fs");
const all = fs.readFileSync(__dirname+"/ui/grid.js","utf8"), drag = fs.readFileSync(__dirname+"/ui/arrange.js","utf8");
const code = all.slice(all.indexOf("const WIDE"),all.indexOf("function applyLayout"))+drag.slice(drag.indexOf("const SIZES"),drag.indexOf("function arranger"));
const {fillSized,stackTiles,inOrder,readArrangement,movedTo,mergeOrder,nearestSpot} = new Function(code+"return {fillSized,stackTiles,inOrder,readArrangement,movedTo,mergeOrder,nearestSpot};")();
const GAP = 4, S = {lenses:1,size:1}, M = {lenses:1,size:2}, L = {lenses:1,size:3}, D = {lenses:2,size:1}, DM = {lenses:2,size:2};
const area = p => p.width*p.height, sum = list => list.reduce((a,b) => a+b,0);

function apart(places,width,height,what) {
  places.forEach((p,i) => {
    assert(p.left>=-.01 && p.top>=-.01 && p.left+p.width<=width+.01 && p.top+p.height<=height+.01,"outside "+what);
    for (const q of places.slice(0,i)) assert(p.left>=q.left+q.width-.01 || q.left>=p.left+p.width-.01 || p.top>=q.top+q.height-.01 || q.top>=p.top+p.height-.01,"overlap "+what);
  });
}
const biggest = (places,tiles,size) => Math.max(...places.filter((_,i) => tiles[i].size===size).map((p,_,__) => area(p)));
/** Fills the window; returns how much of it holds a picture. */
function fill(tiles,width,height) {
  const what = JSON.stringify([tiles.map(t => t.lenses+"x"+t.size).join(" "),width,height]), found = fillSized(tiles,width,height,GAP);
  assert(found,"nothing "+what);
  const {places} = found;
  assert.equal(places.length,tiles.length);
  apart(places,width,height,what);
  places.forEach((p,i) => {
    const wide = tiles[i].lenses*tiles[i].size, shape = ((p.width-GAP*(wide-1))/wide)/((p.height-GAP*(tiles[i].size-1))/tiles[i].size);
    assert(Math.min(shape*9/16,16/9/shape)>=.85-.001,"cut too much "+what);
  });
  // Per lens, because two lenses take twice the room at the same size.
  const each = size => places.map((p,i) => ({p,t:tiles[i]})).filter(x => x.t.size===size).map(x => area(x.p)/x.t.lenses);
  for (const [small,big] of [[1,2],[1,3],[2,3]]) if (each(small).length && each(big).length)
    assert(Math.min(...each(big))>1.2*Math.max(...each(small)),"not bigger "+what);
  return sum(places.map(area))/(width*height);
}

// The classic monitor walls leave nothing black.
assert(fill([M,S,S,S,S,S],1920,1080)>.98,"1 big and 5");
assert(fill([L,S,S,S,S,S,S,S],1920,1080)>.98,"1 largest and 7");
assert(fill([S,S,M,S,S,S,S],1600,900)>.9,"big in the middle");
assert(fill([M,M,S,S,S,S,S,S,S,S],1600,900)>.9,"two big");
// The first camera stands first.
{ const {places} = fillSized([M,S,S,S,S,S],1920,1080,GAP); assert(places[0].left<1 && places[0].top<1); }
{ const {places} = fillSized([S,S,S,S,S,M],1920,1080,GAP); assert(places[5].left+places[5].width>1918 && places[5].top+places[5].height>1078,"last stands last"); }
// Any mix, in many windows.
let seed = 3; const rnd = n => (seed = seed*16807%2147483647)%n;
let black = 0, times = 0, slow = 0;
for (const [w,h] of [[1326,780],[1920,1080],[1000,900],[2400,1200],[900,500]]) for (let n=2; n<=20; n++) for (let k=0; k<6; k++) {
  const tiles = Array.from({length:n},() => ({lenses:rnd(4) ? 1 : 2,size:rnd(5) ? 1 : 2+rnd(2)}));
  if (new Set(tiles.map(t => t.size)).size<2) continue;
  const at = performance.now();
  black += 1-fill(tiles,w,h); times++;
  slow = Math.max(slow,performance.now()-at);
}
assert(black/times<.2,"too much black on average: "+(black/times).toFixed(3));
assert(slow<60,"too slow: "+slow.toFixed(1)+" ms");

// Columns: the page scrolls, pictures keep their shape, and nothing is wider than the page.
for (const width of [340,700,1300]) for (const columns of [1,2,3,4,6]) for (const tiles of [[S],[M,S,S],[S,M,S,S,L,S],[D,S,S,DM,S],[L,D,M,S,S,S,S]]) {
  const {places,height} = stackTiles(tiles,columns,width,6), what = JSON.stringify([columns,width,tiles]);
  apart(places,width,height,what);
  tiles.forEach((t,i) => { if (t.lenses===1) {
    // A tile of n cells also covers the n-1 gaps between them.
    const n = columns===1 ? 1 : Math.min(columns,t.size), shape = (places[i].width-6*(n-1))/(places[i].height-6*(n-1));
    assert(Math.abs(shape/(16/9)-1)<.001,"shape "+what);
  } });
  if (columns>1) tiles.forEach((t,i) => { if (t.size>1 && t.lenses===1) assert(places[i].width>=(width-6*(columns-1))/columns*2-.01,"not bigger "+what); });
}
{ const {places} = stackTiles([D],1,320,6); assert.equal(Math.round(places[0].height),90); }

// Order: new cameras come last, ones that are gone are passed over.
assert.deepEqual(inOrder(["a","b","c","d"],["c","x","a"]),["c","a","b","d"]);
assert.deepEqual(inOrder(["a","b"],[]),["a","b"]);
const before = ["a","b","c","d"];
assert.deepEqual(movedTo(before,"a",2),["b","c","a","d"]);
assert.deepEqual(movedTo(before,"d",0),["d","a","b","c"]);
assert.deepEqual(movedTo(before,"b",99),["a","c","d","b"]);
assert.deepEqual(before,["a","b","c","d"]);
// Hidden cameras (b) and ones that are away (z) keep their place while the others move around them.
assert.deepEqual(mergeOrder(["a","b","z","c"],["a","b","c","d"],["d","c","a"]),["d","b","z","c","a"]);
assert.deepEqual(mergeOrder([],["a","b","c"],["c","a","b"]),["c","a","b"]);
// What was kept is read with care.
const none = {order:[],sizes:{}};
for (const bad of [null,"","nonsense","5","null","[]",'{"order":5,"sizes":7}']) assert.deepEqual(readArrangement(bad),none,String(bad));
assert.deepEqual(readArrangement('{"order":["a",3,"b","a"],"sizes":{"a":2,"b":9,"c":3,"d":"2","e":1}}'),{order:["a","b"],sizes:{a:2,c:3}});
// A dragged camera goes to the place whose middle is nearest.
const spots = [{left:0,top:0,width:100,height:50},{left:100,top:0,width:100,height:50},{left:0,top:50,width:200,height:100}];
assert.equal(nearestSpot(spots,140,20),1);
assert.equal(nearestSpot(spots,90,120),2);
assert.equal(nearestSpot(spots,100,25,1),1,"stays where it is when both are as near");
console.log("Arranging passed ("+Math.round(100*(1-black/times))+" % filled on average, "+slow.toFixed(1)+" ms at most)");
