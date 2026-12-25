//! Settings, camera controls and the routes the interface uses.
use crate::audio::Speaker;
use crate::cloud::{self, Cloud};
use crate::http::{Reply, Request};
use crate::link::{self, Link};
use crate::live::{Live, Source};
use crate::motion::Motion;
use crate::mp4;
use crate::onvif::Camera;
use crate::settings;
use crate::util::*;
use crate::v380::{Mode, Session};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

type Config = Map<String, Value>;
type Io = std::io::Result<()>;
const FIELDS: [&str; 8] = [
    "v380_number",
    "ip",
    "user",
    "password",
    "lan_password",
    "onvif_port",
    "rtsp_url",
    "name",
];
const HIDDEN: &str = "********";
const PAGES: [(&str, &str, &[u8]); 15] = [
    (
        "/",
        "text/html; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/index.html")),
    ),
    (
        "/viewer.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/viewer.js")),
    ),
    (
        "/full.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/full.js")),
    ),
    (
        "/timeline.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/timeline.js")),
    ),
    (
        "/pages.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/pages.js")),
    ),
    (
        "/camera.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/camera.js")),
    ),
    (
        "/intercom.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/intercom.js")),
    ),
    (
        "/lens.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/lens.js")),
    ),
    (
        "/live.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/live.js")),
    ),
    (
        "/sdplay.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/sdplay.js")),
    ),
    (
        "/arrange.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/arrange.js")),
    ),
    (
        "/focus.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/focus.js")),
    ),
    (
        "/grid.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/grid.js")),
    ),
    (
        "/link.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/link.js")),
    ),
    (
        "/mic.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/mic.js")),
    ),
];

fn defaults() -> Config {
    json!({"ip": "", "user": "admin", "password": "", "lan_password": "", "onvif_port": 8899, "rtsp_url": "", "v380_number": "", "name": "Camera 01"})
        .as_object().unwrap().clone()
}
fn text(c: &Config, key: &str) -> String {
    c.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}
fn video_address(c: &Config) -> Option<Url> {
    let mut address = text(c, "rtsp_url");
    if address.is_empty() && !text(c, "ip").is_empty() {
        address = format!("rtsp://{}:554/live/ch00_0", text(c, "ip"))
    }
    Url::parse(&address).map(|mut u| {
        if u.user.is_empty() {
            (u.user, u.password) = (text(c, "user"), text(c, "password"))
        }
        u
    })
}
/// One picture from the camera saved in `dir`, for the phone's widget. Works without the rest of the app.
pub fn still(dir: &Path, out: &Path) -> Res<PathBuf> {
    link::open(dir);
    let mut c = defaults();
    if let Some(saved) = fs::read(dir.join("config.json"))
        .ok()
        .and_then(|d| serde_json::from_slice::<Config>(&d).ok())
    {
        c.extend(saved)
    }
    let address = video_address(&c).ok_or_else(|| bad("Tap to add your camera"))?;
    crate::live::still(address, out, Duration::from_secs(12))
}
/// A QR code as an SVG picture.
fn qr(text: &str) -> Res<String> {
    let q = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium)
        .map_err(|_| other("The code could not be drawn."))?;
    let n = q.size();
    let dots: String = (0..n)
        .flat_map(|y| (0..n).map(move |x| (x, y)))
        .filter(|(x, y)| q.get_module(*x, *y))
        .map(|(x, y)| format!("M{} {}h1v1h-1z", x + 4, y + 4))
        .collect();
    let all = n + 8;
    Ok(format!("<svg viewBox=\"0 0 {all} {all}\" role=\"img\" aria-label=\"Pairing code\" shape-rendering=\"crispEdges\"><path fill=\"#fff\" d=\"M0 0h{all}v{all}H0z\"/><path fill=\"#000\" d=\"{dots}\"/></svg>"))
}
/// The parts of the settings that belong to one camera.
fn profile(c: &Config) -> Value {
    let base = defaults();
    let mut out: Config = FIELDS
        .iter()
        .map(|k| {
            (
                k.to_string(),
                c.get(*k).or(base.get(*k)).cloned().unwrap_or_default(),
            )
        })
        .collect();
    out.insert("id".into(), json!(text(c, "id")));
    Value::Object(out)
}

/// One grid's hold on an extra camera. The connection outlives it for a moment, in case the user comes straight back.
struct Lease {
    app: Arc<App>,
    key: String,
    live: Arc<Live>,
}
impl Lease {
    fn new(app: &Arc<App>, id: &str, source: Source) -> Lease {
        let key = match &source {
            Source::Address(u, _) => format!("{id} {}:{}@{}", u.user, u.password, u.plain()),
            Source::V380(..) => id.into(),
        };
        let mut all = app.extras.lock().unwrap();
        let held = all
            .entry(key.clone())
            .or_insert_with(|| (Live::extra(source), 0));
        held.1 += 1;
        Lease {
            app: app.clone(),
            live: held.0.clone(),
            key,
        }
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(held) = self.app.extras.lock().unwrap().get_mut(&self.key) {
            held.1 -= 1
        }
        let (app, key) = (self.app.clone(), std::mem::take(&mut self.key));
        std::thread::spawn(move || {
            if app.is_active() {
                std::thread::sleep(Duration::from_secs(6))
            }
            let mut all = app.extras.lock().unwrap();
            if all.get(&key).is_some_and(|h| h.1 == 0) {
                all.remove(&key).unwrap().0.close()
            }
        });
    }
}

/// rec_ or motion_, a date and time, and perhaps microseconds and a camera number.
fn parse_clip(name: &str) -> Option<&str> {
    let rest = name.strip_suffix(".mp4")?;
    let rest = rest
        .strip_prefix("rec_")
        .or_else(|| rest.strip_prefix("motion_"))?;
    let stamp = rest.get(..19)?;
    let shape = b"0000-00-00_00-00-00";
    if !stamp.bytes().zip(shape).all(|(b, s)| {
        if *s == b'0' {
            b.is_ascii_digit()
        } else {
            b == *s
        }
    }) {
        return None;
    }
    let mut id = "main";
    let mut tail = &rest[19..];
    if let Some(t) = tail
        .strip_prefix('_')
        .filter(|t| t.len() == 6 || t.as_bytes().get(6) == Some(&b'_'))
    {
        if !t[..6].bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        tail = &t[6..];
    }
    if let Some(t) = tail.strip_prefix('_') {
        if t.len() != 8 || !t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        (id, tail) = (t, "");
    }
    tail.is_empty().then_some(id)
}
pub fn clip_name(name: &str) -> bool {
    parse_clip(name).is_some()
}

#[derive(Default)]
struct Controls {
    generation: u64,
    camera: Option<Camera>,
    error: Option<Fail>,
    failed: Option<Instant>,
    busy: bool,
}

pub struct App {
    dir: PathBuf,
    config: Mutex<Config>,
    live: Arc<Live>,
    motion: Arc<Motion>,
    speaker: Arc<Speaker>,
    controls: Mutex<Controls>,
    connecting: Mutex<()>,
    settings: Mutex<()>,
    snapshot: Mutex<Vec<u8>>,
    key: String,
    port: u16,
    active: AtomicBool,
    link: Arc<Link>,
    cloud: Arc<Cloud>,
    /// The SD recordings that are being watched or downloaded.
    shelf: crate::sd::Shelf,
    /// Extra cameras the grid shows, each with the number of grids that show it.
    extras: Mutex<HashMap<String, (Arc<Live>, usize)>>,
    /// Makes v380 Viewer start with the computer, or stops it. Only the Windows and Mac windows set this.
    startup: OnceLock<fn(bool) -> Res<()>>,
}
/// A camera in the grid. Without a source it is the one in view, which is connected already.
struct Tile {
    id: String,
    name: String,
    v380: bool,
    source: Option<Source>,
}

/// Send a video, or the part of it that was asked for. With a name it is a download.
fn send_video(q: &Request, r: &mut Reply, path: &Path, name: Option<&str>) -> Io {
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    let (mut from, mut to, mut code) = (0, size.saturating_sub(1), 200);
    if let Some((a, b)) = q
        .header("range")
        .strip_prefix("bytes=")
        .and_then(|v| v.split_once('-'))
    {
        (from, to) = match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(a), b) => (a, b.unwrap_or(to).min(to)),
            (_, Ok(last)) => (size.saturating_sub(last), to),
            _ => (0, to),
        };
        code = 206;
        if from > to {
            return r.head(
                416,
                &[
                    ("Content-Range", &format!("bytes */{size}")),
                    ("Content-Length", "0"),
                ],
            );
        }
    }
    let (length, range, attach) = (
        (to + 1).min(size) - from,
        format!("bytes {from}-{to}/{size}"),
        name.map(|n| format!("attachment; filename={n}")),
    );
    let length_text = length.to_string();
    let mut headers = vec![
        ("Content-Type", "video/mp4"),
        ("Content-Length", length_text.as_str()),
        ("Accept-Ranges", "bytes"),
        ("Cache-Control", "no-store"),
    ];
    if code == 206 {
        headers.push(("Content-Range", &range))
    }
    if let Some(attach) = &attach {
        headers.push(("Content-Disposition", attach))
    }
    r.head(code, &headers)?;
    file.seek(SeekFrom::Start(from))?;
    let (mut left, mut buf) = (length, vec![0; 1 << 17]);
    while left > 0 {
        let want = buf.len().min(left as usize);
        let n = file.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        r.write(&buf[..n])?;
        left -= n as u64;
    }
    Ok(())
}
/// The SD recording a request is about.
fn sd_place(q: &Request) -> Option<crate::sd::Place> {
    sd_numbers(|k| q.get(k).parse().ok())
}
fn sd_numbers(get: impl Fn(&str) -> Option<u64>) -> Option<crate::sd::Place> {
    let place = crate::sd::Place {
        device: get("camera")?,
        id: get("clip")?.try_into().ok()?,
        from: get("from")?,
    };
    (place.device > 0 && place.id > 0).then_some(place)
}

