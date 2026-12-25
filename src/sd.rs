//! Playing a camera's own SD-card recordings. The list and the video both come over V380's relay,
//! using the older cameras' 361 (search) and 363 (play) commands in `old.rs`.
//!
//! These cameras play one recording at a time and leave a second viewer without an answer. So each recording has one
//! reader here, a `Reel`, which keeps what arrives in a file, and the player and the download both take it from there.
use crate::mp4::{self, Params, Writer};
use crate::rtsp::{Audio, Sink};
use crate::util::{other, Fail, Res};
use std::collections::HashMap;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Video time runs at 90 kHz.
const SECOND: f64 = 90_000.;
/// A picture's length is only known once the next one arrives; a gap outside this is bogus.
const GAPS: std::ops::Range<u32> = 900..270_000;
const USUAL_GAP: u32 = 6000;
/// A camera begins at a picture that stands alone, so not exactly where it was asked. Further off than this it did something else.
const NEAR: f64 = 60.;
/// How long the camera gets to stop one recording before the next is asked for.
const LET_GO: Duration = Duration::from_secs(3);
/// A camera that has just stopped needs a breath, and may miss the next request all the same: then it is asked again soon.
const BREATH: Duration = Duration::from_millis(300);
const PATIENCE: [Duration; 3] = [Duration::from_millis(1200), Duration::from_secs(3), Duration::from_secs(8)];
/// The page asks how a download is doing all the time. Not for this long: that page is gone.
const FORGOTTEN: Duration = Duration::from_secs(5);
/// An MP4 box that players skip. It tells the page that the recording was not broken off, but is over.
const OVER: &[u8; 12] = b"\0\0\0\x0cfreeover";
/// Pictures handed to the page at once.
const HANDFUL: usize = 48;
/// A finished download waits this long to be picked up.
const KEPT: Duration = Duration::from_secs(600);

/// The camera-clock seconds to search for the last `days` days. Cameras keep local time as if it were UTC, so `now` is
/// this device's local time. A day extra at the end allows for a camera whose clock runs ahead.
pub fn window(now: chrono::NaiveDateTime, days: u64) -> (u64, u64) {
    let now = now.and_utc().timestamp().max(0) as u64;
    (now.saturating_sub(days * 86400), now + 86400)
}

/// One recording: its camera, its number on the card, and the second it begins (camera clock).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub device: u64,
    pub id: u32,
    pub from: u64,
}
/// Has a camera play a recording from this second on: `play(place, second, patience, stop, sink)`. It returns when that is
/// over, or when the camera has not answered for as long as the patience lasts.
pub type Play = dyn Fn(&Place, u64, Duration, &AtomicBool, &mut dyn Sink) -> Res<()> + Send + Sync;

/// Where one picture is in the reel's file, and when it shows.
#[derive(Clone, Copy)]
struct Shot {
    at: u64,
    size: u32,
    time: u32,
    duration: u32,
    key: bool,
}
/// What tells one playback's beginning from another's: the camera's own time, and the first picture.
#[derive(Clone, Copy, PartialEq)]
struct Beginning {
    stamp: u64,
    print: u64,
}
#[derive(Default)]
struct Tape {
    users: usize,
    params: Option<Arc<Params>>,
    stamp: u64,
    beginning: Option<Beginning>,
    shots: Vec<Shot>,
    held: Option<(Vec<u8>, u32, bool)>, // a picture waiting for the next, to learn its length
    writer: Option<Writer>,
    file: Option<PathBuf>, // the finished recording
    ended: Option<Instant>,
    error: Option<Fail>,
}
impl Tape {
    /// Seconds of video that are here.
    fn seconds(&self) -> f64 {
        self.shots
            .last()
            .map_or(0., |s| (s.time as f64 + s.duration as f64) / SECOND)
    }
    fn path(&self) -> Option<PathBuf> {
        let part = || self.writer.as_ref().map(|w| w.part().0.to_path_buf());
        self.file.clone().or_else(part)
    }
}

