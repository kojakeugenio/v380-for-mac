//! RTSP over one TCP connection: H.264 video and the camera microphone.
use crate::mp4::Params;
use crate::util::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Audio {
    Aac { rate: u32, channels: u8 },
    Plain { code: Code, rate: u32, channels: u8 },
}
/// Sound that needs no real decoder. Pcm is 16-bit, little-endian unless `big`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Code {
    MuLaw,
    ALaw,
    Pcm { big: bool },
    Adpcm,
}

#[derive(Debug, Default)]
struct Track {
    video: bool,
    pt: u8,
    codec: String,
    rate: u32,
    channels: u8,
    fmtp: String,
    control: String,
}

pub trait Sink {
    fn params(&mut self, p: Params);
    /// One picture: its NAL units, 90 kHz time, and whether it stands alone.
    fn picture(&mut self, nals: &[Vec<u8>], time: u32, key: bool);
    fn audio(&mut self, format: &Audio, data: &[u8]);
    fn ready(&mut self, audio: Option<&Audio>, audio_name: &str);
    /// The camera's own time of the first picture, in milliseconds, for those who can use it.
    fn began(&mut self, _stamp: u64) {}
}

fn tracks(sdp: &str) -> Vec<Track> {
    let mut out: Vec<Track> = vec![];
    for line in sdp.lines().map(str::trim) {
        if let Some(m) = line.strip_prefix("m=") {
            let f: Vec<&str> = m.split_whitespace().collect();
            let pt = f.get(3).and_then(|p| p.parse().ok()).unwrap_or(255);
            let codec = match pt {
                0 => "PCMU",
                8 => "PCMA",
                _ => "",
            };
            out.push(Track {
                video: f.first() == Some(&"video"),
                pt,
                codec: codec.into(),
                rate: 8000,
                channels: 1,
                ..Default::default()
            });
            if !matches!(f.first(), Some(&"video" | &"audio")) {
                out.last_mut().unwrap().pt = 255
            }
            continue;
        }
        let Some(t) = out.last_mut() else { continue };
        if let Some(c) = line.strip_prefix("a=control:") {
            t.control = c.trim().into()
        } else if let Some((pt, rest)) = line
            .strip_prefix("a=rtpmap:")
            .and_then(|r| r.trim().split_once(' '))
        {
            if pt.parse() != Ok(t.pt) {
                continue;
            }
            let mut f = rest.trim().split('/');
            t.codec = f.next().unwrap_or("").to_uppercase();
            t.rate = f.next().and_then(|r| r.parse().ok()).unwrap_or(8000);
            t.channels = f.next().and_then(|r| r.parse().ok()).unwrap_or(1);
        } else if let Some((pt, rest)) = line
            .strip_prefix("a=fmtp:")
            .and_then(|r| r.trim().split_once(' '))
        {
            if pt.parse() == Ok(t.pt) {
                t.fmtp = rest.into()
            }
        } else if line.eq_ignore_ascii_case("a=inactive") {
            t.pt = 255
        }
    }
    out.retain(|t| t.pt < 128);
    out
}
fn option<'a>(fmtp: &'a str, name: &str) -> Option<&'a str> {
    fmtp.split(';')
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
}
fn audio_format(t: &Track) -> Option<Audio> {
    match t.codec.as_str() {
        "PCMU" | "G711U" | "G711-ULAW" | "PCMA" | "G711A" | "G711-ALAW" | "L16"
            if t.rate >= 8000 =>
        {
            Some(Audio::Plain {
                rate: t.rate,
                channels: t.channels,
                code: match t.codec.as_str() {
                    "L16" => Code::Pcm { big: true },
                    "PCMU" | "G711U" | "G711-ULAW" => Code::MuLaw,
                    _ => Code::ALaw,
                },
            })
        }
        // Cheap cameras leave these two out. They are the usual ones.
        "MPEG4-GENERIC"
            if matches!(option(&t.fmtp, "sizelength"), None | Some("13"))
                && matches!(option(&t.fmtp, "indexlength"), None | Some("3")) =>
        {
            Some(Audio::Aac {
                rate: t.rate,
                channels: t.channels,
            })
        }
        _ => None,
    }
}

