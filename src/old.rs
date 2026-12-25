//! V380's older cameras ("old platform"): the way in before the third generation, which `v380.rs` speaks.
//! At home the camera answers on TCP 8800. From elsewhere V380's servers name a relay, and the relay has the camera.
//!
//! V380 protects little here. The key that wraps the camera's password travels next to it, and the picture is
//! encrypted, on later firmware only, with a key V380's relay knows. Nothing v380 Viewer does can change that.
use crate::rtsp::{Audio, Code, Sink};
use crate::util::*;
use crate::v380::{adpcm_block, nals, Steer};
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub mod settings;

pub const PORT: u16 = 8800;
const WRAP_KEY: &[u8; 16] = b"macrovideo+*#!^@";
const LIST_KEY: &str = "hongshi1";
const LOGIN_JSON: u32 = 0xfe00_0300;
const LOGIN_PLAIN: u32 = 1167;
const FINE: i32 = 1001;
const PHONE: u32 = 1072;
/// From this login version on, the picture and sound are encrypted.
const SEALED: u32 = 31;
/// A picture is never larger. Anything beyond is damage.
const LARGEST: usize = 4 << 20;

/// What the camera itself wants to know about a viewer.
#[derive(Clone, PartialEq)]
pub struct Account {
    pub device: u32,
    pub user: String,
    pub password: String,
}

#[derive(Clone)]
pub struct Servers {
    pub dispatch: Vec<String>,
    pub dispatch_port: u16,
    pub json_port: u16,
    pub plain_port: u16,
}
impl Servers {
    pub fn real() -> Servers {
        Servers {
            dispatch: ["dispa1.av380.net", "47.239.177.43", "121.42.39.129"]
                .map(String::from)
                .into(),
            dispatch_port: 8000,
            json_port: 8089,
            plain_port: PORT,
        }
    }
    pub fn pretend(port: u16) -> Servers {
        Servers {
            dispatch: vec!["127.0.0.1".into()],
            dispatch_port: port,
            json_port: port,
            plain_port: port,
        }
    }
}

// ---------------------------------------------------- SD recordings ---
/// A block of the recordings list is always this long: 8 bytes of head, up to 38 recordings of 13 bytes, then zeros.
const LIST_BLOCK: usize = 512;

/// One recording on the camera's card: its id, what started it, and the wall-clock seconds it spans.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clip {
    pub id: u32,
    pub kind: u8,
    pub start: u64,
    pub end: u64,
}

/// A whole-second time as the six fields a search request wants. The cameras keep local time as if it were UTC.
fn parts(t: u64) -> [u16; 6] {
    use chrono::{Datelike, TimeZone, Timelike, Utc};
    let d = Utc
        .timestamp_opt(t as i64, 0)
        .single()
        .unwrap_or_else(|| Utc.timestamp_opt(0, 0).unwrap());
    [
        d.year() as u16,
        d.month() as u16,
        d.day() as u16,
        d.hour() as u16,
        d.minute() as u16,
        d.second() as u16,
    ]
}

// ------------------------------------------------------- small parts ---
fn wrap(data: &[u8], key: &[u8; 16]) -> Vec<u8> {
    let aes = aes::Aes128::new(GenericArray::from_slice(key));
    let pad = 16 - data.len() % 16;
    let mut out = data.to_vec();
    out.resize(data.len() + pad, pad as u8);
    for block in out.chunks_exact_mut(16) {
        aes.encrypt_block(GenericArray::from_mut_slice(block))
    }
    out
}
fn twice(data: &[u8], key: &[u8; 16]) -> Vec<u8> {
    wrap(&wrap(data, WRAP_KEY), key)
}
fn random_key() -> [u8; 16] {
    const LETTERS: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    random::<16>().map(|b| LETTERS[b as usize % 32])
}
/// The camera's password as V380's camera list has it. None when it cannot be read.
pub fn listed_password(text: &str, key: &str, version: u64) -> Option<String> {
    let mut data = unb64(text.trim())?;
    if version == 2 && !data.is_empty() {
        let key = format!("{key}{LIST_KEY}").into_bytes();
        if data.len() % 16 != 0 {
            return None;
        }
        fn open<A: BlockDecrypt + KeyInit>(data: &mut [u8], key: &[u8]) -> Option<()> {
            let aes = A::new_from_slice(key).ok()?;
            for block in data.chunks_exact_mut(16) {
                aes.decrypt_block(GenericArray::from_mut_slice(block))
            }
            Some(())
        }
        match key.len() {
            16 => open::<aes::Aes128>(&mut data, &key),
            24 => open::<aes::Aes192>(&mut data, &key),
            32 => open::<aes::Aes256>(&mut data, &key),
            _ => None,
        }?;
        let pad = *data.last()? as usize;
        if !(1..=16).contains(&pad) || data[data.len() - pad..].iter().any(|b| *b as usize != pad) {
            return None;
        }
        data.truncate(data.len() - pad);
    }
    String::from_utf8(data).ok()
}
/// A request of fixed size, filled in piece by piece.
struct Form(Vec<u8>);
impl Form {
    fn new(size: usize) -> Form {
        Form(vec![0; size])
    }
    fn bytes(mut self, at: usize, data: &[u8]) -> Form {
        self.0[at..at + data.len()].copy_from_slice(data);
        self
    }
    fn int(self, at: usize, v: u32) -> Form {
        self.bytes(at, &v.to_le_bytes())
    }
    fn short(self, at: usize, v: u16) -> Form {
        self.bytes(at, &v.to_le_bytes())
    }
    /// Text in a field of `room` bytes. The last one stays zero.
    fn text(self, at: usize, room: usize, v: &str) -> Form {
        let v = &v.as_bytes()[..v.len().min(room - 1)];
        self.bytes(at, v)
    }
}
fn int(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}
fn short(data: &[u8], at: usize) -> usize {
    u16::from_le_bytes(data[at..at + 2].try_into().unwrap()) as usize
}
fn number(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
}

// ------------------------------------------------------------- login ---
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ticket {
    handle: u32,
    session: u32,
    version: u32,
    model: u32,
}
/// The kind of camera that V380 asks for longer packets.
const LONG: u32 = 22;
/// A camera that has let this viewer in. The video itself takes another connection.
pub struct Line {
    host: String,
    port: u16,
    who: Account,
    ticket: Ticket,
    away: bool,
    /// Where the camera answers on this network, if it may be looked for there once the relay gives no video.
    home: Option<u16>,
}

enum Refusal {
    Elsewhere(Fail),
    Final(Fail),
}
use Refusal::*;
const WRONG: &str = "The camera did not accept the password V380 has for it. Open Connection settings and enter the camera's V380 number, username and password there.";
/// What V380 calls this camera besides its number. Its relays get both.
fn domain(device: u32) -> String {
    format!("{device}.nvdvr.net")
}
const WRONG_HERE: &str =
    "The camera did not accept that username and password. Check them in Settings, Connection.";

/// `value` says how it went, in its last two digits. The rest counts something else.
fn verdict(value: i32, away: bool) -> Result<(), Fail> {
    match value % 100 {
        -1 => Err(other(
            "The camera could not check the password. Try again in a minute.",
        )),
        0 | 1 => Err(Fail::new(
            Kind::Login,
            if away { WRONG } else { WRONG_HERE },
        )),
        _ => Ok(()),
    }
}

