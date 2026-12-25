//! Minimal ONVIF client: discovery, stream address and pan/tilt.
use crate::util::*;
use chrono::{DateTime, TimeZone, Utc};
use roxmltree::{Document, Node};
use sha1::{Digest, Sha1};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::UdpSocket;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Found {
    pub ip: String,
    pub xaddr: String,
}

/// WS-Discovery probe.
/// Ask from this device's address `from` for ONVIF cameras, or only the camera at `target`.
pub fn discover(
    seconds: f32,
    target: Option<&str>,
    from: std::net::Ipv4Addr,
) -> std::io::Result<Vec<Found>> {
    let id = hex(&random::<16>());
    let probe = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><e:Envelope xmlns:e=\"http://www.w3.org/2003/05/soap-envelope\" \
xmlns:w=\"http://schemas.xmlsoap.org/ws/2004/08/addressing\" xmlns:d=\"http://schemas.xmlsoap.org/ws/2005/04/discovery\" \
xmlns:dn=\"http://www.onvif.org/ver10/network/wsdl\"><e:Header><w:MessageID>uuid:{}-{}-{}-{}-{}</w:MessageID>\
<w:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</w:To><w:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</w:Action>\
</e:Header><e:Body><d:Probe><d:Types>dn:NetworkVideoTransmitter</d:Types></d:Probe></e:Body></e:Envelope>",
        &id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..]);
    let sock = UdpSocket::bind((from, 0))?;
    sock.set_multicast_ttl_v4(2)?;
    sock.send_to(
        probe.as_bytes(),
        (target.unwrap_or("239.255.255.250"), 3702),
    )?;
    // Some cameras only answer the open question, and Wi-Fi loses such messages easily.
    let open = probe.replace("<d:Types>dn:NetworkVideoTransmitter</d:Types>", "");
    let (start, mut again) = (Instant::now(), 1);
    let end = start + Duration::from_secs_f32(seconds);
    let (mut found, mut buf): (Vec<Found>, _) = (vec![], vec![0; 65535]);
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        if again < 4 && start.elapsed() >= Duration::from_millis(400 * again) {
            let _ = sock.send_to(
                if again % 2 == 1 { &open } else { &probe }.as_bytes(),
                (target.unwrap_or("239.255.255.250"), 3702),
            );
            again += 1;
        }
        sock.set_read_timeout(Some(left.min(Duration::from_millis(200))))?;
        let Ok((n, from)) = sock.recv_from(&mut buf) else {
            continue;
        };
        let ip = from.ip().to_string();
        if target.is_some_and(|t| t != ip) || found.iter().any(|f| f.ip == ip) {
            continue;
        }
        let text = String::from_utf8_lossy(&buf[..n]);
        let xaddr = text
            .split_once("XAddrs>")
            .and_then(|(_, r)| r.split(['<', ' ']).next())
            .unwrap_or("")
            .to_string();
        let done = target.is_some() && !xaddr.is_empty();
        found.push(Found { ip, xaddr });
        if done {
            break;
        }
    }
    Ok(found)
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn node<'a>(n: Node<'a, 'a>, tag: &str) -> Option<Node<'a, 'a>> {
    n.descendants().find(|c| c.tag_name().name() == tag)
}
fn text(n: Node, tag: &str) -> String {
    n.descendants()
        .find(|c| c.tag_name().name() == tag)
        .and_then(|c| c.text())
        .unwrap_or("")
        .trim()
        .into()
}

