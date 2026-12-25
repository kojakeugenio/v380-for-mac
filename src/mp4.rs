//! MP4 without re-encoding: live fragments for the page, and finished recordings.
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const SCALE: u32 = 90_000;
pub const PART: &str = ".part.mp4";

fn bx(name: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let size = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
    let mut out = (size as u32).to_be_bytes().to_vec();
    out.extend(name);
    for p in parts {
        out.extend(*p)
    }
    out
}
fn w32(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_be_bytes()).collect()
}
const MATRIX: [u32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];

struct Bits {
    data: Vec<u8>,
    at: usize,
}
impl Bits {
    fn bit(&mut self) -> Option<u32> {
        let b = self.data.get(self.at / 8)? >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(b as u32)
    }
    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            v = v << 1 | self.bit()?
        }
        Some(v)
    }
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }
    fn se(&mut self) -> Option<i32> {
        let v = self.ue()? as i64;
        Some((if v % 2 == 1 { (v + 1) / 2 } else { -v / 2 }) as i32)
    }
}

/// The bytes without those that only keep start codes out of the data.
fn plain(sps: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(sps.len());
    for (i, &b) in sps.iter().enumerate() {
        if i >= 2 && b == 3 && sps[i - 1] == 0 && sps[i - 2] == 0 {
            continue;
        }
        data.push(b);
    }
    data
}
/// What an H.265 sequence parameter set says about the video.
#[derive(Clone, Debug, PartialEq)]
pub struct Hevc {
    vps: Vec<u8>,
    profile: [u8; 12],
    layers: u8,
    nested: bool,
    chroma: u8,
    luma_depth: u8,
    chroma_depth: u8,
}
fn hevc(vps: &[u8], sps: &[u8]) -> Option<(Hevc, u32, u32)> {
    let data = plain(sps);
    let profile = data.get(3..15)?.try_into().ok()?;
    let mut r = Bits { data, at: 20 };
    let (more, nested) = (r.bits(3)?, r.bit()? == 1);
    r.at = 15 * 8;
    let mut given = vec![];
    for i in 0..if more > 0 { 8 } else { 0 } {
        let g = (r.bit()?, r.bit()?);
        if i < more {
            given.push(g)
        }
    }
    for (profile, level) in given {
        r.at += (profile * 88 + level * 8) as usize
    }
    r.ue()?;
    let chroma = r.ue()?;
    if chroma == 3 {
        r.bit()?;
    }
    let (w, h) = (r.ue()?, r.ue()?);
    let (mut cw, mut ch) = (0u32, 0u32);
    if r.bit()? == 1 {
        cw = r
            .ue()?
            .checked_add(r.ue()?)?
            .checked_mul(if chroma == 1 || chroma == 2 { 2 } else { 1 })?;
        ch = r
            .ue()?
            .checked_add(r.ue()?)?
            .checked_mul(if chroma == 1 { 2 } else { 1 })?;
    }
    let (luma, colour) = (r.ue()?, r.ue()?);
    let (w, h) = (w.checked_sub(cw)?, h.checked_sub(ch)?);
    if chroma > 3
        || luma > 8
        || colour > 8
        || !(16..=8192).contains(&w)
        || !(16..=8192).contains(&h)
    {
        return None;
    }
    Some((
        Hevc {
            vps: vps.into(),
            profile,
            layers: more as u8 + 1,
            nested,
            chroma: chroma as u8,
            luma_depth: luma as u8,
            chroma_depth: colour as u8,
        },
        w,
        h,
    ))
}

