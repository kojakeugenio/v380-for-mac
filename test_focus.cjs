// Holding a tile: it grows as far as there is room, keeps the shape of the picture, and zooms in where that is not enough.
const assert = require("assert"), fs = require("fs");
const all = fs.readFileSync(__dirname+"/ui/focus.js","utf8");
const {growTo} = new Function(all.slice(all.indexOf("const ENOUGH"),all.indexOf("function holding"))+"return {growTo};")();
const WIDE = 16/9, near = (a,b,what) => assert(Math.abs(a-b)<.5,what+": "+a+" is not "+b);
function inside(p,area,what) {
  assert(p.left>=area.left-.01 && p.top>=area.top-.01 && p.left+p.width<=area.left+area.width+.01 && p.top+p.height<=area.top+area.height+.01,"outside "+what);
  near(p.left+p.width/2,area.left+area.width/2,"middle "+what);
}
// A small tile in a large window: the whole picture, as large as it goes.
{ const area = {left:0,top:0,width:1350,height:790}, p = growTo(area,WIDE,440);
  inside(p,area,"window"); near(p.width,1350,"width"); near(p.width/p.height,WIDE,"shape"); assert.equal(p.zoom,1); }
// A low window: the height decides.
{ const area = {left:10,top:300,width:1600,height:450}, p = growTo(area,WIDE,300);
  inside(p,area,"low"); near(p.height,450,"height"); near(p.width/p.height,WIDE,"shape"); assert.equal(p.zoom,1); }
// Half a phone wide: the whole width is already twice as large.
{ const area = {left:0,top:0,width:351,height:600}, p = growTo(area,WIDE,172);
  near(p.width,351,"width"); near(p.width/p.height,WIDE,"shape"); assert.equal(p.zoom,1); }
// Already as wide as the phone: it grows downwards, and that alone makes the picture twice as large.
{ const area = {left:0,top:0,width:351,height:600}, p = growTo(area,WIDE,351);
  inside(p,area,"phone"); near(p.width,351,"width"); near(p.height,2*351/WIDE,"height"); near(p.zoom,1,"zoom"); }
// Already as large as the window: only zooming in is left. In all, the picture is twice as large.
{ const area = {left:0,top:0,width:1350,height:790}, p = growTo(area,WIDE,1350);
  inside(p,area,"full"); near(p.height,790,"height"); near(p.zoom*790/(1350/WIDE),2,"twice"); }
// A camera that stands upright.
{ const area = {left:0,top:0,width:1350,height:790}, p = growTo(area,9/16,200);
  inside(p,area,"tall"); near(p.height,790,"height"); near(p.width/p.height,9/16,"shape"); }
console.log("Holding a tile passed");
