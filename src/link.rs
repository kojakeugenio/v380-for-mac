//! Reaching the camera from another network, through the v380 Viewer that is open on the home PC.
//!
//! The two devices are paired once with a code. After that they find each other by public key and every byte
//! between them is encrypted end to end (QUIC, by iroh). When no direct path can be made, a public relay passes
//! the encrypted data on. Nothing here contacts any server until the user turns it on or pairs a device.
use crate::util::*;
use iroh::endpoint::{presets, Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::time::timeout;

const PROTOCOL: &[u8] = b"v380viewer/link/1";
const CODE_LIFE: Duration = Duration::from_secs(600);
/// How long a camera on this network gets to answer before the home PC is asked as well.
const HEAD_START: Duration = Duration::from_millis(1200);
const ANSWER: Duration = Duration::from_secs(10);

/// What the home PC lets its paired devices reach, and what it tells a newly paired one.
pub trait Home: Send + Sync {
    fn allows(&self, host: &str, port: u16) -> bool;
    fn camera(&self) -> Value;
}

struct Code {
    secret: [u8; 10],
    made: Instant,
    tries: u8,
}
#[derive(Default)]
struct State {
    saved: Value,
    endpoint: Option<Endpoint>,
    conn: Option<Connection>,
    guests: Vec<Connection>,
    code: Option<Code>,
    /// When the camera was last reached through the home PC.
    away: Option<Instant>,
    trouble: String,
}
pub struct Link {
    file: PathBuf,
    state: Mutex<State>,
    home: OnceLock<Arc<dyn Home>>,
    opening: tokio::sync::Mutex<()>,
    local: bool,
    /// The user picked the home PC, so this network is not tried.
    only_home: AtomicBool,
}

static LINK: OnceLock<Arc<Link>> = OnceLock::new();
fn runtime() -> &'static Runtime {
    static R: OnceLock<Runtime> = OnceLock::new();
    R.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("background tasks")
    })
}
/// The link kept in this folder. One per process: the first folder wins.
pub fn open(dir: &Path) -> Arc<Link> {
    LINK.get_or_init(|| Link::load(dir, false)).clone()
}

/// For checks in debug builds only: act as if the camera is on another network ("1"), and only a relay works ("relay").
fn pretend() -> Option<String> {
    if cfg!(debug_assertions) {
        std::env::var("V380VIEWER_AWAY").ok()
    } else {
        None
    }
}
fn nearby(host: &str, port: u16, seconds: u64) -> std::io::Result<TcpStream> {
    if pretend().is_some() {
        return Err(std::io::ErrorKind::HostUnreachable.into());
    }
    crate::util::connect(host, port, seconds)
}

/// Connect to the camera: directly, or through the home PC when this device is somewhere else.
pub fn connect(host: &str, port: u16, seconds: u64) -> std::io::Result<TcpStream> {
    match LINK.get() {
        Some(l) => l.connect(host, port, seconds),
        None => crate::util::connect(host, port, seconds),
    }
}
/// Whether the camera answers on this network, or, when `home` is set, through the home PC.
pub fn near(host: &str, port: u16, home: bool) -> bool {
    if home {
        connect(host, port, 3).is_ok()
    } else {
        nearby(host, port, 3).is_ok()
    }
}
/// A quick look, on this network only.
pub fn here(host: &str, port: u16) -> bool {
    nearby(host, port, 1).is_ok()
}
/// Why the camera could not be reached.
pub fn reason(usual: &str) -> String {
    LINK.get()
        .map(|l| l.state().trouble.clone())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| usual.into())
}

