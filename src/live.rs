//! One shared camera connection, handed to every viewer, recording and the motion watcher.
use crate::cloud;
use crate::mp4::{self, Params, Writer};
use crate::rtsp::{self, Audio, Sink};
use crate::util::*;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const FULL: &str = "This device's storage is almost full.";
pub const HISTORY: Duration = Duration::from_millis(2500);

/// One picture in MP4 form: each NAL unit follows its length.
pub struct Frame {
    pub seq: u64,
    pub data: Vec<u8>,
    pub time: u64,
    pub duration: u32,
    pub key: bool,
    pub at: Instant,
}

pub struct State {
    pub params: Option<Arc<Params>>,
    pub recent: VecDeque<Arc<Frame>>, // starts with a picture that stands alone
    pub epoch: u64,                   // changes when viewers must start over
    pub status: String,
    pub fps: f64,
    seq: u64,
    writer: Option<Writer>,
    pub recording: Option<String>,
    pub record_error: String,
    audio: Option<Option<Audio>>, // unknown until connected
    audio_name: String,
    listeners: Vec<SyncSender<Vec<u8>>>,
}

pub struct Live {
    state: Mutex<State>,
    news: Condvar,
    target: Mutex<(Option<Url>, Arc<AtomicBool>)>,
    wake: Condvar,
    paused: AtomicBool,
    /// Set for the extra cameras of the grid: each keeps to its own camera and way.
    only: Option<Source>,
    closed: AtomicBool,
    /// The picture comes over V380's own service at home, because the camera's RTSP is off.
    local: AtomicBool,
    /// Recording stops when the device has less free space than this.
    spare: AtomicU64,
}

pub enum Source {
    /// The camera's address, and another one to try when that does not work.
    Address(Url, Option<Url>),
    V380(u64, Arc<cloud::Cloud>),
}

