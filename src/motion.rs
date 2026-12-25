//! Save a short video on this device when something moves in the picture.
use crate::live::{clip_name, Frame, Live};
use crate::mp4::{Params, Writer, PART};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SAMPLE: Duration = Duration::from_millis(300); // between comparisons
const AFTER: Duration = Duration::from_secs(8); // kept after the movement ends
const LONGEST: Duration = Duration::from_secs(60); // then a new clip starts
const LIMIT: u64 = 5_000_000_000; // bytes of motion clips; the oldest go first
/// Always leave this much disk space free.
pub const SPARE: u64 = 1_000_000_000;

#[derive(Default, Clone)]
pub struct Status {
    pub on: bool,
    pub saving: bool,
    pub saved: u32,
    pub error: String,
    pub suffix: String,
}

pub struct Motion {
    pub status: Mutex<Status>,
    quiet: Mutex<Instant>,
    folder: PathBuf,
}

/// Small grey pictures, one after another.
#[derive(Default)]
pub struct Watcher {
    last: Vec<u8>,
    hits: u32,
}
impl Watcher {
    pub fn moved(&mut self, view: Vec<u8>, quiet: bool, saving: bool) -> bool {
        let before = std::mem::replace(&mut self.last, view);
        if before.len() != self.last.len() || before.is_empty() || quiet {
            self.hits = 0;
            return false;
        }
        let changed = before
            .iter()
            .zip(&self.last)
            .filter(|(a, b)| a.abs_diff(**b) > 25)
            .count();
        let share = changed as f64 / before.len() as f64;
        // A change of the whole picture is a light or the camera turning, not a visitor.
        self.hits = if share > 0.006 && share < 0.6 {
            self.hits + 1
        } else {
            0
        };
        self.hits >= 2 || (saving && self.hits > 0)
    }
}
/// Average each 8 by 8 block of the brightness plane.
pub fn shrink(luma: &[u8], width: usize, height: usize, stride: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(width / 8 * (height / 8));
    for y in 0..height / 8 {
        for x in 0..width / 8 {
            let mut sum = 0u32;
            for row in 0..8 {
                let at = (y * 8 + row) * stride + x * 8;
                let Some(line) = luma.get(at..at + 8) else {
                    return vec![];
                };
                sum += line.iter().map(|&v| v as u32).sum::<u32>();
            }
            out.push((sum / 64) as u8);
        }
    }
    out
}
/// The decoder wants start codes instead of lengths, and the parameters before each full picture.
pub fn annexb(params: &Params, frame: &Frame) -> Vec<u8> {
    let mut out = Vec::with_capacity(frame.data.len() + 64);
    if frame.key {
        for p in params.sets() {
            out.extend([0, 0, 0, 1]);
            out.extend(p)
        }
    }
    let mut rest = &frame.data[..];
    while rest.len() > 4 {
        let n = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
        let Some(nal) = rest.get(4..4 + n) else { break };
        out.extend([0, 0, 0, 1]);
        out.extend(nal);
        rest = &rest[4 + n..];
    }
    out
}

/// Recordings that were cut off when v380 Viewer or the device stopped.
fn cut_off(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (name.starts_with("motion_") || name.starts_with("rec_")) && name.ends_with(PART)
        })
        .map(|e| e.path())
        .collect()
}
/// Complete them with the video they have. One that fails, on a full disk for example, is tried again at the next start.
fn rescue(broken: &[PathBuf]) {
    for part in broken {
        if let Err(e) = crate::mp4::recover(part) {
            eprintln!("A recording could not be recovered: {e}");
        }
    }
}

struct Clip {
    writer: Writer,
    began: Instant,
    moved: Instant,
}