/// The relays that look after this camera, best first.
pub fn relays(s: &Servers, device: u32, allowed: &dyn Fn(&str) -> bool) -> Res<Vec<String>> {
    let key = random_key();
    let (name, ident) = (
        twice(b"", &key),
        twice(&[&device.to_le_bytes()[..], &key].concat(), &key),
    );
    let mut ask = Form::new(144)
        .short(0, 100)
        .short(2, name.len() as u16)
        .bytes(4, &name);
    let at = 4 + name.len();
    ask = ask
        .short(at, ident.len() as u16)
        .bytes(at + 2, &ident)
        .bytes(at + 2 + ident.len(), &key);
    let mut last = Fail::new(
        Kind::Unavailable,
        "V380's servers cannot be reached. Check this device's internet connection.",
    );
    // These servers often hang up without a word, so each gets a second chance.
    for host in s.dispatch.iter().chain(&s.dispatch) {
        let talk = || -> std::io::Result<Vec<u8>> {
            let mut sock = connect(host, s.dispatch_port, 6)?;
            sock.write_all(&ask.0)?;
            let mut back = vec![0; 8];
            sock.read_exact(&mut back)?;
            let count = back[6] as usize + back[7] as usize;
            back.resize(8 + 4 * count, 0);
            sock.read_exact(&mut back[8..])?;
            Ok(back)
        };
        let Ok(back) = talk() else { continue };
        if short(&back, 0) != 200 {
            last = other(format!(
                "V380 does not know a server for this camera (code {}).",
                short(&back, 0)
            ));
            continue;
        }
        let mut out: Vec<String> = vec![];
        for a in back[8..].chunks_exact(4) {
            let a = Ipv4Addr::new(a[0], a[1], a[2], a[3]).to_string();
            if allowed(&a) && !out.contains(&a) {
                out.push(a)
            }
        }
        if !out.is_empty() {
            return Ok(out);
        }
        last = other("V380 named no server for this camera.");
    }
    Err(last)
}
/// Why a relay did not connect. `value` says it; the code is mostly 1002, whatever the reason.
/// The numbers stay in the message, so that a screenshot is enough to tell the cases apart.
fn turned_down(code: i64, value: i32) -> Refusal {
    match value {
        0 | 1 => Final(Fail::new(Kind::Login, WRONG)),
        2 => Final(other("The camera could not check the password. Try again in a minute.")),
        -1 | -2 | -9 => Elsewhere(other(format!("V380 says the camera is offline. Check its power and Wi-Fi. (V380 code {code}, {value})"))),
        _ => Elsewhere(other(format!("V380's relay refused the connection (code {code}, {value})."))),
    }
}
fn relay_json(host: &str, port: u16, who: &Account) -> Result<Ticket, Refusal> {
    let key = random_key();
    let mut sealed = twice(who.password.as_bytes(), &key);
    sealed.truncate(112);
    let id = u32::from_le_bytes(random()) % 900_000 + 100;
    let body = json!({"id": id, "method": "login", "params": {"version": 31, "phoneType": PHONE, "deviceId": who.device, "domain": domain(who.device), "port": PORT,
        "accountId": 11, "username": who.user, "password": b64(&sealed), "randomKey": String::from_utf8_lossy(&key), "connectType": 0,
        "securityLevel": 1, "agora": 0, "ectx": 0, "p2pIdx": 0}}).to_string();
    let talk = || -> std::io::Result<Vec<u8>> {
        let mut sock = connect(host, port, 8)?;
        sock.write_all(
            &[
                &LOGIN_JSON.to_le_bytes()[..],
                &(body.len() as u32).to_le_bytes(),
                body.as_bytes(),
            ]
            .concat(),
        )?;
        let mut head = [0; 8];
        sock.read_exact(&mut head)?;
        let size = int(&head, 4) as usize;
        if int(&head, 0) != LOGIN_JSON || size > 1 << 16 {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut data = vec![0; size];
        sock.read_exact(&mut data)?;
        Ok(data)
    };
    let silent = |_| Elsewhere(other("V380's relay did not answer."));
    let data = talk().map_err(silent)?;
    let end = data.iter().rposition(|b| *b == b'}').map_or(0, |i| i + 1); // some end with a zero
    let reply: Value =
        serde_json::from_slice(&data[..end]).map_err(|_| Elsewhere(crate::cloud::unclear()))?;
    let (code, value) = (
        number(&reply["result"]["code"]).unwrap_or(-1),
        number(&reply["result"]["errorId"]).unwrap_or(-9) as i32,
    );
    if code != FINE as i64 {
        return Err(turned_down(code, value));
    }
    verdict(value, true).map_err(Final)?;
    let of = |k: &str| number(&reply["v380"][k]).map(|v| v as u32);
    match (of("handle"), of("session"), of("version")) {
        (Some(handle), Some(session), version) => Ok(Ticket {
            handle,
            session,
            version: version.unwrap_or(0),
            model: of("type").unwrap_or(0),
        }),
        _ => Err(Elsewhere(crate::cloud::unclear())),
    }
}
/// How relays without the JSON login are asked.
fn relay_plain(host: &str, port: u16, who: &Account) -> Result<Ticket, Refusal> {
    let key = random_key();
    let mut sealed = twice(who.password.as_bytes(), &key);
    sealed.truncate(112);
    let ask = Form::new(256)
        .int(0, LOGIN_PLAIN)
        .int(4, PHONE)
        .bytes(8, &[3])
        .int(9, 11)
        .int(13, who.device)
        .text(17, 50, &domain(who.device))
        .int(67, PORT as u32)
        .text(71, 32, &who.user)
        .bytes(103, &key)
        .bytes(119, &sealed);
    let back = question(host, port, &ask.0)
        .map_err(|_| Elsewhere(other("V380's relay did not answer.")))?;
    let result = int(&back, 4) as i32;
    if int(&back, 0) != LOGIN_PLAIN + 1 {
        return Err(Elsewhere(crate::cloud::unclear()));
    }
    if result != FINE {
        return Err(turned_down(result as i64, int(&back, 8) as i32));
    }
    verdict(int(&back, 8) as i32, true).map_err(Final)?;
    Ok(ticket(&back))
}
fn question(host: &str, port: u16, ask: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut sock = crate::link::connect(host, port, 8)?;
    sock.write_all(ask)?;
    let mut back = vec![0; 256];
    sock.read_exact(&mut back)?;
    Ok(back)
}
fn ticket(back: &[u8]) -> Ticket {
    Ticket {
        version: back[12] as u32,
        handle: int(back, 13),
        session: int(back, 17),
        model: back[123] as u32,
    }
}

/// The account as cameras get to see it: a password of more than 28 characters is sent shortened, everywhere.
fn as_sent(who: &Account) -> Account {
    let mut who = who.clone();
    if who.password.len() > 28 {
        who.password = b64(hex(&crate::cloud::md5(&who.password))[8..24].as_bytes())
    }
    who
}
/// Reach the camera through V380's relays. `allowed` says which addresses may be called,
/// `more` names further relays for when the camera is at none of the usual ones.
pub fn away(
    s: &Servers,
    who: &Account,
    allowed: &dyn Fn(&str) -> bool,
    more: &dyn Fn() -> Vec<String>,
) -> Res<Line> {
    let who = &as_sent(who);
    let mut last = None;
    let mut tried: Vec<String> = vec![];
    for again in [false, true] {
        let hosts = if again {
            more()
        } else {
            relays(s, who.device, allowed).unwrap_or_else(|e| {
                last = Some(e);
                vec![]
            })
        };
        for host in hosts {
            if tried.contains(&host) || tried.len() >= 12 {
                continue;
            }
            tried.push(host.clone());
            for (port, plain) in [(s.json_port, false), (s.plain_port, true)] {
                match if plain {
                    relay_plain(&host, port, who)
                } else {
                    relay_json(&host, port, who)
                } {
                    // The JSON port only signs in. The video is on the plain one, whichever way that went.
                    Ok(ticket) => {
                        return Ok(Line {
                            host,
                            port: s.plain_port,
                            who: who.clone(),
                            ticket,
                            away: true,
                            home: None,
                        })
                    }
                    Err(Final(e)) => return Err(e),
                    // A relay that said why is worth more than one that said nothing.
                    Err(Elsewhere(e)) => {
                        if last.is_none() || !e.text.contains("did not answer") {
                            last = Some(e)
                        }
                    }
                }
            }
        }
    }
    Err(last.unwrap_or_else(|| other("V380 named no server for this camera.")))
}
/// The camera on this network.
pub fn at_home(host: &str, port: u16, who: &Account) -> Res<Line> {
    let who = &as_sent(who);
    if !host
        .parse::<Ipv4Addr>()
        .is_ok_and(|a| a.is_private() || a.is_loopback() || a.is_link_local())
    {
        return Err(Fail::new(
            Kind::Unavailable,
            "Older V380 cameras need the camera's local IP address.",
        ));
    }
    let key = random_key();
    let mut sealed = twice(who.password.as_bytes(), &key);
    sealed.truncate(256);
    let ask = Form::new(520)
        .int(0, LOGIN_PLAIN)
        .int(4, 120)
        .bytes(8, &[31])
        .int(9, 10)
        .int(13, who.device)
        .text(
            17,
            32,
            &chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        )
        .text(49, 32, &who.user)
        .bytes(81, &key)
        .bytes(97, &sealed);
    let back = question(host, port, &ask.0).map_err(|_| {
        Fail::new(
            Kind::Unavailable,
            format!("The camera did not answer on port {port}."),
        )
    })?;
    if int(&back, 0) as i32 == -100 {
        return at_home_first(host, port, who);
    }
    if int(&back, 0) != LOGIN_PLAIN + 1 {
        return Err(other(
            "The camera gave an answer v380 Viewer does not understand.",
        ));
    }
    match int(&back, 4) as i32 {
        FINE => {}
        1011 | 1012 | 2002 => return Err(Fail::new(Kind::Login, WRONG_HERE)),
        1018 => {
            return Err(bad(
                "That V380 number belongs to another camera. Check it in Settings, Connection.",
            ))
        }
        code => {
            return Err(other(format!(
                "The camera refused the connection (code {code})."
            )))
        }
    }
    Ok(Line {
        host: host.into(),
        port,
        who: who.clone(),
        ticket: ticket(&back),
        away: false,
        home: None,
    })
}

/// The very first cameras do not know the login above, and say so with -100. They ask for the password again with the video.
fn at_home_first(host: &str, port: u16, who: &Account) -> Res<Line> {
    let ask = Form::new(520)
        .int(0, 167)
        .int(4, 120)
        .text(8, 50, &who.user)
        .text(58, 50, &who.password)
        .int(108, who.device)
        .text(
            112,
            32,
            &chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        );
    let back = question(host, port, &ask.0).map_err(|_| {
        Fail::new(
            Kind::Unavailable,
            format!("The camera did not answer on port {port}."),
        )
    })?;
    if int(&back, 0) != 168 {
        return Err(other(
            "The camera gave an answer v380 Viewer does not understand.",
        ));
    }
    let value = int(&back, 8) as i32;
    if value % 100 == -2 {
        return Err(bad(
            "That V380 number belongs to another camera. Check it in Settings, Connection.",
        ));
    }
    verdict(value, false)?;
    Ok(Line {
        host: host.into(),
        port,
        who: who.clone(),
        ticket: Ticket {
            handle: 0,
            session: 0,
            version: 0,
            model: 0,
        },
        away: false,
        home: None,
    })
}

// ------------------------------------------------- cameras saved here ---
static KNOWN: Mutex<BTreeMap<String, Account>> = Mutex::new(BTreeMap::new());
/// How to enter a saved camera, for when it has nothing but this service. None forgets it.
pub fn know(host: &str, who: Option<Account>) {
    let mut all = KNOWN.lock().unwrap();
    match who.filter(|_| !host.is_empty()) {
        Some(w) => {
            all.insert(host.into(), w);
        }
        None => {
            all.remove(host);
        }
    }
}
/// What is saved here for the camera with this number.
pub fn known(device: u32) -> Option<Account> {
    KNOWN
        .lock()
        .unwrap()
        .values()
        .find(|w| w.device == device)
        .cloned()
}
/// The number of this saved camera, when it has nothing but this service.
pub fn only(host: &str) -> Option<u32> {
    let device = KNOWN.lock().unwrap().get(host)?.device;
    (!crate::link::here(host, crate::v380::PORT)).then_some(device)
}
pub fn beside(host: &str) -> Option<Res<Line>> {
    if !crate::link::here(host, PORT) {
        return None;
    }
    Some(match KNOWN.lock().unwrap().get(host).cloned() {
        Some(who) => at_home(host, PORT, &who),
        None => Err(bad("This is an older V380 camera. Enter its V380 number and password in Settings, Connection.")),
    })
}

/// This camera on the network this device is on: where it was saved, else where V380's search call finds it.
/// None when it is not here. V380's own app looks here before it asks a relay.
pub fn nearby(who: &Account, port: u16) -> Option<Res<Line>> {
    let saved = KNOWN
        .lock()
        .unwrap()
        .iter()
        .find(|(_, w)| w.device == who.device)
        .map(|(host, _)| host.clone());
    let host = saved
        .filter(|h| crate::link::here(h, port))
        .or_else(|| crate::scan::find(who.device as u64).filter(|h| crate::link::here(h, port)))?;
    Some(at_home(&host, port, who))
}

// ------------------------------------------------------------- video ---
/// How the camera cuts its data into packets.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cut {
    Fixed,
    Loose,
    Chunks,
    /// As `Chunks`, but every packet has the same header, whatever its first byte says.
    Home,
}
/// What the packets carry besides video and sound.
#[derive(Debug, PartialEq)]
enum Piece {
    Frame { data: Vec<u8>, after_loss: bool },
    Size { firmware: Option<u8>, fast: bool },
    Nothing,
}

/// Reads from a camera that may take `limit` to say something, but not once `stop` is set. The socket itself waits only briefly.
struct Patient<'a> {
    sock: TcpStream,
    stop: &'a AtomicBool,
    limit: Duration,
}
impl Read for Patient<'_> {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        let since = Instant::now();
        loop {
            match self.sock.read(to) {
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if self.stop.load(Ordering::Relaxed) || since.elapsed() > self.limit {
                        return Err(e);
                    }
                }
                result => return result,
            }
        }
    }
}
/// Puts frames together again from their pieces.
#[derive(Default)]
struct Joiner {
    kind: u8,
    sequence: u8,
    next: usize,
    lost: bool,
    data: Vec<u8>,
}
impl Joiner {
    fn add(&mut self, kind: u8, sequence: u8, count: usize, index: usize, data: &[u8]) -> Piece {
        if index == 0
            || self.next == 0
            || (kind, sequence) != (self.kind, self.sequence)
            || index != self.next
        {
            self.lost |= self.next > 0 || index > 0;
            (self.kind, self.sequence, self.next) = (kind, sequence, 0);
            self.data.clear();
            if index > 0 {
                return Piece::Nothing;
            }
        }
        self.data.extend(data);
        self.next = index + 1;
        if self.data.len() > LARGEST {
            (self.next, self.lost) = (0, true);
            self.data.clear();
            return Piece::Nothing;
        }
        if self.next < count {
            return Piece::Nothing;
        }
        self.next = 0;
        Piece::Frame {
            data: std::mem::take(&mut self.data),
            after_loss: std::mem::take(&mut self.lost),
        }
    }
}
fn damaged() -> Fail {
    other("The camera sent damaged video.")
}
fn piece(sock: &mut impl Read, cut: Cut, joiner: &mut Joiner) -> Res<Piece> {
    let mut head = [0; 12];
    let first = if matches!(cut, Cut::Chunks | Cut::Home) {
        12
    } else {
        8
    };
    sock.read_exact(&mut head[..first])?;
    // The oldest kind sends every packet at full length, whatever is in it.
    let mut rest = vec![0; if cut == Cut::Fixed { 404 } else { 0 }];
    sock.read_exact(&mut rest)?;
    match (head[0], cut) {
        (0x7f, Cut::Chunks) | (_, Cut::Home) => {
            let (count, index, size) = (short(&head, 3), short(&head, 5), short(&head, 7));
            if size > 8000 || index > count {
                return Err(damaged());
            }
            if size == 0 && head[0] != 0x7f {
                return Ok(Piece::Nothing);
            }
            rest.resize(size, 0);
            sock.read_exact(&mut rest)?;
            Ok(joiner.add(head[1], head[2], count, index, &rest))
        }
        (0x7f, _) => {
            let (index, count, size) = (head[3] as usize, head[4] as usize, short(&head, 5));
            if size > 404 || index > count {
                return Err(damaged());
            }
            rest.resize(size, 0);
            if cut == Cut::Loose {
                sock.read_exact(&mut rest)?
            }
            Ok(joiner.add(head[1], head[2], count, index, &rest))
        }
        (0x6f, _) => Ok(Piece::Nothing),
        (0x1f, Cut::Chunks) => Ok(Piece::Size {
            firmware: Some(head[5]).filter(|v| *v > 0),
            fast: head[6] == 1,
        }),
        (0x1f, Cut::Loose) | (0x8f, Cut::Fixed) => Ok(Piece::Size {
            firmware: None,
            fast: false,
        }),
        (0x2f, Cut::Chunks) => {
            rest.resize(short(&head, 2), 0);
            sock.read_exact(&mut rest)?;
            Ok(Piece::Size {
                firmware: Some(head[1]).filter(|v| *v > 0),
                fast: rest.get(4) == Some(&1),
            })
        }
        // V380's app passes over these.
        (0x3f | 0x4f | 0x5f, Cut::Chunks) => Ok(Piece::Nothing),
        _ => Err(damaged()),
    }
}

