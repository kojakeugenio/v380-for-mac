//! V380 protocol (third generation, TCP 8089): login, settings, talk, alarm and video.
//! Talks only to the camera address, or the opened line, that it is given.
use crate::cloud::{LIVE, SETTINGS};
use crate::rtsp::{Audio, Code, Sink};
use crate::util::*;
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use x25519_dalek::{PublicKey, StaticSecret};

pub const PORT: u16 = 8089;
pub(crate) const JSON_CMD: u32 = 0x38030818;
pub(crate) const MEDIA_CMD: u32 = 0x38030820;
const NOTIFY_CMD: u32 = 0x38030822;
const LOGIN: u32 = 0x30106;
const NETCHECK: u64 = 0x30200;
const STREAM: u32 = 0x30202;
const MEDIA_INFO: u64 = 0x30204;
const AAC: u64 = 102;
const ADPCM_BLOCK: usize = 256;
pub const ACTION: u32 = 0x30308;
pub const ABILITY: u32 = 0x3030A;
pub const OK: i64 = 1000;

/// Fixed key every V380 client uses to wrap the first message only. The session
/// that follows uses a fresh Curve25519 key bound to the camera password.
const HELLO_KEY: [u8; 32] = [
    0x36, 0x3a, 0xe5, 0x28, 0x16, 0x38, 0xcf, 0x84, 0x96, 0x9a, 0x63, 0x4e, 0x9f, 0x96, 0x6a, 0x98,
    0xb5, 0x73, 0xd1, 0xff, 0xe9, 0x37, 0xb2, 0x77, 0xd1, 0xf1, 0xd6, 0x2b, 0x38, 0x74, 0x8a, 0xe5,
];

pub type Key = [u8; 32];

