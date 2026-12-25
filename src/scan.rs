//! Finds cameras on this device's own networks: ONVIF, V380's search call, and a look at the ports cameras use.
use crate::onvif;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const RTSP: u16 = 554;
const V380: u16 = crate::v380::PORT;
const OLD_V380: u16 = 8800;
const ONVIF: u16 = 8899;
const PORTS: [u16; 4] = [V380, RTSP, ONVIF, OLD_V380];
const WAIT: Duration = Duration::from_millis(600);
const AT_ONCE: usize = 160;

#[derive(Default, Clone, Debug, PartialEq)]
pub struct Camera {
    pub xaddr: String,
    pub number: u64,
    pub ports: Vec<u16>,
}
impl Camera {
    /// What to tell the user about it. None for something that is no camera v380 Viewer knows.
    fn kind(&self) -> Option<&'static str> {
        let has = |p| self.ports.contains(&p);
        if has(V380) {
            Some("v380")
        } else if has(RTSP) || !self.xaddr.is_empty() || has(ONVIF) {
            Some(if self.number > 0 { "v380" } else { "camera" })
        } else if has(OLD_V380) || self.number > 0 {
            Some("old")
        } else {
            None
        }
    }
}

/// This device's own private addresses. A VPN must not hide the Wi-Fi, so all of them count.
pub fn own_addresses() -> Vec<Ipv4Addr> {
    let mut all = interfaces();
    // The one used for ordinary traffic. Nothing is sent.
    if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
        if s.connect("192.0.2.1:9").is_ok() {
            if let Ok(std::net::SocketAddr::V4(a)) = s.local_addr() {
                all.push(*a.ip())
            }
        }
    }
    networks(all)
}
/// One address for each private /24 network, four at most.
fn networks(all: Vec<Ipv4Addr>) -> Vec<Ipv4Addr> {
    let mut out: Vec<Ipv4Addr> = vec![];
    for a in all {
        if a.is_private() && !out.iter().any(|o| o.octets()[..3] == a.octets()[..3]) {
            out.push(a)
        }
    }
    // Home routers use 192.168. The others are often virtual networks or VPNs.
    out.sort_by_key(|a| a.octets()[0] != 192);
    out.truncate(4);
    out
}
#[cfg(unix)]
fn interfaces() -> Vec<Ipv4Addr> {
    let mut out = vec![];
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut at = list;
        while let Some(one) = at.as_ref() {
            if one
                .ifa_addr
                .as_ref()
                .is_some_and(|a| a.sa_family as i32 == libc::AF_INET)
            {
                out.push(Ipv4Addr::from(u32::from_be(
                    (*(one.ifa_addr as *const libc::sockaddr_in))
                        .sin_addr
                        .s_addr,
                )));
            }
            at = one.ifa_next;
        }
        libc::freeifaddrs(list);
    }
    out
}
#[cfg(windows)]
fn interfaces() -> Vec<Ipv4Addr> {
    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetIpAddrTable(table: *mut u32, size: *mut u32, sorted: i32) -> u32;
    }
    // The number of rows, then rows of six words that begin with the address.
    let mut table = vec![0u32; 1 + 6 * 64];
    let mut size = table.len() as u32 * 4;
    if unsafe { GetIpAddrTable(table.as_mut_ptr(), &mut size, 0) } != 0 {
        return vec![];
    }
    table[1..]
        .chunks_exact(6)
        .take(table[0] as usize)
        .map(|row| Ipv4Addr::from(row[0].to_ne_bytes()))
        .collect()
}

/// Which of `ports` answer at these addresses.
fn sweep(hosts: &[Ipv4Addr], ports: &[u16]) -> Vec<(Ipv4Addr, u16)> {
    let (next, found) = (AtomicUsize::new(0), Mutex::new(vec![]));
    let total = hosts.len() * ports.len();
    std::thread::scope(|all| {
        for _ in 0..AT_ONCE.min(total) {
            let look = || loop {
                let n = next.fetch_add(1, Ordering::Relaxed);
                if n >= total {
                    return;
                }
                // One port at a time over all addresses, so that no device gets several calls at once.
                let (host, port) = (hosts[n % hosts.len()], ports[n / hosts.len()]);
                if TcpStream::connect_timeout(&SocketAddrV4::new(host, port).into(), WAIT).is_ok() {
                    found.lock().unwrap().push((host, port))
                }
            };
            let _ = std::thread::Builder::new()
                .stack_size(128 << 10)
                .spawn_scoped(all, look);
        }
    });
    found.into_inner().unwrap()
}

/// V380's own search. Windows' firewall stops the answers, so there it is left out.
fn call(own: &[Ipv4Addr], limit: Duration) -> Vec<(Ipv4Addr, u64)> {
    let mut out = vec![];
    if cfg!(windows) {
        return out;
    }
    let Ok(sock) = UdpSocket::bind(("0.0.0.0", 10009)) else {
        return out;
    };
    if sock.set_broadcast(true).is_err()
        || sock
            .set_read_timeout(Some(Duration::from_millis(400)))
            .is_err()
    {
        return out;
    }
    let (end, mut data) = (Instant::now() + limit, [0; 2048]);
    while Instant::now() < end {
        let _ = sock.send_to(b"NVDEVSEARCH^100", (Ipv4Addr::BROADCAST, 10008));
        for a in own {
            let [x, y, z, _] = a.octets();
            let _ = sock.send_to(b"NVDEVSEARCH^100", (Ipv4Addr::new(x, y, z, 255), 10008));
        }
        while let Ok((n, from)) = sock.recv_from(&mut data) {
            let std::net::IpAddr::V4(ip) = from.ip() else {
                continue;
            };
            if let Some(number) = answer(&data[..n]) {
                if !out.contains(&(ip, number)) {
                    out.push((ip, number))
                }
            }
            if Instant::now() >= end {
                break;
            }
        }
    }
    out
}
/// Where on this network the camera with this V380 number is.
pub fn find(number: u64) -> Option<String> {
    call(&own_addresses(), Duration::from_millis(1500))
        .into_iter()
        .find(|(_, n)| *n == number)
        .map(|(ip, _)| ip.to_string())
}
/// The camera's number in an answer to V380's search.
fn answer(data: &[u8]) -> Option<u64> {
    let text = String::from_utf8_lossy(data);
    let fields: Vec<&str> = text.strip_prefix("NVDEVRESULT^")?.split('^').collect();
    Some(
        fields
            .get(11)
            .and_then(|f| f.trim().parse().ok())
            .unwrap_or(0),
    )
}