/// Paired devices may reach the saved cameras, on the ports this app itself uses, and nothing else.
impl link::Home for App {
    fn allows(&self, host: &str, port: u16) -> bool {
        let c = self.config().clone();
        let mut all = vec![profile(&c)];
        all.extend(c["others"].as_array().into_iter().flatten().cloned());
        all.iter().filter_map(Value::as_object).any(|c| {
            let video = video_address(c);
            !host.is_empty()
                && (text(c, "ip") == host
                    && (matches!(port, 554 | crate::v380::PORT) || c["onvif_port"] == port)
                    || video.is_some_and(|u| u.host == host && u.port.unwrap_or(554) == port))
        })
    }
    fn camera(&self) -> Value {
        profile(&self.config())
    }
}

/// Some cameras accept a delete and keep the position. Leave out the ones marked as deleted,
/// and forget a mark once the camera has really let go of its position.
fn hide_deleted(positions: &mut Value, mark: impl Fn(u64) -> PathBuf) {
    let Some(list) = positions["pos_mark_details"].as_array_mut() else {
        return;
    };
    for n in (0..32).filter(|n| !list.contains(&json!(n))) {
        let _ = fs::remove_file(mark(n));
    }
    list.retain(|n| !n.as_u64().is_some_and(|n| mark(n).exists()));
    let left = list.len();
    positions["pos_mark_cnt"] = json!(left);
}

