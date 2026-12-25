//! Check V380 video over the home network: cargo run --example local <config.json> <quality> <seconds>
use v380viewer::{
    mp4::Params,
    rtsp::{Audio, Sink},
    v380,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
#[derive(Default)]
struct Count {
    pictures: u32,
    keys: u32,
    sound: u32,
    pcm: usize,
    size: (u32, u32),
    stream: Vec<u8>,
    decoder: Option<v380viewer::audio::Decoder>,
}
impl Sink for Count {
    fn params(&mut self, p: Params) {
        self.size = (p.width, p.height);
        for n in p.sets() {
            self.stream.extend([0, 0, 0, 1]);
            self.stream.extend(n)
        }
    }
    fn picture(&mut self, n: &[Vec<u8>], _: u32, key: bool) {
        self.pictures += 1;
        self.keys += key as u32;
        for n in n {
            self.stream.extend([0, 0, 0, 1]);
            self.stream.extend(n)
        }
    }
    fn audio(&mut self, f: &Audio, d: &[u8]) {
        self.sound += 1;
        self.pcm += self
            .decoder
            .get_or_insert_with(|| v380viewer::audio::Decoder::new(f))
            .decode(d)
            .len()
            / 2
    }
    fn ready(&mut self, a: Option<&Audio>, _: &str) {
        println!("{a:?}")
    }
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let c: serde_json::Value = serde_json::from_slice(&std::fs::read(&a[1]).unwrap()).unwrap();
    let line = v380::Line::local(
        c["ip"].as_str().unwrap(),
        c["lan_password"].as_str().unwrap(),
    )
    .unwrap_or_else(|e| panic!("{}", e.text));
    let (stop, mut n) = (Arc::new(AtomicBool::new(false)), Count::default());
    let (later, seconds) = (stop.clone(), a[3].parse().unwrap());
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        later.store(true, Ordering::Relaxed)
    });
    println!(
        "{:?}",
        v380::play(
            line,
            a[2].parse().unwrap(),
            &stop,
            &mut n,
            &Default::default()
        )
        .map_err(|e| e.text)
    );
    println!(
        "{} pictures, {} full, {:?}, {} sound frames, {:.1} s of sound",
        n.pictures,
        n.keys,
        n.size,
        n.sound,
        n.pcm as f64 / 8000.
    );
    if let Some(p) = a.get(4) {
        std::fs::write(p, n.stream).unwrap()
    }
}