fn merge(
    onvif: Vec<onvif::Found>,
    called: Vec<(Ipv4Addr, u64)>,
    open: Vec<(Ipv4Addr, u16)>,
    own: &[Ipv4Addr],
) -> Vec<Value> {
    let mut all: BTreeMap<Ipv4Addr, Camera> = BTreeMap::new();
    for f in onvif {
        if let Ok(ip) = f.ip.parse() {
            all.entry(ip).or_default().xaddr = f.xaddr
        }
    }
    // Answering the call is already proof of a V380 camera, with or without a number.
    for (ip, number) in called {
        all.entry(ip).or_default().number = number.max(1)
    }
    for (ip, port) in open {
        all.entry(ip).or_default().ports.push(port)
    }
    let mut out: Vec<(Ipv4Addr, &str, Camera)> = all
        .into_iter()
        .filter(|(ip, _)| !own.contains(ip))
        .filter_map(|(ip, c)| Some((ip, c.kind()?, c)))
        .collect();
    out.sort_by_key(|(ip, kind, _)| {
        (
            ["v380", "camera", "old"].iter().position(|k| k == kind),
            *ip,
        )
    });
    out.into_iter()
        .map(|(ip, kind, c)| {
            json!({"ip": ip.to_string(), "xaddr": c.xaddr, "kind": kind,
        "number": if c.number > 1 { json!(c.number) } else { Value::Null }})
        })
        .collect()
}

pub fn cameras() -> Vec<Value> {
    let own = own_addresses();
    let hosts: Vec<Ipv4Addr> = own
        .iter()
        .flat_map(|a| {
            let [x, y, z, me] = a.octets();
            (1..255)
                .filter(move |n| *n != me)
                .map(move |n| Ipv4Addr::new(x, y, z, n))
        })
        .collect();
    std::thread::scope(|s| {
        let asked: Vec<_> = own
            .iter()
            .map(|a| s.spawn(move || onvif::discover(4., None, *a).unwrap_or_default()))
            .collect();
        let called = s.spawn(|| call(&own, Duration::from_secs(3)));
        let open = sweep(&hosts, &PORTS);
        merge(
            asked
                .into_iter()
                .flat_map(|t| t.join().unwrap_or_default())
                .collect(),
            called.join().unwrap_or_default(),
            open,
            &own,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finding() {
        let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        assert_eq!(
            networks(
                [
                    "10.8.0.2",
                    "127.0.0.1",
                    "8.8.8.8",
                    "192.168.1.4",
                    "192.168.1.5",
                    "169.254.1.1"
                ]
                .map(ip)
                .to_vec()
            ),
            [ip("192.168.1.4"), ip("10.8.0.2")]
        );
        assert_eq!(
            answer(b"NVDEVRESULT^300^00:11:22:33:44:55^192.168.1.9^a^b^c^d^e^f^g^h^87654321^1"),
            Some(87654321)
        );
        assert_eq!(
            (answer(b"NVDEVRESULT^300^x"), answer(b"other^1")),
            (Some(0), None)
        );
        let onvif = vec![onvif::Found {
            ip: "192.168.1.7".into(),
            xaddr: "http://192.168.1.7:80/onvif".into(),
        }];
        let open = vec![
            (ip("192.168.1.4"), RTSP),
            (ip("192.168.1.8"), V380),
            (ip("192.168.1.9"), OLD_V380),
            (ip("192.168.1.8"), RTSP),
        ];
        let got = merge(
            onvif,
            vec![(ip("192.168.1.8"), 77)],
            open,
            &[ip("192.168.1.4")],
        );
        let short: Vec<_> = got
            .iter()
            .map(|c| (c["ip"].as_str().unwrap(), c["kind"].as_str().unwrap()))
            .collect();
        assert_eq!(
            short,
            [
                ("192.168.1.8", "v380"),
                ("192.168.1.7", "camera"),
                ("192.168.1.9", "old")
            ]
        );
        assert_eq!(
            (&got[0]["number"], &got[1]["number"]),
            (&json!(77), &Value::Null)
        );
    }
    #[test]
    fn ports() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (open, closed) = (server.local_addr().unwrap().port(), {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        });
        assert_eq!(
            sweep(&[Ipv4Addr::LOCALHOST], &[open, closed]),
            [(Ipv4Addr::LOCALHOST, open)]
        );
        assert!(sweep(&[], &PORTS).is_empty());
    }
    /// cargo test --lib real_scan -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_scan() {
        let start = Instant::now();
        let all = cameras();
        println!(
            "{} networks, {:.1} s, {:?}",
            own_addresses().len(),
            start.elapsed().as_secs_f32(),
            all.iter()
                .map(|c| c["kind"].to_string())
                .collect::<Vec<_>>()
        );
    }
}