struct Client {
    reader: BufReader<TcpStream>,
    url: Url,
    session: String,
    challenge: String,
    seq: u32,
}

impl Client {
    fn send(&mut self, method: &str, uri: &str, header: &str) -> Res<()> {
        self.seq += 1;
        let mut text = format!(
            "{method} {uri} RTSP/1.0\r\nCSeq: {}\r\nUser-Agent: V380Viewer\r\n",
            self.seq
        );
        if !self.session.is_empty() {
            text += &format!("Session: {}\r\n", self.session)
        }
        if !self.challenge.is_empty() {
            let auth = authorization(
                &self.challenge,
                method,
                uri,
                &self.url.user,
                &self.url.password,
                self.seq,
            )
            .ok_or_else(|| other("Unsupported camera authentication method."))?;
            text += &format!("Authorization: {auth}\r\n");
        }
        if !header.is_empty() {
            text += &format!("{header}\r\n")
        }
        self.reader
            .get_mut()
            .write_all((text + "\r\n").as_bytes())?;
        Ok(())
    }
    fn line(&mut self) -> Res<String> {
        let mut b = vec![];
        (&mut self.reader).take(8192).read_until(b'\n', &mut b)?;
        if b.is_empty() {
            return Err(other("The camera closed the video connection."));
        }
        Ok(String::from_utf8_lossy(&b).trim().into())
    }
    fn response(&mut self) -> Res<(u16, Vec<(String, String)>, Vec<u8>)> {
        let code = self
            .line()?
            .split_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .ok_or_else(|| other("The camera sent a damaged reply."))?;
        let mut headers = vec![];
        loop {
            let line = self.line()?;
            if line.is_empty() || headers.len() > 80 {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                headers.push((k.to_lowercase(), v.trim().to_string()))
            }
        }
        let size: usize = find(&headers, "content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if size > 262_144 {
            return Err(other("The camera sent an oversized reply."));
        }
        let mut body = vec![0; size];
        self.reader.read_exact(&mut body)?;
        Ok((code, headers, body))
    }
    fn request(
        &mut self,
        method: &str,
        uri: &str,
        header: &str,
    ) -> Res<(Vec<(String, String)>, Vec<u8>)> {
        for attempt in 0..2 {
            self.send(method, uri, header)?;
            // Media can already be flowing between a request and its answer.
            while self.reader.fill_buf()?.first() == Some(&b'$') {
                self.packet()?;
            }
            let (code, headers, body) = self.response()?;
            match code {
                200 => return Ok((headers, body)),
                401 if attempt == 0 => {
                    let all: Vec<&String> = headers
                        .iter()
                        .filter(|h| h.0 == "www-authenticate")
                        .map(|h| &h.1)
                        .collect();
                    self.challenge = all
                        .iter()
                        .find(|c| c.to_lowercase().starts_with("digest"))
                        .or(all.first())
                        .map(|c| c.to_string())
                        .unwrap_or_default();
                }
                401 => return Err(Fail::new(Kind::Login, "Camera rejected the video login.")),
                code => return Err(other(format!("Camera rejected {method} (RTSP {code})."))),
            }
        }
        Err(Fail::new(Kind::Login, "Camera rejected the video login."))
    }
    fn packet(&mut self) -> Res<(u8, Vec<u8>)> {
        let mut head = [0; 4];
        self.reader.read_exact(&mut head)?;
        let mut data = vec![0; u16::from_be_bytes([head[2], head[3]]) as usize];
        self.reader.read_exact(&mut data)?;
        Ok((head[1], data))
    }
}
fn find<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|h| h.0 == name).map(|h| h.1.as_str())
}