fn post(
    url: &Url,
    action: &str,
    body: &str,
    user: &str,
    password: &str,
) -> std::io::Result<(u16, Vec<u8>)> {
    let path = if url.path.is_empty() { "/" } else { &url.path };
    let mut login = String::new();
    for attempt in 0..2 {
        let mut s = crate::link::connect(&url.host, url.port.unwrap_or(80), 5)?;
        s.write_all(format!("POST {path} HTTP/1.1\r\nHost: {}:{}\r\nContent-Type: application/soap+xml; charset=utf-8; action=\"{action}\"\r\n\
Content-Length: {}\r\nConnection: close\r\n{login}\r\n{body}", url.host, url.port.unwrap_or(80), body.len()).as_bytes())?;
        let mut r = BufReader::new(s);
        let mut line = String::new();
        r.read_line(&mut line)?;
        let code = line
            .split_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        let (mut size, mut chunked, mut challenge) = (None, false, String::new());
        loop {
            line.clear();
            if r.read_line(&mut line)? == 0 || line.trim().is_empty() {
                break;
            }
            let Some((k, v)) = line.trim().split_once(':') else {
                continue;
            };
            match k.to_lowercase().as_str() {
                "content-length" => size = v.trim().parse::<u64>().ok(),
                "transfer-encoding" => chunked = v.to_lowercase().contains("chunked"),
                "www-authenticate" if !challenge.to_lowercase().starts_with("digest") => {
                    challenge = v.trim().into()
                }
                _ => {}
            }
        }
        let mut data = vec![];
        if chunked {
            loop {
                line.clear();
                r.read_line(&mut line)?;
                let n = u64::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16)
                    .unwrap_or(0);
                if n == 0 || data.len() as u64 + n > 4 << 20 {
                    break;
                }
                (&mut r).take(n).read_to_end(&mut data)?;
                line.clear();
                r.read_line(&mut line)?;
            }
        } else {
            let _ = (&mut r)
                .take(size.unwrap_or(4 << 20).min(4 << 20))
                .read_to_end(&mut data);
        }
        if code == 401 && attempt == 0 && !user.is_empty() {
            if let Some(a) = authorization(&challenge, "POST", path, user, password, 1) {
                login = format!("Authorization: {a}\r\n");
                continue;
            }
        }
        return Ok((code, data));
    }
    unreachable!()
}

fn rejected(reason: &str) -> bool {
    let r = reason.to_lowercase();
    [
        "notauthorized",
        "not authorized",
        "unauthori",
        "authentication",
        "invalidsecurity",
        "invalid user",
        "invaliduser",
        "password",
        "access denied",
        "failedauth",
        "failed auth",
    ]
    .iter()
    .any(|w| r.contains(w))
}

#[derive(Clone, Default)]
pub struct Camera {
    pub host: String,
    user: String,
    password: String,
    device: String,
    media: String,
    ptz: String,
    imaging: String,
    source: String,
    profile: String,
    offset: i64,
    pub maker: String,
    pub model: String,
}
const NS: [(&str, &str); 5] = [
    ("tds", "http://www.onvif.org/ver10/device/wsdl"),
    ("trt", "http://www.onvif.org/ver10/media/wsdl"),
    ("tptz", "http://www.onvif.org/ver20/ptz/wsdl"),
    ("timg", "http://www.onvif.org/ver20/imaging/wsdl"),
    ("tt", "http://www.onvif.org/ver10/schema"),
];