const LETTERS: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
fn base32(data: &[u8]) -> String {
    let (mut out, mut hold, mut bits) = (String::new(), 0u32, 0);
    for b in data {
        hold = hold << 8 | *b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(LETTERS[(hold >> bits & 31) as usize] as char)
        }
        hold &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(LETTERS[(hold << (5 - bits) & 31) as usize] as char)
    }
    out
}
fn unbase32(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut hold, mut bits) = (vec![], 0u32, 0);
    for c in text.bytes() {
        hold = hold << 5 | LETTERS.iter().position(|l| *l == c.to_ascii_uppercase())? as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((hold >> bits) as u8)
        }
        hold &= (1 << bits) - 1;
    }
    Some(out)
}
/// The PC's public key, a one-time secret, and two bytes that catch typing mistakes.
fn write_code(id: &EndpointId, secret: &[u8; 10]) -> String {
    let mut data = [id.as_bytes().as_slice(), secret].concat();
    let check = Sha256::digest(&data);
    data.extend(&check[..2]);
    base32(&data)
}
fn read_code(text: &str) -> Res<(EndpointId, [u8; 10])> {
    let wrong = || bad("That pairing code is not complete. Copy it again from your home PC.");
    let text = text.trim();
    let at = text.to_ascii_lowercase().find("pair/").map_or(0, |i| i + 5);
    let clean: String = text
        .get(at..)
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let data = unbase32(&clean)
        .filter(|d| d.len() == 44 && Sha256::digest(&d[..42])[..2] == d[42..])
        .ok_or_else(wrong)?;
    let id = EndpointId::from_bytes(data[..32].try_into().unwrap()).map_err(|_| wrong())?;
    Ok((id, data[32..42].try_into().unwrap()))
}
fn tidy(name: &str) -> String {
    let n: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    if n.trim().is_empty() {
        "Unnamed device".into()
    } else {
        n.trim().into()
    }
}
#[cfg(not(target_os = "macos"))]
pub fn device_name() -> String {
    tidy(&std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Phone".into()))
}
/// The name the user gave this Mac, as other devices on the network see it.
#[cfg(target_os = "macos")]
pub fn device_name() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        let said = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .output()
            .ok();
        let name = said
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|n| !n.is_empty());
        tidy(&name.unwrap_or_else(|| "Mac".into()))
    })
    .clone()
}

async fn send(to: &mut SendStream, message: &Value) -> Res<()> {
    let data = message.to_string().into_bytes();
    let failed = |_| other("The home PC went away.");
    to.write_all(&(data.len() as u16).to_be_bytes())
        .await
        .map_err(failed)?;
    to.write_all(&data).await.map_err(failed)
}
async fn receive(from: &mut RecvStream) -> Res<Value> {
    let failed = |_| other("The home PC did not answer.");
    let mut size = [0; 2];
    from.read_exact(&mut size).await.map_err(failed)?;
    let mut data = vec![0; u16::from_be_bytes(size) as usize];
    from.read_exact(&mut data).await.map_err(failed)?;
    serde_json::from_slice(&data).map_err(|_| other("The home PC sent a damaged answer."))
}
/// Pass data both ways until both sides are done, or either breaks.
async fn carry(sock: tokio::net::TcpStream, mut to: SendStream, mut from: RecvStream) {
    let (mut read, mut write) = sock.into_split();
    let up = async {
        let r = tokio::io::copy(&mut read, &mut to).await;
        let _ = to.finish();
        r.map(|_| ())
    };
    let down = async {
        let r = tokio::io::copy(&mut from, &mut write).await;
        let _ = tokio::io::AsyncWriteExt::shutdown(&mut write).await;
        r.map(|_| ())
    };
    // The camera or the viewer closing its side ends the whole thing: none of these protocols half-close.
    tokio::select! { _ = up => {} _ = down => {} }
}

