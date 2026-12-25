use base64::Engine;
use md5::Digest;
use std::fmt;

pub type Res<T> = Result<T, Fail>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Bad,
    LanPassword,
    Login,
    Unavailable,
    NoReply,
    Other,
}

#[derive(Debug, Clone)]
pub struct Fail {
    pub kind: Kind,
    pub text: String,
}

impl Fail {
    pub fn new(kind: Kind, text: impl Into<String>) -> Self {
        Fail {
            kind,
            text: text.into(),
        }
    }
    pub fn status(&self) -> u16 {
        match self.kind {
            Kind::Bad => 400,
            Kind::LanPassword => 422,
            _ => 502,
        }
    }
}
impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.text)
    }
}
impl From<std::io::Error> for Fail {
    fn from(_: std::io::Error) -> Self {
        other("The camera connection was interrupted.")
    }
}
pub fn bad(text: impl Into<String>) -> Fail {
    Fail::new(Kind::Bad, text)
}
pub fn other(text: impl Into<String>) -> Fail {
    Fail::new(Kind::Other, text)
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    getrandom::getrandom(&mut b).expect("system random numbers");
    b
}
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}
pub fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}
pub fn unb64(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}
fn md5hex(s: &str) -> String {
    hex(&md5::Md5::digest(s.as_bytes()))
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        let code = (b[i] == b'%')
            .then(|| b.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match code {
            Some(c) => {
                out.push(c);
                i += 3
            }
            None => {
                out.push(b[i]);
                i += 1
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Url {
    pub scheme: String,
    pub user: String,
    pub password: String,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
}

impl Url {
    pub fn parse(s: &str) -> Option<Url> {
        if s.contains(['\r', '\n', '\0', ' ']) {
            return None;
        }
        let (scheme, rest) = s.split_once("://")?;
        let cut = rest.find(['/', '?']).unwrap_or(rest.len());
        let (net, path) = rest.split_at(cut);
        let (login, place) = net.rsplit_once('@').unwrap_or(("", net));
        let (user, password) = login.split_once(':').unwrap_or((login, ""));
        let (host, port) = match place.rsplit_once(':') {
            Some((h, p)) => (h, Some(p.parse().ok()?)),
            None => (place, None),
        };
        if host.is_empty() {
            return None;
        }
        Some(Url {
            scheme: scheme.to_lowercase(),
            user: percent_decode(user),
            password: percent_decode(password),
            host: host.into(),
            port,
            path: path.into(),
        })
    }
    /// The address without its login.
    pub fn plain(&self) -> String {
        let port = self.port.map(|p| format!(":{p}")).unwrap_or_default();
        format!("{}://{}{}{}", self.scheme, self.host, port, self.path)
    }
}

/// Answer an HTTP or RTSP login challenge.
pub fn authorization(
    challenge: &str,
    method: &str,
    uri: &str,
    user: &str,
    password: &str,
    count: u32,
) -> Option<String> {
    let (kind, rest) = challenge.split_once(' ')?;
    if kind.eq_ignore_ascii_case("basic") {
        return Some(format!(
            "Basic {}",
            b64(format!("{user}:{password}").as_bytes())
        ));
    }
    if !kind.eq_ignore_ascii_case("digest") {
        return None;
    }
    let mut fields = std::collections::HashMap::new();
    let (mut quoted, mut item) = (false, String::new());
    for c in rest.chars().chain([',']) {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                if let Some((k, v)) = item.split_once('=') {
                    fields.insert(k.trim().to_lowercase(), v.trim().to_string());
                }
                item.clear();
            }
            c => item.push(c),
        }
    }
    if !fields
        .get("algorithm")
        .map_or(true, |a| a.eq_ignore_ascii_case("md5"))
    {
        return None;
    }
    let (realm, nonce) = (fields.get("realm")?, fields.get("nonce")?);
    let a1 = md5hex(&format!("{user}:{realm}:{password}"));
    let a2 = md5hex(&format!("{method}:{uri}"));
    let mut out =
        format!("Digest username=\"{user}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{uri}\"");
    if let Some(o) = fields.get("opaque") {
        out += &format!(", opaque=\"{o}\"")
    }
    let response = match fields.get("qop") {
        Some(q) => {
            if !q.split(',').any(|q| q.trim() == "auth") {
                return None;
            }
            let (nc, client) = (format!("{count:08x}"), hex(&random::<8>()));
            out += &format!(", qop=auth, nc={nc}, cnonce=\"{client}\"");
            md5hex(&format!("{a1}:{nonce}:{nc}:{client}:auth:{a2}"))
        }
        None => md5hex(&format!("{a1}:{nonce}:{a2}")),
    };
    Some(out + &format!(", response=\"{response}\""))
}

pub fn connect(host: &str, port: u16, seconds: u64) -> std::io::Result<std::net::TcpStream> {
    use std::net::ToSocketAddrs;
    let limit = std::time::Duration::from_secs(seconds);
    let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, "unknown address");
    for a in (host, port).to_socket_addrs()? {
        match std::net::TcpStream::connect_timeout(&a, limit) {
            Ok(s) => {
                s.set_nodelay(true)?;
                s.set_read_timeout(Some(limit))?;
                s.set_write_timeout(Some(limit))?;
                return Ok(s);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn urls() {
        let u = Url::parse("rtsp://ad%40min:p%3Aw@10.0.0.2:554/live/ch00_0").unwrap();
        assert_eq!(
            (
                u.user.as_str(),
                u.password.as_str(),
                u.host.as_str(),
                u.port
            ),
            ("ad@min", "p:w", "10.0.0.2", Some(554))
        );
        assert_eq!(u.plain(), "rtsp://10.0.0.2:554/live/ch00_0");
        assert!(Url::parse("rtsp://a/\r\nX: y").is_none());
    }
    #[test]
    fn digest_rfc2617() {
        let h = authorization(
            "Digest realm=\"testrealm@host.com\", nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\"",
            "GET",
            "/dir/index.html",
            "Mufasa",
            "Circle Of Life",
            1,
        )
        .unwrap();
        assert!(
            h.ends_with("response=\"670fd8c2df070c60b045671b8b24ff02\""),
            "{h}"
        );
    }
}
