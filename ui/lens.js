// Cameras with two lenses send both pictures in one, the second below the first. These show them next to each other.
const lensesOf = video => Math.abs(video.videoWidth/video.videoHeight-8/9)<.06 ? 2 : 1;
/** Draw the given lenses (0 is the upper one) side by side. The canvas takes their full size. */
function drawLenses(canvas,video,lenses) {
  const width = video.videoWidth, height = Math.floor(video.videoHeight/2);
  if (!width || !height) return;
  if (canvas.width!==width*lenses.length || canvas.height!==height) { canvas.width = width*lenses.length; canvas.height = height; }
  const ctx = canvas.getContext("2d");
  lenses.forEach((lens,i) => ctx.drawImage(video,0,lens*height,width,height,i*width,0,width,height));
}
/** Call `draw` now and for every new picture. Returns what ends it. */
function eachFrame(video,draw) {
  let on = true;
  const step = () => {
    if (!on) return;
    draw();
    if (video.requestVideoFrameCallback) video.requestVideoFrameCallback(step); else requestAnimationFrame(step);
  };
  step();
  return () => { on = false; };
}