impl Link {
    fn load(dir: &Path, local: bool) -> Arc<Link> {
        let file = dir.join("link.json");
        let saved: Value = std::fs::read(&file)
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({"host": false, "devices": [], "home": null}));
        Arc::new(Link {
            file,
            state: Mutex::new(State {
                saved,
                ..Default::default()
            }),
            home: OnceLock::new(),
            opening: Default::default(),
            local,
            only_home: false.into(),
        })
    }
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn save(&self, saved: &Value) -> Res<()> {
        let failed = |_| other("The pairing could not be saved.");
        let new = self.file.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec_pretty(saved).unwrap()).map_err(failed)?;
        std::fs::rename(&new, &self.file).map_err(failed)
    }
    fn change(&self, f: impl FnOnce(&mut Value)) -> Res<()> {
        let mut s = self.state();
        let mut new = s.saved.clone();
        f(&mut new);
        self.save(&new)?;
        s.saved = new;
        Ok(())
    }
    /// This device's own key, made the first time it is needed.
    fn key(&self) -> Res<SecretKey> {
        let saved = |s: &State| {
            s.saved["key"]
                .as_str()
                .and_then(unb64)
                .and_then(|k| <[u8; 32]>::try_from(k).ok())
        };
        if let Some(k) = saved(&self.state()) {
            return Ok(SecretKey::from_bytes(&k));
        }
        let fresh = random::<32>();
        self.change(|v| v["key"] = json!(b64(&fresh)))?;
        Ok(SecretKey::from_bytes(&fresh))
    }
    async fn endpoint(self: &Arc<Self>) -> Res<Endpoint> {
        let _one = self.opening.lock().await;
        if let Some(e) = self.state().endpoint.clone().filter(|e| !e.is_closed()) {
            return Ok(e);
        }
        let builder = if self.local {
            Endpoint::builder(presets::Minimal)
        } else {
            Endpoint::builder(presets::N0)
        };
        let builder = if pretend().as_deref() == Some("relay") {
            builder.clear_ip_transports()
        } else {
            builder
        };
        let e = builder
            .secret_key(self.key()?)
            .alpns(vec![PROTOCOL.to_vec()])
            .bind()
            .await
            .map_err(|_| other("The link to other networks could not start."))?;
        self.state().endpoint = Some(e.clone());
        Ok(e)
    }

    // ------------------------------------------------------ home PC ---
    /// Set what may be reached, and start listening if the user turned this on.
    pub fn host(self: &Arc<Self>, home: Arc<dyn Home>) {
        let _ = self.home.set(home);
        if self.state().saved["host"] == true {
            self.listen()
        }
    }
    fn listen(self: &Arc<Self>) {
        let me = self.clone();
        runtime().spawn(async move {
            // The network may not be up yet when the PC has just started.
            let e = loop {
                if me.state().saved["host"] != true {
                    return;
                }
                match me.endpoint().await {
                    Ok(e) => break e,
                    Err(_) => tokio::time::sleep(Duration::from_secs(10)).await,
                }
            };
            while let Some(incoming) = e.accept().await {
                let me = me.clone();
                tokio::spawn(async move {
                    if let Ok(Ok(conn)) = timeout(ANSWER, async { incoming.await }).await {
                        me.guest(conn).await
                    }
                });
            }
        });
    }
    pub fn set_host(self: &Arc<Self>, on: bool) -> Res<()> {
        if self.home.get().is_none() {
            return Err(bad("Only the Windows or Mac app can do this."));
        }
        let was = self.state().saved["host"] == true;
        self.change(|v| v["host"] = json!(on))?;
        if on && !was {
            self.listen()
        }
        if !on {
            self.state().code = None;
            self.rest()
        }
        Ok(())
    }
    /// A new pairing code, good for one device and ten minutes.
    pub fn new_code(self: &Arc<Self>) -> Res<String> {
        self.set_host(true)?;
        let secret = random();
        let id = self.key()?.public();
        // Show the code once this PC can be found from other networks.
        if !self.local {
            runtime().block_on(async { timeout(Duration::from_secs(12), self.endpoint().await?.online()).await
                .map_err(|_| other("This PC cannot be reached from other networks right now. Check its internet connection.")) })?;
        }
        self.state().code = Some(Code {
            secret,
            made: Instant::now(),
            tries: 0,
        });
        Ok(write_code(&id, &secret))
    }
    pub fn remove(&self, id: &str) -> Res<()> {
        self.change(|v| {
            if let Some(d) = v["devices"].as_array_mut() {
                d.retain(|d| d["id"] != id)
            }
        })?;
        self.state().guests.retain(|c| {
            let gone = c.remote_id().to_string() == id;
            if gone {
                c.close(1u32.into(), b"removed")
            }
            !gone
        });
        Ok(())
    }
    fn knows(&self, id: &str) -> bool {
        let s = self.state();
        s.saved["host"] == true
            && s.saved["devices"]
                .as_array()
                .is_some_and(|d| d.iter().any(|d| d["id"] == id))
    }
    fn pairing(&self) -> bool {
        self.state()
            .code
            .as_ref()
            .is_some_and(|c| c.made.elapsed() < CODE_LIFE)
    }
    async fn guest(self: Arc<Self>, conn: Connection) {
        let id = conn.remote_id().to_string();
        if !self.knows(&id) && !self.pairing() {
            return conn.close(2u32.into(), b"not paired");
        }
        {
            let mut s = self.state();
            s.guests.retain(|c| c.close_reason().is_none());
            // A stranger can only be here while a code is showing; don't let them pile up.
            if s.guests.len() >= 32 {
                return conn.close(3u32.into(), b"busy");
            }
            s.guests.push(conn.clone());
        }
        // Checked again in case the device was removed while it was coming in.
        while let Ok((to, from)) = conn.accept_bi().await {
            tokio::spawn(self.clone().serve(id.clone(), to, from));
        }
    }
    async fn serve(self: Arc<Self>, id: String, mut to: SendStream, mut from: RecvStream) {
        let Ok(Ok(ask)) = timeout(ANSWER, receive(&mut from)).await else {
            return;
        };
        if let Some(secret) = ask["pair"].as_str() {
            let answer = match self.admit(&id, secret, ask["name"].as_str().unwrap_or("")) {
                Ok(()) => {
                    json!({"ok": true, "name": device_name(), "camera": self.home.get().map(|h| h.camera())})
                }
                Err(e) => json!({"error": e.text}),
            };
            let _ = send(&mut to, &answer).await;
            let _ = to.finish();
            let _ = timeout(ANSWER, to.stopped()).await;
            return;
        }
        let refuse = |text: &str| json!({"error": text});
        let host = ask["host"].as_str().unwrap_or("").to_string();
        let port = ask["port"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .unwrap_or(0);
        let answer = if !self.knows(&id) {
            Err(refuse(
                "This device is no longer paired with your home PC. Pair it again.",
            ))
        } else if !self.home.get().is_some_and(|h| h.allows(&host, port)) {
            Err(refuse(
                "Your home PC does not have this camera. Add it there first.",
            ))
        } else {
            match timeout(
                Duration::from_secs(6),
                tokio::net::TcpStream::connect((host.as_str(), port)),
            )
            .await
            {
                Ok(Ok(s)) => Ok(s),
                _ => Err(refuse(
                    "Your home PC cannot reach the camera. Check that the camera is on.",
                )),
            }
        };
        match answer {
            Ok(sock) => {
                let _ = sock.set_nodelay(true);
                if send(&mut to, &json!({"ok": true})).await.is_ok() {
                    carry(sock, to, from).await
                }
            }
            Err(e) => {
                let _ = send(&mut to, &e).await;
                let _ = to.finish();
                let _ = timeout(ANSWER, to.stopped()).await;
            }
        }
    }
    fn admit(&self, id: &str, secret: &str, name: &str) -> Res<()> {
        let wrong = || bad("That code is no longer valid. Make a new one on your home PC.");
        let given = unbase32(secret).unwrap_or_default();
        {
            let mut s = self.state();
            let code = s
                .code
                .as_mut()
                .filter(|c| c.made.elapsed() < CODE_LIFE && c.tries < 5)
                .ok_or_else(wrong)?;
            code.tries += 1;
            if Sha256::digest(&given) != Sha256::digest(code.secret) {
                return Err(wrong());
            }
            s.code = None;
        }
        self.change(|v| {
            if !v["devices"].is_array() {
                v["devices"] = json!([])
            }
            let d = v["devices"].as_array_mut().unwrap();
            d.retain(|d| d["id"] != id);
            d.push(json!({"id": id, "name": tidy(name)}));
        })
    }

    // -------------------------------------------- phone or laptop ---
    /// Pair with a home PC. Returns the camera it is using.
    pub fn join(self: &Arc<Self>, code: &str, name: &str) -> Res<Value> {
        let (id, secret) = read_code(code)?;
        if self.key()?.public() == id {
            return Err(bad("This code is for your phone. Enter it there."));
        }
        self.join_at(id.into(), &secret, name)
    }
    fn join_at(self: &Arc<Self>, at: EndpointAddr, secret: &[u8; 10], name: &str) -> Res<Value> {
        let id = at.id;
        let (answer, conn) = runtime().block_on(async {
            let e = self.endpoint().await?;
            // A PC that has only just turned this on may need a few seconds before it can be found.
            let find = async { loop {
                if let Ok(c) = e.connect(at.clone(), PROTOCOL).await { break c }
                tokio::time::sleep(Duration::from_secs(1)).await;
            } };
            let conn = timeout(Duration::from_secs(25), find).await.ok()
                .ok_or_else(|| other("Your home PC did not answer. Check that v380 Viewer is open there and both devices are online."))?;
            let ask = async {
                let (mut to, mut from) = conn.open_bi().await.map_err(|_| other("The home PC went away."))?;
                send(&mut to, &json!({"pair": base32(secret), "name": tidy(name)})).await?;
                receive(&mut from).await
            };
            // The PC hangs up at once when it shows no code.
            let answer = timeout(ANSWER, ask).await.ok().and_then(Result::ok).ok_or_else(|| bad("That code is no longer valid. Make a new one on your home PC."))?;
            Ok::<_, Fail>((answer, conn))
        })?;
        if let Some(e) = answer["error"].as_str() {
            return Err(bad(e));
        }
        self.change(|v| {
            v["home"] =
                json!({"id": id.to_string(), "name": tidy(answer["name"].as_str().unwrap_or(""))})
        })?;
        let mut s = self.state();
        s.conn = Some(conn);
        s.trouble.clear();
        Ok(answer["camera"].clone())
    }
    pub fn leave(&self) -> Res<()> {
        self.change(|v| v["home"] = Value::Null)?;
        self.reset();
        Ok(())
    }
    pub fn paired(&self) -> bool {
        self.home_id().is_some()
    }
    pub fn set_only_home(&self, on: bool) {
        self.only_home.store(on, Ordering::Relaxed)
    }
    fn home_id(&self) -> Option<EndpointId> {
        self.state().saved["home"]["id"].as_str()?.parse().ok()
    }
    /// Forget which way worked last, so the next connection looks at this network first.
    pub fn reset(&self) {
        let conn = {
            let mut s = self.state();
            s.away = None;
            s.trouble.clear();
            s.conn.take()
        };
        if let Some(c) = conn {
            c.close(0u32.into(), b"done")
        }
    }
    /// Stop using the network until it is needed again.
    pub fn rest(&self) {
        self.reset();
        let (e, guests) = {
            let mut s = self.state();
            (s.endpoint.take(), std::mem::take(&mut s.guests))
        };
        for g in guests {
            g.close(0u32.into(), b"closed")
        }
        if let Some(e) = e {
            runtime().spawn(async move { e.close().await });
        }
    }
    async fn home_line(self: &Arc<Self>, id: EndpointId) -> Res<Connection> {
        let alive = || {
            self.state()
                .conn
                .clone()
                .filter(|c| c.close_reason().is_none())
        };
        if let Some(c) = alive() {
            return Ok(c);
        }
        let e = self.endpoint().await?;
        let _one = self.opening.lock().await;
        if let Some(c) = alive() {
            return Ok(c);
        }
        let c = timeout(Duration::from_secs(20), e.connect(EndpointAddr::new(id), PROTOCOL)).await.ok().and_then(Result::ok)
            .ok_or_else(|| other("Your home PC cannot be reached. Check that it is on, online and has v380 Viewer open."))?;
        self.state().conn = Some(c.clone());
        Ok(c)
    }
    async fn ask_home(
        self: &Arc<Self>,
        id: EndpointId,
        host: &str,
        port: u16,
    ) -> Res<(SendStream, RecvStream)> {
        let mut last = other("Your home PC did not answer.");
        for _ in 0..2 {
            let conn = self.home_line(id).await?;
            let ask = async {
                let (mut to, mut from) = conn
                    .open_bi()
                    .await
                    .map_err(|_| other("Your home PC went away."))?;
                send(&mut to, &json!({"host": host, "port": port})).await?;
                let answer = receive(&mut from).await?;
                Ok::<_, Fail>((to, from, answer))
            };
            match timeout(ANSWER, ask).await {
                Ok(Ok((to, from, answer))) => {
                    return match answer["error"].as_str() {
                        Some(e) => Err(other(e)),
                        None => Ok((to, from)),
                    }
                }
                Ok(Err(e)) => last = e,
                Err(_) => {}
            }
            // The phone may have changed networks since: start again with a fresh connection.
            if conn
                .close_reason()
                .is_some_and(|r| r.to_string().contains("not paired"))
            {
                last = other("This device is no longer paired with your home PC. Pair it again.");
            }
            conn.close(0u32.into(), b"stale");
            self.state().conn = None;
        }
        Err(last)
    }
    /// An ordinary local socket whose other end is the camera at home.
    fn through_home(
        self: &Arc<Self>,
        id: EndpointId,
        host: &str,
        port: u16,
        seconds: u64,
    ) -> Res<TcpStream> {
        let (to, from) = runtime().block_on(self.ask_home(id, host, port))?;
        let make = || -> std::io::Result<(TcpStream, tokio::net::TcpStream)> {
            let door = TcpListener::bind(("127.0.0.1", 0))?;
            let mine = TcpStream::connect(door.local_addr()?)?;
            let other = loop {
                let (s, from) = door.accept()?;
                if from == mine.local_addr()? {
                    break s;
                } // not another app that got in first
            };
            let limit = Some(Duration::from_secs(seconds.max(8)));
            mine.set_nodelay(true)?;
            mine.set_read_timeout(limit)?;
            mine.set_write_timeout(limit)?;
            other.set_nodelay(true)?;
            other.set_nonblocking(true)?;
            let _inside = runtime().enter();
            Ok((mine, tokio::net::TcpStream::from_std(other)?))
        };
        let (mine, other_end) = make()?;
        runtime().spawn(carry(other_end, to, from));
        Ok(mine)
    }
    fn connect(
        self: &Arc<Self>,
        host: &str,
        port: u16,
        seconds: u64,
    ) -> std::io::Result<TcpStream> {
        let here = host.parse::<IpAddr>().is_ok_and(|a| a.is_loopback());
        let Some(id) = self.home_id().filter(|_| !here) else {
            return nearby(host, port, seconds);
        };
        let failed = |e: Fail| {
            self.state().trouble = e.text.clone();
            std::io::Error::other(e.text)
        };
        let away = |s: TcpStream| {
            let mut st = self.state();
            st.away = Some(Instant::now());
            st.trouble.clear();
            s
        };
        if self.only_home.load(Ordering::Relaxed) {
            return self
                .through_home(id, host, port, seconds)
                .map(away)
                .map_err(failed);
        }
        if self
            .state()
            .away
            .is_some_and(|a| a.elapsed().as_secs() < 60)
        {
            let why = match self.through_home(id, host, port, seconds) {
                Ok(s) => return Ok(away(s)),
                Err(e) => e,
            };
            self.state().away = None;
            return match nearby(host, port, seconds) {
                Ok(s) => {
                    self.state().trouble.clear();
                    Ok(s)
                }
                Err(_) => Err(failed(why)),
            };
        }
        let (done, results) = mpsc::channel();
        let (d, h) = (done.clone(), host.to_string());
        std::thread::spawn(move || {
            let _ = d.send(nearby(&h, port, seconds).map_err(|_| None));
        });
        let near = |s: TcpStream| {
            let mut st = self.state();
            st.away = None;
            st.trouble.clear();
            s
        };
        let mut waiting = 1;
        match results.recv_timeout(HEAD_START) {
            Ok(Ok(s)) => return Ok(near(s)),
            Ok(Err(_)) => waiting = 0,
            Err(_) => {}
        }
        let (me, h) = (self.clone(), host.to_string());
        std::thread::spawn(move || {
            let _ = done.send(me.through_home(id, &h, port, seconds).map_err(Some));
        });
        waiting += 1;
        let mut why = None;
        while waiting > 0 {
            waiting -= 1;
            match results.recv() {
                // Only the bridge makes sockets to this same device.
                Ok(Ok(s)) => {
                    return Ok(if s.peer_addr().is_ok_and(|a| a.ip().is_loopback()) {
                        away(s)
                    } else {
                        near(s)
                    })
                }
                Ok(Err(e)) => why = e.or(why),
                Err(_) => break,
            }
        }
        Err(failed(
            why.unwrap_or_else(|| other("Cannot reach the camera.")),
        ))
    }

    /// For the interface.
    pub fn status(&self) -> Value {
        let s = self.state();
        let here = |id: &str| {
            s.guests
                .iter()
                .any(|c| c.close_reason().is_none() && c.remote_id().to_string() == id)
        };
        let devices: Vec<Value> = s.saved["devices"].as_array().into_iter().flatten()
            .map(|d| json!({"id": d["id"], "name": d["name"], "connected": here(d["id"].as_str().unwrap_or(""))})).collect();
        json!({"can_host": self.home.get().is_some(), "host": s.saved["host"] == true, "devices": devices,
            "home": s.saved["home"]["name"], "waiting": s.code.as_ref().is_some_and(|c| c.made.elapsed() < CODE_LIFE)})
    }
    /// How the camera is being reached: "" on this network, or "direct" or "relay" through the home PC.
    pub fn route(&self) -> &'static str {
        let s = self.state();
        let Some(c) = s
            .conn
            .as_ref()
            .filter(|c| s.away.is_some() && c.close_reason().is_none())
        else {
            return "";
        };
        if c.paths().iter().any(|p| p.is_selected() && p.is_relay()) {
            "relay"
        } else {
            "direct"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    struct Test(u16);
    impl Home for Test {
        fn allows(&self, host: &str, port: u16) -> bool {
            host == "localhost" && port == self.0
        }
        fn camera(&self) -> Value {
            json!({"ip": "192.0.2.9"})
        }
    }
    #[test]
    fn codes() {
        let id = SecretKey::from_bytes(&[7; 32]).public();
        let code = write_code(&id, &[9; 10]);
        for text in [
            code.clone(),
            code.to_lowercase(),
            format!(" v380viewer://pair/{code}\n"),
            format!("{} {}", &code[..20], &code[20..]),
        ] {
            assert!(read_code(&text).is_ok_and(|c| c == (id, [9; 10])), "{text}");
        }
        let swapped = format!(
            "{}{}",
            if code.starts_with('A') { "B" } else { "A" },
            &code[1..]
        );
        for text in ["", "pair/", "é", &code[..70], &swapped] {
            assert!(read_code(text).is_err(), "{text}")
        }
    }
    #[test]
    fn pairs_and_carries() {
        let folder = |n: &str| {
            let d = std::env::temp_dir().join(format!("v380viewer-{n}-{}", hex(&random::<6>())));
            std::fs::create_dir_all(&d).unwrap();
            d
        };
        let (a, b) = (folder("pc"), folder("phone"));
        // A stand-in for the camera: sends back what it gets.
        let camera = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = camera.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in camera.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut w = s.try_clone().unwrap();
                    let _ = std::io::copy(&mut &s, &mut w);
                });
            }
        });
        let (pc, phone) = (Link::load(&a, true), Link::load(&b, true));
        pc.host(Arc::new(Test(port)));
        assert!(phone.new_code().is_err());
        assert!(
            pc.state().endpoint.is_none() && phone.state().endpoint.is_none(),
            "nothing starts by itself"
        );
        let (id, secret) = read_code(&pc.new_code().unwrap()).unwrap();
        let start = Instant::now();
        let place = loop {
            if let Some(e) = pc.state().endpoint.clone() {
                break e.bound_sockets()[0].port();
            }
            assert!(start.elapsed().as_secs() < 10);
            std::thread::sleep(Duration::from_millis(20));
        };
        let at = EndpointAddr::new(id).with_ip_addr(([127, 0, 0, 1], place).into());
        // Without the right code nothing gets in, and no camera is given out.
        assert!(phone.join_at(at.clone(), &[0; 10], "x").is_err());
        assert!(pc.status()["devices"].as_array().unwrap().is_empty());
        assert_eq!(
            phone.join_at(at.clone(), &secret, "My\nphone").unwrap()["ip"],
            "192.0.2.9"
        );
        assert_eq!(pc.status()["devices"][0]["name"], "Myphone");
        // A code works once.
        assert!(phone.join_at(at.clone(), &secret, "again").is_err());
        assert_eq!(phone.home_id(), Some(id));
        let line = |host: &str, port| phone.through_home(id, host, port, 5);
        // Reuse a live connection: with no address service in this test, the phone cannot look the PC up again.
        let fresh = runtime().block_on(async {
            phone
                .endpoint()
                .await
                .unwrap()
                .connect(at, PROTOCOL)
                .await
                .unwrap()
        });
        phone.state().conn = Some(fresh);
        let mut s = line("localhost", port).unwrap();
        let data: Vec<u8> = (0..300_000u32).map(|i| (i * 7) as u8).collect();
        let (mut w, sent) = (s.try_clone().unwrap(), data.clone());
        std::thread::spawn(move || w.write_all(&sent).unwrap());
        let mut back = vec![0; data.len()];
        s.read_exact(&mut back).unwrap();
        assert!(back == data);
        // With the home PC picked as the server, a camera that answers right here is not asked directly.
        assert!(phone.connect("localhost.", port, 5).is_ok());
        phone.set_only_home(true);
        assert!(phone
            .connect("localhost.", port, 5)
            .unwrap_err()
            .to_string()
            .contains("does not have this camera"));
        phone.set_only_home(false);
        // Only the cameras: nothing else on the home network.
        assert!(line("localhost", port ^ 1)
            .unwrap_err()
            .text
            .contains("does not have this camera"));
        assert!(line("192.168.1.1", 80).is_err());
        // Removing the device cuts it off at once.
        pc.remove(&phone.key().unwrap().public().to_string())
            .unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert!(matches!(s.read(&mut [0; 1]), Ok(0) | Err(_)));
        assert!(!pc.knows(&phone.key().unwrap().public().to_string()));
        // The pairing is kept for the next start.
        assert_eq!(Link::load(&b, true).home_id(), Some(id));
        phone.leave().unwrap();
        assert_eq!(phone.home_id(), None);
        pc.set_host(false).unwrap();
        for d in [a, b] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