/// AES-128 CBC over whole blocks.
fn encrypt(data: &mut [u8], key: &Key) {
    let aes = aes::Aes128::new(GenericArray::from_slice(&key[..16]));
    let mut prev: [u8; 16] = key[16..].try_into().unwrap();
    for block in data.chunks_exact_mut(16) {
        for (b, p) in block.iter_mut().zip(prev) {
            *b ^= p
        }
        aes.encrypt_block(GenericArray::from_mut_slice(block));
        prev.copy_from_slice(block);
    }
}
pub fn seal(data: &[u8], key: &Key) -> Vec<u8> {
    let pad = 16 - data.len() % 16;
    let mut out = data.to_vec();
    out.resize(data.len() + pad, pad as u8);
    encrypt(&mut out, key);
    out
}
/// Undoes `encrypt`, continuing from `prev`, the encrypted block before this data.
fn decrypt(data: &mut [u8], aes: &aes::Aes128, prev: &mut [u8; 16]) {
    for block in data.chunks_exact_mut(16) {
        let sealed: [u8; 16] = (&*block).try_into().unwrap();
        aes.decrypt_block(GenericArray::from_mut_slice(block));
        for (b, p) in block.iter_mut().zip(*prev) {
            *b ^= p
        }
        *prev = sealed;
    }
}
pub fn unseal(data: &[u8], key: &Key) -> Res<Vec<u8>> {
    if data.is_empty() || data.len() % 16 != 0 {
        return Err(other("The camera sent a damaged reply."));
    }
    let mut out = data.to_vec();
    decrypt(
        &mut out,
        &aes::Aes128::new(GenericArray::from_slice(&key[..16])),
        &mut key[16..].try_into().unwrap(),
    );
    let pad = *out.last().unwrap() as usize;
    if !(1..=16).contains(&pad) || out[out.len() - pad..].iter().any(|&b| b as usize != pad) {
        return Err(other("Could not decrypt the camera's reply."));
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

pub(crate) fn packet(cmd: u32, data: &[u8], sid: u8, magic: u8) -> Vec<u8> {
    let mut p = cmd.to_le_bytes().to_vec();
    p.extend([1, 2, sid, magic]);
    p.extend(0u32.to_le_bytes());
    p.extend((data.len() as u32).to_le_bytes());
    p.extend(data);
    p
}

/// Encrypt whole blocks of the header and audio. The odd tail stays plain.
pub fn audio_frame(data: &[u8], key: &Key, sequence: u32, stamp: u64) -> Vec<u8> {
    let whole = data.len() & !15;
    let mut out = vec![0, 4];
    out.extend(sequence.to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(stamp.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend((whole as u32).to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend([0, 0]);
    out.extend(&data[..whole]);
    encrypt(&mut out, key);
    out.extend(&data[whole..]);
    out
}

/// A piece of video or sound from the camera.
pub struct Media {
    pub kind: u8,
    pub sequence: u32,
    pub stamp: u64,
    pub data: Vec<u8>,
}
const KEY_PICTURE: u8 = 1;
const SOUND: u8 = 4;

/// The 32-byte header is encrypted. It says how much of what follows is: after `skip` plain bytes, stretches of
/// `chunk` encrypted bytes alternate with `gap` plain ones. Sound has a single stretch at its start.
pub(crate) fn open_media(mut data: Vec<u8>, key: &Key, sealed: bool) -> Option<Media> {
    if data.len() < 32 {
        return None;
    }
    let (aes, mut prev) = (
        aes::Aes128::new(GenericArray::from_slice(&key[..16])),
        key[16..].try_into().unwrap(),
    );
    if sealed {
        decrypt(&mut data[..32], &aes, &mut prev);
    }
    let word = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
    let (kind, sequence, size) = (data[1], word(2), word(6) as usize);
    let (skip, chunk, gap) = (word(18) as usize, word(22) as usize, word(26) as usize);
    let stamp = u64::from_le_bytes(data[10..18].try_into().unwrap());
    let mut data = data.split_off(32);
    if size != data.len() || chunk % 16 != 0 {
        return None;
    }
    if sealed && chunk > 0 {
        let mut at = if kind == SOUND { 0 } else { skip };
        while let Some(part) = at.checked_add(chunk).and_then(|end| data.get_mut(at..end)) {
            decrypt(part, &aes, &mut prev);
            if kind == SOUND {
                break;
            }
            at = at.saturating_add(chunk).saturating_add(gap);
        }
    }
    Some(Media {
        kind,
        sequence,
        stamp,
        data,
    })
}
/// What the camera does before sending, for the checks. Layout as seen from a real one.
#[cfg(test)]
pub(crate) fn close_media(kind: u8, sequence: u32, stamp: u64, data: &[u8], key: &Key) -> Vec<u8> {
    use aes::cipher::BlockEncrypt;
    let (skip, chunk, gap) = if kind == SOUND {
        (0, data.len() as u32 & !15, 0)
    } else {
        (5, 48, 160)
    };
    let mut out = vec![2, kind];
    for part in [
        &sequence.to_le_bytes()[..],
        &(data.len() as u32).to_le_bytes(),
        &stamp.to_le_bytes(),
        &u32::to_le_bytes(skip),
        &chunk.to_le_bytes(),
        &u32::to_le_bytes(gap),
        &[0, 0],
    ] {
        out.extend(part)
    }
    out.extend(data);
    let aes = aes::Aes128::new(GenericArray::from_slice(&key[..16]));
    let mut prev: [u8; 16] = key[16..].try_into().unwrap();
    let mut spots: Vec<usize> = vec![0, 16];
    let mut at = 32 + skip as usize;
    while chunk > 0 && at + chunk as usize <= out.len() {
        spots.extend((at..at + chunk as usize).step_by(16));
        if kind == SOUND {
            break;
        }
        at += (chunk + gap) as usize;
    }
    for at in spots {
        let block = &mut out[at..at + 16];
        for (b, p) in block.iter_mut().zip(prev) {
            *b ^= p
        }
        aes.encrypt_block(GenericArray::from_mut_slice(block));
        prev = (&*block).try_into().unwrap();
    }
    out
}
/// The NAL units between 00 00 01 marks.
pub(crate) fn nals(data: &[u8]) -> Vec<&[u8]> {
    let (mut out, mut from, mut i) = (vec![], None, 0);
    while i + 3 <= data.len() {
        if data[i..i + 3] != [0, 0, 1] {
            i += 1;
            continue;
        }
        if let Some(from) = from {
            out.push(&data[from..i])
        }
        i += 3;
        from = Some(i);
    }
    if let Some(from) = from {
        out.push(&data[from..])
    }
    for n in &mut out {
        while let [rest @ .., 0] = n {
            *n = rest
        }
    }
    out.retain(|n| !n.is_empty());
    out
}

struct Inbox {
    messages: VecDeque<Value>,
    alive: bool,
}
struct Link {
    sock: Mutex<TcpStream>,
    peer: Peer,
    inbox: Mutex<Inbox>,
    ready: Condvar,
}

pub struct Session {
    link: Arc<Link>,
}

/// Who a message is for. V380's relay only passes on messages that carry its own header in front.
#[derive(Clone, Copy)]
pub struct Peer {
    pub key: Key,
    pub sid: u8,
    pub relayed: bool,
}
impl Peer {
    pub(crate) fn write(
        &self,
        sock: &mut TcpStream,
        cmd: u32,
        data: &[u8],
        magic: u8,
    ) -> std::io::Result<()> {
        let message = packet(cmd, data, self.sid, magic);
        if !self.relayed {
            return sock.write_all(&message);
        }
        let mut all = vec![0; FORWARD_SIZE];
        all[..4].copy_from_slice(&FORWARD.to_le_bytes());
        all[4..8].copy_from_slice(&(message.len() as u32).to_le_bytes());
        all.extend(message);
        sock.write_all(&all)
    }
    /// Through V380 the camera keeps a viewer's place for a while, and refuses the next one, unless told that this one left.
    fn leave(&self, sock: &mut TcpStream) {
        if self.relayed && self.write(sock, GOODBYE, &[], 0).is_ok() {
            std::thread::sleep(Duration::from_millis(50))
        }
        let _ = sock.shutdown(Shutdown::Both);
    }
}
pub(crate) const GOODBYE: u32 = 0x30990;
pub(crate) const FORWARD: u32 = 1200;
pub(crate) const FORWARD_SIZE: usize = 64;

/// An open connection on which the camera already knows this session.
pub struct Line {
    pub sock: TcpStream,
    pub peer: Peer,
}
impl Line {
    /// The camera on this network or through the home PC. When neither answers, V380's servers, if the user allows them.
    pub fn open(host: &str, password: &str, purpose: u8) -> Res<Line> {
        let cloud = crate::cloud::ready();
        // While the picture comes that way, everything else does too.
        if let Some(c) = cloud.as_ref().filter(|c| c.active()) {
            return c.line(purpose);
        }
        if let Some(c) = crate::cloud::forced() {
            return c.line(purpose);
        }
        match (Line::local(host, password), cloud) {
            (Err(e), Some(c)) if e.kind == Kind::Unavailable => c.line(purpose),
            (result, _) => result,
        }
    }
    pub fn local(host: &str, password: &str) -> Res<Line> {
        if !host
            .parse::<Ipv4Addr>()
            .is_ok_and(|a| a.is_private() || a.is_loopback() || a.is_link_local())
        {
            return Err(Fail::new(
                Kind::Unavailable,
                "V380 controls need the camera's local IP address.",
            ));
        }
        // The camera ends the login connection. The session continues on a new
        // one, identified by its number and key.
        let (key, sid) = login(&mut open(host)?, password)?;
        Ok(Line {
            sock: open(host)?,
            peer: Peer {
                key,
                sid,
                relayed: false,
            },
        })
    }
}

/// Ask cameras on this network for their V380 numbers. Only numbers in `known` count, and only from the asked camera.
pub fn numbers(hosts: &[String], known: &[u64], limit: Duration) -> Vec<(String, u64)> {
    let wanted: Vec<Ipv4Addr> = hosts
        .iter()
        .filter_map(|h| h.parse().ok())
        .filter(|a: &Ipv4Addr| a.is_private() || a.is_link_local())
        .collect();
    let mut out: Vec<(String, u64)> = vec![];
    if wanted.is_empty() || known.is_empty() {
        return out;
    }
    // Cameras answer to this port, whatever port asked.
    let Ok(sock) = std::net::UdpSocket::bind(("0.0.0.0", 10009)) else {
        return out;
    };
    for a in &wanted {
        let _ = sock.send_to(b"NVDEVSEARCH^100", (*a, 10008));
    }
    let end = Instant::now() + limit;
    let mut data = [0; 2048];
    while out.len() < wanted.len() {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || sock.set_read_timeout(Some(left)).is_err() {
            break;
        }
        let Ok((n, from)) = sock.recv_from(&mut data) else {
            continue;
        };
        let host = from.ip().to_string();
        if !wanted.iter().any(|a| *a == from.ip()) || out.iter().any(|o| o.0 == host) {
            continue;
        }
        if let Some(id) = own_number(&data[..n], known) {
            out.push((host, id))
        }
    }
    out
}
fn own_number(answer: &[u8], known: &[u64]) -> Option<u64> {
    let text = String::from_utf8_lossy(answer);
    text.strip_prefix("NVDEVRESULT^")?
        .split('^')
        .filter_map(|f| f.trim().parse().ok())
        .find(|n| known.contains(n))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) enum Received {
    Message(Value),
    Media(Vec<u8>, bool),
    Other,
}
/// The next JSON message, or None for video and audio frames.
fn receive(sock: &mut TcpStream, key: &Key) -> Res<Option<Value>> {
    Ok(match receive_any(sock, key)? {
        Received::Message(m) => Some(m),
        _ => None,
    })
}
pub(crate) fn receive_any(sock: &mut TcpStream, key: &Key) -> Res<Received> {
    let mut head = [0; 16];
    sock.read_exact(&mut head)?;
    let cmd = u32::from_le_bytes(head[..4].try_into().unwrap());
    let size = u32::from_le_bytes(head[12..].try_into().unwrap()) as usize;
    if size > 4 << 20 {
        return Err(other("The camera sent an oversized message."));
    }
    let mut data = vec![0; size];
    sock.read_exact(&mut data)?;
    if cmd == MEDIA_CMD {
        return Ok(Received::Media(data, head[5] == 2));
    }
    if !(cmd == JSON_CMD || cmd == NOTIFY_CMD) || data.is_empty() {
        return Ok(Received::Other);
    }
    if head[5] == 2 {
        data = unseal(&data, key)?
    }
    let message: Value =
        serde_json::from_slice(&data).map_err(|_| other("The camera sent a damaged reply."))?;
    Ok(if message.is_object() {
        Received::Message(message)
    } else {
        Received::Other
    })
}

fn open(host: &str) -> Res<TcpStream> {
    crate::link::connect(host, PORT, 6).map_err(|_| {
        Fail::new(
            Kind::Unavailable,
            crate::link::reason(&format!(
                "Cannot reach the camera's V380 service on port {PORT}."
            )),
        )
    })
}

fn write_message(
    sock: &mut TcpStream,
    peer: &Peer,
    method: u32,
    params: Value,
    magic: u8,
) -> Res<u64> {
    let ident = u32::from_le_bytes(random()) as u64 % 999_999 + 10;
    let body = json!({"id": ident, "method_id": method, "chn": 1, "ts": now(), "params": params})
        .to_string();
    peer.write(sock, JSON_CMD, &seal(body.as_bytes(), &peer.key), magic)?;
    Ok(ident)
}

fn login(sock: &mut TcpStream, password: &str) -> Res<(Key, u8)> {
    let secret = StaticSecret::from(random::<32>());
    let magic = random::<1>()[0] % 127 + 1;
    let public: Vec<u8> = PublicKey::from(&secret)
        .as_bytes()
        .iter()
        .map(|b| b ^ magic)
        .collect();
    let proof = Sha256::new()
        .chain_update(&public)
        .chain_update(password)
        .finalize();
    write_message(
        sock,
        &Peer {
            key: HELLO_KEY,
            sid: 0,
            relayed: false,
        },
        LOGIN,
        json!({"act": 1, "verify": {
        "cKM": b64(&public), "cS": b64(&proof), "tz": 0, "ts": now()}}),
        magic,
    )?;
    let message = receive(sock, &HELLO_KEY)
        .map_err(|_| other("The camera did not complete the V380 login."))?
        .unwrap_or_default();
    match message["result"]["code"].as_i64() {
        Some(OK) => {}
        Some(1119) => {
            return Err(Fail::new(
                Kind::LanPassword,
                "V380 LAN password rejected. Check it in Settings, Connection.",
            ))
        }
        code => {
            return Err(other(format!(
                "The camera refused the V380 login (code {}).",
                code.unwrap_or(-1)
            )))
        }
    }
    let verify = &message["data"]["verify"];
    let sid = verify["sid"]
        .as_i64()
        .or_else(|| verify["sid"].as_str()?.parse().ok());
    let theirs = verify["dK"].as_str().and_then(unb64);
    let (Some(sid), Some(theirs)) = (sid, theirs) else {
        return Err(other("The camera sent an incomplete login reply."));
    };
    let Ok(theirs) = <[u8; 32]>::try_from(theirs) else {
        return Err(other(
            "The camera's login reply failed its integrity check.",
        ));
    };
    if verify["dS"].as_str() != Some(&b64(&Sha256::digest(theirs))) {
        return Err(other(
            "The camera's login reply failed its integrity check.",
        ));
    }
    Ok((
        *secret.diffie_hellman(&PublicKey::from(theirs)).as_bytes(),
        sid as u8,
    ))
}

impl Session {
    pub fn new(host: &str, password: &str, purpose: u8) -> Res<Session> {
        Self::over(Line::open(host, password, purpose)?)
    }
    pub fn over(line: Line) -> Res<Session> {
        let Line { sock, peer } = line;
        sock.set_read_timeout(None)?;
        let mut reader = sock.try_clone()?;
        let link = Arc::new(Link {
            sock: Mutex::new(sock),
            peer,
            inbox: Mutex::new(Inbox {
                messages: VecDeque::new(),
                alive: true,
            }),
            ready: Condvar::new(),
        });
        let shared = link.clone();
        std::thread::spawn(move || {
            // Discard unused video, answer keep-alives and queue replies.
            while let Ok(message) = receive(&mut reader, &shared.peer.key) {
                let Some(message) = message else { continue };
                if message["method_id"].as_u64() == Some(NETCHECK) {
                    if let Some(sent) = message["params"].get("tms1") {
                        let reply = json!({"flag": 2, "tms1": sent, "decode_tms": 0});
                        let _ = write_message(
                            &mut shared.sock.lock().unwrap(),
                            &shared.peer,
                            NETCHECK as u32,
                            reply,
                            0,
                        );
                    }
                    continue;
                }
                let mut inbox = shared.inbox.lock().unwrap();
                if inbox.messages.len() > 20 {
                    inbox.messages.pop_front();
                }
                inbox.messages.push_back(message);
                shared.ready.notify_all();
            }
            shared.inbox.lock().unwrap().alive = false;
            shared.ready.notify_all();
        });
        Ok(Session { link })
    }
    pub fn alive(&self) -> bool {
        self.link.inbox.lock().unwrap().alive
    }
    pub fn send(&self, method: u32, params: Value) -> Res<u64> {
        write_message(
            &mut self.link.sock.lock().unwrap(),
            &self.link.peer,
            method,
            params,
            0,
        )
    }
    fn wait(&self, matches: impl Fn(&Value) -> bool) -> Res<Value> {
        let end = Instant::now() + Duration::from_secs(6);
        let mut inbox = self.link.inbox.lock().unwrap();
        loop {
            if let Some(i) = inbox.messages.iter().position(&matches) {
                return Ok(inbox.messages.remove(i).unwrap());
            }
            if !inbox.alive {
                return Err(Fail::new(
                    Kind::NoReply,
                    "The camera closed the V380 session.",
                ));
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Fail::new(
                    Kind::NoReply,
                    "The camera did not answer in time.",
                ));
            }
            inbox = self.link.ready.wait_timeout(inbox, left).unwrap().0;
        }
    }
    pub fn request(&self, method: u32, params: Value) -> Res<Value> {
        let ident = self.send(method, params)?;
        let message = self.wait(|m| m["id"].as_u64() == Some(ident))?;
        match message["result"]["code"].as_i64() {
            Some(OK) => Ok(message),
            code => Err(other(format!(
                "The camera refused the request (code {}).",
                code.unwrap_or(-1)
            ))),
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.link
            .peer
            .leave(&mut self.link.sock.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

// ----------------------------------------------------------------- video ---
/// Which way the camera should be turning. V380 repeats the command for as long as a button is held.
#[derive(Default)]
pub struct Steer(Mutex<Turning>, Mutex<VecDeque<Order>>);
#[derive(Default)]
struct Turning {
    way: u8,
    /// Commands that go out even when no button is held.
    left: u8,
    held: bool,
    since: Option<Instant>,
}
/// A command for an older camera, which takes some only next to its video. The sender learns when it went out.
pub(crate) struct Order {
    /// The number of the camera it is for. Another one may be in view by the time it goes out.
    device: u32,
    pub packet: [u8; 16],
    until: Instant,
    sent: std::sync::mpsc::SyncSender<()>,
}
impl Order {
    pub fn done(self) {
        let _ = self.sent.try_send(());
    }
}
/// How long an order waits for the video. It never goes out later than this: nobody expects it any more.
const ORDER_LIMIT: Duration = Duration::from_secs(4);
pub(crate) const TURN: Duration = Duration::from_millis(100);
/// The most commands one step may take.
pub(crate) const STEP_MOST: u8 = 10;
const TURN_LIMIT: Duration = Duration::from_secs(10);
impl Steer {
    /// `x` is positive to the right, `y` upwards. The camera turns along one of them at a time.
    fn way(x: f64, y: f64) -> u8 {
        if x == 0. && y == 0. {
            0
        } else if x.abs() > y.abs() {
            if x < 0. {
                3
            } else {
                4
            }
        } else if y > 0. {
            1
        } else {
            2
        }
    }
    /// Turn until `stop`.
    pub fn turn(&self, x: f64, y: f64) {
        self.set(Self::way(x, y), 1, true)
    }
    /// Turn by exactly `count` commands, however long the button is down.
    pub fn step(&self, x: f64, y: f64, count: u8) {
        self.set(Self::way(x, y), count.clamp(1, STEP_MOST), false)
    }
    fn set(&self, way: u8, left: u8, held: bool) {
        *self.0.lock().unwrap() = Turning {
            way,
            left,
            held,
            since: Some(Instant::now()),
        };
    }
    pub fn stop(&self) {
        let mut s = self.0.lock().unwrap();
        s.held = false;
        s.left = s.left.min(1);
    }
    /// A short tap still gives one command. A held button ends by itself if its release never arrives.
    pub(crate) fn next(&self) -> Option<u8> {
        let mut s = self.0.lock().unwrap();
        if s.since.is_some_and(|t| t.elapsed() > TURN_LIMIT) {
            *s = Turning::default()
        }
        let due = s.way != 0 && (s.left > 0 || s.held);
        s.left = s.left.saturating_sub(1);
        due.then_some(s.way)
    }
    /// Send this next to the video of the older camera in view, and wait until it is on its way.
    pub(crate) fn order(&self, device: u32, packet: [u8; 16]) -> Res<()> {
        let (sent, gone) = std::sync::mpsc::sync_channel(1);
        let until = Instant::now() + ORDER_LIMIT;
        self.1.lock().unwrap().push_back(Order {
            device,
            packet,
            until,
            sent,
        });
        gone.recv_timeout(ORDER_LIMIT + Duration::from_millis(500))
            .map_err(|_| other("The camera's live video has to be on for this. Wait for the picture and try again."))
    }
    pub(crate) fn next_order(&self, device: u32) -> Option<Order> {
        let mut waiting = self.1.lock().unwrap();
        waiting.retain(|o| o.until > Instant::now());
        let at = waiting.iter().position(|o| o.device == device)?;
        waiting.remove(at)
    }
}
/// Show the camera's video over V380's own protocol until the connection ends or `stop` is set.
/// `quality` is 1 for the small picture and 2 for the large one.
pub fn play(
    line: Line,
    quality: u8,
    stop: &AtomicBool,
    sink: &mut dyn Sink,
    steer: &Steer,
) -> Res<()> {
    let Line { mut sock, peer } = line;
    let result = watch(&mut sock, &peer, quality, stop, sink, steer);
    peer.leave(&mut sock);
    result
}
fn watch(
    sock: &mut TcpStream,
    peer: &Peer,
    quality: u8,
    stop: &AtomicBool,
    sink: &mut dyn Sink,
    steer: &Steer,
) -> Res<()> {
    sock.set_read_timeout(Some(Duration::from_secs(8)))?;
    write_message(
        sock,
        peer,
        STREAM,
        json!({"up": {"quality": quality, "video": 1, "audio": 1, "IDRreq": 1}}),
        0,
    )?;
    let (mut sound, mut told, mut last, mut turned) = (None, false, None, Instant::now());
    let mut sorter = crate::mp4::Sorter::default();
    while !stop.load(Ordering::Relaxed) {
        // The camera sends sound and pictures many times a second, so this comes round often enough.
        if turned.elapsed() >= TURN {
            if let Some(way) = steer.next() {
                turned = Instant::now();
                write_message(
                    sock,
                    peer,
                    ACTION,
                    json!({"daid": 0x60200, "vsbmp": 1, "no_rsp": true, "in": {"op": way, "cnt": 1}}),
                    0,
                )?;
            }
        }
        let media = match receive_any(sock, &peer.key).map_err(|e| {
            if told {
                e
            } else {
                Fail::new(e.kind, format!("The camera sent no video. {}", e.text))
            }
        })? {
            Received::Other => continue,
            Received::Media(data, sealed) => open_media(data, &peer.key, sealed)
                .ok_or_else(|| other("The camera sent damaged video."))?,
            Received::Message(m) => {
                let number = |v: &Value| v.as_u64().or_else(|| v.as_str()?.parse().ok());
                match m["method_id"].as_u64() {
                    Some(NETCHECK) => {
                        if let Some(sent) = m["params"].get("tms1") {
                            write_message(
                                sock,
                                peer,
                                NETCHECK as u32,
                                json!({"flag": 2, "tms1": sent, "decode_tms": 0}),
                                0,
                            )?;
                        }
                    }
                    Some(MEDIA_INFO) => {
                        let a = &m["params"]["aattr"];
                        let codec = number(&a["codec"]);
                        sound = sound_format(codec, number(&a["samplerate"]), number(&a["chns"]));
                        let name = match codec {
                            None => String::new(),
                            Some(105) => "G.726".into(),
                            Some(106) => "MP3".into(),
                            Some(108) => "Speex".into(),
                            Some(n) => format!("V380 type {n}"),
                        };
                        sink.ready(sound.as_ref(), if sound.is_some() { "" } else { &name });
                        told = true;
                    }
                    _ => {
                        if m["result"]["code"] == 1109 {
                            return Err(other("The camera is not taking another viewer right now. Try again in a minute."));
                        } else if let Some(code) = m["result"]["code"].as_i64().filter(|c| *c != OK)
                        {
                            return Err(other(format!(
                                "The camera refused to send video (code {code})."
                            )));
                        }
                    }
                }
                continue;
            }
        };
        if !told {
            continue;
        }
        if media.kind == SOUND {
            if let Some(format @ Audio::Plain { .. }) = &sound {
                sink.audio(format, &media.data);
                continue;
            }
            // ADTS: a 7-byte header, or 9 with a checksum, before each AAC frame.
            if let (Some(format), [0xFF, second, ..]) = (&sound, &media.data[..]) {
                if let Some(frame) = media.data.get(if second & 1 == 1 { 7 } else { 9 }..) {
                    sink.audio(format, frame)
                }
            }
            continue;
        }
        // After a gap the picture stays broken until the next one that stands alone.
        if media.kind != KEY_PICTURE
            && last.is_none_or(|n: u32| n.wrapping_add(1) != media.sequence)
        {
            last = None;
            continue;
        }
        last = Some(media.sequence);
        let parts = nals(&media.data);
        let sorted = sorter.sort(&parts);
        if let Some(p) = sorted.params {
            sink.params(p)
        }
        if !sorted.picture.is_empty() {
            sink.picture(
                &sorted.picture,
                media.stamp.wrapping_mul(90) as u32,
                media.kind == KEY_PICTURE,
            )
        }
    }
    Ok(())
}

/// V380's own numbers for sound formats.
fn sound_format(codec: Option<u64>, rate: Option<u64>, channels: Option<u64>) -> Option<Audio> {
    let channels = channels.unwrap_or(1).clamp(1, 2) as u8;
    let code = match codec? {
        AAC => {
            return Some(Audio::Aac {
                rate: rate.unwrap_or(16000) as u32,
                channels,
            })
        }
        100 => Code::Pcm { big: false },
        101 => Code::Adpcm,
        103 => Code::ALaw,
        104 => Code::MuLaw,
        _ => return None,
    };
    let rate = rate.unwrap_or(8000);
    (8000..=48000).contains(&rate).then_some(Audio::Plain {
        code,
        rate: rate as u32,
        channels,
    })
}

// ------------------------------------------- video without RTSP ---
static KNOWN: Mutex<std::collections::BTreeMap<String, String>> =
    Mutex::new(std::collections::BTreeMap::new());
/// The LAN password of a saved camera, for when its RTSP service is off.
pub fn know(host: &str, password: String) {
    if !host.is_empty() {
        KNOWN.lock().unwrap().insert(host.into(), password);
    }
}
/// A line to a saved camera on this network that offers V380's own service. None when there is no such service.
pub fn beside(host: &str) -> Option<Res<Line>> {
    let password = KNOWN.lock().unwrap().get(host).cloned()?;
    crate::link::here(host, PORT).then(|| Line::local(host, &password))
}

/// Wait for one full picture: its size, and whether the camera sends sound.
pub fn sample(way: crate::cloud::Way, limit: Duration) -> Res<(u32, u32, bool)> {
    struct One {
        size: Option<(u32, u32)>,
        sound: bool,
        stop: Arc<AtomicBool>,
    }
    impl Sink for One {
        fn params(&mut self, p: crate::mp4::Params) {
            self.size = Some((p.width, p.height))
        }
        fn picture(&mut self, _: &[Vec<u8>], _: u32, key: bool) {
            if key && self.size.is_some() {
                self.stop.store(true, Ordering::Relaxed)
            }
        }
        fn audio(&mut self, _: &Audio, _: &[u8]) {}
        fn ready(&mut self, audio: Option<&Audio>, _: &str) {
            self.sound = audio.is_some()
        }
    }
    let stop = Arc::new(AtomicBool::new(false));
    let mut one = One {
        size: None,
        sound: false,
        stop: stop.clone(),
    };
    let late = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        late.store(true, Ordering::Relaxed)
    });
    way.play(1, &stop, &mut one, &Steer::default())?;
    one.size.map(|(w, h)| (w, h, one.sound)).ok_or_else(|| {
        Fail::new(
            Kind::NoReply,
            "V380 connected, but the camera sent no picture.",
        )
    })
}

// -------------------------------------------------------- talk and alarm ---
const STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// IMA ADPCM: 505 samples become a 4-byte header and 252 bytes of audio.
#[derive(Default)]
pub struct Adpcm {
    index: i32,
}
impl Adpcm {
    pub fn encode(&mut self, samples: &[i16]) -> Vec<u8> {
        let mut value = samples[0] as i32;
        let mut out = samples[0].to_le_bytes().to_vec();
        out.extend([self.index as u8, 0]);
        for (i, &sample) in samples[1..].iter().enumerate() {
            let (step, diff) = (STEPS[self.index as usize], sample as i32 - value);
            let code = (diff.abs() * 4 / step).min(7);
            let change = (2 * code + 1) * step >> 3;
            value = (value + if diff < 0 { -change } else { change }).clamp(-32768, 32767);
            self.index = (self.index + if code < 4 { -1 } else { 2 * code - 6 }).clamp(0, 88);
            let code = (code | if diff < 0 { 8 } else { 0 }) as u8;
            if i % 2 == 1 {
                *out.last_mut().unwrap() |= code << 4
            } else {
                out.push(code)
            }
        }
        out
    }
}

pub fn from_adpcm(data: &[u8]) -> Vec<i16> {
    data.chunks(ADPCM_BLOCK).flat_map(adpcm_block).collect()
}
/// One block, however long: where it starts, then four bits for each sample.
pub(crate) fn adpcm_block(block: &[u8]) -> Vec<i16> {
    if block.len() <= 4 {
        return vec![];
    }
    let (mut value, mut index) = (
        i16::from_le_bytes([block[0], block[1]]) as i32,
        (block[2] as i32).min(88),
    );
    let mut out = vec![value as i16];
    for code in block[4..]
        .iter()
        .flat_map(|b| [b & 15, b >> 4])
        .map(i32::from)
    {
        let change = (2 * (code & 7) + 1) * STEPS[index as usize] >> 3;
        value = (value + if code & 8 != 0 { -change } else { change }).clamp(-32768, 32767);
        index = (index + if code & 7 < 4 { -1 } else { 2 * (code & 7) - 6 }).clamp(0, 88);
        out.push(value as i16);
    }
    out
}

pub fn flag(ability: &Value, group: &str, index: usize, bit: i64) -> bool {
    let v = &ability[group][index];
    v.as_i64()
        .or_else(|| v.as_str()?.parse().ok())
        .is_some_and(|v| v & bit != 0)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Check,
    Speak,
    Alarm,
}

/// Speaker or siren session.
pub struct Talk {
    host: String,
    password: String,
    session: Session,
    pub codec: &'static str,
    siren: Option<(bool, Instant)>, // command format and last trigger
    adpcm: Option<Adpcm>,
    double: bool,
    last: i32,
    pending: Vec<i16>,
    sequence: u32,
}
const CHUNK: usize = 505; // samples in one ADPCM block

impl Talk {
    pub fn new(host: &str, password: &str, mode: Mode) -> Res<Talk> {
        let session = Session::new(host, password, LIVE)?;
        let ability = session.request(ABILITY, json!({}))?["data"].take();
        let mut talk = Talk {
            host: host.into(),
            password: password.into(),
            session,
            codec: "V380",
            siren: None,
            adpcm: None,
            double: false,
            last: 0,
            pending: vec![],
            sequence: 0,
        };
        if mode == Mode::Alarm {
            talk.codec = "V380 alarm";
            let newer = flag(&ability, "detect", 7, 1);
            if !newer && !flag(&ability, "alert", 1, 4) {
                return Err(other("This camera does not report a siren."));
            }
            talk.siren = Some((newer, Instant::now()));
            siren(&talk.session, newer, 1)?;
        } else if !flag(&ability, "stream", 3, 2) {
            return Err(other("This camera does not report a speaker."));
        } else if mode == Mode::Speak {
            talk.start()?;
        }
        Ok(talk)
    }
    fn start(&mut self) -> Res<()> {
        // Talk rides on a live session, so ask for the small video stream.
        self.session.send(
            STREAM,
            json!({"up": {"quality": 1, "video": 1, "audio": 0, "IDRreq": 1}}),
        )?;
        let info = self
            .session
            .wait(|m| m["method_id"].as_u64() == Some(MEDIA_INFO))?;
        let audio = &info["params"]["aattr"];
        let get = |k: &str| {
            audio[k]
                .as_i64()
                .or_else(|| audio[k].as_str()?.parse().ok())
        };
        let (Some(codec), Some(rate), Some(bits), Some(chns)) =
            (get("codec"), get("samplerate"), get("bits"), get("chns"))
        else {
            return Err(other("The camera did not report its audio format."));
        };
        // V380 repeats the microphone format here even though the speaker data
        // is ADPCM. Only a PCM camera (100) gets the samples unencoded.
        if rate != 8000 && rate != 16000 {
            return Err(other(format!("Unsupported camera audio rate {rate}.")));
        }
        self.adpcm = (codec != 100).then(Adpcm::default);
        self.double = rate == 16000;
        self.session.send(STREAM, json!({"down": {"aattr": {"codec": codec, "samplerate": rate, "bits": bits, "chns": chns}}}))?;
        Ok(())
    }
    pub fn transmit(&mut self, samples: &[i16]) -> Res<()> {
        if !self.session.alive() {
            return Err(other("V380 session ended"));
        }
        // Some cameras play one announcement per trigger. Repeat only while
        // this client is actively sending, without an independent timer.
        if let Some((newer, last)) = &mut self.siren {
            if last.elapsed() >= Duration::from_secs(5) {
                siren(&self.session, *newer, 1)?;
                *last = Instant::now();
            }
            return Ok(());
        }
        for &s in samples {
            if self.double {
                self.pending.push(((self.last + s as i32) >> 1) as i16)
            }
            self.pending.push(s);
            self.last = s as i32;
        }
        while self.pending.len() >= CHUNK {
            let pcm: Vec<i16> = self.pending.drain(..CHUNK).collect();
            let data = match &mut self.adpcm {
                Some(a) => a.encode(&pcm),
                None => pcm.iter().flat_map(|s| s.to_le_bytes()).collect(),
            };
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            let link = &self.session.link;
            let frame = audio_frame(&data, &link.peer.key, self.sequence, stamp);
            link.peer
                .write(&mut link.sock.lock().unwrap(), MEDIA_CMD, &frame, 0)?;
            self.sequence += 1;
        }
        Ok(())
    }
}
fn siren(s: &Session, newer: bool, on: i32) -> Res<()> {
    if newer {
        s.request(
            ACTION,
            json!({"daid": 0x130205, "in": {"appid": 1, "act": on}}),
        )?;
    } else {
        s.send(
            ACTION,
            json!({"daid": 0xA0200, "no_rsp": true, "in": {"trigger": on}}),
        )?;
    }
    Ok(())
}
impl Drop for Talk {
    fn drop(&mut self) {
        if let Some((newer, _)) = self.siren {
            // Never leave the siren running because a link dropped.
            if !self.session.alive() || siren(&self.session, newer, 0).is_err() {
                if let Ok(backup) = Session::new(&self.host, &self.password, SETTINGS) {
                    let _ = siren(&backup, newer, 0);
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn steers_in_steps() {
        let steer = Steer::default();
        let sent = || -> Vec<u8> { std::iter::from_fn(|| steer.next()).take(50).collect() };
        steer.step(1., 0., 1);
        assert_eq!(sent(), [4]);
        steer.step(0., -1., 3);
        assert_eq!(sent(), [2, 2, 2]);
        steer.step(-1., 0., 200);
        assert_eq!(sent().len(), STEP_MOST as usize);
        // Stop cuts a step short.
        steer.step(-1., 0., 6);
        steer.stop();
        assert_eq!(sent(), [3]);
        // A held button goes on until it is released, and a short tap still counts.
        steer.turn(0., 1.);
        assert_eq!(sent().len(), 50);
        steer.stop();
        assert!(sent().is_empty());
        steer.turn(0., 1.);
        steer.stop();
        assert_eq!(sent(), [1]);
        steer.step(0., 0., 3);
        assert!(sent().is_empty());
    }
    /// The user's own camera, watched without RTSP: cargo test --lib real_local -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_local() {
        let c: Value = serde_json::from_slice(&std::fs::read("../config.json").unwrap()).unwrap();
        let password = ["lan_password", "password"]
            .iter()
            .filter_map(|k| c[*k].as_str())
            .find(|p| !p.is_empty())
            .unwrap_or("");
        let host = c["ip"].as_str().unwrap();
        assert!(beside(host).is_none());
        know(host, password.into());
        for quality in [2, 1] {
            struct Look {
                size: Option<(u32, u32)>,
                sound: Option<Audio>,
                heard: usize,
                seen: usize,
            }
            impl Sink for Look {
                fn params(&mut self, p: crate::mp4::Params) {
                    self.size = Some((p.width, p.height))
                }
                fn picture(&mut self, _: &[Vec<u8>], _: u32, _: bool) {
                    self.seen += 1
                }
                fn audio(&mut self, _: &Audio, _: &[u8]) {
                    self.heard += 1
                }
                fn ready(&mut self, a: Option<&Audio>, _: &str) {
                    self.sound = a.cloned()
                }
            }
            let stop = Arc::new(AtomicBool::new(false));
            let over = stop.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(12));
                over.store(true, Ordering::Relaxed)
            });
            let mut look = Look {
                size: None,
                sound: None,
                heard: 0,
                seen: 0,
            };
            let result = play(
                beside(host).unwrap().unwrap(),
                quality,
                &stop,
                &mut look,
                &Default::default(),
            );
            println!(
                "quality {quality}: {:?} {:?}, {} pictures, {} sounds, {:?}",
                look.size,
                look.sound,
                look.seen,
                look.heard,
                result.err().map(|e| e.text)
            );
        }
    }
    #[test]
    fn sound_formats() {
        let wave: Vec<i16> = (0..CHUNK)
            .map(|i| ((i as f64 * 0.2).sin() * 8000.) as i16)
            .collect();
        let mut coder = Adpcm::default();
        coder.encode(&wave);
        let packed = coder.encode(&wave);
        assert_eq!(packed.len(), ADPCM_BLOCK);
        let back = from_adpcm(&packed);
        assert_eq!(back.len(), CHUNK);
        assert!(back
            .iter()
            .zip(&wave)
            .all(|(a, b)| (*a as i32 - *b as i32).abs() < 1200));
        assert!(
            from_adpcm(&[1, 2, 200]).is_empty() && !from_adpcm(&[1, 2, 200, 0, 255]).is_empty()
        );
        let plain = |code, rate| {
            Some(Audio::Plain {
                code,
                rate,
                channels: 1,
            })
        };
        assert_eq!(
            sound_format(Some(101), Some(8000), Some(1)),
            plain(Code::Adpcm, 8000)
        );
        assert_eq!(
            sound_format(Some(103), Some(16000), None),
            plain(Code::ALaw, 16000)
        );
        assert_eq!(
            sound_format(Some(104), None, None),
            plain(Code::MuLaw, 8000)
        );
        assert_eq!(
            (
                sound_format(Some(105), Some(8000), None),
                sound_format(None, None, None),
                sound_format(Some(100), Some(0), None)
            ),
            (None, None, None)
        );
        // 16 kHz becomes 8 kHz: half as many samples of two bytes.
        let format = plain(Code::Pcm { big: false }, 16000).unwrap();
        let pcm: Vec<u8> = [1000i16; 400]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        assert_eq!(
            crate::audio::Decoder::new(&format).decode(&pcm),
            [1000i16; 200]
                .iter()
                .flat_map(|s| s.to_le_bytes())
                .collect::<Vec<_>>()
        );
    }
    #[test]
    fn camera_numbers() {
        let answer =
            b"NVDEVRESULT^300^00:11:22:33:44:55^192.168.1.9^255.255.255.0^192.168.1.1^87654321^1^x";
        assert_eq!(
            (
                own_number(answer, &[5, 87654321]),
                own_number(answer, &[5]),
                own_number(b"x^5", &[5])
            ),
            (Some(87654321), None, None)
        );
        assert!(numbers(
            &["8.8.8.8".into(), "x".into()],
            &[5],
            Duration::from_secs(9)
        )
        .is_empty());
    }
    #[test]
    fn sealing() {
        let key: Key = std::array::from_fn(|i| i as u8);
        for n in [0, 1, 15, 16, 40] {
            let data = vec![7u8; n];
            assert_eq!(unseal(&seal(&data, &key), &key).unwrap(), data);
        }
        assert!(unseal(&[1; 15], &key).is_err());
        // FIPS-197 / SP 800-38A F.2.1, first block
        let mut k = [0u8; 32];
        k[..16].copy_from_slice(&[
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf,
            0x4f, 0x3c,
        ]);
        for i in 0..16 {
            k[16 + i] = i as u8
        }
        let mut b = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a,
        ];
        encrypt(&mut b, &k);
        assert_eq!(hex(&b), "7649abac8119b246cee98e9b12e9197d");
    }
    #[test]
    fn adpcm_size_and_header() {
        let mut a = Adpcm::default();
        let tone: Vec<i16> = (0..505)
            .map(|i| ((i as f32 / 5.).sin() * 9000.) as i16)
            .collect();
        let out = a.encode(&tone);
        assert_eq!(out.len(), 256);
        assert_eq!(out[..2], tone[0].to_le_bytes());
        assert_eq!(a.encode(&tone)[2] as i32, {
            let mut b = Adpcm::default();
            b.encode(&tone);
            b.index
        });
    }
    #[test]
    fn only_local_addresses() {
        for host in ["8.8.8.8", "example.com", ""] {
            assert!(Session::new(host, "x", SETTINGS).is_err())
        }
    }
}