impl App {
    /// Open the settings and recordings in `dir`, connect, and serve the interface. Returns its address.
    pub fn start(dir: &Path) -> std::io::Result<(Arc<App>, String)> {
        let _ = fs::create_dir_all(dir);
        let mut config = defaults();
        config.extend(
            json!({"id": "main", "others": [], "motion_clips": false})
                .as_object()
                .unwrap()
                .clone(),
        );
        let path = dir.join("config.json");
        match fs::read(&path).map(|d| serde_json::from_slice::<Config>(&d)) {
            Ok(Ok(saved)) => config.extend(saved),
            // Keep a damaged file instead of writing over it.
            Ok(Err(_)) => {
                let _ = fs::rename(&path, dir.join("config.damaged.json"));
            }
            Err(_) => {}
        }
        // A fixed address keeps the page's own settings between runs.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 47380))
            .or_else(|_| std::net::TcpListener::bind(("127.0.0.1", 0)))?;
        let port = listener.local_addr()?.port();
        let live = Live::new();
        let link = link::open(dir);
        let cloud = cloud::open(dir);
        let cards = cloud.clone();
        let shelf = crate::sd::Shelf::new(
            &dir.join("recordings/temp"),
            Arc::new(move |p, skip, patience, stop, sink| {
                cards.sd_play(p.device, p.id, p.from + skip, patience, stop, sink)
            }),
        );
        let app = Arc::new(App {
            dir: dir.into(),
            config: Mutex::new(config),
            motion: Motion::new(dir.join("recordings"), live.clone()),
            live,
            speaker: Default::default(),
            controls: Default::default(),
            connecting: Mutex::new(()),
            settings: Mutex::new(()),
            snapshot: Default::default(),
            key: hex(&random::<16>()),
            port,
            active: AtomicBool::new(true),
            link,
            cloud,
            shelf,
            extras: Default::default(),
            startup: OnceLock::new(),
        });
        if crate::DESKTOP {
            app.link.host(app.clone())
        }
        app.apply(&app.config());
        let me = app.clone();
        std::thread::spawn(move || me.match_v380());
        let me = app.clone();
        std::thread::spawn(move || crate::http::serve(listener, move |q, r| me.handle(q, r)));
        let address = format!("http://127.0.0.1:{port}/?key={}", app.key);
        Ok((app, address))
    }
    /// Finish recordings and let go of the camera, or pick it up again.
    pub fn set_active(&self, on: bool) {
        if self.active.swap(on, Ordering::Relaxed) == on {
            return;
        }
        self.motion.status.lock().unwrap().on = on && self.config()["motion_clips"] == true;
        if !on {
            self.speaker.stop_any()
        }
        self.live.pause(!on);
        // A phone in the background keeps no connections open. The home PC goes on serving its phones until it closes.
        if !on && !crate::DESKTOP {
            self.link.rest()
        }
    }
    /// The Windows or Mac window is there: it can stay in the background and start with the computer.
    pub fn desktop(&self, startup: fn(bool) -> Res<()>) {
        let _ = self.startup.set(startup);
        // Also writes the program's new place after it was moved.
        let _ = startup(self.starts_with_computer());
    }
    fn wants(&self, what: &str) -> bool {
        self.config().get(what) != Some(&json!(false))
    }
    /// Windows: until turned off. A Mac shows its login items to the user, so there only after they ask for it.
    fn starts_with_computer(&self) -> bool {
        if cfg!(target_os = "macos") {
            self.config().get("start_with_windows") == Some(&json!(true))
        } else {
            self.wants("start_with_windows")
        }
    }
    pub fn keeps_running(&self) -> bool {
        self.wants("keep_running")
    }
    pub fn pip_on_minimize(&self) -> bool {
        self.config()
            .get("pip_on_minimize")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
    /// Where the small picture-in-picture window was left: x, y, width and height in screen pixels.
    pub fn pip_place(&self) -> Option<[i32; 4]> {
        let c = self.config();
        let v: Vec<i32> = c
            .get("pip_place")?
            .as_array()?
            .iter()
            .filter_map(|n| n.as_i64()?.try_into().ok())
            .collect();
        v.try_into()
            .ok()
            .filter(|p: &[i32; 4]| p[2] > 0 && p[3] > 0)
    }
    pub fn keep_pip_place(&self, place: [i32; 4]) {
        let mut c = self.config();
        if c.insert("pip_place".into(), json!(place)) != Some(json!(place)) {
            let _ = self.save(&c);
        }
    }
    /// The window closed while the app stays. True the first time, when the user should be told.
    pub fn window_closed(&self) -> bool {
        self.speaker.stop_any();
        let mut c = self.config();
        let first = c.insert("told_background".into(), json!(true)) != Some(json!(true));
        if first {
            let _ = self.save(&c);
        }
        first
    }
    fn background(&self) -> Value {
        json!({"background": self.startup.get().map(|_| json!({
            "keep_running": self.wants("keep_running"), "start_with_windows": self.starts_with_computer(),
            "pip_on_minimize": self.pip_on_minimize()
        }))})
    }

    /// Find out which V380 camera each saved camera is, by asking the camera itself.
    fn match_v380(&self) {
        // Windows' firewall would stop the cameras' answers and might bother the user about it.
        if cfg!(windows) || !self.cloud.signed_in() {
            return;
        }
        let c = self.config().clone();
        let mut all = vec![(text(&c, "id"), text(&c, "ip"))];
        all.extend(
            c["others"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .map(|o| (text(o, "id"), text(o, "ip"))),
        );
        let (open, free) = self
            .cloud
            .unmatched(&all.iter().map(|a| a.0.clone()).collect::<Vec<_>>());
        all.retain(|a| open.contains(&a.0));
        let hosts: Vec<String> = all.iter().map(|a| a.1.clone()).collect();
        for (host, number) in crate::v380::numbers(&hosts, &free, Duration::from_millis(700)) {
            if let Some((id, _)) = all.iter().find(|a| a.1 == host) {
                let _ = self.cloud.matched(id, number);
            }
        }
    }

    // --------------------------------------------------------- grid ---
    fn tiles(&self) -> Vec<Tile> {
        let c = self.config().clone();
        let server = self.server(&c);
        let own = |v: (u64, String, Option<String>), seen: bool| Tile {
            id: format!("v380-{}", v.0),
            name: v.1,
            v380: true,
            source: (!seen).then(|| Source::V380(v.0, self.cloud.clone())),
        };
        if server == "v380" {
            let seen = self.cloud.viewing().map(|v| v.0);
            return self
                .cloud
                .reachable()
                .into_iter()
                .map(|v| {
                    let s = seen == Some(v.0);
                    own(v, s)
                })
                .collect();
        }
        let mut out = vec![];
        if let Some(_) = video_address(&c) {
            out.push(Tile {
                id: text(&c, "id"),
                name: text(&c, "name"),
                v380: false,
                source: None,
            })
        }
        for o in c["others"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
        {
            let Some(url) = video_address(o) else {
                continue;
            };
            // The camera's small picture is enough for a tile.
            let small = url.path.strip_suffix("/ch00_0").map(|p| Url {
                path: format!("{p}/ch00_1"),
                ..url.clone()
            });
            let source = match small {
                Some(s) => Source::Address(s, Some(url)),
                None => Source::Address(url, None),
            };
            out.push(Tile {
                id: text(o, "id"),
                name: text(o, "name"),
                v380: false,
                source: Some(source),
            });
        }
        out.sort_by_key(|t| t.name.to_lowercase());
        // Cameras that only the V380 account knows, if V380 may be used at all.
        if self.cloud.allowed_to_help() {
            out.extend(
                self.cloud
                    .reachable()
                    .into_iter()
                    .filter(|v| v.2.is_none())
                    .map(|v| own(v, false)),
            )
        }
        out
    }
    /// All cameras in one answer, because a browser opens only six at once. Each part is: camera (1 byte), kind (1 byte),
    /// length (4 bytes), data. Kinds: 0 the list of cameras, 1 what a camera is doing, 2 its video format, 3 video.
    fn grid(self: &Arc<Self>, r: &mut Reply) -> Io {
        let round = self.controls.lock().unwrap().generation;
        self.match_v380();
        let mut tiles = self.tiles();
        tiles.truncate(32);
        r.head(
            200,
            &[
                ("Content-Type", "application/octet-stream"),
                ("Cache-Control", "no-store"),
            ],
        )?;
        let (out, over) = (Mutex::new(r), AtomicBool::new(false));
        let send = |camera: usize, kind: u8, data: &[u8]| {
            let mut all = vec![camera as u8, kind];
            all.extend((data.len() as u32).to_be_bytes());
            all.extend(data);
            if out.lock().unwrap().write(&all).is_err() {
                over.store(true, Ordering::Relaxed)
            }
        };
        // A camera saved here may also be one of V380's, and then shows twice until the user says so.
        let own: Vec<String> = tiles
            .iter()
            .filter(|t| !t.v380)
            .map(|t| t.id.clone())
            .collect();
        let twice = own.len() < tiles.len() && !self.cloud.unmatched(&own).0.is_empty();
        send(0, 0, json!({"twice": twice, "cameras": tiles.iter().map(|t| json!({"id": t.id, "name": t.name, "v380": t.v380, "active": t.source.is_none()})).collect::<Vec<_>>()}).to_string().as_bytes());
        // Ends when the page leaves, and when the cameras or the server change: the page then asks again.
        let going = || {
            !over.load(Ordering::Relaxed)
                && self.is_active()
                && self.controls.lock().unwrap().generation == round
        };
        std::thread::scope(|all| {
            for (i, tile) in tiles.into_iter().enumerate() {
                let (send, going) = (&send, &going);
                all.spawn(move || {
                    let lease = tile.source.map(|s| Lease::new(self, &tile.id, s));
                    let live = lease.as_ref().map_or(&self.live, |l| &l.live);
                    while going() {
                        let Some((params, epoch)) = live.open(Duration::from_secs(1)) else {
                            let status = live.state().status.clone();
                            send(i, 1, status.as_bytes());
                            continue;
                        };
                        send(i, 2, params.codec().as_bytes());
                        send(i, 3, &mp4::header(&params));
                        let (mut seq, mut number, mut idle) = (None, 0, 0);
                        while let Some(frames) = live.next(seq, epoch, Duration::from_secs(1)) {
                            if !going() {
                                return;
                            }
                            idle = if frames.is_empty() { idle + 1 } else { 0 };
                            if idle > 0 {
                                send(i, 1, b"Waiting for video")
                            }
                            if idle > 10 {
                                break;
                            }
                            let mut data = vec![];
                            for f in frames {
                                seq = Some(f.seq);
                                number += 1;
                                data.extend(mp4::fragment(
                                    number, f.time, f.duration, f.key, &f.data,
                                ));
                            }
                            if !data.is_empty() {
                                send(i, 3, &data)
                            }
                        }
                    }
                });
            }
        });
        Ok(())
    }
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }
    pub fn close(&self) {
        self.set_active(false);
        for _ in 0..30 {
            // let a motion clip and the siren finish
            if !self.motion.status.lock().unwrap().saving {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        self.link.rest();
    }

    fn config(&self) -> std::sync::MutexGuard<'_, Config> {
        self.config.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn save(&self, c: &Config) -> Res<()> {
        let failed = |e| other(format!("Settings could not be saved: {e}"));
        let new = self.dir.join("config.json.new");
        fs::write(&new, serde_json::to_vec_pretty(c).unwrap()).map_err(failed)?;
        fs::rename(&new, self.dir.join("config.json")).map_err(failed)
    }
    /// The server the user picked. One that is no longer set up counts as the usual way.
    fn server(&self, c: &Config) -> &'static str {
        match c.get("server").and_then(Value::as_str) {
            Some("home") if self.link.paired() => "home",
            Some("v380") if self.cloud.signed_in() => "v380",
            _ => "local",
        }
    }
    /// The camera in view: the id its recordings and positions are kept under, and its name.
    fn view(&self, c: &Config) -> (String, String) {
        if self.server(c) == "v380" {
            return match self.cloud.viewing() {
                Some((_, name, Some(own))) => (own, name),
                Some((id, name, None)) => (format!("{id:08x}"), name),
                None => ("00000000".into(), "Choose a camera".into()),
            };
        }
        (text(c, "id"), text(c, "name"))
    }
    fn apply(&self, c: &Config) {
        self.speaker.stop_any();
        let server = self.server(c);
        self.cloud.set_server(server == "v380", server == "home");
        self.link.set_only_home(server == "home");
        {
            let mut m = self.motion.status.lock().unwrap();
            let id = self.view(c).0;
            m.on = c["motion_clips"] == true;
            m.suffix = if id == "main" {
                String::new()
            } else {
                format!("_{id}")
            };
        }
        self.cloud.use_camera(&text(c, "id"));
        for one in std::iter::once(c).chain(
            c["others"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_object),
        ) {
            let lan = text(one, "lan_password");
            crate::v380::know(
                &text(one, "ip"),
                if lan.is_empty() {
                    text(one, "password")
                } else {
                    lan
                },
            );
            // A camera from before that service: by what the user typed, else as V380's list has it.
            let typed =
                text(one, "v380_number")
                    .trim()
                    .parse()
                    .ok()
                    .map(|device| crate::old::Account {
                        device,
                        user: text(one, "user"),
                        password: text(one, "password"),
                    });
            crate::old::know(
                &text(one, "ip"),
                typed.or_else(|| self.cloud.entry_of(&text(one, "id"))),
            );
        }
        // V380 finds the camera by its number. The address only tells one camera from another.
        self.live.set_url(if server == "v380" {
            Url::parse(&format!(
                "rtsp://v380/{}",
                self.cloud.viewing().map_or(0, |v| v.0)
            ))
        } else {
            video_address(c)
        });
        let mut controls = self.controls.lock().unwrap();
        *controls = Controls {
            generation: controls.generation + 1,
            ..Default::default()
        };
    }

    // -------------------------------------------------------- ONVIF ---
    fn camera(&self) -> Res<Camera> {
        if self.cloud.active() || self.cloud.forced() {
            return Err(other(
                "This control does not work through V380. It needs your home network or home PC.",
            ));
        }
        let wanted = self.controls.lock().unwrap().generation;
        let ready = || -> Option<Res<Camera>> {
            let c = self.controls.lock().unwrap();
            if c.generation != wanted {
                return Some(Err(other("Camera changed. Try again.")));
            }
            if let Some(cam) = &c.camera {
                return Some(Ok(cam.clone()));
            }
            // Don't hammer an unreachable camera: retry every 10 seconds.
            c.error
                .clone()
                .filter(|_| c.failed.is_some_and(|f| f.elapsed().as_secs() < 10))
                .map(Err)
        };
        if let Some(r) = ready() {
            return r;
        }
        let _one = self.connecting.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = ready() {
            return r;
        }
        let c = self.config().clone();
        let ip = text(&c, "ip");
        if ip.is_empty() {
            return Err(other("Camera not configured"));
        }
        let port = c["onvif_port"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p > 0)
            .unwrap_or(8899);
        let result = Camera::connect(&ip, port, &text(&c, "user"), &text(&c, "password"));
        let mut c = self.controls.lock().unwrap();
        if c.generation != wanted {
            return Err(other("Camera changed. Try again."));
        }
        match &result {
            Ok(cam) => {
                c.camera = Some(cam.clone());
                c.error = None
            }
            Err(e) => {
                c.error = Some(e.clone());
                c.failed = Some(Instant::now())
            }
        }
        result
    }
    /// Answer at once; connect in the background when needed.
    fn control_status(self: &Arc<Self>) -> Value {
        if self.cloud.forced() && !self.cloud.active() {
            return json!({"ok": false, "ptz": false, "error": "", "connecting": true});
        }
        if text(&self.config(), "ip").is_empty() && !self.cloud.forced() {
            return json!({"ok": false, "ptz": false, "error": "Camera not configured"});
        }
        if self.cloud.active() {
            return json!({"ok": true, "ptz": true, "info": {"maker": "", "model": "Connected through V380"}});
        }
        let mut c = self.controls.lock().unwrap();
        if let Some(cam) = &c.camera {
            return json!({"ok": true, "ptz": cam.has_ptz(), "info": {"maker": cam.maker, "model": cam.model}});
        }
        let waiting = c.failed.is_some_and(|f| f.elapsed().as_secs() < 10);
        if !c.busy && !waiting {
            c.busy = true;
            let (me, generation) = (self.clone(), c.generation);
            std::thread::spawn(move || {
                let _ = me.camera();
                let mut c = me.controls.lock().unwrap();
                if c.generation == generation {
                    c.busy = false
                }
            });
        }
        json!({"ok": false, "ptz": false, "error": c.error.as_ref().map_or("", |e| &e.text), "connecting": c.error.is_none()})
    }

    // -------------------------------------------------------- routes ---
    fn handle(self: &Arc<Self>, q: &Request, r: &mut Reply) -> Io {
        // Other apps and web pages on this device can reach this port, so every request needs the key
        // that only this window was given.
        let home = format!("127.0.0.1:{}", self.port);
        if q.header("host") != home {
            return r.send(
                403,
                "text/plain",
                &[],
                b"Open this page using Open in Chrome in the desktop app.",
            );
        }
        if q.path == "/" && q.get("key") == self.key {
            return r.head(
                303,
                &[
                    ("Location", "/"),
                    ("Content-Length", "0"),
                    (
                        "Set-Cookie",
                        &format!("v380viewer={}; Path=/; HttpOnly; SameSite=Strict", self.key),
                    ),
                ],
            );
        }
        let from = q.header("origin");
        if q.cookie("v380viewer") != self.key
            || !(from.is_empty() || from == format!("http://{home}"))
        {
            return r.send(
                403,
                "text/plain",
                &[],
                b"Open this page using Open in Chrome in the desktop app.",
            );
        }
        if q.method == "GET" {
            self.get(q, r)
        } else if q.method == "POST" {
            self.post(q, r)
        } else {
            r.json(405, &json!({"error": "not allowed"}))
        }
    }

    fn get(self: &Arc<Self>, q: &Request, r: &mut Reply) -> Io {
        if let Some((_, kind, data)) = PAGES.iter().find(|p| p.0 == q.path) {
            let headers = [("Cache-Control", "no-store"), ("Content-Security-Policy",
                "default-src 'self' 'unsafe-inline' data: blob:; connect-src 'self' blob:; frame-ancestors 'none'")];
            // Tag the scripts with this run's key so a WebView that cached an old build always fetches the new one.
            if q.path == "/" {
                let html = String::from_utf8_lossy(data).replace(
                    ".js\"></script>",
                    &format!(".js?v={}\"></script>", self.key),
                );
                return r.send(200, kind, &headers, html.as_bytes());
            }
            return r.send(200, kind, &headers, data);
        }
        match q.path.as_str() {
            "/api/live" => self.stream(r),
            "/api/grid" => self.grid(r),
            "/api/app" => r.json(200, &self.background()),
            "/api/status" => {
                let controls = self.control_status();
                let c = self.config();
                let (server, (id, name)) = (self.server(&c), self.view(&c));
                let camera = json!({"id": id, "name": name});
                let configured = server == "v380" || !text(&c, "ip").is_empty() || !text(&c, "rtsp_url").is_empty();
                drop(c);
                let m = self.motion.status.lock().unwrap().clone();
                let s = self.live.state();
                let out = json!({"video": s.status, "fps": (s.fps * 10.).round() / 10., "recording": s.recording.is_some(),
                    "record_error": s.record_error, "configured": configured, "server": server, "route": if self.cloud.active() { "v380" } else { self.link.route() }, "controls": controls, "camera": camera,
                    "motion": {"on": m.on, "saving": m.saving, "saved": m.saved, "error": m.error}});
                drop(s);
                r.json(200, &out)
            }
            "/api/config" => {
                let Value::Object(mut c) = profile(&self.config()) else { unreachable!() };
                c.remove("id");
                for k in ["password", "lan_password"] { if !text(&c, k).is_empty() { c[k] = json!(HIDDEN) } }
                r.json(200, &Value::Object(c))
            }
            "/api/cameras" => {
                let c = self.config().clone();
                if self.server(&c) == "v380" {
                    let (v, current) = (self.cloud.status(), self.cloud.viewing().map(|v| v.0));
                    let own = |id: u64| v["chosen_all"].as_object().and_then(|m| m.iter().find(|(_, d)| d.as_u64() == Some(id))).map(|(k, _)| k.clone());
                    let all: Vec<Value> = v["devices"].as_array().into_iter().flatten().filter_map(|d| {
                        let id = d["id"].as_u64()?;
                        Some(json!({"id": id, "name": d["name"], "ip": format!("V380 ID {id}"), "active": current == Some(id), "old": d["old"],
                            "cover": own(id).unwrap_or_else(|| format!("{id:08x}"))}))
                    }).collect();
                    return r.json(200, &json!({"server": "v380", "cameras": all}));
                }
                let row = |c: &Value, active: bool| json!({"id": c["id"], "name": c["name"], "ip": c["ip"], "active": active});
                let empty = text(&c, "ip").is_empty() && text(&c, "rtsp_url").is_empty();
                let mut all = if empty { vec![] } else { vec![row(&profile(&c), true)] };
                all.extend(c["others"].as_array().into_iter().flatten().map(|o| row(o, false)));
                all.sort_by_key(|c| c["name"].as_str().unwrap_or("").to_lowercase());
                r.json(200, &json!({"cameras": all}))
            }
            "/api/link" => r.json(200, &self.link.status()),
            "/api/v380" => r.json(200, &self.cloud.status()),
            "/api/presets" => self.answer(r, self.camera().and_then(|c| c.presets()).map(|p| json!({"presets":
                p.iter().map(|(token, name)| json!({"token": token, "name": name})).collect::<Vec<_>>()}))),
            "/api/day-night" => self.answer(r, self.camera().and_then(|c| c.day_night(None)).map(|(modes, mode)| json!({"modes": modes, "mode": mode}))),
            "/api/discover" => r.json(200, &json!({"cameras": crate::scan::cameras()})),
            "/api/clips" => r.json(200, &self.clips()),
            "/api/clip" | "/api/download" => self.clip(q, r),
            "/api/cloud/days" => self.answer(r, self.cloud.days(q.get("camera").parse().unwrap_or(0)).map(|d| json!({"days": d}))),
            "/api/cloud/clips" => self.answer(r, self.cloud.videos(q.get("camera").parse().unwrap_or(0), q.get("day")).map(|c| json!({"clips": c}))),
            "/api/sd/clips" => self.sd_clips(q, r),
            "/api/sd/stream" => self.sd_stream(q, r),
            "/api/sd/download" => self.sd_download(q, r),
            "/api/sd/state" => self.sd_state(q, r),
            "/api/sd/downloads" => self.sd_downloads(r),
            "/api/cloud/thumb" => match self.cloud.still(q.get("name")) {
                Ok(data) => r.send(200, "image/jpeg", &[("Cache-Control", "private, max-age=86400")], &data),
                Err(e) => r.json(404, &json!({"error": e.text})),
            },
            "/api/thumb" => self.picture(r, &self.dir.join("recordings/thumbs").join(format!("{}.jpg", if clip_name(q.get("name")) { q.get("name") } else { "-" }))),
            "/api/position-picture" => match q.get("id").parse::<u32>() {
                Ok(n) if n < 32 => {
                    let camera = self.view(&self.config()).0;
                    if !q.get("camera").is_empty() && q.get("camera") != camera {
                        return r.json(404, &json!({"error":"Camera changed."}))
                    }
                    self.picture(r, &self.dir.join("positions").join(format!("{camera}_{n}.jpg")))
                }
                _ => r.json(404, &json!({"error": "No picture yet."})),
            },
            "/api/snapshot" => {
                let data = self.snapshot.lock().unwrap().clone();
                if data.is_empty() { return r.json(404, &json!({"error": "No picture yet."})) }
                let name = chrono::Local::now().format("attachment; filename=snap_%Y-%m-%d_%H-%M-%S.jpg").to_string();
                r.send(200, "image/jpeg", &[("Cache-Control", "no-store"), ("Content-Disposition", &name)], &data)
            }
            _ => r.json(404, &json!({"error": "not found"})),
        }
    }
    /// The recordings on a camera's SD card. `camera` is the V380 number; `days` (default 3) how far back to look.
    fn sd_clips(self: &Arc<Self>, q: &Request, r: &mut Reply) -> Io {
        let device = q.get("camera").parse().unwrap_or(0);
        let days: u64 = q.get("days").parse().unwrap_or(3).clamp(1, 30);
        let (start, end) = crate::sd::window(chrono::Local::now().naive_local(), days);
        let result = self.cloud.sd_clips(device, start, end).map(|clips| {
            json!({"clips": clips.iter().map(|c| json!({"id": c.id, "kind": c.kind, "start": c.start, "end": c.end})).collect::<Vec<_>>()})
        });
        self.answer(r, result)
    }

    /// One SD recording as MP4 pieces, from second `at` on, played over the relay without re-encoding.
    fn sd_stream(self: &Arc<Self>, q: &Request, r: &mut Reply) -> Io {
        let Some(place) = sd_place(q) else {
            return r.json(400, &json!({"error": "Missing camera or recording."}));
        };
        let at = q.get("at").parse::<f64>().unwrap_or(0.).clamp(0., 86400.);
        let begun = self.shelf.show(&place, at).and_then(|mut view| {
            let (params, start) = self.shelf.begin(&mut view, Duration::from_secs(25))?;
            Ok((view, params, start))
        });
        let (mut view, params, start) = match begun {
            Ok(v) => v,
            Err(e) => {
                let busy = e.text == crate::sd::BUSY;
                return r.json(if busy { 409 } else { 503 }, &json!({"error": e.text, "busy": busy}));
            }
        };
        r.head(
            200,
            &[
                ("Content-Type", "application/octet-stream"),
                ("Cache-Control", "no-store"),
                ("X-Codec", &params.codec()),
                ("X-At", &format!("{start:.3}")),
            ],
        )?;
        r.write(&mp4::header(&params))?;
        while let Some(pieces) = view.more(Duration::from_secs(2))? {
            r.write(&pieces)?;
        }
        Ok(())
    }
    /// SD downloads whose page was closed.
    fn sd_downloads(&self, r: &mut Reply) -> Io {
        let all = self.shelf.orphans().into_iter();
        let all: Vec<_> = all.map(|p| json!({"camera": p.device, "clip": p.id, "from": p.from})).collect();
        r.json(200, &json!({ "downloads": all }))
    }
    /// How far the download of an SD recording is.
    fn sd_state(&self, q: &Request, r: &mut Reply) -> Io {
        match sd_place(q).and_then(|p| self.shelf.progress(&p)) {
            Some(p) => r.json(
                200,
                &json!({"seconds": p.seconds, "done": p.done, "error": p.error, "usable": p.usable}),
            ),
            None => r.json(404, &json!({"error": "This recording is not being downloaded."})),
        }
    }
    /// Hand over one SD recording as a complete MP4. The page has it read first; otherwise this takes as long as that does.
    fn sd_download(self: &Arc<Self>, q: &Request, r: &mut Reply) -> Io {
        let Some(place) = sd_place(q) else {
            return r.json(400, &json!({"error": "Missing camera or recording."}));
        };
        let hold = self.shelf.take(&place);
        let path = match hold.as_ref().map_err(Clone::clone).and_then(|h| h.file()) {
            Ok(path) => path,
            Err(e) => return r.json(e.status(), &json!({"error": e.text})),
        };
        let name = self.cloud.name_of(place.device);
        let safe: String = name
            .unwrap_or_else(|| place.device.to_string())
            .chars()
            .map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' })
            .collect();
        let when = chrono::DateTime::from_timestamp(place.from as i64, 0)
            .map(|d| d.format("%Y-%m-%d %H-%M-%S").to_string())
            .unwrap_or_else(|| place.id.to_string());
        send_video(q, r, &path, Some(&format!("\"{} {when}.mp4\"", safe.trim())))?;
        // Only now: Android's browser breaks off here, and the app then asks for the file itself.
        self.shelf.forget(&place);
        Ok(())
    }

    fn answer(&self, r: &mut Reply, result: Res<Value>) -> Io {
        match result {
            Ok(v) => r.json(200, &v),
            Err(e) => {
                let mut out = json!({"error": e.text});
                if e.kind == Kind::LanPassword {
                    out["code"] = json!("lan_password")
                }
                r.json(e.status(), &out)
            }
        }
    }
    fn picture(&self, r: &mut Reply, path: &Path) -> Io {
        match fs::read(path) {
            Ok(data) => r.send(
                200,
                "image/jpeg",
                &[("Cache-Control", "private, max-age=86400")],
                &data,
            ),
            Err(_) => r.json(404, &json!({"error": "No picture yet."})),
        }
    }

    /// Live video as MP4 pieces, without re-encoding.
    fn stream(&self, r: &mut Reply) -> Io {
        let Some((params, epoch)) = self.live.open(Duration::from_secs(8)) else {
            return r.json(503, &json!({"error": "No video yet"}));
        };
        r.head(
            200,
            &[
                ("Content-Type", "application/octet-stream"),
                ("Cache-Control", "no-store"),
                ("X-Codec", &params.codec()),
            ],
        )?;
        r.write(&mp4::header(&params))?;
        let (mut seq, mut number, mut idle) = (None, 0, 0);
        while let Some(frames) = self.live.next(seq, epoch, Duration::from_secs(2)) {
            idle = if frames.is_empty() { idle + 1 } else { 0 };
            if idle > 5 {
                break;
            }
            let mut out = vec![];
            for f in frames {
                seq = Some(f.seq);
                number += 1;
                out.extend(mp4::fragment(number, f.time, f.duration, f.key, &f.data));
            }
            r.write(&out)?;
        }
        Ok(())
    }

    fn found(&self) -> Vec<(String, u64)> {
        let busy = self.live.state().recording.clone();
        fs::read_dir(self.dir.join("recordings"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let info = fs::symlink_metadata(e.path()).ok()?;
                (clip_name(&name) && info.is_file() && busy.as_ref() != Some(&name))
                    .then_some((name, info.len()))
            })
            .collect()
    }
    fn clips(&self) -> Value {
        let c = self.config().clone();
        let others = c["others"].as_array().cloned().unwrap_or_default();
        let v380 = |id: &str| {
            u64::from_str_radix(id, 16)
                .ok()
                .filter(|_| id.len() == 8)
                .and_then(|n| self.cloud.name_of(n))
        };
        let owner = |id: &str| {
            if let Some(name) = v380(id) {
                json!(name)
            } else if others.is_empty() {
                json!("")
            } else if c["id"] == id {
                c["name"].clone()
            } else {
                others
                    .iter()
                    .find(|o| o["id"] == id)
                    .map_or(json!("Removed camera"), |o| o["name"].clone())
            }
        };
        let mut found = self.found();
        found.sort_by(|a, b| {
            b.0.split_once('_')
                .map(|p| p.1)
                .cmp(&a.0.split_once('_').map(|p| p.1))
        });
        json!({"clips": found.iter().map(|(n, size)| json!({"name": n, "size": size, "motion": n.starts_with("motion_"),
            "camera": owner(parse_clip(n).unwrap_or("main"))})).collect::<Vec<_>>()})
    }
    fn clip(&self, q: &Request, r: &mut Reply) -> Io {
        let name = q.get("name");
        let path = if crate::replay::Clip::parse(name).is_some() {
            match self.cloud.video(name) {
                Ok(p) => p,
                Err(e) => return r.json(e.status(), &json!({"error": e.text})),
            }
        } else if self.found().iter().any(|f| f.0 == name) {
            self.dir.join("recordings").join(name)
        } else {
            return r.json(404, &json!({"error": "Recording unavailable."}));
        };
        let attach = (q.path == "/api/download").then_some(name);
        send_video(q, r, &path, attach)
    }

    fn position_file(&self, n: u32) -> PathBuf {
        self.dir
            .join("positions")
            .join(format!("{}_{n}.jpg", self.view(&self.config()).0))
    }
    /// Marks a deleted position that the camera still lists.
    fn deleted_file(&self, n: u64) -> PathBuf {
        self.position_file(n as u32).with_extension("deleted")
    }
    /// Which saved positions have a picture, with a number that changes when it does.
    fn position_pictures(&self) -> Value {
        (0..32)
            .filter_map(|n| {
                let when = fs::metadata(self.position_file(n))
                    .ok()?
                    .modified()
                    .ok()?
                    .duration_since(UNIX_EPOCH)
                    .ok()?;
                Some((n.to_string(), json!(when.as_millis() as u64)))
            })
            .collect::<Map<_, _>>()
            .into()
    }

    fn post(self: &Arc<Self>, q: &Request, r: &mut Reply) -> Io {
        if let Some(action) = q.path.strip_prefix("/api/audio/") {
            return self.audio(action, q, r);
        }
        match q.path.as_str() {
            "/api/snapshot" | "/api/thumb" => {
                if !q.body.starts_with(&[0xFF, 0xD8, 0xFF]) {
                    return r.json(400, &json!({"error": "That picture cannot be used."}));
                }
                if q.path == "/api/snapshot" {
                    *self.snapshot.lock().unwrap() = q.body.clone();
                    return r.json(200, &json!({"ok": true}));
                }
                let name = q.get("name");
                if q.body.len() > 200_000 || !self.found().iter().any(|f| f.0 == name) {
                    return r.json(400, &json!({"error": "That picture cannot be used."}));
                }
                let folder = self.dir.join("recordings/thumbs");
                fs::create_dir_all(&folder)?;
                fs::write(folder.join(format!("{name}.jpg")), &q.body)?;
                return r.json(200, &json!({"ok": true}));
            }
            _ => {}
        }
        let body: Value = if q.body.is_empty() {
            json!({})
        } else {
            match serde_json::from_slice(&q.body) {
                Ok(b) => b,
                Err(_) => return r.json(400, &json!({"error": "bad json"})),
            }
        };
        let result = match q.path.strip_prefix("/api/camera/") {
            Some(action) => self.camera_settings(action, &body),
            None => self.command(&q.path, &body),
        };
        self.answer(r, result)
    }

    fn command(self: &Arc<Self>, path: &str, b: &Value) -> Res<Value> {
        let done = json!({"ok": true});
        let token = || b["token"].as_str().ok_or_else(|| bad("Unknown position."));
        match path {
            "/api/config" => {
                let port = match &b["onvif_port"] {
                    Value::Null => 8899,
                    v => v
                        .as_u64()
                        .or_else(|| v.as_str()?.parse().ok())
                        .filter(|p| (1..=65535).contains(p))
                        .ok_or_else(|| bad("The ONVIF port must be a number."))?,
                };
                let mut c = self.config();
                let mut new = c.clone();
                if b["add"] == true
                    && !(text(&c, "ip").is_empty() && text(&c, "rtsp_url").is_empty())
                {
                    new["others"]
                        .as_array_mut()
                        .ok_or_else(|| other("The saved cameras are damaged."))?
                        .push(profile(&c));
                    new.extend(defaults());
                    new["id"] = json!(hex(&random::<4>()));
                }
                for k in FIELDS {
                    let Some(v) = b.get(k).and_then(Value::as_str) else {
                        continue;
                    };
                    if k.contains("password") && v == HIDDEN {
                        continue;
                    }
                    if k == "rtsp_url"
                        && !v.is_empty()
                        && Url::parse(v).map_or(true, |u| u.scheme != "rtsp")
                    {
                        return Err(bad("The video address must start with rtsp://"));
                    }
                    if k == "ip"
                        && v.contains(|c: char| !(c.is_ascii_alphanumeric() || ".-_".contains(c)))
                    {
                        return Err(bad("Check the camera IP address."));
                    }
                    if k == "v380_number"
                        && !v.trim().is_empty()
                        && v.trim().parse::<u32>().is_err()
                    {
                        return Err(bad("The V380 number has digits only."));
                    }
                    new[k] = json!(v);
                }
                let name: String = text(&new, "name").trim().chars().take(40).collect();
                new["name"] = json!(if name.is_empty() { "Camera 01" } else { &name });
                new["onvif_port"] = json!(port);
                // The address just entered is for the camera on the user's own network.
                if new.get("server").is_some_and(|s| s == "v380") {
                    new.insert("server".into(), json!("local"));
                }
                self.save(&new)?;
                *c = new;
                self.apply(&c);
                Ok(done)
            }
            "/api/app" => {
                let startup = self
                    .startup
                    .get()
                    .ok_or_else(|| bad("This is a setting of the desktop app."))?;
                let mut new = self.config().clone();
                for k in ["keep_running", "start_with_windows", "pip_on_minimize"] {
                    let Some(on) = b[k].as_bool() else { continue };
                    if k == "start_with_windows" {
                        startup(on)?
                    }
                    new.insert(k.into(), json!(on));
                }
                self.save(&new)?;
                *self.config() = new;
                Ok(self.background())
            }
            "/api/reconnect" => {
                self.link.reset();
                self.cloud.reset();
                let c = self.config();
                self.apply(&c);
                Ok(done)
            }
            "/api/v380/sign-in" => {
                self.cloud.sign_in(
                    b["account"].as_str().unwrap_or(""),
                    b["password"].as_str().unwrap_or(""),
                    b["remember"] == true,
                )?;
                self.v380_changed()
            }
            "/api/v380/sign-in-saved" => {
                self.cloud.sign_in_saved()?;
                self.v380_changed()
            }
            "/api/v380/forget" => {
                self.cloud.forget_login()?;
                Ok(self.cloud.status())
            }
            // Fetches the video, so that the page can say it is on its way or why it is not.
            "/api/cloud/fetch" => {
                let path = self.cloud.video(b["name"].as_str().unwrap_or(""))?;
                Ok(json!({"size": fs::metadata(path)?.len()}))
            }
            // The camera reads an SD recording out about as fast as it plays: the page asks how far it is meanwhile.
            "/api/sd/save" | "/api/sd/forget" => {
                let place = sd_numbers(|k| b[k].as_u64())
                    .ok_or_else(|| bad("Missing camera or recording."))?;
                if path == "/api/sd/save" {
                    self.shelf.save(&place)?
                } else {
                    self.shelf.forget(&place)
                }
                Ok(done)
            }
            "/api/cloud/save" => {
                let name = b["name"].as_str().unwrap_or("");
                let path = self.cloud.video(name)?;
                let clip = crate::replay::Clip::parse(name)
                    .ok_or_else(|| bad("Recording unavailable."))?;
                let own = self
                    .cloud
                    .own(clip.camera)
                    .unwrap_or_else(|| format!("{:08x}", clip.camera));
                let (folder, name) = (self.dir.join("recordings"), clip.saved_as(&own));
                let failed =
                    |_| other("The video could not be saved. Check the free space on this device.");
                fs::create_dir_all(&folder).map_err(failed)?;
                if !folder.join(&name).exists() {
                    let part = folder.join(format!("{name}.part"));
                    fs::copy(path, &part)
                        .and_then(|_| fs::rename(&part, folder.join(&name)))
                        .map_err(failed)?;
                }
                Ok(json!({"name": name}))
            }
            "/api/v380/sign-out" => {
                self.cloud.sign_out()?;
                self.v380_changed()
            }
            "/api/v380/on" => {
                self.cloud.set_on(b["on"] == true)?;
                self.v380_changed()
            }
            "/api/v380/choose" => {
                self.cloud.choose(b["id"].as_u64())?;
                self.v380_changed()
            }
            "/api/v380/test" => self.v380_test(),
            "/api/link/host" => self
                .link
                .set_host(b["on"] == true)
                .map(|_| self.link.status()),
            "/api/link/code" => {
                let code = self.link.new_code()?;
                let picture = qr(&format!("v380viewer://pair/{code}"))?;
                Ok(json!({"code": code, "picture": picture}))
            }
            "/api/link/remove" => self
                .link
                .remove(b["id"].as_str().unwrap_or(""))
                .map(|_| self.link.status()),
            "/api/link/leave" => {
                self.link.leave()?;
                let c = self.config();
                self.apply(&c);
                Ok(self.link.status())
            }
            "/api/link/join" => {
                let name = b["name"]
                    .as_str()
                    .map(str::to_string)
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(link::device_name);
                let camera = self.link.join(b["code"].as_str().unwrap_or(""), &name)?;
                // A new phone starts with the camera from home. One that has a camera keeps its own.
                let empty = {
                    let c = self.config();
                    text(&c, "ip").is_empty() && text(&c, "rtsp_url").is_empty()
                };
                if empty && camera.is_object() {
                    self.command("/api/config", &camera)?;
                } else {
                    let c = self.config();
                    self.apply(&c);
                }
                Ok(self.link.status())
            }
            "/api/server" => {
                let to = b["to"].as_str().unwrap_or("");
                match to {
                    "local" => {}
                    "home" if self.link.paired() => {}
                    "v380" if self.cloud.signed_in() => {}
                    "home" => return Err(bad("Pair with your home PC first.")),
                    "v380" => return Err(bad("Sign in to V380 first.")),
                    _ => return Err(bad("not found")),
                }
                let mut c = self.config();
                let picked = if to == "v380" {
                    self.cloud.start_viewing()?
                } else {
                    true
                };
                let mut new = c.clone();
                new.insert("server".into(), json!(to));
                self.save(&new)?;
                *c = new;
                self.link.reset();
                self.cloud.reset();
                self.apply(&c);
                Ok(json!({"server": to, "picked": picked}))
            }
            "/api/v380/refresh" => {
                self.cloud.refresh()?;
                Ok(self.cloud.status())
            }
            "/api/cameras/select" => {
                let mut c = self.config();
                if self.server(&c) == "v380" {
                    self.cloud.view(
                        b["id"]
                            .as_u64()
                            .ok_or_else(|| bad("That camera is no longer saved."))?,
                    )?;
                    self.apply(&c);
                    return Ok(done);
                }
                if b["id"] == c["id"] {
                    return Ok(done);
                }
                let mut new = c.clone();
                let list = new["others"]
                    .as_array_mut()
                    .ok_or_else(|| other("The saved cameras are damaged."))?;
                let at = list
                    .iter()
                    .position(|o| o["id"] == b["id"])
                    .ok_or_else(|| bad("That camera is no longer saved."))?;
                let chosen = list.remove(at);
                list.push(profile(&c));
                new.extend(
                    profile(
                        chosen
                            .as_object()
                            .ok_or_else(|| bad("That camera is no longer saved."))?,
                    )
                    .as_object()
                    .unwrap()
                    .clone(),
                );
                self.save(&new)?;
                *c = new;
                self.apply(&c);
                Ok(done)
            }
            "/api/cameras/remove" => {
                let mut c = self.config();
                let mut new = c.clone();
                let list = new["others"]
                    .as_array_mut()
                    .ok_or_else(|| other("The saved cameras are damaged."))?;
                let in_view = b["id"] == c["id"];
                if in_view {
                    // The camera used before it takes its place. After the last one the app is as new, but with
                    // another id, so that a camera added later does not take over the old recordings.
                    let next = list
                        .pop()
                        .and_then(|n| n.as_object().cloned())
                        .unwrap_or_else(|| {
                            let mut n = defaults();
                            n.insert("id".into(), json!(hex(&random::<4>())));
                            n
                        });
                    new.extend(profile(&next).as_object().unwrap().clone());
                } else {
                    list.retain(|o| o["id"] != b["id"])
                }
                self.save(&new)?;
                *c = new;
                if in_view {
                    self.apply(&c)
                }
                self.cloud.forget_camera(b["id"].as_str().unwrap_or(""));
                Ok(done)
            }
            "/api/motion" => {
                let mut c = self.config();
                let mut new = c.clone();
                new["motion_clips"] = json!(b["on"] == true);
                self.save(&new)?;
                *c = new;
                let mut m = self.motion.status.lock().unwrap();
                m.on = b["on"] == true;
                m.error.clear();
                Ok(json!({"on": m.on}))
            }
            "/api/autodetect" => {
                let uri = self.camera()?.stream_uri()?;
                let mut c = self.config();
                let mut new = c.clone();
                new["rtsp_url"] = json!(uri);
                self.save(&new)?;
                *c = new;
                self.apply(&c);
                Ok(json!({"rtsp_url": uri}))
            }
            "/api/record" => {
                if b["on"] == true {
                    let id = self.view(&self.config()).0;
                    let suffix = if id == "main" {
                        String::new()
                    } else {
                        format!("_{id}")
                    };
                    let name = self
                        .live
                        .start_recording(&self.dir.join("recordings"), &suffix)?;
                    Ok(json!({"recording": true, "file": name}))
                } else {
                    let name = self.live.stop_recording();
                    let error = self.live.state().record_error.clone();
                    if name.is_none() && !error.is_empty() {
                        return Err(other(error));
                    }
                    Ok(json!({"recording": false, "file": name}))
                }
            }
            "/api/day-night" => {
                let (modes, mode) = self
                    .camera()?
                    .day_night(Some(b["mode"].as_str().unwrap_or("")))?;
                Ok(json!({"modes": modes, "mode": mode}))
            }
            "/api/ptz/move" => {
                self.motion.ignore(15); // shortened again when the button is released
                if self.cloud.active() || self.live.local() {
                    self.cloud
                        .steer
                        .turn(b["x"].as_f64().unwrap_or(0.), b["y"].as_f64().unwrap_or(0.));
                    return Ok(done);
                }
                self.camera()?
                    .move_by(b["x"].as_f64().unwrap_or(0.), b["y"].as_f64().unwrap_or(0.))
                    .map(|_| done)
            }
            "/api/ptz/step" => {
                self.motion.ignore(4);
                let (x, y) = (b["x"].as_f64().unwrap_or(0.), b["y"].as_f64().unwrap_or(0.));
                let count = b["count"]
                    .as_u64()
                    .unwrap_or(1)
                    .clamp(1, crate::v380::STEP_MOST as u64) as u8;
                if self.cloud.active() || self.live.local() {
                    self.cloud.steer.step(x, y, count);
                    return Ok(done);
                }
                // ONVIF cameras turn until told to stop. Tell them even if the answer to the move got lost.
                let camera = self.camera()?;
                let moved = camera.move_by(x, y);
                std::thread::sleep(crate::v380::TURN * count as u32);
                let stopped = camera.stop();
                moved.and(stopped).map(|_| done)
            }
            "/api/ptz/stop" => {
                self.motion.ignore(4);
                if self.cloud.active() || self.live.local() {
                    self.cloud.steer.stop();
                    return Ok(done);
                }
                self.camera()?.stop().map(|_| done)
            }
            "/api/ptz/home" => {
                self.motion.ignore(10);
                self.camera()?.home(b["save"] == true).map(|_| done)
            }
            "/api/presets/goto" => {
                self.motion.ignore(10);
                self.camera()?.preset("GotoPreset", token()?).map(|_| done)
            }
            "/api/presets/save" => self
                .camera()?
                .preset("SetPreset", b["name"].as_str().unwrap_or("Position"))
                .map(|_| done),
            "/api/presets/delete" => self
                .camera()?
                .preset("RemovePreset", token()?)
                .map(|_| done),
            _ => Err(bad("not found")),
        }
    }

    /// Connections in progress start over by the new rules. One that never touched V380 is left alone.
    fn v380_changed(&self) -> Res<Value> {
        self.match_v380();
        let live = self.live.state().status == "Live";
        if self.cloud.active() || self.cloud.forced() || !live {
            let c = self.config();
            self.apply(&c);
        }
        Ok(self.cloud.status())
    }
    /// Fetch one picture through V380's servers, whatever else works, and say how long it took.
    fn v380_test(&self) -> Res<Value> {
        self.cloud.reset();
        let start = Instant::now();
        let (width, height, sound) =
            crate::v380::sample(self.cloud.watch_by(false)?, Duration::from_secs(25))?;
        Ok(
            json!({"ok": true, "width": width, "height": height, "sound": sound, "seconds": (start.elapsed().as_secs_f64() * 10.).round() / 10.}),
        )
    }

    fn place(&self) -> Res<(String, String)> {
        let c = self.config();
        let lan = text(&c, "lan_password");
        if self.cloud.forced() {
            return Ok((String::new(), String::new()));
        } // V380 finds the camera by its number
        if text(&c, "ip").is_empty() {
            return Err(bad("Connect your camera first."));
        }
        Ok((
            text(&c, "ip"),
            if lan.is_empty() {
                text(&c, "password")
            } else {
                lan
            },
        ))
    }
    /// The camera in view, unless the page asks for another one: it was changed since.
    fn meant(&self, b: &Value) -> Res<String> {
        let camera = self.view(&self.config()).0;
        if b["camera"].as_str().is_some_and(|id| id != camera) {
            return Err(bad("Camera changed. Try again."));
        }
        Ok(camera)
    }
    /// The number of the camera in view, when it is one of V380's older ones. Those know nothing of the settings of later cameras.
    fn older(&self, host: &str) -> Option<u32> {
        if self.cloud.active() || self.cloud.forced() {
            self.cloud.older()
        } else if self.live.local() {
            crate::old::only(host)
        } else {
            None
        }
    }
    fn older_settings(&self, device: u32, action: &str, name: &str, value: &Value) -> Res<Value> {
        let packet = match action {
            "read" => return Ok(crate::old::settings::overview()),
            "set" => crate::old::settings::change(name, value)?,
            "do" => crate::old::settings::act(name)?,
            _ => return Err(bad("not found")),
        };
        self.motion.ignore(4);
        self.cloud.steer.order(device, packet)?;
        Ok(match action {
            "set" => json!({ name: value }),
            _ => json!({}),
        })
    }
    /// Settings held by the camera itself, over the local V380 service.
    fn camera_settings(&self, action: &str, b: &Value) -> Res<Value> {
        let (host, password) = self.place()?;
        let number = b["position"].as_u64().filter(|n| *n < 32);
        if action == "picture" {
            let number = number.ok_or_else(|| bad("Unknown position."))?;
            let data = b["image"]
                .as_str()
                .and_then(unb64)
                .filter(|d| d.starts_with(&[0xFF, 0xD8, 0xFF]) && d.len() <= 200_000)
                .ok_or_else(|| bad("That picture cannot be used."))?;
            let camera = self.meant(b)?;
            let path = self
                .dir
                .join("positions")
                .join(format!("{camera}_{number}.jpg"));
            fs::create_dir_all(path.parent().unwrap())
                .and_then(|_| fs::write(&path, data))
                .map_err(|_| other("The picture could not be saved."))?;
            return Ok(json!({"pictures": self.position_pictures()}));
        }
        let _one = self.settings.lock().unwrap_or_else(|e| e.into_inner());
        let name = b["name"].as_str().unwrap_or("");
        let older = self.older(&host);
        // Checked last: this may have waited for another change, and the user may have moved on meanwhile.
        self.meant(b)?;
        if let Some(device) = older {
            return self.older_settings(device, action, name, &b["value"]);
        }
        let session = match Session::new(&host, &password, cloud::SETTINGS) {
            // The video is between two connections, so only V380's list could tell what this camera is.
            Err(e) if e.text == cloud::TOO_OLD => {
                let device = self.cloud.older().ok_or(e)?;
                self.meant(b)?;
                return self.older_settings(device, action, name, &b["value"]);
            }
            session => session?,
        };
        let deleted = |n| self.deleted_file(n);
        let mut out = match action {
            "read" => settings::overview(&session)?,
            "set" => settings::write(&session, name, &b["value"])?,
            "do" => {
                self.motion.ignore(match name {
                    "go" | "guard" => 10,
                    "calibrate" | "reboot" => 60,
                    _ => 4,
                });
                let out = settings::act(&session, name, &b["position"])?;
                match (name, number) {
                    ("save", Some(n)) => {
                        let _ = fs::remove_file(deleted(n));
                    }
                    ("delete", Some(n)) => {
                        let mark = deleted(n);
                        fs::create_dir_all(mark.parent().unwrap())
                            .and_then(|_| fs::write(&mark, ""))
                            .map_err(|_| other("The position could not be deleted."))?;
                        let _ = fs::remove_file(self.position_file(n as u32));
                    }
                    _ => {}
                }
                out
            }
            _ => return Err(bad("not found")),
        };
        if let Some(p) = out.get_mut("positions") {
            hide_deleted(p, deleted)
        }
        if action == "read" || matches!(name, "save" | "delete") {
            out.insert("position_pictures".into(), self.position_pictures());
        }
        Ok(Value::Object(out))
    }

    fn audio(&self, action: &str, q: &Request, r: &mut Reply) -> Io {
        let token = q.header("x-talk-token");
        let result = match action {
            "check" => self
                .place()
                .and_then(|(h, p)| crate::v380::Talk::new(&h, &p, Mode::Check))
                .map(|t| json!({"codec": t.codec, "v380": true})),
            "start" => {
                let mode = if q.header("x-v380viewer-mode") == "alarm" {
                    Mode::Alarm
                } else {
                    Mode::Speak
                };
                self.place()
                    .and_then(|(h, p)| self.speaker.start(&h, &p, mode))
                    .map(|(token, codec)| json!({"token": token, "codec": codec}))
            }
            "send" => self
                .speaker
                .push(token, &q.body)
                .map(|_| json!({"ok": true})),
            "stop" => {
                self.speaker.stop(token);
                Ok(json!({"ok": true}))
            }
            "listen" => match self.live.listen() {
                Ok(sound) => {
                    r.head(
                        200,
                        &[
                            ("Content-Type", "application/octet-stream"),
                            ("Cache-Control", "no-store"),
                        ],
                    )?;
                    while let Ok(data) = sound.recv_timeout(Duration::from_secs(10)) {
                        r.write(&data)?
                    }
                    return Ok(());
                }
                Err(e) => Err(e),
            },
            _ => Err(bad("Unknown audio action.")),
        };
        self.answer(r, result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn clip_names() {
        for (name, id) in [
            ("rec_2026-12-22_00-55-55.mp4", "main"),
            ("rec_2026-12-22_00-55-55_059122.mp4", "main"),
            ("motion_2026-12-22_00-55-55_059122_0a1b2c3d.mp4", "0a1b2c3d"),
            ("rec_2026-12-22_00-55-55_0a1b2c3d.mp4", "0a1b2c3d"),
        ] {
            assert_eq!(parse_clip(name), Some(id), "{name}");
        }
        for name in [
            "",
            "../config.json",
            "rec_2026-12-22_00-55-55.part.mp4",
            "rec_2026-12-22_00-55-55_05912.mp4",
            "rec_2026-12-22_00-55-55_059122_x.mp4",
            "rec_é.mp4",
            "rec_2026-12-22_00-55-55_ééé_.mp4",
        ] {
            assert_eq!(parse_clip(name), None, "{name}");
        }
    }
    fn ask(port: &str, text: &str) -> (u16, String) {
        let mut s = std::net::TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        s.write_all(text.as_bytes()).unwrap();
        let mut out = vec![];
        let _ = s.read_to_end(&mut out);
        let out = String::from_utf8_lossy(&out).into_owned();
        (out.split(' ').nth(1).unwrap().parse().unwrap(), out)
    }
    #[test]
    fn server_is_private_and_works() {
        let dir = std::env::temp_dir().join(format!("v380viewer-{}", hex(&random::<6>())));
        fs::create_dir_all(dir.join("recordings")).unwrap();
        fs::write(
            dir.join("recordings/rec_2026-01-01_10-00-00.mp4"),
            b"0123456789",
        )
        .unwrap();
        // Signed in to V380 with two cameras, one of them the camera saved here. Nothing answers on port 1.
        unsafe { std::env::set_var("V380VIEWER_V380", "1") }
        let device = |id: u32, name: &str| json!({"id": id, "name": name, "model": "", "key": b64(&[5; 32])});
        fs::write(dir.join("v380.json"), json!({"on": false, "account": "a", "token": "t", "devices": [device(77, "Yard"), device(78, "Hall"), {"id": 80, "name": "Gate", "model": "", "key": null, "old": true}], "chosen": {"main": 77}}).to_string()).unwrap();
        let (app, address) = App::start(&dir).unwrap();
        let (port, key) = address
            .strip_prefix("http://127.0.0.1:")
            .unwrap()
            .split_once("/?key=")
            .unwrap();
        let host = format!("Host: 127.0.0.1:{port}\r\n");
        let cookie = format!("{host}Cookie: v380viewer={key}\r\n");
        assert_eq!(ask(port, &format!("GET / HTTP/1.1\r\n{host}\r\n")).0, 403);
        assert_eq!(
            ask(port, &format!("GET /?key=wrong HTTP/1.1\r\n{host}\r\n")).0,
            403
        );
        assert_eq!(
            ask(port, &format!("GET /?key={key} HTTP/1.1\r\n{host}\r\n")).0,
            303
        );
        assert_eq!(
            ask(
                port,
                &format!("GET /?key={key} HTTP/1.1\r\nHost: evil.example\r\n\r\n")
            )
            .0,
            403
        );
        assert_eq!(ask(port, &format!("GET / HTTP/1.1\r\n{cookie}\r\n")).0, 200);
        let post = |path: &str, extra: &str, body: &str| {
            ask(
                port,
                &format!(
                    "POST {path} HTTP/1.1\r\n{cookie}{extra}Content-Length: {}\r\n\r\n{body}",
                    body.len()
                ),
            )
        };
        assert_eq!(
            post("/api/motion", "Origin: http://127.0.0.1:1\r\n", "{}").0,
            403
        );
        assert_eq!(
            post(
                "/api/config",
                "",
                r#"{"name":" Door ","user":"admin","password":"secret-x","onvif_port":8899}"#
            )
            .0,
            200
        );
        let (_, shown) = ask(port, &format!("GET /api/config HTTP/1.1\r\n{cookie}\r\n"));
        assert!(
            shown.contains("\"Door\"") && shown.contains(HIDDEN) && !shown.contains("secret-x")
        );
        assert_eq!(post("/api/config", "", r#"{"password":"********"}"#).0, 200);
        assert_eq!(app.config()["password"], "secret-x");
        for bad in [
            r#"{"onvif_port":"x"}"#,
            r#"{"rtsp_url":"http://a/"}"#,
            r#"{"ip":"a/b"}"#,
            "{",
        ] {
            assert_eq!(post("/api/config", "", bad).0, 400, "{bad}");
        }
        let clip = |name: &str, extra: &str| {
            ask(
                port,
                &format!("GET /api/clip?name={name} HTTP/1.1\r\n{cookie}{extra}\r\n"),
            )
        };
        assert!(clip("rec_2026-01-01_10-00-00.mp4", "")
            .1
            .ends_with("0123456789"));
        let part = clip("rec_2026-01-01_10-00-00.mp4", "Range: bytes=2-4\r\n");
        assert!(
            part.0 == 206 && part.1.ends_with("\r\n\r\n234") && part.1.contains("bytes 2-4/10")
        );
        assert!(clip("rec_2026-01-01_10-00-00.mp4", "Range: bytes=-3\r\n")
            .1
            .ends_with("\r\n\r\n789"));
        assert_eq!(
            clip("rec_2026-01-01_10-00-00.mp4", "Range: bytes=99-\r\n").0,
            416
        );
        assert_eq!(clip("..%2Fconfig.json", "").0, 404);
        assert_eq!(post("/api/camera/read", "", "{}").0, 400);
        assert_eq!(
            ask(port, &format!("GET /api/status HTTP/1.1\r\n{cookie}\r\n")).0,
            200
        );
        // Two cameras: add, switch back, remove.
        app.command(
            "/api/config",
            &json!({"ip": "192.0.2.1", "rtsp_url": "rtsp://127.0.0.1:1/x"}),
        )
        .unwrap();
        app.command(
            "/api/config",
            &json!({"add": true, "name": "Two", "rtsp_url": "rtsp://127.0.0.1:1/y"}),
        )
        .unwrap();
        let c = app.config().clone();
        assert_eq!(
            (&c["name"], &c["others"][0]["name"]),
            (&json!("Two"), &json!("Door"))
        );
        // The grid: the camera in view and an extra connection for the other. It ends when the cameras change.
        assert_eq!(
            app.tiles()
                .iter()
                .map(|t| (t.name.as_str(), t.source.is_none()))
                .collect::<Vec<_>>(),
            [("Door", false), ("Two", true)]
        );
        let mut grid = std::net::TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        grid.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        grid.write_all(format!("GET /api/grid HTTP/1.1\r\n{cookie}\r\n").as_bytes())
            .unwrap();
        let mut seen = vec![];
        while !String::from_utf8_lossy(&seen).contains("Cannot") {
            let mut part = [0; 4096];
            let n = grid.read(&mut part).unwrap();
            assert!(n > 0);
            seen.extend(&part[..n]);
        }
        assert!(
            String::from_utf8_lossy(&seen).contains(r#""name":"Door","v380":false,"active":false"#)
                && app.extras.lock().unwrap().len() == 1
        );
        app.command("/api/reconnect", &json!({})).unwrap();
        let mut rest = vec![];
        grid.read_to_end(&mut rest).unwrap();
        // Staying in the background is a setting of the window, and is on until turned off.
        assert!(
            app.background()["background"].is_null()
                && app
                    .command("/api/app", &json!({"keep_running": false}))
                    .is_err()
        );
        app.desktop(|_| Ok(()));
        assert!(
            app.keeps_running()
                && app.background()["background"]["start_with_windows"]
                    == !cfg!(target_os = "macos")
        );
        app.command("/api/app", &json!({"start_with_windows": true}))
            .unwrap();
        assert_eq!(app.background()["background"]["start_with_windows"], true);
        assert_eq!(app.pip_place(), None);
        app.keep_pip_place([-1200, 40, 640, 360]);
        assert_eq!(app.pip_place(), Some([-1200, 40, 640, 360]));
        assert!(fs::read_to_string(app.dir.join("config.json"))
            .unwrap()
            .contains("pip_place"));
        for odd in [
            json!([1, 2, 3]),
            json!([0, 0, 0, 0]),
            json!("x"),
            json!([0, 0, 5_000_000_000u64, 9]),
        ] {
            app.config().insert("pip_place".into(), odd);
            assert_eq!(app.pip_place(), None);
        }
        assert!(!app.pip_on_minimize());
        app.command("/api/app", &json!({"pip_on_minimize":true}))
            .unwrap();
        assert!(app.pip_on_minimize());
        assert_eq!(app.background()["background"]["pip_on_minimize"], true);
        app.command("/api/app", &json!({"pip_on_minimize":false}))
            .unwrap();
        assert!(!app.pip_on_minimize());
        app.command(
            "/api/app",
            &json!({"keep_running": false, "start_with_windows": false}),
        )
        .unwrap();
        assert!(
            !app.keeps_running() && app.background()["background"]["start_with_windows"] == false
        );
        assert!(app.window_closed() && !app.window_closed());
        app.command("/api/cameras/select", &json!({"id": "main"}))
            .unwrap();
        let c = app.config().clone();
        assert_eq!(
            (&c["name"], &c["password"]),
            (&json!("Door"), &json!("secret-x"))
        );
        let id = c["others"][0]["id"].clone();
        app.command("/api/cameras/remove", &json!({"id": id}))
            .unwrap();
        assert_eq!(app.config()["others"], json!([]));
        // Removing the camera in view brings back the other one. Nothing of the last one stays in the file.
        let before = app.config().clone();
        app.command("/api/config", &json!({"add": true, "name": "Three", "password": "secret-y", "rtsp_url": "rtsp://127.0.0.1:1/z"})).unwrap();
        let three = app.config()["id"].clone();
        app.command("/api/cameras/remove", &json!({"id": three}))
            .unwrap();
        let c = app.config().clone();
        assert_eq!(
            (&c["id"], &c["name"], &c["others"]),
            (&json!("main"), &json!("Door"), &json!([]))
        );
        app.command("/api/cameras/remove", &json!({"id": "main"}))
            .unwrap();
        let file = fs::read_to_string(dir.join("config.json")).unwrap();
        assert!(
            !file.contains("secret-")
                && !file.contains("192.0.2.1")
                && app.config()["id"].as_str().unwrap().len() == 8
        );
        {
            let mut c = app.config();
            app.save(&before).unwrap();
            *c = before;
            app.apply(&c);
            app.cloud.choose(Some(77)).unwrap(); // removing the camera forgot this too
        }
        // Servers: the usual way first, then V380 with its own camera list.
        let get = |path: &str| -> Value {
            serde_json::from_str(
                ask(port, &format!("GET {path} HTTP/1.1\r\n{cookie}\r\n"))
                    .1
                    .split_once("\r\n\r\n")
                    .unwrap()
                    .1,
            )
            .unwrap()
        };
        assert_eq!(get("/api/status")["server"], "local");
        assert!(
            app.command("/api/server", &json!({"to": "home"})).is_err()
                && app.command("/api/server", &json!({"to": "x"})).is_err()
        );
        assert_eq!(
            app.command("/api/server", &json!({"to": "v380"})).unwrap()["picked"],
            true
        );
        assert_eq!(
            (&get("/api/status")["server"], &get("/api/status")["camera"]),
            (&json!("v380"), &json!({"id": "main", "name": "Yard"}))
        );
        app.command("/api/cameras/select", &json!({"id": 78}))
            .unwrap();
        assert!(app
            .command("/api/cameras/select", &json!({"id": 79}))
            .is_err());
        let list = get("/api/cameras");
        assert_eq!(
            (
                &list["cameras"][0]["cover"],
                &list["cameras"][1]["cover"],
                &list["cameras"][1]["active"]
            ),
            (&json!("main"), &json!("0000004e"), &json!(true))
        );
        assert_eq!(
            get("/api/status")["camera"],
            json!({"id": "0000004e", "name": "Hall"})
        );
        assert!(app.camera().is_err() && crate::cloud::forced().is_some());
        // An older camera: its settings open with what it can do, and nothing else is tried.
        app.command("/api/cameras/select", &json!({"id": 80}))
            .unwrap();
        let settings = |action: &str, body: Value| app.camera_settings(action, &body);
        assert_eq!(
            settings("read", json!({})).unwrap(),
            json!({"older": true, "light": null, "night_vision": null})
        );
        assert!(settings("set", json!({"name": "onvif", "value": false})).is_err());
        assert!(settings("do", json!({"name": "format_sd"})).is_err());
        let off = settings("set", json!({"name": "light", "value": 1})).unwrap_err();
        assert!(off.text.contains("live video"), "{}", off.text);
        // Asked for the camera that was in view before: this one does not get it.
        let late = settings("do", json!({"name": "flip", "camera": "0000004e"})).unwrap_err();
        assert!(late.text.contains("Camera changed"), "{}", late.text);
        let own = settings("do", json!({"name": "flip", "camera": "00000050"})).unwrap_err();
        assert!(own.text.contains("live video"), "{}", own.text);
        app.command("/api/cameras/select", &json!({"id": 78}))
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(dir.join("config.json")).unwrap()).unwrap()
                ["server"],
            "v380"
        );
        // The camera saved here is untouched, and comes back.
        app.command("/api/server", &json!({"to": "local"})).unwrap();
        assert!(
            crate::cloud::forced().is_none()
                && get("/api/status")["camera"] == json!({"id": "main", "name": "Door"})
        );
        // Not reached here, with V380 as the way around and its video still connecting: the same settings.
        assert!(app.camera_settings("read", &json!({})).is_err());
        app.cloud.choose(Some(80)).unwrap();
        app.command("/api/v380/on", &json!({"on": true})).unwrap();
        assert!(!app.cloud.active() && crate::cloud::ready().is_some());
        assert_eq!(
            app.camera_settings("read", &json!({})).unwrap()["older"],
            true
        );
        app.cloud.choose(Some(77)).unwrap();
        // Signing out of V380 ends its use.
        app.command("/api/server", &json!({"to": "v380"})).unwrap();
        app.command("/api/v380/sign-out", &json!({})).unwrap();
        assert!(crate::cloud::forced().is_none() && get("/api/status")["server"] == "local");
        app.close();
        let _ = fs::remove_dir_all(dir);
    }
    #[test]
    fn deleted_positions_stay_hidden() {
        let dir = std::env::temp_dir().join(format!("v380viewer-deleted-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mark = |n: u64| dir.join(format!("main_{n}.deleted"));
        let after = |list: Value| {
            let mut p = json!({"pos_mark_cnt": 9, "pos_mark_details": list});
            hide_deleted(&mut p, mark);
            p
        };
        fs::write(mark(1), "").unwrap();
        assert_eq!(
            after(json!([0, 1])),
            json!({"pos_mark_cnt": 1, "pos_mark_details": [0]})
        );
        assert!(mark(1).exists());
        after(json!([0])); // the camera let go of it, so a new one there counts
        assert_eq!(after(json!([0, 1]))["pos_mark_cnt"], 2);
        let mut odd = json!({});
        hide_deleted(&mut odd, mark);
        fs::remove_dir_all(dir).unwrap();
    }
}