/// One playback by the camera, and everything that came of it.
struct Reel {
    place: Place,
    skip: u64,
    stop: AtomicBool,
    tape: Mutex<Tape>,
    news: Condvar,
    folder: PathBuf,
    stem: String,
}
impl Reel {
    fn lock(&self) -> MutexGuard<'_, Tape> {
        self.tape.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Wait for `ready` to give something, at most this long.
    fn wait<T>(&self, limit: Duration, mut ready: impl FnMut(&Tape) -> Option<T>) -> Option<T> {
        let (mut tape, until) = (self.lock(), Instant::now() + limit);
        loop {
            if let Some(found) = ready(&tape) {
                return Some(found);
            }
            let left = until.checked_duration_since(Instant::now())?;
            tape = self
                .news
                .wait_timeout(tape, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
    fn add(&self, tape: &mut Tape, data: &[u8], time: u32, duration: u32, key: bool) {
        let written = (|| {
            if tape.writer.is_none() {
                let Some(p) = &tape.params else { return Ok(()) };
                tape.writer = Some(Writer::new(&self.folder, &self.stem, (**p).clone())?);
            }
            let Some(w) = &mut tape.writer else { return Ok(()) };
            let at = w.part().1;
            w.add(data, duration, key)?;
            w.flush()?;
            let size = data.len() as u32;
            tape.shots.push(Shot { at, size, time, duration, key });
            Ok::<_, std::io::Error>(())
        })();
        if written.is_err() {
            tape.error = Some(other(
                "The recording could not be stored on this device. Check its free space.",
            ));
            self.stop.store(true, Ordering::Relaxed);
        }
    }
    /// The camera is done, or was told to stop.
    fn finish(&self, result: Res<()>) {
        let mut tape = self.lock();
        if let Some((data, time, key)) = tape.held.take() {
            self.add(&mut tape, &data, time, USUAL_GAP, key);
        }
        let given_up = self.stop.load(Ordering::Relaxed);
        if let Some(w) = tape.writer.take() {
            let part = w.part().0.to_path_buf();
            match if given_up { None } else { w.finish().ok() } {
                Some(file) => tape.file = Some(file),
                None => {
                    let _ = std::fs::remove_file(part);
                }
            }
        }
        if let (Err(e), None) = (result, &tape.error) {
            tape.error = Some(e);
        }
        tape.ended = Some(Instant::now());
        drop(tape);
        self.news.notify_all();
    }
}
impl Drop for Reel {
    fn drop(&mut self) {
        if let Some(file) = self.lock().path() {
            let _ = std::fs::remove_file(file);
        }
    }
}
/// Lets the camera's pictures into the reel.
struct Winder<'a>(&'a Reel);
impl Sink for Winder<'_> {
    fn params(&mut self, p: Params) {
        let mut tape = self.0.lock();
        if tape.params.is_none() {
            tape.params = Some(Arc::new(p));
        }
    }
    fn began(&mut self, stamp: u64) {
        self.0.lock().stamp = stamp;
    }
    fn picture(&mut self, nals: &[Vec<u8>], time: u32, key: bool) {
        let mut data = Vec::with_capacity(nals.iter().map(|n| n.len() + 4).sum());
        for n in nals {
            data.extend((n.len() as u32).to_be_bytes());
            data.extend(n);
        }
        let mut tape = self.0.lock();
        if tape.beginning.is_none() {
            let mut print = std::hash::DefaultHasher::new();
            data.hash(&mut print);
            tape.beginning = Some(Beginning { stamp: tape.stamp, print: print.finish() });
        }
        if let Some((before, at, alone)) = tape.held.replace((data, time, key)) {
            let gap = time.wrapping_sub(at);
            let duration = if GAPS.contains(&gap) { gap } else { USUAL_GAP };
            self.0.add(&mut tape, &before, at, duration, alone);
        }
        drop(tape);
        self.0.news.notify_all();
    }
    fn audio(&mut self, _: &Audio, _: &[u8]) {}
    fn ready(&mut self, _: Option<&Audio>, _: &str) {}
}

/// Someone who needs a reel. The camera stops when the last one leaves.
pub struct Hold(Arc<Reel>);
impl Hold {
    /// None when the reel is being given up already.
    fn on(reel: &Arc<Reel>) -> Option<Hold> {
        let mut tape = reel.lock();
        if reel.stop.load(Ordering::Relaxed) {
            return None;
        }
        tape.users += 1;
        Some(Hold(reel.clone()))
    }
    /// Wait until the camera has played it all, and give the finished recording.
    pub fn file(&self) -> Res<PathBuf> {
        let mut tape = self.0.lock();
        while tape.ended.is_none() {
            tape = self.0.news.wait(tape).unwrap_or_else(|e| e.into_inner());
        }
        match (&tape.file, &tape.error) {
            (Some(file), _) => Ok(file.clone()),
            (None, Some(e)) => Err(e.clone()),
            _ => Err(other("No video came from that recording.")),
        }
    }
}
impl Drop for Hold {
    fn drop(&mut self) {
        let mut tape = self.0.lock();
        tape.users -= 1;
        if tape.users == 0 && tape.ended.is_none() {
            self.0.stop.store(true, Ordering::Relaxed);
        }
    }
}

/// How far a download is.
#[derive(Debug, PartialEq)]
pub struct Progress {
    pub seconds: f64,
    pub done: bool,
    /// Why it stopped, if the camera did not simply play it to the end. There can be a file all the same.
    pub error: Option<String>,
    pub usable: bool,
}

/// A download, and when the page last asked how it is doing.
struct Saving {
    hold: Hold,
    asked: Instant,
}
/// Every recording that is being read, and the last one that was.
pub struct Shelf {
    folder: PathBuf,
    play: Arc<Play>,
    reels: Mutex<Vec<Arc<Reel>>>,
    saving: Mutex<HashMap<Place, Saving>>,
    /// How each recording begins, to tell where a camera really started when it was asked for a later second.
    beginnings: Mutex<HashMap<Place, Beginning>>,
    /// Counts the viewers of each camera: only the newest goes on.
    turns: Arc<Mutex<HashMap<u64, u64>>>,
    count: AtomicU64,
}
fn open<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
const STEM: &str = "sd-";
impl Shelf {
    pub fn new(folder: &Path, play: Arc<Play>) -> Shelf {
        // What a crash or a forced quit left behind.
        for f in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if f.file_name().to_string_lossy().starts_with(STEM) {
                let _ = std::fs::remove_file(f.path());
            }
        }
        Shelf {
            folder: folder.into(),
            play,
            reels: Default::default(),
            saving: Default::default(),
            beginnings: Default::default(),
            turns: Default::default(),
            count: Default::default(),
        }
    }
    /// The reel with this whole recording, if there is a good one.
    fn whole(&self, place: &Place) -> Option<Hold> {
        let good = |r: &&Arc<Reel>| {
            let tape = r.lock();
            r.place == *place && r.skip == 0 && (tape.ended.is_none() || tape.error.is_none())
        };
        let reels = open(&self.reels);
        let found = reels.iter().find(good).and_then(Hold::on);
        found
    }
    /// Have the camera play from `skip` seconds into the recording. When it is still letting go of another one it is busy,
    /// except when that is taking too long.
    fn start(&self, place: &Place, skip: u64, late: bool) -> Res<Hold> {
        let mut reels = open(&self.reels);
        let here = |r: &&Arc<Reel>| r.place.device == place.device;
        let waited = reels.iter().filter(here).any(|r| r.lock().ended.is_none_or(|t| t.elapsed() < LET_GO));
        // Only what is in use stays, and what was asked for again would have been found.
        reels.retain(|r| {
            let tape = r.lock();
            tape.users > 0 || tape.ended.is_none()
        });
        let leaving = |r: &Arc<Reel>| late && r.stop.load(Ordering::Relaxed);
        if reels.iter().filter(here).any(|r| r.lock().ended.is_none() && !leaving(r)) {
            return Err(busy());
        }
        let number = self.count.fetch_add(1, Ordering::Relaxed);
        let reel = Arc::new(Reel {
            place: *place,
            skip,
            stop: false.into(),
            tape: Default::default(),
            news: Condvar::new(),
            folder: self.folder.clone(),
            stem: format!("{STEM}{}-{}-{number}", place.device, place.id),
        });
        let hold = Hold::on(&reel).ok_or_else(busy)?;
        reels.push(reel.clone());
        let play = self.play.clone();
        std::thread::spawn(move || {
            let run = |patience| play(&reel.place, reel.skip, patience, &reel.stop, &mut Winder(&reel));
            let over = || reel.stop.load(Ordering::Relaxed);
            let mut result = Ok(());
            for patience in &PATIENCE[if waited { 0 } else { PATIENCE.len() - 1 }..] {
                if waited {
                    std::thread::sleep(BREATH);
                }
                if over() {
                    break;
                }
                result = run(*patience);
                if result.is_ok() || reel.lock().beginning.is_some() {
                    break;
                }
            }
            reel.finish(result);
        });
        Ok(hold)
    }
    /// Whoever watched this camera's card until now is over.
    fn next_turn(&self, device: u64) -> u64 {
        let turn = {
            let mut turns = open(&self.turns);
            let turn = turns.entry(device).or_default();
            *turn += 1;
            *turn
        };
        for r in open(&self.reels).iter() {
            drop(r.lock()); // Whoever has just looked is waiting by now, and hears this.
            r.news.notify_all();
        }
        turn
    }
    /// Show a recording from this second on. Whoever watched this camera's card before makes room.
    pub fn show(&self, place: &Place, at: f64) -> Res<View> {
        let turn = self.next_turn(place.device);
        let here = |hold: &Hold| {
            let tape = hold.0.lock();
            at < 1. || tape.seconds() > at || tape.ended.is_some()
        };
        let hold = match self.whole(place).filter(here) {
            Some(hold) => hold,
            None => self.start_soon(place, at.max(0.) as u64, || open(&self.turns).get(&place.device) == Some(&turn))?,
        };
        Ok(View {
            at,
            turn,
            hold,
            turns: self.turns.clone(),
            file: None,
            next: 0,
            base: 0,
            number: 0,
            over: false,
        })
    }
    /// Is this camera playing a recording for a download?
    fn reading(saving: &HashMap<Place, Saving>, device: u64) -> bool {
        let on = |s: &Saving| s.hold.0.lock().ended.is_none();
        saving.iter().any(|(p, s)| p.device == device && on(s))
    }
    /// The viewer before this one needs a moment to notice that it is over. `wanted` is asked before each try.
    fn start_soon(&self, place: &Place, skip: u64, wanted: impl Fn() -> bool) -> Res<Hold> {
        let until = Instant::now() + LET_GO;
        loop {
            if !wanted() {
                return Err(busy());
            }
            // A download goes on to the end: there is no use in waiting for it here.
            let saving = Self::reading(&open(&self.saving), place.device);
            let late = Instant::now() >= until;
            match self.start(place, skip, late) {
                Err(_) if !saving && !late => std::thread::sleep(Duration::from_millis(30)),
                result => return result,
            }
        }
    }
    /// For a download: it goes before everyone who is watching, also those who come while it waits.
    fn start_first(&self, place: &Place) -> Res<Hold> {
        self.start_soon(place, 0, || self.next_turn(place.device) > 0)
    }
    /// Where the view begins, in seconds, once its first picture is here.
    pub fn begin(&self, view: &mut View, limit: Duration) -> Res<(Arc<Params>, f64)> {
        let reel = view.hold.0.clone();
        let first = reel.wait(limit, |t| {
            if !view.mine() {
                return Some(Err(busy())); // The user has moved on already.
            }
            if t.shots.is_empty() && t.ended.is_none() {
                return None;
            }
            let ready = (t.params.clone(), t.beginning, t.path());
            Some(match ready {
                (Some(p), Some(b), Some(path)) if !t.shots.is_empty() => Ok((p, b, File::open(path))),
                _ => Err(t.error.clone().unwrap_or_else(|| other("No video came from that recording."))),
            })
        });
        let (params, beginning, file) =
            first.unwrap_or_else(|| Err(other("The camera did not send that recording in time.")))?;
        view.file = Some(file.map_err(|e| other(e.to_string()))?);
        let start = if reel.skip == 0 {
            open(&self.beginnings).insert(reel.place, beginning);
            // Begin at the last picture before that second that stands alone.
            let (tape, wanted) = (reel.lock(), (view.at * SECOND) as u32);
            let good = |s: &Shot| s.key && s.time <= wanted;
            view.next = tape.shots.iter().rposition(good).unwrap_or(0);
            tape.shots[view.next].time as f64 / SECOND
        } else {
            let known = open(&self.beginnings).get(&reel.place).copied();
            let start = really(known, beginning, reel.skip as f64);
            view.base = (start * SECOND) as u64;
            start
        };
        Ok((params, start))
    }
    /// Start saving a recording, or go on with it.
    pub fn save(&self, place: &Place) -> Res<()> {
        let mut saving = open(&self.saving);
        saving.retain(|_, s| s.hold.0.lock().ended.is_none_or(|t| t.elapsed() < KEPT));
        let failed = |s: &Saving| {
            let tape = s.hold.0.lock();
            tape.ended.is_some() && tape.file.is_none()
        };
        if let Some(s) = saving.get_mut(place).filter(|s| !failed(s)) {
            s.asked = Instant::now();
            return Ok(());
        }
        saving.remove(place);
        if Self::reading(&saving, place.device) {
            return Err(busy());
        }
        // Playing from somewhere further on ends here: the camera reads only one at a time.
        let hold = match self.whole(place) {
            Some(hold) => hold,
            None => {
                drop(saving);
                let hold = self.start_first(place)?;
                saving = open(&self.saving);
                hold
            }
        };
        saving.insert(*place, Saving { hold, asked: Instant::now() });
        Ok(())
    }
    /// Downloads whose page was closed: the next one can go on with them.
    pub fn orphans(&self) -> Vec<Place> {
        let saving = open(&self.saving);
        let gone = saving.iter().filter(|(_, s)| s.asked.elapsed() > FORGOTTEN);
        gone.map(|(place, _)| *place).collect()
    }
    pub fn progress(&self, place: &Place) -> Option<Progress> {
        let mut saving = open(&self.saving);
        let one = saving.get_mut(place)?;
        one.asked = Instant::now();
        let tape = one.hold.0.lock();
        Some(Progress {
            seconds: tape.seconds(),
            done: tape.ended.is_some(),
            error: tape.error.as_ref().map(|e| e.text.clone()),
            usable: tape.file.is_some(),
        })
    }
    /// The download is over, or no longer wanted.
    pub fn forget(&self, place: &Place) {
        open(&self.saving).remove(place);
    }
    /// The whole recording, for the file it ends up in.
    pub fn take(&self, place: &Place) -> Res<Hold> {
        let kept = open(&self.saving).get(place).and_then(|s| Hold::on(&s.hold.0));
        match kept.or_else(|| self.whole(place)) {
            Some(hold) => Ok(hold),
            None => self.start_first(place),
        }
    }
}
pub const BUSY: &str = "The camera is busy with another recording. It plays one at a time.";
fn busy() -> Fail {
    other(BUSY)
}
/// The second a playback really began at, when it was asked for `asked`.
fn really(known: Option<Beginning>, now: Beginning, asked: f64) -> f64 {
    let Some(known) = known else { return asked };
    if known.print == now.print {
        return 0.; // The very same picture: the camera started over.
    }
    let passed = now.stamp as f64 / 1000. - known.stamp as f64 / 1000.;
    if passed > 0. && (passed - asked).abs() <= NEAR {
        passed
    } else {
        asked
    }
}

