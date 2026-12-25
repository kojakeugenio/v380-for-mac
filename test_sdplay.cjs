// Scrubbing in an SD recording that is still coming in: when must the camera begin somewhere else, and where?
const assert = require("assert"), fs = require("fs");
const all = fs.readFileSync(__dirname+"/ui/sdplay.js","utf8");
const code = all.slice(all.indexOf("const JOINED"),all.indexOf("function sdPlayer"));
const {under,stretchAt,askFrom,ignored,roomIn,lastBytes,END} = new Function(code+"return {under,stretchAt,askFrom,ignored,roomIn,lastBytes,END};")();
const off = {on:false,from:0}, from = second => ({on:true,from:second});

// What is here
assert.deepEqual(stretchAt([[0,20],[60,80]],70),[60,80]);
assert.equal(stretchAt([[0,20],[60,80]],40),null);
assert.deepEqual(stretchAt([[0.03,20]],0),[0.03,20],"a hair before the first picture");

// Playing along: the camera is ahead, or just about to send it
assert.equal(askFrom([[0,20]],5,120,from(0)),null);
assert.equal(askFrom([[0,20]],19.9,120,from(0)),null);
assert.equal(askFrom([[0,20]],21,120,from(0)),null,"it will be here in a moment");
assert.equal(askFrom([],0,120,from(0)),null,"nothing came yet");
assert.equal(askFrom([],50,120,from(50)),null);
// Scrubbing ahead, and back before the part that came
assert.equal(askFrom([[0,20]],90,120,from(0)),90);
assert.equal(askFrom([[90,95]],30,120,from(90)),30);
// Back to a part that is here: nothing to ask, though something else is coming in
assert.equal(askFrom([[0,20],[90,95]],5,120,from(90)),null);
// Near its end the rest is asked for, from that end and not again from here
assert.equal(askFrom([[0,20],[90,95]],18,120,from(90)),20);
assert.equal(askFrom([[0,20],[90,95]],18,120,off),20);
assert.equal(askFrom([[0,20],[90,95]],18,120,from(20)),null,"asked already, though nothing came yet");
assert.equal(askFrom([[0,20],[90,95]],18,120,from(17.6)),null,"it begins a little early");
// Everything up to the end is here
assert.equal(askFrom([[90,119.4]],118,120,off),null);
assert.equal(askFrom([[90,119.4]],119.4,120,off),null);
// The very end shows the last pictures rather than nothing
assert.equal(askFrom([[0,20]],120,120,off),118);
// An unknown length is no reason to stop asking
assert.equal(askFrom([[0,20]],20,0,off),20);

// A camera that starts over instead of beginning where it was asked
assert.equal(ignored(90,88.2),false);
assert.equal(ignored(90,0),true);
assert.equal(ignored(8,0),false,"the nearest picture that stands alone can be the first");
assert.equal(ignored(300,200),true);

// Video must never be replaced underneath the picture that is showing: then that part goes first
assert.equal(under(6.5,5.9,7),true);
assert.equal(under(1.5,5.9,7),false,"the playhead gets there later");
assert.equal(under(38.9,38.6,0),false,"nothing was here");

// Room for more: first what was watched long ago, then what lies far ahead, never what is about to show
assert.deepEqual(roomIn([[0,200]],150,from(0)),[0,130]);
assert.deepEqual(roomIn([[100,160],[400,500]],110,from(100)),[400,500]);
assert.equal(roomIn([[100,160]],110,from(100)),null);
assert.equal(roomIn([[100,160],[400,500]],110,from(400)),null,"that is what comes in now");
// The mark at the end is found however the bytes are cut
for (let cut=0;cut<=END.length;cut++) {
  const all = Uint8Array.from([7,7,7,...END]), tail = [all.slice(0,cut+3),all.slice(cut+3)].reduce(lastBytes,[]);
  assert.equal(tail.join(),END.join());
}
assert.notEqual(lastBytes([],Uint8Array.from([1,2,3])).join(),END.join());
console.log("Scrubbing in SD recordings passed");
