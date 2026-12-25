//! Camera microphone decoding, and the talk session.
use crate::rtsp::{g711, Audio, Code};
use crate::util::*;
use crate::v380::{Mode, Talk};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use symphonia_core::audio::SampleBuffer;
use symphonia_core::codecs::{CodecParameters, Decoder as _, DecoderOptions, CODEC_TYPE_AAC};
use symphonia_core::formats::Packet;

pub struct Decoder {
    aac: Option<symphonia_codec_aac::AacDecoder>,
    plain: Option<(Code, usize)>,
    rate: u32,
    sum: i64,
    count: u32,
    phase: u32,
}

impl Decoder {
    pub fn new(format: &Audio) -> Decoder {
        let mut d = Decoder {
            aac: None,
            plain: None,
            rate: 8000,
            sum: 0,
            count: 0,
            phase: 0,
        };
        if let Audio::Plain {
            code,
            rate,
            channels,
        } = *format
        {
            (d.plain, d.rate) = (Some((code, channels.max(1) as usize)), rate)
        }
        if let Audio::Aac { rate, channels } = *format {
            const RATES: [u32; 13] = [
                96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000,
                7350,
            ];
            let index = RATES.iter().position(|r| *r == rate).unwrap_or(8) as u16;
            let setup = (2u16 << 11 | index << 7 | (channels as u16) << 3).to_be_bytes(); // AAC-LC
            let mut p = CodecParameters::new();
            p.for_codec(CODEC_TYPE_AAC)
                .with_sample_rate(rate)
                .with_extra_data(setup.into());
            d.rate = rate;
            d.aac = symphonia_codec_aac::AacDecoder::try_new(&p, &DecoderOptions::default()).ok();
        }
        d
    }
    /// 8 kHz mono, little-endian 16-bit samples.
    pub fn decode(&mut self, data: &[u8]) -> Vec<u8> {
        if let Some((code, channels)) = self.plain {
            let samples = match code {
                Code::MuLaw | Code::ALaw => g711(data, code == Code::MuLaw),
                Code::Pcm { big } => data
                    .chunks_exact(2)
                    .map(|p| {
                        if big {
                            i16::from_be_bytes([p[0], p[1]])
                        } else {
                            i16::from_le_bytes([p[0], p[1]])
                        }
                    })
                    .collect(),
                Code::Adpcm => crate::v380::from_adpcm(data),
            };
            return self.slow_down(&samples, channels);
        }
        let Some(aac) = &mut self.aac else {
            return vec![];
        };
        let Ok(audio) = aac.decode(&Packet::new_from_slice(0, 0, 1024, data)) else {
            return vec![];
        };
        let channels = audio.spec().channels.count().max(1);
        let mut samples = SampleBuffer::<i16>::new(audio.capacity() as u64, *audio.spec());
        samples.copy_interleaved_ref(audio);
        self.slow_down(samples.samples(), channels)
    }
    /// First channel only, averaged down to 8 kHz.
    fn slow_down(&mut self, samples: &[i16], channels: usize) -> Vec<u8> {
        let mut out = vec![];
        for group in samples.chunks(channels) {
            self.sum += group[0] as i64;
            self.count += 1;
            self.phase += 8000;
            if self.phase >= self.rate {
                self.phase -= self.rate;
                out.extend(((self.sum / self.count as i64) as i16).to_le_bytes());
                (self.sum, self.count) = (0, 0);
            }
        }
        out
    }
}

/// One talker at a time. Stalled sessions end even if the page disappears.
#[derive(Default)]
pub struct Speaker {
    state: Mutex<(Option<String>, Vec<i16>)>,
}

impl Speaker {
    pub fn start(
        self: &Arc<Self>,
        host: &str,
        password: &str,
        mode: Mode,
    ) -> Res<(String, &'static str)> {
        let token = hex(&random::<16>());
        {
            let mut s = self.state.lock().unwrap();
            if s.0.is_some() {
                return Err(bad("Camera speaker is busy. Stop the other session first."));
            }
            *s = (Some(token.clone()), vec![]);
        }
        let talk = Talk::new(host, password, mode).inspect_err(|_| self.stop(&token))?;
        if self.state.lock().unwrap().0.as_ref() != Some(&token) {
            return Err(bad("Camera changed. Try again."));
        }
        let (codec, me, mine) = (talk.codec, self.clone(), token.clone());
        std::thread::spawn(move || me.pump(talk, mine, mode));
        Ok((token, codec))
    }
    fn pump(&self, mut talk: Talk, token: String, mode: Mode) {
        let end = Instant::now() + Duration::from_secs(if mode == Mode::Alarm { 30 } else { 55 });
        let mut deadline = Instant::now() + Duration::from_secs(10);
        let mut tick = Instant::now();
        while Instant::now() < end.min(deadline) {
            let block: Vec<i16> = {
                let mut s = self.state.lock().unwrap();
                if s.0.as_ref() != Some(&token) {
                    break;
                }
                let n = s.1.len().min(160);
                s.1.drain(..n).collect()
            };
            if !block.is_empty() {
                deadline = Instant::now() + Duration::from_secs(2);
                if talk.transmit(&block).is_err() {
                    break;
                }
            }
            tick = (tick + Duration::from_millis(20)).max(Instant::now());
            std::thread::sleep(tick.saturating_duration_since(Instant::now()));
        }
        self.stop(&token);
    }
    pub fn push(&self, token: &str, data: &[u8]) -> Res<()> {
        let mut s = self.state.lock().unwrap();
        if token.is_empty() || s.0.as_deref() != Some(token) {
            return Err(bad("Speaker disconnected. Start again."));
        }
        if data.len() != 1280 {
            return Err(bad("Invalid audio block."));
        }
        if s.1.len() >= 3200 {
            s.1.drain(..640);
        }
        s.1.extend(
            data.chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]])),
        );
        Ok(())
    }
    pub fn stop(&self, token: &str) {
        let mut s = self.state.lock().unwrap();
        if s.0.as_deref() == Some(token) {
            *s = (None, vec![])
        }
    }
    pub fn stop_any(&self) {
        *self.state.lock().unwrap() = (None, vec![])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn damaged_audio_is_silent() {
        let mut d = Decoder::new(&Audio::Aac {
            rate: 16000,
            channels: 1,
        });
        assert!(d.aac.is_some());
        for n in 0..40 {
            d.decode(&vec![0xA5; n]);
        }
        assert_eq!(
            Decoder::new(&Audio::Plain {
                code: Code::ALaw,
                rate: 8000,
                channels: 1
            })
            .decode(&[0xD5]),
            8i16.to_le_bytes()
        );
    }
    #[test]
    fn speaker_needs_its_token() {
        let s = Speaker::default();
        assert!(s.push("", &[0; 1280]).is_err());
        s.state.lock().unwrap().0 = Some("a".into());
        assert!(s.push("b", &[0; 1280]).is_err());
        assert!(s.push("a", &[0; 2]).is_err());
        for _ in 0..20 {
            s.push("a", &[0; 1280]).unwrap()
        }
        assert!(s.state.lock().unwrap().1.len() <= 3840);
        s.stop("a");
        assert!(s.push("a", &[0; 1280]).is_err());
    }
}
