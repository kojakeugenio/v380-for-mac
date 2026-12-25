// Plays a camera's SD recording while it comes in, and lets the user go anywhere in it meanwhile.
// The camera sends a recording about as fast as it plays, and only one at a time. So what came stays in the video, a jump
// within it needs nothing, and for a jump elsewhere the camera begins there.
const JOINED = .4;        // two parts this close belong together
const SOON = 3;           // seconds: what comes this soon is worth waiting for
const AHEAD = 12;         // ask for the next part when this little is left: more than there is between pictures that stand alone
const TAIL = 2;           // the last seconds of a recording can be missing
const PAST = 20, PASSED = 30, FAR = 60; // what may go when the video is full
/** The part around this second that is here, as [from,to]. The ranges are in order. */
const stretchAt = (ranges,at) => ranges.find(r => at>=r[0]-JOINED && at<=r[1]+JOINED) || null;
/** The second to ask the camera for, to show what is at `at` and go on from there. Null when it is here or on its way.
    `feed` is what comes in now: whether something does, and the second it began at. */
function askFrom(ranges,at,length,feed) {
  const here = stretchAt(ranges,at), end = length || Infinity;
  if (here && (here[1]-at>AHEAD || here[1]>=end-TAIL)) return null;
  const second = here ? here[1] : Math.max(0,Math.min(at,end-TAIL));
  if (feed.on) {
    const come = stretchAt(ranges,feed.from), to = come ? come[1] : feed.from;
    if (second>=feed.from-JOINED && second<=to+SOON) return null;
  }
  return second;
}
/** Did the camera begin somewhere else altogether? It always begins a little early, at a picture that stands alone. */
const ignored = (asked,began) => asked-began>FAR || (began===0 && asked>15);
/** Does the part that comes from `from` on replace the picture at `at`? `had` is where the part before it ended, 0 for none. */
const under = (at,from,had) => at>=from-JOINED && at<=had+JOINED && had>0;
/** What to drop to make room, as [from,to]: what was watched long ago, else a part far ahead. */
function roomIn(ranges,at,feed) {
  const first = ranges[0];
  if (first && first[0]<at-PASSED) return [first[0],Math.min(first[1],at-PAST)];
  const last = ranges[ranges.length-1];
  return last && last[0]>at+FAR && stretchAt(ranges,feed.from)!==last ? last : null;
}

/** The last bytes of a recording that is complete: an MP4 box that players skip. Without them it was broken off. */
const END = [0,0,0,12,102,114,101,101,111,118,101,114];
/** The last bytes so far, with these new ones. */
const lastBytes = (before,part) => [...before,...part.slice(-END.length)].slice(-END.length);

const FIXED = "This camera only plays from the beginning. ";
/** The cameras that always play from the beginning, whatever they are asked. */
const stuck = new Set();
/** Play into `video` what this camera has. `url(second)` is where the recording comes from, `length()` its seconds as far as they are known.
    `bad(text,busy)` says why there is nothing to see, `note(text)` something in passing. `saving()` tells whether the
    camera reads this very recording for a download: then it cannot begin elsewhere, but it will get there. */