/// One viewer's way through a reel.
pub struct View {
    at: f64,
    turn: u64,
    hold: Hold,
    turns: Arc<Mutex<HashMap<u64, u64>>>,
    file: Option<File>,
    next: usize,
    base: u64,
    number: u32,
    over: bool,
}
impl View {
    /// Is this still what the user wants to see from this camera?
    fn mine(&self) -> bool {
        open(&self.turns).get(&self.hold.0.place.device) == Some(&self.turn)
    }
    /// The next pictures as MP4 pieces: empty when none came in time, None at the end or when someone else is watching.
    pub fn more(&mut self, limit: Duration) -> std::io::Result<Option<Vec<u8>>> {
        let next = self.next;
        let found = self.hold.0.wait(limit, |t| {
            let rest = &t.shots[next.min(t.shots.len())..];
            if !self.mine() {
                Some((vec![], false))
            } else if !rest.is_empty() {
                Some((rest[..rest.len().min(HANDFUL)].to_vec(), false))
            } else {
                t.ended.map(|_| (vec![], t.error.is_none()))
            }
        });
        let shots = match found {
            None => return Ok(Some(vec![])),
            Some((shots, complete)) if shots.is_empty() => {
                let last = complete && !std::mem::replace(&mut self.over, true);
                return Ok(last.then(|| OVER.to_vec()));
            }
            Some((shots, _)) => shots,
        };
        let Some(file) = &mut self.file else { return Ok(None) };
        let mut out = vec![];
        for s in &shots {
            let mut data = vec![0; s.size as usize];
            file.seek(SeekFrom::Start(s.at))?;
            file.read_exact(&mut data)?;
            self.number += 1;
            let time = self.base + s.time as u64;
            out.extend(mp4::fragment(self.number, time, s.duration, s.key, &data));
        }
        self.next += shots.len();
        Ok(Some(out))
    }
}

#[cfg(test)]
#[path = "sd_tests.rs"]
mod tests;