fn payload(p: &[u8], pt: u8) -> Option<(&[u8], bool, u32)> {
    if p.len() < 12 || p[0] >> 6 != 2 || p[1] & 127 != pt {
        return None;
    }
    let mut start = 12 + 4 * (p[0] & 15) as usize;
    if p[0] & 16 != 0 {
        start += 4 + 4 * u16::from_be_bytes([*p.get(start + 2)?, *p.get(start + 3)?]) as usize
    }
    let end = p.len().checked_sub(if p[0] & 32 != 0 {
        *p.last()? as usize
    } else {
        0
    })?;
    Some((
        p.get(start..end)?,
        p[1] & 128 != 0,
        u32::from_be_bytes(p[4..8].try_into().unwrap()),
    ))
}

/// Puts H.264 pictures back together from RTP packets (RFC 6184).
#[derive(Default)]
struct Depacketizer {
    nals: Vec<Vec<u8>>,
    partial: Option<Vec<u8>>,
    time: u32,
    sps: Vec<u8>,
    pps: Vec<u8>,
}
impl Depacketizer {
    fn push(&mut self, data: &[u8], marker: bool, time: u32, sink: &mut dyn Sink) {
        if time != self.time {
            self.flush(sink)
        }
        self.time = time;
        match data.first().map(|b| b & 31) {
            Some(1..=23) => self.nal(data.to_vec()),
            Some(24) => {
                let mut rest = &data[1..];
                while rest.len() > 2 {
                    let n = u16::from_be_bytes([rest[0], rest[1]]) as usize;
                    let Some(nal) = rest.get(2..2 + n) else { break };
                    if n > 0 {
                        self.nal(nal.to_vec())
                    }
                    rest = &rest[2 + n..];
                }
            }
            Some(28) if data.len() > 2 => {
                if data[1] & 128 != 0 {
                    self.partial = Some(vec![data[0] & 0xE0 | data[1] & 31])
                }
                if let Some(p) = &mut self.partial {
                    p.extend(&data[2..])
                }
                if data[1] & 64 != 0 {
                    if let Some(p) = self.partial.take() {
                        self.nal(p)
                    }
                }
            }
            _ => {}
        }
        if marker {
            self.flush(sink)
        }
    }
    /// V380 cameras join parameters and the full picture into one unit, with start codes between them.
    fn nal(&mut self, nal: Vec<u8>) {
        if let Some(i) = nal.windows(3).position(|w| w == [0, 0, 1]) {
            let mut first = &nal[..i];
            while let [rest @ .., 0] = first {
                first = rest
            }
            if !first.is_empty() {
                self.nal(first.to_vec())
            }
            if nal.len() > i + 3 {
                self.nal(nal[i + 3..].to_vec())
            }
            return;
        }
        match nal[0] & 31 {
            7 => self.sps = nal,
            8 => self.pps = nal,
            1 | 5 => self.nals.push(nal),
            _ => {}
        }
    }
    fn flush(&mut self, sink: &mut dyn Sink) {
        if self.nals.is_empty() {
            return;
        }
        let nals = std::mem::take(&mut self.nals);
        if !self.sps.is_empty() && !self.pps.is_empty() {
            if let Some(p) = Params::h264(&self.sps, &self.pps) {
                sink.params(p)
            }
        }
        sink.picture(&nals, self.time, nals.iter().any(|n| n[0] & 31 == 5));
    }
}