function sdPlayer(video,{camera,url,length,bad,note,saving}) {
  const WAIT = 200, AGAIN = 1500, REST = 3000, MOST = 6, life = new AbortController(), when = {signal:life.signal};
  let stream, buffer, timer, turn = 0, queue = [], more = null, feed = {on:false,from:0}, good = 0, told = false, last = 0, rest = 0;
  const over = () => life.signal.aborted;
  const ranges = () => buffer ? Array.from({length:buffer.buffered.length},(_,i) => [buffer.buffered.start(i),buffer.buffered.end(i)]) : [];
  const size = () => last || length();
  const later = (ms,run=check) => { clearTimeout(timer); timer = setTimeout(run,ms); };

  function check() {
    if (over() || !buffer) return;
    const at = video.currentTime, second = askFrom(ranges(),at,size(),feed);
    if (second===null) return;
    if (!stuck.has(camera)) return ask(second);
    if (stretchAt(ranges(),at)) return;
    note(FIXED+"You can go to any part that has arrived.");
    video.currentTime = good;
  }
  async function ask(second) {
    const mine = ++turn, stop = new AbortController(), all = ranges(), had = stretchAt(all,second), next = all.find(r => r[0]>second+JOINED);
    feed.stop?.abort();
    queue = [];
    more?.();
    feed = {on:true,from:second,asked:second,had:had ? had[1] : 0,until:next ? next[0] : Infinity,tail:[],stop};
    let reply;
    try { reply = await fetch(url(second),{signal:stop.signal}); }
    catch { if (mine===turn && !over()) lost(second,"Could not reach the camera."); return; }
    if (!reply.ok) {
      const j = await reply.json().catch(() => ({}));
      if (mine===turn && !over()) lost(second,j.error || "The camera would not play that recording.",j.busy);
      return;
    }
    if (mine!==turn || over() || !(buffer || await open(reply.headers.get("X-Codec"))) || mine!==turn) { reply.body?.cancel().catch(() => {}); return; }
    told = false;
    feed.from = +reply.headers.get("X-At") || 0;
    feed.landing = true;
    if (ignored(second,feed.from)) {
      stuck.add(camera);
      note(FIXED+"It started over.");
      feed.away = [0,Infinity];
    } else if (under(video.currentTime,feed.from,feed.had)) feed.away = [feed.from,feed.had];
    queue.push("begin");
    const reader = reply.body.getReader();
    for (;;) {
      const part = await reader.read().catch(() => ({done:true}));
      if (mine!==turn) return;
      if (part.done) break;
      feed.tail = lastBytes(feed.tail,part.value);
      queue.push(part.value);
      pump();
      // Leave the rest with the server while the video is full.
      while (queue.length>MOST && mine===turn) await new Promise(go => { more = go; });
    }
    if (mine!==turn) return;
    queue.push("end");
    pump();
  }
  async function open(codec) {
    const type = 'video/mp4; codecs="'+(codec || "avc1.640029")+'"';
    if (!window.MediaSource?.isTypeSupported(type)) {
      stop();
      bad(type.includes("hvc1") ? "This device cannot play H.265 video." : "This device cannot play this recording.");
      return false;
    }
    stream = new MediaSource();
    const ready = new Promise(go => stream.addEventListener("sourceopen",go,{once:true})), address = URL.createObjectURL(stream);
    video.src = address;
    video.play().catch(() => {});
    await ready;
    URL.revokeObjectURL(address);
    if (over()) return false;
    try { buffer = stream.addSourceBuffer(type); }
    catch { stop(); bad("This device cannot play this recording."); return false; }
    buffer.addEventListener("updateend",arrived,when);
    return true;
  }
  /** The seek bar needs the length before everything is here. */
  function measure() {
    if (stream.readyState==="open" && !Number.isFinite(stream.duration) && length()>0) stream.duration = length();
  }
  function arrived() {
    if (over()) return;
    const come = stretchAt(ranges(),feed.from), at = video.currentTime;
    // Show the first picture that came instead of waiting for the exact second, unless the user has moved on.
    if (come && feed.landing) {
      feed.landing = false;
      if (feed.away || !feed.had && Math.abs(at-feed.asked)<TAIL+JOINED && !(at>=come[0] && at<come[1])) video.currentTime = Math.max(come[0],feed.from)+.01;
    }
    // It has reached a part that was here before: the rest is asked for when it is needed.
    if (feed.on && come && come[1]>feed.until+JOINED) { turn++; feed.on = false; feed.stop.abort(); queue = []; more?.(); close(); }
    pump();
  }
  function pump() {
    if (over() || !buffer || buffer.updating) return;
    measure();
    if (queue.length<=MOST) more?.();
    const part = queue[0];
    if (part===undefined) return;
    try {
      if (part==="end") { queue.shift(); return finish(); }
      if (part==="begin") {
        queue.shift();
        if (stream.readyState==="open") buffer.abort();       // the last one may have stopped halfway
        if (feed.away) return buffer.remove(...feed.away);
        return pump();
      }
      buffer.appendBuffer(part);
      queue.shift();
    } catch(e) {
      if (e.name!=="QuotaExceededError") { queue.shift(); return pump(); }
      const room = roomIn(ranges(),video.currentTime,feed);
      if (room) buffer.remove(...room); else setTimeout(pump,AGAIN);
    }
  }
  /** Nothing more comes: the recording is over, or it was broken off and the rest is asked for. Asking twice for the same is enough. */
  function finish() {
    const all = ranges(), come = stretchAt(all,feed.from);
    feed.on = false;
    if (!come || come!==all[all.length-1]) return;
    const broken = feed.tail.join()!==END.join() && come[1]<(size() || Infinity)-TAIL;
    if (broken && !stuck.has(camera) && (saving() || come[1]>feed.had+1)) return check();
    last = come[1];
    close();
  }
  /** The end is here, so the video may end there. Adding to a part before it has opened it again. */
  function close() {
    if (last && !buffer.updating && stream.readyState==="open") stream.endOfStream();
  }
  function lost(second,text,busy) {
    feed.on = false;
    rest = performance.now()+REST;
    const here = stretchAt(ranges(),second);
    if (busy && saving()) {
      if (!told && buffer) note("The camera is reading this recording for your download. The picture goes on when it gets there.");
      told = true;
      return later(AGAIN,buffer ? check : () => ask(video.currentTime));
    }
    if (!buffer) { stop(); return bad(text,busy); }
    if (here && here[1]-video.currentTime>1) return;           // that was only the next part, there is still some left
    note(text);
    if (here) video.pause(); else video.currentTime = good;
  }
  function stop() {
    life.abort();
    clearTimeout(timer);
    turn++;
    feed.stop?.abort();
    queue = [];
    more?.();
  }
  video.addEventListener("error",stop,when);                 // the page tells about it
  video.addEventListener("seeking",() => later(WAIT),when);
  video.addEventListener("waiting",() => later(WAIT),when);
  video.addEventListener("play",() => later(WAIT),when);
  video.addEventListener("timeupdate",() => {
    if (!video.seeking && stretchAt(ranges(),video.currentTime)) good = video.currentTime;
    if (!video.seeking && performance.now()>rest) check();
  },when);
  ask(0);
  return {stop};
}