/// The key later firmware uses: this viewer's number, then the same bytes for everyone.
fn media_key(handle: u32) -> [u8; 16] {
    let mut key = [
        0, 0, 0, 0, 0x5c, 0x79, 0x14, 0x2c, 0x46, 0x23, 0x81, 0x61, 0xf0, 0x0d, 0x80, 0x82,
    ];
    key[..4].copy_from_slice(&handle.to_le_bytes());
    key
}
/// Which stretches are encrypted depends on the camera's firmware.
fn stretches(size: usize, firmware: u8, sound: bool) -> Vec<std::ops::Range<usize>> {
    if sound {
        vec![0..size & !15]
    } else if firmware == 21 {
        vec![0..size.min(2048) & !15]
    } else {
        (0..size / 80 + 1)
            .map(|n| n * 80..n * 80 + 64)
            .filter(|r| r.end <= size)
            .collect()
    }
}
fn unseal(data: &mut [u8], key: &[u8; 16], firmware: u8, sound: bool) {
    let aes = aes::Aes128::new(GenericArray::from_slice(key));
    for part in stretches(data.len(), firmware, sound) {
        for block in data[part].chunks_exact_mut(16) {
            aes.decrypt_block(GenericArray::from_mut_slice(block))
        }
    }
}
struct Frame<'a> {
    kind: u16,
    rate: i32,
    stamp: u64,
    data: &'a mut [u8],
}
fn frame(data: &mut [u8], firmware: u8) -> Option<Frame<'_>> {
    if data.len() < 16 {
        return None;
    }
    if firmware >= 20 {
        let (kind, rate, stamp) = (
            short(data, 4) as u16,
            short(data, 6) as i16 as i32,
            u64::from_le_bytes(data[8..16].try_into().unwrap()),
        );
        return Some(Frame {
            kind,
            rate,
            stamp,
            data: &mut data[16..],
        });
    }
    let (rate, kind) = (int(data, 4) as i32, short(data, 8) as u16);
    Some(Frame {
        kind,
        rate,
        stamp: 0,
        data: &mut data[if matches!(kind, 50..=53) { 16 } else { 12 }..],
    })
}
fn has_mark(data: &[u8]) -> bool {
    data.starts_with(&[0, 0, 1]) || data.starts_with(&[0, 0, 0, 1])
}

const PCM: u16 = 21;
const ADPCM: u16 = 22;
const TURN: Duration = Duration::from_millis(100);

