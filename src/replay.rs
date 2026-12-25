//! The videos a camera saved on V380's cloud: which days, which clips, their small pictures, and the files themselves.
//! V380's video servers have no HTTPS, so the access token and the videos are visible on the way.
use crate::cloud::*;
use crate::util::*;
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

const LIST: usize = 4 << 20;
const VIDEO: usize = 200 << 20;
const PICTURE: usize = 2 << 20;
/// How many fetched videos stay on this device, so watching one again is instant.
const KEEP: usize = 40;
const PAGE: u64 = 500;

type Hour = (String, u32, u64);
#[derive(Default)]
pub struct Replay {
    hosts: Mutex<HashMap<u64, Place>>,
    /// What a listed clip needs for its small picture: V380's number for it and the list's key.
    listed: Mutex<HashMap<String, (u64, String)>>,
    pictures: Mutex<HashMap<Hour, (Instant, HashMap<u64, String>)>>,
    busy: Mutex<HashSet<String>>,
    free: Condvar,
}

/// A clip's name here holds everything V380 needs to find it: cloud_<camera>_<lens>_<yyyymmdd>_<hhmmss>_<number>_<server>.mp4
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub camera: u64,
    pub lens: u64,
    pub date: u32,
    pub time: u32,
    pub number: u64,
    pub server: u64,
}
impl Clip {
    pub fn parse(name: &str) -> Option<Clip> {
        let mut n = name
            .strip_prefix("cloud_")?
            .strip_suffix(".mp4")?
            .split('_')
            .map(|p| p.parse::<u64>().ok());
        let mut next = || n.next().flatten();
        let clip = Clip {
            camera: next()?,
            lens: next()?,
            date: u32::try_from(next()?).ok()?,
            time: u32::try_from(next()?).ok()?,
            number: next()?,
            server: next()?,
        };
        // Written the same way back, so one clip has one name and a name is never a path.
        (clip.name() == name && clip.date / 100_000_000 == 0 && clip.time < 240_000).then_some(clip)
    }
    pub fn name(&self) -> String {
        format!(
            "cloud_{}_{}_{:08}_{:06}_{}_{}.mp4",
            self.camera, self.lens, self.date, self.time, self.number, self.server
        )
    }
    /// The name of a copy among this device's own recordings.
    pub fn saved_as(&self, owner: &str) -> String {
        let (d, t) = (format!("{:08}", self.date), format!("{:06}", self.time));
        let owner = if owner == "main" {
            String::new()
        } else {
            format!("_{owner}")
        };
        format!(
            "rec_{}-{}-{}_{}-{}-{}{owner}.mp4",
            &d[..4],
            &d[4..6],
            &d[6..],
            &t[..2],
            &t[2..4],
            &t[4..]
        )
    }
}
fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())
}
/// "597.85K" as V380 writes it.
fn bytes(text: &str) -> u64 {
    let unit = match text.chars().last() {
        Some('K') => 1024.,
        Some('M') => 1048576.,
        Some('G') => 1073741824.,
        _ => 1.,
    };
    (text
        .trim_end_matches(|c: char| c.is_ascii_alphabetic())
        .parse::<f64>()
        .unwrap_or(0.)
        * unit) as u64
}
fn unpad(mut data: Vec<u8>) -> Option<Vec<u8>> {
    let pad = *data.last()? as usize;
    if pad == 0 || pad > 16 || pad > data.len() {
        return None;
    }
    data.truncate(data.len() - pad);
    Some(data)
}
/// V380 wraps the list of small pictures with the key it sent along with the clips.
fn unwrap(text: &str, key: &str) -> Option<Value> {
    let mut data = unb64(text)?;
    if key.len() != 16 || data.is_empty() || data.len() % 16 != 0 {
        return None;
    }
    let aes = aes::Aes128::new(GenericArray::from_slice(key.as_bytes()));
    let mut before: Vec<u8> = hex(&md5(key))[8..24].into();
    for block in data.chunks_exact_mut(16) {
        let sealed = block.to_vec();
        aes.decrypt_block(GenericArray::from_mut_slice(block));
        block.iter_mut().zip(&before).for_each(|(a, b)| *a ^= b);
        before = sealed;
    }
    serde_json::from_slice(&unpad(data)?).ok()
}