/// Picture width and height from an H.264 sequence parameter set.
pub fn size(sps: &[u8]) -> Option<(u32, u32)> {
    let data = plain(sps);
    let profile = *data.get(1)?;
    let mut r = Bits { data, at: 32 };
    r.ue()?;
    let mut chroma = 1;
    if [100, 110, 122, 244, 44, 83, 86, 118, 128].contains(&profile) {
        chroma = r.ue()?;
        if chroma == 3 {
            r.bit()?;
        }
        r.ue()?;
        r.ue()?;
        r.bit()?;
        if r.bit()? == 1 {
            for i in 0..if chroma == 3 { 12 } else { 8 } {
                if r.bit()? == 0 {
                    continue;
                }
                let (mut last, mut next) = (8i32, 8i32);
                for _ in 0..if i < 6 { 16 } else { 64 } {
                    if next != 0 {
                        next = (last + r.se()? + 256) & 255
                    }
                    if next != 0 {
                        last = next
                    }
                }
            }
        }
    }
    r.ue()?;
    match r.ue()? {
        0 => {
            r.ue()?;
        }
        1 => {
            r.bit()?;
            r.se()?;
            r.se()?;
            for _ in 0..r.ue()?.min(255) {
                r.se()?;
            }
        }
        _ => {}
    }
    r.ue()?;
    r.bit()?;
    let w = (r.ue()?.checked_add(1)?).checked_mul(16)?;
    let rows = r.ue()?.checked_add(1)?;
    let field = 2 - r.bit()?;
    if field == 2 {
        r.bit()?;
    }
    r.bit()?;
    let h = rows.checked_mul(16 * field)?;
    let (mut cw, mut ch) = (0u32, 0u32);
    if r.bit()? == 1 {
        let (x, y) = (
            if chroma == 1 || chroma == 2 { 2 } else { 1 },
            (if chroma == 1 { 2 } else { 1 }) * field,
        );
        cw = r.ue()?.checked_add(r.ue()?)?.checked_mul(x)?;
        ch = r.ue()?.checked_add(r.ue()?)?.checked_mul(y)?;
    }
    let (w, h) = (w.checked_sub(cw)?, h.checked_sub(ch)?);
    ((16..=8192).contains(&w) && (16..=8192).contains(&h)).then_some((w, h))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Params {
    sps: Vec<u8>,
    pps: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Only for H.265.
    hevc: Option<Hevc>,
}
impl Params {
    pub fn h264(sps: &[u8], pps: &[u8]) -> Option<Params> {
        size(sps).map(|(width, height)| Params {
            sps: sps.into(),
            pps: pps.into(),
            width,
            height,
            hevc: None,
        })
    }
    pub fn h265(vps: &[u8], sps: &[u8], pps: &[u8]) -> Option<Params> {
        hevc(vps, sps).map(|(more, width, height)| Params {
            sps: sps.into(),
            pps: pps.into(),
            width,
            height,
            hevc: Some(more),
        })
    }
    pub fn is_h265(&self) -> bool {
        self.hevc.is_some()
    }
    /// The parameter sets, in the order decoders want them.
    pub fn sets(&self) -> Vec<&[u8]> {
        self.hevc
            .iter()
            .map(|h| &h.vps[..])
            .chain([&self.sps[..], &self.pps[..]])
            .collect()
    }
    /// The name web pages know the format by.
    pub fn codec(&self) -> String {
        let Some(h) = &self.hevc else {
            return format!(
                "avc1.{:02X}{:02X}{:02X}",
                self.sps[1], self.sps[2], self.sps[3]
            );
        };
        let p = &h.profile;
        let mut name = format!(
            "hvc1.{}{}.{:X}.{}{}",
            ["", "A", "B", "C"][p[0] as usize >> 6],
            p[0] & 31,
            u32::from_be_bytes([p[1], p[2], p[3], p[4]]).reverse_bits(),
            if p[0] & 32 > 0 { 'H' } else { 'L' },
            p[11]
        );
        for b in &p[5..11 - p[5..11].iter().rev().take_while(|b| **b == 0).count()] {
            name += &format!(".{b:X}")
        }
        name
    }
    /// How the video is described inside an MP4 file.
    fn entry(&self) -> (&'static [u8; 4], Vec<u8>) {
        let Some(h) = &self.hevc else {
            let mut c = vec![1, self.sps[1], self.sps[2], self.sps[3], 0xFF, 0xE1];
            c.extend((self.sps.len() as u16).to_be_bytes());
            c.extend(&self.sps);
            c.push(1);
            c.extend((self.pps.len() as u16).to_be_bytes());
            c.extend(&self.pps);
            return (b"avc1", bx(b"avcC", &[&c]));
        };
        let mut c = vec![1];
        c.extend(h.profile);
        c.extend([
            0xF0,
            0,
            0xFC,
            0xFC | h.chroma,
            0xF8 | h.luma_depth,
            0xF8 | h.chroma_depth,
            0,
            0,
            h.layers << 3 | (h.nested as u8) << 2 | 3,
            3,
        ]);
        for (kind, set) in [32u8, 33, 34].iter().zip(self.sets()) {
            c.extend([0x80 | kind, 0, 1]);
            c.extend((set.len() as u16).to_be_bytes());
            c.extend(set);
        }
        (b"hvc1", bx(b"hvcC", &[&c]))
    }
}

/// Sorts the units of one picture, in H.264 or H.265.
#[derive(Default)]
pub struct Sorter {
    hevc: bool,
}
pub struct Sorted {
    pub params: Option<Params>,
    pub picture: Vec<Vec<u8>>,
    pub key: bool,
}
impl Sorter {
    pub fn sort(&mut self, parts: &[&[u8]]) -> Sorted {
        // The first unit of an H.265 key picture is its VPS, a number H.264 never uses.
        match parts.first() {
            Some(n) if n[0] & 0x81 == 0 && n[0] >> 1 == 32 => self.hevc = true,
            Some(n) if matches!(n[0], 0x67 | 0x47 | 0x27) => self.hevc = false,
            _ => {}
        }
        let kind = |n: &[u8]| if self.hevc { n[0] >> 1 & 63 } else { n[0] & 31 };
        let find = |k: u8| parts.iter().find(|n| kind(n) == k);
        let params = if self.hevc {
            find(32)
                .zip(find(33))
                .zip(find(34))
                .and_then(|((v, s), p)| Params::h265(v, s, p))
        } else {
            find(7).zip(find(8)).and_then(|(s, p)| Params::h264(s, p))
        };
        let picture: Vec<_> = parts
            .iter()
            .filter(|n| {
                if self.hevc {
                    kind(n) <= 21
                } else {
                    matches!(kind(n), 1..=5)
                }
            })
            .map(|n| n.to_vec())
            .collect();
        let key = picture.iter().any(|n| {
            if self.hevc {
                kind(n) >= 16
            } else {
                kind(n) == 5
            }
        });
        Sorted {
            params,
            picture,
            key,
        }
    }
}

/// The description of the video, which players need before any picture.
fn stsd(p: &Params) -> Vec<u8> {
    let (w, h) = (p.width as u16, p.height as u16);
    let (name, setup) = p.entry();
    let mut entry = vec![0, 0, 0, 0, 0, 0, 0, 1];
    entry.extend([0; 16]);
    entry.extend(w.to_be_bytes());
    entry.extend(h.to_be_bytes());
    entry.extend(w32(&[0x0048_0000, 0x0048_0000, 0]));
    entry.extend([0, 1]);
    entry.extend([0; 32]);
    entry.extend([0, 0x18, 0xFF, 0xFF]);
    bx(b"stsd", &[&w32(&[0, 1]), &bx(name, &[&entry, &setup])])
}
fn trak(stsd: &[u8], (w, h): (u32, u32), duration: u32, tables: &[Vec<u8>]) -> Vec<u8> {
    let stbl = bx(b"stbl", &[stsd, &tables.concat()]);
    let dinf = bx(
        b"dinf",
        &[&bx(b"dref", &[&w32(&[0, 1]), &bx(b"url ", &[&w32(&[1])])])],
    );
    let minf = bx(b"minf", &[&bx(b"vmhd", &[&w32(&[1, 0, 0])]), &dinf, &stbl]);
    let hdlr = bx(b"hdlr", &[&w32(&[0, 0]), b"vide", &[0; 12], b"Video\0"]);
    let mdhd = bx(b"mdhd", &[&w32(&[0, 0, 0, SCALE, duration, 0x55C4_0000])]);
    let mut tkhd = w32(&[7, 0, 0, 1, 0, duration, 0, 0, 0, 0]);
    tkhd.extend(w32(&MATRIX));
    tkhd.extend(w32(&[w << 16, h << 16]));
    bx(
        b"trak",
        &[&bx(b"tkhd", &[&tkhd]), &bx(b"mdia", &[&mdhd, &hdlr, &minf])],
    )
}
fn mvhd(duration: u32) -> Vec<u8> {
    let mut v = w32(&[0, 0, 0, SCALE, duration, 0x10000, 0x0100_0000, 0, 0]);
    v.extend(w32(&MATRIX));
    v.extend(w32(&[0, 0, 0, 0, 0, 0, 2]));
    bx(b"mvhd", &[&v])
}

/// The start of a live stream.
pub fn header(p: &Params) -> Vec<u8> {
    let empty = [
        bx(b"stts", &[&w32(&[0, 0])]),
        bx(b"stsc", &[&w32(&[0, 0])]),
        bx(b"stsz", &[&w32(&[0, 0, 0])]),
        bx(b"stco", &[&w32(&[0, 0])]),
    ];
    let mut out = bx(b"ftyp", &[b"iso5", &w32(&[512]), b"iso5iso6mp41"]);
    out.extend(bx(
        b"moov",
        &[
            &mvhd(0),
            &trak(&stsd(p), (p.width, p.height), 0, &empty),
            &bx(b"mvex", &[&bx(b"trex", &[&w32(&[0, 1, 1, 0, 0, 0])])]),
        ],
    ));
    out
}
/// One picture of a live stream.
pub fn fragment(number: u32, time: u64, duration: u32, key: bool, data: &[u8]) -> Vec<u8> {
    [&lead(number, time, duration, key, data.len() as u32), data].concat()
}
/// How many bytes come before the data of each picture.
const LEAD: usize = 108;
/// What comes before the data of one picture.
fn lead(number: u32, time: u64, duration: u32, key: bool, size: u32) -> Vec<u8> {
    let flags = if key { 0x0200_0000 } else { 0x0101_0000 };
    let build = |offset: u32| {
        bx(
            b"moof",
            &[
                &bx(b"mfhd", &[&w32(&[0, number])]),
                &bx(
                    b"traf",
                    &[
                        &bx(b"tfhd", &[&w32(&[0x20000, 1])]),
                        &bx(
                            b"tfdt",
                            &[&w32(&[0x0100_0000, (time >> 32) as u32, time as u32])],
                        ),
                        &bx(
                            b"trun",
                            &[&w32(&[
                                0x701,
                                1,
                                offset,
                                duration,
                                size,
                                flags,
                            ])],
                        ),
                    ],
                ),
            ],
        )
    };
    let mut out = build(build(0).len() as u32 + 8);
    out.extend((size + 8).to_be_bytes());
    out.extend(b"mdat");
    out
}

/// One picture in a recording: its size, its length in time, and whether it stands alone.
type Sample = (u32, u32, bool);
/// Where the box with all the video begins, and where the live header in it does.
const VIDEO: u64 = 28;
const OPENING: u64 = VIDEO + 16;

/// A recording. It keeps a temporary name until it is complete.
///
/// Each picture is written as in a live stream, so that a file cut off by a crash still tells what is in it. Stopping
/// adds one index of all pictures, and makes everything before it a single box of video, as players like it best.
pub struct Writer {
    file: BufWriter<File>,
    part: PathBuf,
    params: Params,
    start: u64,
    at: u64,
    time: u64,
    samples: Vec<Sample>,
    /// Writing failed, so the file may end in the middle of a picture.
    broken: bool,
}

impl Writer {
    pub fn new(folder: &Path, name: &str, params: Params) -> std::io::Result<Writer> {
        std::fs::create_dir_all(folder)?;
        let part = folder.join(format!("{name}{PART}"));
        let mut file = BufWriter::with_capacity(1 << 18, File::create(&part)?);
        file.write_all(&bx(b"ftyp", &[b"isom", &w32(&[512]), b"isomiso2avc1"]))?;
        file.write_all(&bx(b"free", &[&[0; 8]]))?;
        let opening = &header(&params)[VIDEO as usize..]; // without its own ftyp
        file.write_all(opening)?;
        let start = OPENING + opening.len() as u64;
        Ok(Writer {
            file,
            part,
            params,
            start,
            at: start,
            time: 0,
            samples: vec![],
            broken: false,
        })
    }
    pub fn params(&self) -> &Params {
        &self.params
    }
    /// The file while it is being written, and where in it the next picture will go.
    pub fn part(&self) -> (&Path, u64) {
        (&self.part, self.at + LEAD as u64)
    }
    /// Let others read what was added so far.
    pub fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
    pub fn add(&mut self, data: &[u8], duration: u32, key: bool) -> std::io::Result<()> {
        if self.broken {
            return Err(std::io::Error::other("the recording has already failed"));
        }
        let (number, size) = (self.samples.len() as u32 + 1, data.len() as u32);
        let written = self
            .file
            .write_all(&lead(number, self.time, duration, key, size))
            .and_then(|_| self.file.write_all(data))
            // A crash then costs no more than the pictures since the last one that stands alone.
            .and_then(|_| if key { self.file.flush() } else { Ok(()) });
        self.broken = written.is_err();
        written?;
        self.at += LEAD as u64 + data.len() as u64;
        self.time += duration as u64;
        self.samples.push((size, duration, key));
        Ok(())
    }
    /// Complete the recording. After a failed write it keeps the pictures that did arrive.
    pub fn finish(mut self) -> std::io::Result<PathBuf> {
        let empty = || std::io::Error::new(std::io::ErrorKind::InvalidData, "no video was recorded");
        if self.broken {
            // What is still waiting may fit after all. If not, `recover` leaves out what is incomplete.
            let _ = self.file.flush();
            drop(self.file.into_parts());
            return recover(&self.part)?.ok_or_else(empty);
        }
        if self.samples.is_empty() {
            drop(self.file);
            std::fs::remove_file(&self.part)?;
            return Err(empty());
        }
        let size = (self.params.width, self.params.height);
        let index = index(&stsd(&self.params), size, self.start, &self.samples);
        seal(&mut self.file, self.at, &index)?;
        drop(self.file);
        complete(&self.part)
    }
}

/// The index of a complete recording whose first picture's piece is at `start`.
fn index(stsd: &[u8], size: (u32, u32), start: u64, samples: &[Sample]) -> Vec<u8> {
    let n = samples.len() as u32;
    let total = samples
        .iter()
        .map(|s| s.1 as u64)
        .sum::<u64>()
        .min(u32::MAX as u64) as u32;
    let mut stts: Vec<[u32; 2]> = vec![];
    for s in samples {
        match stts.last_mut() {
            Some(l) if l[1] == s.1 => l[0] += 1,
            _ => stts.push([1, s.1]),
        }
    }
    let keys: Vec<u32> = samples
        .iter()
        .zip(1..)
        .filter(|(s, _)| s.2)
        .map(|(_, i)| i)
        .collect();
    let sizes: Vec<u32> = samples.iter().map(|s| s.0).collect();
    let mut offsets = w32(&[0, n]);
    let mut at = start;
    for s in samples {
        at += LEAD as u64;
        offsets.extend(at.to_be_bytes());
        at += s.0 as u64
    }
    let tables = [
        bx(
            b"stts",
            &[&w32(&[0, stts.len() as u32]), &w32(&stts.concat())],
        ),
        bx(b"stss", &[&w32(&[0, keys.len() as u32]), &w32(&keys)]),
        bx(b"stsc", &[&w32(&[0, 1, 1, 1, 1])]),
        bx(b"stsz", &[&w32(&[0, 0, n]), &w32(&sizes)]),
        bx(b"co64", &[&offsets]),
    ];
    bx(b"moov", &[&mvhd(total), &trak(stsd, size, total, &tables)])
}
/// Put the index at the end of the video, and only then make one box of the video.
fn seal(file: &mut (impl Write + Seek), end: u64, index: &[u8]) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(end))?;
    file.write_all(index)?;
    file.flush()?;
    file.seek(SeekFrom::Start(VIDEO))?;
    file.write_all(&w32(&[1]))?;
    file.write_all(b"mdat")?;
    file.write_all(&(end - VIDEO).to_be_bytes())?;
    file.flush()
}
/// Give a finished recording its real name.
fn complete(part: &Path) -> std::io::Result<PathBuf> {
    let name = part.file_name().unwrap_or_default().to_string_lossy();
    let done = part.with_file_name(name.replace(PART, ".mp4"));
    std::fs::rename(part, &done)?;
    Ok(done)
}

