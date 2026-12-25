//! Reaching the camera through V380's own servers, the way the V380 app does.
//!
//! Off until the user signs in to V380 here, and used only when the camera answers neither on this network nor
//! through the home PC. V380's servers introduce the camera and pass the data on. The data is encrypted with a key
//! agreed between this device and the camera, but the camera's half of it comes from V380's own list, so V380 has
//! to be trusted not to have swapped it. Two steps have no HTTPS on V380's side: they show the access token.
use crate::util::*;
use crate::v380::{Key, Line, Peer, Steer};
use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use md5::Digest;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use x25519_dalek::{PublicKey, StaticSecret};

/// What a connection is for. V380's servers want to know.
pub const LIVE: u8 = 2;
pub const SETTINGS: u8 = 6;
const EXCHANGE: u32 = 0x30102;
const FINE: i64 = 1000;
/// The camera has a new public key since the list was read.
const KEY_CHANGED: i64 = 1103;
const NO_CAMERAS: i64 = 10007;
const NOBODY: &str =
    "There are no cameras on that V380 account. Add your camera to it in the V380 app first.";
const TURNED_DOWN: &str = "V380 did not accept that account and password";
/// The access token no longer counts: on the connection servers, and on the account server.
const ENDED: i64 = 1009;
const ENDED_LIST: i64 = 401;
const ENDED_TEXT: &str = "V380 ended this sign-in, which happens when the account signs in on another device. Sign in to V380 again.";
/// How long to leave V380's servers alone after they could not help, unless the user asks again.
/// How long to wait before signing in by itself again. Two devices on one account would otherwise keep signing each other out.
const SIGN_IN_PAUSE: Duration = Duration::from_secs(300);
/// From here on, V380 reaches cameras as v380 Viewer does, by the numbers its own app uses.
const NEW_PLATFORM: u64 = 2;
const NEWEST: u64 = 5;
const PAUSE: Duration = Duration::from_secs(60);
const AGREEMENT_LIFE: Duration = Duration::from_secs(300);

#[derive(Clone)]
pub(crate) struct Place {
    pub host: String,
    pub port: u16,
    pub https: bool,
}
#[derive(Clone)]
struct Servers {
    account: Place,
    exchange: Place,
    dispatch: Place,
    old: crate::old::Servers,
    anywhere: bool,
}
impl Servers {
    fn real() -> Servers {
        let place = |host: &str, port, https| Place {
            host: host.into(),
            port,
            https,
        };
        // For checks in debug builds only: pretend servers on this device.
        if let Some(port) = std::env::var("V380VIEWER_V380")
            .ok()
            .filter(|_| cfg!(debug_assertions))
            .and_then(|p| p.parse().ok())
        {
            return Servers::pretend(port);
        }
        Servers {
            account: place("mapi.av380.net", 443, true),
            exchange: place("secret.av380.net", 80, false),
            dispatch: place("dispatch.av380.net", 8001, false),
            old: crate::old::Servers::real(),
            anywhere: false,
        }
    }
    fn pretend(port: u16) -> Servers {
        let here = Place {
            host: "127.0.0.1".into(),
            port,
            https: false,
        };
        Servers {
            account: here.clone(),
            exchange: here.clone(),
            dispatch: here,
            old: crate::old::Servers::pretend(port),
            anywhere: true,
        }
    }
}

/// A connection for video. The first cameras speak another language than all later ones.
pub enum Way {
    New(Line),
    Old(crate::old::Line),
}
impl Way {
    pub fn play(
        self,
        quality: u8,
        stop: &AtomicBool,
        sink: &mut dyn crate::rtsp::Sink,
        steer: &Steer,
    ) -> Res<()> {
        match self {
            Way::New(line) => crate::v380::play(line, quality, stop, sink, steer),
            Way::Old(line) => line.play(quality, stop, sink, steer),
        }
    }
}
/// What only later cameras can do from away.
pub(crate) const TOO_OLD: &str = "This is an older V380 camera. Speak and Alarm are not available for it in v380 Viewer.";

struct Agreement {
    device: u64,
    key: Key,
    sid: u8,
    made: Instant,
}
#[derive(Default)]
struct State {
    saved: Value,
    camera: String,
    agreement: Option<Agreement>,
    failed: Option<(Instant, Fail)>,
    /// V380 ended the sign-in. When signing in again by itself was last tried, and whether the saved login was turned down.
    ended: bool,
    tried: Option<Instant>,
    turned_down: bool,
}
pub struct Cloud {
    file: PathBuf,
    state: Mutex<State>,
    one: Mutex<()>,
    active: AtomicBool,
    servers: Servers,
    pub steer: Steer,
    signing: Mutex<()>,
    pub(crate) replay: crate::replay::Replay,
    pub(crate) videos: PathBuf,
    /// The server the user picked: V380 and nothing else, or anything but V380.
    always: AtomicBool,
    never: AtomicBool,
}

static CLOUD: OnceLock<Arc<Cloud>> = OnceLock::new();
/// The sign-in kept in this folder. One per process: the first folder wins.
pub fn open(dir: &Path) -> Arc<Cloud> {
    CLOUD
        .get_or_init(|| Arc::new(Cloud::load(dir, Servers::real())))
        .clone()
}
/// The route, if the user turned it on for the camera in use.
pub fn ready() -> Option<Arc<Cloud>> {
    CLOUD.get().filter(|c| c.ready()).cloned()
}

