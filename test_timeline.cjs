// The day timeline's own arithmetic: where clips sit, which one a click means, and how far apart the time labels are.
const assert = require("assert"), fs = require("fs");
const all = fs.readFileSync(__dirname+"/ui/timeline.js","utf8");
const code = all.slice(all.indexOf("const DAY"),all.indexOf("function dayTimeline"));
const {DAY,secondsOf,clockOf,clock12,labelStep,nearestClip,placeOf} = new Function(code+"return {DAY,secondsOf,clockOf,clock12,labelStep,nearestClip,placeOf};")();

// Clock and seconds
assert.equal(secondsOf("00:00:00"),0);
assert.equal(secondsOf("13:49:41"),49781);
assert.equal(secondsOf("07:30"),27000);
assert.equal(clockOf(49781),"13:49:41");
assert.equal(clockOf(49781.9),"13:49:41");
for (const s of [0,59,3600,45296,DAY-1]) assert.equal(secondsOf(clockOf(s)),s);
// The pointer can be a little outside the bar: never show a time that does not exist.
assert.equal(clockOf(-5),"00:00:00");
assert.equal(clockOf(DAY+5),"23:59:59");

// Shown with AM and PM
for (const [from,to] of [["00:00","12:00 AM"],["00:59:59","12:59:59 AM"],["09:05","9:05 AM"],["11:59","11:59 AM"],["12:00","12:00 PM"],["13:49:41","1:49:41 PM"],["23:59:59","11:59:59 PM"]]) assert.equal(clock12(from),to);

// Labels never touch each other, and always divide the day evenly.
for (const width of [320,375,700,950,1400,2800,5600,22800,33600]) {
  const step = labelStep(width);
  assert.equal(DAY%step,0,"uneven at "+width);
  assert(step/DAY*width>=64,"labels touch at "+width);
}
assert(labelStep(33600)<labelStep(1400),"zooming in shows finer times");

// A click plays the clip under it, or else the closest one.
const clips = [{start:1000,seconds:10},{start:5000,seconds:600},{start:5300,seconds:20},{start:9000,seconds:0}];
assert.equal(nearestClip([],500),-1);
assert.equal(nearestClip(clips,1005),0);
assert.equal(nearestClip(clips,0),0);
assert.equal(nearestClip(clips,5100),1);
assert.equal(nearestClip(clips,5310),2,"the later one when two overlap");
assert.equal(nearestClip(clips,5700),1,"measured from the end of a long clip");
assert.equal(nearestClip(clips,DAY),3);
assert.equal(nearestClip([...clips].reverse(),1005),3,"any order");

// A clip never leaves the day, also when it runs past midnight.
assert.deepEqual(placeOf({start:0,seconds:DAY/2}),{left:0,width:50});
for (const c of [{start:DAY-60,seconds:600},{start:DAY-1,seconds:0},{start:0,seconds:DAY*2}]) {
  const {left,width} = placeOf(c);
  assert(left>=0 && width>=0 && left+width<=100+1e-9,"outside the day "+JSON.stringify(c));
}
console.log("Timeline passed");