impl Live {
    pub fn new() -> Arc<Live> {
        Self::make(None, None)
    }
    /// One more camera, next to the one in view.
    pub fn extra(source: Source) -> Arc<Live> {
        let url = match &source {
            Source::Address(u, _) => Some(u.clone()),
            Source::V380(id, _) => Url::parse(&format!("rtsp://v380/{id}")),
        };
        Self::make(url, Some(source))
    }
    fn make(url: Option<Url>, only: Option<Source>) -> Arc<Live> {
        let live = Arc::new(Live {
            state: Mutex::new(State {
                params: None,
                recent: VecDeque::new(),
                epoch: 0,
                status: "Not configured".into(),
                fps: 0.,
                seq: 0,
                writer: None,
                recording: None,
                record_error: String::new(),
                audio: None,
                audio_name: String::new(),
                listeners: vec![],
            }),
            news: Condvar::new(),
            target: Mutex::new((url, Arc::new(AtomicBool::new(false)))),
            wake: Condvar::new(),
            paused: AtomicBool::new(false),
            only,
            closed: AtomicBool::new(false),
            local: AtomicBool::new(false),
            spare: AtomicU64::new(crate::motion::SPARE),
        });
        let me = live.clone();
        std::thread::spawn(move || me.run());
        live
    }
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_url(&self, url: Option<Url>) {
        let mut target = self.target.lock().unwrap();
        if target.0 != url {
            self.stop_recording();
            forget(&mut self.state());
        }
        self.say("Connecting...");
        target.0 = url;
        target.1.store(true, Ordering::Relaxed);
        self.wake.notify_all();
        self.news.notify_all();
    }
    /// Let go of the camera while the app is in the background.
    pub fn pause(&self, on: bool) {
        if on {
            self.stop_recording();
        }
        self.paused.store(on, Ordering::Relaxed);
        let target = self.target.lock().unwrap();
        if on {
            target.1.store(true, Ordering::Relaxed)
        }
        self.wake.notify_all();
    }
    /// Leave the camera for good.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.pause(true);
    }
    pub fn local(&self) -> bool {
        self.local.load(Ordering::Relaxed)
    }
    /// RTSP, or V380's own service on this network when the camera has no RTSP.
    fn direct(
        &self,
        url: &Url,
        stop: &Arc<AtomicBool>,
        feed: &mut Feed,
        steer: &crate::v380::Steer,
    ) -> Res<()> {
        match rtsp::play(url, stop, feed) {
            Err(e)
                if e.kind == Kind::Unavailable
                    && feed.count == 0
                    && !stop.load(Ordering::Relaxed) =>
            {
                match crate::v380::beside(&url.host) {
                    Some(line) => {
                        self.local.store(true, Ordering::Relaxed);
                        let result = line.and_then(|l| {
                            crate::v380::play(
                                l,
                                if self.only.is_none() { 2 } else { 1 },
                                stop,
                                feed,
                                steer,
                            )
                        });
                        self.local.store(false, Ordering::Relaxed);
                        // Its reason says more than that RTSP is missing. V380's servers may still step in.
                        result.map_err(|e| {
                            if feed.count == 0 {
                                Fail::new(Kind::Unavailable, e.text)
                            } else {
                                e
                            }
                        })
                    }
                    None => match crate::old::beside(&url.host) {
                        Some(line) => {
                            self.local.store(true, Ordering::Relaxed);
                            let result = line.and_then(|l| {
                                l.play(if self.only.is_none() { 2 } else { 1 }, stop, feed, steer)
                            });
                            self.local.store(false, Ordering::Relaxed);
                            result.map_err(|e| {
                                if feed.count == 0 {
                                    Fail::new(Kind::Unavailable, e.text)
                                } else {
                                    e
                                }
                            })
                        }
                        None => Err(e),
                    },
                }
            }
            result => result,
        }
    }
    fn say(&self, text: impl Into<String>) {
        self.state().status = text.into()
    }

    fn run(self: Arc<Self>) {
        loop {
            let (url, stop) = {
                let mut target = self.target.lock().unwrap();
                while target.0.is_none() || self.paused.load(Ordering::Relaxed) {
                    if self.closed.load(Ordering::Relaxed) {
                        return;
                    }
                    if target.0.is_none() {
                        self.say("Not configured - open Settings")
                    }
                    target = self.wake.wait(target).unwrap();
                }
                target.1 = Arc::new(AtomicBool::new(false));
                (target.0.clone().unwrap(), target.1.clone())
            };
            self.say("Connecting...");
            let (account, idle) = (cloud::any(), crate::v380::Steer::default());
            let steer = account.as_ref().map_or(&idle, |c| &c.steer);
            let mut feed = Feed {
                live: &self,
                stop: stop.clone(),
                held: None,
                last: 0,
                duration: 6000,
                clock: 0,
                count: 0,
                since: Instant::now(),
                decoder: None,
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match if let Some(only) = &self.only {
                    play_only(&self, only, &stop, &mut feed)
                } else if let Some(c) = cloud::forced() {
                    self.through_v380(&c, &url, &stop, &mut feed)
                } else {
                    self.direct(&url, &stop, &mut feed, steer)
                } {
                    Err(e)
                        if self.only.is_none()
                            && e.kind == Kind::Unavailable
                            && cloud::forced().is_none()
                            && !stop.load(Ordering::Relaxed) =>
                    {
                        match cloud::ready() {
                            Some(c) => self.through_v380(&c, &url, &stop, &mut feed),
                            None => Err(e),
                        }
                    }
                    result => result,
                }
            }))
            .unwrap_or_else(|_| Err(other("The camera sent damaged video.")));
            let was_live = feed.count > 0 || self.state().status == "Live";
            let target = self.target.lock().unwrap();
            {
                let mut s = self.state();
                forget(&mut s);
                s.audio = None;
                s.listeners.clear();
            }
            self.news.notify_all();
            if stop.load(Ordering::Relaxed) || self.paused.load(Ordering::Relaxed) {
                continue;
            }
            self.say(match result {
                _ if was_live => "Stream lost - reconnecting...".into(),
                Err(e) => format!("Cannot open video stream - {}", e.text),
                Ok(()) => "Connecting...".into(),
            });
            let _ = self.wake.wait_timeout(
                target,
                Duration::from_secs(if was_live {
                    1
                } else if matches!(self.only, Some(Source::V380(..))) {
                    20
                } else {
                    5
                }),
            );
        }
    }

    /// Leaves V380's servers again as soon as the camera can be reached without them, unless the user picked them.
    fn through_v380(
        &self,
        cloud: &cloud::Cloud,
        url: &Url,
        stop: &Arc<AtomicBool>,
        feed: &mut Feed,
    ) -> Res<()> {
        self.say("Connecting through V380...");
        let way = cloud.watch()?;
        let leave = Arc::new(AtomicBool::new(false));
        struct Using<'a>(&'a cloud::Cloud, Arc<AtomicBool>);
        impl Drop for Using<'_> {
            fn drop(&mut self) {
                self.0.set_active(false);
                self.1.store(true, Ordering::Relaxed)
            }
        }
        let _using = Using(cloud, leave.clone());
        cloud.set_active(true);
        let (stop, done, host, port) = (
            stop.clone(),
            leave.clone(),
            url.host.clone(),
            url.port.unwrap_or(554),
        );
        let stay = cloud.forced();
        std::thread::spawn(move || {
            for tick in 1u32.. {
                std::thread::sleep(Duration::from_millis(200));
                if done.load(Ordering::Relaxed) {
                    return;
                }
                // This network every half minute. The home PC less often: looking for it takes more traffic.
                if stop.load(Ordering::Relaxed)
                    || !stay && tick % 150 == 0 && crate::link::near(&host, port, tick % 1500 == 0)
                {
                    return done.store(true, Ordering::Relaxed);
                }
            }
        });
        // The small picture: V380's relays are too slow to keep the large one moving.
        way.play(1, &leave, feed, &cloud.steer)
    }

    /// Wait for pictures after `seq`. The first call (None) starts at the newest full picture.
    pub fn next(&self, seq: Option<u64>, epoch: u64, limit: Duration) -> Option<Vec<Arc<Frame>>> {
        let end = Instant::now() + limit;
        let mut s = self.state();
        loop {
            if s.epoch != epoch {
                return None;
            }
            let from = match seq {
                // A viewer that fell too far behind skips ahead.
                Some(n) if s.recent.front().is_some_and(|f| f.seq <= n + 1) => n + 1,
                _ => s
                    .recent
                    .iter()
                    .rev()
                    .find(|f| f.key)
                    .map_or(u64::MAX, |f| f.seq),
            };
            let new: Vec<_> = s.recent.iter().filter(|f| f.seq >= from).cloned().collect();
            if !new.is_empty() {
                return Some(new);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Some(vec![]);
            }
            s = self
                .news
                .wait_timeout(s, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
    /// The stream's description, once there is video to show.
    pub fn open(&self, limit: Duration) -> Option<(Arc<Params>, u64)> {
        let end = Instant::now() + limit;
        let mut s = self.state();
        loop {
            if let (Some(p), false) = (&s.params, s.recent.is_empty()) {
                return Some((p.clone(), s.epoch));
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            s = self
                .news
                .wait_timeout(s, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    pub fn start_recording(&self, folder: &Path, suffix: &str) -> Res<String> {
        let mut s = self.state();
        if let Some(name) = &s.recording {
            return Ok(name.clone());
        }
        let params = s
            .params
            .clone()
            .filter(|_| !s.recent.is_empty())
            .ok_or_else(|| bad("No video yet"))?;
        if self.full(folder) {
            return Err(bad(FULL));
        }
        let name = clip_name("rec", suffix);
        let failed = |_| bad("Could not create a recording on this device.");
        let mut writer = Writer::new(folder, &name, (*params).clone()).map_err(failed)?;
        let from = s.recent.iter().rposition(|f| f.key).unwrap_or(0);
        for f in s.recent.iter().skip(from) {
            writer.add(&f.data, f.duration, f.key).map_err(failed)?
        }
        s.writer = Some(writer);
        s.record_error.clear();
        s.recording = Some(format!("{name}.mp4"));
        Ok(format!("{name}.mp4"))
    }
    fn full(&self, folder: &Path) -> bool {
        crate::decode::free_space(folder) < self.spare.load(Ordering::Relaxed)
    }
    pub fn stop_recording(&self) -> Option<String> {
        let mut s = self.state();
        s.recording = None;
        let path: PathBuf = s
            .writer
            .take()?
            .finish()
            .map_err(|e| s.record_error = format!("The recording could not be saved: {e}"))
            .ok()?;
        Some(path.file_name()?.to_string_lossy().into_owned())
    }

    /// Camera microphone as 8 kHz mono samples.
    pub fn listen(&self) -> Res<Receiver<Vec<u8>>> {
        let mut s = self.state();
        match &s.audio {
            None => Err(other("The camera is not connected.")),
            Some(None) if s.audio_name.is_empty() => Err(other(
                "The camera sends no microphone audio. Turn on audio for RTSP in Settings, Sound.",
            )),
            Some(None) => Err(other(format!(
                "The camera's {} audio is not supported.",
                s.audio_name
            ))),
            Some(Some(_)) => {
                let (tx, rx) = sync_channel(40);
                s.listeners.push(tx);
                Ok(rx)
            }
        }
    }
}
fn play_only(live: &Live, source: &Source, stop: &Arc<AtomicBool>, feed: &mut Feed) -> Res<()> {
    match source {
        Source::Address(url, spare) => {
            match (live.direct(url, stop, feed, &Default::default()), spare) {
                // It answered, but has no such picture.
                (Err(e), Some(spare))
                    if feed.count == 0
                        && !matches!(e.kind, Kind::Unavailable | Kind::NoReply | Kind::Login)
                        && !stop.load(Ordering::Relaxed) =>
                {
                    rtsp::play(spare, stop, feed)
                }
                (result, _) => result,
            }
        }
        Source::V380(id, cloud) => cloud
            .watch_to(*id)?
            .play(1, stop, feed, &Default::default()),
    }
}
fn forget(s: &mut State) {
    s.recent.clear();
    s.params = None;
    s.fps = 0.;
    s.epoch += 1;
}
pub fn clip_name(kind: &str, suffix: &str) -> String {
    format!(
        "{kind}_{}{suffix}",
        chrono::Local::now().format("%Y-%m-%d_%H-%M-%S_%6f")
    )
}

/// Turns what the camera sends into evenly described frames.
struct Feed<'a> {
    live: &'a Live,
    stop: Arc<AtomicBool>,
    held: Option<(Vec<u8>, bool)>,
    last: u32,
    duration: u32,
    clock: u64,
    count: u32,
    since: Instant,
    decoder: Option<crate::audio::Decoder>,
}
impl Sink for Feed<'_> {
    fn params(&mut self, p: Params) {
        let mut s = self.live.state();
        if s.params.as_deref() == Some(&p) {
            return;
        }
        // A new picture size needs a new video: close the recording and restart viewers.
        let changed = s.params.is_some();
        if changed {
            forget(&mut s)
        }
        s.params = Some(Arc::new(p));
        drop(s);
        if changed {
            self.held = None;
            self.live.stop_recording();
        }
    }
    fn picture(&mut self, nals: &[Vec<u8>], time: u32, key: bool) {
        // A picture's length is known when the next one arrives.
        let gap = time.wrapping_sub(self.last);
        if self.held.is_some() && (900..mp4::SCALE * 3).contains(&gap) {
            self.duration = gap
        }
        self.last = time;
        let mut data = Vec::with_capacity(nals.iter().map(|n| n.len() + 4).sum());
        for n in nals {
            data.extend((n.len() as u32).to_be_bytes());
            data.extend(n)
        }
        let Some((data, key)) = self.held.replace((data, key)) else {
            return;
        };
        let mut s = self.live.state();
        if self.stop.load(Ordering::Relaxed) || s.params.is_none() || (s.recent.is_empty() && !key)
        {
            return;
        }
        s.seq += 1;
        let frame = Arc::new(Frame {
            seq: s.seq,
            data,
            time: self.clock,
            duration: self.duration,
            key,
            at: Instant::now(),
        });
        self.clock += self.duration as u64;
        if let Some(w) = &mut s.writer {
            let written = w.add(&frame.data, frame.duration, key);
            let trouble = match written {
                Err(e) => Some(format!("Recording stopped: {e}.")),
                Ok(()) if key && self.live.full(w.part().0) => Some(format!("Recording stopped. {FULL}")),
                Ok(()) => None,
            };
            if let Some(why) = trouble {
                s.recording = None;
                s.record_error = match s.writer.take().map(Writer::finish) {
                    Some(Ok(_)) => format!("{why} The video so far is saved."),
                    // Its file stays, and `motion` completes it.
                    _ => format!("{why} v380 Viewer recovers the video at its next start, once there is room."),
                };
            }
        }
        s.recent.push_back(frame);
        // Keep whole groups of pictures reaching back at least HISTORY.
        while let Some(next) = s.recent.iter().skip(1).position(|f| f.key).map(|i| i + 1) {
            if s.recent[next].at.elapsed() < HISTORY && s.recent.len() < 900 {
                break;
            }
            s.recent.drain(..next);
        }
        if s.recent.len() > 1500 {
            s.recent.clear()
        }
        if s.status != "Live" {
            s.status = "Live".into();
            self.since = Instant::now();
            self.count = 0
        }
        self.count += 1;
        let passed = self.since.elapsed().as_secs_f64();
        if passed >= 2. {
            s.fps = self.count as f64 / passed;
            self.count = 1;
            self.since = Instant::now()
        }
        drop(s);
        self.live.news.notify_all();
    }
    fn audio(&mut self, format: &Audio, data: &[u8]) {
        if self.live.state().listeners.is_empty() {
            self.decoder = None;
            return;
        }
        let decoder = self
            .decoder
            .get_or_insert_with(|| crate::audio::Decoder::new(format));
        let pcm = decoder.decode(data);
        if pcm.is_empty() {
            return;
        }
        self.live.state().listeners.retain(|l| {
            !matches!(
                l.try_send(pcm.clone()),
                Err(std::sync::mpsc::TrySendError::Disconnected(_))
            )
        });
    }
    fn ready(&mut self, audio: Option<&Audio>, name: &str) {
        let mut s = self.live.state();
        s.audio = Some(audio.cloned());
        s.audio_name = name.into();
    }
}

/// Connect, keep the first full picture as a one-picture video, and leave.
pub fn still(address: Url, folder: &Path, limit: Duration) -> Res<PathBuf> {
    struct One {
        params: Option<Params>,
        found: SyncSender<(Params, Vec<u8>)>,
        stop: Arc<AtomicBool>,
    }
    impl Sink for One {
        fn params(&mut self, p: Params) {
            self.params = Some(p)
        }
        fn picture(&mut self, nals: &[Vec<u8>], _: u32, key: bool) {
            let Some(params) = self
                .params
                .clone()
                .filter(|_| key && !self.stop.load(Ordering::Relaxed))
            else {
                return;
            };
            let data = nals
                .iter()
                .flat_map(|n| {
                    (n.len() as u32)
                        .to_be_bytes()
                        .into_iter()
                        .chain(n.iter().copied())
                })
                .collect();
            let _ = self.found.try_send((params, data));
            self.stop.store(true, Ordering::Relaxed);
        }
        fn audio(&mut self, _: &Audio, _: &[u8]) {}
        fn ready(&mut self, _: Option<&Audio>, _: &str) {}
    }
    let (found, picture) = sync_channel(1);
    let (failed, failure) = sync_channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let mut one = One {
        params: None,
        found,
        stop: stop.clone(),
    };
    std::thread::spawn(move || {
        let result = rtsp::play(&address, &one.stop.clone(), &mut one);
        let _ = failed.try_send(result); // before `one` goes, so the reason is there when the wait ends
    });
    let got = picture.recv_timeout(limit);
    stop.store(true, Ordering::Relaxed);
    let Ok((params, data)) = got else {
        return Err(failure
            .try_recv()
            .ok()
            .and_then(Result::err)
            .unwrap_or_else(|| Fail::new(Kind::NoReply, "The camera did not answer.")));
    };
    let unsaved = |_| other("The picture could not be saved.");
    let mut writer = Writer::new(folder, "still", params).map_err(unsaved)?;
    writer.add(&data, 6000, true).map_err(unsaved)?;
    writer.finish().map_err(unsaved)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn feed(live: &Live) -> Feed<'_> {
        Feed {
            live,
            stop: Default::default(),
            held: None,
            last: 0,
            duration: 6000,
            clock: 0,
            count: 0,
            since: Instant::now(),
            decoder: None,
        }
    }
    #[test]
    fn recording_stops_and_is_kept_when_storage_runs_low() {
        let name = hex(&random::<6>());
        let dir = std::env::temp_dir().join(format!("v380viewer-{name}"));
        let live = Live::new();
        let mut feed = feed(&live);
        feed.params(mp4::tests::params());
        for i in 0..5 {
            feed.picture(&[vec![0x65, i]], i as u32 * 6000, true);
        }
        live.spare.store(0, Ordering::Relaxed);
        let file = live.start_recording(&dir, "").unwrap();
        feed.picture(&[vec![0x65, 5]], 30000, true);
        assert!(live.state().recording.is_some());
        live.spare.store(u64::MAX, Ordering::Relaxed);
        feed.picture(&[vec![0x65, 6]], 36000, true);
        assert!(live.state().recording.is_none());
        assert!(live.state().record_error.contains("almost full"));
        assert!(dir.join(file).exists());
        // And none begins while there is no room.
        assert!(live.start_recording(&dir, "").is_err());
        live.close();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