/// Play until the connection ends or `stop` is set.
pub fn play(address: &Url, stop: &AtomicBool, sink: &mut dyn Sink) -> Res<()> {
    if address.scheme != "rtsp" {
        return Err(bad("The video address must start with rtsp://"));
    }
    let sock =
        crate::link::connect(&address.host, address.port.unwrap_or(554), 3).map_err(|_| {
            Fail::new(
                Kind::Unavailable,
                crate::link::reason("Cannot reach the camera."),
            )
        })?;
    sock.set_read_timeout(Some(Duration::from_secs(8)))?;
    let mut c = Client {
        reader: BufReader::with_capacity(1 << 16, sock),
        url: address.clone(),
        session: String::new(),
        challenge: String::new(),
        seq: 0,
    };
    let plain = address.plain();
    let (headers, body) = c.request("DESCRIBE", &plain, "Accept: application/sdp")?;
    let base = find(&headers, "content-base")
        .unwrap_or(&plain)
        .trim_end_matches('/')
        .to_string();
    let all = tracks(&String::from_utf8_lossy(&body));
    let video = all
        .iter()
        .find(|t| t.video)
        .ok_or_else(|| other("The camera sent no video track."))?;
    if video.codec != "H264" {
        return Err(other(format!(
            "The camera sends {} video. Choose H.264 in the camera's own settings.",
            video.codec
        )));
    }
    let sound = all.iter().find(|t| !t.video && audio_format(t).is_some());
    let format = sound.and_then(audio_format);
    let mut pictures = Depacketizer::default();
    if let Some(sets) = option(&video.fmtp, "sprop-parameter-sets") {
        for set in sets.split(',').filter_map(unb64).filter(|s| !s.is_empty()) {
            pictures.nal(set)
        }
    }
    let mut channels = [255u8; 2];
    for (i, t) in [Some(video), sound].into_iter().enumerate() {
        let Some(t) = t else { continue };
        let target = if t.control.starts_with("rtsp://") {
            t.control.clone()
        } else {
            format!("{base}/{}", t.control.trim_start_matches('/'))
        };
        let (headers, _) = c.request(
            "SETUP",
            &target,
            &format!(
                "Transport: RTP/AVP/TCP;unicast;interleaved={}-{}",
                i * 2,
                i * 2 + 1
            ),
        )?;
        if let Some(s) = find(&headers, "session") {
            c.session = s.split(';').next().unwrap_or("").into()
        }
        channels[i] = find(&headers, "transport")
            .and_then(|t| t.split(';').find_map(|p| p.strip_prefix("interleaved=")))
            .and_then(|v| v.split('-').next()?.parse().ok())
            .unwrap_or(i as u8 * 2);
    }
    let name = all
        .iter()
        .find(|t| !t.video)
        .map(|t| t.codec.as_str())
        .unwrap_or("");
    sink.ready(format.as_ref(), name);
    c.request("PLAY", &plain, "Range: npt=0.000-")?;
    let mut last = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if last.elapsed() > Duration::from_secs(20) {
            c.send("OPTIONS", &plain, "")?;
            last = Instant::now();
        }
        match c.reader.fill_buf()?.first() {
            Some(b'$') => {}
            Some(_) => {
                c.response()?;
                continue;
            }
            None => return Err(other("The camera closed the video connection.")),
        }
        let (channel, data) = c.packet()?;
        if channel == channels[0] {
            if let Some((p, marker, time)) = payload(&data, video.pt) {
                pictures.push(p, marker, time, sink)
            }
        } else if channel == channels[1] {
            let (Some(t), Some(f)) = (sound, &format) else {
                continue;
            };
            let Some((p, _, _)) = payload(&data, t.pt) else {
                continue;
            };
            if !matches!(f, Audio::Aac { .. }) {
                sink.audio(f, p);
                continue;
            }
            // RFC 3640: a table of 16-bit sizes, then the audio units.
            if p.len() < 2 {
                continue;
            }
            let bits = u16::from_be_bytes([p[0], p[1]]) as usize;
            let mut at = 2 + bits / 8;
            for h in p.get(2..at).unwrap_or(&[]).chunks_exact(2) {
                let n = (u16::from_be_bytes([h[0], h[1]]) >> 3) as usize;
                let Some(unit) = p.get(at..at + n) else { break };
                sink.audio(f, unit);
                at += n;
            }
        }
    }
    let _ = c.send("TEARDOWN", &plain, "");
    Ok(())
}