impl Cloud {
    fn place(&self, address: &str) -> Res<Place> {
        let (host, port) = address.split_once(':').unwrap_or((address, "80"));
        let port = port.parse().ok().filter(|p| *p > 0);
        match port {
            Some(port) if self.allowed(host) => Ok(Place {
                host: host.into(),
                port,
                https: false,
            }),
            _ => Err(unclear()),
        }
    }
    /// The server with the lists (none given), or the one that holds the files of a numbered store.
    fn store(&self, server: Option<u64>) -> Res<Place> {
        let slot = server.unwrap_or(u64::MAX);
        if let Some(p) = self.replay.hosts.lock().unwrap().get(&slot) {
            return Ok(p.clone());
        }
        let reply = self.signed(|token| match server {
            None => self.account("/disk/host-list", json!({"accesstoken": token})),
            Some(n) => self.account(
                "/disk/get-host-list",
                json!({"accesstoken": token, "bucketindex": n}),
            ),
        })?;
        let place = self.place(
            reply["data"][if server.is_none() { "list" } else { "download" }]
                .as_str()
                .ok_or_else(unclear)?,
        )?;
        self.replay
            .hosts
            .lock()
            .unwrap()
            .insert(slot, place.clone());
        Ok(place)
    }
    fn wanted(&self, camera: u64) -> Res<u64> {
        self.name_of(camera)
            .map(|_| camera)
            .ok_or_else(|| bad("That camera is not on your V380 account."))
    }
    fn list(&self, camera: u64, kind: u32, date: &str, page: u64) -> Res<Value> {
        let (place, user) = (self.store(None)?, self.user()?);
        let ask = |token: &str| {
            let q = json!({"access_token": token, "user_id": user, "type": kind, "device_id": camera, "date": date, "channel": 0, "page": page, "pageSize": PAGE});
            let v: Value = serde_json::from_slice(&get(
                &place,
                &format!("/list.php?param={}", asked(&q)),
                LIST,
            )?)
            .map_err(|_| unclear())?;
            if v["result"] == 200 && v["data"].is_array() {
                Ok(v)
            } else {
                Err(other(format!(
                    "V380 did not give the list of cloud videos (code {}).",
                    v["result"]
                )))
            }
        };
        self.signed(|token| {
            ask(token).or_else(|e| {
                // This server does not say why. If the sign-in has ended, the account server does.
                self.alive(token)?;
                Err(e)
            })
        })
    }
    /// The days that have videos, newest first.
    pub fn days(&self, camera: u64) -> Res<Vec<String>> {
        let v = self.list(self.wanted(camera)?, 2, "", 1)?;
        let mut days: Vec<String> = v["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d["date"].as_str())
            .filter(|d| day(d).is_some())
            .map(Into::into)
            .collect();
        days.sort();
        days.dedup();
        days.reverse();
        Ok(days)
    }
    /// All clips of a day, newest first.
    pub fn videos(&self, camera: u64, date: &str) -> Res<Vec<Value>> {
        self.wanted(camera)?;
        day(date).ok_or_else(|| bad("Choose a day."))?;
        let (mut out, mut found) = (vec![], HashMap::new());
        for page in 1..=6 {
            let v = self.list(camera, 4, date, page)?;
            let (rows, key) = (
                v["data"].as_array().cloned().unwrap_or_default(),
                v["key"].as_str().unwrap_or(""),
            );
            for r in &rows {
                let n = |k: &str| number(&r[k]);
                let (Some(date), Some(time), Some(number), Some(server)) =
                    (n("date"), n("time"), n("rand_num"), n("bucket_index"))
                else {
                    continue;
                };
                let clip = Clip {
                    camera,
                    lens: n("channel").unwrap_or(0),
                    date: date as u32,
                    time: time as u32,
                    number,
                    server,
                };
                let name = clip.name();
                if Clip::parse(&name).is_none() || found.contains_key(&name) {
                    continue;
                }
                found.insert(name.clone(), (n("id").unwrap_or(0), key.to_string()));
                out.push((clip.time, json!({"name": name, "seconds": n("rec_time_length"), "size": bytes(r["rec_size"].as_str().unwrap_or(""))})));
            }
            if rows.is_empty() || page * PAGE >= number(&v["count"]).unwrap_or(0) {
                break;
            }
        }
        let mut listed = self.replay.listed.lock().unwrap();
        if listed.len() > 20_000 {
            listed.clear()
        }
        listed.extend(found);
        out.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(out.into_iter().map(|c| c.1).collect())
    }
    /// The small picture of a clip that was listed before.
    pub fn still(&self, name: &str) -> Res<Vec<u8>> {
        let none = || bad("No picture yet.");
        let clip = Clip::parse(name).ok_or_else(none)?;
        let (id, key) = self
            .replay
            .listed
            .lock()
            .unwrap()
            .get(name)
            .cloned()
            .ok_or_else(none)?;
        let hour: Hour = (key.clone(), clip.time / 10_000, clip.server);
        let address = {
            // One question per hour of clips, however many pictures are wanted at once.
            let mut known = self.replay.pictures.lock().unwrap();
            known.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(600));
            if !known.contains_key(&hour) {
                let q = json!({"key": key, "time_bucket": format!("{:02}", hour.1)});
                let v: Value = serde_json::from_slice(&get(
                    &self.store(Some(clip.server))?,
                    &format!("/image.php?param={}", asked(&q)),
                    LIST,
                )?)
                .map_err(|_| unclear())?;
                let v = v["data"]
                    .as_str()
                    .and_then(|d| unwrap(d, &key))
                    .ok_or_else(unclear)?;
                let all = v["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| Some((number(&p["id"])?, p["url"].as_str()?.to_string())))
                    .collect();
                known.insert(hour.clone(), (Instant::now(), all));
            }
            known[&hour].1.get(&id).cloned().ok_or_else(none)?
        };
        let url = Url::parse(&address)
            .filter(|u| u.scheme == "http")
            .ok_or_else(unclear)?;
        let place = self.place(&format!("{}:{}", url.host, url.port.unwrap_or(80)))?;
        let data = get(&place, &url.path, PICTURE)?;
        if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Ok(data)
        } else {
            Err(none())
        }
    }
    /// The video as a file on this device, fetched the first time.
    pub fn video(&self, name: &str) -> Res<PathBuf> {
        let clip = Clip::parse(name).ok_or_else(|| bad("Recording unavailable."))?;
        let path = self.videos.join(name);
        // A player asks for several parts at once: fetch once, and let the others wait for it.
        let mut busy = self.replay.busy.lock().unwrap();
        while busy.contains(name) {
            busy = self.replay.free.wait(busy).unwrap()
        }
        if path.is_file() {
            return Ok(path);
        }
        busy.insert(name.into());
        drop(busy);
        let result = self.fetch(&clip, &path);
        self.replay.busy.lock().unwrap().remove(name);
        self.replay.free.notify_all();
        result.map(|_| path)
    }
    fn fetch(&self, clip: &Clip, path: &std::path::Path) -> Res<()> {
        self.wanted(clip.camera)?;
        let (place, user) = (self.store(Some(clip.server))?, self.user()?);
        let gone = || other("V380 no longer has this video, or did not hand it out.");
        let data = self.signed(|token| {
            let q = json!({"access_token": token, "user_id": user, "device_id": clip.camera.to_string(), "channel": clip.lens,
                "date": clip.date, "time": clip.time, "rand_num": clip.number});
            match get(&place, &format!("/download.php?param={}", asked(&q)), VIDEO) {
                Ok(d) if d.get(4..8) == Some(b"ftyp") => Ok(d),
                Err(e) if e.kind == Kind::Unavailable => Err(e),
                _ => { self.alive(token)?; Err(gone()) }
            }
        })?;
        let failed =
            |_| other("The video could not be stored on this device. Check its free space.");
        std::fs::create_dir_all(&self.videos).map_err(failed)?;
        let part = path.with_extension("part");
        std::fs::write(&part, data)
            .and_then(|_| std::fs::rename(&part, path))
            .map_err(|e| {
                let _ = std::fs::remove_file(&part);
                failed(e)
            })?;
        let mut all: Vec<_> = std::fs::read_dir(&self.videos)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|f| {
                f.file_name()
                    .to_str()
                    .is_some_and(|n| Clip::parse(n).is_some())
            })
            .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
            .collect();
        all.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, old) in all.into_iter().skip(KEEP) {
            let _ = std::fs::remove_file(old);
        }
        Ok(())
    }
}
/// The question as V380's video servers want it in the address.
fn asked(q: &Value) -> String {
    b64(q.to_string().as_bytes())
        .replace('+', "%2B")
        .replace('/', "%2F")
        .replace('=', "%3D")
}
fn day(text: &str) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .filter(|_| text.len() == 10)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        let name = "cloud_87654321_0_20261222_000527_34_20.mp4";
        let clip = Clip::parse(name).unwrap();
        assert_eq!((clip.time, clip.name().as_str()), (527, name));
        assert_eq!(
            (clip.saved_as("main"), clip.saved_as("0000004e")),
            (
                "rec_2026-12-22_00-05-27.mp4".into(),
                "rec_2026-12-22_00-05-27_0000004e.mp4".into()
            )
        );
        for wrong in [
            "cloud_1_0_20261222_000527_34.mp4",
            "cloud_1_0_20261222_527_34_20.mp4",
            "cloud_1_0_20261222_000527_34_20_1.mp4",
            "cloud_../_0_20261222_000527_34_20.mp4",
            "cloud_1_0_20261222_250000_34_20.mp4",
            "cloud_+1_0_20261222_000527_34_20.mp4",
        ] {
            assert!(Clip::parse(wrong).is_none(), "{wrong}")
        }
        assert_eq!(
            (bytes("597.85K"), bytes("1.00M"), bytes("12")),
            (612198, 1048576, 12)
        );
        assert!(
            unwrap("AAAA", "B8D2BAE1178A1099").is_none()
                && unwrap(&b64(&[0; 32]), "short").is_none()
        );
    }
}