pub fn any() -> Option<Arc<Cloud>> {
    CLOUD.get().cloned()
}
/// Only V380's servers may be used, because the user picked them.
pub fn forced() -> Option<Arc<Cloud>> {
    CLOUD.get().filter(|c| c.forced()).cloned()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub(crate) fn md5(text: impl AsRef<[u8]>) -> [u8; 16] {
    md5::Md5::digest(text.as_ref()).into()
}
pub(crate) fn unclear() -> Fail {
    other("V380's servers gave an answer v380 Viewer does not understand.")
}

/// One JSON question over HTTP or HTTPS. Never follows a redirect: the login goes to the named server or nowhere.
fn post(to: &Place, path: &str, body: &str, signature: Option<&str>) -> Res<Value> {
    let extra = signature
        .map(|s| format!("Signature: {s}\r\n"))
        .unwrap_or_default();
    let ask = format!("POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}",
        to.host, body.len());
    serde_json::from_slice(&web(to, &ask, 1 << 20)?).map_err(|_| unclear())
}
pub(crate) fn get(to: &Place, path: &str, most: usize) -> Res<Vec<u8>> {
    if path.contains(|c: char| c.is_control() || c == ' ') {
        return Err(unclear());
    }
    web(
        to,
        &format!(
            "GET {path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
            to.host, to.port
        ),
        most,
    )
}
fn web(to: &Place, ask: &str, most: usize) -> Res<Vec<u8>> {
    let away = |_| {
        Fail::new(
            Kind::Unavailable,
            "V380's servers cannot be reached. Check this device's internet connection.",
        )
    };
    let mut sock = connect(&to.host, to.port, 10).map_err(away)?;
    fn talk(s: &mut (impl Read + Write), ask: &str, most: usize) -> std::io::Result<Vec<u8>> {
        s.write_all(ask.as_bytes())?;
        s.flush()?;
        let (mut out, mut part) = (vec![], vec![0; 1 << 16]);
        loop {
            // Many servers drop a TLS connection without saying goodbye, so the answer's own length decides.
            match s.read(&mut part) {
                Ok(0) => break,
                Ok(n) => out.extend(&part[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    if answer(&out).is_some() {
                        break;
                    } else {
                        return Err(e);
                    }
                }
            }
            if answer(&out).is_some() {
                break;
            }
            if out.len() > most {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
        }
        Ok(out)
    }
    let data = if to.https {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.into(),
        };
        #[allow(deprecated)] // the same provider the home PC link uses
        let setup = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .map_err(|_| unclear())?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let name =
            rustls::pki_types::ServerName::try_from(to.host.clone()).map_err(|_| unclear())?;
        let mut line =
            rustls::ClientConnection::new(Arc::new(setup), name).map_err(|_| unclear())?;
        talk(&mut rustls::Stream::new(&mut line, &mut sock), ask, most)
    } else {
        talk(&mut sock, ask, most)
    }
    .map_err(away)?;
    match answer(&data) {
        Some((200, body)) => Ok(body),
        Some((status, _)) => Err(other(format!(
            "V380's servers refused the request (HTTP {status})."
        ))),
        None => Err(unclear()),
    }
}
/// The status and body, once all of it has arrived.
fn answer(data: &[u8]) -> Option<(u16, Vec<u8>)> {
    let cut = data.windows(4).position(|w| w == b"\r\n\r\n")?;
    let (head, body) = (
        std::str::from_utf8(&data[..cut]).ok()?.to_ascii_lowercase(),
        &data[cut + 4..],
    );
    let status = head.split(' ').nth(1)?.parse().ok()?;
    let field = |name: &str| {
        head.lines()
            .skip(1)
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.trim())
    };
    if field("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
        let (mut out, mut rest) = (vec![], body);
        loop {
            let end = rest.windows(2).position(|w| w == b"\r\n")?;
            let size = usize::from_str_radix(
                std::str::from_utf8(&rest[..end])
                    .ok()?
                    .split(';')
                    .next()?
                    .trim(),
                16,
            )
            .ok()?;
            if size == 0 {
                return Some((status, out));
            }
            let from = end + 2;
            out.extend(rest.get(from..from.checked_add(size)?)?);
            rest = rest.get(from + size + 2..)?;
        }
    }
    let size: usize = field("content-length")?.parse().ok()?;
    Some((status, body.get(..size)?.to_vec()))
}
/// V380's password wrapping. The key is fixed and public, so HTTPS is what protects it.
fn wrap(password: &str) -> String {
    let aes = aes::Aes128::new(GenericArray::from_slice(b"1234567890123456"));
    let pad = 16 - password.len() % 16;
    let mut data = password.as_bytes().to_vec();
    data.resize(data.len() + pad, pad as u8);
    for block in data.chunks_exact_mut(16) {
        aes.encrypt_block(GenericArray::from_mut_slice(block))
    }
    hex(&data)
}
/// The login saved on this device.
fn login(saved: &Value) -> Option<(String, String)> {
    serde_json::from_slice(&crate::vault::open(&unb64(saved["login"].as_str()?)?)?).ok()
}
/// "ab•••@example.com": enough to tell which account this is.
fn masked(user: &str) -> String {
    let (name, rest) = user.find('@').map_or((user, ""), |i| user.split_at(i));
    format!("{}•••{rest}", name.chars().take(2).collect::<String>())
}

impl Cloud {
    fn load(dir: &Path, servers: Servers) -> Cloud {
        let file = dir.join("v380.json");
        let saved = std::fs::read(&file)
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        Cloud {
            file,
            state: Mutex::new(State {
                saved,
                ..Default::default()
            }),
            one: Default::default(),
            active: AtomicBool::new(false),
            servers,
            steer: Default::default(),
            signing: Default::default(),
            replay: Default::default(),
            videos: dir.join("cloud-videos"),
            always: false.into(),
            never: false.into(),
        }
    }
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn change(&self, f: impl FnOnce(&mut Value, &str)) -> Res<()> {
        let mut s = self.state();
        let mut new = s.saved.clone();
        f(&mut new, &s.camera);
        let failed = |_| other("The V380 sign-in could not be saved.");
        let temporary = self.file.with_extension("json.new");
        std::fs::write(&temporary, serde_json::to_vec_pretty(&new).unwrap()).map_err(failed)?;
        std::fs::rename(&temporary, &self.file).map_err(failed)?;
        s.saved = new;
        (s.agreement, s.failed) = (None, None);
        Ok(())
    }
    /// Which of v380 Viewer's cameras is in use.
    pub fn use_camera(&self, id: &str) {
        let mut s = self.state();
        if s.camera != id {
            s.camera = id.into();
            s.agreement = None
        }
        s.failed = None;
    }
    pub fn forget_camera(&self, id: &str) {
        if self.state().saved["chosen"].get(id).is_some() {
            let _ = self.change(|v, _| {
                v["chosen"].as_object_mut().map(|c| c.shift_remove(id));
            });
        }
    }
    /// Try again now, even just after a failure.
    pub fn reset(&self) {
        let mut s = self.state();
        (s.failed, s.agreement, s.tried) = (None, None, None)
    }
    /// The V380 camera behind the one in use: its number and public key.
    fn device(&self) -> Option<u64> {
        let id = {
            let s = self.state();
            if self.forced() {
                &s.saved["viewing"]
            } else {
                &s.saved["chosen"][&s.camera]
            }
            .as_u64()?
        };
        Self::usable(&self.state()).contains(&id).then_some(id)
    }
    fn key_of(&self, id: u64) -> Option<[u8; 32]> {
        let s = self.state();
        let d = s.saved["devices"]
            .as_array()?
            .iter()
            .find(|d| d["id"].as_u64() == Some(id))?;
        d["key"].as_str().and_then(unb64)?.try_into().ok()
    }
    pub fn ready(&self) -> bool {
        !self.never.load(Ordering::Relaxed)
            && (self.forced() || self.state().saved["on"] == true)
            && self.device().is_some()
    }
    pub fn forced(&self) -> bool {
        self.always.load(Ordering::Relaxed)
    }
    pub fn set_server(&self, always: bool, never: bool) {
        self.always.store(always, Ordering::Relaxed);
        self.never.store(never, Ordering::Relaxed);
    }
    pub fn signed_in(&self) -> bool {
        self.state().saved["token"].is_string()
    }
    fn usable(s: &State) -> Vec<u64> {
        s.saved["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d["id"].as_u64())
            .collect()
    }
    /// The first cameras, which V380 reaches in another way.
    fn is_old(d: &Value) -> bool {
        d["old"] == true && !d["key"].is_string()
    }
    fn old(&self, id: u64) -> bool {
        self.state().saved["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|d| d["id"].as_u64() == Some(id) && Self::is_old(d))
    }
    /// The camera's own user name and password, which V380's list hands out for the first cameras.
    fn entry(&self, id: u64) -> Option<crate::old::Account> {
        let sealed = self.state().saved["devices"]
            .as_array()?
            .iter()
            .find(|d| d["id"].as_u64() == Some(id))?["entry"]
            .as_str()
            .and_then(unb64)?;
        let (user, password) = serde_json::from_slice(&crate::vault::open(&sealed)?).ok()?;
        Some(crate::old::Account {
            device: id as u32,
            user,
            password,
        })
    }
    /// The same, for the V380 camera that one of v380 Viewer's own cameras is.
    pub fn entry_of(&self, own: &str) -> Option<crate::old::Account> {
        let id = self.state().saved["chosen"][own].as_u64()?;
        self.entry(id).filter(|_| self.old(id))
    }
    /// The V380 camera to show when V380 is the picked server: number, name, and which of v380 Viewer's own cameras it is.
    pub fn viewing(&self) -> Option<(u64, String, Option<String>)> {
        let s = self.state();
        let id = s.saved["viewing"]
            .as_u64()
            .filter(|id| Self::usable(&s).contains(id))?;
        let own = s.saved["chosen"]
            .as_object()
            .and_then(|c| c.iter().find(|(_, d)| d.as_u64() == Some(id)))
            .map(|(k, _)| k.clone());
        Some((id, Self::name(&s, id)?, own))
    }
    fn name(s: &State, id: u64) -> Option<String> {
        s.saved["devices"]
            .as_array()?
            .iter()
            .find(|d| d["id"].as_u64() == Some(id))?["name"]
            .as_str()
            .map(str::to_string)
    }
    /// v380 Viewer's own camera that is this V380 camera.
    pub fn own(&self, id: u64) -> Option<String> {
        self.state().saved["chosen"]
            .as_object()?
            .iter()
            .find(|(_, d)| d.as_u64() == Some(id))
            .map(|(k, _)| k.clone())
    }
    /// Of these cameras, the ones nobody has matched with a V380 camera yet, and the V380 cameras still free.
    pub fn unmatched(&self, own: &[String]) -> (Vec<String>, Vec<u64>) {
        let s = self.state();
        let chosen = &s.saved["chosen"];
        let taken = |id: u64| {
            chosen
                .as_object()
                .is_some_and(|c| c.values().any(|d| d.as_u64() == Some(id)))
        };
        (
            own.iter()
                .filter(|o| chosen.get(o.as_str()).is_none())
                .cloned()
                .collect(),
            Self::usable(&s)
                .into_iter()
                .filter(|id| !taken(*id))
                .collect(),
        )
    }
    pub fn matched(&self, own: &str, device: u64) -> Res<()> {
        self.change(|v, _| {
            if !v["chosen"].is_object() {
                v["chosen"] = json!({})
            }
            v["chosen"][own] = json!(device)
        })
    }
    pub fn name_of(&self, id: u64) -> Option<String> {
        Self::name(&self.state(), id)
    }
    /// Begin with the camera that was in view, when V380 has it. False when the user has to pick one.
    pub fn start_viewing(&self) -> Res<bool> {
        let pick = {
            let s = self.state();
            let usable = Self::usable(&s);
            [
                s.saved["chosen"][&s.camera].as_u64(),
                s.saved["viewing"].as_u64(),
                (usable.len() == 1).then(|| usable[0]),
            ]
            .into_iter()
            .flatten()
            .find(|id| usable.contains(id))
        };
        match pick {
            Some(id) => self.view(id).map(|_| true),
            None => Ok(false),
        }
    }
    pub fn view(&self, device: u64) -> Res<()> {
        if !Self::usable(&self.state()).contains(&device) {
            return Err(bad("v380 Viewer cannot reach that camera through V380."));
        }
        self.change(|v, _| v["viewing"] = json!(device))
    }
    /// Read the camera list again.
    pub fn refresh(&self) -> Res<()> {
        let (devices, user) = self.signed(|token| self.cameras(token))?;
        self.change(|v, _| {
            v["devices"] = json!(devices);
            if !user.is_null() {
                v["user"] = user
            }
        })
    }
    /// Whether the picture is coming through V380 right now.
    pub fn active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }
    pub fn set_active(&self, on: bool) {
        self.active.store(on, Ordering::Relaxed);
        if !on {
            self.steer.stop()
        }
    }
    pub fn status(&self) -> Value {
        let s = self.state();
        let devices: Vec<Value> = s.saved["devices"].as_array().into_iter().flatten()
            .map(|d| json!({"id": d["id"], "name": d["name"], "model": d["model"], "old": Self::is_old(d)})).collect();
        json!({"signed_in": s.saved["token"].is_string(), "on": s.saved["on"] == true, "account": s.saved["account"],
            "devices": devices, "chosen": s.saved["chosen"].get(&s.camera), "active": self.active(),
            "remembered": s.saved["login"].is_string() && !s.turned_down,
            "ended": s.ended || s.failed.as_ref().is_some_and(|f| f.1.text == ENDED_TEXT),
            "viewing": s.saved["viewing"], "chosen_all": s.saved["chosen"],
            "trouble": s.failed.as_ref().map(|f| f.1.text.as_str()).unwrap_or("")})
    }

    // ------------------------------------------------------ account ---
    fn token(&self) -> Res<String> {
        self.state().saved["token"]
            .as_str()
            .map(Into::into)
            .ok_or_else(|| bad("Sign in to V380 first."))
    }
    /// Ask V380 something with the access token. When V380 has ended the sign-in, sign in with the saved login and ask once more.
    pub(crate) fn signed<T>(&self, f: impl Fn(&str) -> Res<T>) -> Res<T> {
        let token = self.token()?;
        match f(&token) {
            Err(e) if e.text == ENDED_TEXT => {
                self.again(&token)?;
                f(&self.token()?)
            }
            result => result,
        }
    }
    fn again(&self, old: &str) -> Res<()> {
        let _one = self.signing.lock().unwrap_or_else(|e| e.into_inner());
        if self.token()? != old {
            return Ok(());
        } // another question already did it
        let login = {
            let mut s = self.state();
            s.ended = true;
            if s.turned_down || s.tried.is_some_and(|t| t.elapsed() < SIGN_IN_PAUSE) {
                return Err(bad(ENDED_TEXT));
            }
            s.tried = Some(Instant::now());
            login(&s.saved)
        };
        let (user, password) = login.ok_or_else(|| bad(ENDED_TEXT))?;
        self.enter(&user, &password, true).map_err(|e| {
            if e.text.starts_with(TURNED_DOWN) {
                self.state().turned_down = true;
                bad(ENDED_TEXT)
            } else {
                e
            }
        })
    }
    /// Sign in with the login saved on this device, because the user asked to.
    pub fn sign_in_saved(&self) -> Res<()> {
        let (user, password) = login(&self.state().saved)
            .ok_or_else(|| bad("No V380 sign-in is saved on this device."))?;
        self.enter(&user, &password, true)
    }
    pub fn forget_login(&self) -> Res<()> {
        self.change(|v, _| {
            if v["token"].is_string() {
                v["login"] = Value::Null
            } else {
                *v = json!({})
            }
        })
    }
    /// V380's own number for the account.
    pub(crate) fn user(&self) -> Res<u64> {
        if self.state().saved["user"].is_null() {
            self.refresh()?
        }
        self.state().saved["user"].as_u64()
            .ok_or_else(|| bad("Sign in to V380 once more to see cloud videos: open V380 Servers and press Save next to Email and password."))
    }
    /// Fails if V380 has ended the sign-in.
    pub(crate) fn alive(&self, token: &str) -> Res<()> {
        match self.cameras(token) {
            Err(e) if e.text == ENDED_TEXT => Err(e),
            _ => Ok(()),
        }
    }
    /// A signed question to the account server.
    pub(crate) fn account(&self, path: &str, mut q: Value) -> Res<Value> {
        q["timestamp"] = json!(now());
        let mut parts: Vec<String> = q
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| {
                format!(
                    "{k}={}",
                    v.as_str().map_or_else(|| v.to_string(), Into::into)
                )
            })
            .collect();
        parts.sort();
        q["sign"] = json!(hex(&md5(format!("{}hsshop2016", parts.join("&")))));
        let reply = post(&self.servers.account, path, &q.to_string(), None)?;
        if reply["result"] == ENDED_LIST || reply["error_code"] == ENDED_LIST {
            return Err(bad(ENDED_TEXT));
        }
        if reply["result"] != 0 {
            return Err(other(format!(
                "V380 refused the question (code {}).",
                reply["error_code"]
            )));
        }
        Ok(reply)
    }
    pub(crate) fn allowed(&self, host: &str) -> bool {
        self.servers.anywhere || host.parse().is_ok_and(outside)
    }

    /// Sign in, and keep the access token and the camera list. The login itself is kept only if asked, sealed by the system.
    pub fn sign_in(&self, user: &str, password: &str, keep: bool) -> Res<()> {
        let _one = self.signing.lock().unwrap_or_else(|e| e.into_inner());
        self.enter(user, password, keep)
    }
    fn enter(&self, user: &str, password: &str, keep: bool) -> Res<()> {
        let user = user.trim();
        if user.is_empty() || password.is_empty() {
            return Err(bad("Enter your V380 account and password."));
        }
        let (hidden, stamp) = (wrap(password), now());
        let sign = hex(&md5(format!(
            "password={hidden}&phonetoken=100&timestamp={stamp}&username={user}hsshop2016"
        )));
        let reply = post(&self.servers.account, "/user/login",
            &json!({"username": user, "password": hidden, "phonetoken": "100", "sign": sign, "timestamp": stamp}).to_string(), None)?;
        let Some(token) = reply["data"]["access_token"]
            .as_str()
            .filter(|t| !t.is_empty())
        else {
            let code = reply["error_code"]
                .as_i64()
                .filter(|c| *c != 0)
                .or(reply["result"].as_i64())
                .unwrap_or(-1);
            return Err(bad(format!("{TURNED_DOWN} (code {code}).")));
        };
        let (devices, listed) = self.cameras(token).or_else(|e| {
            // V380 now and then leaves the list empty for an account that has cameras. Signing in to the same account again loses none.
            let s = self.state();
            let same = login(&s.saved).is_some_and(|(before, _)| before == user)
                && s.saved["token"].is_string();
            let had: Vec<Value> = s.saved["devices"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|d| d["shared"] != true)
                .cloned()
                .collect();
            if e.text == NOBODY && same && !had.is_empty() {
                Ok((had, s.saved["user"].clone()))
            } else {
                Err(e)
            }
        })?;
        let number = if listed.is_null() {
            reply["data"]["user_id"].clone()
        } else {
            listed
        };
        let login = if keep {
            crate::vault::seal(&serde_json::to_vec(&json!([user, password])).unwrap())
                .map(|d| b64(&d))
        } else {
            None
        };
        let usable: Vec<u64> = devices.iter().filter_map(|d| d["id"].as_u64()).collect();
        self.change(|v, camera| {
            let known = |id: &Value| id.as_u64().is_some_and(|id| usable.contains(&id));
            let mut chosen = v["chosen"].as_object().cloned().unwrap_or_default();
            chosen.retain(|_, id| known(id));
            // With one camera on each side there is nothing to choose.
            if let ([only], false) = (&usable[..], camera.is_empty()) { if chosen.is_empty() { chosen.insert(camera.into(), json!(only)); } }
            let viewing = Some(&v["viewing"]).filter(|id| known(id)).cloned();
            *v = json!({"on": true, "account": masked(user), "token": token, "devices": devices, "chosen": chosen, "viewing": viewing,
                "user": number, "login": login});
        })?;
        let mut s = self.state();
        (s.ended, s.turned_down) = (false, false);
        Ok(())
    }
    fn cameras(&self, token: &str) -> Res<(Vec<Value>, Value)> {
        let stamp = now();
        let sign = hex(&md5(format!("accesstoken={token}&from_app=V380Pro&get_sub_server=20&language=en&registrationid=&timestamp={stamp}&type=all&ver=1008hsshop2016")));
        let reply = post(&self.servers.account, "/device/list", &json!({"accesstoken": token, "from_app": "V380Pro", "get_sub_server": 20,
            "language": "en", "registrationid": "", "sign": sign, "timestamp": stamp, "type": "all", "ver": 1008}).to_string(), None)?;
        let number = |v: &Value| v.as_u64().or_else(|| v.as_str()?.parse().ok());
        let none = || bad(NOBODY);
        let region = |v: &Value| {
            let r = v.as_str().unwrap_or("").trim().to_string();
            let sound = r.contains('.')
                && r.chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
                && r.parse()
                    .map_or(true, |a| self.servers.anywhere || outside(a));
            if sound {
                r
            } else {
                String::new()
            }
        };
        // Only kept sealed by the system, like the V380 login.
        let sealed = |user: &str, password: &str| {
            crate::vault::seal(&serde_json::to_vec(&json!([user, password])).unwrap())
                .map(|d| b64(&d))
        };
        // Cameras that other people share with this account. Their login comes in another form.
        let shared: Vec<Value> = reply["data_share"].as_array().into_iter().flatten().filter_map(|d| {
            let id = number(&d["device_id"]).filter(|id| *id > 0 && *id <= u32::MAX as u64)?;
            let inside: Value = d["str"].as_str().and_then(unb64).and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or(Value::Null);
            let name: String = [&d["nickname"], &inside["nickname"]].iter().filter_map(|n| n.as_str()).find(|n| !n.trim().is_empty())
                .unwrap_or("Camera").chars().filter(|c| !c.is_control()).take(40).collect();
            let key = inside["public_key"].as_str().filter(|k| unb64(k).is_some_and(|k| k.len() == 32));
            let mut out = json!({"id": id, "name": name, "model": inside["model"].as_str().unwrap_or(""), "key": key, "shared": true});
            if ["public_key", "permission", "model"].iter().any(|k| inside.get(k).is_none()) {
                out["key"] = Value::Null;
                out["old"] = json!(true);
                out["region"] = json!(region(&d["sub_server"]));
                out["entry"] = json!(sealed(inside["username"].as_str().unwrap_or("admin"), inside["password"].as_str().unwrap_or("")));
            }
            if number(&d["pver"]).unwrap_or(0) >= NEWEST { out["newest"] = json!(true) }
            Some(out)
        }).collect();
        let add = |own: &mut Vec<Value>, more: Vec<Value>| {
            for d in more {
                if !own.iter().any(|o| o["id"] == d["id"]) {
                    own.push(d)
                }
            }
        };
        if reply["result"] == NO_CAMERAS {
            // At times V380 answers this and still names the account's cameras by number. Keep what is known of those.
            let named: Vec<u64> = reply["data_bind"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(number)
                .filter(|id| *id > 0 && *id <= u32::MAX as u64)
                .collect();
            let (mut devices, same) = {
                let s = self.state();
                (
                    s.saved["devices"].as_array().cloned().unwrap_or_default(),
                    s.saved["token"] == token,
                )
            };
            // A new sign-in may be another account's. Cameras of other people are listed each time, for as long as they are shared.
            devices.retain(|d| {
                d["shared"] != true
                    && (same || d["id"].as_u64().is_some_and(|id| named.contains(&id)))
            });
            let nothing = named.is_empty() && shared.is_empty();
            for id in named {
                if !devices.iter().any(|d| d["id"] == id) {
                    devices.push(json!({"id": id, "name": "Camera", "model": "", "key": null}))
                }
            }
            add(&mut devices, shared);
            return if nothing {
                Err(none())
            } else {
                Ok((devices, json!(number(&reply["user_id"]))))
            };
        }
        if reply["result"] == ENDED_LIST || reply["error_code"] == ENDED_LIST {
            return Err(bad(ENDED_TEXT));
        }
        let nobody = vec![];
        let list = reply["data"]
            .as_array()
            .or((!shared.is_empty()).then_some(&nobody))
            .ok_or_else(|| {
                match reply["error_code"]
                    .as_i64()
                    .filter(|c| *c != 0)
                    .or(reply["result"].as_i64())
                {
                    Some(code) => {
                        other(format!("V380 did not give the camera list (code {code})."))
                    }
                    None => unclear(),
                }
            })?;
        let mut devices: Vec<Value> = list.iter().filter_map(|d| {
            let id = number(&d["device_id"]).filter(|id| *id > 0 && *id <= u32::MAX as u64)?;
            let name: String = ["nickname", "device_name"].iter().filter_map(|k| d[*k].as_str()).find(|n| !n.trim().is_empty())
                .unwrap_or("Camera").chars().filter(|c| !c.is_control()).take(40).collect();
            let key = d["public_key"].as_str().filter(|k| unb64(k).is_some_and(|k| k.len() == 32));
            let mut out = json!({"id": id, "name": name, "model": d["model"].as_str().unwrap_or(""), "key": key});
            if key.is_none() && number(&d["type"]).is_some_and(|t| t < NEW_PLATFORM) {
                out["old"] = json!(true);
                let text = |k: &str| d[k].as_str().map(str::to_string).or_else(|| d[k].as_u64().map(|n| n.to_string())).unwrap_or_default();
                let user = Some(text("device_account")).filter(|u| !u.trim().is_empty()).unwrap_or_else(|| "admin".into());
                // Some cameras are at relays of their own region. This server knows those.
                out["region"] = json!(region(&d["sub_server"]));
                out["entry"] = json!(crate::old::listed_password(&text("device_password"), &text("rand_key"), number(&d["ver"]).unwrap_or(0))
                    .and_then(|p| sealed(&user, &p)));
            }
            // V380's app calls these over a message service first, and like this when that fails.
            if number(&d["pver"]).unwrap_or(0) >= NEWEST { out["newest"] = json!(true) }
            Some(out)
        }).collect();
        add(&mut devices, shared);
        if devices.is_empty() {
            return Err(none());
        }
        Ok((devices, json!(number(&reply["user_id"]))))
    }
    /// The saved login stays, so signing in again takes one press. `forget_login` removes it.
    pub fn sign_out(&self) -> Res<()> {
        self.change(|v, _| {
            *v = if v["login"].is_string() {
                json!({"account": v["account"], "login": v["login"], "chosen": v["chosen"]})
            } else {
                json!({})
            }
        })?;
        self.state().ended = false;
        Ok(())
    }
    pub fn set_on(&self, on: bool) -> Res<()> {
        if on && !self.state().saved["token"].is_string() {
            return Err(bad("Sign in to V380 first."));
        }
        self.change(|v, _| v["on"] = json!(on))
    }
    pub fn choose(&self, device: Option<u64>) -> Res<()> {
        if device.is_some_and(|id| !Self::usable(&self.state()).contains(&id)) {
            return Err(bad("v380 Viewer cannot reach that camera through V380."));
        }
        self.change(|v, camera| {
            if !v["chosen"].is_object() {
                v["chosen"] = json!({})
            }
            match device {
                Some(id) => v["chosen"][camera] = json!(id),
                // Kept, so that v380 Viewer does not fill it in again by itself.
                None => v["chosen"][camera] = Value::Null,
            }
        })
    }

    // --------------------------------------------------- connection ---
    /// A connection to the camera through V380's servers.
    pub fn line(&self, purpose: u8) -> Res<Line> {
        if self.device().is_some_and(|id| self.old(id)) {
            return Err(other(TOO_OLD));
        }
        if let Some((at, e)) = &self.state().failed {
            if at.elapsed() < PAUSE {
                return Err(e.clone());
            }
        }
        let _one = self.one.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = self.state().agreement.is_none();
        let old = self.token()?;
        let mut result = self.attempt(purpose);
        if result.as_ref().is_err_and(|e| e.text == ENDED_TEXT) {
            // Its own reason if signing in again fails, such as no internet.
            result = self.again(&old).and_then(|_| self.attempt(purpose));
        }
        // A key agreed earlier may have run out.
        if result.is_err() && !fresh {
            self.state().agreement = None;
            result = self.attempt(purpose)
        }
        let mut s = self.state();
        s.failed = match &result {
            Ok(_) => None,
            Err(e) => {
                s.agreement = None;
                Some((Instant::now(), Fail::new(Kind::Unavailable, e.text.clone())))
            }
        };
        result
    }
    /// Video of the camera in use.
    pub fn watch(&self) -> Res<Way> {
        self.watch_by(true)
    }
    /// The same. `home`: an older camera that V380 does not reach may be looked for on this network.
    pub fn watch_by(&self, home: bool) -> Res<Way> {
        let Some(id) = self.device().filter(|id| self.old(*id)) else {
            return self.line(LIVE).map(Way::New);
        };
        if let Some((at, e)) = &self.state().failed {
            if at.elapsed() < PAUSE {
                return Err(e.clone());
            }
        }
        let _one = self.one.lock().unwrap_or_else(|e| e.into_inner());
        let result = self.reach_old(id, home);
        self.state().failed = result
            .as_ref()
            .err()
            .map(|e| (Instant::now(), Fail::new(Kind::Unavailable, e.text.clone())));
        result.map(Way::Old)
    }
    /// Video of any camera on the account, next to the one in view. The grid uses it.
    pub fn watch_to(&self, device: u64) -> Res<Way> {
        if self.old(device) {
            self.reach_old(device, true).map(Way::Old)
        } else {
            self.line_to(device).map(Way::New)
        }
    }
    /// Further relays that may have an older camera: those of its region, and those V380's other lookup names.
    fn more_relays(&self, id: u64) -> Vec<String> {
        let region = || {
            self.state().saved["devices"]
                .as_array()?
                .iter()
                .find(|d| d["id"].as_u64() == Some(id))?["region"]
                .as_str()
                .map(str::to_string)
        };
        // Lists read by earlier versions do not have it.
        if region().is_none() {
            let _ = self.refresh();
        }
        let mut out = match region().filter(|r| !r.is_empty()) {
            Some(r) => crate::old::relays(
                &crate::old::Servers {
                    dispatch: vec![r],
                    ..self.servers.old.clone()
                },
                id as u32,
                &|host| self.allowed(host),
            )
            .unwrap_or_default(),
            None => vec![],
        };
        out.extend(
            self.streams(id, 10001)
                .unwrap_or_default()
                .iter()
                .filter_map(|s| s["ip"].as_str())
                .filter(|a| self.allowed(a))
                .map(str::to_string),
        );
        out
    }
    fn reach_old(&self, id: u64, home: bool) -> Res<crate::old::Line> {
        let try_with = |who: &crate::old::Account| {
            crate::old::away(&self.servers.old, who, &|host| self.allowed(host), &|| {
                self.more_relays(id)
            })
            .map(|line| {
                if home {
                    line.or_home(self.servers.old.plain_port)
                } else {
                    line
                }
            })
            .or_else(|e| {
                if !home || e.kind == Kind::Login {
                    return Err(e);
                }
                match crate::old::nearby(who, self.servers.old.plain_port) {
                    Some(Ok(line)) => Ok(line),
                    Some(Err(here)) if here.kind == Kind::Login => Err(here),
                    _ => Err(e),
                }
            })
        };
        // What the user typed in for this very camera comes first. V380's list can have an outdated password, or none.
        let had = self.entry(id);
        if let Some(typed) = crate::old::known(id as u32).filter(|t| Some(t) != had.as_ref()) {
            match try_with(&typed) {
                Err(e) if e.kind == Kind::Login && had.is_some() => {}
                result => return result,
            }
        }
        match had.as_ref().map(try_with) {
            Some(Err(e)) if e.kind == Kind::Login => {
                // The password may have been changed since the list was read. A second try with the same one could lock the camera.
                // When that fails, what the camera said is still the reason to show.
                if self.refresh().is_err() {
                    return Err(e);
                }
                match self.entry(id).filter(|new| Some(new) != had.as_ref()) {
                    Some(new) => try_with(&new),
                    None => Err(e),
                }
            }
            Some(result) => result,
            None => {
                let read = self.refresh();
                let Some(who) = self.entry(id) else {
                    if let Err(e) = read {
                        if e.text != NOBODY {
                            return Err(e);
                        }
                    }
                    return Err(other(format!("V380 did not hand out this camera's password. Open Connection settings and enter V380 number {id} with the camera's username and password.")));
                };
                try_with(&who)
            }
        }
    }
    /// The number of the camera in use, when it is one of the first ones.
    pub fn older(&self) -> Option<u32> {
        self.device().filter(|id| self.old(*id)).map(|id| id as u32)
    }
    /// Whether this camera keeps its recordings in the way `sd_clips`/`sd_play` can read (the older platform).
    pub fn sd_capable(&self, device: u64) -> bool {
        self.old(device)
    }

    /// The recordings on an older camera's SD card between two camera-clock seconds, over the relay.
    pub fn sd_clips(&self, device: u64, start: u64, end: u64) -> Res<Vec<crate::old::Clip>> {
        if !self.old(device) {
            return Err(other(
                "Playing the memory card is supported on the older V380 cameras for now.",
            ));
        }
        let stop = std::sync::atomic::AtomicBool::new(false);
        self.reach_old(device, false)?.search(start, end, &stop)
    }
    /// Play one SD recording from an older camera into `sink`, from camera-clock second `from`.
    pub fn sd_play(
        &self,
        device: u64,
        id: u32,
        from: u64,
        patience: Duration,
        stop: &std::sync::atomic::AtomicBool,
        sink: &mut dyn crate::rtsp::Sink,
    ) -> Res<()> {
        if !self.old(device) {
            return Err(other(
                "Playing the memory card is supported on the older V380 cameras for now.",
            ));
        }
        self.reach_old(device, false)?
            .replay(id, from, 20, patience, stop, sink)
    }

    fn line_to(&self, device: u64) -> Res<Line> {
        self.signed(|token| {
            let (key, sid) = self.agree(token, device)?;
            self.reach(token, device, LIVE, key, sid)
        })
        .map_err(|e| self.explain(device, e))
    }
    /// The account's cameras that v380 Viewer can show: number, name, and which of its own cameras each one is.
    pub fn reachable(&self) -> Vec<(u64, String, Option<String>)> {
        let ids = Self::usable(&self.state());
        ids.into_iter()
            .filter_map(|id| Some((id, self.name_of(id)?, self.own(id))))
            .collect()
    }
    /// The user allowed V380 to step in when nothing else works.
    pub fn allowed_to_help(&self) -> bool {
        !self.never.load(Ordering::Relaxed) && self.signed_in() && self.state().saved["on"] == true
    }
    /// Say so when a camera is of the kind that may not answer v380 Viewer at all.
    fn explain(&self, device: u64, e: Fail) -> Fail {
        let newest = self.state().saved["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|d| d["id"].as_u64() == Some(device) && d["newest"] == true);
        if !newest || e.text == ENDED_TEXT {
            return e;
        }
        Fail::new(e.kind, format!("{} This is one of V380's newest cameras, and some of those need the V380 app when you are away from home.", e.text))
    }
    fn attempt(&self, purpose: u8) -> Res<Line> {
        self.try_once(purpose).map_err(|e| match self.device() {
            Some(d) => self.explain(d, e),
            None => e,
        })
    }
    fn try_once(&self, purpose: u8) -> Res<Line> {
        let token = self.state().saved["token"]
            .as_str()
            .ok_or_else(|| bad("Sign in to V380 first."))?
            .to_string();
        let device = self.device().ok_or_else(|| {
            bad(if self.forced() {
                "Choose a V380 camera from the camera list."
            } else {
                "Choose which V380 camera this is."
            })
        })?;
        let agreed = |s: &State| {
            s.agreement
                .as_ref()
                .filter(|a| a.device == device && a.made.elapsed() < AGREEMENT_LIFE)
                .map(|a| (a.key, a.sid))
        };
        let saved = agreed(&self.state());
        let (key, sid) = match saved {
            Some(a) => a,
            None => {
                let (key, sid) = self.agree(&token, device)?;
                self.state().agreement = Some(Agreement {
                    device,
                    key,
                    sid,
                    made: Instant::now(),
                });
                (key, sid)
            }
        };
        self.reach(&token, device, purpose, key, sid)
    }
    fn reach(&self, token: &str, device: u64, purpose: u8, key: Key, sid: u8) -> Res<Line> {
        let mut last = other("V380 named no server for this camera.");
        for (host, call, relay) in self.dispatch(device)?.into_iter().take(3) {
            match self.call(token, device, purpose, &host, call, relay) {
                Ok(sock) => {
                    return Ok(Line {
                        sock,
                        peer: Peer {
                            key,
                            sid,
                            relayed: true,
                        },
                    })
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }
    fn ask(&self, to: &Place, path: &str, mut body: Value) -> Res<Value> {
        let stamp = now();
        body["timestamp"] = json!(stamp);
        let body = body.to_string();
        let signature = hex(&md5(format!(
            "{}2021Mr",
            hex(&md5(format!("{body}{stamp}")))
        )));
        post(to, path, &body, Some(&signature))
    }
    /// Agree a key with the camera. V380 passes the two public halves along; the key itself is never sent.
    fn agree(&self, token: &str, device: u64) -> Res<(Key, u8)> {
        let had = self.key_of(device);
        if let Some(camera) = &had {
            if let Some(agreed) = self.exchange(token, device, camera)? {
                return Ok(agreed);
            }
        }
        // Cameras change their key now and then, and V380's list leaves some out. This hands out the current one.
        let stamp = now();
        let sign = hex(&md5(format!(
            "accesstoken={token}&deviceid={device}&timestamp={stamp}hsshop2016"
        )));
        let reply = post(
            &self.servers.account,
            "/device/renew-public-key",
            &json!({"accesstoken": token, "deviceid": device, "timestamp": stamp, "sign": sign})
                .to_string(),
            None,
        )?;
        let new = [&reply["public_key"], &reply["data"]["public_key"]]
            .into_iter()
            .find_map(Value::as_str)
            .filter(|k| unb64(k).is_some_and(|k| k.len() == 32));
        let Some(new) = new else {
            let code = reply["error_code"]
                .as_i64()
                .filter(|c| *c != 0)
                .or(reply["result"].as_i64())
                .unwrap_or(-1);
            if had.is_none() {
                return Err(other(format!("V380 has no key for this camera (code {code}). Open it once in the V380 app, then sign in here again.")));
            }
            return Err(other(format!("The camera has a new key, and V380 did not hand it out (code {code}). Check that the camera is still on your V380 account, then sign in here again.")));
        };
        self.change(|v, _| {
            if let Some(d) = v["devices"]
                .as_array_mut()
                .and_then(|a| a.iter_mut().find(|d| d["id"].as_u64() == Some(device)))
            {
                d["key"] = json!(new)
            }
        })?;
        let camera = self.key_of(device).ok_or_else(unclear)?;
        self.exchange(token, device, &camera)?.ok_or_else(|| other("The camera changed its key and V380 does not list the new one yet. Try again in a minute."))
    }
    /// None when the camera no longer uses this public key.
    fn exchange(&self, token: &str, device: u64, camera: &[u8; 32]) -> Res<Option<(Key, u8)>> {
        let secret = StaticSecret::from(random::<32>());
        let public = PublicKey::from(&secret);
        let mut proof = md5(public.as_bytes());
        for (a, b) in proof.iter_mut().zip(md5(camera)) {
            *a ^= b
        }
        let ident = u32::from_le_bytes(random()) % 999_999 + 10;
        let reply = self.ask(&self.servers.exchange, "/v1/app/exch", json!({
            "mr": {"params": {"access_token": token, "device_id": device}},
            "tr": {"id": ident, "method_id": EXCHANGE, "chn": 1, "ts": now(), "params": {"cKM": b64(public.as_bytes()), "dS": b64(&proof)}}}))?;
        let inner = reply["tr"]["result"]["code"].as_i64();
        if inner == Some(KEY_CHANGED) {
            return Ok(None);
        }
        // The camera's own answer says more than the server's.
        refused(
            inner
                .filter(|c| *c != FINE)
                .or(reply["code"].as_i64())
                .unwrap_or(-1),
        )?;
        if inner != Some(FINE) {
            return Err(unclear());
        }
        let sid = &reply["tr"]["data"]["sid"];
        let sid = sid
            .as_i64()
            .or_else(|| sid.as_str()?.parse().ok())
            .ok_or_else(unclear)?;
        let key = secret.diffie_hellman(&PublicKey::from(*camera));
        if !key.was_contributory() {
            return Err(other(
                "V380 listed a key for this camera that is not safe to use.",
            ));
        }
        Ok(Some((*key.as_bytes(), sid as u8)))
    }
    /// V380's answer to which servers have this camera. `platform`: 10001 for the first cameras, 20001 for the others.
    fn streams(&self, device: u64, platform: u32) -> Res<Vec<Value>> {
        let stamp = now();
        let sign = hex(&sha1::Sha1::digest(format!(
            "dev_id={device}&platform={platform}&timestamp={stamp}hsdata2022"
        )));
        let mut reply = post(
            &self.servers.dispatch,
            "/api/v1/get_stream_server",
            &json!({"dev_id": device, "platform": platform, "timestamp": stamp, "sign": sign})
                .to_string(),
            None,
        )?;
        Ok(match reply["data"].take() {
            Value::Array(all) => all,
            _ => vec![],
        })
    }
    /// The servers that look after this camera: address, call port, relay port.
    fn dispatch(&self, device: u64) -> Res<Vec<(String, u16, u16)>> {
        let mut out = vec![];
        for platform in [20001, 10001] {
            let port = |v: &Value| {
                v.as_u64()
                    .and_then(|p| u16::try_from(p).ok())
                    .filter(|p| *p > 0)
            };
            for s in self.streams(device, platform)? {
                let place = s["ip"]
                    .as_str()
                    .filter(|a| self.servers.anywhere || a.parse().is_ok_and(outside));
                if let (Some(host), Some(call), Some(relay)) = (
                    place,
                    port(&s["tp"]["call_port"]),
                    port(&s["tp"]["trans_port"]),
                ) {
                    out.push((host.to_string(), call, relay));
                }
            }
            if !out.is_empty() {
                break;
            }
        }
        Ok(out)
    }
    /// Have one server call the camera, and meet it at that server's relay.
    fn call(
        &self,
        token: &str,
        device: u64,
        purpose: u8,
        host: &str,
        port: u16,
        relay: u16,
    ) -> Res<TcpStream> {
        let reply = self.ask(&Place { host: host.into(), port, https: false }, "/v1/app/call",
            json!({"mr": {"params": {"access_token": token, "device_id": device, "call": purpose}}}))?;
        let made = &reply["mr"]["result"];
        let (handle, pass) = (
            made["channel_handle"].as_i64(),
            made["channel_token"].as_str().filter(|t| !t.is_empty()),
        );
        let (Some(handle), Some(pass)) = (handle, pass) else {
            refused(
                made["code"]
                    .as_i64()
                    .or(reply["code"].as_i64())
                    .unwrap_or(-1),
            )?;
            return Err(unclear());
        };
        let failed = |_| other("V380's relay did not answer.");
        let mut sock = connect(host, relay, 10).map_err(failed)?;
        let mut hello = [0; 1500];
        hello[..4].copy_from_slice(&1100u32.to_le_bytes());
        hello[4..8].copy_from_slice(&(device as u32).to_le_bytes());
        hello[8..12].copy_from_slice(&(handle as u32).to_le_bytes());
        let pass = &pass.as_bytes()[..pass.len().min(36)];
        hello[12..12 + pass.len()].copy_from_slice(pass);
        sock.write_all(&hello).map_err(failed)?;
        let mut back = [0; 64];
        sock.read_exact(&mut back).map_err(failed)?;
        let word = |at: usize| u32::from_le_bytes(back[at..at + 4].try_into().unwrap());
        if (word(0), word(4)) != (1101, FINE as u32) {
            return Err(other(format!(
                "V380's relay refused the connection (code {}).",
                word(4)
            )));
        }
        Ok(sock)
    }
}
fn refused(code: i64) -> Res<()> {
    Err(other(match code {
        FINE | 2000 => return Ok(()),
        ENDED => ENDED_TEXT.into(),
        1012 | 2002 => "V380 says the camera is offline. Check its power and Wi-Fi.".into(),
        code => format!("V380 refused the connection (code {code}). If this keeps happening, sign out of V380 here and sign in again."),
    }))
}
/// V380's relays are on the internet. An answer naming a device on this network would be wrong or hostile.
fn outside(a: IpAddr) -> bool {
    matches!(a, IpAddr::V4(a) if !(a.is_private() || a.is_loopback() || a.is_link_local() || a.is_unspecified() || a.is_broadcast() || a.is_multicast()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn answers() {
        assert!(answer(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nabc").is_none());
        assert_eq!(
            answer(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc"),
            Some((200, b"abc".to_vec()))
        );
        let sent = b"HTTP/1.1 404 No\r\nTransfer-Encoding: chunked\r\n\r\n3;x=1\r\nabc\r\nA\r\n0123456789\r\n0\r\n\r\n";
        assert_eq!(answer(sent), Some((404, b"abc0123456789".to_vec())));
        assert!(answer(&sent[..60]).is_none());
        assert!(answer(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nabc"
        )
        .is_none());
    }
    #[test]
    #[ignore = "asks the real server, with nothing in the question"]
    fn real_https() {
        let r = post(&Servers::real().account, "/device/list", "{}", None);
        println!("{r:?}");
        assert!(r.is_ok_and(|v| v["data"].as_array().is_none_or(|d| d.is_empty())));
        let wrong = Place {
            host: "wrong.host.badssl.com".into(),
            port: 443,
            https: true,
        };
        assert!(post(&wrong, "/", "{}", None).is_err());
    }

    // -------------------------------------- pretend servers and camera ---
    use crate::rtsp::{Audio, Sink};
    use crate::v380::{self, Received, Session};
    use std::net::TcpListener;
    const DEVICE: u64 = 87654321;
    const TOKEN: &str = "token0123";
    fn token_after(logins: u32) -> String {
        if logins < 2 {
            TOKEN.into()
        } else {
            format!("{TOKEN}-{logins}")
        }
    }
    const PASS: &str = "channel-token-that-is-longer-than-36-bytes-xx";
    const SPS: [u8; 24] = [
        0x27, 0x4d, 0xe0, 0x28, 0x8d, 0x68, 0x05, 0x00, 0x7e, 0x9d, 0x24, 0x7e, 0x68, 0xc9, 0x2c,
        0x81, 0x3d, 0xb6, 0x93, 0x0e, 0x68, 0xe8, 0x4e, 0xc8,
    ];

    #[derive(Default)]
    struct World {
        key: Key,
        seen: Vec<Value>,
        offline: bool,
        calls: u32,
        exchanges: u32,
        stale: bool,
        moved: bool,
        real: Option<(String, String)>,
        logins: u32,
        ended: bool,
        fetched: u32,
        none: bool,
        shared: bool,
        unlisted: bool,
        newer: bool,
        old: crate::old::tests::Shared,
        listed: Option<String>,
    }
    type Shared = Arc<Mutex<World>>;

    fn world() -> (u16, Shared) {
        let world: Shared = Default::default();
        let (web, relay) = (
            TcpListener::bind("127.0.0.1:0").unwrap(),
            TcpListener::bind("127.0.0.1:0").unwrap(),
        );
        let (port, relay_port) = (
            web.local_addr().unwrap().port(),
            relay.local_addr().unwrap().port(),
        );
        let secret = Arc::new(StaticSecret::from(random::<32>()));
        let (w, s) = (world.clone(), secret.clone());
        std::thread::spawn(move || {
            for c in web.incoming().flatten() {
                site(c, &w, &s, port, relay_port)
            }
        });
        let w = world.clone();
        std::thread::spawn(move || {
            for c in relay.incoming().flatten() {
                let w = w.clone();
                std::thread::spawn(move || camera(c, w));
            }
        });
        (port, world)
    }
    /// The video servers: two days, two clips, and their pictures and files.
    fn videos(c: &mut TcpStream, path: &str, world: &Shared, port: u16) {
        const KEY: &str = "B8D2BAE1178A1099";
        let (page, q) = path.split_once("?param=").unwrap_or((path, ""));
        let q: Value =
            serde_json::from_slice(&unb64(&percent_decode(q)).unwrap()).unwrap_or(Value::Null);
        let ended = world.lock().unwrap().ended;
        let row = |id: u32, time: u32| json!({"id": id, "device_id": DEVICE, "channel": 0, "date": 20261222, "time": time, "rand_num": 34, "rec_size": "597.85K", "rec_time_length": 31, "bucket_index": 20});
        let out = match page {
            "/list.php" | "/download.php" if ended => br#"{"result":-1}"#.to_vec(),
            "/list.php" => {
                assert_eq!(
                    (&q["user_id"], &q["device_id"]),
                    (&json!(42), &json!(DEVICE))
                );
                if q["type"] == 2 { json!({"result": 200, "count": 2, "data": [{"date": "2026-12-21"}, {"date": "2026-12-22"}]}) }
                else { json!({"result": 200, "count": 2, "key": KEY, "data": [row(8, 527), row(9, 140225)]}) }.to_string().into_bytes()
            }
            "/image.php" => {
                assert_eq!(q["key"], KEY);
                let id = if q["time_bucket"] == "14" { 9 } else { 0 };
                let mut data = json!({"result": 200, "count": 1, "data": [{"id": id, "url": format!("http://127.0.0.1:{port}/images/9.jpeg?sign=a")}]}).to_string().into_bytes();
                let pad = 16 - data.len() % 16;
                data.resize(data.len() + pad, pad as u8);
                let aes = aes::Aes128::new(GenericArray::from_slice(KEY.as_bytes()));
                let mut before: Vec<u8> = hex(&md5(KEY))[8..24].into();
                for block in data.chunks_exact_mut(16) {
                    block.iter_mut().zip(&before).for_each(|(a, b)| *a ^= b);
                    aes.encrypt_block(GenericArray::from_mut_slice(block));
                    before = block.to_vec();
                }
                json!({"result": 200, "data": b64(&data)})
                    .to_string()
                    .into_bytes()
            }
            "/images/9.jpeg" | "/images/9.jpeg?sign=a" => vec![0xFF, 0xD8, 0xFF, 1],
            "/download.php" if q["time"] == 140225 => {
                world.lock().unwrap().fetched += 1;
                b"\0\0\0\x20ftypisom video".to_vec()
            }
            _ => b"no such video".to_vec(),
        };
        let _ = c
            .write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", out.len()).as_bytes(),
            )
            .and_then(|_| c.write_all(&out));
    }
    fn site(mut c: TcpStream, world: &Shared, secret: &StaticSecret, port: u16, relay: u16) {
        // The pretend servers for the first cameras share this address. Their questions are not HTTP.
        let mut first = [0];
        if c.peek(&mut first).is_ok_and(|n| n == 1) && !matches!(first[0], b'G' | b'P') {
            let old = world.lock().unwrap().old.clone();
            std::thread::spawn(move || crate::old::tests::serve(c, old));
            return;
        }
        let mut data = vec![];
        let (head, body) = loop {
            let mut part = [0; 4096];
            let n = c.read(&mut part).unwrap();
            if n == 0 {
                return;
            }
            data.extend(&part[..n]);
            let text = String::from_utf8(data.clone()).unwrap();
            let Some((h, b)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let size: usize = h
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .map_or(0, |n| n.parse().unwrap());
            if b.len() == size {
                break (h.to_string(), b.to_string());
            }
        };
        let path = head.split(' ').nth(1).unwrap();
        if head.starts_with("GET") {
            return videos(&mut c, path, world, port);
        }
        let q: Value = serde_json::from_str(&body).unwrap();
        let camera = PublicKey::from(secret);
        if path.starts_with("/v1/app/") {
            let want = hex(&md5(
                hex(&md5(format!("{body}{}", q["timestamp"]))) + "2021Mr"
            ));
            assert!(head.contains(&format!("Signature: {want}")));
            assert_eq!(
                (
                    &q["mr"]["params"]["access_token"],
                    &q["mr"]["params"]["device_id"]
                ),
                (
                    &json!(token_after(world.lock().unwrap().logins)),
                    &json!(DEVICE)
                )
            );
        }
        let mut w = world.lock().unwrap();
        let out = match path {
            "/user/login" if q["password"] == wrap("right") => { w.logins += 1; w.ended = false; json!({"result": 0, "data": {"access_token": token_after(w.logins), "user_id": 1}}) }
            "/user/login" => json!({"result": -1, "error_code": 10003}),
            "/device/list" | "/disk/host-list" | "/disk/get-host-list" if w.ended => json!({"result": 401, "error_code": 401}),
            "/disk/host-list" => json!({"result": 0, "data": {"list": format!("127.0.0.1:{port}")}}),
            "/disk/get-host-list" => { assert_eq!(q["bucketindex"], 20); json!({"result": 0, "data": {"download": format!("127.0.0.1:{port}")}}) }
            "/device/list" if w.none => json!({"result": 10007, "error_code": 10007}),
            "/device/list" if w.shared => json!({"result": 10007, "error_code": 10007, "user_id": 42, "data_share": [
                {"device_id": 5, "nickname": "Lent", "share_id": 9, "sub_server": "", "str": b64(br#"{"username":"keeper","password":"gate-key-1"}"#)},
                {"device_id": DEVICE, "nickname": "", "share_id": 8, "str": b64(json!({"nickname": "Yard", "public_key": b64(camera.as_bytes()), "permission": 1, "model": "HsAKDocC"}).to_string().as_bytes())}]}),
            "/device/list" if w.unlisted => json!({"result": 10007, "error_code": 10007, "data_bind": [DEVICE]}),
            "/device/list" => { assert!(q["accesstoken"].as_str().unwrap().starts_with(TOKEN)); json!({"result": 0, "user_id": 42, "data": [
                if w.newer { json!({"device_id": DEVICE, "nickname": "Yard", "type": 2, "pver": 3, "public_key": ""}) }
                else { json!({"device_id": DEVICE, "nickname": "Yard", "model": "HsAKDocC", "pver": 0, "public_key": b64(camera.as_bytes())}) },
                {"device_id": 5, "nickname": "First", "type": 1, "public_key": "", "device_account": "keeper", "device_password": w.listed.clone().unwrap_or_else(|| b64(b"gate-key-1")), "ver": 1, "rand_key": "", "sub_server": "127.0.0.1"}]}) }
            "/device/renew-public-key" if w.moved => json!({"result": -1, "error_code": 10008}),
            "/device/renew-public-key" => {
                assert_eq!((&q["accesstoken"], &q["deviceid"]), (&json!(token_after(w.logins)), &json!(DEVICE)));
                json!({"result": 0, "error_code": 0, "ike": 0, "public_key": b64(camera.as_bytes())})
            }
            "/v1/app/exch" => {
                w.exchanges += 1;
                let p = &q["tr"]["params"];
                let theirs: [u8; 32] = unb64(p["cKM"].as_str().unwrap()).unwrap().try_into().unwrap();
                let proof: Vec<u8> = md5(theirs).iter().zip(md5(camera.as_bytes())).map(|(a, b)| a ^ b).collect();
                let known = p["dS"] == b64(&proof);
                assert_eq!(q["tr"]["method_id"], 196866);
                w.key = *secret.diffie_hellman(&PublicKey::from(theirs)).as_bytes();
                if w.ended { json!({"code": 1000, "tr": {"result": {"code": 1009}}}) } else if !known { json!({"code": 1000, "tr": {"result": {"code": 1103}}}) }
                else if w.offline { json!({"code": 1000, "tr": {"result": {"code": 1012}}}) }
                else { w.stale = false; json!({"code": 1000, "tr": {"result": {"code": 1000}, "data": {"sid": 7, "exp": 3600}}}) }
            }
            "/api/v1/get_stream_server" if q["platform"] == 20001 => json!({"code": 2000, "data": []}),
            "/api/v1/get_stream_server" => json!({"code": 2000, "data": [{"ip": "127.0.0.1", "tp": {"call_port": port, "trans_port": relay}}]}),
            "/v1/app/call" => {
                w.calls += 1;
                w.seen.push(json!({"call": q["mr"]["params"]["call"]}));
                if w.stale { json!({"code": 1104}) } else { json!({"code": 1000, "mr": {"result": {"channel_handle": 4000000001u32, "channel_token": PASS}}}) }
            }
            other => panic!("unexpected {other}"),
        }.to_string();
        let _ = write!(
            c,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{out}",
            out.len()
        );
    }
    /// Relay and camera in one. With `real` set, what it says comes from an actual camera on this network.
    fn camera(mut c: TcpStream, world: Shared) {
        let mut hello = [0; 1500];
        c.read_exact(&mut hello).unwrap();
        assert_eq!(
            hello[..12],
            [
                1100u32.to_le_bytes(),
                (DEVICE as u32).to_le_bytes(),
                4000000001u32.to_le_bytes()
            ]
            .concat()
        );
        assert_eq!(&hello[12..52], [&PASS.as_bytes()[..36], &[0; 4]].concat());
        let mut back = [0; 64];
        back[..4].copy_from_slice(&1101u32.to_le_bytes());
        back[4..8].copy_from_slice(&1000u32.to_le_bytes());
        c.write_all(&back).unwrap();
        let (key, real) = {
            let w = world.lock().unwrap();
            (w.key, w.real.clone())
        };
        let say = move |c: &mut TcpStream, m: Value| {
            c.write_all(&v380::packet(
                v380::JSON_CMD,
                &v380::seal(m.to_string().as_bytes(), &key),
                7,
                0,
            ))
        };
        let show = move |c: &mut TcpStream, kind, n, data: &[u8]| {
            c.write_all(&v380::packet(
                v380::MEDIA_CMD,
                &v380::close_media(kind, n, n as u64 * 66, data, &key),
                7,
                0,
            ))
        };
        // The real relay passes on only what carries its header, and takes that off.
        fn forwarded(c: &mut TcpStream, key: &Key) -> Res<Received> {
            let mut head = [0; v380::FORWARD_SIZE];
            c.read_exact(&mut head)?;
            assert_eq!(
                head[..4],
                v380::FORWARD.to_le_bytes(),
                "a message without the relay's header"
            );
            assert!(head[8..].iter().all(|b| *b == 0));
            let mut inner = [0; 16];
            c.peek(&mut inner)?;
            assert_eq!(
                u32::from_le_bytes(head[4..8].try_into().unwrap()),
                16 + u32::from_le_bytes(inner[12..].try_into().unwrap())
            );
            v380::receive_any(c, key)
        }
        if let Some((host, password)) = real {
            let line = Line::local(&host, &password).unwrap_or_else(|e| panic!("{}", e.text));
            let (mut up, mut from, up_key, up_sid) = (
                line.sock.try_clone().unwrap(),
                c.try_clone().unwrap(),
                line.peer.key,
                line.peer.sid,
            );
            std::thread::spawn(move || {
                while let Ok(m) = forwarded(&mut from, &key) {
                    // Only what looks at the camera is passed on.
                    let Received::Message(m) = m else { continue };
                    if m["method_id"]
                        .as_u64()
                        .is_some_and(|m| matches!(m, 0x30202 | 0x30200 | 0x30300 | 0x3030a))
                    {
                        let _ = up.write_all(&v380::packet(
                            v380::JSON_CMD,
                            &v380::seal(m.to_string().as_bytes(), &up_key),
                            up_sid,
                            0,
                        ));
                    } else {
                        println!("held back: {m}")
                    }
                }
                let _ = up.shutdown(std::net::Shutdown::Both);
            });
            let mut down = line.sock;
            loop {
                let sent = match v380::receive_any(&mut down, &line.peer.key) {
                    Ok(Received::Message(m)) => say(&mut c, m),
                    Ok(Received::Media(d, sealed)) => {
                        match v380::open_media(d, &line.peer.key, sealed) {
                            Some(m) => c.write_all(&v380::packet(
                                v380::MEDIA_CMD,
                                &v380::close_media(m.kind, m.sequence, m.stamp, &m.data, &key),
                                7,
                                0,
                            )),
                            None => return,
                        }
                    }
                    Ok(_) => Ok(()),
                    Err(_) => return,
                };
                if sent.is_err() {
                    return;
                }
            }
        }
        while let Ok(m) = forwarded(&mut c, &key) {
            let Received::Message(m) = m else {
                world.lock().unwrap().seen.push(json!("goodbye"));
                continue;
            };
            world.lock().unwrap().seen.push(m.clone());
            match m["method_id"].as_u64() {
                Some(0x30202) => {
                    let mut out = c.try_clone().unwrap();
                    std::thread::spawn(move || {
                        let _ = say(
                            &mut out,
                            json!({"method_id": 0x30204, "params": {"vattr": {"codec": 4}, "aattr": {"codec": 102, "samplerate": 16000, "bits": 16, "chns": 1}}}),
                        );
                        for n in 1u32.. {
                            let first = n % 10 == 1;
                            let mut picture = vec![];
                            if first {
                                picture.extend(
                                    [
                                        &[0, 0, 0, 1][..],
                                        &SPS,
                                        &[0, 0, 0, 1, 0x28, 0xee, 3, 0x12, 0x48],
                                    ]
                                    .concat(),
                                )
                            }
                            picture.extend([0, 0, 0, 1, if first { 0x25 } else { 0x21 }]);
                            picture.extend((0..n * 37 % 2000).map(|i| (i % 250) as u8 + 2));
                            // Frame 15 goes missing: nothing until 21 can be shown whole.
                            if n != 15
                                && show(&mut out, if first { 1 } else { 2 }, n, &picture).is_err()
                            {
                                return;
                            }
                            if show(
                                &mut out,
                                4,
                                n,
                                &[&[0xff, 0xf1, 0x60, 0x40, 0, 0, 0][..], &[n as u8; 90]].concat(),
                            )
                            .is_err()
                            {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(15));
                        }
                    });
                }
                Some(0x30300) => {
                    let _ = say(
                        &mut c,
                        json!({"id": m["id"], "result": {"code": 1000}, "data": {"dplist_result": [{"dpid": 0x70101, "value": 45, "code": 1000}]}}),
                    );
                }
                _ => {}
            }
        }
    }
    fn folder() -> PathBuf {
        let d = std::env::temp_dir().join(format!("v380viewer-v380-{}", hex(&random::<6>())));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    #[test]
    fn whole_route() {
        let (port, world) = world();
        let dir = folder();
        let cloud = Cloud::load(&dir, Servers::pretend(port));
        cloud.use_camera("main");
        assert!(!cloud.ready() && cloud.line(LIVE).is_err() && cloud.set_on(true).is_err());
        cloud.reset();
        assert!(cloud
            .sign_in("me@example.org", "wrong", true)
            .unwrap_err()
            .text
            .contains("10003"));
        cloud.sign_in(" me@example.org ", "right", true).unwrap();
        // With two cameras the user has to choose. The page never sees the token.
        assert!(!cloud.ready() && cloud.status()["chosen"].is_null());
        cloud.choose(Some(DEVICE)).unwrap();
        let status = cloud.status();
        assert!(
            cloud.ready()
                && status["chosen"] == DEVICE
                && status["account"] == "me•••@example.org"
                && !status.to_string().contains(TOKEN)
        );
        let kept = std::fs::read_to_string(dir.join("v380.json")).unwrap();
        assert!(
            kept.contains(TOKEN)
                && !kept.contains("gate-key-1")
                && !kept.contains(&b64(b"gate-key-1"))
                && !kept.contains("right")
                && !kept.contains(&wrap("right"))
                && !kept.contains("me@example")
        );
        assert!(cloud.choose(Some(99)).is_err());
        cloud.use_camera("other");
        assert!(!cloud.ready());
        cloud.use_camera("main");

        // Settings.
        let values = crate::settings::read(
            &Session::over(cloud.line(SETTINGS).unwrap()).unwrap(),
            &["volume"],
        )
        .unwrap();
        assert_eq!(values["volume"], 45);
        // An agreement is used again, until the camera no longer knows it.
        cloud.line(SETTINGS).unwrap();
        assert_eq!(world.lock().unwrap().exchanges, 1);
        world.lock().unwrap().stale = true;
        cloud.line(SETTINGS).unwrap();
        assert_eq!(world.lock().unwrap().exchanges, 2);

        // The camera changed its key: v380 Viewer asks V380 for the new one, once.
        let true_key = cloud.state().saved["devices"].clone();
        cloud
            .change(|v, _| v["devices"][0]["key"] = json!(b64(&[9; 32])))
            .unwrap();
        cloud.line(SETTINGS).unwrap();
        assert_eq!(
            (
                world.lock().unwrap().exchanges,
                &cloud.state().saved["devices"]
            ),
            (4, &true_key)
        );
        world.lock().unwrap().moved = true;
        cloud
            .change(|v, _| v["devices"][0]["key"] = json!(b64(&[9; 32])))
            .unwrap();
        assert!(cloud.line(SETTINGS).err().unwrap().text.contains("10008"));
        world.lock().unwrap().moved = false;
        cloud.reset();

        // A newer camera, listed without its key: v380 Viewer asks for the key and connects the same way.
        world.lock().unwrap().newer = true;
        cloud.refresh().unwrap();
        assert!(cloud.state().saved["devices"][0]["key"].is_null() && cloud.ready());
        cloud.line(SETTINGS).unwrap();
        assert!(cloud.state().saved["devices"][0]["key"].is_string());
        let old: Vec<bool> = cloud.status()["devices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["old"] == true)
            .collect();
        assert_eq!(old, [false, true]);
        world.lock().unwrap().newer = false;
        cloud.refresh().unwrap();
        cloud.reset();

        // V380 ended the sign-in: v380 Viewer signs in again and connects.
        if crate::DESKTOP {
            world.lock().unwrap().ended = true;
            cloud.line(SETTINGS).unwrap();
            assert_eq!(world.lock().unwrap().logins, 2);
            cloud.reset();
        }

        // Video, sound and turning.
        struct Seen {
            pictures: Vec<(usize, u32, bool)>,
            sound: usize,
            size: (u32, u32),
            stop: AtomicBool,
        }
        impl Sink for Seen {
            fn params(&mut self, p: crate::mp4::Params) {
                self.size = (p.width, p.height)
            }
            fn picture(&mut self, n: &[Vec<u8>], time: u32, key: bool) {
                assert_eq!(n.len(), 1);
                self.pictures.push((n[0].len(), time, key))
            }
            fn audio(&mut self, _: &Audio, d: &[u8]) {
                assert!(d.len() == 90 && d.iter().all(|b| *b == d[0]));
                self.sound += 1;
            }
            fn ready(&mut self, a: Option<&Audio>, _: &str) {
                assert_eq!(
                    a,
                    Some(&Audio::Aac {
                        rate: 16000,
                        channels: 1
                    })
                )
            }
        }
        let mut seen = Seen {
            pictures: vec![],
            sound: 0,
            size: (0, 0),
            stop: false.into(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let late = stop.clone();
        cloud.steer.turn(-1., 0.2);
        cloud.steer.stop();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1200));
            late.store(true, Ordering::Relaxed)
        });
        cloud
            .watch()
            .unwrap()
            .play(2, &stop, &mut seen, &cloud.steer)
            .unwrap();
        let _ = &seen.stop;
        let shown: Vec<u32> = seen.pictures.iter().map(|p| p.1 / 66 / 90).collect();
        assert!(
            shown.starts_with(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 21, 22, 23]),
            "{shown:?}"
        );
        assert!(seen.pictures.iter().all(|&(size, t, key)| {
            let n = t / 66 / 90;
            size == 1 + (n * 37 % 2000) as usize && key == (n % 10 == 1)
        }));
        assert!(
            seen.sound > 25 && seen.size == crate::mp4::size(&SPS).unwrap(),
            "{} {:?}",
            seen.sound,
            seen.size
        );
        let turns: Vec<Value> = world
            .lock()
            .unwrap()
            .seen
            .iter()
            .filter(|m| m["method_id"] == 0x30308)
            .map(|m| m["params"].clone())
            .collect();
        assert_eq!(
            turns,
            [json!({"daid": 0x60200, "vsbmp": 1, "no_rsp": true, "in": {"op": 3, "cnt": 1}})],
            "a tap turns once"
        );
        assert_eq!(
            v380::sample(cloud.watch().unwrap(), Duration::from_secs(3)).unwrap(),
            (seen.size.0, seen.size.1, true)
        );

        std::thread::sleep(Duration::from_millis(100));
        assert!(
            world.lock().unwrap().seen.contains(&json!("goodbye")),
            "the camera is told when a viewer leaves"
        );

        // Picked as the server, it follows its own choice of camera, whether or not it may step in by itself.
        cloud.set_on(false).unwrap();
        assert!(!cloud.ready());
        cloud.set_server(true, false);
        assert!(
            !cloud.ready()
                && cloud.start_viewing().unwrap()
                && cloud.ready()
                && cloud.view(6).is_err()
        );
        assert_eq!(
            cloud.viewing().unwrap(),
            (DEVICE as u64, "Yard".into(), Some("main".into()))
        );
        cloud.refresh().unwrap();
        cloud.set_on(true).unwrap();
        cloud.set_server(false, true);
        assert!(!cloud.ready());
        cloud.set_server(false, false);
        assert!(
            cloud.ready()
                && refused(1009)
                    .unwrap_err()
                    .text
                    .contains("Sign in to V380 again")
        );

        // A camera that is off: say so, then leave the servers alone for a while.
        cloud.reset();
        world.lock().unwrap().offline = true;
        assert!(cloud.line(LIVE).err().unwrap().text.contains("offline"));
        let asked = world.lock().unwrap().exchanges;
        assert!(cloud.line(LIVE).is_err());
        assert_eq!(world.lock().unwrap().exchanges, asked);
        // Answers that point into this network are not followed.
        world.lock().unwrap().offline = false;
        let mut strict = Servers::pretend(port);
        strict.anywhere = false;
        let careful = Cloud::load(&dir, strict);
        careful.use_camera("main");
        assert!(careful.ready() && careful.line(LIVE).is_err());

        cloud.sign_out().unwrap();
        assert!(
            !cloud.ready()
                && !std::fs::read_to_string(dir.join("v380.json"))
                    .unwrap()
                    .contains(TOKEN)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    #[cfg(any(windows, target_os = "macos"))] // its password is only kept where the system can seal it
    fn first_cameras() {
        let (port, world) = world();
        let dir = folder();
        let cloud = Cloud::load(&dir, Servers::pretend(port));
        cloud.use_camera("main");
        cloud.sign_in("me@example.org", "right", false).unwrap();
        cloud.choose(Some(5)).unwrap();
        assert!(
            cloud.ready() && cloud.entry_of("main").is_some() && cloud.entry_of("other").is_none()
        );
        assert!(
            !cloud.status().to_string().contains("gate"),
            "the page never sees the camera's password"
        );
        let old = world.lock().unwrap().old.clone();
        assert_eq!(
            v380::sample(cloud.watch().unwrap(), Duration::from_secs(5))
                .unwrap()
                .0,
            crate::mp4::size(&SPS).unwrap().0
        );
        assert!(cloud.watch_to(5).is_ok());
        assert_eq!(cloud.line(SETTINGS).err().unwrap().text, TOO_OLD);
        assert!(
            cloud.watch().is_ok(),
            "asking for settings does not stop the video"
        );
        // The password was changed: v380 Viewer reads the list again and gets in.
        old.lock().unwrap().password = "gate-key-2".into();
        world.lock().unwrap().listed = Some(b64(b"gate-key-2"));
        let before = old.lock().unwrap().logins;
        assert!(cloud.watch().is_ok());
        assert_eq!(old.lock().unwrap().logins, before + 2);
        // V380 does not know the new one: one try, a clear message, and no more tries for a while.
        old.lock().unwrap().password = "gate-key-3".into();
        assert!(cloud
            .watch()
            .err()
            .unwrap()
            .text
            .contains("did not accept the password"));
        assert!(cloud.watch().is_err());
        assert_eq!(old.lock().unwrap().logins, before + 3);
        // The list cannot be read again: the camera's own answer is still what the user gets to see.
        cloud.reset();
        world.lock().unwrap().none = true;
        assert!(cloud
            .watch()
            .err()
            .unwrap()
            .text
            .contains("did not accept the password"));
        // What the user typed in for this camera gets in, whatever V380 has.
        cloud.reset();
        crate::old::know(
            "127.0.0.1",
            Some(crate::old::Account {
                device: 5,
                user: "keeper".into(),
                password: "gate-key-3".into(),
            }),
        );
        assert!(cloud.watch().is_ok());
        crate::old::know("127.0.0.1", None);
        world.lock().unwrap().none = false;
        old.lock().unwrap().password = "gate-key-2".into();
        // V380 does not see the camera, but it is on this network. The test of V380's route does not hide that.
        cloud.reset();
        old.lock().unwrap().offline = true;
        assert!(cloud
            .watch_by(false)
            .err()
            .unwrap()
            .text
            .contains("offline"));
        cloud.reset();
        crate::old::know("127.0.0.1", cloud.entry_of("main"));
        assert!(cloud.watch().is_ok());
        crate::old::know("127.0.0.1", None);
        cloud.reset();
        assert!(cloud.watch().is_err());
        // The list says where else to ask.
        assert_eq!(
            cloud.more_relays(5),
            ["127.0.0.1"; 2],
            "one from the region's server, one from the other lookup"
        );
        assert!(cloud.state().saved["devices"]
            .to_string()
            .contains("\"region\":\"127.0.0.1\""));
        old.lock().unwrap().offline = false;
        let before = old.lock().unwrap().logins - 3;
        // Relays at addresses in this network are not called.
        let mut strict = Servers::pretend(port);
        strict.anywhere = false;
        let careful = Cloud::load(&dir, strict);
        careful.use_camera("main");
        assert!(
            careful.ready() && careful.watch().is_err() && old.lock().unwrap().logins == before + 3
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn shared_cameras() {
        let (port, world) = world();
        let dir = folder();
        let cloud = Cloud::load(&dir, Servers::pretend(port));
        cloud.use_camera("main");
        world.lock().unwrap().shared = true;
        cloud.sign_in("me@example.org", "right", true).unwrap();
        let list = cloud.status()["devices"].clone();
        assert_eq!(
            (
                &list[0]["name"],
                &list[0]["old"],
                &list[1]["name"],
                &list[1]["old"]
            ),
            (&json!("Lent"), &json!(true), &json!("Yard"), &json!(false))
        );
        assert!(cloud.watch_to(5).is_ok() && cloud.watch_to(DEVICE).is_ok());
        assert_eq!(cloud.user().unwrap(), 42);
        // No longer shared: gone.
        (world.lock().unwrap().shared, world.lock().unwrap().unlisted) = (false, true);
        cloud.refresh().unwrap();
        assert!(!cloud.reachable().iter().any(|c| c.0 == 5));
        // V380 ends the sign-in and then names no cameras. The account's own ones stay.
        world.lock().unwrap().unlisted = false;
        cloud.refresh().unwrap();
        assert_eq!(cloud.reachable().len(), 2);
        world.lock().unwrap().none = true;
        cloud.sign_in("me@example.org", "right", true).unwrap();
        assert_eq!(cloud.reachable().len(), 2);
        assert!(cloud.refresh().is_err_and(|e| e.text == NOBODY));
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// Pretend servers in front of the real camera on this network, to look at the app itself:
    /// V380VIEWER_REAL=<config.json> cargo test --lib serve_real -- --ignored --nocapture
    #[test]
    #[ignore = "needs a camera"]
    fn serve_real() {
        let c: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("V380VIEWER_REAL").unwrap()).unwrap(),
        )
        .unwrap();
        let (port, world) = world();
        world.lock().unwrap().real = Some((
            c["ip"].as_str().unwrap().into(),
            c["lan_password"].as_str().unwrap().into(),
        ));
        println!("V380VIEWER_V380={port}");
        std::thread::sleep(Duration::from_secs(900));
    }
    /// The memory card of an older camera, all the way: sign-in, relay, list, playing from a later second, and a download meanwhile.
    struct Nothing;
    impl crate::rtsp::Sink for Nothing {
        fn params(&mut self, _: crate::mp4::Params) {}
        fn picture(&mut self, _: &[Vec<u8>], _: u32, _: bool) {}
        fn audio(&mut self, _: &crate::rtsp::Audio, _: &[u8]) {}
        fn ready(&mut self, _: Option<&crate::rtsp::Audio>, _: &str) {}
    }
    #[test]
    fn memory_card() {
        use crate::sd::{Place, Shelf, BUSY};
        let (port, world) = world();
        let dir = folder();
        let cloud = Arc::new(Cloud::load(&dir, Servers::pretend(port)));
        cloud.sign_in("me@example.org", "right", false).unwrap();
        let old = world.lock().unwrap().old.clone();
        let film = (0..60).map(|i| {
            let slice = |kind: u8| [&[0, 0, 0, 1, kind][..], &[i as u8 + 9; 300]].concat();
            let key = i % 10 == 0;
            let sets = [&[0, 0, 0, 1][..], &crate::mp4::tests::params().sets().join(&[0, 0, 0, 1][..])].concat();
            (if key { [sets, slice(0x65)].concat() } else { slice(0x41) }, key)
        });
        let clip = |id: u32| crate::old::Clip { id, kind: 0, start: 1_798_200_000 + id as u64 * 100, end: 1_798_200_006 + id as u64 * 100 };
        old.lock().unwrap().card = crate::old::tests::Card {
            clips: vec![clip(1), clip(2)],
            film: film.collect(),
            step: 100,
            pause: 25,
            ..Default::default()
        };
        assert_eq!(cloud.sd_clips(5, 0, 2_000_000_000).unwrap(), [clip(1), clip(2)]);
        let c = cloud.clone();
        let shelf = Shelf::new(&dir.join("temp"), Arc::new(move |p, skip, patience, stop, sink| c.sd_play(p.device, p.id, p.from + skip, patience, stop, sink)));
        let place = Place { device: 5, id: 2, from: clip(2).start };
        let begin = |at: f64| {
            let mut view = shelf.show(&place, at)?;
            shelf.begin(&mut view, Duration::from_secs(10)).map(|(_, start)| (view, start))
        };
        let (view, start) = begin(0.).map_err(|e| e.text).unwrap();
        assert_eq!(start, 0.);
        drop(view);
        let (view, start) = begin(3.6).map_err(|e| e.text).unwrap();
        assert_eq!(start, 3.);
        drop(view);
        shelf.save(&place).map_err(|e| e.text).unwrap();
        assert_eq!(begin(5.).err().unwrap().text, BUSY);
        let file = shelf.take(&place).unwrap().file().map_err(|e| e.text).unwrap();
        assert!(std::fs::read(file).unwrap().windows(4).any(|w| w == b"moov"));
        assert_eq!(shelf.progress(&place).unwrap().seconds.round(), 6.);
        assert_eq!(begin(5.).map_err(|e| e.text).unwrap().1, 5.);
        assert_eq!(old.lock().unwrap().card.plays, [(2, 0), (2, 3), (2, 0)]);
        // A camera that is busy with someone else does not answer. Nobody has to wait for that after changing their mind.
        std::thread::sleep(Duration::from_millis(100));
        old.lock().unwrap().card.busy = true;
        let (stop, asked) = (std::sync::atomic::AtomicBool::new(false), std::time::Instant::now());
        std::thread::scope(|all| {
            all.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                stop.store(true, std::sync::atomic::Ordering::Relaxed)
            });
            assert!(cloud.sd_play(5, 2, clip(2).start, Duration::from_secs(4), &stop, &mut Nothing).is_err());
        });
        assert!(asked.elapsed() < Duration::from_secs(1), "{:?}", asked.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// A pretend older camera for looking at the app. The film is a file of frames, each after its length (4 bytes, little-endian):
    /// V380VIEWER_FILM=<file> cargo test --lib serve_old -- --ignored --nocapture
    /// With V380VIEWER_CARD=<file>, 15 pictures a second, it has recordings of that film on its memory card too.
    /// With V380VIEWER_APP=<empty folder> the app runs with it, and its address is shown. Sign in as anyone with the password "right".
    #[test]
    #[ignore = "runs until stopped"]
    fn serve_old() {
        let (port, world) = world();
        let read = |name: &str| {
            let data = std::fs::read(std::env::var(name).ok()?).unwrap();
            let (mut film, mut rest) = (vec![], &data[..]);
            while let Some((size, more)) = rest.split_first_chunk::<4>() {
                let size = u32::from_le_bytes(*size) as usize;
                film.push(more[..size].to_vec());
                rest = &more[size..];
            }
            Some(film)
        };
        let old = world.lock().unwrap().old.clone();
        old.lock().unwrap().film = read("V380VIEWER_FILM").unwrap();
        if let Some(film) = read("V380VIEWER_CARD") {
            let (length, now) = (film.len() as u64 / 15, chrono::Local::now().naive_local().and_utc().timestamp() as u64);
            let clip = |id: u32| crate::old::Clip { id, kind: 0, start: now - 3600 + id as u64 * 600, end: now - 3600 + id as u64 * 600 + length };
            let alone = |f: &Vec<u8>| f.windows(5).take(2000).any(|w| w[..4] == [0, 0, 0, 1] && (w[4] & 31 == 7 || w[4] == 0x40));
            old.lock().unwrap().card = crate::old::tests::Card {
                clips: vec![clip(1), clip(2), clip(3)],
                film: film.into_iter().map(|f| { let key = alone(&f); (f, key) }).collect(),
                step: 66,
                pause: std::env::var("V380VIEWER_PAUSE").ok().and_then(|p| p.parse().ok()).unwrap_or(55),
                stubborn: std::env::var("V380VIEWER_STUBBORN").is_ok(),
                ..Default::default()
            };
        }
        println!("V380VIEWER_V380={port}");
        // The app itself too, here and not as a program of its own: tests leave the user's Keychain alone.
        let _app = std::env::var("V380VIEWER_APP").ok().map(|folder| {
            unsafe { std::env::set_var("V380VIEWER_V380", port.to_string()) }
            let (app, address) = crate::app::App::start(folder.as_ref()).unwrap();
            println!("{address}");
            app
        });
        std::thread::sleep(Duration::from_secs(900));
    }
    /// The app's own Test against V380's real servers, with the sign-in saved in the given folder. It only looks.
    /// V380VIEWER_SAVED=<folder> cargo test --lib real_route -- --ignored --nocapture
    #[test]
    #[ignore = "uses the saved V380 sign-in"]
    fn real_route() {
        // A copy, so that the saved sign-in stays as it is.
        struct Copy(PathBuf);
        impl Drop for Copy {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let copy = Copy(folder());
        std::fs::copy(
            Path::new(&std::env::var("V380VIEWER_SAVED").unwrap()).join("v380.json"),
            copy.0.join("v380.json"),
        )
        .unwrap();
        let c = Cloud::load(&copy.0, Servers::real());
        c.use_camera("main");
        let start = Instant::now();
        let line = c
            .line(LIVE)
            .unwrap_or_else(|e| panic!("connecting: {}", e.text));
        println!("connected after {:.1} s", start.elapsed().as_secs_f64());
        #[derive(Default)]
        struct Count {
            pictures: u32,
            whole: u32,
            sound: u32,
            size: Option<(u32, u32)>,
            first: Option<f64>,
            last: f64,
            start: Option<Instant>,
        }
        impl Sink for Count {
            fn params(&mut self, p: crate::mp4::Params) {
                self.size = Some((p.width, p.height))
            }
            fn picture(&mut self, _: &[Vec<u8>], _: u32, key: bool) {
                self.last = self.start.unwrap().elapsed().as_secs_f64();
                self.first.get_or_insert(self.last);
                self.pictures += 1;
                self.whole += key as u32;
            }
            fn audio(&mut self, _: &Audio, _: &[u8]) {
                self.sound += 1
            }
            fn ready(&mut self, _: Option<&Audio>, _: &str) {}
        }
        let stop = Arc::new(AtomicBool::new(false));
        let late = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(20));
            late.store(true, Ordering::Relaxed)
        });
        let mut n = Count {
            start: Some(Instant::now()),
            ..Default::default()
        };
        v380::play(line, 1, &stop, &mut n, &c.steer).unwrap_or_else(|e| panic!("{}", e.text));
        println!("{:?}: {} pictures ({} whole), {} pieces of sound, first after {:?} s, last after {:.1} s", n.size, n.pictures, n.whole, n.sound, n.first, n.last);
        let s = crate::settings::read(
            &Session::over(c.line(SETTINGS).unwrap_or_else(|e| panic!("{}", e.text))).unwrap(),
            &["volume"],
        );
        println!(
            "settings over V380: {}",
            s.map(|v| Value::Object(v).to_string())
                .unwrap_or_else(|e| e.text)
        );
        assert!(n.pictures > 60 && n.sound > 60);
    }
    #[test]
    fn cloud_videos() {
        let dir = std::env::temp_dir().join(format!("v380viewer-cloud-{}", hex(&random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        let (port, world) = world();
        let cloud = Cloud::load(&dir, Servers::pretend(port));
        assert!(cloud.days(DEVICE).is_err());
        cloud
            .sign_in("me@example.org", "right", crate::DESKTOP)
            .unwrap();
        let file = std::fs::read_to_string(dir.join("v380.json")).unwrap();
        assert!(
            !file.contains("me@example.org") && !file.contains("right"),
            "the login is not readable"
        );
        assert_eq!(cloud.days(DEVICE).unwrap(), ["2026-12-22", "2026-12-21"]);
        assert!(cloud.days(1).is_err() && cloud.videos(DEVICE, "x").is_err());
        let all = cloud.videos(DEVICE, "2026-12-22").unwrap();
        let name = all[0]["name"].as_str().unwrap().to_string();
        assert_eq!(
            (name.as_str(), &all[0]["seconds"], &all[1]["name"]),
            (
                "cloud_87654321_0_20261222_140225_34_20.mp4",
                &json!(31),
                &json!("cloud_87654321_0_20261222_000527_34_20.mp4")
            )
        );
        assert_eq!(cloud.still(&name).unwrap(), [0xFF, 0xD8, 0xFF, 1]);
        // Asked twice at once, fetched once.
        std::thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(|| cloud.video(&name).unwrap());
            }
        });
        assert_eq!(world.lock().unwrap().fetched, 1);
        assert!(std::fs::read(cloud.video(&name).unwrap())
            .unwrap()
            .ends_with(b"video"));
        assert!(cloud
            .video(all[1]["name"].as_str().unwrap())
            .unwrap_err()
            .text
            .contains("no longer"));
        // V380 withholds the camera list but still names the camera: it stays, and signing in still works.
        world.lock().unwrap().unlisted = true;
        cloud.refresh().unwrap();
        assert_eq!(
            (
                cloud.name_of(DEVICE).as_deref(),
                cloud.name_of(5).as_deref()
            ),
            (Some("Yard"), Some("First"))
        );
        cloud.sign_out().unwrap();
        cloud
            .sign_in("me@example.org", "right", crate::DESKTOP)
            .unwrap();
        assert_eq!(
            (
                cloud.user().unwrap(),
                cloud.name_of(DEVICE).is_some(),
                cloud.name_of(5)
            ),
            (1, true, None)
        );
        world.lock().unwrap().unlisted = false;
        cloud.refresh().unwrap();
        if crate::DESKTOP {
            // V380 ends the sign-in: once it signs in again by itself, but not over and over.
            let before = world.lock().unwrap().logins;
            world.lock().unwrap().ended = true;
            assert_eq!(cloud.days(DEVICE).unwrap().len(), 2);
            assert_eq!(
                (
                    world.lock().unwrap().logins,
                    cloud.status()["ended"].clone()
                ),
                (before + 1, json!(false))
            );
            world.lock().unwrap().ended = true;
            assert_eq!(cloud.days(DEVICE).unwrap_err().text, ENDED_TEXT);
            assert_eq!(
                (
                    world.lock().unwrap().logins,
                    cloud.status()["ended"].clone()
                ),
                (before + 1, json!(true))
            );
            cloud.sign_in_saved().unwrap();
            assert_eq!(cloud.status()["ended"], false);
            // Signing out keeps the saved login, until it is forgotten.
            cloud.use_camera("main");
            cloud.choose(Some(DEVICE)).unwrap();
            cloud.sign_out().unwrap();
            assert!(!cloud.signed_in() && cloud.status()["remembered"] == true && !cloud.ready());
            assert_eq!(cloud.state().saved["chosen"]["main"], DEVICE);
            Cloud::load(&dir, Servers::pretend(port))
                .sign_in_saved()
                .unwrap();
            cloud.forget_login().unwrap();
            assert!(cloud.sign_in_saved().is_err() && cloud.status()["account"].is_null());
        }
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn small_parts() {
        assert_eq!(
            (masked("ab@x.org"), masked("someone@x.org"), masked("7")),
            ("ab•••@x.org".into(), "so•••@x.org".into(), "7•••".into())
        );
        assert_eq!((wrap("").len(), wrap("0123456789abcdef").len()), (32, 64));
        for a in [
            "10.1.1.1",
            "127.0.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "::1",
        ] {
            assert!(!outside(a.parse().unwrap()), "{a}")
        }
        assert!(outside("8.222.178.178".parse().unwrap()));
    }
}