pub fn g711(data: &[u8], mu: bool) -> Vec<i16> {
    data.iter()
        .map(|&b| {
            if mu {
                let x = !b as i32;
                let y = (((x & 15) * 8 + 132) << (x >> 4 & 7)) - 132;
                (if x & 128 != 0 { -y } else { y }) as i16
            } else {
                let x = (b ^ 85) as i32;
                let (e, mut y) = (x >> 4 & 7, (x & 15) * 16 + 8);
                if e > 0 {
                    y = (y + 256) << (e - 1)
                }
                (if x & 128 != 0 { y } else { -y }) as i16
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    const SDP: &str = "v=0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1;sprop-parameter-sets=J03gKI1oBQBboQAAAwABAAADACgPFCKg,KO4DEkg=\r\na=control:track1\r\nm=audio 0 RTP/AVP 97\r\na=rtpmap:97 MPEG4-GENERIC/16000/1\r\na=fmtp:97 streamtype=5;mode=AAC-hbr;sizelength=13;indexlength=3;config=\r\na=control:track2\r\n";
    #[test]
    fn reads_the_camera_description() {
        let t = tracks(SDP);
        assert_eq!(
            (t.len(), t[0].codec.as_str(), t[0].control.as_str()),
            (2, "H264", "track1")
        );
        assert_eq!(
            audio_format(&t[1]),
            Some(Audio::Aac {
                rate: 16000,
                channels: 1
            })
        );
    }
    #[derive(Default)]
    struct Got(Vec<(Vec<Vec<u8>>, u32, bool)>);
    impl Sink for Got {
        fn params(&mut self, _: Params) {}
        fn picture(&mut self, n: &[Vec<u8>], t: u32, k: bool) {
            self.0.push((n.to_vec(), t, k))
        }
        fn audio(&mut self, _: &Audio, _: &[u8]) {}
        fn ready(&mut self, _: Option<&Audio>, _: &str) {}
    }
    #[test]
    fn rebuilds_split_pictures() {
        let (mut d, mut g) = (Depacketizer::default(), Got::default());
        d.push(&[0x7C, 0x85, 1, 2], false, 10, &mut g);
        d.push(&[0x7C, 0x05, 3], false, 10, &mut g);
        d.push(&[0x7C, 0x45, 4], true, 10, &mut g);
        d.push(&[24, 0, 2, 0x41, 9, 0, 1, 0x41], true, 20, &mut g);
        d.push(&[24, 0, 9, 1], true, 30, &mut g); // cut short
        d.push(&[], true, 40, &mut g);
        assert_eq!(
            g.0,
            vec![
                (vec![vec![0x65, 1, 2, 3, 4]], 10, true),
                (vec![vec![0x41, 9], vec![0x41]], 20, false)
            ]
        );
    }
    #[test]
    fn full_picture_hidden_in_parameters() {
        let (mut d, mut g) = (Depacketizer::default(), Got::default());
        d.push(
            &[0x3C, 0x87, 0x4D, 9, 0, 0, 0, 1, 0x28, 7, 0, 0],
            false,
            10,
            &mut g,
        );
        d.push(&[0x3C, 0x47, 0, 1, 0x65, 5, 6], true, 10, &mut g);
        assert_eq!((d.sps, d.pps), (vec![0x27, 0x4D, 9], vec![0x28, 7]));
        assert_eq!(g.0, vec![(vec![vec![0x65, 5, 6]], 10, true)]);
    }
    #[test]
    fn damaged_packets_are_ignored() {
        assert!(payload(&[0x80; 5], 0).is_none());
        assert!(payload(&[0x90, 96, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 96).is_none());
        let mut p = vec![0xA0, 96, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 200];
        p[12] = 200;
        assert!(payload(&p, 96).is_none());
    }
    #[test]
    fn g711_ends() {
        assert_eq!(g711(&[0xFF, 0x00, 0x80], true), vec![0, -32124, 32124]);
        assert_eq!(g711(&[0xD5, 0x55], false), vec![8, -8]);
    }
}
