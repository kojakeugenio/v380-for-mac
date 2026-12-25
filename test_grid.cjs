// The grid's own arithmetic: the cameras fill the page together, without overlap, and little of a picture is cut off.
const assert = require("assert"), fs = require("fs");
const all = fs.readFileSync(__dirname+"/ui/grid.js","utf8");
const code = all.slice(all.indexOf("const WIDE"),all.indexOf("function applyLayout"));
const {packRows,fillArea,lensesOf} = new Function(code+fs.readFileSync(__dirname+"/ui/lens.js","utf8")+"return {packRows,fillArea,lensesOf};")();
const GAP = 4, sum = list => list.reduce((a,b) => a+b,0);
assert.deepEqual(packRows([1,1,1,1],2),[[0,1],[2,3]]);
assert.deepEqual(packRows([2,2,2,1,2,1,2,1,2],4),[[0,1],[2,3,5],[4,6],[7,8]]);
for (const [w,h,n] of [[640,720,2],[1280,1440,2],[1920,2160,2],[640,360,1],[1920,1080,1],[640,480,1],[720,1280,1],[1080,1080,1]]) assert.equal(lensesOf({videoWidth:w,videoHeight:h}),n,w+"x"+h);

function check(units,width,height) {
  const {places} = fillArea(units,width,height,GAP), what = JSON.stringify([units,width,height]);
  assert.equal(places.length,units.length);
  places.forEach((p,i) => {
    assert(p.left>=-.01 && p.top>=-.01 && p.left+p.width<=width+.01 && p.top+p.height<=height+.01,"outside "+what);
    const shape = (p.width-GAP*(units[i]-1))/units[i]/p.height, seen = Math.min(shape*9/16,16/9/shape);
    assert(seen>=.85-.001,"cut too much "+what);
    for (const q of places.slice(0,i)) assert(p.left>=q.left+q.width-.01 || q.left>=p.left+p.width-.01 || p.top>=q.top+q.height-.01 || q.top>=p.top+p.height-.01,"overlap "+what);
  });
  return sum(places.map(p => p.width*p.height))/(width*height);
}
// Nine cameras, six of them with two lenses, in an ordinary window and on a full screen.
const home = [2,2,2,1,2,1,2,1,2];
for (const [w,h] of [[1326,780],[1440,900],[1728,1117],[1920,1080]]) assert(check(home,w,h)>.96,"black left over at "+w+"x"+h);
for (const [w,h] of [[1300,700],[800,900],[2400,1200],[900,400]]) for (let n=1; n<=32; n++) {
  check(Array(n).fill(1),w,h); check(Array(n).fill(2),w,h); check(Array.from({length:n},(_,i) => i%3 ? 1 : 2),w,h);
}
console.log("Grid filling passed");