impl Line {
    /// The same, but when the relay gives no video, look for the camera on this network.
    pub fn or_home(self, port: u16) -> Line {
        Line {
            home: self.away.then_some(port),
            ..self
        }
    }
    /// What went wrong before the first picture, exact enough to tell from a screenshot.
    fn lost(&self, step: u8, silent: bool) -> Fail {
        let (who, t) = (
            if self.away {
                "V380's relay"
            } else {
                "The camera"
            },
            self.ticket,
        );
        other(format!(
            "{who} let v380 Viewer in, but {} (step {step}, port {}, version {}, type {}).",
            if step == 1 {
                "then could not be reached for the video"
            } else if silent {
                "sent no video"
            } else {
                "closed the connection before the video"
            },
            self.port,
            t.version,
            t.model
        ))
    }
    fn request(&self, large: bool) -> Vec<u8> {
        let (t, d, large) = (self.ticket, self.who.device, large as u32);
        let domain = domain(d);
        match (self.ticket.version >= 2, self.away) {
            (true, true) => Form::new(256)
                .int(0, 301)
                .int(4, 1002)
                .text(8, 50, &domain)
                .int(58, PORT as u32)
                .int(62, d)
                .int(66, t.handle)
                .int(70, t.session)
                .int(74, large)
                .bytes(78, &[if t.version == 32 { 21 } else { 20 }])
                .int(79, 0x1001)
                .int(83, large)
                .short(88, 0x0101)
                .bytes(90, &[1]),
            (true, false) => Form::new(256)
                .int(0, 301)
                .int(4, d)
                .short(12, if t.version == 32 { 21 } else { 20 })
                .int(14, t.handle)
                .int(22, 0x1001)
                .int(26, large)
                .short(30, 0x0101)
                .bytes(32, &[1]),
            (false, true) => Form::new(256)
                .int(0, 1002)
                .int(4, 1002)
                .text(8, 50, &domain)
                .int(58, PORT as u32)
                .text(62, 50, &self.who.user)
                .text(112, 50, &self.who.password)
                .int(162, large)
                .bytes(166, &[13])
                .int(167, 0x1001)
                .int(171, large),
            (false, false) => Form::new(256)
                .int(0, 0x1001)
                .bytes(8, &[13])
                .text(9, 32, &self.who.user)
                .text(41, 32, &self.who.password)
                .int(73, 0x1001)
                .int(77, large),
        }
        .0
    }
    /// Sign in again on the same connection, when a relay says that the ticket has run out.
    fn renew(&self, large: bool) -> Vec<u8> {
        let (t, d, key) = (self.ticket, self.who.device, random_key());
        let mut sealed = twice(self.who.password.as_bytes(), &key);
        sealed.truncate(112);
        Form::new(256)
            .int(0, 302)
            .int(4, 1002)
            .text(8, 50, &domain(d))
            .int(58, PORT as u32)
            .int(62, d)
            .text(66, 32, &self.who.user)
            .bytes(98, &key)
            .bytes(114, &sealed)
            .int(226, t.handle)
            .int(230, t.session)
            .int(234, large as u32)
            .bytes(238, &[if t.version == 32 { 21 } else { 20 }])
            .int(239, 0x1001)
            .int(243, large as u32)
            .0
    }
    /// The first 32 bytes of an answer. The oldest cameras send less, and wait.
    fn answer(&self, sock: &mut TcpStream) -> Res<Vec<u8>> {
        let mut back = vec![0; 32];
        let mut got = 0;
        sock.set_read_timeout(Some(Duration::from_secs(8)))?;
        while got < 32 {
            match sock.read(&mut back[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) if got >= 16 => break,
                Err(e) => {
                    return Err(self.lost(
                        2,
                        matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
                    ))
                }
            }
            if got >= 16 {
                sock.set_read_timeout(Some(Duration::from_millis(300)))?
            }
        }
        if got < 16 {
            return Err(self.lost(2, false));
        }
        Ok(back)
    }
    /// Ask for the video. Gives the connection, how it is cut, the firmware, whether the sound is the faster kind, and the handle in use.
    fn begin(&self, large: bool) -> Res<(TcpStream, Cut, u8, bool, u32)> {
        let lost = |step, e: std::io::Error| {
            self.lost(
                step,
                matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
            )
        };
        let mut sock = if self.away {
            connect(&self.host, self.port, 8)
        } else {
            crate::link::connect(&self.host, self.port, 8)
        }
        .map_err(|e| lost(1, e))?;
        sock.write_all(&self.request(large))
            .map_err(|e| lost(2, e))?;
        let mut back = self.answer(&mut sock)?;
        let mut handle = self.ticket.handle;
        if self.ticket.version >= 2
            && self.away
            && int(&back, 0) == 401
            && int(&back, 4) == 101
            && matches!(int(&back, 8) as i32, -11 | -12)
        {
            sock.write_all(&self.renew(large)).map_err(|e| lost(2, e))?;
            back = self.answer(&mut sock)?;
            if (int(&back, 0), int(&back, 4)) != (402, 100) {
                return Err(other(format!(
                    "V380's relay did not renew the sign-in (code {}, {}).",
                    int(&back, 0) as i32,
                    int(&back, 4) as i32
                )));
            }
            handle = int(&back, 17);
            back = Form::new(32)
                .int(0, 401)
                .int(4, FINE as u32)
                .bytes(12, &back[12..13])
                .0;
        }
        let (newer, result) = (self.ticket.version >= 2, int(&back, 4) as i32);
        let refused = |code: i32| match code {
            // With a ticket the password was accepted before. This says that the ticket has run out.
            -11 | -12 if !newer => {
                Fail::new(Kind::Login, if self.away { WRONG } else { WRONG_HERE })
            }
            _ => other(format!("The camera refused to send video (code {code}).")),
        };
        let expected = match (newer, self.away) {
            (true, _) => 401,
            (false, true) => 2002,
            _ => 0x1001,
        };
        if int(&back, 0) != expected {
            return Err(refused(int(&back, 0) as i32));
        }
        // V380's app takes every other answer for a yes. Relays say 1001 or 100, cameras at home 402.
        if newer && (result == 101 || result < 0) {
            return Err(refused(if result == 101 {
                int(&back, 8) as i32
            } else {
                result
            }));
        }
        if !newer && self.away && result == 101 {
            return Err(refused(int(&back, 8) as i32));
        }
        // Relays send up to 256 bytes here, and always do for newer firmware. What comes after those would be video, but only once it is asked for.
        let full =
            newer && self.away && result == FINE && back[12] >= 21 && handle == self.ticket.handle;
        sock.set_read_timeout(Some(Duration::from_millis(if full { 3000 } else { 300 })))?;
        let mut more = [0; 224];
        let mut extra = 0;
        while extra < more.len() {
            match sock.read(&mut more[extra..]) {
                Ok(n) if n > 0 => extra += n,
                _ => break,
            }
        }
        let start = Form::new(256);
        let start = if newer {
            start
                .int(
                    0,
                    if self.away && self.ticket.model == LONG {
                        333
                    } else {
                        303
                    },
                )
                .int(4, 0x3001)
        } else if self.away {
            start.int(0, 1003).int(4, 0x3001)
        } else {
            start.int(0, 0x2001).int(4, 0x3001)
        };
        sock.write_all(&start.0).map_err(|e| lost(3, e))?;
        sock.set_read_timeout(Some(Duration::from_secs(if self.away { 6 } else { 12 })))?;
        let kind = back[12];
        Ok(match (newer, self.away) {
            (true, true) => (sock, Cut::Chunks, kind, false, handle),
            // Always the newer kind of frame here. The firmware tells how they are encrypted.
            (true, false) => {
                let (f, fast) = (short(&back, 8).clamp(20, 255) as u8, back[22] == 1);
                (sock, Cut::Home, f, fast, handle)
            }
            (false, true) if kind >= 13 => (sock, Cut::Chunks, 13, false, handle),
            (false, true) if kind == 2 => (sock, Cut::Loose, 13, false, handle),
            _ => match int(&back, 16) {
                v if v >= 13 && !self.away => (sock, Cut::Chunks, 13, false, handle),
                2 if !self.away => (sock, Cut::Loose, 13, false, handle),
                _ => (sock, Cut::Fixed, 13, false, handle),
            },
        })
    }
    /// A request for the list of recordings between two times, over the relay. `client` is the viewer kind claimed at offset 4.
    fn seek_request(&self, start: u64, end: u64, client: u32) -> Vec<u8> {
        let (t, d) = (self.ticket, self.who.device);
        let mut f = Form::new(256)
            .int(0, 361)
            .int(4, client)
            .text(8, 50, &domain(d))
            .int(58, PORT as u32)
            .int(62, d)
            .int(66, t.handle)
            .bytes(70, &[0, 0]); // channel 0, every type
        for (base, when) in [(72usize, parts(start)), (92, parts(end))] {
            for (i, v) in when.iter().enumerate() {
                f = f.short(base + i * 2, *v)
            }
        }
        f.0
    }
    /// Pull every 462 list block out of a drained buffer. Entries are 13 bytes: id, type, start, end.
    /// Returns whether the last block has arrived completely.
    fn harvest(buf: &[u8], into: &mut BTreeMap<u32, Clip>) -> bool {
        let mut i = 0;
        let mut done = false;
        while i + 8 <= buf.len() {
            match int(buf, i) {
                2000 => {
                    i += 16;
                    continue;
                } // relay keep-alive
                461 => {
                    i += 32;
                    continue;
                } // search accepted
                462 => {
                    let (flag, n) = (short(buf, i + 4), short(buf, i + 6).min(38));
                    if flag == 12 && i + LIST_BLOCK <= buf.len() {
                        done = true
                    }
                    for k in 0..n {
                        let o = i + 8 + k * 13;
                        if o + 13 > buf.len() {
                            break;
                        }
                        let id = int(buf, o);
                        if (id as i32) <= 0 {
                            continue;
                        }
                        let (start, end) = (int(buf, o + 5) as u64, int(buf, o + 9) as u64);
                        if end >= start {
                            into.insert(
                                id,
                                Clip {
                                    id,
                                    kind: buf[o + 4],
                                    start,
                                    end,
                                },
                            );
                        }
                    }
                    i += LIST_BLOCK;
                }
                460 => {
                    done = true;
                    i += 8
                } // end of list
                _ => i += 4,
            }
        }
        done
    }
    /// The recordings on the card between two times (whole seconds, camera clock), newest last. Over the relay.
    pub fn search(&self, start: u64, end: u64, stop: &AtomicBool) -> Res<Vec<Clip>> {
        let mut sock = crate::util::connect(&self.host, self.port, 8).map_err(|e| {
            self.lost(
                1,
                matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
            )
        })?;
        sock.write_all(&self.seek_request(start, end, 1002))
            .map_err(|_| self.lost(2, false))?;
        sock.set_read_timeout(Some(Duration::from_millis(900)))?;
        let (mut buf, mut all, mut chunk) = (vec![], BTreeMap::new(), [0u8; 8192]);
        let (deadline, mut asked, mut quiet) = (Instant::now() + Duration::from_secs(20), false, 0);
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            match sock.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    quiet = 0
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    quiet += 1;
                    if asked && quiet >= 3 {
                        break;
                    }
                }
                Err(_) => break,
            }
            // The camera waits for a nudge (362) before it streams the blocks.
            if !asked
                && (buf.chunks(4).any(|c| c.len() == 4 && int(c, 0) == 461) || buf.len() > 200)
            {
                sock.write_all(&Form::new(32).int(0, 362).0)
                    .map_err(|_| self.lost(3, false))?;
                asked = true;
            }
            if Self::harvest(&buf, &mut all) || Instant::now() > deadline || all.len() > 20_000 {
                break;
            }
        }
        Self::harvest(&buf, &mut all);
        let mut clips: Vec<Clip> = all.into_values().collect();
        clips.sort_by_key(|c| c.start);
        Ok(clips)
    }

    /// A playback request for one recording, over the relay. The clock is where to begin inside it.
    fn play_request(&self, id: u32, clock: u64) -> Vec<u8> {
        use chrono::{Datelike, TimeZone, Timelike, Utc};
        let (t, d) = (self.ticket, self.who.device);
        let w = Utc
            .timestamp_opt(clock as i64, 0)
            .single()
            .unwrap_or_else(|| Utc.timestamp_opt(0, 0).unwrap());
        Form::new(256)
            .int(0, 363)
            .int(4, 1002)
            .text(8, 50, &domain(d))
            .int(58, PORT as u32)
            .int(62, d)
            .int(66, t.handle)
            .int(70, id)
            .short(74, w.year() as u16)
            .bytes(
                76,
                &[
                    w.month() as u8,
                    w.day() as u8,
                    w.hour() as u8,
                    w.minute() as u8,
                    w.second() as u8,
                ],
            )
            .0
    }
    /// The 364 "start" message: begin streaming this recording at `clock`.
    fn play_start(&self, id: u32, clock: u64) -> Vec<u8> {
        use chrono::{Datelike, TimeZone, Timelike, Utc};
        let w = Utc
            .timestamp_opt(clock as i64, 0)
            .single()
            .unwrap_or_else(|| Utc.timestamp_opt(0, 0).unwrap());
        Form::new(32)
            .int(0, 364)
            .bytes(4, &[1, 0])
            .short(6, 200)
            .int(8, 0)
            .int(12, id)
            .short(16, w.year() as u16)
            .bytes(
                18,
                &[
                    w.month() as u8,
                    w.day() as u8,
                    w.hour() as u8,
                    w.minute() as u8,
                    w.second() as u8,
                ],
            )
            .0
    }
    /// The 364 "keep going" message: tell the camera how far the viewer has read, so it sends more.
    fn play_ack(&self, id: u32, note: u8, frame: u16, counter: u16) -> Vec<u8> {
        Form::new(32)
            .int(0, 364)
            .bytes(4, &[2, note])
            .short(6, 200)
            .short(8, frame)
            .int(12, id)
            .short(23, counter)
            .0
    }
    /// The 364 "stop" message.
    fn play_stop(&self, id: u32) -> Vec<u8> {
        Form::new(32).int(0, 364).bytes(4, &[3, 0]).int(12, id).0
    }
    /// Raw capture of a playback: send 363, read the reply, send 364-start, and return the first bytes of the stream.
    #[doc(hidden)]
    pub fn replay_raw(&self, id: u32, clock: u64) -> std::io::Result<(i32, u16, u16, Vec<u8>)> {
        let mut sock = crate::util::connect(&self.host, self.port, 8)?;
        sock.write_all(&self.play_request(id, clock))?;
        sock.set_read_timeout(Some(Duration::from_millis(1500)))?;
        let (mut hdr, mut chunk) = (vec![], [0u8; 8192]);
        let mut reply = (0i32, 0u16, 0u16);
        let deadline = Instant::now() + Duration::from_secs(8);
        // Read until the 463 reply shows among the keep-alives.
        loop {
            match sock.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => hdr.extend_from_slice(&chunk[..n]),
                Err(_) => {}
            }
            if let Some(o) = (0..hdr.len().saturating_sub(8)).find(|&o| int(&hdr, o) == 463) {
                reply = (
                    int(&hdr, o + 4) as i32,
                    short(&hdr, o + 14) as u16,
                    short(&hdr, o + 16) as u16,
                );
                break;
            }
            if Instant::now() > deadline {
                break;
            }
        }
        sock.write_all(&self.play_start(id, clock))?;
        let mut body = vec![];
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            match sock.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&chunk[..n]),
                Err(_) => {}
            }
            if body.len() > 16_000 || Instant::now() > deadline {
                break;
            }
        }
        let _ = sock.write_all(&self.play_stop(id));
        Ok((reply.0, reply.1, reply.2, body))
    }

    /// Play one recording from the card into `sink`, from time `from` (camera clock seconds), until it ends or `stop` is set.
    /// `firmware` picks how the encrypted pictures are unwrapped; 20 suits current cameras. A camera that is still busy
    /// with another recording says nothing: `patience` is how long to wait for its answer.
    pub fn replay(
        &self,
        id: u32,
        from: u64,
        firmware: u8,
        patience: Duration,
        stop: &AtomicBool,
        sink: &mut dyn Sink,
    ) -> Res<()> {
        let debug = std::env::var("V380VIEWER_SD_DEBUG").is_ok();
        let mut sock = crate::util::connect(&self.host, self.port, 8).map_err(|e| {
            self.lost(
                1,
                matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
            )
        })?;
        sock.write_all(&self.play_request(id, from))
            .map_err(|_| self.lost(2, false))?;
        sock.set_read_timeout(Some(Duration::from_millis(100)))?;
        let source = Patient { sock: sock.try_clone()?, stop, limit: patience };
        let mut reader = std::io::BufReader::with_capacity(1 << 16, source);
        // Wait for the 463 reply among the keep-alives.
        let mut head = [0u8; 8];
        let start = Instant::now();
        loop {
            reader
                .read_exact(&mut head)
                .map_err(|_| self.lost(2, true))?;
            if start.elapsed() > patience || stop.load(Ordering::Relaxed) {
                return Err(other("The camera did not answer the playback request."));
            }
            match int(&head, 0) {
                2000 => {
                    let mut rest = [0u8; 8];
                    let _ = reader.read_exact(&mut rest);
                } // 16-byte keep-alive
                463 => {
                    let result = int(&head, 4) as i32; // result sits right after the 463 marker
                    let mut rest = [0u8; 56]; // the reply is 64 bytes; drain the remainder
                    reader
                        .read_exact(&mut rest)
                        .map_err(|_| self.lost(2, true))?;
                    if debug {
                        eprintln!("[sd] 463 reply result={result}");
                    }
                    if result != 1000 && result != FINE {
                        return Err(other(format!(
                            "The camera would not play that recording (code {result})."
                        )));
                    }
                    break;
                }
                _ => {}
            }
        }
        sock.write_all(&self.play_start(id, from))
            .map_err(|_| self.lost(3, false))?;
        sink.ready(None, "");
        reader.get_mut().limit = Duration::from_secs(10);
        let result = self.follow(id, firmware, &mut reader, &sock, sink);
        let _ = sock.write_all(&self.play_stop(id));
        result
    }
    /// The pictures of a playback, until it ends or is stopped.
    fn follow(
        &self,
        id: u32,
        firmware: u8,
        reader: &mut std::io::BufReader<Patient>,
        mut sock: &TcpStream,
        sink: &mut dyn Sink,
    ) -> Res<()> {
        let debug = std::env::var("V380VIEWER_SD_DEBUG").is_ok();
        let stop = reader.get_ref().stop;
        let mut head = [0u8; 8];
        let (key, sealed) = (media_key(self.ticket.handle), self.ticket.version >= SEALED);
        let (mut n_data, mut n_ack, mut n_other, mut n_frames, mut n_marked) =
            (0u32, 0u32, 0u32, 0u32, 0u32);
        let mut sorter = crate::mp4::Sorter::default();
        let (mut pending, mut whole, mut first_ts, mut shown) =
            (Vec::<u8>::new(), false, None::<u64>, 0u32);
        let (mut note, mut counter, mut frame_id) = (0u8, 0u16, 0u16);
        let (mut acked, mut fed) = (Instant::now(), Instant::now());
        while !stop.load(Ordering::Relaxed) {
            reader.read_exact(&mut head).map_err(|e| {
                if shown == 0 {
                    self.lost(
                        3,
                        matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
                    )
                } else {
                    other("The recording ended.")
                }
            })?;
            let size = short(&head, 4);
            match (int(&head, 0), head[0]) {
                (2000, _) => {
                    let mut rest = [0u8; 8];
                    reader.read_exact(&mut rest)?;
                } // keep-alive
                (_, 0x7f) => {
                    n_data += 1;
                    fed = Instant::now();
                    note = head[1];
                    counter = short(&head, 2) as u16;
                    if size > 0 {
                        let mut body = vec![0u8; size];
                        reader.read_exact(&mut body)?;
                        pending.extend_from_slice(&body);
                    }
                }
                (_, 0x6f) => {
                    n_ack += 1;
                    sock.write_all(&self.play_ack(id, note, frame_id, counter))?;
                    acked = Instant::now();
                }
                (_, 0xef) => {
                    if debug {
                        eprintln!("[sd] end-of-recording (ef)");
                    }
                    break;
                }
                _ => {
                    n_other += 1;
                    if debug && n_other <= 6 {
                        eprintln!("[sd] other packet {:02x} size={size}", head[0]);
                    }
                    if size > 0 && size <= 65535 {
                        let mut skip = vec![0u8; size];
                        let _ = reader.read_exact(&mut skip);
                    }
                }
            }
            // Signs of life alone are no recording.
            if fed.elapsed() > Duration::from_secs(15) {
                return Err(other("The recording ended."));
            }
            if acked.elapsed() > Duration::from_millis(700) {
                let _ = sock.write_all(&self.play_ack(id, note, frame_id, counter));
                acked = Instant::now();
            }
            // Cut whole inner frames out of what has arrived.
            while pending.len() >= 22 {
                let fsize = int(&pending, 18) as usize;
                if fsize > LARGEST || pending.len() < 22 + fsize {
                    if fsize > LARGEST {
                        pending.clear()
                    }
                    break;
                }
                let (kind, ts) = (
                    short(&pending, 4) as u16,
                    u64::from_le_bytes(pending[10..18].try_into().unwrap()),
                );
                frame_id = int(&pending, 0) as u16;
                n_frames += 1;
                if debug && n_frames <= 8 {
                    eprintln!("[sd] frame kind={kind} size={fsize} ts={ts}");
                }
                let mut body: Vec<u8> = pending[22..22 + fsize].to_vec();
                pending.drain(..22 + fsize);
                if matches!(kind, 21 | 22) {
                    continue;
                } // sound: skipped for playback
                let before = has_mark(&body);
                if sealed && !has_mark(&body) {
                    unseal(&mut body, &key, firmware, false)
                }
                if !has_mark(&body) {
                    if debug && n_frames <= 8 {
                        eprintln!(
                            "[sd]   no start code (before_unseal={before}) head={:02x?}",
                            &body[..body.len().min(8)]
                        );
                    }
                    whole = false;
                    continue;
                }
                n_marked += 1;
                let parts = nals(&body);
                let crate::mp4::Sorted {
                    params,
                    picture,
                    key: first,
                } = sorter.sort(&parts);
                if let Some(p) = params {
                    sink.params(p)
                }
                if picture.is_empty() {
                    continue;
                }
                whole |= first;
                if !whole {
                    continue;
                }
                let at = first_ts.get_or_insert_with(|| {
                    sink.began(ts);
                    ts
                });
                let time = ts
                    .saturating_sub(*at)
                    .saturating_mul(90)
                    .min(u32::MAX as u64) as u32;
                sink.picture(&picture, time, first);
                shown += 1;
            }
        }
        if debug {
            eprintln!("[sd] data={n_data} acks={n_ack} other={n_other} frames={n_frames} marked={n_marked} shown={shown} pending_left={}", pending.len());
        }
        if shown == 0 {
            return Err(other("No pictures came from that recording."));
        }
        Ok(())
    }

    /// Show the camera's video until the connection ends or `stop` is set. `quality` as in `v380::play`.
    pub fn play(
        &self,
        quality: u8,
        stop: &AtomicBool,
        sink: &mut dyn Sink,
        steer: &Steer,
    ) -> Res<()> {
        let start = Instant::now();
        let mut shown = 0;
        // Relays drop the first connections now and then. V380's app simply asks again.
        let why = loop {
            match self.once(quality, stop, sink, steer, &mut shown) {
                Err(e)
                    if self.away
                        && shown == 0
                        && e.kind != Kind::Login
                        && !stop.load(Ordering::Relaxed) =>
                {
                    if start.elapsed() > Duration::from_secs(10) {
                        break e;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
                result => return result,
            }
        };
        match self.home.and_then(|port| nearby(&self.who, port)) {
            Some(line) => line
                .and_then(|l| l.once(quality, stop, sink, steer, &mut shown))
                .map_err(|e| {
                    if shown == 0 {
                        other(format!("{} On this Wi-Fi: {}", why.text, e.text))
                    } else {
                        e
                    }
                }),
            None => Err(why),
        }
    }
    fn once(
        &self,
        quality: u8,
        stop: &AtomicBool,
        sink: &mut dyn Sink,
        steer: &Steer,
        shown: &mut u32,
    ) -> Res<()> {
        let (mut sock, cut, firmware, fast, handle) = self.begin(quality > 1)?;
        let result = self.watch(
            &mut sock, cut, firmware, fast, handle, stop, sink, steer, shown,
        );
        let _ = sock.shutdown(Shutdown::Both);
        result
    }
    #[allow(clippy::too_many_arguments)]
    fn watch(
        &self,
        sock: &mut TcpStream,
        cut: Cut,
        mut firmware: u8,
        mut fast: bool,
        handle: u32,
        stop: &AtomicBool,
        sink: &mut dyn Sink,
        steer: &Steer,
        shown: &mut u32,
    ) -> Res<()> {
        let mut reader = std::io::BufReader::with_capacity(1 << 15, sock.try_clone()?);
        let (mut joiner, key, start, mut turned) = (
            Joiner::default(),
            media_key(handle),
            Instant::now(),
            Instant::now(),
        );
        let (mut whole, mut heard, mut clock, mut any) =
            (false, None::<Option<Audio>>, 0u64, Instant::now());
        let mut asked;
        let mut sorter = crate::mp4::Sorter::default();
        let puzzle = |f: u8, kind: u16, d: &[u8]| {
            other(format!("The camera's video could not be read (version {}, type {}, firmware {f}, frame {kind}, starts {}).",
            self.ticket.version, self.ticket.model, hex(&d[..d.len().min(6)])))
        };
        // Nothing heard yet. The first piece of sound says what it is.
        sink.ready(None, "");
        while !stop.load(Ordering::Relaxed) {
            if turned.elapsed() >= TURN {
                if let Some(way) = steer.next() {
                    turned = Instant::now();
                    sock.write_all(&turn(way))?;
                }
            }
            if let Some(order) = steer.next_order(self.who.device) {
                sock.write_all(&order.packet)?;
                order.done();
            }
            if any.elapsed() > Duration::from_secs(15) {
                return Err(other(if *shown == 0 {
                    "The camera sent no video."
                } else {
                    "The video stopped."
                }));
            }
            asked = Instant::now();
            let got = piece(&mut reader, cut, &mut joiner);
            // Before the first picture, say how it ended.
            let ended = |e: Fail| {
                if *shown == 0
                    && e.text == Fail::from(std::io::Error::from(ErrorKind::UnexpectedEof)).text
                {
                    self.lost(3, asked.elapsed() > Duration::from_secs(5))
                } else {
                    e
                }
            };
            let mut data = match got.map_err(ended)? {
                Piece::Frame { data, after_loss } => {
                    if after_loss {
                        whole = false
                    }
                    data
                }
                Piece::Size {
                    firmware: f,
                    fast: s,
                } => {
                    if let Some(f) = f {
                        firmware = f
                    }
                    fast |= s;
                    continue;
                }
                Piece::Nothing => continue,
            };
            let Some(f) = frame(&mut data, firmware) else {
                continue;
            };
            let sealed = self.ticket.version >= SEALED && firmware >= 20;
            match f.kind {
                21..=26 => {
                    if sealed {
                        unseal(f.data, &key, firmware, true)
                    }
                    let format = matches!(f.kind, PCM | ADPCM).then(|| Audio::Plain {
                        code: Code::Pcm { big: false },
                        rate: if fast { 16000 } else { 8000 },
                        channels: 1,
                    });
                    if heard.as_ref() != Some(&format) {
                        sink.ready(
                            format.as_ref(),
                            &if format.is_some() {
                                String::new()
                            } else {
                                format!("V380 type {}", f.kind)
                            },
                        );
                        heard = Some(format.clone());
                    }
                    let Some(format) = format else { continue };
                    if f.kind == PCM {
                        sink.audio(&format, f.data)
                    } else {
                        sink.audio(
                            &format,
                            &adpcm_block(f.data)
                                .iter()
                                .flat_map(|s| s.to_le_bytes())
                                .collect::<Vec<_>>(),
                        )
                    }
                }
                91..=96 => {}
                _ => {
                    if sealed && !has_mark(f.data) {
                        unseal(f.data, &key, firmware, false)
                    }
                    if !has_mark(f.data) {
                        whole = false;
                        if *shown == 0 && start.elapsed() > Duration::from_secs(15) {
                            return Err(puzzle(firmware, f.kind, f.data));
                        }
                        continue;
                    }
                    let parts = nals(f.data);
                    let crate::mp4::Sorted {
                        params,
                        picture,
                        key: first,
                    } = sorter.sort(&parts);
                    if let Some(p) = params {
                        sink.params(p)
                    }
                    if picture.is_empty() {
                        continue;
                    }
                    whole |= first;
                    any = Instant::now();
                    if !whole {
                        continue;
                    }
                    // Older firmware sends no time, only how many pictures a second to expect.
                    clock += 90_000
                        / if (1..=60).contains(&f.rate) {
                            f.rate as u64
                        } else {
                            15
                        };
                    sink.picture(
                        &picture,
                        if f.stamp > 0 {
                            f.stamp.wrapping_mul(90)
                        } else {
                            clock
                        } as u32,
                        first,
                    );
                    *shown += 1;
                }
            }
        }
        Ok(())
    }
}
/// 1 up, 2 down, 3 left, 4 right.
fn turn(way: u8) -> Vec<u8> {
    let (side, height) = match way {
        1 => (1000, 1003),
        2 => (1000, 1004),
        3 => (1001, 1000),
        _ => (1002, 1000),
    };
    Form::new(16)
        .int(0, 0xaa)
        .short(4, 1000)
        .short(6, 1000)
        .short(8, side)
        .short(10, height)
        .short(14, 1)
        .0
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Arc;
    const SPS: [u8; 24] = [
        0x27, 0x4d, 0xe0, 0x28, 0x8d, 0x68, 0x05, 0x00, 0x7e, 0x9d, 0x24, 0x7e, 0x68, 0xc9, 0x2c,
        0x81, 0x3d, 0xb6, 0x93, 0x0e, 0x68, 0xe8, 0x4e, 0xc8,
    ];

    /// One pretend camera, behind a pretend dispatch server and relay, and at home. All on one port, told apart by the first bytes.
    pub struct World {
        pub user: String,
        pub password: String,
        pub logins: u32,
        pub version: u32,
        pub firmware: u8,
        pub kind: u8,
        pub json: bool,
        pub offline: bool,
        pub model: u8,
        pub drops: u32,
        pub expired: bool,
        /// Real H.264 key pictures to show in place of made-up ones.
        pub film: Vec<Vec<u8>>,
        pub turns: Vec<[u8; 16]>,
        pub asked: Vec<Vec<u8>>,
        pub card: Card,
    }
    /// The pretend camera's memory card. Like the real ones, it plays one recording at a time and leaves a second viewer without an answer.
    #[derive(Default)]
    pub struct Card {
        pub clips: Vec<Clip>,
        /// The pictures of every recording, and whether each stands alone.
        pub film: Vec<(Vec<u8>, bool)>,
        /// Milliseconds from one picture to the next, and how long the camera takes to send one.
        pub step: u64,
        pub pause: u64,
        /// Plays every recording from its beginning, whatever it was asked.
        pub stubborn: bool,
        pub busy: bool,
        /// The recording and the second in it, of every playback.
        pub plays: Vec<(u32, u64)>,
    }
    impl Default for World {
        fn default() -> World {
            World {
                user: "keeper".into(),
                password: "gate-key-1".into(),
                logins: 0,
                version: 31,
                firmware: 20,
                kind: 0,
                json: true,
                offline: false,
                model: 0,
                drops: 0,
                expired: false,
                film: vec![],
                turns: vec![],
                asked: vec![],
                card: Card::default(),
            }
        }
    }
    pub type Shared = Arc<Mutex<World>>;
    const DEVICE: u32 = 5;
    const HANDLE: u32 = 0x8123_4567;
    fn open(data: &[u8], key: &[u8]) -> Vec<u8> {
        let mut data = data.to_vec();
        for key in [key, WRAP_KEY] {
            let aes = aes::Aes128::new(GenericArray::from_slice(key));
            for b in data.chunks_exact_mut(16) {
                aes.decrypt_block(GenericArray::from_mut_slice(b))
            }
            data.truncate(data.len() - *data.last().unwrap() as usize);
        }
        data
    }
    fn list_card(c: &mut TcpStream, world: &Shared) -> std::io::Result<()> {
        c.write_all(&Form::new(32).int(0, 461).0)?;
        let mut nudge = [0; 32];
        c.read_exact(&mut nudge)?;
        assert_eq!(int(&nudge, 0), 362);
        let clips = world.lock().unwrap().card.clips.clone();
        let mut block = Form::new(LIST_BLOCK)
            .int(0, 462)
            .short(4, 12)
            .short(6, clips.len() as u16);
        for (i, clip) in clips.iter().enumerate() {
            let at = 8 + i * 13;
            block = block
                .int(at, clip.id)
                .int(at + 5, clip.start as u32)
                .int(at + 9, clip.end as u32);
        }
        c.write_all(&block.0)
    }
    fn play_card(c: &mut TcpStream, world: &Shared, q: &[u8]) -> std::io::Result<()> {
        let clock = |d: &[u8]| {
            let day = chrono::NaiveDate::from_ymd_opt(short(d, 0) as i32, d[2] as u32, d[3] as u32);
            let time = day.and_then(|t| t.and_hms_opt(d[4] as u32, d[5] as u32, d[6] as u32));
            time.unwrap().and_utc().timestamp() as u64
        };
        let (id, at) = (int(q, 70), clock(&q[74..81]));
        c.write_all(&Form::new(64).int(0, 463).int(4, 1000).0)?;
        let mut start = [0; 32];
        c.read_exact(&mut start)?;
        assert_eq!((int(&start, 0), start[4], int(&start, 12)), (364, 1, id));
        assert_eq!(clock(&start[16..23]), at);
        let (film, step, pause, first, began) = {
            let mut w = world.lock().unwrap();
            let began = w.card.clips.iter().find(|r| r.id == id).unwrap().start;
            w.card.plays.push((id, at - began));
            let wanted = if w.card.stubborn { 0 } else { (at - began) * 1000 / w.card.step };
            // A recording can only begin at a picture that stands alone.
            let first = (0..=wanted as usize).rev().find(|i| w.card.film.get(*i).is_some_and(|f| f.1));
            (w.card.film.clone(), w.card.step, w.card.pause, first.unwrap_or(0), began)
        };
        for (i, (picture, _)) in film.iter().enumerate().skip(first) {
            let frame = Form::new(22)
                .int(0, i as u32)
                .short(4, 0)
                .bytes(10, &(began * 1000 + i as u64 * step).to_le_bytes())
                .int(18, picture.len() as u32)
                .0;
            for part in [frame, picture.clone()].concat().chunks(1400) {
                let head = Form::new(8).bytes(0, &[0x7f, 1]).short(4, part.len() as u16);
                c.write_all(&[head.0, part.to_vec()].concat())?;
            }
            std::thread::sleep(Duration::from_millis(pause));
        }
        c.write_all(&Form::new(8).bytes(0, &[0xef]).0)
    }
    pub fn serve(mut c: TcpStream, world: Shared) {
        let mut head = [0; 4];
        if c.read_exact(&mut head).is_err() {
            return;
        }
        let command = u32::from_le_bytes(head);
        let take = |c: &mut TcpStream, size: usize| {
            let mut all = head.to_vec();
            all.resize(size, 0);
            c.read_exact(&mut all[4..]).unwrap();
            all
        };
        if command & 0xffff == 100 {
            let q = take(&mut c, 144);
            let one = short(&q, 2);
            let two = short(&q, 4 + one);
            let key = &q[6 + one + two..22 + one + two];
            assert!(open(&q[4..4 + one], key).is_empty());
            assert_eq!(
                open(&q[6 + one..6 + one + two], key),
                [&DEVICE.to_le_bytes()[..], key].concat()
            );
            let mut back = vec![0; 64];
            back[..8].copy_from_slice(&[200, 0, 0, 0, 0, 0, 1, 1]);
            back[8..16].copy_from_slice(&[127, 0, 0, 1, 127, 0, 0, 1]);
            return c.write_all(&back).unwrap();
        }
        let judge = |user: &str, password: &[u8]| {
            let mut w = world.lock().unwrap();
            w.logins += 1;
            if user != w.user {
                100
            } else if password != w.password.as_bytes() {
                101
            } else {
                103
            }
        };
        let text = |d: &[u8]| {
            String::from_utf8(d.iter().take_while(|b| **b != 0).copied().collect()).unwrap()
        };
        let version = world.lock().unwrap().version;
        match command {
            LOGIN_JSON => {
                if !world.lock().unwrap().json {
                    return;
                }
                let size = int(&take(&mut c, 8), 4) as usize;
                let mut body = vec![0; size];
                c.read_exact(&mut body).unwrap();
                let q: Value = serde_json::from_slice(&body).unwrap();
                let p = &q["params"];
                assert_eq!(
                    (&q["method"], &p["deviceId"], &p["port"]),
                    (&json!("login"), &json!(DEVICE), &json!(8800))
                );
                assert_eq!(p["domain"], "5.nvdvr.net");
                let out = if world.lock().unwrap().offline { json!({"id": q["id"], "result": {"code": 1002, "errorId": -1}}) } else {
                    let value = judge(p["username"].as_str().unwrap(), &open(&unb64(p["password"].as_str().unwrap()).unwrap(), p["randomKey"].as_str().unwrap().as_bytes()));
                    json!({"id": q["id"], "result": {"code": 1001, "errorId": value}, "v380": {"handle": HANDLE as i32, "session": 77, "version": version, "type": world.lock().unwrap().model}})
                }.to_string();
                c.write_all(
                    &[
                        &LOGIN_JSON.to_le_bytes()[..],
                        &(out.len() as u32 + 1).to_le_bytes(),
                        out.as_bytes(),
                        &[0],
                    ]
                    .concat(),
                )
                .unwrap();
            }
            LOGIN_PLAIN => {
                let mut q = take(&mut c, 256);
                let home = int(&q, 4) == 120;
                if home {
                    q.resize(520, 0);
                    c.read_exact(&mut q[256..]).unwrap()
                } else {
                    assert_eq!(text(&q[17..67]), "5.nvdvr.net")
                }
                if home && version == 0 {
                    return c
                        .write_all(&Form::new(256).int(0, -100i32 as u32).0)
                        .unwrap();
                }
                let (user, key, sealed) = if home {
                    (49, 81, &q[97..])
                } else {
                    (71, 103, &q[119..231])
                };
                assert_eq!(int(&q, 13), DEVICE);
                let sealed =
                    &sealed[..sealed.iter().rposition(|b| *b != 0).unwrap() / 16 * 16 + 16];
                if !home && world.lock().unwrap().offline {
                    return c
                        .write_all(
                            &Form::new(256)
                                .int(0, 1168)
                                .int(4, 1002)
                                .int(8, -1i32 as u32)
                                .0,
                        )
                        .unwrap();
                }
                let value = judge(&text(&q[user..user + 32]), &open(sealed, &q[key..key + 16]));
                let result = if home {
                    [1011, 1012, 0, 1001][value as usize - 100]
                } else {
                    1001
                };
                c.write_all(
                    &Form::new(256)
                        .int(0, 1168)
                        .int(4, result)
                        .int(8, value)
                        .bytes(12, &[version as u8])
                        .int(13, HANDLE)
                        .int(17, 77)
                        .bytes(123, &[world.lock().unwrap().model])
                        .0,
                )
                .unwrap();
            }
            361 => {
                take(&mut c, 256);
                let _ = list_card(&mut c, &world);
            }
            363 => {
                let q = take(&mut c, 256);
                if std::mem::replace(&mut world.lock().unwrap().card.busy, true) {
                    let _ = c.read(&mut [0]);
                    return;
                }
                let _ = play_card(&mut c, &world, &q);
                world.lock().unwrap().card.busy = false;
            }
            167 => {
                let q = take(&mut c, 520);
                assert_eq!((version, int(&q, 108)), (0, DEVICE));
                let value = judge(&text(&q[8..58]), text(&q[58..108]).as_bytes());
                c.write_all(&Form::new(520).int(0, 168).int(8, value).0)
                    .unwrap();
            }
            301 | 1002 | 0x1001 => {
                let q = take(&mut c, 256);
                let home = command == 0x1001 || command == 301 && int(&q, 4) != 1002;
                if !home {
                    let mut w = world.lock().unwrap();
                    if w.drops > 0 {
                        w.drops -= 1;
                        return;
                    }
                }
                let (kind, firmware) = {
                    let mut w = world.lock().unwrap();
                    w.asked.push(q.clone());
                    (w.kind, w.firmware)
                };
                let handle = match (command, home) {
                    (301, false) => {
                        assert_eq!((int(&q, 62), int(&q, 70)), (DEVICE, 77));
                        int(&q, 66)
                    }
                    (301, true) => int(&q, 14),
                    _ => HANDLE,
                };
                assert_eq!(handle, HANDLE);
                let back = match (command, home) {
                    (301, false) => Form::new(256)
                        .int(0, 401)
                        .int(4, if firmware == 20 { 100 } else { 1001 })
                        .bytes(12, &[firmware]),
                    (301, true) => Form::new(32)
                        .int(0, 401)
                        .int(4, 402)
                        .short(8, firmware as u16)
                        .bytes(22, &[1, 16, 1]),
                    (1002, _) => Form::new(32).int(0, 2002).int(4, 0).bytes(12, &[kind]),
                    _ => Form::new(32).int(0, 0x1001).int(16, kind as u32),
                };
                if !home && world.lock().unwrap().expired {
                    c.write_all(
                        &Form::new(32)
                            .int(0, 401)
                            .int(4, 101)
                            .int(8, -11i32 as u32)
                            .0,
                    )
                    .unwrap();
                    let mut q = vec![0; 256];
                    c.read_exact(&mut q).unwrap();
                    assert_eq!(
                        (
                            int(&q, 0),
                            int(&q, 4),
                            int(&q, 62),
                            text(&q[66..98]),
                            int(&q, 226),
                            int(&q, 230)
                        ),
                        (302, 1002, DEVICE, "keeper".into(), HANDLE, 77)
                    );
                    let sealed = &q[114..226];
                    let sealed =
                        &sealed[..sealed.iter().rposition(|b| *b != 0).unwrap() / 16 * 16 + 16];
                    assert_eq!(open(sealed, &q[98..114]), b"gate-key-1");
                    c.write_all(
                        &Form::new(256)
                            .int(0, 402)
                            .int(4, 100)
                            .bytes(12, &[firmware])
                            .int(17, HANDLE + 9)
                            .int(21, 78)
                            .0,
                    )
                    .unwrap();
                }
                // The rest of newer firmware's answer can come late.
                else if !home && command == 301 && firmware >= 21 {
                    c.write_all(&back.0[..32]).unwrap();
                    std::thread::sleep(Duration::from_millis(700));
                    c.write_all(&[0x55; 224]).unwrap();
                } else {
                    c.write_all(&back.0).unwrap();
                }
                let mut start = vec![0; 256];
                c.read_exact(&mut start).unwrap();
                assert_eq!(
                    (int(&start, 0), int(&start, 4)),
                    (
                        match command {
                            301 if !home && world.lock().unwrap().model == 22 => 333,
                            301 => 303,
                            1002 => 1003,
                            _ => 0x2001,
                        },
                        0x3001
                    )
                );
                let (cut, firmware) = if command == 301 && home {
                    (Cut::Home, firmware)
                } else if command == 301 || kind >= 13 {
                    (Cut::Chunks, if command == 301 { firmware } else { 13 })
                } else if kind == 2 {
                    (Cut::Loose, 13)
                } else {
                    (Cut::Fixed, 13)
                };
                let (mut ears, w) = (c.try_clone().unwrap(), world.clone());
                std::thread::spawn(move || {
                    let mut t = [0; 16];
                    while ears.read_exact(&mut t).is_ok() {
                        w.lock().unwrap().turns.push(t)
                    }
                });
                let _ = film(
                    &mut c,
                    &world,
                    cut,
                    firmware,
                    !home && world.lock().unwrap().model == 22,
                    command == 301 && version >= SEALED && firmware >= 20,
                );
            }
            other => panic!("unexpected {other:#x}"),
        }
    }
    fn film(
        c: &mut TcpStream,
        world: &Shared,
        cut: Cut,
        firmware: u8,
        long: bool,
        sealed: bool,
    ) -> std::io::Result<()> {
        let mut sequence = 0u8;
        let real = world.lock().unwrap().film.clone();
        let mut send = |c: &mut TcpStream, kind: u16, n: u32, body: &[u8]| -> std::io::Result<()> {
            let mut body = body.to_vec();
            if sealed {
                let aes = aes::Aes128::new(GenericArray::from_slice(&media_key(
                    if world.lock().unwrap().expired {
                        HANDLE + 9
                    } else {
                        HANDLE
                    },
                )));
                let parts: Vec<_> = if matches!(kind, 21..=26) {
                    vec![(0, body.len() / 16 * 16)]
                } else if firmware == 21 {
                    vec![(0, body.len().min(2048) / 16 * 16)]
                } else {
                    (0..)
                        .map(|i| (i * 80, i * 80 + 64))
                        .take_while(|r| r.1 <= body.len())
                        .collect()
                };
                for (a, b) in parts {
                    for block in body[a..b].chunks_exact_mut(16) {
                        aes.encrypt_block(GenericArray::from_mut_slice(block))
                    }
                }
            }
            let mut all = n.to_le_bytes().to_vec();
            if firmware >= 20 {
                all.extend(kind.to_le_bytes());
                all.extend(15u16.to_le_bytes());
                all.extend((n as u64 * 66).to_le_bytes())
            } else {
                all.extend(15u32.to_le_bytes());
                all.extend((kind as u32).to_le_bytes());
                if kind >= 50 {
                    all.extend([9; 4])
                }
            }
            all.extend(body);
            sequence = sequence.wrapping_add(1);
            let numbered = matches!(cut, Cut::Chunks | Cut::Home);
            let room = if long {
                4000
            } else if numbered {
                500
            } else {
                404
            };
            let count = all.len().div_ceil(room);
            for (i, part) in all.chunks(room).enumerate() {
                // One piece of picture 13 goes missing.
                if n == 13 && real.is_empty() && !matches!(kind, 22 | 93) && i == 0 {
                    continue;
                }
                let mut p = vec![0x7f, kind as u8, sequence];
                if numbered {
                    for v in [count, i, part.len()] {
                        p.extend((v as u16).to_le_bytes())
                    }
                    p.resize(12, 0);
                    p.extend(part)
                } else {
                    p.extend([i as u8, count as u8]);
                    p.extend((part.len() as u16).to_le_bytes());
                    p.push(0);
                    p.extend(part);
                    if cut == Cut::Fixed {
                        p.resize(412, 0)
                    }
                }
                c.write_all(&p)?;
            }
            Ok(())
        };
        let size = match cut {
            Cut::Chunks | Cut::Home => 12,
            Cut::Loose => 8,
            Cut::Fixed => 412,
        };
        for n in 1u32.. {
            c.write_all(
                &Form::new(size)
                    .bytes(0, &[if long { 0x4f } else { 0x6f }])
                    .0,
            )?;
            if cut == Cut::Chunks && n == 3 {
                c.write_all(
                    &Form::new(12)
                        .bytes(0, &[0x1f])
                        .short(1, 1280)
                        .short(3, 720)
                        .bytes(5, &[firmware, 0])
                        .0,
                )?;
                c.write_all(&Form::new(17).bytes(0, &[0x2f, firmware]).short(2, 5).0)?;
            }
            if !real.is_empty() {
                send(
                    c,
                    if firmware >= 20 { 0 } else { 50 },
                    n,
                    &real[n as usize % real.len()],
                )?;
            } else {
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
                picture.extend((0..n * 337 % 5000).map(|i| (i % 250) as u8 + 2));
                send(
                    c,
                    if firmware >= 20 {
                        !first as u16
                    } else {
                        50 + !first as u16
                    },
                    n,
                    &picture,
                )?;
            }
            // 505 samples at rest in one block.
            send(c, 22, n, &[&[0x10, 0x27, 0, 0][..], &[0; 252]].concat())?;
            send(c, 93, n, &[60])?;
            std::thread::sleep(Duration::from_millis(12));
        }
        Ok(())
    }

    struct Seen {
        sizes: Vec<(usize, u32, bool)>,
        sound: usize,
        rate: u32,
        size: (u32, u32),
        stop: Arc<AtomicBool>,
    }
    impl Sink for Seen {
        fn params(&mut self, p: crate::mp4::Params) {
            self.size = (p.width, p.height)
        }
        fn picture(&mut self, n: &[Vec<u8>], time: u32, key: bool) {
            assert!(
                n.len() == 1
                    && n[0][1..]
                        .iter()
                        .enumerate()
                        .all(|(i, b)| *b == (i % 250) as u8 + 2),
                "a damaged picture"
            );
            self.sizes.push((n[0].len(), time, key));
            if self.sizes.len() > 24 {
                self.stop.store(true, Ordering::Relaxed)
            }
        }
        fn audio(&mut self, _: &Audio, d: &[u8]) {
            assert!(d.len() == 1010 && d[..2] == 10000i16.to_le_bytes());
            self.sound += 1
        }
        fn ready(&mut self, a: Option<&Audio>, _: &str) {
            if let Some(Audio::Plain { rate, .. }) = a {
                self.rate = *rate
            }
        }
    }
    fn server(w: World) -> (u16, Shared) {
        let (l, world) = (
            TcpListener::bind("127.0.0.1:0").unwrap(),
            Arc::new(Mutex::new(w)),
        );
        let (port, shared) = (l.local_addr().unwrap().port(), world.clone());
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let w = shared.clone();
                std::thread::spawn(move || serve(c, w));
            }
        });
        (port, world)
    }
    fn who(password: &str) -> Account {
        Account {
            device: DEVICE,
            user: "keeper".into(),
            password: password.into(),
        }
    }
    fn check(line: Line, note: &str) -> Seen {
        let stop = Arc::new(AtomicBool::new(false));
        let mut seen = Seen {
            sizes: vec![],
            sound: 0,
            rate: 0,
            size: (0, 0),
            stop: stop.clone(),
        };
        let steer = Steer::default();
        steer.turn(-1., 0.);
        steer.stop();
        line.play(1, &stop, &mut seen, &steer)
            .unwrap_or_else(|e| panic!("{note}: {}", e.text));
        // Picture 13 is lost: nothing until 21, which stands alone.
        let sizes: Vec<usize> = (1..13)
            .chain(21..)
            .map(|n: usize| 1 + n * 337 % 5000)
            .take(seen.sizes.len())
            .collect();
        assert_eq!(
            seen.sizes.iter().map(|p| p.0).collect::<Vec<_>>(),
            sizes,
            "{note}"
        );
        assert!(
            seen.sizes[0].2
                && !seen.sizes[1].2
                && seen.sizes[12].2
                && seen.sound > 20
                && seen.size == crate::mp4::size(&SPS).unwrap(),
            "{note}"
        );
        assert!(seen.sizes.windows(2).all(|w| w[1].1 > w[0].1), "{note}");
        seen
    }
    /// Its light and picture settings go next to the video, and only while there is some.
    #[test]
    fn settings_go_with_the_video() {
        let (port, world) = server(World::default());
        let light = settings::change("light", &json!(1)).unwrap();
        let steer = Arc::new(Steer::default());
        // Nothing is playing: the user hears of it, and the camera never does.
        let why = steer.order(DEVICE, light).unwrap_err();
        assert!(why.text.contains("live video"), "{}", why.text);
        let sender = {
            let steer = steer.clone();
            std::thread::spawn(move || steer.order(DEVICE, settings::act("flip").unwrap()))
        };
        // Meant for another camera, which the user just left.
        let stray = {
            let steer = steer.clone();
            std::thread::spawn(move || steer.order(DEVICE + 1, light))
        };
        let stop = Arc::new(AtomicBool::new(false));
        let mut seen = Seen {
            sizes: vec![],
            sound: 0,
            rate: 0,
            size: (0, 0),
            stop: stop.clone(),
        };
        away(&Servers::pretend(port), &who("gate-key-1"), &|_| true, &Vec::new)
            .and_then(|line| line.play(1, &stop, &mut seen, &steer))
            .unwrap();
        sender.join().unwrap().unwrap();
        assert!(stray.join().unwrap().is_err());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            world.lock().unwrap().turns,
            [settings::act("flip").unwrap()]
        );
    }
    #[test]
    fn every_kind_of_camera() {
        // Login version, firmware or kind, through the relay or at home, with the newer login or only the older one.
        let cases = [
            (31, 20, 0, false, true),
            (31, 21, 0, false, true),
            (33, 22, 0, false, false),
            (12, 20, 0, false, true),
            (3, 13, 0, false, true),
            (1, 0, 0, false, true),
            (1, 0, 2, false, false),
            (1, 0, 13, false, true),
            (31, 20, 0, true, false),
            (12, 20, 0, true, false),
            (32, 21, 0, true, false),
            (32, 22, 0, true, false),
            (1, 0, 1, true, false),
            (1, 0, 2, true, false),
            (1, 0, 13, true, false),
            (0, 0, 0, true, false),
            (0, 0, 13, true, false),
        ];
        std::thread::scope(|s| {
            for (version, firmware, kind, home, json) in cases {
                s.spawn(move || {
                    let note =
                        format!("version {version}, firmware {firmware}, kind {kind}, home {home}");
                    let (port, world) = server(World {
                        version,
                        firmware,
                        kind,
                        json,
                        ..Default::default()
                    });
                    let line = if home {
                        at_home("127.0.0.1", port, &who("gate-key-1"))
                    } else {
                        away(
                            &Servers::pretend(port),
                            &who("gate-key-1"),
                            &|_| true,
                            &Vec::new,
                        )
                    };
                    let seen = check(line.unwrap_or_else(|e| panic!("{note}: {}", e.text)), &note);
                    assert_eq!(
                        seen.rate,
                        if home && version >= 2 { 16000 } else { 8000 },
                        "{note}"
                    );
                    std::thread::sleep(Duration::from_millis(100));
                    let turns = world.lock().unwrap().turns.clone();
                    assert_eq!(
                        turns,
                        [[0xaa, 0, 0, 0, 0xe8, 3, 0xe8, 3, 0xe9, 3, 0xe8, 3, 0, 0, 1, 0]],
                        "{note}: one tap to the left"
                    );
                });
            }
        });
    }
    #[test]
    fn long_packets_and_dropped_connections() {
        std::thread::scope(|s| {
            for json in [true, false] {
                s.spawn(move || {
                    let (port, _) = server(World {
                        json,
                        model: 22,
                        drops: 2,
                        ..Default::default()
                    });
                    check(
                        away(
                            &Servers::pretend(port),
                            &who("gate-key-1"),
                            &|_| true,
                            &Vec::new,
                        )
                        .unwrap_or_else(|e| panic!("{}", e.text)),
                        "type 22",
                    );
                });
            }
        });
        // Signing in and video have their own ports. The first one hangs up when asked for video.
        let (sign_in, _) = server(World {
            drops: u32::MAX,
            ..Default::default()
        });
        let (video, _) = server(World {
            json: false,
            ..Default::default()
        });
        check(
            away(
                &Servers {
                    plain_port: video,
                    ..Servers::pretend(sign_in)
                },
                &who("gate-key-1"),
                &|_| true,
                &Vec::new,
            )
            .unwrap_or_else(|e| panic!("{}", e.text)),
            "two ports",
        );
        let (port, _) = server(World {
            expired: true,
            ..Default::default()
        });
        check(
            away(
                &Servers::pretend(port),
                &who("gate-key-1"),
                &|_| true,
                &Vec::new,
            )
            .unwrap_or_else(|e| panic!("{}", e.text)),
            "a ticket that ran out",
        );
        // The relay never gives video. The message says where it stopped; the camera at home steps in when allowed.
        let (port, world) = server(World {
            drops: u32::MAX,
            ..Default::default()
        });
        let line = || {
            away(
                &Servers::pretend(port),
                &who("gate-key-1"),
                &|_| true,
                &Vec::new,
            )
            .unwrap_or_else(|e| panic!("{}", e.text))
        };
        let stop = Arc::new(AtomicBool::new(false));
        let mut none = Seen {
            sizes: vec![],
            sound: 0,
            rate: 0,
            size: (0, 0),
            stop: stop.clone(),
        };
        let e = line()
            .once(1, &stop, &mut none, &Steer::default(), &mut 0)
            .unwrap_err()
            .text;
        assert!(
            e.contains("closed the connection before the video (step 2")
                && e.contains("version 31, type 0"),
            "{e}"
        );
        know(
            "127.0.0.1",
            Some(Account {
                device: 5,
                ..who("gate-key-1")
            }),
        );
        let seen = check(line().or_home(port), "home after the relay");
        know("127.0.0.1", None);
        assert!(seen.sizes.len() > 24 && world.lock().unwrap().drops < u32::MAX - 5);
    }
    /// Real H.265 pictures, from the relay and at home, up to a finished recording.
    #[test]
    fn h265() {
        struct Film {
            params: Option<crate::mp4::Params>,
            frames: Vec<(Vec<u8>, bool)>,
            stop: Arc<AtomicBool>,
        }
        impl Sink for Film {
            fn params(&mut self, p: crate::mp4::Params) {
                self.params = Some(p)
            }
            fn picture(&mut self, n: &[Vec<u8>], _: u32, key: bool) {
                self.frames.push((
                    n.iter()
                        .flat_map(|n| {
                            (n.len() as u32)
                                .to_be_bytes()
                                .into_iter()
                                .chain(n.iter().copied())
                        })
                        .collect(),
                    key,
                ));
                if self.frames.len() >= 30 {
                    self.stop.store(true, Ordering::Relaxed)
                }
            }
            fn audio(&mut self, _: &Audio, _: &[u8]) {}
            fn ready(&mut self, _: Option<&Audio>, _: &str) {}
        }
        for home in [true, false] {
            let (port, _) = server(World {
                version: 32,
                model: 80,
                firmware: 21,
                film: crate::mp4::tests::h265_clip(),
                ..Default::default()
            });
            let line = if home {
                at_home("127.0.0.1", port, &who("gate-key-1"))
            } else {
                away(
                    &Servers::pretend(port),
                    &who("gate-key-1"),
                    &|_| true,
                    &Vec::new,
                )
            };
            let stop = Arc::new(AtomicBool::new(false));
            let mut film = Film {
                params: None,
                frames: vec![],
                stop: stop.clone(),
            };
            line.unwrap_or_else(|e| panic!("{}", e.text))
                .play(1, &stop, &mut film, &Steer::default())
                .unwrap_or_else(|e| panic!("{}", e.text));
            let params = film.params.unwrap();
            assert!(
                params.is_h265() && (params.width, params.height) == (320, 180) && film.frames[0].1
            );
            // For looking at with other players: V380VIEWER_CLIPS=<folder>
            let Ok(folder) = std::env::var("V380VIEWER_CLIPS") else {
                continue;
            };
            let folder = std::path::Path::new(&folder);
            let mut live = crate::mp4::header(&params);
            let mut writer =
                crate::mp4::Writer::new(folder, if home { "home" } else { "relay" }, params)
                    .unwrap();
            for (i, (data, key)) in film.frames.iter().enumerate() {
                live.extend(crate::mp4::fragment(
                    i as u32 + 1,
                    i as u64 * 6000,
                    6000,
                    *key,
                    data,
                ));
                writer.add(data, 6000, *key).unwrap();
            }
            writer.finish().unwrap();
            std::fs::write(
                folder.join(if home { "home.live" } else { "relay.live" }),
                live,
            )
            .unwrap();
        }
    }
    #[test]
    fn turned_away() {
        let (port, world) = server(World::default());
        let s = Servers::pretend(port);
        assert!(away(&s, &who("wrong"), &|_| true, &Vec::new).is_err_and(|e| e.kind == Kind::Login));
        assert_eq!(
            world.lock().unwrap().logins,
            1,
            "a wrong password is tried once, not at every relay"
        );
        assert!(away(&s, &who("gate-key-1"), &|_| false, &Vec::new)
            .is_err_and(|e| e.text.contains("named no server")));
        world.lock().unwrap().offline = true;
        assert!(away(&s, &who("gate-key-1"), &|_| true, &Vec::new)
            .is_err_and(|e| e.text.contains("offline") && e.text.contains("1002, -1")));
        // The usual relays do not have the camera, or there are none. Another one does.
        world.lock().unwrap().offline = false;
        assert!(away(&s, &who("gate-key-1"), &|_| false, &|| vec![
            "127.0.0.1".into()
        ])
        .is_ok());
        for version in [31, 0] {
            let (port, world) = server(World {
                version,
                offline: true,
                ..Default::default()
            });
            assert!(at_home("127.0.0.1", port, &who("wrong")).is_err_and(|e| e.kind == Kind::Login));
            assert_eq!(world.lock().unwrap().logins, 1);
            assert!(
                at_home("127.0.0.1", port, &who("gate-key-1")).is_ok(),
                "a camera V380 cannot see still answers at home"
            );
        }
        // The md5 without its first and last 8 letters, in base64.
        let long = as_sent(&who(&"0123456789".repeat(3)));
        assert_eq!(
            (
                long.password.len(),
                as_sent(&long) == long,
                as_sent(&who("short")).password
            ),
            (24, true, "short".into())
        );
        assert_eq!(long.password, "YWRlZTlmYjU3YjY3OTY1Nw==");
        // A relay's reason is told as it is, not as "offline".
        for (value, login, words) in [
            (0, true, "password"),
            (1, true, "password"),
            (-1, false, "offline"),
            (-9, false, "offline"),
            (-11, false, "refused"),
        ] {
            let (Final(e) | Elsewhere(e)) = turned_down(1002, value);
            assert!(
                (e.kind == Kind::Login) == login && e.text.contains(words),
                "{value}: {}",
                e.text
            );
        }
        assert!(at_home("8.8.8.8", 8800, &who("x")).is_err());
        assert!(beside("127.0.0.1").is_none());
    }
    #[test]
    fn sealing() {
        // Worked out with OpenSSL.
        assert_eq!(
            hex(&twice(b"secret", b"ABCDEFGHIJKLMNOP")),
            "0ce35283c73d097fc9fbdc0e534b6546ce48c21ed35a40facd929a1bf25fc595"
        );
        assert_eq!(
            listed_password("c2VjcmV0", "", 0).as_deref(),
            Some("secret")
        );
        assert_eq!(
            listed_password("L0CNh4eoshdHy3sf3AIuGA==", "abcd1234", 2).as_deref(),
            Some("secret")
        );
        assert_eq!(
            (
                listed_password("", "", 0).as_deref(),
                listed_password("", "x", 2).as_deref()
            ),
            (Some(""), Some(""))
        );
        assert!(
            listed_password("L0CNh4eoshdHy3sf3AIuGA==", "wrong123", 2).is_none()
                && listed_password("AAAA", "abcd1234", 2).is_none()
                && listed_password("L0CNh4eoshdHy3sf3AIuGA==", "short", 2).is_none()
        );
    }
    #[test]
    fn damage() {
        for cut in [Cut::Fixed, Cut::Loose, Cut::Chunks, Cut::Home] {
            for seed in 0..2000u32 {
                let mut x = seed.wrapping_mul(2654435761) | 1;
                let mut data: Vec<u8> = (0..900)
                    .map(|_| {
                        x ^= x << 13;
                        x ^= x >> 17;
                        x ^= x << 5;
                        x as u8
                    })
                    .collect();
                data[0] = [0x7f, 0x6f, 0x1f, 0x2f, 0x8f][seed as usize % 5];
                let (mut j, mut from) = (Joiner::default(), &data[..]);
                while let Ok(p) = piece(&mut from, cut, &mut j) {
                    if let Piece::Frame { mut data, .. } = p {
                        for f in [13, 20, 21] {
                            if let Some(f) = frame(&mut data, f) {
                                unseal(f.data, &[1; 16], 20, false);
                                nals(f.data);
                            }
                        }
                    }
                }
            }
        }
    }
    /// V380's real dispatch server, asked for a camera number nobody has. cargo test --lib real_dispatch -- --ignored --nocapture
    #[test]
    #[ignore = "asks V380's server"]
    fn real_dispatch() {
        let s = Servers::real();
        let found = relays(&s, 1, &|_| true).map_err(|e| e.text);
        println!("{found:?}");
        let host = found.unwrap().remove(0);
        for (port, plain) in [(s.json_port, false), (s.plain_port, true)] {
            let w = Account {
                device: 1,
                user: "admin".into(),
                password: "x".into(),
            };
            match if plain {
                relay_plain(&host, port, &w)
            } else {
                relay_json(&host, port, &w)
            } {
                Ok(t) => println!("{port}: {t:?}"),
                Err(Elsewhere(e)) | Err(Final(e)) => println!("{port}: {}", e.text),
            }
        }
    }

    /// One 462 list block as real cameras send it: 8-byte head (cmd, flag, n), 13 bytes per recording (id, type, start, end),
    /// then zeros up to 512 bytes.
    fn block(flag: u16, recs: &[(u32, u8, u32, u32)]) -> Vec<u8> {
        let mut b = Form::new(512)
            .int(0, 462)
            .short(4, flag)
            .short(6, recs.len() as u16);
        for (i, (id, kind, start, end)) in recs.iter().enumerate() {
            b = b
                .int(8 + i * 13, *id)
                .bytes(12 + i * 13, &[*kind])
                .int(13 + i * 13, *start)
                .int(17 + i * 13, *end);
        }
        b.0
    }

    #[test]
    fn harvest_reads_recordings() {
        let mut buf = Form::new(32).int(0, 461).int(4, 1).0; // the search-accepted reply
        buf.extend(Form::new(16).int(0, 2000).0); // a relay keep-alive, skipped
        buf.extend(block(11, &[(10, 1, 1000, 1120), (11, 2, 1200, 1320)]));
        buf.extend(block(12, &[(12, 3, 1400, 1520)])); // flag 12 = last block
        let mut got = BTreeMap::new();
        assert!(
            Line::harvest(&buf, &mut got),
            "the last block marks the list finished"
        );
        assert_eq!(got.len(), 3);
        assert_eq!(
            (got[&11].kind, got[&11].start, got[&11].end),
            (2, 1200, 1320)
        );
        assert_eq!(got[&12].end - got[&12].start, 120);
    }

    /// Two full blocks and a short last one, with keep-alives between, as captured from a real camera.
    fn long_list() -> Vec<u8> {
        let recs: Vec<_> = (1..=87u32)
            .map(|i| (i, 3, i * 200, i * 200 + 120))
            .collect();
        let mut buf = Form::new(32).int(0, 461).int(4, 1).0;
        for (flag, some) in [(11, &recs[..38]), (11, &recs[38..76]), (12, &recs[76..])] {
            buf.extend(Form::new(16).int(0, 2000).0);
            buf.extend(block(flag, some));
        }
        buf
    }

    #[test]
    fn harvest_reads_every_block() {
        let mut got = BTreeMap::new();
        assert!(Line::harvest(&long_list(), &mut got));
        assert_eq!(
            got.keys().copied().collect::<Vec<_>>(),
            (1..=87).collect::<Vec<_>>()
        );
    }

    #[test]
    fn harvest_waits_for_the_whole_last_block() {
        // The network can cut the list anywhere. It is finished only once the last block is there completely.
        let buf = long_list();
        for cut in 0..buf.len() {
            assert!(
                !Line::harvest(&buf[..cut], &mut BTreeMap::new()),
                "finished too early at {cut} of {}",
                buf.len()
            );
        }
    }

    #[test]
    fn harvest_skips_empty_and_bad() {
        // An id of 0 (and anything with end before start) is not a real recording.
        let buf = block(
            12,
            &[(0, 1, 1000, 1120), (9, 1, 2000, 1000), (7, 1, 500, 560)],
        );
        let mut got = BTreeMap::new();
        assert!(Line::harvest(&buf, &mut got));
        assert_eq!(got.keys().copied().collect::<Vec<_>>(), vec![7]);
    }

    #[test]
    fn search_request_has_the_window() {
        let line = Line {
            host: "h".into(),
            port: PORT,
            who: Account {
                device: 42,
                user: "u".into(),
                password: "p".into(),
            },
            ticket: Ticket {
                handle: 0x1234,
                session: 0,
                version: 2,
                model: 0,
            },
            away: true,
            home: None,
        };
        let req = line.seek_request(1, 2, 1002);
        assert_eq!(
            (int(&req, 0), int(&req, 4), int(&req, 62), int(&req, 66)),
            (361, 1002, 42, 0x1234)
        );
        // Start 1970-01-01 00:00:01 UTC as six u16 fields from offset 72; end 00:00:02 from offset 92.
        assert_eq!(
            (
                short(&req, 72),
                short(&req, 74),
                short(&req, 76),
                short(&req, 82)
            ),
            (1970, 1, 1, 1)
        );
        assert_eq!((short(&req, 92), short(&req, 102)), (1970, 2));
    }
}