impl Camera {
    pub fn connect(host: &str, port: u16, user: &str, password: &str) -> Res<Camera> {
        let mut c = Camera {
            host: host.into(),
            user: user.into(),
            password: password.into(),
            device: format!("http://{host}:{port}/onvif/device_service"),
            ..Default::default()
        };
        if let Err(e) = c.setup() {
            if e.kind != Kind::Unavailable {
                return Err(e);
            }
            // Ask only the configured camera for its actual device endpoint.
            let found = discover(1.5, Some(host), std::net::Ipv4Addr::UNSPECIFIED)
                .ok()
                .and_then(|f| f.into_iter().next())
                .map(|f| f.xaddr)
                .unwrap_or_default();
            if found == c.device
                || !Url::parse(&found)
                    .is_some_and(|u| u.scheme == "http" && u.host == host && u.user.is_empty())
            {
                return Err(e);
            }
            c.device = found;
            c.setup()?;
        }
        if let Ok(reply) = c.call(&c.device, "tds:GetDeviceInformation", "", true) {
            if let Ok(doc) = Document::parse(&reply) {
                c.maker = text(doc.root(), "Manufacturer");
                c.model = text(doc.root(), "Model");
            }
        }
        Ok(c)
    }
    fn security(&self) -> String {
        if self.user.is_empty() {
            return String::new();
        }
        let nonce = random::<16>();
        let created = (Utc::now() + chrono::Duration::seconds(self.offset))
            .format("%Y-%m-%dT%H:%M:%S.000Z")
            .to_string();
        let digest = b64(&Sha1::new()
            .chain_update(nonce)
            .chain_update(&created)
            .chain_update(&self.password)
            .finalize());
        const W: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-";
        format!("<s:Header><Security s:mustUnderstand=\"1\" xmlns=\"{W}wssecurity-secext-1.0.xsd\"><UsernameToken><Username>{}</Username>\
<Password Type=\"{W}username-token-profile-1.0#PasswordDigest\">{digest}</Password>\
<Nonce EncodingType=\"{W}soap-message-security-1.0#Base64Binary\">{}</Nonce>\
<Created xmlns=\"{W}wssecurity-utility-1.0.xsd\">{created}</Created></UsernameToken></Security></s:Header>", xml(&self.user), b64(&nonce))
    }
    fn call(&self, url: &str, operation: &str, inner: &str, auth: bool) -> Res<String> {
        let (prefix, name) = operation.split_once(':').unwrap();
        let spaces: String = NS
            .iter()
            .map(|(p, u)| format!(" xmlns:{p}=\"{u}\""))
            .collect();
        let action = format!("{}/{name}", NS.iter().find(|n| n.0 == prefix).unwrap().1);
        let body = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"{spaces}>{}\
<s:Body><{operation}>{inner}</{operation}></s:Body></s:Envelope>", if auth { self.security() } else { String::new() });
        let place = Url::parse(url)
            .filter(|u| u.scheme == "http")
            .ok_or_else(|| {
                Fail::new(
                    Kind::Unavailable,
                    "The camera's ONVIF address is not supported.",
                )
            })?;
        let stage = format!("{name} on port {}", place.port.unwrap_or(80));
        let (user, password) = if auth {
            (self.user.as_str(), self.password.as_str())
        } else {
            ("", "")
        };
        let (code, data) = post(&place, &action, &body, user, password).map_err(|e| {
            let why = match e.kind() {
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
                    "connection timed out"
                }
                std::io::ErrorKind::ConnectionRefused => "connection refused",
                std::io::ErrorKind::PermissionDenied => "network access blocked",
                _ => "camera unreachable",
            };
            Fail::new(
                Kind::Unavailable,
                format!("{stage}: {why}. Check ONVIF and the service port."),
            )
        })?;
        let reply = String::from_utf8_lossy(&data).trim().to_string();
        let doc = Document::parse(&reply).ok();
        let fault = doc
            .as_ref()
            .and_then(|d| node(d.root(), "Fault"))
            .map(|f| f.descendants().filter_map(|n| n.text()).collect::<String>());
        if matches!(code, 401 | 403) || fault.as_deref().is_some_and(rejected) {
            return Err(Fail::new(
                Kind::Login,
                format!("{stage}: login rejected. Check the LAN username and password."),
            ));
        }
        match code {
            404 | 405 => {
                return Err(Fail::new(
                    Kind::Unavailable,
                    format!("{stage}: service unavailable (HTTP {code})."),
                ))
            }
            200 if doc.is_none() => {
                return Err(Fail::new(
                    Kind::Unavailable,
                    format!("{stage}: expected an ONVIF reply. Check the service port."),
                ))
            }
            200 if fault.is_some() => {
                return Err(other(format!("{stage}: camera returned a SOAP fault.")))
            }
            200 => {}
            _ => return Err(other(format!("{stage}: camera returned HTTP {code}."))),
        }
        drop(doc);
        Ok(reply)
    }
    /// Some cameras report an internal or wrong IP; keep to the configured one.
    fn fix(&self, address: &str) -> String {
        Url::parse(address)
            .map(|mut u| {
                u.host = self.host.clone();
                u.plain()
            })
            .unwrap_or_default()
    }
    fn setup(&mut self) -> Res<()> {
        // Cheap clocks are often off by hours, which makes the login proof get rejected.
        if let Ok(reply) = self.call(&self.device, "tds:GetSystemDateAndTime", "", false) {
            if let Some(utc) = Document::parse(&reply)
                .ok()
                .as_ref()
                .and_then(|d| camera_time(d.root()))
            {
                self.offset = (utc - Utc::now()).num_seconds();
            }
        }
        match self.call(
            &self.device,
            "tds:GetCapabilities",
            "<tds:Category>All</tds:Category>",
            true,
        ) {
            Ok(reply) => {
                let doc = Document::parse(&reply).map_err(|_| other("Damaged ONVIF reply."))?;
                let address = |tag| {
                    node(doc.root(), tag)
                        .map(|n| self.fix(&text(n, "XAddr")))
                        .unwrap_or_default()
                };
                let (m, p, i) = (address("Media"), address("PTZ"), address("Imaging"));
                (self.media, self.ptz, self.imaging) = (m, p, i);
            }
            Err(e) if matches!(e.kind, Kind::Login | Kind::Unavailable) => return Err(e),
            Err(_) => {}
        }
        if self.media.is_empty() {
            let reply = self.call(
                &self.device,
                "tds:GetServices",
                "<tds:IncludeCapability>false</tds:IncludeCapability>",
                true,
            )?;
            let doc = Document::parse(&reply).map_err(|_| other("Damaged ONVIF reply."))?;
            let service = doc
                .descendants()
                .find(|n| n.tag_name().name() == "Service" && text(*n, "Namespace") == NS[1].1)
                .map(|n| self.fix(&text(n, "XAddr")))
                .unwrap_or_default();
            if service.is_empty() {
                return Err(other("Camera did not report an ONVIF Media service."));
            }
            self.media = service;
        }
        let reply = self.call(&self.media, "trt:GetProfiles", "", true)?;
        let doc = Document::parse(&reply).map_err(|_| other("Damaged ONVIF reply."))?;
        let first =
            node(doc.root(), "Profiles").ok_or_else(|| other("Camera has no media profiles"))?;
        self.profile = first.attribute("token").unwrap_or("").into();
        self.source = text(first, "SourceToken");
        Ok(())
    }
    pub fn stream_uri(&self) -> Res<String> {
        let reply = self.call(&self.media, "trt:GetStreamUri", &format!("<trt:StreamSetup><tt:Stream>RTP-Unicast</tt:Stream><tt:Transport>\
<tt:Protocol>RTSP</tt:Protocol></tt:Transport></trt:StreamSetup><trt:ProfileToken>{}</trt:ProfileToken>", xml(&self.profile)), true)?;
        let uri = Document::parse(&reply)
            .map(|d| self.fix(&text(d.root(), "Uri")))
            .unwrap_or_default();
        if uri.is_empty() {
            Err(other("Camera did not return a stream address"))
        } else {
            Ok(uri)
        }
    }
    /// Ask for a picture that stands alone, so a player can start at once.
    pub fn sync(&self) -> Res<()> {
        self.call(
            &self.media,
            "trt:SetSynchronizationPoint",
            &format!(
                "<trt:ProfileToken>{}</trt:ProfileToken>",
                xml(&self.profile)
            ),
            true,
        )
        .map(drop)
    }
    pub fn has_ptz(&self) -> bool {
        !self.ptz.is_empty()
    }
    fn ptz(&self, name: &str, inner: &str) -> Res<String> {
        if !self.has_ptz() {
            return Err(other("This camera does not report pan/tilt control"));
        }
        self.call(
            &self.ptz,
            &format!("tptz:{name}"),
            &format!(
                "<tptz:ProfileToken>{}</tptz:ProfileToken>{inner}",
                xml(&self.profile)
            ),
            true,
        )
    }
    pub fn move_by(&self, x: f64, y: f64) -> Res<()> {
        self.ptz(
            "ContinuousMove",
            &format!(
                "<tptz:Velocity><tt:PanTilt x=\"{:.2}\" y=\"{:.2}\"/></tptz:Velocity>",
                x.clamp(-1., 1.),
                y.clamp(-1., 1.)
            ),
        )
        .map(drop)
    }
    pub fn stop(&self) -> Res<()> {
        self.ptz(
            "Stop",
            "<tptz:PanTilt>true</tptz:PanTilt><tptz:Zoom>true</tptz:Zoom>",
        )
        .map(drop)
    }
    pub fn home(&self, save: bool) -> Res<()> {
        self.ptz(
            if save {
                "SetHomePosition"
            } else {
                "GotoHomePosition"
            },
            "",
        )
        .map(drop)
    }
    pub fn presets(&self) -> Res<Vec<(String, String)>> {
        let reply = self.ptz("GetPresets", "")?;
        let doc = Document::parse(&reply).map_err(|_| other("Damaged ONVIF reply."))?;
        Ok(doc
            .descendants()
            .filter(|n| n.tag_name().name() == "Preset")
            .map(|n| {
                let token = n.attribute("token").unwrap_or("").to_string();
                let name = text(n, "Name");
                (token.clone(), if name.is_empty() { token } else { name })
            })
            .collect())
    }
    pub fn preset(&self, name: &str, token: &str) -> Res<()> {
        let tag = if name == "SetPreset" {
            "PresetName"
        } else {
            "PresetToken"
        };
        self.ptz(name, &format!("<tptz:{tag}>{}</tptz:{tag}>", xml(token)))
            .map(drop)
    }
    pub fn day_night(&self, mode: Option<&str>) -> Res<(Vec<String>, String)> {
        if self.imaging.is_empty() || self.source.is_empty() {
            return Err(other("No ONVIF imaging service for this camera."));
        }
        let token = format!(
            "<timg:VideoSourceToken>{}</timg:VideoSourceToken>",
            xml(&self.source)
        );
        let reply = self.call(&self.imaging, "timg:GetOptions", &token, true)?;
        let doc = Document::parse(&reply).map_err(|_| other("Damaged ONVIF reply."))?;
        let modes: Vec<String> = doc
            .descendants()
            .filter(|n| n.tag_name().name() == "IrCutFilterModes")
            .filter_map(|n| n.text())
            .filter(|t| ["ON", "OFF", "AUTO"].contains(t))
            .map(String::from)
            .collect();
        if modes.is_empty() {
            return Err(other("The camera does not advertise day/night switching."));
        }
        if let Some(mode) = mode {
            if !modes.iter().any(|m| m == mode) {
                return Err(bad("Unsupported day/night mode."));
            }
            self.call(&self.imaging, "timg:SetImagingSettings", &format!("{token}<timg:ImagingSettings><tt:IrCutFilter>{mode}</tt:IrCutFilter></timg:ImagingSettings>"), true)?;
        }
        let reply = self.call(&self.imaging, "timg:GetImagingSettings", &token, true)?;
        let now = Document::parse(&reply)
            .map(|d| text(d.root(), "IrCutFilter"))
            .unwrap_or_default();
        Ok((modes, now))
    }
}
fn camera_time(root: Node) -> Option<DateTime<Utc>> {
    let utc = root
        .descendants()
        .find(|c| c.tag_name().name() == "UTCDateTime")?;
    let n = |tag| text(utc, tag).parse::<u32>().ok();
    Utc.with_ymd_and_hms(
        n("Year")? as i32,
        n("Month")?,
        n("Day")?,
        n("Hour")?,
        n("Minute")?,
        n("Second")?,
    )
    .single()
}
