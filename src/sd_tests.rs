use super::*;
use crate::util::random;

/// A camera with ten pictures a second, one of them a second standing alone. It plays one recording at a time.
struct Camera {
    pictures: u32,
    pause: Duration,
    stubborn: bool,
    /// How long it takes until its first picture.
    thinks: Duration,
    /// Breaks off after this many pictures.
    breaks: Option<u32>,
    busy: AtomicBool,
    plays: Mutex<Vec<u64>>,
}
impl Default for Camera {
    fn default() -> Camera {
        Camera {
            pictures: 100,
            pause: Duration::from_millis(4),
            stubborn: false,
            thinks: Duration::ZERO,
            breaks: None,
            busy: false.into(),
            plays: Default::default(),
        }
    }
}
impl Camera {
    fn play(&self, skip: u64, stop: &AtomicBool, sink: &mut dyn Sink) -> Res<()> {
        self.plays.lock().unwrap().push(skip);
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err(other("sent no video"));
        }
        let (p, first) = (mp4::tests::params(), if self.stubborn { 0 } else { skip as u32 * 10 });
        let ready = Instant::now() + self.thinks;
        while Instant::now() < ready && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(2));
        }
        sink.params(p);
        let mut result = Ok(());
        for i in first..self.pictures {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if self.breaks.is_some_and(|n| i - first >= n) {
                result = Err(other("The recording ended."));
                break;
            }
            if i == first {
                sink.began(5_000_000 + i as u64 * 100)
            }
            sink.picture(&[vec![i as u8; 50]], (i - first) * 9000, i % 10 == 0);
            std::thread::sleep(self.pause);
        }
        self.busy.store(false, Ordering::SeqCst);
        result
    }
}
struct Set {
    shelf: Shelf,
    camera: Arc<Camera>,
    folder: PathBuf,
}
impl Drop for Set {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}
fn set(camera: Camera) -> Set {
    let name = u64::from_le_bytes(random());
    let folder = std::env::temp_dir().join(format!("v380viewer-sd-{name:x}"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("sd-left-over.mp4.part"), b"x").unwrap();
    let camera = Arc::new(camera);
    let c = camera.clone();
    let shelf = Shelf::new(&folder, Arc::new(move |_, skip, _, stop, sink| c.play(skip, stop, sink)));
    Set { shelf, camera, folder }
}
const ONE: Place = Place { device: 5, id: 1, from: 1000 };
const LONG: Duration = Duration::from_secs(5);
impl Set {
    fn show(&self, at: f64) -> Res<(View, f64)> {
        let mut view = self.shelf.show(&ONE, at)?;
        let start = self.shelf.begin(&mut view, LONG)?.1;
        Ok((view, start))
    }
    fn plays(&self) -> Vec<u64> {
        self.camera.plays.lock().unwrap().clone()
    }
    fn files(&self) -> usize {
        std::fs::read_dir(&self.folder).unwrap().count()
    }
    fn wait(&self, what: &str, ready: impl Fn() -> bool) {
        let until = Instant::now() + LONG;
        while !ready() {
            assert!(Instant::now() < until, "{what}");
            std::thread::sleep(Duration::from_millis(3));
        }
    }
}
fn all(view: &mut View) -> Vec<u8> {
    let mut out = vec![];
    while let Some(d) = view.more(LONG).unwrap() {
        out.extend(d)
    }
    out
}
/// The times of the pieces, in tenths of a second.
fn times(view: &mut View) -> Vec<u64> {
    let mut out = vec![];
    while let Some(d) = view.more(LONG).unwrap() {
        for i in 0..d.len().saturating_sub(16) {
            if &d[i..i + 4] == b"tfdt" {
                out.push(u64::from_be_bytes(d[i + 8..i + 16].try_into().unwrap()) / 9000)
            }
        }
    }
    out
}

#[test]
fn a_download_shares_what_is_being_watched() {
    let s = set(Camera::default());
    let (mut view, start) = s.show(0.).unwrap();
    s.shelf.save(&ONE).unwrap();
    s.shelf.save(&ONE).unwrap();
    assert!(!s.shelf.progress(&ONE).unwrap().done);
    assert_eq!((start, times(&mut view)), (0., (0..100).collect::<Vec<_>>()));
    s.wait("the download ends", || s.shelf.progress(&ONE).unwrap().done);
    let p = s.shelf.progress(&ONE).unwrap();
    assert!(p.usable && p.error.is_none() && (9.9..10.1).contains(&p.seconds), "{p:?}");
    let hold = s.shelf.take(&ONE).unwrap();
    let film = std::fs::read(hold.file().unwrap()).unwrap();
    assert!(film.windows(4).any(|w| w == b"moov") && film.len() > 5000);
    // The camera was asked once, and the finished recording plays again without it.
    s.shelf.forget(&ONE);
    drop((view, hold));
    let (mut again, start) = s.show(6.5).unwrap();
    assert_eq!((start, times(&mut again)[0], s.plays()), (6., 60, vec![0]));
}
/// Someone looking for a moment jumps again before the last jump has shown anything.
#[test]
fn the_newest_jump_does_not_wait_for_the_others() {
    let s = set(Camera { thinks: Duration::from_millis(700), ..Default::default() });
    std::thread::scope(|all| {
        let jump = |at: f64| s.show(at).map(|(_, start)| start).map_err(|e| e.text);
        let old: Vec<_> = [0., 3., 5.].map(|at| {
            let one = all.spawn(move || jump(at));
            std::thread::sleep(Duration::from_millis(60));
            one
        }).into();
        let asked = Instant::now();
        assert_eq!(jump(7.), Ok(7.));
        assert!(asked.elapsed() < Duration::from_millis(1600), "{:?}", asked.elapsed());
        for one in old {
            assert_eq!(one.join().unwrap(), Err(BUSY.to_string()));
        }
    });
    assert_eq!(s.plays().last(), Some(&7));
}
/// The picture on screen comes from further on, and the page asks for more of that at once when the download takes over.
#[test]
fn a_download_wins_from_a_player_that_keeps_asking() {
    let s = set(Camera { pause: Duration::from_millis(20), ..Default::default() });
    let over = AtomicBool::new(false);
    std::thread::scope(|all| {
        all.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                if let Ok((mut view, _)) = s.show(6.) {
                    while let Ok(Some(_)) = view.more(LONG) {}
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        s.wait("it plays", || s.plays() == [6]);
        let saved = s.shelf.save(&ONE).map_err(|e| e.text);
        over.store(true, Ordering::Relaxed);
        assert_eq!(saved, Ok(()));
    });
    assert!(s.shelf.take(&ONE).unwrap().file().is_ok());
}
/// The window was closed: whoever opens the page next finds the download, but not one that is being looked after.
#[test]
fn a_download_without_its_page_is_found_again() {
    let s = set(Camera::default());
    s.shelf.save(&ONE).unwrap();
    assert_eq!(s.shelf.orphans(), []);
    open(&s.shelf.saving).get_mut(&ONE).unwrap().asked -= FORGOTTEN * 2;
    assert_eq!(s.shelf.orphans(), [ONE]);
    s.shelf.progress(&ONE).unwrap();
    assert_eq!(s.shelf.orphans(), []);
}
#[test]
fn scrubbing_ahead_starts_there_and_back_does_not_ask() {
    let s = set(Camera { pause: Duration::from_millis(20), ..Default::default() });
    let (first, _) = s.show(0.).unwrap();
    s.wait("two seconds are here", || first.hold.0.lock().seconds() > 2.);
    let (back, start) = s.show(1.7).unwrap();
    assert_eq!((start, s.plays()), (1., vec![0]));
    // As in the app, the viewers before are still at it when the next one comes.
    let old: Vec<_> = [first, back].into_iter().map(|mut v| std::thread::spawn(move || times(&mut v))).collect();
    let (mut ahead, start) = s.show(7.4).unwrap();
    assert_eq!((start, s.plays()), (7., vec![0, 7]));
    assert_eq!(times(&mut ahead), (70..100).collect::<Vec<_>>());
    assert!(old.into_iter().all(|t| t.join().unwrap().len() < 100));
}
#[test]
fn a_download_is_not_broken_off() {
    let s = set(Camera { pause: Duration::from_millis(15), ..Default::default() });
    s.shelf.save(&ONE).unwrap();
    assert_eq!(s.show(8.).err().unwrap().text, BUSY);
    let other = Place { id: 2, ..ONE };
    assert_eq!(s.shelf.show(&other, 0.).err().unwrap().text, BUSY);
    assert_eq!(s.shelf.save(&other).unwrap_err().text, BUSY);
    s.wait("three seconds are here", || s.shelf.progress(&ONE).unwrap().seconds > 3.);
    assert_eq!(s.show(2.2).unwrap().1, 2.);
    s.wait("the download ends", || s.shelf.progress(&ONE).unwrap().done);
    assert_eq!((s.plays(), s.show(8.).unwrap().1), (vec![0], 8.));
    // Another recording can follow at once, though nobody has picked this one up.
    s.shelf.save(&other).unwrap();
}
#[test]
fn a_download_takes_over_from_a_later_part() {
    let s = set(Camera { pause: Duration::from_millis(15), ..Default::default() });
    let (mut view, start) = s.show(5.).unwrap();
    let old = std::thread::spawn(move || times(&mut view));
    s.shelf.save(&ONE).unwrap();
    assert!(start == 5. && old.join().unwrap().len() < 50);
    s.wait("the download ends", || s.shelf.progress(&ONE).unwrap().done);
    assert!(s.shelf.progress(&ONE).unwrap().usable && s.plays() == [5, 0]);
}
#[test]
fn nobody_left_means_the_camera_stops() {
    let s = set(Camera { pause: Duration::from_millis(15), ..Default::default() });
    assert_eq!(s.files(), 0, "what an earlier run left is gone");
    s.shelf.save(&ONE).unwrap();
    s.wait("it reads", || s.files() == 1);
    s.shelf.forget(&ONE);
    s.wait("it stops", || !s.camera.busy.load(Ordering::SeqCst) && s.files() == 0);
    assert!(s.shelf.progress(&ONE).is_none());
}
#[test]
fn a_camera_that_starts_over_is_noticed() {
    let s = set(Camera { stubborn: true, ..Default::default() });
    let (view, _) = s.show(0.).unwrap();
    drop(view);
    assert_eq!(s.show(8.).unwrap().1, 0.);
    let (known, late) = (Beginning { stamp: 9000, print: 1 }, |stamp| Beginning { stamp, print: 2 });
    assert_eq!(really(None, late(5), 30.), 30.);
    assert_eq!(really(Some(known), known, 30.), 0.);
    assert_eq!(really(Some(known), late(37_500), 30.), 28.5);
    // Clocks that say nothing about the place in the recording.
    assert_eq!(really(Some(known), late(9000), 30.), 30.);
    assert_eq!(really(Some(known), late(900_000), 30.), 30.);
}
#[test]
fn trouble_is_told() {
    let s = set(Camera { pictures: 0, ..Default::default() });
    assert_eq!(s.show(0.).err().unwrap().text, "No video came from that recording.");
    let s = set(Camera { breaks: Some(30), ..Default::default() });
    s.shelf.save(&ONE).unwrap();
    s.wait("it breaks off", || s.shelf.progress(&ONE).unwrap().done);
    let p = s.shelf.progress(&ONE).unwrap();
    assert!(p.usable && p.seconds < 4. && p.error.as_deref() == Some("The recording ended."), "{p:?}");
    // What came is still handed over, and playing it again asks the camera again.
    assert!(s.shelf.take(&ONE).unwrap().file().is_ok());
    let mut view = s.show(0.).unwrap().0;
    assert_eq!(s.plays().len(), 2);
    // The page can tell a recording that is over from one that was broken off.
    assert!(!all(&mut view).ends_with(OVER));
    let s = set(Camera::default());
    assert!(all(&mut s.show(0.).unwrap().0).ends_with(OVER));
}
#[test]
fn window_follows_the_local_clock() {
    // 13:30 on the wall is 13:30 on the camera, whatever the time zone of this device.
    let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
    let (start, end) = window(day.and_hms_opt(13, 30, 0).unwrap(), 1);
    let show = |t: u64| {
        let time = chrono::DateTime::from_timestamp(t as i64, 0).unwrap();
        time.format("%F %T").to_string()
    };
    assert_eq!(show(start), "2026-12-24 13:30:00");
    assert_eq!(show(end), "2026-12-26 13:30:00");
}
