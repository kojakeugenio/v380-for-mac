//! A small HTTP server for this app's own window. It listens on this device only.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

pub struct Request {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}
impl Request {
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|h| h.0 == name)
            .map_or("", |h| &h.1)
    }
    pub fn get(&self, name: &str) -> &str {
        self.query.iter().find(|q| q.0 == name).map_or("", |q| &q.1)
    }
    pub fn cookie(&self, name: &str) -> &str {
        self.header("cookie")
            .split(';')
            .filter_map(|c| c.trim().split_once('='))
            .find(|c| c.0 == name)
            .map_or("", |c| c.1)
    }
}
pub struct Reply<'a> {
    sock: &'a mut TcpStream,
}
impl Reply<'_> {
    pub fn head(&mut self, code: u16, headers: &[(&str, &str)]) -> std::io::Result<()> {
        let mut text = format!(
            "HTTP/1.1 {code} {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n",
            if code < 300 { "OK" } else { "Error" }
        );
        for (k, v) in headers {
            text += &format!("{k}: {v}\r\n")
        }
        self.sock.write_all((text + "\r\n").as_bytes())
    }
    pub fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.sock.write_all(data)
    }
    pub fn send(
        &mut self,
        code: u16,
        kind: &str,
        headers: &[(&str, &str)],
        data: &[u8],
    ) -> std::io::Result<()> {
        let size = data.len().to_string();
        let mut all = vec![("Content-Type", kind), ("Content-Length", size.as_str())];
        all.extend(headers);
        self.head(code, &all)?;
        self.write(data)
    }
    pub fn json(&mut self, code: u16, value: &serde_json::Value) -> std::io::Result<()> {
        self.send(
            code,
            "application/json",
            &[("Cache-Control", "no-store")],
            value.to_string().as_bytes(),
        )
    }
}

fn read(sock: &TcpStream) -> Option<Request> {
    let mut r = BufReader::new(sock.take(8 << 20));
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let mut first = line.split_whitespace();
    let (method, target) = (first.next()?.to_string(), first.next()?.to_string());
    let mut headers = vec![];
    loop {
        line.clear();
        r.read_line(&mut line).ok()?;
        if line.trim().is_empty() {
            break;
        }
        if headers.len() > 100 {
            return None;
        }
        let (k, v) = line.split_once(':')?;
        headers.push((k.trim().to_lowercase(), v.trim().to_string()));
    }
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let query = query
        .split('&')
        .filter_map(|q| q.split_once('='))
        .map(|(k, v)| {
            (
                k.to_string(),
                crate::util::percent_decode(&v.replace('+', " ")),
            )
        })
        .collect();
    let mut q = Request {
        method,
        path: path.into(),
        query,
        headers,
        body: vec![],
    };
    let size: usize = q.header("content-length").parse().unwrap_or(0);
    if size > 6 << 20 {
        return None;
    }
    q.body.resize(size, 0);
    r.read_exact(&mut q.body).ok()?;
    Some(q)
}

pub fn serve(
    listener: TcpListener,
    handle: impl Fn(&Request, &mut Reply) -> std::io::Result<()> + Send + Sync + 'static,
) {
    let handle = Arc::new(handle);
    for sock in listener.incoming() {
        let (Ok(mut sock), handle) = (sock, handle.clone()) else {
            continue;
        };
        std::thread::spawn(move || {
            let limit = Some(std::time::Duration::from_secs(20));
            let _ = (
                sock.set_nodelay(true),
                sock.set_read_timeout(limit),
                sock.set_write_timeout(limit),
            );
            if let Some(q) = read(&sock) {
                let _ = handle(&q, &mut Reply { sock: &mut sock });
            }
        });
    }
}