impl Motion {
    pub fn new(folder: PathBuf, live: Arc<Live>) -> Arc<Motion> {
        // Listed now, before a new recording can begin. Long ones take a moment, so they are completed in the background.
        let broken = cut_off(&folder);
        std::thread::spawn(move || rescue(&broken));
        let me = Arc::new(Motion {
            status: Default::default(),
            quiet: Mutex::new(Instant::now()),
            folder,
        });
        let watcher = me.clone();
        std::thread::spawn(move || loop {
            if !watcher.on() {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            if let Some((params, epoch)) = live.open(Duration::from_secs(1)) {
                if let Err(e) = watcher.watch(&live, params, epoch) {
                    watcher.status.lock().unwrap().error = format!("Motion clips: {e}");
                    std::thread::sleep(Duration::from_secs(5));
                }
            }
        });
        me
    }
    fn on(&self) -> bool {
        self.status.lock().unwrap().on
    }
    /// The camera itself is about to move.
    pub fn ignore(&self, seconds: u64) {
        *self.quiet.lock().unwrap() = Instant::now() + Duration::from_secs(seconds)
    }

    fn watch(&self, live: &Live, params: Arc<Params>, epoch: u64) -> Result<(), String> {
        let mut decoder =
            crate::decode::Decoder::new(params.width, params.height, params.is_h265())?;
        self.closing(None, |clip| {
            self.follow(live, &params, epoch, &mut decoder, clip)
        })
    }
    /// Whatever ends `run`, the clip it leaves is completed, and no longer counts as being saved.
    fn closing(
        &self,
        mut clip: Option<Clip>,
        run: impl FnOnce(&mut Option<Clip>) -> Result<(), String>,
    ) -> Result<(), String> {
        let result = run(&mut clip);
        let closed = self.finish(&mut clip);
        result.and(closed)
    }
    fn follow(
        &self,
        live: &Live,
        params: &Params,
        epoch: u64,
        decoder: &mut crate::decode::Decoder,
        clip: &mut Option<Clip>,
    ) -> Result<(), String> {
        let (mut watcher, mut seq) = (Watcher::default(), None);
        let mut sampled = Instant::now();
        while self.on() {
            let Some(frames) = live.next(seq, epoch, Duration::from_secs(3)) else {
                break;
            };
            if frames.is_empty() {
                break;
            } // the stream stalled
            for frame in frames {
                let skipped = seq.is_some_and(|s| frame.seq != s + 1);
                seq = Some(frame.seq);
                if skipped {
                    self.finish(clip)?
                }
                if let Some(c) = clip {
                    c.writer
                        .add(&frame.data, frame.duration, frame.key)
                        .map_err(|e| e.to_string())?
                }
                let wanted = sampled.elapsed() >= SAMPLE;
                if let Some(view) = decoder.decode(&annexb(params, &frame), frame.time, wanted)? {
                    sampled = Instant::now();
                    let quiet = Instant::now() < *self.quiet.lock().unwrap();
                    if watcher.moved(view, quiet, clip.is_some()) {
                        match clip {
                            Some(c) => c.moved = Instant::now(),
                            None => *clip = self.begin(live, params, frame.seq)?,
                        }
                    }
                }
                if clip
                    .as_ref()
                    .is_some_and(|c| c.moved.elapsed() > AFTER || c.began.elapsed() > LONGEST)
                {
                    self.finish(clip)?
                }
            }
        }
        Ok(())
    }
    /// Start a clip a little before the movement, at a picture that stands alone.
    fn begin(&self, live: &Live, params: &Params, until: u64) -> Result<Option<Clip>, String> {
        std::fs::create_dir_all(&self.folder).map_err(|e| e.to_string())?;
        if crate::decode::free_space(&self.folder) < SPARE {
            self.status.lock().unwrap().error =
                "Motion clips paused: this device's storage is almost full.".into();
            return Ok(None);
        }
        let before: Vec<Arc<Frame>> = live
            .state()
            .recent
            .iter()
            .filter(|f| f.seq <= until)
            .cloned()
            .collect();
        if before.last().map(|f| f.seq) != Some(until) {
            return Ok(None);
        }
        let mut status = self.status.lock().unwrap();
        let mut writer = Writer::new(
            &self.folder,
            &clip_name("motion", &status.suffix),
            params.clone(),
        )
        .map_err(|e| e.to_string())?;
        for f in before {
            writer
                .add(&f.data, f.duration, f.key)
                .map_err(|e| e.to_string())?
        }
        status.saving = true;
        status.error.clear();
        Ok(Some(Clip {
            writer,
            began: Instant::now(),
            moved: Instant::now(),
        }))
    }
    fn finish(&self, clip: &mut Option<Clip>) -> Result<(), String> {
        let Some(c) = clip.take() else { return Ok(()) };
        let done = c.writer.finish();
        let mut status = self.status.lock().unwrap();
        status.saving = false;
        done.map_err(|e| e.to_string())?;
        status.saved += 1;
        drop(status);
        prune(&self.folder, LIMIT);
        Ok(())
    }
}
fn prune(folder: &Path, limit: u64) {
    let mut clips: Vec<(String, u64)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let info = std::fs::symlink_metadata(e.path()).ok()?;
            (crate::app::clip_name(&name) && name.starts_with("motion_") && info.is_file())
                .then_some((name, info.len()))
        })
        .collect();
    clips.sort();
    let mut total: u64 = clips.iter().map(|c| c.1).sum();
    clips.pop();
    for (name, size) in clips {
        if total <= limit {
            break;
        }
        if std::fs::remove_file(folder.join(name)).is_ok() {
            total -= size
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_local_movement_counts() {
        let (mut w, still) = (Watcher::default(), vec![50u8; 1000]);
        let visitor = |n: usize| {
            let mut v = vec![50u8; 1000];
            v[n..n + 50].fill(200);
            v
        };
        assert!(!w.moved(still.clone(), false, false));
        assert!(!w.moved(visitor(0), false, false));
        assert!(w.moved(visitor(100), false, false));
        assert!(
            !w.moved(vec![250; 1000], false, false),
            "a light is not a visitor"
        );
        assert!(!w.moved(visitor(0), true, false));
        assert!(!w.moved(vec![1; 10], false, true));
    }
    #[test]
    fn shrinks_and_survives_short_buffers() {
        let luma: Vec<u8> = (0..16 * 24)
            .map(|i| if i % 24 < 8 { 10 } else { 90 })
            .collect();
        assert_eq!(shrink(&luma, 16, 16, 24), vec![10, 90, 10, 90]);
        assert!(shrink(&luma[..100], 16, 16, 24).is_empty());
    }
    #[test]
    fn oldest_motion_clips_go_first() {
        let dir = std::env::temp_dir().join(format!(
            "v380viewer-{}",
            crate::util::hex(&crate::util::random::<6>())
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for n in [
            "motion_2026-01-01_00-00-00_000000.mp4",
            "motion_2026-01-02_00-00-00_000000.mp4",
            "motion_2026-01-03_00-00-00_000000.mp4",
            "rec_2025-01-01_00-00-00.mp4",
            "motion_notes.txt",
        ] {
            std::fs::write(dir.join(n), [0; 100]).unwrap();
        }
        prune(&dir, 150);
        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "motion_2026-01-03_00-00-00_000000.mp4",
                "motion_notes.txt",
                "rec_2025-01-01_00-00-00.mp4"
            ]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn cut_off_clips_are_recovered_and_a_failed_one_is_not_saving() {
        let name = crate::util::hex(&crate::util::random::<6>());
        let dir = std::env::temp_dir().join(format!("v380viewer-{name}"));
        let write = |name: &str| {
            let mut w = Writer::new(&dir, name, crate::mp4::tests::params()).unwrap();
            w.add(b"picture", 6000, true).unwrap();
            w
        };
        drop(write("rec_2026-01-01_00-00-00_000000"));
        std::fs::write(dir.join("motion_2026-01-01_00-00-00_000000.part.mp4"), b"").unwrap();
        rescue(&cut_off(&dir));
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(left, ["rec_2026-01-01_00-00-00_000000.mp4"]);

        let motion = Motion {
            status: Mutex::new(Status { saving: true, ..Default::default() }),
            quiet: Mutex::new(Instant::now()),
            folder: dir.clone(),
        };
        let clip = Clip { writer: write("motion_x"), began: Instant::now(), moved: Instant::now() };
        let failed = motion.closing(Some(clip), |_| Err("No space left".into()));
        assert_eq!(failed, Err("No space left".to_string()));
        assert!(!motion.status.lock().unwrap().saving);
        assert!(dir.join("motion_x.mp4").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