/// Complete a recording that was cut off. None, and the file is gone, when there is no whole picture in it.
/// After an error the file is still there, to try again later.
pub fn recover(part: &Path) -> std::io::Result<Option<PathBuf>> {
    let mut file = OpenOptions::new().read(true).write(true).open(part)?;
    let Some((stsd, size, start, samples)) = survey(&file)? else {
        drop(file);
        std::fs::remove_file(part)?;
        return Ok(None);
    };
    let end = samples.iter().fold(start, |at, s| at + LEAD as u64 + s.0 as u64);
    file.set_len(end)?;
    seal(&mut file, end, &index(&stsd, size, start, &samples))?;
    drop(file);
    complete(part).map(Some)
}
type Survey = (Vec<u8>, (u32, u32), u64, Vec<Sample>);
/// What is in an unfinished recording, up to the last whole picture.
fn survey(file: &File) -> std::io::Result<Option<Survey>> {
    let length = file.metadata()?.len();
    let word = |b: &[u8], at: usize| {
        b.get(at..at + 4)
            .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    let mut r = BufReader::new(file);
    let mut first = [0; OPENING as usize + 8];
    if length < first.len() as u64 {
        return Ok(None);
    }
    r.read_exact(&mut first)?;
    let size = word(&first, OPENING as usize) as u64;
    if &first[OPENING as usize + 4..] != b"moov" || size > 1 << 20 || OPENING + size > length {
        return Ok(None);
    }
    let mut opening = vec![0; (size as usize).saturating_sub(8)];
    r.read_exact(&mut opening)?;
    let find = |name: &[u8]| {
        let at = opening.windows(4).position(|w| w == name)?.checked_sub(4)?;
        opening.get(at..at + word(&opening, at) as usize)
    };
    let Some((stsd, tkhd)) = find(b"stsd").zip(find(b"tkhd").filter(|t| t.len() > 8)) else {
        return Ok(None);
    };
    let picture = (word(tkhd, tkhd.len() - 8) >> 16, word(tkhd, tkhd.len() - 4) >> 16);
    let start = OPENING + size;
    let (mut at, mut time, mut samples) = (start, 0, vec![]);
    let mut before = [0; LEAD];
    while at + LEAD as u64 <= length {
        r.read_exact(&mut before)?;
        let (duration, size) = (word(&before, 88), word(&before, 92));
        let key = word(&before, 96) == 0x0200_0000;
        // Only what this app writes itself, piece by piece in the right order.
        let number = samples.len() as u32 + 1;
        let end = at + LEAD as u64 + size as u64;
        if size > u32::MAX - 8 || before[..] != lead(number, time, duration, key, size) || end > length {
            break;
        }
        samples.push((size, duration, key));
        time += duration as u64;
        at = end;
        r.seek_relative(size as i64)?;
    }
    Ok((!samples.is_empty()).then(|| (stsd.to_vec(), picture, start, samples)))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    pub fn params() -> Params {
        let sps = crate::util::unb64("J03gKI1oBQBboQAAAwABAAADACgPFCKg").unwrap();
        Params::h264(&sps, &crate::util::unb64("KO4DEkg=").unwrap()).unwrap()
    }
    #[test]
    fn camera_picture_size() {
        let p = params();
        assert_eq!(
            (p.width, p.height, p.codec().as_str()),
            (1280, 720, "avc1.4DE028")
        );
        for n in 0..p.sps.len() {
            let _ = size(&p.sps[..n]);
        } // must never panic
        assert_eq!(size(&[0x67, 100, 0, 40, 0xFF]), None);
    }
    /// Twenty pictures of 320 by 180, the first and eleventh complete, each after its length.
    pub fn h265_clip() -> Vec<Vec<u8>> {
        let (mut rest, mut out) = (&include_bytes!("../assets/test-h265.bin")[..], vec![]);
        while let Some((n, more)) = rest.split_first_chunk::<4>() {
            let (picture, after) = more.split_at(u32::from_be_bytes(*n) as usize);
            out.push(picture.to_vec());
            rest = after;
        }
        out
    }
    #[test]
    fn h265() {
        let (clip, mut sorter) = (h265_clip(), Sorter::default());
        let all: Vec<Sorted> = clip
            .iter()
            .map(|p| sorter.sort(&crate::v380::nals(p)))
            .collect();
        assert_eq!(
            all.iter().map(|s| s.key).collect::<Vec<_>>(),
            (0..20).map(|i| i % 10 == 0).collect::<Vec<_>>()
        );
        assert!(all
            .iter()
            .all(|s| s.picture.len() == 1 && s.params.is_some() == s.key));
        let p = all[0].params.clone().unwrap();
        assert_eq!(
            (p.width, p.height, p.is_h265(), p.sets().len()),
            (320, 180, true, 3)
        );
        assert!(p.codec().starts_with("hvc1.1.6.L"), "{}", p.codec());
        for n in 0..p.sps.len() {
            let _ = Params::h265(&[], &p.sps[..n], &[]);
        } // must never panic
          // H.264 afterwards is still told apart.
        let old = params();
        assert!(!sorter.sort(&old.sets()).params.unwrap().is_h265());
    }
    fn folder() -> PathBuf {
        let name = crate::util::hex(&crate::util::random::<6>());
        std::env::temp_dir().join(format!("v380viewer-{name}"))
    }
    /// Where the index says each picture is, read back from a finished recording.
    fn pictures(data: &[u8]) -> Vec<Vec<u8>> {
        let word = |at: usize| u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        let last = |name: &[u8]| data.windows(4).rposition(|w| w == name).unwrap() + 4;
        let (sizes, places) = (last(b"stsz"), last(b"co64"));
        (0..word(sizes + 8))
            .map(|i| {
                let at = word(places + 8 + i * 8 + 4);
                data[at..at + word(sizes + 12 + i * 4)].to_vec()
            })
            .collect()
    }
    /// The boxes a player sees, which must fill the file exactly.
    fn boxes(data: &[u8]) -> Vec<String> {
        let (mut at, mut out) = (0, vec![]);
        while at < data.len() {
            let size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as u64;
            out.push(String::from_utf8_lossy(&data[at + 4..at + 8]).into_owned());
            at += match size {
                1 => u64::from_be_bytes(data[at + 8..at + 16].try_into().unwrap()),
                n => n,
            } as usize;
        }
        assert_eq!(at, data.len());
        out
    }
    fn recorded(dir: &Path) -> Writer {
        let mut w = Writer::new(dir, "rec_x", params()).unwrap();
        w.add(b"first", 5000, true).unwrap();
        w.add(b"second", 6000, false).unwrap();
        w
    }
    #[test]
    fn recording_layout() {
        let dir = folder();
        let mut w = recorded(&dir);
        let at = w.part().1 as usize;
        w.add(b"third", 5000, false).unwrap();
        assert!(dir.join("rec_x.part.mp4").exists());
        let data = std::fs::read(w.finish().unwrap()).unwrap();
        assert_eq!(boxes(&data), ["ftyp", "mdat", "moov"]);
        assert_eq!(pictures(&data), [&b"first"[..], b"second", b"third"]);
        assert_eq!(&data[at..at + 5], b"third");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_recording_cut_off_anywhere_is_recovered() {
        let dir = folder();
        let mut w = recorded(&dir);
        w.flush().unwrap();
        let part = w.part().0.to_path_buf();
        let cut = std::fs::read(&part).unwrap();
        let whole = std::fs::read(w.finish().unwrap()).unwrap();
        let mut most = 0;
        for n in 0..=cut.len() {
            std::fs::write(&part, &cut[..n]).unwrap();
            let found = recover(&part).unwrap();
            assert!(!part.exists());
            let count = found.map_or(0, |f| {
                let data = std::fs::read(f).unwrap();
                assert_eq!(boxes(&data), ["ftyp", "mdat", "moov"]);
                pictures(&data).len()
            });
            assert!(count >= most);
            most = count;
        }
        assert_eq!(most, 2);
        // The same file as when it had been stopped by the user, also when that was cut off itself.
        for n in cut.len()..=whole.len() {
            std::fs::write(&part, &whole[..n]).unwrap();
            assert_eq!(std::fs::read(recover(&part).unwrap().unwrap()).unwrap(), whole);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_full_disk_costs_only_the_last_picture() {
        let dir = folder();
        let mut w = recorded(&dir);
        // Half a picture, as a full disk leaves it.
        w.file.write_all(&fragment(3, 11000, 5000, false, b"third")[..50]).unwrap();
        w.broken = true;
        assert!(w.add(b"fourth", 5000, false).is_err());
        let data = std::fs::read(w.finish().unwrap()).unwrap();
        assert_eq!(pictures(&data), [&b"first"[..], b"second"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// Real files, to look at with other programs: V380VIEWER_OUT=<folder> cargo test --lib real_files -- --ignored
    /// Writes until the folder's disk is full, when it is a small one, and at most 40 MB.
    #[test]
    #[ignore]
    fn real_files() {
        let dir = PathBuf::from(std::env::var("V380VIEWER_OUT").unwrap());
        let mut sorter = Sorter::default();
        let clip: Vec<Sorted> =
            h265_clip().iter().map(|p| sorter.sort(&crate::v380::nals(p))).collect();
        let params = clip[0].params.clone().unwrap();
        let data = |s: &Sorted| -> Vec<u8> {
            s.picture
                .iter()
                .flat_map(|n| [&(n.len() as u32).to_be_bytes()[..], n].concat())
                .collect()
        };
        let mut cut = Writer::new(&dir, "cut", params.clone()).unwrap();
        for s in &clip {
            cut.add(&data(s), 6000, s.key).unwrap();
        }
        // As a crash leaves it: nothing in memory is written.
        let part = cut.part().0.to_path_buf();
        drop(cut.file.into_parts());
        recover(&part).unwrap().unwrap();

        let mut full = Writer::new(&dir, "full", params).unwrap();
        let mut written = 0;
        while written < 40_000_000 {
            for s in &clip {
                written += data(s).len();
                if full.add(&data(s), 6000, s.key).is_err() {
                    written = usize::MAX;
                    break;
                }
            }
        }
        println!("disk filled: {}, {:?}", written == usize::MAX, full.finish());
    }
}
